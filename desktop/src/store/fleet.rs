//! Parent/worker identity uses the non-reusable SQLite row ids. No privileged
//! relation is accepted from thread.update, aliases or imported metadata.
use super::*;
pub(crate) mod brief_run;
pub(crate) mod briefs;
mod completion;
mod cooperation;
mod followup;
mod materials;
mod plan;
mod proposal;
mod runs;
use chrono::Utc;
pub(crate) use materials::MaterialScope;
pub(super) use runs::line_floor;
use uuid::Uuid;
// A planned page read must start with its own approved tab list. No
// parent catalog, general browsing, write tool, or implicit follow-up.
pub(crate) fn validate_cooperation_plan(args: &Value) -> Result<()> {
    if args == &json!({"material_review":"test_coverage"}) {
        return Ok(());
    }
    plan::Plan::new(args).map(|_| ())
}

pub(crate) fn validate_cooperation_review(args: &Value) -> Result<()> {
    plan::Plan::validate_review_args(args)
}

pub(crate) fn read_tools(read: Option<&str>) -> Result<&'static [&'static str]> {
    match read {
        None => Ok(&[]),
        Some("search_threads") => Ok(&["search_threads"]),
        Some("search_knowledge") => Ok(&["search_knowledge"]),
        Some("get_page_text") => Ok(&["list_tabs", "get_page_text"]),
        _ => Err("WORKER_SCOPE_CHANGED".into()),
    }
}
const WRONG: &str = "WORKER_NOT_OWNED";

pub(super) fn init(db: &Connection) -> Result<()> {
    brief_run::init(db)?;
    runs::init(db)?;
    proposal::init(db)?;
    db.execute_batch("
        -- Limit every projection and collection to the same set of reports.
        -- SQLite trim() alone only removes ASCII spaces. Use Unicode White_Space.
        CREATE TEMP VIEW IF NOT EXISTS native_reports AS SELECT id,thread,body,state,
          length(trim(body,char(9,10,11,12,13,32,133,160,5760,8192,8193,8194,8195,8196,
          8197,8198,8199,8200,8201,8202,8232,8233,8239,8287,12288)))=0 AS blank
          FROM lines WHERE user=0;
        CREATE TABLE IF NOT EXISTS native_cooperation(
          owner INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE, data TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS native_followup(
          owner INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
          choice TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS native_receipts(
          child INTEGER PRIMARY KEY REFERENCES native_workers(child) ON DELETE CASCADE,
          offset INTEGER NOT NULL, report_stamp TEXT
        );
        CREATE TABLE IF NOT EXISTS native_board(
          owner INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
          board TEXT NOT NULL, created INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS fleet_artifact_taints(
          owner INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
          kind TEXT NOT NULL,
          mask INTEGER NOT NULL,
          PRIMARY KEY(owner, kind)
        );
        -- Backfill preexisting legacy boards and plans independently with UnknownLegacy
        -- (bit 2 = 4) during migration so updating one artifact can never erase legacy
        -- taint provenance for itself or its sibling artifact (`R27-P1-04`).
        INSERT OR IGNORE INTO fleet_artifact_taints(owner, kind, mask)
        SELECT owner, 'board', 4 FROM native_board
        WHERE NOT EXISTS (
          SELECT 1 FROM fleet_artifact_taints f
          WHERE f.owner = native_board.owner AND f.kind = 'board'
        );
        INSERT OR IGNORE INTO fleet_artifact_taints(owner, kind, mask)
        SELECT owner, 'plan', 4 FROM native_cooperation
        WHERE NOT EXISTS (
          SELECT 1 FROM fleet_artifact_taints f
          WHERE f.owner = native_cooperation.owner AND f.kind = 'plan'
        );
        CREATE TRIGGER IF NOT EXISTS remove_owned_workers BEFORE DELETE ON threads WHEN
          EXISTS(SELECT 1 FROM native_workers WHERE parent=old.id)
          BEGIN
            SELECT CASE WHEN EXISTS(SELECT 1 FROM native_workers w JOIN lines l ON w.child=l.thread WHERE w.parent=old.id AND l.state='live')
              THEN RAISE(ABORT,'Stop active workers first') END;
            DELETE FROM drafts WHERE thread IN (SELECT child FROM native_workers WHERE parent=old.id);
            DELETE FROM threads WHERE id IN (SELECT child FROM native_workers WHERE parent=old.id);
          END;
        CREATE TRIGGER IF NOT EXISTS protect_parent_delete BEFORE DELETE ON threads WHEN
          EXISTS(SELECT 1 FROM native_workers w JOIN lines l ON w.child=l.thread WHERE w.parent=old.id AND l.state='live')
          BEGIN SELECT RAISE(ABORT,'Stop active workers first'); END;
        CREATE TRIGGER IF NOT EXISTS protect_parent_archive BEFORE UPDATE OF archived ON threads WHEN
          new.archived=1 AND EXISTS(SELECT 1 FROM native_workers w JOIN lines l ON w.child=l.thread WHERE w.parent=old.id AND l.state='live')
          BEGIN SELECT RAISE(ABORT,'Stop active workers first'); END;
        CREATE TRIGGER IF NOT EXISTS protect_parent_trash BEFORE UPDATE OF trashed ON host_threads WHEN
          new.trashed IS NOT NULL AND EXISTS(SELECT 1 FROM native_workers w JOIN lines l ON w.child=l.thread WHERE w.parent=old.thread AND l.state='live')
          BEGIN SELECT RAISE(ABORT,'Stop active workers first'); END;
    ").map_err(db_error)?;
    // Legacy cursors prove an offset only. Do not infer the version of a
    // previously collected report by hashing whatever the row contains now.
    if !db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('native_receipts') WHERE name='report_stamp')",
        [], |row|row.get::<_,bool>(0)).map_err(db_error)? {
        db.execute("ALTER TABLE native_receipts ADD COLUMN report_stamp TEXT",[]).map_err(db_error)?;
    }
    Ok(())
}

pub(crate) struct WorkerSpec<'a> {
    pub alias: &'a str,
    pub label: &'a str,
    pub brief: &'a str,
    pub goal: &'a str,
    pub plan: Option<&'a Value>,
    pub expert: Option<&'a Value>,
    pub index: Option<&'static str>,
}
pub(crate) struct Dispatch {
    pub id: String,
    pub run: String,
    pub request: Request,
}

fn visible_report(body: &str) -> String {
    let sanitized = host_search::redact(body).0;
    if sanitized.trim().is_empty() {
        "[REDACTED]".to_owned()
    } else {
        sanitized
    }
}

// Local consistency check only. Never put this full-report fingerprint in
// the plan preview, the worker's prompt or the exported review receipt.
fn report_stamp(message: &str, visible: &str) -> String {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(&(message.len() as u64).to_be_bytes());
    hash.update(message.as_bytes());
    hash.update(visible.as_bytes());
    hex::encode(hash.finish().as_ref())
}

fn new_board() -> Value {
    json!({"schema_version":1,"origin":null,"goal":null,"status":"open","facts":[],"intents":[],"hints":[],
      "updated_at":Utc::now().to_rfc3339(),"completed_at":null,"completed_by":null,"empty_goal_ok":false})
}
struct StagedWorker<'a> {
    id: String,
    child: i64,
    row: i64,
    ticket: u64,
    brief: &'a str,
    worker_taint: taints::TaintSet,
}

impl Store {
    pub(super) fn record_fleet_artifact_taints(
        &self,
        owner: i64,
        kind: &str,
        extra: &taints::TaintSet,
        preexisted: bool,
    ) -> Result<()> {
        let mut combined = self.producing_turn_taints(owner)?;
        combined.insert(taints::TaintClass::PrivateLocal);
        combined.union_with(extra);
        let existing: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM fleet_artifact_taints WHERE owner=?1 AND kind=?2",
                params![owner, kind],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(mask) = existing {
            combined.union_with(&taints::TaintSet::from_db(Some(mask)));
        } else if preexisted {
            // Preserve `UnknownLegacy` when updating a preexisting legacy artifact whose
            // provenance row was absent so clean edits cannot launder legacy content (`R27-P1-04`).
            combined.union_with(&taints::TaintSet::unknown_legacy());
        }
        if kind == "board" {
            let plan_mask: Option<i64> = self
                .db
                .query_row(
                    "SELECT mask FROM fleet_artifact_taints WHERE owner=?1 AND kind='plan'",
                    [owner],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_error)?;
            if let Some(mask) = plan_mask {
                combined.union_with(&taints::TaintSet::from_db(Some(mask)));
            } else {
                let has_legacy_plan: bool = self
                    .db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM native_cooperation WHERE owner=?1)",
                        [owner],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if has_legacy_plan {
                    combined.union_with(&taints::TaintSet::unknown_legacy());
                }
            }
        }
        let changed = self
            .db
            .execute(
                "INSERT INTO fleet_artifact_taints(owner, kind, mask)
                 VALUES(?1, ?2, ?3)
                 ON CONFLICT(owner, kind) DO UPDATE SET mask = mask | excluded.mask",
                params![owner, kind, combined.to_mask()],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("TAINT_PERSIST_FAILED".into());
        }
        Ok(())
    }

    pub(crate) fn fleet_artifact_taints(&self, owner: i64) -> Result<taints::TaintSet> {
        let mut stmt = self
            .db
            .prepare("SELECT kind, mask FROM fleet_artifact_taints WHERE owner=?1")
            .map_err(db_error)?;
        let mut by_kind = std::collections::BTreeMap::<String, i64>::new();
        for row in stmt
            .query_map([owner], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(db_error)?
        {
            let (k, m) = row.map_err(db_error)?;
            by_kind.insert(k, m);
        }
        let mut union = taints::TaintSet::public();
        for &mask in by_kind.values() {
            union.union_with(&taints::TaintSet::from_db(Some(mask)));
        }
        // Independently check each persisted artifact (`board` and `plan`) so a metadata
        // row for one artifact never masks a missing legacy row on its sibling (`R27-P1-04`).
        for (kind, sql) in [
            (
                "board",
                "SELECT EXISTS(SELECT 1 FROM native_board WHERE owner=?1)",
            ),
            (
                "plan",
                "SELECT EXISTS(SELECT 1 FROM native_cooperation WHERE owner=?1)",
            ),
        ] {
            if !by_kind.contains_key(kind) {
                let exists: bool = self
                    .db
                    .query_row(sql, [owner], |r| r.get(0))
                    .map_err(db_error)?;
                if exists {
                    union.union_with(&taints::TaintSet::unknown_legacy());
                }
            }
        }
        Ok(union)
    }

    pub(crate) fn worker_parent(&self, id: i64) -> Result<Option<i64>> {
        self.db
            .query_row(
                "SELECT parent FROM native_workers WHERE child=?",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)
    }
    pub(crate) fn ensure_parent_removable(&self, id: i64) -> Result<()> {
        if self.worker_parent(id)?.is_some() {
            return Err("WORKER_READ_ONLY".into());
        }
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM native_workers w JOIN lines l ON l.thread=w.child WHERE w.parent=? AND l.state='live')",[id],|r|r.get::<_,bool>(0)).map_err(db_error)?{
            return Err("WORKERS_ACTIVE".into());
        }
        Ok(())
    }
    // Unlike a normal lookup, a batch restore must resolve a child held
    // behind a trashed parent. This method never grants access to its body.
    pub(crate) fn batch_owner(&self, child: &str) -> Result<Option<String>> {
        self.removal_owner(child, false)
    }
    // The hard-delete trigger removes every child. Only unreleased children
    // are visible or follow their parent into and out of the trash.
    pub(crate) fn removal_owner(&self, child: &str, hard: bool) -> Result<Option<String>> {
        self.db
            .query_row(
                "SELECT p.public_id FROM native_workers w JOIN host_threads c ON c.thread=w.child
            JOIN host_threads p ON p.thread=w.parent WHERE c.public_id=? AND (? OR w.released IS NULL)",
                params![child,hard],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)
    }
    #[cfg(test)]
    pub(crate) fn child_ids(&self, parent: i64) -> Result<Vec<String>> {
        self.removal_children(parent, false)
    }
    pub(crate) fn removal_children(&self, parent: i64, hard: bool) -> Result<Vec<String>> {
        let mut q=self.db.prepare("SELECT h.public_id FROM native_workers w JOIN host_threads h ON w.child=h.thread WHERE w.parent=? AND (? OR w.released IS NULL)").map_err(db_error)?;
        q.query_map(params![parent, hard], |r| r.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)
    }
    pub(crate) fn board_owner(&self, public: &str) -> Result<(i64, String)> {
        let id = self.host_id(public, false)?;
        let owner = self.worker_parent(id)?.unwrap_or(id);
        if owner != id && !self.host_row(id)?["worker_released_at"].is_null() {
            return Err("thread_not_found".into());
        }
        let key = self.public_id(owner)?;
        self.host_id(&key, false)?;
        Ok((owner, key))
    }
    pub(crate) fn board(&self, owner: i64) -> Result<Value> {
        let mut board = self
            .db
            .query_row(
                "SELECT board FROM native_board WHERE owner=?",
                [owner],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error)?
            .map(|s| serde_json::from_str(&s).map_err(|_| "BOARD_UNAVAILABLE".to_owned()))
            .transpose()
            .map(|o| o.unwrap_or(Value::Null))?;
        // New closed boards retain their last visible projection. Reading them
        // must not re-evaluate a changed or deleted knowledge document.
        if !board.is_null() && (board["status"] == "open" || board["run_id"].is_null()) {
            self.project_intents(owner, &mut board)?;
            board["run_id"] = self.board_run(owner, &board)?;
        }
        Ok(board)
    }
    pub(crate) fn add_hint(&self, owner: i64, text: &str) -> Result<Value> {
        let text = text.trim();
        if text.is_empty() || text.encode_utf16().count() > 2000 || text.contains('\0') {
            return Err("INVALID_HINT".into());
        }
        let tx = self.savepoint("add_hint")?;
        let mut board = self.board(owner)?;
        if board.is_null() {
            board = new_board();
        }
        if board["status"] != "open" {
            return Err("BOARD_CLOSED".into());
        }
        let hints = board["hints"].as_array_mut().ok_or("BOARD_UNAVAILABLE")?;
        if hints.len() >= 50 {
            return Err("BOARD_HINT_LIMIT".into());
        }
        let now = Utc::now().to_rfc3339();
        hints.push(json!({"id":Uuid::new_v4().to_string(),"text":text,"visibility":"orchestrator_only",
            "provenance":{"actor_type":"user","thread_id":self.public_id(owner)?,"worker_id":null,
              "orchestrator_run_id":null,"message_id":null,"tool_name":null,"at":now},"created_at":now}));
        board["run_id"] = self.board_run(owner, &board)?;
        board["updated_at"] = json!(now);
        self.store_board(owner, &board)?;
        tx.commit()?;
        Ok(board)
    }

    #[cfg(test)]
    fn start_worker(
        &mut self,
        parent: i64,
        alias: &str,
        label: &str,
        brief: &str,
    ) -> Result<Dispatch> {
        self.dispatch_worker(parent, alias, label, brief, brief, None)
    }
    #[cfg(test)]
    pub(crate) fn dispatch_worker(
        &mut self,
        parent: i64,
        alias: &str,
        label: &str,
        brief: &str,
        goal: &str,
        args: Option<&Value>,
    ) -> Result<Dispatch> {
        let member = WorkerSpec {
            alias,
            label,
            brief,
            goal,
            plan: args,
            expert: None,
            index: None,
        };
        self.dispatch_batch(parent, &[member])?
            .pop()
            .ok_or_else(|| "EMPTY_WORKER".into())
    }

    // All rows, plan attempts, board goals, stats and budget share one commit.
    // No child is scheduled until every member has passed the second check.
    fn stage_workers_in_tx<'a>(
        &self,
        parent: i64,
        members: &[WorkerSpec<'a>],
    ) -> Result<(String, Vec<StagedWorker<'a>>)> {
        if !(1..=4).contains(&members.len()) {
            return Err("WORKER_CAP".into());
        }
        self.check_board_open(parent)?;
        let root = self.host_row(parent)?;
        if self.worker_parent(parent)?.is_some()
            || !root["trashed_at"].is_null()
            || root["execution_policy"] == "plan_readonly"
            || self.ticket_for(parent).is_none()
            || self.effective_run_count() + members.len() > 8
        {
            return Err("WORKER_SCOPE_CHANGED".into());
        }
        let tx = self.savepoint("dispatch_batch")?;
        let used:usize=tx.query_row("SELECT COUNT(*) FROM native_workers w WHERE w.released IS NULL AND EXISTS(SELECT 1 FROM lines l WHERE l.thread=w.child AND l.state='live')",[],|r|r.get(0)).map_err(db_error)?;
        if used + members.len() > 5 {
            return Err("WORKER_CAP".into());
        }
        let run = self.bind_fleet_run(parent)?;
        let now = Utc::now().timestamp_millis();

        let mut staged = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for &WorkerSpec {
            alias,
            label,
            brief,
            goal,
            plan: args,
            expert,
            index,
        } in members
        {
            let planned_label = if let Some(args) = args {
                let plan = self.current_plan(parent)?;
                if plan.index_for(args)? != index {
                    return Err("WORKER_SCOPE_CHANGED".into());
                }
                Some(plan.worker_label(args)?)
            } else {
                None
            };
            let alias = planned_label.as_deref().unwrap_or(alias);
            let label = planned_label.as_deref().unwrap_or(label);
            let read_tools = read_tools(index)?;
            if index.is_some()
                && (members.len() != 1
                    || expert.is_some()
                    || (index == Some("get_page_text") && args.is_none())
                    || read_tools.iter().any(|tool| !packs::permits(&root, tool)))
            {
                return Err("WORKER_SCOPE_CHANGED".into());
            }
            if members.len() > 1 && expert.is_none() {
                return Err("INVALID_TEAM".into());
            }
            tx.execute(
                "INSERT INTO threads(title,updated) VALUES(?,?)",
                params![alias, now],
            )
            .map_err(db_error)?;
            let child = tx.last_insert_rowid();
            let id = self.public_id(child)?;
            tx.execute(
                "INSERT INTO native_workers(child,parent,run,label) VALUES(?,?,?,?)",
                params![child, parent, run, label],
            )
            .map_err(db_error)?;
            tx.execute("UPDATE host_threads SET metadata=json_set(metadata,'$.execution_policy','plan_readonly','$.tool_whitelist',json(?)) WHERE thread=?",params![json!(read_tools).to_string(),child]).map_err(db_error)?;
            let ticket = self
                .seq
                .checked_add(staged.len() as u64 + 1)
                .ok_or("请重启后继续")?;
            if brief.trim().is_empty() || brief.len() > 128 * 1024 {
                return Err("WORKER_BRIEF_LIMIT".into());
            }
            if let Some(reviewed) = expert {
                let pack = reviewed["id"].as_str().ok_or("INVALID_TEAM")?;
                if args.is_some() || !seen.insert(pack) || self.reviewed_expert(pack)? != *reviewed
                {
                    return Err("EXPERT_CHANGED".into());
                }
                tx.execute(
                    "INSERT INTO expert_use(child,pack,at) VALUES (?,?,?)",
                    params![child, pack, Utc::now().to_rfc3339()],
                )
                .map_err(db_error)?;
            }
            if let Some(args) = args {
                self.start_planned(parent, args, &id)?;
            }
            // Determine whether `native_board` genuinely preexisted BEFORE the
            // worker-budget accounting insert so fresh boards initialize clean
            // provenance atomically and are NEVER misclassified as `UnknownLegacy`
            // (`R28-P1-03`), while genuinely preexisting legacy boards stay protected.
            let board_existed_before_stage: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM native_board WHERE owner=?1)",
                    [parent],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            // Planned attempts have their own immutable per-task limit. Ad-hoc
            // workers cannot consume or borrow that budget.
            let charge = usize::from(args.is_none());
            let changed = tx
                .execute(
                    "INSERT INTO native_board(owner,board,created) VALUES(?,?,?) ON CONFLICT(owner)
            DO UPDATE SET created=created+excluded.created WHERE created+excluded.created<=20",
                    params![parent, new_board().to_string(), charge],
                )
                .map_err(db_error)?;
            if changed != 1 {
                return Err("WORKER_CREATION_BUDGET".into());
            }
            if !board_existed_before_stage {
                self.record_fleet_artifact_taints(
                    parent,
                    "board",
                    &taints::TaintSet::public(),
                    false,
                )?;
            }
            if args.is_none() {
                if goal.trim().is_empty() || goal.encode_utf16().count() > 2000 {
                    return Err("INVALID_GOAL".into());
                }
                let mut board = self.board(parent)?;
                if board["goal"].is_null() {
                    board["goal"] = json!(self.fleet_goal(parent)?.as_deref().unwrap_or(goal));
                }
                if board.get("delegated_goals").is_none() {
                    board["delegated_goals"] = json!([]);
                }
                board["delegated_goals"]
                    .as_array_mut()
                    .ok_or("INVALID_BOARD")?
                    .push(json!(goal));
                board["updated_at"] = json!(Utc::now().to_rfc3339());
                self.store_board(parent, &board)?;
            }
            let prompt_row = Self::append_prompt(&tx, child, brief, None, None)?;
            let row = Self::append_pending(&tx, child)?;
            let mut worker_taint = taints::TaintSet::public();
            {
                let mut stmt = tx
                    .prepare(
                        "SELECT lt.mask FROM lines l LEFT JOIN line_taints lt ON lt.line=l.id WHERE l.thread=?",
                    )
                    .map_err(db_error)?;
                let masks = stmt
                    .query_map([parent], |r| r.get::<_, Option<i64>>(0))
                    .map_err(db_error)?;
                for mask in masks {
                    worker_taint.union_with(&taints::TaintSet::from_db(mask.map_err(db_error)?));
                }
            }
            worker_taint.union_with(&self.fleet_artifact_taints(parent)?);
            if let Some(reviewed) = expert
                && let Some(pack_id) = reviewed["id"].as_str()
            {
                let pack = self.pack(pack_id)?;
                worker_taint.union_with(&Self::pack_manifest_taints(&pack));
            }
            taints::insert_line_taint(&tx, prompt_row, &worker_taint)?;
            taints::insert_line_taint(&tx, row, &worker_taint)?;

            staged.push(StagedWorker {
                id,
                child,
                row,
                ticket,
                brief,
                worker_taint,
            });
        }
        tx.commit()?;
        let new_rows: Vec<i64> = staged.iter().map(|s| s.row).collect();
        self.purge_in_memory_mirrors_for_lines(&new_rows);
        Ok((run, staged))
    }

    pub(crate) fn simulate_spawn_workers_preflight(
        &self,
        parent: i64,
        members: &[WorkerSpec<'_>],
    ) -> Result<()> {
        let (_, staged) = self.stage_workers_in_tx(parent, members)?;
        for s in staged {
            self.mark_preflight_worker_spawned(s.child);
        }
        Ok(())
    }

    pub(crate) fn dispatch_batch(
        &mut self,
        parent: i64,
        members: &[WorkerSpec<'_>],
    ) -> Result<Vec<Dispatch>> {
        let (run, staged) = self.stage_workers_in_tx(parent, members)?;
        Ok(staged
            .into_iter()
            .map(|s| {
                let request = self.activate(
                    s.child,
                    s.row,
                    s.ticket,
                    vec![json!({"role":"user","content":s.brief})],
                    s.worker_taint,
                );
                Dispatch {
                    id: s.id,
                    run: run.clone(),
                    request,
                }
            })
            .collect())
    }

    pub(crate) fn workers(&self, parent: Option<i64>) -> Result<Vec<Value>> {
        let mut q=self.db.prepare("SELECT w.child,c.public_id,p.public_id,t.title,w.label,w.run,w.paused,w.collected IS NULL,
            (SELECT CASE WHEN state='' AND blank THEN 'empty' ELSE state END FROM native_reports WHERE thread=w.child ORDER BY id DESC LIMIT 1) AS terminal,
            (SELECT body FROM lines WHERE thread=w.child AND user=1 ORDER BY id LIMIT 1),
            (SELECT pack FROM expert_use WHERE child=w.child),
            w.parent
            FROM native_workers w JOIN host_threads c ON c.thread=w.child JOIN host_threads p ON p.thread=w.parent
            JOIN threads t ON t.id=w.child JOIN threads owner ON owner.id=w.parent
            WHERE (?1 IS NULL OR w.parent=?1) AND c.trashed IS NULL AND p.trashed IS NULL AND t.archived=0 AND owner.archived=0
              AND w.released IS NULL ORDER BY terminal='live' DESC,w.child DESC LIMIT 256").map_err(db_error)?;
        let rows = q
            .query_map([parent], |r| {
                let child_id: i64 = r.get(0)?;
                let parent_id: i64 = r.get(11)?;
                let paused: bool = r.get(6)?;
                let terminal: Option<String> = r.get(8)?;
                // Mask before clipping. A credential may straddle the preview boundary.
                let brief = r
                    .get::<_, Option<String>>(9)?
                    .map(|body| visible_report(&body).chars().take(160).collect::<String>());
                let running = self.is_thread_running(child_id);
                let state = if running {
                    "running"
                } else if terminal.as_deref() == Some("") {
                    "completed"
                } else {
                    "interrupted"
                };
                Ok((
                    child_id,
                    parent_id,
                    json!({"id":r.get::<_,String>(1)?,"parent_thread_id":r.get::<_,String>(2)?,
                        "alias":r.get::<_,String>(3)?,"worker_role_label":r.get::<_,String>(4)?,
                        "orchestrator_run_id":r.get::<_,String>(5)?,"agent_role":"worker","paused":paused,
                        "status":if paused{"paused"}else{"idle"},"task_status":state,
                        "pending_handback":state=="completed" && r.get::<_,bool>(7)?,
                        "mission_pack_id":r.get::<_,Option<String>>(10)?,"single_shot":true,"llm_active":running,"occupied":running,"brief":brief,
                        "tab_locks":[],"last_run_terminal":if running{Value::Null}else{json!(state)}}),
                ))
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        let mut out = Vec::with_capacity(rows.len());
        for (child_id, parent_id, mut row) in rows {
            row["source_taints"] = json!(self.thread_taint_union(child_id)?.to_mask());
            row["parent_source_taints"] = json!(self.thread_taint_union(parent_id)?.to_mask());
            out.push(row);
        }
        Ok(out)
    }
    pub(crate) fn owned_worker(&self, parent: i64, key: &str) -> Result<i64> {
        let row = self.host_id(key, false)?;
        if self.worker_parent(row)? != Some(parent)
            || !self.workers(Some(parent))?.iter().any(|v| v["id"] == key)
        {
            return Err(WRONG.into());
        }
        Ok(row)
    }
    pub(crate) fn pause_worker(&self, id: i64, pause: bool) -> Result<()> {
        changed_thread(self.db.execute(
            "UPDATE native_workers SET paused=? WHERE child=? AND released IS NULL",
            params![pause, id],
        ))
    }
    pub(crate) fn worker_report(
        &self,
        parent: i64,
        key: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        let row = self.owned_worker(parent, key)?;
        if self.is_thread_running(row) {
            return Err("WORKER_STILL_RUNNING".into());
        }
        let tx = self.savepoint("worker_report")?;
        let (line, message, body, owner, run): (i64, String, String, String, String) = self
            .db
            .query_row(
                "SELECT l.id,m.public_id,l.body,h.public_id,w.run
                 FROM native_reports l JOIN host_messages m ON m.line=l.id
                 JOIN native_workers w ON w.child=l.thread JOIN host_threads h ON h.thread=w.parent
                 WHERE w.parent=? AND w.child=? AND w.released IS NULL
                 AND l.state='' AND NOT l.blank ORDER BY l.id DESC LIMIT 1",
                params![parent, row],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(db_error)?
            .ok_or("NO_COMPLETED_REPORT")?;
        let redacted = visible_report(&body);
        let begin = host_search::utf16_prefix(&redacted, offset);
        if begin.encode_utf16().count() != offset
            || begin.len() >= redacted.len()
            || !(1..=4000).contains(&limit)
        {
            return Err("INVALID_REPORT_RANGE".into());
        }
        let excerpt = host_search::utf16_prefix(&redacted[begin.len()..], limit);
        if excerpt.is_empty() {
            return Err("INVALID_REPORT_RANGE".into());
        }
        let next = offset + excerpt.encode_utf16().count();
        let rest = &redacted[begin.len() + excerpt.len()..];
        let complete = rest.is_empty();
        // Legacy browser:<id> identifies a thread worker, not a grant of
        // browser tools. The redacted text travels once, alongside the receipt.
        let mut result = json!({
            "schema_version":1, "task_id":format!("browser:{key}"), "executor":"browser",
            "owner_thread_id":owner, "run_id":run,
            "status":if complete {"completed"} else {"partial"},
            "source":{"thread_id":key,"message_id":message,"version":complete.then_some(&message),
                "raw_chars":next+rest.encode_utf16().count(),"availability":"thread_history"},
            "data_not_instruction":true, "semantic_truth_verified":false, "trust":"llm_asserted",
            "evidence":[], "artifacts":[], "missing":if complete {json!([])} else {json!(["report_incomplete"])},
            "recovery":{"action":if complete {"none"} else {"recollect"},
                "automatic":false,"requires_confirmation":!complete,"budget_remaining":0}
        });
        let stamp = report_stamp(&message, &redacted);
        let (cursor,previous,collected):(usize,Option<String>,bool) = tx
            .query_row(
                "SELECT COALESCE(r.offset,0),r.report_stamp,w.collected IS NOT NULL
                 FROM native_workers w LEFT JOIN native_receipts r ON r.child=w.child WHERE w.child=?",
                [row],
                |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
            )
            .map_err(db_error)?;
        let same = previous.as_deref() == Some(stamp.as_str());
        if !same && (collected && previous.is_some() || !collected && offset != 0 && cursor != 0) {
            return Err(if collected {
                "已收齐的报告内容发生变化，请重新核对来源。"
            } else {
                "报告内容已变化，请从第一个片段重新收取。"
            }
            .into());
        }
        if offset > cursor {
            return Err("REPORT_GAP".into());
        }
        if !collected {
            let end = if same { cursor.max(next) } else { next };
            tx.execute("INSERT INTO native_receipts(child,offset,report_stamp) VALUES(?,?,?)
                ON CONFLICT(child) DO UPDATE SET offset=excluded.offset,report_stamp=excluded.report_stamp",
                params![row,end,stamp]).map_err(db_error)?;
        }
        if complete {
            changed_thread(tx.execute("UPDATE native_workers SET collected=? WHERE child=? AND parent=? AND released IS NULL",params![line,row,parent]))?;
        }
        // Bind every page to its original attempt, including old partial
        // reports. Only a gap-free final page can publish the review version.
        if let Some(plan) = self.load_cooperation(parent)? {
            plan.bind_receipt(key, &message, &mut result);
        }
        tx.commit()?;
        Ok(
            json!({"worker_id":key,"message_id":message,"report":excerpt,"trust":"llm_asserted",
            "next_offset":next,"has_more":!complete,"partial":!complete,"task_result":result}),
        )
    }
    pub(crate) fn release_worker(&self, parent: i64, key: &str) -> Result<()> {
        let row = self.owned_worker(parent, key)?;
        if self.is_thread_running(row) {
            return Err("WORKER_STILL_RUNNING".into());
        }
        changed_thread(self.db.execute("UPDATE native_workers SET released=?,paused=0 WHERE child=? AND parent=? AND released IS NULL
            AND NOT EXISTS(SELECT 1 FROM native_reports WHERE thread=? AND state='' AND NOT blank AND id IS NOT collected)",params![Utc::now().timestamp_millis(),row,parent,row]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parent(db: &mut Store, public: &str) -> i64 {
        db.host_create(&json!({"id":public})).unwrap();
        let row = db.host_id(public, false).unwrap();
        db.host_begin(row, "核对当前文稿", None, None).unwrap();
        row
    }
    #[test]
    fn handoff_pages_never_mix_two_versions_of_the_same_message() {
        let mut db = Store::memory();
        let owner = parent(&mut db, "paging-owner");
        let worker = db.start_worker(owner, "核对", "核对", "给出原文").unwrap();
        db.delta(worker.request.ticket, "初版，周二发货");
        db.finish(worker.request.ticket, Ok(())).unwrap();
        let page = db.worker_report(owner, &worker.id, 0, 3).unwrap();
        assert_eq!(page["report"], "初版，");
        let child = db.owned_worker(owner, &worker.id).unwrap();
        db.db
            .execute(
                "UPDATE lines SET body='更正，周三发货' WHERE thread=? AND user=0",
                [child],
            )
            .unwrap();
        assert!(db.worker_report(owner, &worker.id, 3, 100).is_err());
        assert_eq!(
            db.workers(Some(owner)).unwrap()[0]["pending_handback"],
            true
        );
        let corrected = db.worker_report(owner, &worker.id, 0, 100).unwrap();
        assert_eq!(corrected["report"], "更正，周三发货");
        assert_eq!(corrected["task_result"]["status"], "completed");
    }

    #[test]
    fn handoff_rechecks_indirect_sources_without_forwarding_their_private_text() {
        let mut db = Store::memory();
        let owner = parent(&mut db, "three-step-owner");
        let plan=db.create_cooperation(owner,&json!({"tasks":[
            {"id":"a","goal":"核对","criteria":[{"id":"detail","description":"内部证据"}]},
            {"id":"b","goal":"区分内部证据与对外结论","depends_on":["a"],
             "handoff_from":[{"task_id":"a","criterion_id":"detail"}],
             "criteria":[{"id":"proof","description":"核对证据"},{"id":"result","description":"结论"}]},
            {"id":"c","goal":"复核结论","depends_on":["b"],
             "handoff_from":[{"task_id":"b","criterion_id":"result"}],
             "criteria":[{"id":"check","description":"核对结论"}]}
        ]})).unwrap();
        let prepare = |db: &Store, step: &str| {
            let mut args = db.claim_selection(owner, step).unwrap();
            let (brief, send) = db.reviewed_plan_brief(owner, &args).unwrap();
            args["approved_brief"] = json!(brief);
            if send {
                args["handoff_receiver"] = json!({"fingerprint":"confirmed-by-host"});
            }
            (args, brief)
        };
        let mut original = 0;
        for (id, body, criteria) in [
            (
                "a",
                "客户甲延期两天",
                json!([{"id":"detail","passed":true,"reason":"核对","refs":["客户甲延期两天"]}]),
            ),
            (
                "b",
                "客户甲延期两天。交付延迟。",
                json!([{"id":"proof","passed":true,"reason":"核对","refs":["客户甲延期两天"]},
                {"id":"result","passed":true,"reason":"核对","refs":["交付延迟"]}]),
            ),
        ] {
            let (args, brief) = prepare(&db, id);
            let worker = db
                .dispatch_worker(owner, id, id, &brief, &brief, Some(&args))
                .unwrap();
            db.delta(worker.request.ticket, body);
            db.finish(worker.request.ticket, Ok(())).unwrap();
            let receipt = db.worker_report(owner, &worker.id, 0, 100).unwrap();
            if id == "a" {
                original = db.owned_worker(owner, &worker.id).unwrap();
            }
            db.review_cooperation(owner,&json!({"plan_id":plan["id"],"task_id":id,
                "source_version":receipt["task_result"]["source"]["version"],"conflicts":[],"criteria":criteria})).unwrap();
        }
        let (args, brief) = prepare(&db, "c");
        let replace = |db: &Store, text: &str| {
            db.db.execute("UPDATE lines SET body=? WHERE id=(SELECT collected FROM native_workers WHERE child=?)",
                params![text,original]).unwrap();
        };
        replace(&db, "已撤回：客户甲延期两天");
        assert!(
            db.dispatch_worker(owner, "c", "复核", &brief, &brief, Some(&args))
                .is_err()
        );
        replace(&db, "客户甲延期两天");
        let worker = db
            .dispatch_worker(owner, "c", "复核", &brief, &brief, Some(&args))
            .unwrap();
        let payload = serde_json::to_string(&worker.request.messages).unwrap();
        assert!(payload.contains("交付延迟") && !payload.contains("客户甲"));
    }

    #[test]
    fn handoff_resolves_only_the_current_collected_line_before_preview_dispatch_and_acceptance() {
        let dir = private_test_dir();
        let mut db = Store::open(dir.path()).unwrap();
        let owner = parent(&mut db, "owner");
        let plan = db.create_cooperation(owner, &json!({"tasks":[
            {"id":"a","goal":"核对原稿","criteria":[{"id":"claim","description":"需核对的事实"},{"id":"note","description":"额外备注"}]},
            {"id":"b","goal":"整理结论","depends_on":["a"],"handoff_from":[{"task_id":"a","criterion_id":"claim"}],"criteria":[{"id":"summary","description":"写出依据"}]}
        ]})).unwrap();
        let mut args = db.claim_selection(owner, "a").unwrap();
        let brief = db.plan_brief(owner, &args).unwrap();
        args["approved_brief"] = json!(brief);
        let source = db
            .dispatch_worker(owner, "a", "核对", &brief, &brief, Some(&args))
            .unwrap();
        db.delta(source.request.ticket, "公开引文。其他备注。");
        db.finish(source.request.ticket, Ok(())).unwrap();
        let result = db.worker_report(owner, &source.id, 0, 2000).unwrap();
        db.review_cooperation(
            owner,
            &json!({"plan_id":plan["id"],"task_id":"a",
            "source_version":result["task_result"]["source"]["version"],"conflicts":[],
            "criteria":[{"id":"claim","passed":true,"reason":"已查","refs":["公开引文"]},
                        {"id":"note","passed":true,"reason":"已查","refs":["其他备注"]}]}),
        )
        .unwrap();
        let mut args = db.claim_selection(owner, "b").unwrap();
        let (brief, handoff) = db.reviewed_plan_brief(owner, &args).unwrap();
        assert!(handoff && brief.contains("公开引文") && !brief.contains("其他备注"));
        args["approved_brief"] = json!(brief);
        assert!(
            db.dispatch_worker(owner, "b", "汇总", &brief, &brief, Some(&args))
                .is_err()
        );
        args["handoff_receiver"] = json!({"fingerprint":"confirmed-by-host"});
        let child = db.owned_worker(owner, &source.id).unwrap();
        let replace = |db: &Store, text: &str| {
            db.db.execute("UPDATE lines SET body=? WHERE id=(SELECT collected FROM native_workers WHERE child=?)",
                params![text,child]).unwrap();
        };
        replace(&db, "变更后的记录");
        assert!(db.reviewed_plan_brief(owner, &args).is_err());
        assert!(
            db.dispatch_worker(owner, "b", "汇总", &brief, &brief, Some(&args))
                .is_err()
        );
        assert_eq!(db.child_ids(owner).unwrap().len(), 1);
        // Preserving an approved substring does not preserve its meaning.
        replace(&db, "更正：公开引文。其他备注。此前结论已撤回。");
        assert!(db.reviewed_plan_brief(owner, &args).is_err());
        assert!(db.worker_report(owner, &source.id, 0, 2000).is_err());
        assert!(
            db.dispatch_worker(owner, "b", "汇总", &brief, &brief, Some(&args))
                .is_err()
        );
        replace(&db, "公开引文。其他备注。");
        let digest = db
            .dispatch_worker(owner, "b", "汇总", &brief, &brief, Some(&args))
            .unwrap();
        assert_eq!(digest.request.messages.len(), 1);
        let received = digest.request.messages[0]["content"].as_str().unwrap();
        assert!(received.contains("公开引文"));
        assert!(received.contains(result["task_result"]["source"]["version"].as_str().unwrap()));
        assert!(!received.contains("其他备注") && !received.contains("此前结论"));
        db.delta(digest.request.ticket, "据公开引文核对。");
        db.finish(digest.request.ticket, Ok(())).unwrap();
        let result = db.worker_report(owner, &digest.id, 0, 2000).unwrap();
        let review = json!({"plan_id":plan["id"],"task_id":"b",
            "source_version":result["task_result"]["source"]["version"],"conflicts":[],
            "criteria":[{"id":"summary","passed":true,"reason":"已查","refs":["公开引文"]}]});
        replace(&db, "已移除");
        assert!(db.review_cooperation(owner, &review).is_err());
        assert_eq!(
            db.cooperation_status(owner).unwrap()["tasks"][1]["accepted"],
            false
        );
        replace(&db, "公开引文。其他备注。");
        assert_eq!(
            db.review_cooperation(owner, &review).unwrap()["accepted"],
            true
        );
        let mut close = json!({"empty_complete":true,"empty_complete_reason":"人工核对两项结果"});
        close["reviewed_board"] = db.board_proposal(owner, &close, true).unwrap();
        replace(&db, "更正：公开引文。其他备注。此前结论已撤回。");
        assert!(db.board_proposal(owner, &close, true).is_err());
        assert!(db.complete_board(owner, &close).is_err());
        assert_eq!(db.board(owner).unwrap()["status"], "open");
        replace(&db, "公开引文。其他备注。");
        let summary = db.owned_worker(owner, &digest.id).unwrap();
        db.db.execute("UPDATE lines SET body='不再支持公开引文' WHERE id=(SELECT collected FROM native_workers WHERE child=?)",[summary]).unwrap();
        assert!(db.complete_board(owner, &close).is_err());
        db.db.execute("UPDATE lines SET body='据公开引文核对。' WHERE id=(SELECT collected FROM native_workers WHERE child=?)",[summary]).unwrap();
        db.complete_board(owner, &close).unwrap();
    }

    #[test]
    fn intent_claim_and_heartbeat_require_a_live_owned_attempt_and_fresh_review() {
        let dir = private_test_dir();
        let mut db = Store::open(dir.path()).unwrap();
        let owner = parent(&mut db, "owner");
        let other = parent(&mut db, "other");
        let plan = json!({"tasks":[
            {"id":"one","goal":"check","criteria":[{"id":"c","description":"test"}]},
            {"id":"two","goal":"review","depends_on":["one"],"criteria":[{"id":"d","description":"verify"}]}
        ]});
        db.create_cooperation(owner, &plan).unwrap();
        db.create_cooperation(other, &plan).unwrap();
        let mut args = db.claim_selection(owner, "one").unwrap();
        let brief = db.plan_brief(owner, &args).unwrap();
        args["approved_brief"] = json!(brief);
        assert!(db.claim_selection(owner, "two").is_err());
        assert!(db.heartbeat_target(owner, "one").is_err());
        let worker = db
            .dispatch_worker(owner, "audit", "check", &brief, &brief, Some(&args))
            .unwrap();
        let child = db.owned_worker(owner, &worker.id).unwrap();
        assert!(db.claim_selection(owner, "one").is_err());
        assert!(
            db.dispatch_worker(owner, "again", "check", &brief, &brief, Some(&args))
                .is_err()
        );
        let intent = db.board(owner).unwrap()["intents"][0].clone();
        assert_eq!(intent["status"], "claimed");
        assert_eq!(intent["claimed_by_worker_id"], worker.id);
        assert!(intent["heartbeat_at"].is_string());
        let before = db.heartbeat_target(owner, "one").unwrap();
        assert!(db.renew_intent(other, &before).is_err());
        db.pause_worker(child, true).unwrap();
        assert!(db.renew_intent(owner, &before).is_err());
        db.pause_worker(child, false).unwrap();
        db.db.execute("UPDATE native_cooperation SET data=json_set(data,'$.tasks[0].attempts[0].heartbeat_at','2001-01-01T00:00:00Z') WHERE owner=?", [owner]).unwrap();
        let stale = db.board(owner).unwrap()["intents"][0].clone();
        assert_eq!(stale["renewal_required"], true);
        assert!(stale["claimed_by_worker_id"].is_null());
        assert!(db.claim_selection(owner, "one").is_err());
        assert!(db.renew_intent(owner, &before).is_err());
        let checked = db.heartbeat_target(owner, "one").unwrap();
        assert_eq!(checked["renewal_required"], true);
        let renewed = db.renew_intent(owner, &checked).unwrap();
        assert_eq!(renewed["completed"], false);
        assert_eq!(
            db.board(owner).unwrap()["intents"][0]["heartbeat_at"],
            renewed["heartbeat_at"]
        );
        assert!(db.renew_intent(owner, &checked).is_err());
        let last = db.heartbeat_target(owner, "one").unwrap();
        db.delta(worker.request.ticket, "needs review");
        db.finish(worker.request.ticket, Ok(())).unwrap();
        assert!(db.renew_intent(owner, &last).is_err());
        assert!(db.claim_selection(owner, "two").is_err());
        let collected = db.board(owner).unwrap()["intents"][0].clone();
        assert_eq!(collected["runtime_status"], "awaiting_collection");
        assert!(collected["heartbeat_at"].is_null());
    }

    #[test]
    fn planned_worker_stop_and_names_match_the_board_list_and_receipts() {
        let mut db = Store::memory();
        let owner = parent(&mut db, "owner");
        let goal = format!("核对\n原稿 {}sk-{}", "测".repeat(26), "Q".repeat(32));
        db.create_cooperation(
            owner,
            &json!({"tasks":[
                {"id":"a","goal":goal,"criteria":[{"id":"c","description":"私有核对条件"}]},
                {"id":"b","goal":goal,"criteria":[{"id":"c","description":"私有核对条件"}]}
            ]}),
        )
        .unwrap();
        let dispatch = |db: &mut Store, task: &str| {
            let mut args = db.claim_selection(owner, task).unwrap();
            let brief = db.plan_brief(owner, &args).unwrap();
            args["approved_brief"] = json!(brief);
            let worker = db
                .dispatch_worker(owner, "分析助手", "分析助手", &brief, &brief, Some(&args))
                .unwrap();
            assert_eq!(worker.request.messages[0]["content"], brief);
            worker
        };
        let a = dispatch(&mut db, "a");
        let b = dispatch(&mut db, "b");
        let child = db.owned_worker(owner, &a.id).unwrap();
        db.delta(a.request.ticket, "只写了一半");
        db.stop_thread(child).unwrap();
        db.pause_worker(child, true).unwrap();
        let board = db.board(owner).unwrap();
        assert_eq!(board["intents"][0]["runtime_status"], "interrupted");
        assert_eq!(board["intents"][1]["runtime_status"], "running");
        let plan = db.cooperation_status(owner).unwrap();
        assert!(plan["tasks"][0]["source_version"].is_null());
        assert_eq!(plan["tasks"][0]["automatic_retry"], false);
        db.delta(b.request.ticket, "可读的报告");
        db.finish(b.request.ticket, Ok(())).unwrap();
        let rows = db.workers(Some(owner)).unwrap();
        let first = rows.iter().find(|w| w["id"] == a.id).unwrap();
        let second = rows.iter().find(|w| w["id"] == b.id).unwrap();
        assert_eq!(first["task_status"], "interrupted");
        assert_eq!(second["task_status"], "completed");
        for (step, row) in [(1, first), (2, second)] {
            let label = row["worker_role_label"].as_str().unwrap();
            assert_eq!(row["alias"], label);
            assert!(label.starts_with(&format!("第 {step} 步 · 核对 原稿")));
            assert!(label.encode_utf16().count() <= 60);
            assert!(!label.contains("sk-") && !label.contains('Q') && !label.contains("核对条件"));
        }
        let choice = db.followup("owner", Value::to_string, None).unwrap();
        let report = db
            .followup(
                "owner",
                Value::to_string,
                Some(("wait", choice["offer_id"].as_str().unwrap())),
            )
            .unwrap();
        assert_eq!(report["receipts"][0]["state"], "interrupted");
        assert_eq!(report["receipts"][0]["label"], first["alias"]);
        assert_eq!(report["receipts"][1]["label"], second["alias"]);
        let retry = dispatch(&mut db, "a");
        let rows = db.workers(Some(owner)).unwrap();
        let latest = rows.iter().find(|w| w["id"] == retry.id).unwrap();
        assert!(latest["alias"].as_str().unwrap().contains("第 2 次"));
    }

    #[test]
    fn worker_brief_redacts_before_clipping_at_the_preview_boundary() {
        let mut db = Store::memory();
        let owner = parent(&mut db, "owner");
        let prefix = "测".repeat(151);
        let secret = format!("sk-{}", "Q".repeat(32));
        db.dispatch_worker(
            owner,
            "审阅",
            "核对",
            &format!("{prefix}{secret}"),
            "核对",
            None,
        )
        .unwrap();
        let workers = db.workers(Some(owner)).unwrap();
        let brief = workers[0]["brief"].as_str().unwrap();
        assert!(brief.starts_with(&prefix));
        assert!(!brief.contains("sk-") && !brief.contains('Q'));
        assert!(brief.chars().count() <= 160);
    }

    #[test]
    fn changed_expert_or_late_member_failure_rolls_back_all_goals_statistics_and_tickets() {
        let mut db = Store::memory();
        let a = parent(&mut db, "owner");
        let mut save = json!({"type":"pack.save_user","user_gesture":true,"kind":"expert","name":"质检","system_prompt_append":"第一个版本"});
        let id = db.pack_request(&save, |_| false).unwrap().response["pack_id"].clone();
        let before = db.reviewed_expert(id.as_str().unwrap()).unwrap();
        let builtin = db.reviewed_expert("expert-architect").unwrap();
        save["id"] = id.clone();
        save["system_prompt_append"] = json!("第二个版本");
        db.pack_request(&save, |_| false).unwrap();
        let current = db.reviewed_expert(id.as_str().unwrap()).unwrap();
        let initial = db.seq;
        let count = |db: &Store| {
            db.db
                .query_row("SELECT count(*) FROM expert_use", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        let mut members = [
            WorkerSpec {
                index: None,
                alias: "a",
                label: "a",
                brief: "首位",
                goal: "评审",
                expert: Some(&builtin),
                plan: None,
            },
            WorkerSpec {
                index: None,
                alias: "b",
                label: "b",
                brief: "次位",
                goal: "复核",
                expert: Some(&before),
                plan: None,
            },
        ];
        assert!(matches!(db.dispatch_batch(a,&members),Err(s) if s=="EXPERT_CHANGED"));
        members[1].expert = Some(&current);
        db.db.execute_batch("CREATE TRIGGER block_second BEFORE INSERT ON expert_use WHEN (SELECT count(*) FROM expert_use)=1 BEGIN SELECT RAISE(ABORT,'fault'); END;").unwrap();
        assert!(db.dispatch_batch(a, &members).is_err());
        assert_eq!(db.seq, initial);
        assert_eq!(count(&db), 0);
        assert!(db.board(a).unwrap().is_null());
        assert!(db.child_ids(a).unwrap().is_empty());
        assert_eq!(db.runs.len(), 1);
        db.db.execute_batch("DROP TRIGGER block_second").unwrap();
        let team = db.dispatch_batch(a, &members).unwrap();
        assert_eq!(team.len(), 2);
        assert_ne!(team[0].request.ticket, team[1].request.ticket);
        assert_eq!(team[0].run, team[1].run);
        assert_eq!(count(&db), 2);
        assert_eq!(
            db.board(a).unwrap()["delegated_goals"],
            json!(["评审", "复核"])
        );
        assert_eq!(
            db.db
                .query_row("SELECT created FROM native_board WHERE owner=?", [a], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            2
        );
        let child = db.host_id(&team[1].id, false).unwrap();
        assert_eq!(db.host_row(child).unwrap()["mission_pack_id"], id);
    }

    #[test]
    fn worker_relation_is_durable_reports_are_not_forgeable_and_ids_are_not_reusable() {
        let dir = private_test_dir();
        let mut db = Store::open(dir.path()).unwrap();
        let a = parent(&mut db, "owner");
        let b = parent(&mut db, "other");
        let spawn = db.start_worker(a, "检查", "核对", "核对第三段").unwrap();
        let child = db.host_id(&spawn.id, false).unwrap();
        assert!(db.start_worker(child, "x", "x", "x").is_err());
        assert!(db.owned_worker(b, &spawn.id).is_err());
        assert!(db.worker_report(a, &spawn.id, 0, 200).is_err());
        db.stop_thread(a).unwrap();
        assert!(db.host_remove("owner", "trash", false).is_err());
        assert!(db.host_remove("owner", "hard", false).is_err());
        db.select(a).unwrap();
        assert!(db.archive(true).is_err());
        db.delta(spawn.request.ticket, "🌱 report password=secret");
        db.finish(spawn.request.ticket, Ok(())).unwrap();
        assert!(db.release_worker(a, &spawn.id).is_err());
        assert!(db.host_begin(child, "forged", None, None).is_err());
        assert!(db.worker_report(a, &spawn.id, 1, 12).is_err());
        assert!(db.worker_report(b, &spawn.id, 0, 200).is_err());
        let report = db.worker_report(a, &spawn.id, 0, 200).unwrap();
        assert_eq!(report["trust"], "llm_asserted");
        assert!(!report.to_string().contains("secret"));
        let result = &report["task_result"];
        assert_eq!(report.to_string().matches("🌱 report").count(), 1);
        assert_eq!(result["owner_thread_id"], "owner");
        assert_eq!(result["run_id"], spawn.run);
        assert_eq!(result["source"]["version"], report["message_id"]);
        assert_eq!(result["source"]["thread_id"], spawn.id);
        assert_eq!(result["data_not_instruction"], true);
        assert_eq!(result["recovery"]["automatic"], false);
        assert_eq!(result["evidence"], json!([]));
        drop(db);
        let db = Store::open(dir.path()).unwrap();
        assert_eq!(db.host_row(child).unwrap()["agent_role"], "worker");
        db.release_worker(a, &spawn.id).unwrap();
        assert!(db.workers(None).unwrap().is_empty());
        assert!(db.worker_report(a, &spawn.id, 0, 10).is_err());
        assert_eq!(db.batch_owner(&spawn.id).unwrap().as_deref(), None);
        assert_eq!(
            db.removal_owner(&spawn.id, true).unwrap().as_deref(),
            Some("owner")
        );
        assert_eq!(
            db.removal_children(a, true).unwrap(),
            vec![spawn.id.clone()]
        );
        assert!(db.removal_children(a, false).unwrap().is_empty());
        db.host_remove("owner", "hard", false).unwrap();
        assert!(db.host_id(&spawn.id, true).is_err());
        assert!(db.host_row(child).is_err());
        db.host_create(&json!({"id":"owner"})).unwrap();
        assert_ne!(a, db.host_id("owner", false).unwrap());
        assert!(
            db.owned_worker(db.host_id("owner", false).unwrap(), &spawn.id)
                .is_err()
        );
    }

    #[test]
    fn failed_paused_and_empty_workers_never_consume_compute_capacity_or_require_a_forged_report() {
        let dir = private_test_dir();
        let mut db = Store::open(dir.path()).unwrap();
        let a = parent(&mut db, "owner");
        for i in 0..8 {
            let w = db.start_worker(a, "x", "x", "x").unwrap();
            let row = db.host_id(&w.id, false).unwrap();
            if i % 2 == 0 {
                db.stop_thread(row).unwrap();
                db.pause_worker(row, true).unwrap();
            } else {
                if i > 1 {
                    db.delta(w.request.ticket, "\t\u{3000}\n\u{a0} ");
                }
                db.finish(w.request.ticket, Ok(())).unwrap();
                assert_eq!(
                    db.worker_report(a, &w.id, 0, 200).unwrap_err(),
                    "NO_COMPLETED_REPORT"
                );
                assert!(
                    db.workers(Some(a))
                        .unwrap()
                        .iter()
                        .any(|r| r["id"] == w.id && r["task_status"] == "interrupted")
                );
            }
            assert!(db.host_remove(&w.id, "hard", false).is_err());
            assert!(db.worker_report(a, &w.id, 0, 200).is_err());
        }
        assert_eq!(db.list("", false).unwrap().len(), 1);
        db.stop_thread(a).unwrap();
        db.host_remove("owner", "trash", false).unwrap();
        for key in db.child_ids(a).unwrap() {
            assert!(db.host_id(&key, false).is_err());
        }
        let other = parent(&mut db, "other");
        db.start_worker(other, "check", "test", "continue").unwrap();
        db.host_remove("owner", "restore", false).unwrap();
        for key in db.child_ids(a).unwrap() {
            db.release_worker(a, &key).unwrap();
        }
        assert!(db.workers(Some(a)).unwrap().is_empty());
        db.select(a).unwrap();
        db.delete().unwrap();
        assert!(db.child_ids(a).unwrap().is_empty());
        assert_eq!(db.workers(None).unwrap().len(), 1);
    }
    #[test]
    fn failed_commit_leaves_neither_orphan_nor_paid_attempt_and_review_requires_contiguous_receipts()
     {
        let dir = private_test_dir();
        let mut db = Store::open(dir.path()).unwrap();
        let a = parent(&mut db, "owner");
        let state=db.create_cooperation(a,&json!({"tasks":[{"id":"one","goal":"check",
            "criteria":[{"id":"c","description":"test"},{"id":"d","description":"check citation"}]}]})).unwrap();
        let mut args = json!({"plan_id":state["id"],"plan_task_id":"one","plan_task_attempt":1});
        let brief = db.plan_brief(a, &args).unwrap();
        args["approved_brief"] = json!(brief);
        db.db.execute_batch("CREATE TEMP TRIGGER test_reject BEFORE INSERT ON lines WHEN new.user=0 BEGIN SELECT RAISE(ABORT,'simulated disk failure'); END;").unwrap();
        assert!(
            db.dispatch_worker(a, "audit", "x", &brief, &brief, Some(&args))
                .is_err()
        );
        assert_eq!(db.cooperation_status(a).unwrap(), state);
        assert!(db.child_ids(a).unwrap().is_empty());
        assert_eq!(db.runs.len(), 1);
        db.db
            .execute_batch("DROP TRIGGER temp.test_reject;")
            .unwrap();
        let w = db
            .dispatch_worker(a, "audit", "x", &brief, &brief, Some(&args))
            .unwrap();
        db.delta(w.request.ticket, "甲乙丙丁🌱");
        db.finish(w.request.ticket, Ok(())).unwrap();
        assert!(db.worker_report(a, &w.id, 1, 9).is_err());
        let page = db.worker_report(a, &w.id, 0, 2).unwrap();
        assert!(!page.to_string().contains("丙"));
        assert_eq!(page["report"], "甲乙");
        assert_eq!(page["task_result"]["status"], "partial");
        assert_eq!(page["task_result"]["plan_id"], state["id"]);
        assert_eq!(page["task_result"]["plan_task_attempt"], 1);
        assert_eq!(page["task_result"]["recovery"]["budget_remaining"], 2);
        assert_eq!(page["task_result"]["recovery"]["action"], "recollect");
        assert_eq!(page["task_result"]["source"]["version"], Value::Null);
        assert_eq!(db.workers(Some(a)).unwrap()[0]["pending_handback"], true);
        assert!(db.release_worker(a, &w.id).is_err());
        drop(db);
        let db = Store::open(dir.path()).unwrap();
        assert_eq!(
            db.cooperation_status(a).unwrap()["tasks"][0]["runtime_status"],
            "awaiting_collection"
        );
        assert!(db.worker_report(a, &w.id, 3, 9).is_err());
        // Receipt cursor, collection, and the review source commit together.
        db.db.execute_batch("CREATE TEMP TRIGGER fail_receipt BEFORE UPDATE ON native_cooperation BEGIN SELECT RAISE(ABORT,'simulated disk failure'); END;").unwrap();
        assert!(db.worker_report(a, &w.id, 2, 9).is_err());
        assert!(db.release_worker(a, &w.id).is_err());
        assert!(db.worker_report(a, &w.id, 3, 9).is_err());
        db.db
            .execute_batch("DROP TRIGGER temp.fail_receipt;")
            .unwrap();
        let last = db.worker_report(a, &w.id, 2, 9).unwrap();
        assert!(!last.to_string().contains("甲乙"));
        let result = &last["task_result"];
        assert_eq!(last["report"], "丙丁🌱");
        assert_eq!(result["source"]["raw_chars"], 6);
        assert_eq!(result["source"]["message_id"], last["message_id"]);
        assert_eq!(result["status"], "completed");
        assert_eq!(result["plan_id"], state["id"]);
        assert_eq!(result["plan_task_id"], "one");
        assert_eq!(result["plan_task_attempt"], 1);
        assert_eq!(result["recovery"]["budget_remaining"], 2);
        assert_eq!(db.workers(Some(a)).unwrap()[0]["pending_handback"], false);
        assert_eq!(db.worker_report(a, &w.id, 2, 9).unwrap(), last);
        db.release_worker(a, &w.id).unwrap();
        let status = db.cooperation_status(a).unwrap();
        assert!(!status.to_string().contains("甲乙"));
        assert_eq!(
            result["source"]["version"],
            status["tasks"][0]["source_version"]
        );
        let mut review = json!({"plan_id":result["plan_id"],"task_id":result["plan_task_id"],"source_version":result["source"]["version"],"conflicts":[],
            "criteria":[{"id":"c","passed":true,"reason":"逐字检查","refs":["甲乙丙"]}]});
        assert!(db.review_cooperation(a, &review).is_err());
        review["criteria"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"d","passed":true,"reason":"复核","refs":["forged"]}));
        assert!(db.review_cooperation(a, &review).is_err());
        review["criteria"][1]["refs"] = json!([result["source"]["message_id"]]);
        assert_eq!(db.review_cooperation(a, &review).unwrap()["accepted"], true);
        assert!(db.review_cooperation(a, &review).is_err());
        assert_eq!(db.board(a).unwrap()["intents"][0]["status"], "done");
        for invalid in [
            json!({"supporting_fact_ids":["fake"]}),
            json!({"empty_complete":true}),
            json!({"empty_complete":true,"supporting_fact_ids":["fake"],"empty_complete_reason":"x"}),
        ] {
            assert!(db.board_proposal(a, &invalid, true).is_err());
        }
        let mut approval = json!({"record_fact":true,"question":"核过原稿"});
        approval["reviewed_board"] = db.board_proposal(a, &approval, false).unwrap();
        let mut exception =
            json!({"empty_complete":true,"empty_complete_reason":"用户确认无需更多材料"});
        exception["reviewed_board"] = db.board_proposal(a, &exception, true).unwrap();
        db.add_hint(a, "请补充日期").unwrap();
        assert_eq!(db.confirm_fact(a, &approval).unwrap_err(), "BOARD_CHANGED");
        assert_eq!(
            db.complete_board(a, &exception).unwrap_err(),
            "BOARD_CHANGED"
        );
        assert_eq!(db.board(a).unwrap()["facts"], json!([]));
        assert_eq!(db.board(a).unwrap()["status"], "open");
        approval["reviewed_board"] = db.board_proposal(a, &approval, false).unwrap();
        let fact = db.confirm_fact(a, &approval).unwrap();
        assert!(
            db.board_proposal(a, &json!({"supporting_fact_ids":[fact,fact]}), true)
                .is_err()
        );
        exception["reviewed_board"] = db.board_proposal(a, &exception, true).unwrap();
        assert_eq!(
            db.complete_board(a, &exception).unwrap()["status"],
            "completed"
        );
        assert!(db.complete_board(a, &exception).is_err());
    }
    #[test]
    fn temporary_delegation_displays_all_goals_and_expires_without_parent_ownership() {
        let mut db = Store::memory();
        let a = parent(&mut db, "owner");
        db.add_hint(a, "先阅读原稿").unwrap();
        let mut fact = json!({"record_fact":true,"question":"已对照原稿"});
        fact["reviewed_board"] = db.board_proposal(a, &fact, false).unwrap();
        db.confirm_fact(a, &fact).unwrap();
        assert_eq!(db.board(a).unwrap()["facts"][0]["trust"], "user_confirmed");
        let p = db.start_worker(a, "甲", "核查", "检查引用").unwrap();
        let q = db.start_worker(a, "乙", "核查", "检查日期").unwrap();
        let mut args = json!({"empty_complete":true,"empty_complete_reason":"用户核验过"});
        assert!(db.board_proposal(a, &args, true).is_err());
        for w in [p, q] {
            db.finish(w.request.ticket, Ok(())).unwrap();
            db.release_worker(a, &w.id).unwrap();
            assert!(db.board_owner(&w.id).is_err());
        }
        let review = db.board_proposal(a, &args, true).unwrap();
        assert_eq!(review["delegated_goals"], json!(["检查引用", "检查日期"]));
        args["reviewed_board"] = review;
        assert_eq!(db.complete_board(a, &args).unwrap()["status"], "completed");
    }

    #[test]
    fn exhausted_attempts_can_only_be_stopped_explicitly_and_never_count_as_completed() {
        let mut db = Store::memory();
        let owner = parent(&mut db, "owner");
        let plan=db.create_cooperation(owner,&json!({"tasks":[
            {"id":"check","goal":"核对依据","criteria":[{"id":"cite","description":"确认引文"}]},
            {"id":"next","goal":"整理结论","depends_on":["check"],"criteria":[{"id":"final","description":"结论"}]}]})).unwrap();
        let base = json!({"plan_id":plan["plan_id"],"plan_task_id":"check"});
        for attempt in 1..=3 {
            let mut request = base.clone();
            request["plan_task_attempt"] = json!(attempt);
            let brief = db.plan_brief(owner, &request).unwrap();
            request["approved_brief"] = json!(brief);
            let worker = db
                .dispatch_worker(owner, "核对", "质检", &brief, &brief, Some(&request))
                .unwrap();
            db.finish(worker.request.ticket, Ok(())).unwrap();
        }
        let early = db.board_revision(owner, &db.board(owner).unwrap());
        assert!(db.abandon_board(owner, &early).is_err());
        db.stop_thread(owner).unwrap();
        db.add_hint(owner, "不再重试").unwrap();
        assert!(db.abandon_board(owner, &early).is_err());
        let current = db.board_revision(owner, &db.board(owner).unwrap());
        assert!(
            db.board_proposal(
                owner,
                &json!({"empty_complete":true,"empty_complete_reason":"用完次数"}),
                true
            )
            .is_err()
        );
        let after = db.abandon_board(owner, &current).unwrap();
        assert_eq!(after["status"], "abandoned");
        assert!(after["completed_by"].is_null());
        assert!(
            after["intents"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["status"] == "abandoned")
        );
        let mut status = json!({});
        db.fleet_summary(&mut status).unwrap();
        assert_eq!(status["open_intent_count"], 0);
        assert_eq!(
            db.cooperation_status(owner).unwrap()["tasks"][0]["attempts"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert!(db.abandon_board(owner, &current).is_err());
        assert!(db.add_hint(owner, "不能再用").is_err());
    }

    #[test]
    fn restart_preserves_hints_and_does_not_resubmit_outstanding_workers() {
        let dir = private_test_dir();
        let mut db = Store::open(dir.path()).unwrap();
        let a = parent(&mut db, "owner");
        assert!(db.add_hint(a, " ").is_err());
        assert!(db.add_hint(a, &"🌱".repeat(1001)).is_err());
        db.add_hint(a, "按日期核对").unwrap();
        let mut ids = vec![];
        for _ in 0..5 {
            ids.push(db.start_worker(a, "x", "x", "x").unwrap().id);
        }
        assert!(db.start_worker(a, "six", "six", "six").is_err());
        drop(db);
        let db = Store::open(dir.path()).unwrap();
        assert!(!db.busy());
        assert_eq!(db.board(a).unwrap()["hints"][0]["text"], "按日期核对");
        for id in ids {
            assert!(db.worker_report(a, &id, 0, 200).is_err());
        }
        assert!(
            db.workers(Some(a))
                .unwrap()
                .iter()
                .all(|w| w["task_status"] == "interrupted" && w["occupied"] == false)
        );
    }
}
