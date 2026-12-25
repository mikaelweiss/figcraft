//! The tab strip's page switcher: its list's states (hover opens it, leaving or picking closes it,
//! a click keeps it for the keyboard and touch), the previous and next page stepping over
//! dividers, and switching pages from the list driven through egui headless.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, pos2};
use figcraft_doc::NodeId;
use figcraft_engine::Session;
use serde_json::json;

use crate::layers_drag_tests::Ui;
use crate::page_switcher::{Input, Menu, neighbour};
use crate::panel_width_tests::control;

fn after(menu: Menu, inputs: &[Input]) -> Menu {
    inputs.iter().fold(menu, |m, i| m.next(*i))
}

const OVER: Input = Input { over: true, down: false, clicked: false, picked: false, escape: false, pressed_elsewhere: false };
const AWAY: Input = Input { over: false, ..OVER };

#[test]
fn hover_opens_the_list_and_leaving_or_picking_closes_it() {
    assert!(Menu::Closed.next(OVER).is_open(), "the pointer on the pill opens it");
    assert!(!Menu::Closed.next(Input { down: true, ..OVER }).is_open(), "a drag passing over doesn't");
    assert!(!after(Menu::Closed, &[OVER, AWAY]).is_open(), "leaving closes it");
    let picked = after(Menu::Closed, &[OVER, Input { picked: true, ..OVER }]);
    assert!(!picked.is_open(), "a picked page closes it");
    assert!(!picked.next(OVER).is_open(), "and it doesn't come back while the pointer stays on the pill");
    assert!(after(picked, &[AWAY, OVER]).is_open(), "only after the pointer has left");
    assert!(!after(Menu::Closed, &[OVER, Input { escape: true, ..OVER }]).is_open(), "Escape closes it");
}

#[test]
fn a_click_keeps_the_list_open_until_a_pick_escape_or_a_press_elsewhere() {
    let click = Input { clicked: true, ..OVER };
    // From the keyboard (Enter on the pill, the pointer away) or a tap.
    let pinned = Menu::Closed.next(Input { clicked: true, ..AWAY });
    assert!(pinned.is_open() && pinned.next(AWAY).is_open(), "kept open with the pointer away");
    assert!(after(Menu::Closed, &[OVER, click, AWAY]).is_open(), "a click while hovering keeps it too");
    assert!(!pinned.next(Input { pressed_elsewhere: true, ..AWAY }).is_open());
    assert!(!pinned.next(Input { picked: true, ..AWAY }).is_open());
    assert!(!pinned.next(Input { escape: true, ..AWAY }).is_open());
    assert!(!pinned.next(click).is_open(), "the pill again closes it");
}

#[test]
fn the_steppers_skip_dividers_and_stop_at_the_ends() {
    let pages: Vec<(NodeId, String, bool)> =
        [(1, false), (2, true), (3, false), (4, true)].into_iter().map(|(i, d)| (NodeId(i), format!("{i}"), d)).collect();
    assert_eq!(neighbour(&pages, 0, 1), Some(NodeId(3)), "over the divider");
    assert_eq!(neighbour(&pages, 2, -1), Some(NodeId(1)));
    assert_eq!(neighbour(&pages, 0, -1), None, "nothing before the first");
    assert_eq!(neighbour(&pages, 2, 1), None, "only a divider after the last page");
}

fn three_pages() -> Ui {
    let mut s = Session::new();
    s.execute("page.rename", &json!({"name": "Cover"})).unwrap();
    s.execute("page.add", &json!({"name": "Flows"})).unwrap();
    s.execute("page.add", &json!({"name": "Specs"})).unwrap();
    s.execute("page.select", &json!({"index": 0})).unwrap();
    Ui::new(s)
}

fn page_name(u: &Ui) -> String {
    let ds = u.app.session.ds().unwrap();
    ds.doc.node(ds.page).unwrap().name.clone()
}

#[test]
fn hovering_the_page_pill_lists_the_pages_and_a_click_switches() {
    let mut u = three_pages();
    let pill = control(&mut u, Role::ComboBox, "Page").expect("the page pill in the tab strip");
    u.frame(vec![Event::PointerMoved(pill)]);
    u.frame(vec![]);
    assert!(u.app.ui.page_menu.is_open(), "hovering opens the list");
    let row = control(&mut u, Role::ListBoxOption, "Specs").expect("each page is listed");
    u.frame(vec![Event::PointerMoved(row)]);
    u.button(row, true);
    u.button(row, false);
    u.frame(vec![]);
    assert_eq!(page_name(&u), "Specs");
    assert!(!u.app.ui.page_menu.is_open(), "the pick closes the list");
    // Leaving the pill without picking closes it too.
    u.frame(vec![Event::PointerMoved(pill)]);
    u.frame(vec![Event::PointerMoved(pos2(pill.x, 600.0))]);
    u.frame(vec![Event::PointerMoved(pill)]);
    u.frame(vec![]);
    assert!(u.app.ui.page_menu.is_open());
    u.frame(vec![Event::PointerMoved(pos2(pill.x, 600.0))]);
    u.frame(vec![]);
    assert!(!u.app.ui.page_menu.is_open(), "leaving closes it");
    // The pill's steppers and PageUp step the pages.
    let prev = control(&mut u, Role::Button, "Previous page").expect("a previous page button");
    u.button(prev, true);
    u.button(prev, false);
    u.frame(vec![]);
    assert_eq!(page_name(&u), "Flows");
    crate::shortcuts_tests::press(&mut u, Key::PageUp, Modifiers::NONE);
    assert_eq!(page_name(&u), "Cover");
}

/// In a window too narrow for the pill beside the tabs (a phone, in the web build) the strip leaves
/// it out, so it never covers the new-tab button: a click on the button opens a file.
#[test]
fn a_narrow_strip_leaves_the_new_tab_button_clear_of_the_pill() {
    let mut s = Session::new();
    s.execute("page.rename", &json!({"name": "Onboarding flows v2"})).unwrap();
    let mut u = Ui::new(s);
    u.screen = egui::vec2(360.0, 800.0);
    u.frame(vec![]);
    let new_tab = control(&mut u, Role::Button, "New design file").expect("the new-tab button");
    if let Some(pill) = control(&mut u, Role::ComboBox, "Page") {
        assert!(pill.x > new_tab.x + 32.0, "the pill at {pill:?} is clear of the new-tab button at {new_tab:?}");
    }
    let before = u.app.session.docs.len();
    u.button(new_tab, true);
    u.button(new_tab, false);
    u.frame(vec![]);
    assert_eq!(u.app.session.docs.len(), before + 1, "the click on the new-tab button opened a file");
}
