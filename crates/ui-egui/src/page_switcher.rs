//! The open page in the tab strip: a pill with its name, the list of the file's pages under it, and
//! buttons for the previous and next page (`view.prevPage`, `view.nextPage`, PageUp and PageDown).
//! With the sidebars closed, another page is a hover and a click away.
//!
//! The list opens while the pointer rests on the pill and closes as it leaves the pill and the
//! list, or once a page is picked. A click (or Enter) on the pill keeps it open for the keyboard
//! and touch, until a page is picked, Escape, the pill again or a press elsewhere.

use egui::{Align2, CornerRadius, Id, Key, Rect, Sense, Stroke, Ui, pos2, vec2};
use figcraft_doc::NodeId;
use serde_json::json;

use crate::a11y::{self, Tip};
use crate::i18n::tr;
use crate::icons::{self, Icon};
use crate::theme::{Tokens, regular, semibold};
use crate::widgets::{flip_rect, flip_x};
use crate::{FigApp, NARROW_WIDTH};

/// The pill's height and its widest, in a window of at least [`NARROW_WIDTH`] and below it.
const PILL_H: f32 = 28.0;
const PILL_MAX: f32 = 200.0;
const PILL_MAX_NARROW: f32 = 112.0;
const PILL_MIN: f32 = 72.0;
/// A previous or next page button, and the gap before each.
const STEP_W: f32 = 24.0;
const GAP: f32 = 4.0;
/// A row of the list, and the list's least and most width.
const ROW_H: f32 = 28.0;
const LIST_MIN: f32 = 180.0;
const LIST_MAX: f32 = 320.0;

/// The list's state from frame to frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Menu {
    #[default]
    Closed,
    /// Open while the pointer is on the pill or the list.
    Hovered,
    /// Open until a page is picked, Escape, a click on the pill or a press elsewhere.
    Pinned,
    /// Just closed with the pointer still on the pill: it opens on hover only once the pointer has
    /// left, so a picked page's list doesn't come straight back.
    Dismissed,
}

/// What happened this frame, for [`Menu::next`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Input {
    /// The pointer is on the pill or the open list.
    pub over: bool,
    /// A pointer button is held (a drag passing over the pill doesn't open the list).
    pub down: bool,
    /// The pill was clicked, or pressed with Enter or Space.
    pub clicked: bool,
    /// A page was picked in the list.
    pub picked: bool,
    pub escape: bool,
    /// A press off the pill and the list.
    pub pressed_elsewhere: bool,
}

impl Menu {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Hovered | Self::Pinned)
    }

    /// The state after a frame of `i`.
    pub fn next(self, i: Input) -> Self {
        if self.is_open() && (i.picked || i.escape) {
            return Self::Dismissed;
        }
        match self {
            Self::Closed | Self::Hovered | Self::Dismissed if i.clicked => Self::Pinned,
            Self::Closed if i.over && !i.down => Self::Hovered,
            Self::Hovered | Self::Dismissed if !i.over => Self::Closed,
            Self::Pinned if i.clicked => Self::Dismissed,
            Self::Pinned if i.pressed_elsewhere => Self::Closed,
            s => s,
        }
    }
}

/// The page before (`step` -1) or after (+1) `at` in `pages` that opens (dividers don't), as
/// `view.prevPage` and `view.nextPage` step.
pub fn neighbour(pages: &[(NodeId, String, bool)], at: usize, step: isize) -> Option<NodeId> {
    let mut i = at.checked_add_signed(step)?;
    while let Some((id, _, divider)) = pages.get(i) {
        if !divider {
            return Some(*id);
        }
        i = i.checked_add_signed(step)?;
    }
    None
}

/// The room the switcher would take at the end of a strip `bar_w` wide, `gap` before the bell
/// included: none unless a file is open in front (not Home or a presentation). The strip gives it
/// none when its tabs couldn't fit beside it.
pub fn room(app: &FigApp, ui: &Ui, bar_w: f32, gap: f32) -> f32 {
    let shown = app.has_files() && !app.ui.home && app.ui.present.is_none();
    let name = app.session.ds().ok().filter(|_| shown).and_then(|d| d.doc.node(d.page).map(|n| n.name.clone()));
    name.map_or(0.0, |n| pill_width(ui, &n, bar_w) + 2.0 * (GAP + STEP_W) + gap)
}

fn pill_width(ui: &Ui, name: &str, bar_w: f32) -> f32 {
    let max = if bar_w < NARROW_WIDTH { PILL_MAX_NARROW } else { PILL_MAX };
    let text = ui.painter().layout_no_wrap(name.to_owned(), semibold(12.0), egui::Color32::WHITE).size().x;
    (text + 36.0).clamp(PILL_MIN, max)
}

/// The switcher from `x` (laid out from the strip's start, mirrored across `bar` in a right-to-left
/// window), in the `room` [`room`] gave it: nothing without any.
pub fn show(app: &mut FigApp, ui: &mut Ui, bar: Rect, (x, room): (f32, f32), rtl: bool) {
    let t = Tokens::get(ui.ctx());
    if room <= 0.0 {
        return;
    }
    let Ok(ds) = app.session.ds() else { return };
    let cur = ds.page;
    let pages: Vec<(NodeId, String, bool)> =
        ds.doc.pages.iter().filter_map(|p| ds.doc.node(*p).map(|n| (*p, n.name.clone(), ds.doc.is_divider(*p)))).collect();
    let at = pages.iter().position(|(p, ..)| *p == cur).unwrap_or(0);
    let name = pages.get(at).map(|(_, n, _)| n.clone()).unwrap_or_default();
    let pill_w = pill_width(ui, &name, bar.width());
    let y = bar.center().y;
    let pill = flip_rect(rtl, bar, Rect::from_min_size(pos2(x, y - PILL_H / 2.0), vec2(pill_w, PILL_H)));
    let id = Id::unique("page_switcher");
    let list_id = id.with("list");
    let mut menu = app.ui.page_menu;

    // The pill.
    let resp = ui.interact(pill, id, Sense::click());
    let open = menu.is_open();
    a11y::combo(&resp, tr("Page"), &name, open);
    // No tooltip over the open list.
    let resp = if open { resp } else { resp.on_hover_text(tr("Pages")) };
    if resp.hovered() || open {
        ui.painter().rect_filled(pill, CornerRadius::same(6), t.hover);
    }
    ui.painter().rect_stroke(pill, CornerRadius::same(6), Stroke::new(1.0, if open { t.accent } else { t.border }), egui::StrokeKind::Inside);
    let chevron = Rect::from_center_size(pos2(flip_x(rtl, bar, flip_x(rtl, bar, pill.center().x) + pill_w / 2.0 - 14.0), y), vec2(10.0, 10.0));
    icons::paint(ui.painter(), chevron, Icon::Chevron, t.icon_secondary);
    let text_start = pos2(flip_x(rtl, bar, flip_x(rtl, bar, pill.center().x) - pill_w / 2.0 + 10.0), y);
    crate::bidi::paint_name_from(ui.painter(), text_start, rtl, &name, semibold(12.0), t.text, pill_w - 36.0);

    // Previous and next page: in a right-to-left window the previous page is to the right.
    let mut step_to = None;
    for (k, (step, label, cmd)) in [(-1, tr("Previous page"), "view.prevPage"), (1, tr("Next page"), "view.nextPage")].into_iter().enumerate() {
        let sx = x + pill_w + GAP + k as f32 * (STEP_W + GAP);
        let r = flip_rect(rtl, bar, Rect::from_min_size(pos2(sx, y - PILL_H / 2.0), vec2(STEP_W, PILL_H)));
        let target = neighbour(&pages, at, step);
        let sresp = ui.interact(r, id.with(cmd), Sense::click()).tip(crate::shortcuts::tip(label, cmd));
        if target.is_none() {
            a11y::disabled(&sresp);
        } else if sresp.hovered() {
            ui.painter().rect_filled(r, CornerRadius::same(5), t.hover);
        }
        let icon = if (step < 0) != rtl { Icon::ChevronLeft } else { Icon::ChevronRight };
        icons::paint(
            ui.painter(),
            Rect::from_center_size(r.center(), vec2(12.0, 12.0)),
            icon,
            if target.is_some() { t.icon } else { t.text_tertiary },
        );
        if sresp.clicked() && target.is_some() {
            step_to = Some(cmd);
        }
    }

    // The list, under the pill (its right edge on the pill's in a right-to-left window).
    let mut picked = None;
    let mut list_rect = None;
    let keyboard_open = resp.clicked() && resp.has_focus() && !menu.is_open();
    if open {
        let longest = pages.iter().map(|(_, n, _)| ui.painter().layout_no_wrap(n.clone(), regular(12.0), t.text).size().x).fold(0.0, f32::max);
        let list_w = (longest + 48.0).clamp(LIST_MIN.max(pill_w), LIST_MAX);
        let screen = ui.ctx().content_rect();
        let top = pill.max.y + 2.0;
        let (pivot, at_pos) = if rtl { (Align2::RIGHT_TOP, pos2(pill.max.x, top)) } else { (Align2::LEFT_TOP, pos2(pill.min.x, top)) };
        let row_ids: Vec<Id> = pages.iter().map(|(p, ..)| list_id.with(p)).collect();
        let area = egui::Area::new(list_id).order(egui::Order::Foreground).pivot(pivot).fixed_pos(at_pos).show(ui.ctx(), |ui| {
            a11y::container(ui, egui::accesskit::Role::ListBox, tr("Pages"));
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_width(list_w);
                egui::ScrollArea::vertical().max_height((screen.max.y - top - 24.0).max(ROW_H)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    for ((p, page_name, divider), row_id) in pages.iter().zip(&row_ids) {
                        if *divider {
                            let (r, _) = ui.allocate_exact_size(vec2(list_w, 9.0), Sense::hover());
                            ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, t.border));
                            continue;
                        }
                        let (r, _) = ui.allocate_exact_size(vec2(list_w, ROW_H), Sense::hover());
                        let row = ui.interact(r, *row_id, Sense::click());
                        let active = *p == cur;
                        a11y::list_item(&row, page_name, active);
                        if row.hovered() || row.has_focus() {
                            ui.painter().rect_filled(r, CornerRadius::same(4), t.hover);
                        }
                        let check = Rect::from_center_size(pos2(flip_x(rtl, r, r.min.x + 16.0), r.center().y), vec2(12.0, 12.0));
                        if active {
                            icons::paint(ui.painter(), check, Icon::Check, t.accent_text);
                        }
                        let font = if active { semibold(12.0) } else { regular(12.0) };
                        let at = pos2(flip_x(rtl, r, r.min.x + 30.0), r.center().y);
                        crate::bidi::paint_name_from(ui.painter(), at, rtl, page_name, font, t.text, list_w - 40.0);
                        if row.clicked() {
                            picked = Some(*p);
                        }
                    }
                });
            });
        });
        list_rect = Some(area.response.rect);
        rows_keys(ui, &pages, &row_ids, cur, id);
    }
    if keyboard_open {
        ui.data_mut(|d| d.insert_temp(id.with("focus_row"), true));
    }

    let (pointer, down, pressed) = ui.input(|i| (i.pointer.hover_pos(), i.pointer.any_down(), i.pointer.any_pressed()));
    let inside = |p: egui::Pos2| list_rect.map_or(pill, |l| pill.union(l)).contains(p);
    let over = resp.hovered() || (open && pointer.is_some_and(inside));
    let escape = open && ui.input(|i| i.key_pressed(Key::Escape));
    if escape {
        a11y::spend_escape(ui);
        // The keyboard goes back to the pill it opened from.
        if ui.ctx().memory(|m| m.focused()).is_some_and(|f| f != id) {
            ui.memory_mut(|m| m.request_focus(id));
        }
    }
    let input =
        Input { over, down, clicked: resp.clicked(), picked: picked.is_some(), escape, pressed_elsewhere: pressed && !pointer.is_some_and(inside) };
    menu = menu.next(input);
    if menu.is_open() != open {
        ui.ctx().request_repaint();
    }
    app.ui.page_menu = menu;
    if let Some(p) = picked.filter(|p| *p != cur) {
        app.run("page.select", json!({"id": p}));
    }
    if let Some(cmd) = step_to {
        app.run(cmd, json!({}));
    }
}

/// The list's keys while it is open: the row of the open page takes the keyboard when the list was
/// opened from it, and the arrows move it from row to row.
fn rows_keys(ui: &Ui, pages: &[(NodeId, String, bool)], row_ids: &[Id], cur: NodeId, pill: Id) {
    let rows: Vec<(usize, Id)> = row_ids.iter().copied().enumerate().filter(|(i, _)| !pages[*i].2).collect();
    let focus_key = pill.with("focus_row");
    if ui.data_mut(|d| d.remove_temp::<bool>(focus_key)).unwrap_or(false)
        && let Some((_, row)) = rows.iter().find(|(i, _)| pages[*i].0 == cur).or(rows.first())
    {
        ui.memory_mut(|m| m.request_focus(*row));
        return;
    }
    let Some(k) = rows.iter().position(|(_, row)| ui.memory(|m| m.has_focus(*row))) else { return };
    let (up, down) = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
    let to = if down {
        (k + 1).min(rows.len() - 1)
    } else if up {
        k.saturating_sub(1)
    } else {
        return;
    };
    ui.memory_mut(|m| m.request_focus(rows[to].1));
}
