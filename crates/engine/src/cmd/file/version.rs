use super::{Arc, DocState, Document, EngineError, Result, Session, Value, Version, bad, boolean, get, json, ok, req_index, string};
use crate::live::ListedVersion;

/// `v` at `index` of the whole history, as commands return it.
fn listed_json(index: usize, v: &ListedVersion) -> Value {
    let mut j = json!({"id": v.id, "index": index, "name": v.name, "description": v.description, "time": v.time});
    if v.auto {
        j["auto"] = json!(true);
    }
    if !v.loaded {
        j["loaded"] = json!(false);
    }
    j
}

/// Version `id` of the open tab's history, as commands return it (null when it isn't in it).
pub(super) fn version_json(s: &Session, id: &str) -> Value {
    s.version_history().iter().enumerate().find(|(_, v)| v.id == id).map_or(Value::Null, |(i, v)| listed_json(i, v))
}

/// Autosaves kept per file; older ones make room for new ones.
pub const MAX_AUTOSAVES: usize = 20;

/// `version.autosave`: a checkpoint of a document with unsaved changes since the last version.
pub(super) fn autosave(s: &mut Session, _: &Value) -> Result<Value> {
    let auto_save = s.prefs.auto_save;
    // A vector edit click that may still be a double-click's first shows a point that may not
    // stay: the checkpoint waits for it (`deferred`), and the app asks again.
    if s.click_pending_in(s.ds()?.uid) {
        return Ok(json!({"saved": false, "deferred": true}));
    }
    let ds = s.ds()?;
    // A file that saves itself is rarely unsaved: edits since it was opened count then.
    let edited = ds.is_dirty() || (auto_save && !ds.history.undo.is_empty());
    if ds.preview.is_some() || !edited || !ds.changed_since_checkpoint() {
        return Ok(json!({"saved": false}));
    }
    let on_server = room_for_version(s, 1);
    Ok(match add_version(s.ds_mut()?, AUTOSAVE, "", true, on_server) {
        Some(id) => json!({"saved": true, "version": version_json(s, &id)}),
        None => json!({"saved": false}),
    })
}

/// What checkpoints are called.
const AUTOSAVE: &str = "Autosave";

/// Make room for `new` versions in the history of the open main file when versions that are on the
/// server only fill it: its oldest autosaves go, as loaded ones do in [`add_version`]. Returns how
/// many versions are on the server only.
fn room_for_version(s: &mut Session, new: usize) -> usize {
    let Ok(ds) = s.ds() else { return 0 };
    if ds.branch_of.is_none() {
        let uid = ds.uid;
        let over = (ds.versions.len() + s.remote_versions().len() + new).saturating_sub(figcraft_format::MAX_VERSIONS);
        let oldest: Vec<ListedVersion> = s.version_history().into_iter().filter(|v| v.auto).take(over).collect();
        for v in oldest.iter().filter(|v| !v.loaded && oldest.len() == over) {
            if s.delete_remote_version(uid, "", &v.id).is_err() {
                break;
            }
        }
    }
    s.remote_versions().len()
}

/// Add a version of `ds`'s document as it is now (`auto`: a checkpoint) and return its id. The
/// oldest autosave makes room when the autosaves or the history are full; versions the user named
/// are never dropped, so a history full of them takes nothing (None). `on_server`: how many of its
/// versions are on the server only, which count too.
pub(crate) fn add_version(ds: &mut DocState, name: &str, description: &str, auto: bool, on_server: usize) -> Option<String> {
    let max = figcraft_format::MAX_VERSIONS.saturating_sub(on_server);
    let autos = ds.versions.iter().filter(|v| v.auto).count();
    if ((auto && autos >= MAX_AUTOSAVES) || ds.versions.len() >= max)
        && let Some(oldest) = ds.versions.iter().position(|v| v.auto)
    {
        ds.versions_mut().remove(oldest);
    }
    if ds.versions.len() >= max {
        return None;
    }
    let mut v = snapshot_version(ds, name, description);
    v.auto = auto;
    let id = v.id.clone();
    ds.versions_mut().push(v);
    ds.mark_checkpoint(id.clone());
    Some(id)
}

/// Before the document is replaced (a restore, a merge): keep it in the history as it is, unless
/// it is what the last version saved or restored holds and that version is still there.
/// `on_server`: see [`add_version`].
pub(crate) fn keep_in_history(ds: &mut DocState, on_server: usize) {
    if ds.branch_of.is_none() && ds.current_version().is_none() {
        add_version(ds, AUTOSAVE, "", true, on_server);
    }
}

/// The oldest autosaves (ids) a merge can drop to fit both designs, excluding main's checkpoint:
/// those of `on_server` (versions of `ds` on the server only) first, as they were saved before it
/// was opened.
pub(crate) fn merge_evictions(ds: &DocState, on_server: &[ListedVersion]) -> Result<Vec<String>> {
    let checkpoint = ds.current_version();
    let needed = (ds.versions.len() + on_server.len() + 1 + usize::from(checkpoint.is_none())).saturating_sub(figcraft_format::MAX_VERSIONS);
    let here = ds.versions.iter().filter(|v| v.auto && checkpoint.is_none_or(|c| c.id != v.id)).map(|v| &v.id);
    let evict: Vec<String> = on_server.iter().filter(|v| v.auto).map(|v| &v.id).chain(here).take(needed).cloned().collect();
    if evict.len() < needed {
        return Err(EngineError::Disabled(
            "branch.merge".into(),
            format!("the version history is full ({} versions): delete old versions first", figcraft_format::MAX_VERSIONS),
        ));
    }
    Ok(evict)
}

/// A version of `ds`'s document as it is now, opening on the page shown.
fn snapshot_version(ds: &DocState, name: &str, description: &str) -> Version {
    let mut snap = ds.doc.clone();
    if snap.current_page != Some(ds.page) {
        Arc::make_mut(&mut snap).current_page = Some(ds.page);
    }
    // On a branch tab the id ends in the tab's client id: people saving versions of a shared branch
    // in a live session at the same moment never make the same id.
    let suffix = ds.branch_of.as_ref().map_or_else(String::new, |_| format!("-{:x}", ds.doc.client_id()));
    let id = unique_id(|id| ds.versions.iter().any(|v| v.id.strip_suffix(suffix.as_str()) == Some(id)));
    Version::new(format!("{id}{suffix}"), name, description, crate::cmd::comment::now_secs(), snap)
}

/// The open tab's history, or only the versions in `only` (ids).
pub(super) fn version_list(s: &Session, only: Option<&[String]>) -> Result<Value> {
    let previewing = s.ds()?.preview.as_ref().map(|p| p.id.as_str());
    Ok(Value::Array(
        s.version_history()
            .iter()
            .enumerate()
            .filter(|(_, v)| only.is_none_or(|ids| ids.contains(&v.id)))
            .map(|(i, v)| {
                let mut j = listed_json(i, v);
                if previewing == Some(v.id.as_str()) {
                    j["previewing"] = json!(true);
                }
                j
            })
            .collect(),
    ))
}

/// `version.list {layer}`: the versions that changed the layer, which takes every version's contents.
pub(super) fn layer_versions(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "version.list";
    let layer = crate::params::req_id(CMD, p, "layer")?;
    s.ds()?.doc.get(layer)?;
    for id in s.remote_versions().iter().map(|v| v.id.clone()).collect::<Vec<_>>() {
        here(CMD, s, &id)?;
    }
    let ds = s.ds()?;
    let ids: Vec<String> = crate::devcompare::focused_versions(&ds.versions, layer).map(|i| ds.versions[i].id.clone()).collect();
    version_list(s, Some(&ids))
}

/// The version of the whole history (see [`Session::version_history`]) named by `id`, else by
/// `index` (validated: never negative, never past the end).
fn named_version(cmd: &str, s: &Session, p: &Value) -> Result<ListedVersion> {
    s.ds()?;
    let mut history = s.version_history();
    if let Some(id) = string(p, "id") {
        let i = history.iter().position(|v| v.id == id).ok_or_else(|| bad(cmd, format!("no version `{id}`")))?;
        return Ok(history.swap_remove(i));
    }
    if get(p, "index").is_none() {
        return Err(bad(cmd, "pass the version's `id` or `index`"));
    }
    let i = req_index(cmd, p, "index")?;
    if i < history.len() { Ok(history.swap_remove(i)) } else { Err(bad(cmd, format!("no version at index {i}"))) }
}

/// Where version `id` is in the open tab's `versions`. One on the server only is asked for, and the
/// command refused until it is here.
pub(crate) fn here(cmd: &str, s: &mut Session, id: &str) -> Result<usize> {
    if let Some(i) = s.ds()?.versions.iter().position(|v| v.id == id) {
        return Ok(i);
    }
    let Some(name) = s.remote_versions().iter().find(|v| v.id == id).map(|v| v.name.clone()) else {
        return Err(bad(cmd, format!("no version `{id}`")));
    };
    let why = s.version_unavailable(id).map(|why| format!("version “{name}” couldn't be loaded: {why}"));
    s.fetch_version(id);
    Err(EngineError::Disabled(
        cmd.into(),
        why.unwrap_or_else(|| format!("version “{name}” is loading from the file's server: run the command again in a moment")),
    ))
}

/// [`here`] for the version `p` names.
pub(super) fn version_index(cmd: &str, s: &mut Session, p: &Value) -> Result<usize> {
    let id = named_version(cmd, s, p)?.id;
    here(cmd, s, &id)
}

/// The versions command `cmd` with `p` reads whose contents are on the server only (ids): a caller
/// that can wait asks for them first ([`Session::fetch_version`]).
pub fn versions_to_load(s: &Session, cmd: &str, p: &Value) -> Vec<String> {
    let wanted: Vec<String> = match cmd {
        "version.preview" | "version.restore" | "version.rename" | "version.duplicate" => {
            named_version(cmd, s, p).map(|v| v.id).into_iter().collect()
        }
        "version.compare" => ["from", "to"].iter().filter_map(|k| compare_side(cmd, s, p, k).ok().flatten()).collect(),
        "version.list" if get(p, "layer").is_some() => s.remote_versions().iter().map(|v| v.id.clone()).collect(),
        "dev.compare" => string(p, "version").into_iter().collect(),
        _ => Vec::new(),
    };
    wanted.into_iter().filter(|id| s.remote_versions().iter().any(|v| v.id == *id)).collect()
}

pub(crate) fn read_version(v: &Version) -> Result<Arc<Document>> {
    v.document().map_err(|e| EngineError::Other(format!("version “{}” can't be read: {e}", v.name)))
}

/// A new version or branch id: the time in milliseconds (hex), not `taken`.
pub(crate) fn unique_id(taken: impl Fn(&str) -> bool) -> String {
    let mut n = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    loop {
        let id = format!("{n:x}");
        if !taken(&id) {
            return id;
        }
        n = n.wrapping_add(1);
    }
}

/// Whether the active tab is a branch shared in a live session. A version removed from its history
/// is deleted for everyone by id, even when someone named that autosave in a change not yet received
/// here, so autosaves are not removed in bulk or to make room in that history.
fn shared_branch_tab(s: &Session) -> Result<bool> {
    Ok(s.ds()?.branch_of.as_ref().is_some_and(|(main, id)| s.live_branch_history_shared(*main, id)))
}

/// `file.saveVersion`; on a branch tab the version goes into the branch's own history. A full
/// history makes room by dropping its oldest autosave (except on a shared branch,
/// [`shared_branch_tab`]); only one full of named versions refuses.
pub(super) fn save_version(s: &mut Session, p: &Value) -> Result<Value> {
    let shared = shared_branch_tab(s)?;
    let on_server = room_for_version(s, 1);
    let ds = s.ds_mut()?;
    let full = || {
        EngineError::Disabled(
            "file.saveVersion".into(),
            format!("the version history is full ({} versions): delete old versions first", figcraft_format::MAX_VERSIONS),
        )
    };
    let saved = ds.versions.len() + on_server;
    if shared && saved >= figcraft_format::MAX_VERSIONS {
        return Err(full());
    }
    let name = string(p, "name").map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Version {}", saved + 1));
    let description = string(p, "description").unwrap_or_default();
    // The version opens on the page shown when it was saved.
    let id = add_version(ds, &name, description.trim(), false, on_server).ok_or_else(full)?;
    Ok(version_json(s, &id))
}

/// `version.delete`: the version `id` or `index` names (→ `{ok}`), or with `auto: true` every
/// autosave, only those saved at least `olderThan` days ago when given (→ `{deleted}`). Every
/// parameter is checked before anything is deleted. A shared branch refuses `auto: true`
/// ([`shared_branch_tab`]).
pub(super) fn delete_version(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "version.delete";
    let shared = shared_branch_tab(s)?;
    // Every command takes `ids` (layers); versions are named by `id` or `index` only.
    if get(p, "ids").is_some() {
        return Err(bad(CMD, "pass the version's `id` or `index`, or `auto: true`, not `ids`"));
    }
    // A JSON boolean only: lenient parsing would read `-1` as true and delete every autosave.
    let auto = match get(p, "auto") {
        None => false,
        Some(a) => a.as_bool().ok_or_else(|| bad(CMD, "`auto` must be true or false"))?,
    };
    if !auto {
        if p.get("olderThan").is_some() {
            return Err(bad(CMD, "`olderThan` only goes with `auto: true`"));
        }
        let v = named_version(CMD, s, p)?;
        if !v.loaded {
            let ds = s.ds()?;
            let (main, branch) = ds.branch_of.clone().unwrap_or((ds.uid, String::new()));
            s.delete_remote_version(main, &branch, &v.id).map_err(|why| EngineError::Disabled(CMD.into(), why.into()))?;
            return ok();
        }
        let i = here(CMD, s, &v.id)?;
        let ds = s.ds_mut()?;
        let v = ds.versions_mut().remove(i);
        if ds.preview.as_ref().is_some_and(|pv| pv.id == v.id) {
            ds.end_preview();
        }
        return ok();
    }
    if get(p, "id").is_some() || get(p, "index").is_some() {
        return Err(bad(CMD, "pass the version's `id` or `index`, or `auto: true`, not both"));
    }
    let days = match p.get("olderThan") {
        None => 0.0,
        // A JSON number only: lenient parsing would read `false` as 0 and delete every autosave.
        Some(d) => d.as_f64().filter(|d| *d >= 0.0).ok_or_else(|| bad(CMD, "`olderThan` must be a number of days, 0 or more"))?,
    };
    if shared {
        return Err(EngineError::Disabled(
            CMD.into(),
            "a branch shared in a live session deletes its autosaves one at a time: pass the version's `id` or `index`".into(),
        ));
    }
    let now = crate::cmd::comment::now_secs();
    let old = |auto: bool, time: u64| auto && now.saturating_sub(time) as f64 >= days * 86_400.0;
    let gone = |v: &Version| old(v.auto, v.time);
    let uid = s.ds()?.uid;
    let on_server: Vec<String> = s.remote_versions().iter().filter(|v| old(v.auto, v.time)).map(|v| v.id.clone()).collect();
    for id in &on_server {
        s.delete_remote_version(uid, "", id).map_err(|why| EngineError::Disabled(CMD.into(), why.into()))?;
    }
    let ds = s.ds_mut()?;
    let deleted = ds.versions.iter().filter(|v| gone(v)).count();
    if deleted > 0 {
        if ds.preview.as_ref().is_some_and(|pv| ds.versions.iter().any(|v| v.id == pv.id && gone(v))) {
            ds.end_preview();
        }
        ds.versions_mut().retain(|v| !gone(v));
    }
    Ok(json!({"deleted": deleted + on_server.len()}))
}

/// One side of `version.compare`: the version `p[key]` names (an id or an index), or the current
/// file (`None`) when it is left out, null or `"current"`.
fn compare_side(cmd: &str, s: &Session, p: &Value, key: &str) -> Result<Option<String>> {
    let history = s.version_history();
    match get(p, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s == "current" => Ok(None),
        Some(Value::String(id)) if history.iter().any(|v| v.id == *id) => Ok(Some(id.clone())),
        Some(Value::String(id)) => Err(bad(cmd, format!("no version `{id}`"))),
        Some(Value::Number(_)) => {
            let i = req_index(cmd, p, key)?;
            history.get(i).map(|v| Some(v.id.clone())).ok_or_else(|| bad(cmd, format!("{key}: no version at index {i}")))
        }
        Some(_) => Err(bad(cmd, format!("{key}: a version id or index (version.list), or \"current\""))),
    }
}

/// `version.compare`: every layer that changed between two saved versions, or between a version
/// and the file as it is now (the document itself, also while another version is shown). Reads only.
pub(super) fn compare_versions(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "version.compare";
    s.ds()?;
    if get(p, "from").is_none() {
        return Err(bad(CMD, "pass `from`: the version id or index to compare from (version.list)"));
    }
    let (from, to) = (compare_side(CMD, s, p, "from")?, compare_side(CMD, s, p, "to")?);
    // Both are asked for before either refuses the command.
    let found: Vec<Result<usize>> = [&from, &to].into_iter().flatten().map(|id| here(CMD, s, id)).collect();
    found.into_iter().collect::<Result<Vec<_>>>()?;
    let ds = s.ds()?;
    let side = |id: &Option<String>| -> Result<(Arc<Document>, Value)> {
        match ds.versions.iter().find(|v| Some(&v.id) == id.as_ref()) {
            Some(v) => Ok((read_version(v)?, version_json(s, &v.id))),
            None => Ok((ds.document_itself().clone(), Value::Null)),
        }
    };
    let ((before, from_json), (after, to_json)) = (side(&from)?, side(&to)?);
    let cmp = crate::devcompare::compare_docs(&before, &after);
    let mut out = serde_json::to_value(cmp).unwrap_or(Value::Null);
    if let Some(o) = out.as_object_mut() {
        // Whole documents: no compared layer, and both sides are always known.
        o.remove("id");
        o.remove("snapshot");
    }
    out["from"] = from_json;
    out["to"] = to_json;
    if boolean(p, "show") == Some(true) {
        let data = json!({"from": from, "to": to});
        s.request_ui("view.versionCompare", data);
    }
    Ok(out)
}

pub(super) fn restore_version(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "version.restore";
    // Refused before anything goes into the history.
    if let Some(why) = s.live_read_only(s.ds()?.uid) {
        return Err(EngineError::Disabled(CMD.into(), why.into()));
    }
    let i = version_index(CMD, s, p)?;
    let v = s.ds()?.versions.get(i).ok_or_else(|| bad(CMD, "no such version"))?;
    let (id, mut doc) = (v.id.clone(), read_version(v)?);
    // Restoring never loses work: the document as it is goes into the history first.
    let on_server = if s.ds()?.current_version().is_none() { room_for_version(s, 1) } else { 0 };
    keep_in_history(s.ds_mut()?, on_server);
    let out = version_json(s, &id);
    let ds = s.ds_mut()?;
    let d = Arc::make_mut(&mut doc);
    d.name = ds.doc.name.clone();
    // What the file published belongs to the file, not to the version.
    d.published = ds.doc.published.clone();
    // Comments are a conversation about the file, kept apart from its design history: they stay,
    // and those on layers the version doesn't have stay where they were.
    d.comments = ds.doc.comments.clone();
    crate::cmd::comment::follow_anchors(d, &ds.doc);
    // The snapshot is already consistent: nothing to re-normalise.
    d.take_dirty();
    // Stay on the current page when the version has it.
    ds.page = Some(ds.page)
        .filter(|pg| d.pages.contains(pg))
        .or_else(|| d.current_page.filter(|pg| d.pages.contains(pg)))
        .or_else(|| d.first_page())
        .unwrap_or(ds.page);
    ds.doc = doc;
    ds.selection.clear();
    ds.text_edit = None;
    ds.vector_edit = None;
    // The restored design is in the history already: restoring it again keeps nothing new.
    ds.mark_checkpoint(id);
    Ok(out)
}
