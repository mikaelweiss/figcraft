use super::*;
use crate::merge::{Side, plan};
use crate::message::DesignRequest;
use serde_json::json;

impl Server {
    pub(super) fn active_count(&self) -> usize {
        self.branches.iter().filter(|b| b.status == BranchStatus::Active).count()
    }

    // The empty id cannot identify a branch. Main's history has a fixed base independent
    // of the moving main document, including across journal replay and compaction.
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
            removed: BTreeSet::new(),
            versions: Vec::new(),
        });
    }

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

    // Called only on an isolated copy. The store publishes the new generation atomically.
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
                let doc = if id.is_empty() { self.state.clone() } else { self.branches.iter().find(find).ok_or("Branch unavailable")?.head.clone() };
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
