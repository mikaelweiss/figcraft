//! The server end to end over loopback, in-process with a temporary data directory: an app
//! publishes its file and syncs through the server, others join with the edit link and the view
//! link, edits converge and the viewer's are refused (by its app, and by the server for a client
//! that skips the check), the server restarts mid-session and everyone resumes without losing a
//! confirmed edit, revoked links stop working at once, and fuzzed frames don't hurt it.

use std::net::TcpStream;
use std::time::Duration;

use figcraft_collab::message::{self, Access, Admin, AdminReply, ClientMsg, ServerMsg};
use figcraft_collab::sim::Rng;
use figcraft_collab::{Client, VIEW_ONLY};
use figcraft_collab_net::{Endpoint, Invite, NetLimits, manage};
use figcraft_doc::NodeId;
use figcraft_engine::live::Status;
use figcraft_mcp::{Backend as _, Headless};
use serde_json::{Value, json};
use tungstenite::{Bytes, Message};

use crate::test_util::{Raw, TempDir, config, join, key, live, publish, pump, same, session};

fn id_of(v: &Value) -> NodeId {
    NodeId(v["id"].as_u64().unwrap())
}

#[test]
fn publish_then_edit_and_view_together() {
    let dir = TempDir::new("share");
    let mut server = crate::start(&config(dir.path())).unwrap();
    let mut a = session("Ada");
    a.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 80, "height": 80})).unwrap();
    let addr = server.addr();
    let r = a.execute("collab.publish", &json!({"server": format!("ws://{addr}/?key={}", key(dir.path()))})).unwrap();
    assert_eq!(r["status"], "connecting");
    // Nothing changes it until it is on the server.
    let e = a.execute("shape.ellipse", &json!({"x": 0, "y": 0, "width": 10, "height": 10})).unwrap_err().to_string();
    assert!(e.contains("being published"), "{e}");
    pump(&mut [&mut a], "the publish", |s| live(s[0]) && s[0].live().published.is_some());
    let p = a.live().published.clone().unwrap();
    assert_eq!(a.docs.len(), 1, "the open tab syncs; no new tab");
    assert_eq!(a.live_summary()["readOnly"], false);
    assert!(p.edit.starts_with("figcraft://join?host=127.0.0.1:") && p.view.starts_with("figcraft://join?host=127.0.0.1:"));
    assert_ne!(p.edit, p.view);
    // Bo joins with the edit link, Cy with the view link.
    let mut b = join(&p.edit, "Bo");
    let mut c = join(&p.view, "Cy");
    pump(&mut [&mut a, &mut b, &mut c], "everyone in", |s| s.iter().all(|x| live(x)) && s[0].live().peers.len() == 2);
    assert_eq!(b.live_summary()["access"], "edit");
    assert_eq!(c.live_summary()["access"], "view");
    assert_eq!(c.live_summary()["readOnly"], true);
    assert!(same(a.doc().unwrap(), b.doc().unwrap()) && same(a.doc().unwrap(), c.doc().unwrap()));
    // Ada and Bo edit; everyone converges, Cy included.
    let rect = id_of(&a.execute("shape.rectangle", &json!({"x": 200, "y": 0, "width": 40, "height": 40})).unwrap());
    pump(&mut [&mut a, &mut b, &mut c], "Ada's rectangle at Bo", |s| s[1].doc().unwrap().contains(rect));
    b.execute("node.set", &json!({"ids": [rect.0], "props": {"name": "Card"}})).unwrap();
    pump(&mut [&mut a, &mut b, &mut c], "everyone agreeing", |s| {
        let (ad, bd, cd) = (s[0].doc().unwrap(), s[1].doc().unwrap(), s[2].doc().unwrap());
        same(ad, bd) && same(ad, cd) && cd.node(rect).is_some_and(|n| n.name == "Card")
    });
    // Cy can't change anything: commands and gestures are refused before anything is sent.
    let before = c.doc().unwrap().clone();
    let e = c.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 5, "height": 5})).unwrap_err().to_string();
    assert!(e.contains("View only"), "{e}");
    assert!(c.execute("node.set", &json!({"ids": [rect.0], "props": {"name": "Mine"}})).is_err());
    assert!(c.begin_interaction("Move").is_err());
    assert!(same(&before, c.doc().unwrap()));
    // Cy is still seen: presence goes both ways.
    let cy = c.live().info.as_ref().unwrap().me;
    c.execute("collab.cursor", &json!({"x": 12, "y": 34})).unwrap();
    pump(&mut [&mut a, &mut b, &mut c], "Cy's cursor at Ada", |s| s[0].live().presence.get(&cy).and_then(|p| p.cursor).is_some_and(|c| c.1 == 12.0));
    // A client that skips the app's check is refused by the server.
    let view = Invite::parse(&p.view).unwrap();
    let mut raw = Raw::connect(addr);
    raw.send(&Client::hello(&view.file, &view.token, "Raw", ""));
    let welcome = loop {
        if let w @ ServerMsg::Welcome { .. } = raw.next() {
            break w;
        }
    };
    let mut client = Client::join(welcome).unwrap();
    assert_eq!(client.access(), Access::View);
    let mut d = client.document().clone();
    d.node_mut(rect).unwrap().name = "Sneaky".into();
    raw.send(&client.edit(&d).unwrap().unwrap());
    loop {
        if let ServerMsg::Reject { reason, .. } = raw.next() {
            assert_eq!(reason, VIEW_ONLY);
            break;
        }
    }
    pump(&mut [&mut a], "nothing changed", |s| s[0].doc().unwrap().node(rect).is_some_and(|n| n.name == "Card"));
    // Leaving keeps a local copy.
    c.execute("collab.leave", &json!({})).unwrap();
    assert_eq!(c.live().status, Status::Off);
    assert!(c.doc().unwrap().contains(rect));
    assert_eq!(c.live_summary()["readOnly"], false, "the copy is yours to edit");
    c.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 5, "height": 5})).unwrap();
    server.stop();
}

#[test]
fn a_restart_mid_session_loses_no_confirmed_edit() {
    let dir = TempDir::new("restart");
    let mut cfg = config(dir.path());
    let mut server = crate::start(&cfg).unwrap();
    let addr = server.addr();
    let mut a = session("Ada");
    let p = publish(&mut a, dir.path(), addr);
    let mut b = join(&p.edit, "Bo");
    pump(&mut [&mut a, &mut b], "Bo in", |s| live(s[1]) && s[0].live().peers.len() == 1);
    let rect = id_of(&a.execute("shape.rectangle", &json!({"x": 10, "y": 10, "width": 40, "height": 40})).unwrap());
    pump(&mut [&mut a, &mut b], "the rectangle confirmed", |s| s[1].doc().unwrap().contains(rect));
    let (ada, bo) = (a.live().info.as_ref().unwrap().me, b.live().info.as_ref().unwrap().me);
    // The server stops: both reconnect, and what Ada makes meanwhile waits.
    server.stop();
    pump(&mut [&mut a, &mut b], "the drop", |s| s.iter().all(|x| matches!(x.live().status, Status::Reconnecting { .. })));
    let offline = id_of(&a.execute("shape.ellipse", &json!({"x": 100, "y": 10, "width": 30, "height": 30})).unwrap());
    cfg.listen = addr.to_string();
    let mut server = start_again(&cfg);
    pump(&mut [&mut a, &mut b], "everyone back with everything", |s| {
        s.iter().all(|x| live(x)) && s[1].doc().unwrap().contains(offline) && s[1].doc().unwrap().contains(rect)
    });
    assert_eq!(a.live().info.as_ref().unwrap().me, ada, "Ada resumed as herself");
    assert_eq!(b.live().info.as_ref().unwrap().me, bo, "so did Bo");
    assert!(same(a.doc().unwrap(), b.doc().unwrap()));
    // Someone new gets it all from the restarted server.
    let mut c = join(&p.view, "Cy");
    pump(&mut [&mut a, &mut b, &mut c], "Cy in", |s| live(s[2]));
    assert!(same(a.doc().unwrap(), c.doc().unwrap()));
    server.stop();
}

/// Start a server on `cfg.listen` again (the port may take a moment to come free).
fn start_again(cfg: &crate::config::Config) -> crate::Running {
    let start = std::time::Instant::now();
    loop {
        match crate::start(cfg) {
            Ok(s) => return s,
            Err(e) if start.elapsed() < Duration::from_secs(10) && e.contains("can't listen") => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => panic!("{e}"),
        }
    }
}

#[test]
fn revoked_links_stop_working_at_once() {
    let dir = TempDir::new("revoke");
    let mut server = crate::start(&config(dir.path())).unwrap();
    let addr = server.addr();
    let mut a = session("Ada");
    let p = publish(&mut a, dir.path(), addr);
    let file = Invite::parse(&p.edit).unwrap().file;
    let endpoint = Endpoint::plain(addr.to_string());
    let ask = |req: Admin| manage::request(&endpoint, &key(dir.path()), vec![req], &NetLimits::default(), Duration::from_secs(5)).unwrap().remove(0);
    let AdminReply::Link(review) = ask(Admin::CreateLink { file: file.clone(), access: Access::View, label: "Review".into() }) else { panic!() };
    let link = Invite { server: endpoint.clone(), file: file.clone(), token: review.token.clone() }.link();
    let mut b = join(&p.edit, "Bo");
    let mut c = join(&link, "Cy");
    pump(&mut [&mut a, &mut b, &mut c], "everyone in", |s| s.iter().all(|x| live(x)));
    let AdminReply::Files(files) = ask(Admin::Files) else { panic!() };
    assert_eq!((files.len(), files[0].people), (1, 3));
    // Revoked: Cy is out at once, the others stay.
    assert_eq!(ask(Admin::Revoke { file: file.clone(), link: review.link.id.clone() }), AdminReply::Done);
    pump(&mut [&mut a, &mut b, &mut c], "Cy out", |s| s[2].live().rejoinable() && s[0].live().peers.len() == 1);
    // Told as when a host stops: the session is over for Cy, whose copy stays open (no retries).
    assert!(c.message.as_deref().unwrap_or_default().contains("Sharing was stopped"), "{:?}", c.message);
    assert!(live(&b));
    // The link no longer joins.
    c.execute("collab.join", &json!({"link": link})).unwrap();
    pump(&mut [&mut c], "the refusal", |s| matches!(&s[0].live().status, Status::Failed { reason } if reason.contains("isn't valid")));
    // Managing needs the key.
    let e = manage::request(&endpoint, "WrongWrongWrongWrong00", vec![Admin::Files], &NetLimits::default(), Duration::from_secs(5)).unwrap_err();
    assert!(e.contains("wrong server key"), "{e}");
    // Removing the file ends it for everyone in it.
    assert_eq!(ask(Admin::Remove { file: file.clone() }), AdminReply::Done);
    pump(&mut [&mut a, &mut b], "everyone out", |s| {
        s.iter().all(|x| matches!(&x.live().status, Status::Failed { reason } if reason.contains("removed")))
    });
    server.stop();
}

#[test]
fn replacing_a_file_keeps_its_links_and_brings_everyone_onto_the_new_document() {
    let dir = TempDir::new("replace");
    let mut server = crate::start(&config(dir.path())).unwrap();
    let addr = server.addr();
    let mut a = session("Ada");
    let p = publish(&mut a, dir.path(), addr);
    let file = Invite::parse(&p.edit).unwrap().file;
    let endpoint = Endpoint::plain(addr.to_string());
    let ask = |req: Admin| manage::request(&endpoint, &key(dir.path()), vec![req], &NetLimits::default(), Duration::from_secs(5)).unwrap().remove(0);
    let mut b = join(&p.edit, "Bo");
    let mut c = join(&p.view, "Cy");
    pump(&mut [&mut a, &mut b, &mut c], "everyone in", |s| s.iter().all(|x| live(x)) && s[0].live().peers.len() == 2);
    let old = id_of(&a.execute("shape.ellipse", &json!({"x": 0, "y": 0, "width": 30, "height": 30})).unwrap());
    pump(&mut [&mut a, &mut b, &mut c], "the old content everywhere", |s| s.iter().all(|x| x.doc().unwrap().contains(old)));
    let AdminReply::Links(links) = ask(Admin::Links { file: file.clone() }) else { panic!() };

    // Replaced in place: the same id, renamed, its links untouched.
    let snapshot = crate::test_util::snapshot("Replaced");
    assert_eq!(ask(Admin::Replace { file: file.clone(), name: Some("Replaced".into()), snapshot: snapshot.clone() }), AdminReply::Done);
    let AdminReply::Files(files) = ask(Admin::Files) else { panic!() };
    assert!(matches!(files.as_slice(), [f] if f.id == file && f.name == "Replaced"), "{files:?}");
    assert_eq!(ask(Admin::Links { file: file.clone() }), AdminReply::Links(links));

    // Everyone connected before reconnects with the link they had and gets the new document, not
    // the old one and not a refusal.
    let mut new = figcraft_collab::Replica::from_snapshot(snapshot).unwrap().document().clone();
    new.name = "Replaced".into();
    pump(&mut [&mut a, &mut b, &mut c], "everyone on the new document", |s| s.iter().all(|x| live(x) && same(x.doc().unwrap(), &new)));
    assert!([&a, &b, &c].iter().all(|s| !s.doc().unwrap().contains(old)));
    assert_eq!(c.live_summary()["access"], "view", "the view link still only views");
    // The session goes on: an edit reaches everyone, and someone new joins with the old link.
    let rect = id_of(&b.execute("shape.rectangle", &json!({"x": 300, "y": 0, "width": 20, "height": 20})).unwrap());
    let mut d = join(&p.edit, "Di");
    pump(&mut [&mut a, &mut b, &mut c, &mut d], "the new session going on", |s| s.iter().all(|x| live(x) && x.doc().unwrap().contains(rect)));

    // What can't be replaced isn't, and says why; nobody is disconnected for it.
    let unknown = ask(Admin::Replace { file: "0000000000000000".into(), name: None, snapshot: crate::test_util::snapshot("X") });
    assert!(matches!(&unknown, AdminReply::Failed { reason } if reason.contains("isn't on the server")), "{unknown:?}");
    let bad = ask(Admin::Replace { file: file.clone(), name: None, snapshot: Vec::new() });
    assert!(matches!(bad, AdminReply::Failed { .. }), "{bad:?}");
    pump(&mut [&mut a, &mut b, &mut c, &mut d], "nobody moved", |s| s.iter().all(|x| live(x) && x.doc().unwrap().contains(rect)));

    // After a restart the replaced file, with what was made on it, is what opens.
    let last = b.doc().unwrap().clone();
    server.stop();
    let mut server = crate::start(&config(dir.path())).unwrap();
    let mut e = join(&p.view.replace(&addr.to_string(), &server.addr().to_string()), "Ed");
    pump(&mut [&mut e], "Ed in", |s| live(s[0]));
    assert!(same(e.doc().unwrap(), &last));
    server.stop();
}

#[test]
fn expired_links_stop_opening_and_say_why() {
    let dir = TempDir::new("expire");
    let mut server = crate::start(&config(dir.path())).unwrap();
    let addr = server.addr();
    let mut a = session("Ada");
    let p = publish(&mut a, dir.path(), addr);
    let file = Invite::parse(&p.edit).unwrap().file;
    let endpoint = Endpoint::plain(addr.to_string());
    let ask = |req: Admin| manage::request(&endpoint, &key(dir.path()), vec![req], &NetLimits::default(), Duration::from_secs(5)).unwrap().remove(0);
    let soon = crate::store::now() + 3600;
    let AdminReply::Link(client) = ask(Admin::create_link(&file, Access::View, "Client".into(), Some(soon))) else { panic!() };
    // Kept with the link, and shown with it; the file's other links have none.
    let AdminReply::Links(links) = ask(Admin::Links { file: file.clone() }) else { panic!() };
    let expiry = |id: &str| links.iter().find(|l| l.id == id).map(|l| l.expires);
    assert_eq!((client.link.expires, expiry(&client.link.id)), (Some(soon), Some(Some(soon))));
    assert!(links.iter().filter(|l| l.id != client.link.id).all(|l| l.expires.is_none()));
    // A time already past isn't taken.
    let past = ask(Admin::create_link(&file, Access::View, String::new(), Some(1)));
    assert!(matches!(&past, AdminReply::Failed { reason } if reason.contains("in the past")), "{past:?}");
    // Before its time it opens.
    let link = Invite { server: endpoint.clone(), file: file.clone(), token: client.token.clone() }.link();
    let mut c = join(&link, "Cy");
    pump(&mut [&mut a, &mut c], "Cy in", |s| s.iter().all(|x| live(x)));
    // Its time comes while the server runs: the link no longer opens, and whoever tries is told
    // why; a link without an expiry opens.
    crate::store::set_date(dir.path(), soon);
    let mut d = session("Di");
    d.execute("collab.join", &json!({"link": link})).unwrap();
    let when = format!("expired on {}", message::utc_date(soon));
    pump(&mut [&mut d], "the refusal", |s| matches!(&s[0].live().status, Status::Failed { reason } if reason.contains(&when)));
    let mut e = join(&p.view, "Eve");
    pump(&mut [&mut a, &mut e], "Eve in", |s| live(s[1]));
    server.stop();
}

#[test]
fn fuzzed_frames_dont_hurt_the_server() {
    let dir = TempDir::new("fuzz");
    // Open to the public, so publishing without the key and owner tokens are fuzzed too (with
    // rates high enough that the noise gets in).
    let cfg = crate::config::Config { open_publish: true, connects_per_minute: 100_000, messages_per_second: 100_000, ..config(dir.path()) };
    let mut server = crate::start(&cfg).unwrap();
    let addr = server.addr();
    let mut a = session("Ada");
    let p = publish(&mut a, dir.path(), addr);
    let edit = Invite::parse(&p.edit).unwrap();
    let valid: Vec<Vec<u8>> = [
        Client::hello(&edit.file, &edit.token, "Fuzz", ""),
        ClientMsg::Manage(message::Manage { protocol: message::PROTOCOL, key: key(dir.path()), client_version: String::new() }),
        ClientMsg::Admin(Admin::Links { file: "0000000000000000".into() }),
        ClientMsg::OpenLibrary(message::OpenLibrary {
            protocol: message::PROTOCOL,
            file: edit.file.clone(),
            token: edit.token.clone(),
            client_version: String::new(),
        }),
        ClientMsg::Library(message::LibraryReq::Fetch {
            have: None,
            usage: Some(message::Usage { file: "Fuzz".into(), components: vec![(NodeId(1), 2)] }),
        }),
        ClientMsg::OpenPlugins(message::OpenPlugins { protocol: message::PROTOCOL, key: String::new(), client_version: String::new() }),
        ClientMsg::Plugins(message::PluginReq::List { query: "tiny".into() }),
        ClientMsg::OpenHosting(message::OpenHosting {
            protocol: message::PROTOCOL,
            client_version: String::new(),
            file: String::new(),
            owner: String::new(),
        }),
        ClientMsg::OpenHosting(message::OpenHosting {
            protocol: message::PROTOCOL,
            client_version: String::new(),
            file: edit.file.clone(),
            owner: "AAAAAAAAAAAAAAAAAAAAAA".into(),
        }),
        ClientMsg::Admin(Admin::Publish {
            name: "Fuzz".into(),
            snapshot: figcraft_collab::Replica::new(figcraft_doc::Document::new("F")).snapshot().unwrap(),
        }),
        ClientMsg::Admin(Admin::Rename { file: edit.file.clone(), name: "Fuzzed".into() }),
        ClientMsg::Admin(Admin::Listing),
        ClientMsg::Admin(Admin::Block { ip: "203.0.113.1".into() }),
        ClientMsg::Report { reason: "fuzz".into() },
        ClientMsg::Plugins(message::PluginReq::Fetch { id: "org.example.tiny".into(), version: None }),
        ClientMsg::Plugins(message::PluginReq::Publish {
            bundle: figcraft_plugin::bundle::Bundle { manifest: "{}".into(), wasm: b"\0asm".to_vec(), assets: Vec::new() }.encode(),
        }),
        ClientMsg::Ping,
    ]
    .iter()
    .map(|m| message::encode(m).unwrap())
    .collect();
    let mut rng = Rng::new(11);
    for round in 0..80 {
        let Ok(s) = TcpStream::connect(addr) else { continue };
        let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
        let Ok((mut ws, _)) = tungstenite::client::client(format!("ws://{addr}/"), s) else { continue };
        for _ in 0..1 + rng.below(3) {
            let mut bytes = rng.pick(&valid).cloned().unwrap_or_default();
            if round % 5 == 0 {
                bytes = vec![0x5A; 100_000];
            }
            for _ in 0..1 + rng.below(4) {
                if bytes.is_empty() {
                    break;
                }
                let i = rng.below(bytes.len());
                match rng.below(3) {
                    0 => bytes[i] = rng.next_u64() as u8,
                    1 => bytes.insert(i, rng.next_u64() as u8),
                    _ => bytes.truncate(i.max(1)),
                }
            }
            let frame =
                if round % 7 == 0 { Message::Text(String::from_utf8_lossy(&bytes).into_owned().into()) } else { Message::Binary(Bytes::from(bytes)) };
            if ws.send(frame).is_err() {
                break;
            }
        }
        // read() returns Result<Message>, not a lock guard; the fuzz loop ends here on purpose and
        // the close frame from the server is not interesting.
        let _ = ws.read(); // NOSONAR
    }
    // Still serving, the file intact.
    let mut b = join(&p.edit, "Bo");
    pump(&mut [&mut a, &mut b], "Bo in after the noise", |s| live(s[1]) && live(s[0]));
    assert!(same(a.doc().unwrap(), b.doc().unwrap()));
    server.stop();
}

#[test]
fn shared_branches_sync_and_survive_a_server_restart() {
    let dir = TempDir::new("branches");
    let mut cfg = config(dir.path());
    let mut server = crate::start(&cfg).unwrap();
    let addr = server.addr();
    let mut a = session("Ada");
    let base_rect = id_of(&a.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 80, "height": 80})).unwrap());
    let p = publish(&mut a, dir.path(), addr);
    let mut b = join(&p.edit, "Bo");
    pump(&mut [&mut a, &mut b], "both live with shared branches", |s| {
        live(s[0]) && live(s[1]) && s[0].live().shared_branches && s[1].live().shared_branches
    });
    let b_main = b.active;
    // Bo creates a branch, adds a new shape and renames the existing one.
    let branch_id = b.execute("branch.create", &json!({"name": "New Card"})).unwrap()["id"].as_str().unwrap().to_string();
    let card = id_of(&b.execute("shape.rectangle", &json!({"x": 120, "y": 20, "width": 100, "height": 60})).unwrap());
    b.execute("node.set", &json!({"ids": [base_rect.0], "props": {"name": "Base From Branch"}})).unwrap();
    pump(&mut [&mut a, &mut b], "Ada receives Bo's branch and edits", |s| {
        s[0].docs[0]
            .branches
            .iter()
            .any(|br| br.id == branch_id && br.head.contains(card) && br.head.node(base_rect).is_some_and(|n| n.name == "Base From Branch"))
    });
    assert!(!a.doc().unwrap().contains(card), "main stays clean until merged");
    // Switch Bo back to main before checking reconnect status on main.
    b.execute("doc.switch", &json!({"index": b_main})).unwrap();
    // Restart the server: the branch and its edits must survive on disk.
    server.stop();
    pump(&mut [&mut a, &mut b], "reconnecting", |s| s.iter().all(|x| matches!(x.live().status, Status::Reconnecting { .. })));
    cfg.listen = addr.to_string();
    let mut server = start_again(&cfg);
    pump(&mut [&mut a, &mut b], "back after restart", |s| s.iter().all(|x| live(x) && x.live().shared_branches));
    // A brand-new participant Cy joins after the restart and gets the branch too.
    let mut c = join(&p.edit, "Cy");
    pump(&mut [&mut a, &mut b, &mut c], "Cy receives branch after restart", |s| {
        live(s[2]) && s[2].ds().is_ok_and(|d| d.branches.iter().any(|br| br.id == branch_id && br.head.contains(card)))
    });
    // Ada reviews and merges Bo's branch into main.
    assert_eq!(a.execute("branch.merge", &json!({"id": branch_id})).unwrap()["merged"], true);
    pump(&mut [&mut a, &mut b, &mut c], "everyone converges after merge", |s| {
        s.iter().all(|x| x.doc().unwrap().contains(card))
            && s[1].ds().is_ok_and(|d| d.branches.iter().any(|br| br.id == branch_id && br.state == figcraft_engine::branches::BranchState::Merged))
            && s[2].ds().is_ok_and(|d| d.branches.iter().any(|br| br.id == branch_id && br.state == figcraft_engine::branches::BranchState::Merged))
    });
    assert_eq!(c.doc().unwrap().node(base_rect).unwrap().name, "Base From Branch");
    assert!(same(a.doc().unwrap(), b.doc().unwrap()) && same(a.doc().unwrap(), c.doc().unwrap()));
    server.stop();
}

/// The names in branch `id`'s history as `s` has it.
fn branch_history(s: &figcraft_engine::Session, id: &str) -> Vec<String> {
    let Some(main) = s.docs.iter().find(|d| d.branches.iter().any(|b| b.id == id)).map(|d| d.uid) else { return Vec::new() };
    let branches = figcraft_engine::branches::current(s, main);
    branches.iter().find(|b| b.id == id).map(|b| b.versions.iter().map(|v| v.name.clone()).collect()).unwrap_or_default()
}

#[test]
fn shared_branch_histories_sync_and_survive_a_server_restart() {
    let dir = TempDir::new("branch-versions");
    let mut cfg = config(dir.path());
    let mut server = crate::start(&cfg).unwrap();
    let addr = server.addr();
    let mut a = session("Ada");
    a.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 80, "height": 80})).unwrap();
    let p = publish(&mut a, dir.path(), addr);
    let mut b = join(&p.edit, "Bo");
    pump(&mut [&mut a, &mut b], "both live with shared branch histories", |s| {
        s.iter().all(|x| live(x) && x.live().shared_branches && x.live().shared_versions)
    });
    // Bo saves a version on his new branch; Ada renames it on hers.
    let id = b.execute("branch.create", &json!({"name": "Explore"})).unwrap()["id"].as_str().unwrap().to_string();
    b.execute("file.saveVersion", &json!({"name": "Bo's first"})).unwrap();
    pump(&mut [&mut a, &mut b], "Ada gets Bo's versions", |s| branch_history(s[0], &id) == ["Branch created", "Bo's first"]);
    a.execute("branch.open", &json!({"id": id})).unwrap();
    a.execute("version.rename", &json!({"index": 1, "name": "Reviewed"})).unwrap();
    let want = ["Branch created", "Reviewed"];
    pump(&mut [&mut a, &mut b], "Bo gets Ada's rename", |s| branch_history(s[1], &id) == want);
    // Back on the main tabs, whose session the status is of.
    for s in [&mut a, &mut b] {
        let main = figcraft_engine::branches::file_tab(s);
        s.execute("doc.switch", &json!({"index": main})).unwrap();
    }
    // The server keeps them on disk.
    server.stop();
    pump(&mut [&mut a, &mut b], "reconnecting", |s| s.iter().all(|x| matches!(x.live().status, Status::Reconnecting { .. })));
    cfg.listen = addr.to_string();
    let mut server = start_again(&cfg);
    pump(&mut [&mut a, &mut b], "back after restart", |s| s.iter().all(|x| live(x) && x.live().shared_versions));
    // Cy joins after the restart: the history comes by name, each version's contents when Cy
    // opens it.
    let mut c = join(&p.edit, "Cy");
    pump(&mut [&mut a, &mut b, &mut c], "Cy sees the branch", |s| s[2].docs.iter().any(|d| d.branches.iter().any(|b| b.id == id)));
    c.execute("branch.open", &json!({"id": id})).unwrap();
    let names = |s: &figcraft_engine::Session| s.remote_versions().iter().map(|v| v.name.clone()).collect::<Vec<_>>();
    pump(&mut [&mut a, &mut b, &mut c], "Cy gets the branch's history by name", |s| names(s[2]) == want);
    assert!(branch_history(&c, &id).is_empty(), "no version's contents came with the join");
    for version in c.remote_versions().to_vec() {
        c.fetch_version(&version.id);
    }
    pump(&mut [&mut a, &mut b, &mut c], "Cy loads each version", |s| branch_history(s[2], &id) == want);
    assert_eq!(branch_history(&a, &id), want);
    assert_eq!(branch_history(&b, &id), want);
    server.stop();
}

#[test]
fn main_versions_are_shared_survive_a_restart_and_an_owner_save_disconnects_nobody() {
    let dir = TempDir::new("main-versions");
    let mut cfg = config(dir.path());
    let mut server = crate::start(&cfg).unwrap();
    let addr = server.addr();
    let mut a = session("Ada");
    a.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 80, "height": 80})).unwrap();
    let p = publish(&mut a, dir.path(), addr);
    let file = Invite::parse(&p.edit).unwrap().file;
    let endpoint = Endpoint::plain(addr.to_string());
    let ask = |req: Admin| manage::request(&endpoint, &key(dir.path()), vec![req], &NetLimits::default(), Duration::from_secs(5)).unwrap().remove(0);
    let mut b = join(&p.edit, "Bo");
    pump(&mut [&mut a, &mut b], "both live with shared histories", |s| s.iter().all(|x| live(x) && x.live().shared_versions));
    let main_versions = |s: &figcraft_engine::Session| s.ds().unwrap().versions.iter().map(|v| v.name.clone()).collect::<Vec<_>>();
    // Ada saves a version of main by hand; the server's owner saves one while both are in.
    a.execute("file.saveVersion", &json!({"name": "By hand"})).unwrap();
    pump(&mut [&mut a, &mut b], "Bo gets Ada's version of main", |s| main_versions(s[1]) == ["By hand"]);
    let request = message::DesignRequest {
        action: "commit".into(),
        branch: String::new(),
        name: "From the owner".into(),
        version: "owner-1".into(),
        time: 1,
        base: Vec::new(),
        head: Vec::new(),
    };
    assert!(matches!(ask(Admin::Design { file: file.clone(), request }), AdminReply::Design(_)));
    // It arrives whole, as a version saved in the session: a reconnect would bring it by name only.
    let want = ["By hand", "From the owner"];
    pump(&mut [&mut a, &mut b], "everyone gets the owner's version", |s| s.iter().all(|x| main_versions(x) == want));
    // Both are on the server's disk: someone joining after a restart sees them.
    server.stop();
    cfg.listen = addr.to_string();
    let mut server = start_again(&cfg);
    let mut c = join(&p.edit, "Cy");
    let names = |s: &figcraft_engine::Session| s.remote_versions().iter().map(|v| v.name.clone()).collect::<Vec<_>>();
    pump(&mut [&mut c], "Cy gets main's history by name", |s| live(s[0]) && names(s[0]) == want);
    server.stop();
}

/// A new session saves versions on main and on a branch; the file is opened again in another, as
/// after quitting: every version is listed in the order saved, and each can be viewed, restored,
/// compared, renamed and deleted though only the server has what it holds.
#[test]
fn saved_versions_open_after_reopening_the_file() {
    let dir = TempDir::new("reopened-versions");
    let mut server = crate::start(&config(dir.path())).unwrap();
    let mut a = session("Ada");
    let rect = id_of(&a.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 80, "height": 80})).unwrap());
    let p = publish(&mut a, dir.path(), server.addr());
    pump(&mut [&mut a], "shared histories", |s| s[0].live().shared_versions && s[0].live().shared_branches);
    let mut watching = join(&p.edit, "Watching");
    pump(&mut [&mut a, &mut watching], "someone else in", |s| live(s[1]) && s[1].live().shared_versions);
    let save = |s: &mut figcraft_engine::Session, name: &str| {
        s.execute("node.set", &json!({"id": rect.0, "props": {"name": name}})).unwrap();
        s.execute("file.saveVersion", &json!({"name": name, "description": format!("About {name}")})).unwrap();
    };
    for name in ["One", "Two", "Three"] {
        save(&mut a, name);
    }
    let branch = a.execute("branch.create", &json!({"name": "Explore"})).unwrap()["id"].as_str().unwrap().to_string();
    save(&mut a, "On the branch");
    save(&mut a, "Later on the branch");
    pump(&mut [&mut a, &mut watching], "the server has them all", |s| {
        live(s[1]) && s[1].version_history().len() == 3 && branch_history(s[1], &branch) == ["Branch created", "On the branch", "Later on the branch"]
    });
    drop(a);
    drop(watching);

    // An agent: each command finds what it asks for in one call.
    let mut agent = Headless::with_session(join(&p.edit, "Agent"));
    let mut run = |cmd: &str, params: Value| agent.call("engine.execute", json!({"command": cmd, "params": params}));
    let started = std::time::Instant::now();
    while run("collab.peers", json!({})).unwrap()["status"] != "live" {
        assert!(started.elapsed() < Duration::from_secs(20), "timed out joining");
        std::thread::sleep(Duration::from_millis(5));
    }
    let listed = |v: &Value| v.as_array().unwrap().iter().map(|v| v["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let layer = json!({"id": rect.0});
    let all = run("version.list", json!({})).unwrap();
    assert_eq!(listed(&all), ["One", "Two", "Three"]);
    assert!(all.as_array().unwrap().iter().all(|v| v["loaded"] == false), "only the server has them: {all}");
    assert_eq!(all[1]["description"], "About Two");
    run("version.preview", json!({"id": all[0]["id"]})).unwrap();
    assert_eq!(run("node.get", layer.clone()).unwrap()["name"], "One");
    run("version.exitPreview", json!({})).unwrap();
    run("version.restore", json!({"id": all[1]["id"]})).unwrap();
    assert_eq!(run("node.get", layer.clone()).unwrap()["name"], "Two");
    let all = run("version.list", json!({})).unwrap();
    assert_eq!(listed(&all), ["One", "Two", "Three", "Autosave"], "loading some keeps the order; what was there is kept first");
    assert_eq!(run("version.compare", json!({"from": all[2]["id"]})).unwrap()["modified"], 1, "Three against the restored Two");
    // And on the branch, renaming one and deleting another.
    run("branch.open", json!({"id": branch})).unwrap();
    let all = run("version.list", json!({})).unwrap();
    assert_eq!(listed(&all), ["Branch created", "On the branch", "Later on the branch"]);
    run("version.restore", json!({"id": all[1]["id"]})).unwrap();
    assert_eq!(run("node.get", layer).unwrap()["name"], "On the branch");
    run("version.rename", json!({"id": all[2]["id"], "name": "Renamed"})).unwrap();
    run("version.delete", json!({"id": all[0]["id"]})).unwrap();
    assert_eq!(listed(&run("version.list", json!({})).unwrap()), ["On the branch", "Renamed"]);

    // The window's session, where nothing waits: the command asks the server, and finds it the
    // next time. It has the agent's changes.
    let mut b = join(&p.edit, "Bo");
    let names = |s: &figcraft_engine::Session| s.version_history().into_iter().map(|v| v.name).collect::<Vec<_>>();
    pump(&mut [&mut b], "main's history", |s| live(s[0]) && names(s[0]) == ["One", "Two", "Three", "Autosave"]);
    let three = b.version_history()[2].id.clone();
    let e = b.execute("version.restore", &json!({"id": three})).unwrap_err().to_string();
    assert!(e.contains("is loading from the file's server"), "{e}");
    pump(&mut [&mut b], "Three", |s| s[0].version_history()[2].loaded);
    b.execute("version.restore", &json!({"id": three})).unwrap();
    assert_eq!(b.doc().unwrap().node(rect).unwrap().name, "Three");
    b.execute("branch.open", &json!({"id": branch})).unwrap();
    pump(&mut [&mut b], "the branch's history", |s| names(s[0]) == ["On the branch", "Renamed"]);
    server.stop();
}
