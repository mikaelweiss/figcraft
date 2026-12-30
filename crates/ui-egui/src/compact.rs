//! The compact editor: the browser build opened in another app's split pane
//! (`?embed=aspen#join=<link>`). It joins the shared file at once and edits it as the full editor
//! does, with less around the canvas: one short [`header`] instead of Home, the tab strip and the
//! icon rail, whose tabs are at the left panel's top ([`drawer_tabs`]). Both side panels start
//! closed. The file name opens the main menu, which the rail had.

use egui::{CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use serde_json::json;

use crate::a11y;
use crate::i18n::tr;
use crate::icons::{self, Icon};
use crate::theme::{Tokens, regular, semibold, text_ink};
use crate::widgets::{self, flip_rect, flip_x};
use crate::{CANVAS_MIN, FigApp, LeftTab, PANEL_DEFAULT};

/// The header's height.
pub const HEIGHT: f32 = 38.0;
/// The height of the left panel's tabs.
const TABS_H: f32 = 40.0;
const PAD: f32 = 6.0;
const GAP: f32 = 6.0;
const BUTTON: f32 = 28.0;
const ZOOM_W: f32 = 56.0;
/// The file name's least and most width.
const NAME_MIN: f32 = 44.0;
const NAME_MAX: f32 = 240.0;

/// The compact editor's state (the window is one while `UiState::compact` is set).
pub struct Compact {
    /// The invite link of the file it shows, to join again. It holds a secret: never logged or shown.
    link: String,
}

/// Make the window the compact editor of the file behind the invite link `link`, joined now as
/// `author` (`None`: the name in the preferences).
pub fn open(app: &mut FigApp, link: &str, author: Option<&str>) {
    if let Some(author) = author {
        app.run("pref.userName", json!({ "name": author }));
    }
    app.ui.home = false;
    app.ui.left_collapsed = true;
    app.ui.right_collapsed = true;
    app.ui.compact = Some(Compact { link: link.to_string() });
    crate::live::join_now(app, link);
}

/// Whether a window `width` wide can't dock both side panels and keep a canvas: they take turns.
pub(crate) fn crowded(width: f32) -> bool {
    width < 2.0 * PANEL_DEFAULT + CANVAS_MIN
}

/// The window without its file: empty under the Join dialog, else a way to join again.
pub(crate) fn waiting(app: &mut FigApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let joining = app.ui.live.joining.is_some() || app.ui.live.join.is_some();
    let mut join = false;
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.canvas)).show(ui, |ui| {
        if joining {
            return;
        }
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 32.0).max(0.0));
            widgets::label(ui, tr("The shared file isn't open."), text_ink(t.text_secondary, t.canvas));
            ui.add_space(8.0);
            join = widgets::button(ui, tr("Join"), true, true).clicked();
        });
    });
    if join && let Some(link) = app.ui.compact.as_ref().map(|c| c.link.clone()) {
        crate::live::join_now(app, &link);
    }
}

/// The header, laid out from its start and mirrored in a right-to-left window: the left panel's
/// button, the file name and the page switcher; at its end the live session's state, the zoom,
/// Share and the right panel's button. In a small window the name gives way first.
pub(crate) fn header(app: &mut FigApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    egui::Panel::top("compact_header").exact_size(HEIGHT).frame(egui::Frame::NONE.fill(t.tab_bar)).show(ui, |ui| {
        let bar = ui.max_rect();
        ui.painter().hline(bar.x_range(), bar.max.y - 0.5, Stroke::new(1.0, t.border));
        if !app.has_files() {
            return;
        }
        let rtl = app.ui.mirrored;
        let place = |x: f32, w: f32| flip_rect(rtl, bar, Rect::from_min_size(pos2(x, bar.center().y - BUTTON / 2.0), vec2(w, BUTTON)));
        let mut end = bar.max.x - PAD - BUTTON;
        panel_button(app, ui, place(end, BUTTON), false);
        let share_w = crate::right::share_width(ui);
        end -= GAP + share_w;
        crate::right::share_button(app, ui, place(end, share_w));
        end -= GAP + ZOOM_W;
        crate::right::zoom_menu(app, ui, place(end, ZOOM_W).shrink2(vec2(0.0, 2.0)));
        end = live_state(app, ui, bar, end, rtl);

        let mut x = bar.min.x + PAD;
        panel_button(app, ui, place(x, BUTTON), true);
        x += BUTTON + GAP;
        let main = figcraft_engine::branches::file_tab(&app.session);
        let branch = app
            .session
            .ds()
            .ok()
            .and_then(|d| d.branch_of.as_ref())
            .and_then(|(_, id)| app.session.docs.get(main)?.branches.iter().find(|b| &b.id == id))
            .map(|b| b.name.clone())
            .unwrap_or_else(|| tr("Main").to_string());
        let width = (end - GAP - x).clamp(0.0, 120.0);
        if width >= NAME_MIN {
            let button = egui::Button::new(branch).truncate().frame(false);
            if ui.put(place(x, width), button).on_hover_text(tr("Branches and version history")).clicked() {
                crate::versions::open(app);
            }
            x += width + GAP;
        }
        let free = (end - GAP - x).max(0.0);
        let page_w = Some(crate::page_switcher::room(app, ui, bar.width(), 0.0)).filter(|w| *w <= free).unwrap_or(0.0);
        let name_room = free - page_w - GAP;
        if name_room >= NAME_MIN {
            x += file_name(app, ui, |w| place(x, w), name_room.min(NAME_MAX), rtl) + GAP;
        }
        crate::page_switcher::show(app, ui, bar, (x, page_w), rtl);
    });
}

/// The file name in the rect `place` gives its width, at most `max` wide: a button for the main
/// menu. Returns the width it took.
fn file_name(app: &mut FigApp, ui: &mut Ui, place: impl Fn(f32) -> Rect, max: f32, rtl: bool) -> f32 {
    let t = Tokens::get(ui.ctx());
    let name = app.session.doc().map(|d| d.name.clone()).unwrap_or_default();
    let text_w = ui.painter().layout_no_wrap(name.clone(), semibold(12.0), t.text).size().x;
    let w = (text_w + 28.0).clamp(NAME_MIN, max);
    let r = place(w);
    let resp = ui.interact(r, ui.scope_id().with("compact_file"), Sense::click()).on_hover_text(tr("Main menu"));
    a11y::menu_button(&resp, &name, app.ui.main_menu);
    a11y::describe(&resp, tr("Main menu"));
    if resp.hovered() || app.ui.main_menu {
        ui.painter().rect_filled(r, CornerRadius::same(5), t.hover);
    }
    let start = pos2(flip_x(rtl, r, r.min.x + 6.0), r.center().y);
    crate::bidi::paint_name_from(ui.painter(), start, rtl, &name, semibold(12.0), t.text, w - 26.0);
    let chevron = Rect::from_center_size(pos2(flip_x(rtl, r, r.max.x - 10.0), r.center().y), Vec2::splat(10.0));
    icons::paint(ui.painter(), chevron, Icon::Chevron, t.icon_secondary);
    if resp.clicked() {
        app.ui.main_menu = !app.ui.main_menu;
    }
    if app.ui.main_menu {
        a11y::popup(&mut app.ui.nav, resp.id, crate::menus::main_menu_id());
    }
    w
}

/// Whether the open file is connected to its live session, ending at `end` from the bar's start: a
/// full dot and Live, or a ring and Offline. Returns where it starts (`end` without a session).
fn live_state(app: &FigApp, ui: &Ui, bar: Rect, end: f32, rtl: bool) -> f32 {
    let Some(uid) = app.session.ds().ok().map(|d| d.uid) else { return end };
    let lost = crate::tabs::live_lost(app, uid);
    if !lost && crate::tabs::live_mark(app, uid).is_none() {
        return end;
    }
    let t = Tokens::get(ui.ctx());
    let (label, color) = if lost { (tr("Offline"), t.danger) } else { (tr("Live"), t.success) };
    let ink = text_ink(color, t.tab_bar);
    let galley = ui.painter().layout_no_wrap(label.to_string(), regular(11.0), ink);
    let w = galley.size().x + 14.0;
    let r = Rect::from_min_size(pos2(end - GAP - w, bar.center().y - BUTTON / 2.0), vec2(w, BUTTON));
    let shown = flip_rect(rtl, bar, r);
    let resp = ui.interact(shown, ui.scope_id().with("compact_live"), Sense::hover());
    a11y::announce(&resp, label);
    let dot = pos2(flip_x(rtl, shown, shown.min.x + 5.0), shown.center().y);
    if lost {
        ui.painter().circle_stroke(dot, 3.0, Stroke::new(1.5, ink));
    } else {
        ui.painter().circle_filled(dot, 3.5, ink);
    }
    let text_x = if rtl { shown.min.x } else { shown.max.x - galley.size().x };
    ui.painter().galley(pos2(text_x, shown.center().y - galley.size().y / 2.0), galley, ink);
    r.min.x
}

/// The button that shows and hides the left panel (`left`) or the right one, pressed while it shows.
fn panel_button(app: &mut FigApp, ui: &mut Ui, r: Rect, left: bool) {
    let t = Tokens::get(ui.ctx());
    let (label, cmd) = if left { (tr("Layers panel"), "view.leftSidebar") } else { (tr("Inspect panel"), "view.rightSidebar") };
    let shown = if left { app.ui.left_shown } else { app.ui.right_shown };
    let tip = crate::shortcuts::tip(label, cmd);
    let resp = ui.interact(r, ui.scope_id().with(cmd), Sense::click()).on_hover_text(tip);
    a11y::toggle(&resp, tip, shown);
    if shown || resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(5), if shown { t.selected_row } else { t.hover });
    }
    let ink = if shown { t.accent_text } else { t.icon };
    let glyph = Rect::from_center_size(r.center(), vec2(15.0, 13.0));
    ui.painter().rect_stroke(glyph, CornerRadius::same(2), Stroke::new(1.25, ink), StrokeKind::Inside);
    // The side the panel is on, which a right-to-left window swaps.
    let side = if left != app.ui.mirrored { glyph.with_max_x(glyph.min.x + 6.0) } else { glyph.with_min_x(glyph.max.x - 6.0) };
    ui.painter().rect_filled(side, CornerRadius::same(2), ink);
    if resp.clicked() {
        toggle_panel(app, left, shown);
    }
}

/// Show or hide a side panel, whatever keeps it from showing: Hide UI, Minimize, or a board, which
/// has its Design panel only when asked for.
fn toggle_panel(app: &mut FigApp, left: bool, shown: bool) {
    let (hidden, minimized) = app.session.ds().map(|d| (d.view.ui_hidden, d.view.ui_minimized)).unwrap_or_default();
    if shown || !(hidden || minimized || !left && app.ui.right_held) {
        app.run(if left { "view.leftSidebar" } else { "view.rightSidebar" }, json!({}));
        return;
    }
    if hidden {
        app.run("view.toggleUi", json!({}));
    }
    if minimized {
        app.run("view.minimize", json!({ "on": false }));
    }
    if left {
        app.ui.open_left_panel();
    } else {
        app.ui.board_panel = true;
        app.ui.open_right_panel();
    }
}

/// The left panel's tabs along its top, in place of the icon rail: Layers, Assets and Vars (which
/// opens the variables window), and on a board or with a plugin docked theirs. Returns the room
/// left under them.
pub(crate) fn drawer_tabs(app: &mut FigApp, ui: &mut Ui) -> Rect {
    let t = Tokens::get(ui.ctx());
    let panel = ui.max_rect();
    let row = panel.with_max_y((panel.min.y + TABS_H).min(panel.max.y));
    let mut items = vec![(tr("Layers"), Some(LeftTab::File)), (tr("Assets"), Some(LeftTab::Assets)), (tr("Vars"), None)];
    if app.session.doc().is_ok_and(figcraft_engine::board::is_board) {
        items.push((tr("Shapes"), Some(LeftTab::Shapes)));
    }
    if crate::dialogs::plugins_ui::any_docked(app) {
        items.push((tr("Plugins"), Some(LeftTab::Plugins)));
    }
    let track = row.shrink2(vec2(8.0, 6.0));
    ui.painter().rect_filled(track, CornerRadius::same(6), t.field);
    let w = track.width() / items.len() as f32;
    for (i, (label, tab)) in items.into_iter().enumerate() {
        let at = Rect::from_min_size(pos2(track.min.x + i as f32 * w, track.min.y), vec2(w, track.height()));
        let r = flip_rect(app.ui.mirrored, track, at).shrink(2.0);
        let resp = ui.interact(r, ui.scope_id().with(("compact_tab", label)), Sense::click());
        let active = tab == Some(app.ui.left_tab) && !app.ui.versions.open;
        let resp = if tab.is_some() {
            a11y::tab(&resp, label, active);
            resp
        } else {
            let resp = resp.on_hover_text(tr("Variables"));
            a11y::named_button(&resp, label);
            resp
        };
        if active {
            ui.painter().rect(r, CornerRadius::same(5), t.panel, Stroke::new(1.0, t.border), StrokeKind::Inside);
        } else if resp.hovered() {
            ui.painter().rect_filled(r, CornerRadius::same(5), t.hover);
        }
        let font = if active { semibold(11.0) } else { regular(11.0) };
        let shown = widgets::elide_font(ui, label, (r.width() - 6.0).max(0.0), font.clone());
        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, shown, font, t.text);
        if resp.clicked() {
            match tab {
                Some(tab) => {
                    app.ui.left_tab = tab;
                    app.ui.versions = Default::default();
                }
                None => {
                    app.ui.variables.get_or_insert_with(Default::default);
                }
            }
        }
    }
    ui.painter().hline(row.x_range(), row.max.y, Stroke::new(1.0, t.border));
    panel.with_min_y(row.max.y)
}
