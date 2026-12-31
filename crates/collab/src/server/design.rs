use super::{
    BTreeMap, BTreeSet, BranchData, BranchStatus, BranchVersionEvent, Change, DeletedStrokes, Document, Error, Journal, MAX_SHARED_BRANCHES,
    MAX_SHARED_VERSION_NAME, MAX_SHARED_VERSIONS, Outgoing, Replica, Server, ServerMsg, SharedBranch, VersionData, branch_from_wire,
    clean_branch_name, clean_version_text, diff_restoring, new_session_id, valid_branch_id, wire_version,
};
use crate::merge::{Side, plan};
use crate::message::DesignRequest;
use serde_json::json;

impl Server {
    pub fn share_snapshot(&self, id: &str) -> Result<Vec<Change>, String> {
        let source =
            if id.is_empty() { self.document() } else { self.branches.iter().find(|b| b.id == id).ok_or("Branch unavailable")?.head.document() };
        let mut doc = source.clone();
        std::sync::Arc::make_mut(&mut doc.libraries).enabled.clear();
        Replica::new(doc).snapshot().map_err(|e| e.to_string())
    }

    /// The branches a saved state keeps: every shared branch, and main's history once it has a
    /// version (until then it is only a placeholder a join or request made).
    pub(super) fn saved_branches(&self) -> impl Iterator<Item = &BranchData> {
        self.branches.iter().filter(|b| !b.id.is_empty() || !b.versions.is_empty())
    }

    /// Open branches: merged and archived ones don't count toward [`MAX_SHARED_BRANCHES`].
    pub(super) fn active_count(&self) -> usize {
        self.branches.iter().filter(|b| b.status == BranchStatus::Active).count()
    }

    /// Main's history: kept as a closed branch under the empty id (no shared branch can have
    /// it), so versions of main sync, journal and restore as a branch's do. Its base is an empty
    /// document, fixed whatever main becomes, so each version stays readable after main moves on,
    /// across journal replay and compaction.
    pub(super) fn ensure_main_history(&mut self) {
        if self.branches.iter().any(|b| b.id.is_empty()) {
            return;
        }
        let base = Replica::new(Document::new(""));
        self.branches.push(BranchData {
            id: String::new(),
            name: String::new(),
            time: 0,
            client: 0,
            status: BranchStatus::Archived,
            rev: 0,
            head: base.clone(),
            base,
            base_rev: 0,
            deleted: BTreeSet::new(),
            head_deleted_guids: BTreeMap::new(),
            base_deleted_guids: BTreeMap::new(),
            head_deleted_repeats: BTreeMap::new(),
            base_deleted_strokes: DeletedStrokes::default(),
            head_deleted_strokes: DeletedStrokes::default(),
            removed: BTreeSet::new(),
            versions: Vec::new(),
        });
    }

    /// Keep main as it is now in main's history ("Before republishing"), before it is replaced.
    pub fn checkpoint(&mut self, time: u64) -> Result<(), String> {
        self.ensure_main_history();
        let r = DesignRequest {
            action: "commit".into(),
            branch: String::new(),
            name: "Before republishing".into(),
            version: format!("publish-{}", new_session_id()),
            time,
            base: vec![],
            head: vec![],
        };
        self.commit_design("", &r.name, &r, self.state.clone())
    }

    /// Make `doc` main in a new session (everyone reconnects to it), keeping every branch and
    /// history. Refused when the branches, diffed from the new main, would be too large to send.
    pub fn replace_document(&mut self, doc: Document) -> Result<(), String> {
        self.state = Replica::new(doc);
        self.next_client = self.next_client.max(self.document().highest_id_space().saturating_add(1));
        self.session = new_session_id();
        self.seq = 0;
        self.log.clear();
        self.issued.clear();
        self.forget_deleted();
        let all = self.wire_branches();
        if all.len() != self.branches.iter().filter(|b| !b.id.is_empty()).count()
            || crate::message::encode(&ServerMsg::Branches(all)).map_err(|e| e.to_string())?.len() > self.limits.max_message_bytes
        {
            return Err("The branches would be too large to reopen.".into());
        }
        Ok(())
    }

    /// Add `doc` to the history of branch `id` (empty: main) as version `r.version` named `name`.
    fn commit_design(&mut self, id: &str, name: &str, r: &DesignRequest, doc: Replica) -> Result<(), String> {
        let b = self.branches.iter().find(|b| b.id == id).ok_or("Branch unavailable")?;
        let name = clean_version_text(name, MAX_SHARED_VERSION_NAME, false);
        if !valid_branch_id(&r.version) || name.is_empty() || b.versions.len() >= MAX_SHARED_VERSIONS || b.versions.iter().any(|v| v.id == r.version)
        {
            return Err("Cannot save this version.".into());
        }
        let data = VersionData { id: r.version.clone(), name, description: String::new(), time: r.time, auto: false, doc };
        if !wire_version(b, &data).is_some_and(|v| self.version_fits(b, &v)) {
            return Err("Version too large".into());
        }
        self.branches.iter_mut().find(|b| b.id == id).ok_or("Branch unavailable")?.versions.push(data);
        Ok(())
    }

    /// A save of main or of an open branch, as it is now, in a running session: everyone in it
    /// gets the version, as when a person saves one, and nobody is disconnected.
    pub fn commit_live(&mut self, r: &DesignRequest) -> Result<Vec<Outgoing>, String> {
        let doc = self.committed(&r.branch)?;
        self.commit_design(&r.branch, &r.name, r, doc)?;
        let b = self.branches.iter().find(|b| b.id == r.branch).ok_or("Branch unavailable")?;
        let version = b.versions.last().and_then(|v| wire_version(b, v)).ok_or("Cannot save this version.")?;
        self.note(Journal::BranchVersionSave { branch: r.branch.clone(), version: version.clone() });
        Ok(self.broadcast_version(BranchVersionEvent::Saved { branch: r.branch.clone(), author: 0, version }))
    }

    /// What a version of branch `id` (empty: main) saves now: main, or the open branch's head.
    fn committed(&mut self, id: &str) -> Result<Replica, String> {
        self.ensure_main_history();
        if id.is_empty() {
            return Ok(self.state.clone());
        }
        match self.branches.iter().find(|b| b.id == id) {
            Some(b) if b.status == BranchStatus::Active => Ok(b.head.clone()),
            Some(_) => Err("Branch closed".into()),
            None => Err("Branch unavailable".into()),
        }
    }

    /// Run a branch or history request from the server's owner (Aspen) and say whether the
    /// session changed: the reply's JSON (`{}` for a change). Run on a session restored from the
    /// file as saved, nobody in it: the store saves the result as the file's next generation.
    ///
    /// `republish` replaces main with `r.head` when nobody changed it since it was published, and
    /// keeps the old main in main's history; `create` and `import` add a branch from `r.base` and
    /// `r.head` (empty: main); `commit` saves a version; `publish` replaces a branch's head,
    /// keeping the old one as a version; `review` lists conflicts with main; `merge` merges a
    /// branch into main when nothing conflicts (else lists the conflicts, changing nothing);
    /// `archive` closes a branch, keeping it to view; `branches` and `history` list.
    pub fn design(&mut self, r: DesignRequest) -> Result<(String, bool), String> {
        self.ensure_main_history();
        let id = r.branch.as_str();
        let find = |b: &&BranchData| b.id == id;
        let err = |e: Error| e.to_string();
        match r.action.as_str() {
            "republish" => {
                if self.seq > 0 || self.branches.iter().any(|b| b.status == BranchStatus::Merged) {
                    return Err("Main changed. Publish to a branch and review the changes.".into());
                }
                let mut doc = Replica::from_snapshot(r.head).map_err(err)?.into_document();
                doc.name = if r.name.trim().is_empty() { self.document().name.clone() } else { r.name.clone() };
                self.checkpoint(r.time)?;
                self.replace_document(doc)?;
            }
            "create" | "import" => {
                if r.action == "import" && self.branches.iter().any(|b| b.id == id) {
                    return Ok(("{}".into(), false));
                }
                if !valid_branch_id(id)
                    || self.active_count() >= MAX_SHARED_BRANCHES
                    || self.branches.iter().any(|b| b.id == id)
                    || clean_branch_name(&r.name).is_empty()
                {
                    return Err("Cannot create this branch.".into());
                }
                let read =
                    |changes: Vec<Change>| if changes.is_empty() { Ok(self.state.clone()) } else { Replica::from_snapshot(changes).map_err(err) };
                let base = read(r.base)?;
                let mut head = read(r.head)?.into_document();
                head.name = self.document().name.clone();
                let wb = SharedBranch {
                    id: r.branch,
                    name: clean_branch_name(&r.name),
                    time: r.time,
                    client: self.next_client,
                    status: BranchStatus::Active,
                    rev: 0,
                    base_diff: diff_restoring(&self.state, base.document()).map_err(err)?.changes,
                    head_diff: diff_restoring(&base, &head).map_err(err)?.changes,
                };
                let b = branch_from_wire(&self.state, wb, true).map_err(err)?;
                if !self.branches_fit_wire(None, &b) {
                    return Err("Branch too large".into());
                }
                self.next_client = self.next_client.max(b.head.document().highest_id_space()).saturating_add(1);
                self.branches.push(b);
            }
            "branches" => {
                let branches: Vec<_> =
                    self.branches.iter().filter(|b| !b.id.is_empty()).map(|b| json!({"id":b.id,"name":b.name,"status":b.status})).collect();
                return Ok((json!({"branches":branches}).to_string(), false));
            }
            "history" => {
                let b = self.branches.iter().find(find).ok_or("Branch unavailable")?;
                let versions: Vec<_> = b.versions.iter().rev().map(|v| json!({"id":v.id,"name":v.name,"time":v.time})).collect();
                return Ok((json!({"versions":versions,"status":b.status}).to_string(), false));
            }
            "commit" => {
                let doc = self.committed(id)?;
                self.commit_design(id, &r.name, &r, doc)?;
            }
            "archive" | "review" | "merge" | "publish" => {
                let i = self.branches.iter().position(|b| b.id == id && !id.is_empty()).ok_or("Branch unavailable")?;
                let b = &self.branches[i];
                if (r.action == "merge" && b.status == BranchStatus::Merged) || (r.action == "archive" && b.status == BranchStatus::Archived) {
                    return Ok(("{}".into(), false));
                }
                if b.status != BranchStatus::Active {
                    return Err("Branch closed".into());
                }
                if r.action == "publish" {
                    let head = Replica::from_snapshot(r.head.clone()).map_err(err)?;
                    let old = b.head.clone();
                    let mut doc = head.document().clone();
                    doc.name = self.document().name.clone();
                    self.commit_design(id, "Before republishing", &r, old)?;
                    self.branches[i].head = Replica::new(doc);
                    self.branches[i].rev += 1;
                } else if r.action == "archive" {
                    self.branches[i].status = BranchStatus::Archived;
                } else {
                    let plan = plan(b.base.document(), b.head.document(), self.document()).map_err(err)?;
                    let conflicts: Vec<_> = plan
                        .conflicts
                        .iter()
                        .map(|c| {
                            use crate::merge::Key;
                            match &c.key {
                                Key::Node(id, _) | Key::Field(id, _, _) | Key::Layer(id) => {
                                    let layer =
                                        b.head.document().node(*id).or_else(|| self.document().node(*id)).map_or("Layer", |node| node.name.as_str());
                                    let key = c.key.to_string();
                                    let property = key.split_once('/').map_or("layer", |(_, p)| p);
                                    format!("{layer} ({property})")
                                }
                                Key::Doc(_) => "Document settings".into(),
                                Key::Entry(_) => "Shared file resource".into(),
                            }
                        })
                        .collect();
                    if !conflicts.is_empty() || r.action == "review" {
                        return Ok((json!({"conflicts":conflicts}).to_string(), false));
                    }
                    let name = format!("Merged {}", b.name);
                    let (doc, _) = plan.merge(self.document(), Side::Branch, &|_| None).map_err(err)?;
                    self.replace_document(doc)?;
                    self.commit_design("", &name, &r, self.state.clone())?;
                    self.branches[i].status = BranchStatus::Merged;
                }
            }
            _ => return Err("Unknown design action".into()),
        }
        if self.wire_branches_within_limit().len() + 1 != self.branches.len() {
            return Err("Branch too large".into());
        }
        Ok(("{}".into(), true))
    }
}
