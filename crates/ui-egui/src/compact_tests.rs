//! The compact editor (`?embed=aspen#join=<link>`), driven through egui headless: it joins at once
//! under the name given, opens with the whole canvas and the file fitted in it, and its header and
//! the left panel's tabs do what the tab strip and the icon rail did.

use egui::accesskit::Role;
use egui::{Rect, vec2};
use figcraft_engine::Session;
use figcraft_engine::live::{Event as LiveEvent, Status};
use serde_json::json;

use crate::LeftTab;
use crate::layers_drag_tests::Ui;
use crate::live_tests::{Harness, has_text, text_center};
use crate::panel_width_tests::control;

const LINK: &str = "figcraft://join?host=127.0.0.1:47900&file=f&token=t";

/// The joined file's content, far from where a new view looks.
fn far_away(h: &mut Harness) {
    h.app.session.execute("shape.rectangle", &json!({"x": 9000, "y": 7000, "width": 3000, "height": 2000})).unwrap();
    h.app.session.execute("select.set", &json!({"ids": []})).unwrap();
}

#[test]
fn it_joins_at_once_and_shows_the_whole_file() {
    let (mut h, _) = Harness::new();
    far_away(&mut h);
    crate::compact::open(&mut h.app, LINK, Some("Ada Lovelace"));
    assert_eq!(h.app.session.prefs.user_name, "Ada Lovelace", "named before the join");
    assert_eq!(h.app.session.live().status, Status::Connecting, "joining, not asked");
    assert!(h.app.ui.live.join.is_none());
    assert!(has_text(&h.frames(3), "Joining live session…"), "with its progress");
    h.welcome();
    h.sync();
    let shapes = h.frames(3);
    assert!(has_text(&shapes, "Live") && has_text(&shapes, "Share") && !has_text(&shapes, "Joining live session…"));
    let canvas = h.app.canvas.rect;
    assert_eq!((canvas.min.x, canvas.width()), (0.0, 1440.0), "no rail and both panels closed");
    assert_eq!(canvas.min.y, crate::compact::HEIGHT);
    let ds = h.app.session.ds().unwrap();
    let content = ds.doc.page_content_bounds(ds.page).unwrap();
    let (x, y) = ds.view.origin();
    let (w, height) = (ds.view.vw / ds.view.zoom, ds.view.vh / ds.view.zoom);
    assert!(x <= content.x0 && y <= content.y0 && x + w >= content.x1 && y + height >= content.y1, "the file is all in view");
}

#[test]
fn without_its_file_it_offers_to_join_again_and_never_shows_home() {
    let (mut h, _) = Harness::new();
    h.app.session = {
        let mut empty = Session::empty();
        std::mem::swap(&mut empty.live, &mut h.app.session.live);
        empty
    };
    crate::compact::open(&mut h.app, LINK, None);
    h.frames(2);
    h.send(vec![LiveEvent::Status(Status::Failed { reason: "Couldn't reach 127.0.0.1:47900".into() })]);
    let shapes = h.frames(3);
    assert!(has_text(&shapes, "Couldn't reach 127.0.0.1:47900"));
    h.click(text_center(&shapes, "Cancel"));
    h.app.ui.home = true;
    let shapes = h.frames(3);
    assert!(!h.app.ui.home && has_text(&shapes, "The shared file isn't open."));
    h.click(text_center(&shapes, "Join"));
    assert_eq!(h.app.session.live().status, Status::Connecting);
}

/// A compact editor `width` wide with a file open.
fn compact(width: f32) -> Ui {
    let mut u = Ui::new(Session::new());
    crate::compact::open(&mut u.app, LINK, None);
    u.app.ui.live.joining = None;
    u.screen = vec2(width, 800.0);
    u.frame(vec![]);
    u.frame(vec![]);
    u
}

fn click(u: &mut Ui, role: Role, label: &str) {
    let at = control(u, role, label).unwrap_or_else(|| panic!("no {label}"));
    u.button(at, true);
    u.button(at, false);
    u.frame(vec![]);
}

fn canvas(u: &Ui) -> Rect {
    u.app.canvas.rect
}

#[test]
fn the_headers_buttons_show_each_panel_on_its_own() {
    // Narrower than the full editor's one-panel layout, as a split pane is.
    let mut u = compact(700.0);
    assert!(control(&mut u, Role::Tab, "Home").is_none() && control(&mut u, Role::Button, "Show right sidebar").is_none());
    assert!(control(&mut u, Role::Button, "Next page").is_some(), "the page switcher fits");
    click(&mut u, Role::Button, "Inspect panel");
    assert!(canvas(&u).min.x == 0.0 && canvas(&u).max.x < 700.0);
    click(&mut u, Role::Button, "Layers panel");
    assert!(canvas(&u).min.x > 0.0 && canvas(&u).max.x < 700.0, "both at once");
    click(&mut u, Role::Button, "Inspect panel");
    assert!(canvas(&u).min.x > 0.0 && canvas(&u).max.x == 700.0);
    // Minimized, the button brings its panel back.
    u.app.run("view.minimize", json!({"on": true}));
    u.frame(vec![]);
    assert_eq!(canvas(&u).min.x, 0.0);
    click(&mut u, Role::Button, "Layers panel");
    assert!(canvas(&u).min.x > 0.0);
}

#[test]
fn the_left_panel_has_the_rails_tabs() {
    let mut u = compact(1000.0);
    click(&mut u, Role::Button, "Layers panel");
    assert_eq!(canvas(&u).min.x, u.app.ui.left_width, "the panel alone, no rail beside it");
    click(&mut u, Role::Tab, "Assets");
    assert_eq!(u.app.ui.left_tab, LeftTab::Assets);
    click(&mut u, Role::Tab, "Layers");
    assert_eq!(u.app.ui.left_tab, LeftTab::File);
    click(&mut u, Role::Button, "Vars");
    assert!(u.app.ui.variables.is_some());
}
