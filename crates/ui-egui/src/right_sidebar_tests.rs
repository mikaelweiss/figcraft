//! The sidebars on their own, driven through egui headless: the right one closed stays closed
//! whatever is selected (unlike Minimize, which brings it back for a selection) until it is shown
//! again, by its key or the button on the canvas; and a window without room for both sidebars and a
//! canvas worth working on docks one at a time.

use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use figcraft_engine::Session;
use serde_json::json;

use crate::layers_drag_tests::Ui;
use crate::panel_width_tests::control;
use crate::shortcuts_tests::{press, user_keys};
use crate::{CANVAS_ROOM, NARROW_WIDTH, crowded};

fn ui(width: f32) -> Ui {
    let mut s = Session::new();
    s.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 300, "height": 200})).unwrap();
    s.execute("select.set", &json!({"ids": []})).unwrap();
    let mut u = Ui::new(s);
    u.screen = vec2(width, 900.0);
    u.frame(vec![]);
    u.frame(vec![]);
    u
}

/// Whether the right panel docks: the canvas stops short of the window's right edge.
fn right_docked(u: &Ui) -> bool {
    u.app.canvas.rect.max.x < u.screen.x
}

fn left_docked(u: &Ui) -> bool {
    u.app.canvas.rect.min.x > crate::layers::RAIL_WIDTH
}

fn select(u: &mut Ui, all: bool) {
    if all {
        u.app.run("select.all", json!({}));
    } else {
        u.app.run("select.set", json!({"ids": []}));
    }
    u.frame(vec![]);
}

#[test]
fn a_closed_right_sidebar_stays_closed_whatever_is_selected() {
    let _keys = user_keys();
    let mut u = ui(1440.0);
    assert!(right_docked(&u) && left_docked(&u));
    u.app.run("view.rightSidebar", json!({}));
    u.frame(vec![]);
    assert!(!right_docked(&u), "closed");
    assert!(left_docked(&u), "the left sidebar stays");
    for all in [true, false, true] {
        select(&mut u, all);
        assert!(!right_docked(&u), "selecting ({all}) doesn't bring it back");
    }
    // Minimize and back leave it closed too: the two are apart.
    u.app.run("view.minimize", json!({"on": true}));
    u.frame(vec![]);
    assert!(!right_docked(&u), "minimized with a selection, the closed sidebar stays closed");
    u.app.run("view.minimize", json!({"on": false}));
    u.frame(vec![]);
    assert!(!right_docked(&u) && left_docked(&u));
    // The button on the canvas shows it again.
    let show = control(&mut u, Role::Button, "Show right sidebar").expect("a button to show it again");
    u.button(show, true);
    u.button(show, false);
    u.frame(vec![]);
    assert!(right_docked(&u), "shown again");
    assert!(control(&mut u, Role::Button, "Show right sidebar").is_none(), "and the button goes");
    // Its own key, both ways, without touching Minimize or Hide UI.
    press(&mut u, Key::R, Modifiers::ALT | Modifiers::SHIFT);
    u.frame(vec![]);
    assert!(!right_docked(&u), "Alt+Shift+R closes it");
    let v = &u.app.session.ds().unwrap().view;
    assert!(!v.ui_minimized && !v.ui_hidden);
    press(&mut u, Key::R, Modifiers::ALT | Modifiers::SHIFT);
    u.frame(vec![]);
    assert!(right_docked(&u), "and opens it");
}

#[test]
fn minimize_still_brings_the_right_sidebar_for_a_selection_while_it_is_open() {
    let mut u = ui(1440.0);
    u.app.run("view.minimize", json!({"on": true}));
    u.frame(vec![]);
    assert!(!right_docked(&u));
    select(&mut u, true);
    assert!(right_docked(&u), "a selection brings the minimized right sidebar");
}

#[test]
fn crowded_by_the_window_alone_not_by_the_panels_widths() {
    let rail = crate::layers::RAIL_WIDTH;
    // A wide window keeps both; one above the narrow width but too small for both at their
    // default width and a canvas of CANVAS_ROOM is crowded.
    assert!(!crowded(1440.0 - rail) && !crowded(1280.0 - rail));
    assert!(crowded(960.0 - rail), "a 960 pt window, wider than the narrow layout's {NARROW_WIDTH}");
    let at_defaults = |avail: f32| {
        let (l, r) = crate::fit_panels(avail, Some(crate::PANEL_DEFAULT), Some(crate::PANEL_DEFAULT));
        avail - l - r < CANVAS_ROOM
    };
    for avail in (700..1600).step_by(10).map(|w| w as f32) {
        assert_eq!(crowded(avail), at_defaults(avail), "{avail}");
    }
}

/// Widening a panel within its limits narrows the canvas but never takes the other panel away:
/// with the right one at its widest in a 1280 pt window, or both at their widest in a 1440 pt one,
/// both still dock.
#[test]
fn wide_panels_in_a_laptop_window_both_dock() {
    for (width, left, right) in [(1280.0, 240.0, 500.0), (1440.0, 450.0, 500.0)] {
        let mut u = ui(width);
        u.app.run("view.panelWidths", json!({"left": left, "right": right}));
        select(&mut u, true);
        u.frame(vec![]);
        assert!(!u.app.ui.crowded, "{width}: not crowded");
        assert!(left_docked(&u) && right_docked(&u), "{width} with panels {left} and {right}: both dock");
    }
}

#[test]
fn a_crowded_window_docks_one_sidebar_at_a_time() {
    let _keys = user_keys();
    let mut u = ui(960.0);
    assert!(u.app.ui.crowded && !u.app.ui.narrow, "960 pt: crowded, not the narrow layout");
    assert!(left_docked(&u) && !right_docked(&u), "the left sidebar docks, the right waits for its button");
    select(&mut u, true);
    assert!(!right_docked(&u), "a selection doesn't push it in");
    let canvas = u.app.canvas.rect.width();
    assert!(canvas >= CANVAS_ROOM, "the canvas keeps its room: {canvas}");
    // Showing the right sidebar takes the left one's place, and the left one the right's.
    u.app.run("view.rightSidebar", json!({}));
    u.frame(vec![]);
    assert!(right_docked(&u) && !left_docked(&u));
    u.app.run("view.assets", json!({}));
    u.frame(vec![]);
    assert!(left_docked(&u) && !right_docked(&u));
    // Taking turns closed neither: a wide window docks both again, with something selected.
    assert!(!u.app.ui.left_collapsed && !u.app.ui.right_collapsed, "neither was closed");
    u.screen = vec2(1440.0, 900.0);
    u.frame(vec![]);
    select(&mut u, true);
    assert!(!u.app.ui.crowded && left_docked(&u) && right_docked(&u), "both dock in a wide window");
}

/// The left sidebar's key with the right one docked in a crowded window gives the left one the
/// turn (the left one was waiting, not closed), and pressed again closes it.
#[test]
fn the_left_sidebars_key_opens_a_waiting_left_sidebar() {
    let _keys = user_keys();
    let mut u = ui(960.0);
    u.app.run("view.rightSidebar", json!({}));
    u.frame(vec![]);
    assert!(right_docked(&u) && !left_docked(&u));
    u.app.run("view.leftSidebar", json!({}));
    u.frame(vec![]);
    assert!(left_docked(&u) && !right_docked(&u), "the waiting left sidebar takes the turn");
    u.app.run("view.leftSidebar", json!({}));
    u.frame(vec![]);
    assert!(!left_docked(&u) && u.app.ui.left_collapsed, "and closes");
    assert!(right_docked(&u), "leaving the room to the right one");
}

/// While Minimize (nothing selected) or Hide UI holds the right sidebar back, its key only closes
/// or opens it for later: the left sidebar is left alone.
#[test]
fn the_right_sidebars_key_while_held_back_leaves_the_left_one_alone() {
    let _keys = user_keys();
    let mut u = ui(960.0);
    assert!(left_docked(&u) && !right_docked(&u));
    u.app.run("view.minimize", json!({"on": true}));
    u.frame(vec![]);
    u.app.run("view.rightSidebar", json!({}));
    u.frame(vec![]);
    u.app.run("view.minimize", json!({"on": false}));
    u.frame(vec![]);
    assert!(left_docked(&u) && !u.app.ui.left_collapsed, "the left sidebar is as it was");
    assert!(!right_docked(&u) && u.app.ui.right_collapsed, "the right one was closed for later");
    // Hide UI: pressed twice, it opens it again for later.
    u.app.run("view.toggleUi", json!({"on": true}));
    u.frame(vec![]);
    u.app.run("view.rightSidebar", json!({}));
    u.frame(vec![]);
    assert!(!u.app.ui.right_collapsed && !u.app.ui.left_collapsed);
    u.app.run("view.rightSidebar", json!({}));
    u.frame(vec![]);
    assert!(u.app.ui.right_collapsed && !u.app.ui.left_collapsed, "it closes while hidden too");
}

/// The navigation bar's button for the left sidebar's own tab brings a waiting left sidebar in:
/// it closes the sidebar only while the sidebar is there.
#[test]
fn the_navigation_bar_opens_a_waiting_left_sidebar() {
    let mut u = ui(960.0);
    u.app.run("view.rightSidebar", json!({}));
    u.frame(vec![]);
    assert!(right_docked(&u) && !left_docked(&u));
    let file = control(&mut u, Role::Tab, "File").expect("the File button in the navigation bar");
    u.button(file, true);
    u.button(file, false);
    u.frame(vec![]);
    assert!(left_docked(&u) && !u.app.ui.left_collapsed, "the left sidebar takes the turn");
}

/// A command whose field is in the right sidebar opens the sidebar when it was closed.
#[test]
fn a_new_annotation_opens_a_closed_right_sidebar() {
    let mut u = ui(1440.0);
    select(&mut u, true);
    u.app.run("view.rightSidebar", json!({}));
    u.frame(vec![]);
    assert!(!right_docked(&u));
    let id = u.app.session.selection()[0];
    u.app.run("tool.annotation", json!({"id": id}));
    u.frame(vec![]);
    u.frame(vec![]);
    assert!(right_docked(&u), "the note's field shows");
}
