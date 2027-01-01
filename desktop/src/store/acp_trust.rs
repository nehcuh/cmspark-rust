//! Only a desktop project can remember an ACP choice. Keep it independent
//! of conversation history, launcher preferences and extension permissions.
use super::*;
use crate::execution::profile;

#[cfg(test)]
mod tests;

const STALE: &str = "项目或助手连接已变化，请重新核对权限。";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS acp_project_trust(
            project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            connection_id TEXT NOT NULL,
            fingerprint TEXT NOT NULL CHECK(fingerprint<>''),
            policy TEXT NOT NULL CHECK(policy IN ('read','auto','never')),
            PRIMARY KEY(project,connection_id)
         );
         CREATE TRIGGER IF NOT EXISTS acp_trust_archive AFTER UPDATE OF archived_at ON projects
         WHEN NEW.archived_at IS NOT NULL BEGIN
            DELETE FROM acp_project_trust WHERE project=NEW.id;
         END;
         CREATE TRIGGER IF NOT EXISTS acp_trust_clear AFTER DELETE ON preferences
         WHEN OLD.k='native-tool-profiles-v1' BEGIN
            DELETE FROM acp_project_trust;
         END;",
    )
    .map_err(db_error)?;

    // Profiles share one JSON preference, normally written with INSERT OR
    // REPLACE. Compare individual records before the old row disappears.
    // Even disable -> enable on the same ID must not bring a grant back.
    for event in ["INSERT", "UPDATE"] {
        db.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS acp_trust_profiles_{event} BEFORE {event} ON preferences
             WHEN NEW.k='native-tool-profiles-v1' AND EXISTS(SELECT 1 FROM acp_project_trust)
             BEGIN
                DELETE FROM acp_project_trust WHERE connection_id NOT IN (
                    SELECT json_extract(a.value,'$.id')
                    FROM preferences p,
                        json_each(CASE WHEN json_valid(p.v) THEN p.v ELSE '[]' END) a,
                        json_each(CASE WHEN json_valid(NEW.v) THEN NEW.v ELSE '[]' END) b
                    WHERE p.k=NEW.k AND a.type='object' AND b.type='object'
                      AND a.value=b.value AND json_extract(a.value,'$.id') IS NOT NULL
                );
             END;"
        ))
        .map_err(db_error)?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn acp_trust(
        &self,
        project: &str,
        connection_id: &str,
        fingerprint: &str,
    ) -> Result<Option<String>> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            s.db.query_row(
                "SELECT t.policy FROM acp_project_trust t JOIN projects p ON p.id=t.project
                 WHERE t.project=? AND t.connection_id=? AND t.fingerprint=? AND p.archived_at IS NULL",
                params![project, connection_id, fingerprint],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)
        })
    }

    pub(crate) fn set_acp_trust(
        &self,
        project: &str,
        connection_id: &str,
        fingerprint: &str,
        policy: Option<&str>,
    ) -> Result<()> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            let tx = s.savepoint("acp_project_trust")?;
            if let Some(policy) = policy {
                if !matches!(policy, "read" | "auto" | "never")
                    || !projects::valid_uuid(project)
                    || fingerprint.trim().is_empty()
                    || fingerprint.len() > 512
                    || fingerprint.chars().any(char::is_control)
                    || !profile::list(s)?.iter().any(|p| {
                        p.connection_id() == connection_id
                            && !p.disabled
                            && p.agent_config().is_some()
                    })
                {
                    return Err(STALE.into());
                }
                let changed = tx
                    .execute(
                        "INSERT INTO acp_project_trust(project,connection_id,fingerprint,policy)
                         SELECT id,?2,?3,?4 FROM projects WHERE id=?1 AND archived_at IS NULL
                         ON CONFLICT(project,connection_id) DO UPDATE SET
                            fingerprint=excluded.fingerprint, policy=excluded.policy",
                        params![project, connection_id, fingerprint, policy],
                    )
                    .map_err(db_error)?;
                if changed != 1 {
                    return Err(STALE.into());
                }
            } else {
                // A missing or changed executable must never block revocation.
                tx.execute(
                    "DELETE FROM acp_project_trust WHERE project=? AND connection_id=?",
                    params![project, connection_id],
                )
                .map_err(db_error)?;
            }
            let persisted: Option<(String, String)> = tx
                .query_row(
                    "SELECT fingerprint,policy FROM acp_project_trust WHERE project=? AND connection_id=?",
                    params![project, connection_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db_error)?;
            if persisted.as_ref().map(|(key, mode)| (key.as_str(), mode.as_str()))
                != policy.map(|mode| (fingerprint, mode))
            {
                return Err("项目权限未能更新，请重试。".into());
            }
            tx.commit()
        })
    }
}
