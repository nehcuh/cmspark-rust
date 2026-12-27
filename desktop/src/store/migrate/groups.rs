//! An archive can add projects and attach matching chats. Local renames,
//! moves, ungrouping and deletions always win over a later import.
use super::{
    source::{Folder, Scan},
    *,
};
use crate::store::projects::{MAX_BINDINGS, MAX_PROJECTS, MAX_REVISION, project_name, valid_uuid};
use rusqlite::{OptionalExtension, Transaction};
use serde::Deserialize;
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Deserialize)]
struct Index {
    format_version: u8,
    revision: u64,
    projects: Vec<Project>,
    bindings: Vec<Membership>,
}

#[derive(Deserialize, Serialize)]
struct Project {
    id: String,
    name: String,
    created_at: String,
    updated_at: String,
    archived_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Membership {
    thread_id: String,
    thread_created_at: String,
    project_id: String,
}

#[derive(Default)]
pub(super) struct Groups {
    revision: i64,
    projects: Vec<Item<Project>>,
    memberships: Vec<Item<Membership>>,
}

pub(super) fn read(scan: &mut Scan<'_>, dir: &Folder<'_>, db: &Connection) -> Result<()> {
    let index: Index = scan.json(dir, "projects.json")?;
    if index.format_version != 1 || index.revision > MAX_REVISION as u64 {
        return Err(INVALID.into());
    }
    if index.projects.len() > MAX_PROJECTS as usize || index.bindings.len() > MAX_BINDINGS as usize
    {
        return Err(LIMIT.into());
    }
    let (revision, rows, links): (i64, i64, i64) = save::read(db, scan.stop, || {
        db.query_row(
        "SELECT revision,(SELECT count(*) FROM projects),(SELECT count(*) FROM project_bindings) FROM project_state WHERE singleton=1",
        [], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
    })?;
    scan.seal_project_revision(revision);
    let mut groups = Groups {
        revision,
        ..Groups::default()
    };
    let mut seen = HashSet::new();
    let mut available = HashSet::new();
    let binding_only = scan
        .only
        .is_some_and(|target| target.kind == Kind::Membership);
    let dependency = scan.only.and_then(|target| {
        index
            .bindings
            .iter()
            .find(|b| *target == Scope::new(Kind::Membership, &b.thread_id))
            .map(|b| b.project_id.as_str())
    });
    for (n, mut project) in index.projects.into_iter().enumerate() {
        check(scan.stop)?;
        let scope = Scope::new(Kind::Project, &project.id);
        if scan.only.is_some_and(|target| target != &scope)
            && dependency != Some(project.id.as_str())
        {
            continue;
        }
        let mut mark = Mark::start(scope, n + 1, &scan.batch.counts);
        mark.set_title(&project.name, &project.id);
        if !valid_uuid(&project.id) || !seen.insert(project.id.clone()) {
            return Err(INVALID.into());
        }
        for stamp in [&project.created_at, &project.updated_at]
            .into_iter()
            .chain(project.archived_at.iter())
        {
            archive::date(stamp)?;
        }
        project.name = archive::clean(
            project_name(Some(&serde_json::Value::String(project.name))).map_err(|_| INVALID)?,
            &mut scan.batch.counts,
        );
        let id = project.id.clone();
        if binding_only {
            // A relationship may use an already imported project. It may
            // never create the project as a side effect of retrying the link.
            if let Some(prior) = scan.known.get(&key("project", &id))
                && prior == &hash(&serde_json::to_vec(&project).map_err(|_| INVALID)?)
            {
                available.insert(id);
            }
            scan.batch.counts = Counts::default();
            continue;
        }
        let prior = scan.batch.counts.conflicts;
        let before = groups.projects.len();
        if let Some(item) = scan.item(key("project", &id), project)? {
            groups.projects.push(item);
        }
        mark.finish(&mut scan.batch.counts, groups.projects.len() > before);
        if prior == scan.batch.counts.conflicts {
            available.insert(id);
        }
    }
    seen.clear();
    for (n, binding) in index.bindings.into_iter().enumerate() {
        check(scan.stop)?;
        let scope = Scope::new(Kind::Membership, &binding.thread_id);
        if scan.only.is_some_and(|target| target != &scope) {
            continue;
        }
        let mark = Mark::start(scope, n + 1, &scan.batch.counts);
        if !seen.insert(binding.thread_id.clone()) {
            return Err(INVALID.into());
        }
        if !available.contains(&binding.project_id)
            || scan
                .batch
                .incarnations
                .get(&binding.thread_id)
                .map(|d| &d.created_at)
                != Some(&binding.thread_created_at)
        {
            scan.batch
                .counts
                .skip("需先迁入匹配的项目与原对话，请核对创建时间");
            mark.finish(&mut scan.batch.counts, false);
            continue;
        }
        let thread = key("thread", &binding.thread_id);
        let Some(item) = scan.item(key("membership", &binding.thread_id), binding)? else {
            mark.finish(&mut scan.batch.counts, false);
            continue;
        };
        if scan.known.contains_key(&thread) {
            let can_bind: bool =
                save::read(db, scan.stop, || {
                    db.query_row(
                "SELECT EXISTS(SELECT 1 FROM archive_imports a JOIN threads t ON t.id=a.thread
                 JOIN host_threads h ON h.thread=t.id WHERE a.origin=? AND h.trashed IS NULL
                 AND NOT EXISTS(SELECT 1 FROM project_bindings b WHERE b.thread=t.id))",
                [&thread],|r|r.get(0))
                })?;
            if !can_bind {
                scan.batch
                    .counts
                    .skip("本机对话已移除或已分组，保留本机选择");
                mark.finish(&mut scan.batch.counts, false);
                continue;
            }
        }
        groups.memberships.push(item);
        mark.finish(&mut scan.batch.counts, true);
    }
    if rows + groups.projects.len() as i64 > MAX_PROJECTS
        || links + groups.memberships.len() as i64 > MAX_BINDINGS
    {
        return Err(LIMIT.into());
    }
    scan.batch.counts.memberships = groups.memberships.len();
    scan.batch.counts.projects = groups.projects.len();
    scan.batch.groups = groups;
    Ok(())
}

impl Groups {
    pub(super) fn commit(self, tx: &Transaction<'_>, stop: &AtomicBool) -> Result<()> {
        if self.projects.is_empty() && self.memberships.is_empty() {
            return Ok(());
        }
        if self.revision >= MAX_REVISION
            || tx
                .execute(
                    "UPDATE project_state SET revision=revision+1 WHERE singleton=1 AND revision=?",
                    [self.revision],
                )
                .map_err(|_| WRITE)?
                != 1
        {
            return Err(CHANGED.into());
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS archive_projects(
            origin TEXT PRIMARY KEY REFERENCES archive_imports(origin),
            project_id TEXT NOT NULL UNIQUE REFERENCES projects(id)
        );",
        )
        .map_err(|_| WRITE)?;
        for item in self.projects {
            check(stop)?;
            let p = item.data;
            let local = Uuid::new_v4().to_string();
            tx.execute("INSERT INTO projects(id,name,created_at,updated_at,archived_at,creation_operation_id,creation_name)
                VALUES (?1,?2,?3,?4,?5,?6,?2)",params![local,p.name,p.created_at,p.updated_at,p.archived_at,Uuid::new_v4().to_string()]).map_err(|_|WRITE)?;
            tx.execute(
                "INSERT INTO archive_imports(origin,revision) VALUES (?,?)",
                params![item.key, item.revision],
            )
            .map_err(|_| WRITE)?;
            tx.execute(
                "INSERT INTO archive_projects(origin,project_id) VALUES (?,?)",
                params![item.key, local],
            )
            .map_err(|_| WRITE)?;
        }
        for item in self.memberships {
            check(stop)?;
            let membership = item.data;
            let mapped:Option<(i64,String)>=tx.query_row(
                "SELECT t.id,p.project_id FROM archive_imports a JOIN threads t ON t.id=a.thread
                 JOIN host_threads h ON h.thread=t.id CROSS JOIN archive_projects p
                 WHERE a.origin=? AND p.origin=? AND h.trashed IS NULL",
                 params![key("thread",&membership.thread_id),key("project",&membership.project_id)],|r|Ok((r.get(0)?,r.get(1)?)))
                 .optional().map_err(|_|WRITE)?;
            let (thread, project) = mapped.ok_or(CHANGED)?;
            tx.execute(
                "INSERT INTO project_bindings(thread,project_id) VALUES (?,?)",
                params![thread, project],
            )
            .map_err(|_| CHANGED)?;
            tx.execute(
                "INSERT INTO archive_imports(origin,revision) VALUES (?,?)",
                params![item.key, item.revision],
            )
            .map_err(|_| WRITE)?;
        }
        Ok(())
    }
}
