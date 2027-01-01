//! Wire IDs live beside the existing rows. A desktop-created thread, a restored
//! archive and a panel-created thread use the same journal and foreign keys.
use super::*;

pub(super) fn init(db: &Connection) -> Result<()> {
    // Upgrade the previous version's interrupted lookups while their route
    // records are still available. Missing receipts never imply a search.
    let import_queries: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='native_diagnostics')
             AND NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='public_query_turns')",
            [],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    db.execute_batch("
    BEGIN IMMEDIATE;
    CREATE TABLE IF NOT EXISTS host_threads(
      thread INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
      public_id TEXT UNIQUE NOT NULL DEFAULT(lower(hex(randomblob(12)))),
      created INTEGER NOT NULL, trashed INTEGER,
      metadata TEXT NOT NULL DEFAULT '{}',
      fork_key TEXT UNIQUE, fork_origin TEXT
    );
        CREATE TABLE IF NOT EXISTS native_workers(
          child INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
          parent INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
          run TEXT NOT NULL, label TEXT NOT NULL, paused INTEGER NOT NULL DEFAULT 0,
          collected INTEGER, released INTEGER, CHECK(parent<>child)
        );
        CREATE INDEX IF NOT EXISTS by_parent ON native_workers(parent, child);
    CREATE TABLE IF NOT EXISTS host_messages(
      line INTEGER PRIMARY KEY REFERENCES lines(id) ON DELETE CASCADE,
      thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
      public_id TEXT NOT NULL UNIQUE DEFAULT(lower(hex(randomblob(16)))),
      created INTEGER NOT NULL, submission TEXT, UNIQUE(thread,submission)
    );
    CREATE TABLE IF NOT EXISTS desktop_app_turns(
      line INTEGER PRIMARY KEY REFERENCES lines(id) ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS desktop_web_turns(
      line INTEGER PRIMARY KEY REFERENCES lines(id) ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS desktop_task_window_turns(
      line INTEGER PRIMARY KEY REFERENCES desktop_web_turns(line) ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS public_query_turns(
      line INTEGER PRIMARY KEY REFERENCES lines(id) ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS host_files(
      line INTEGER PRIMARY KEY REFERENCES lines(id) ON DELETE CASCADE, digest TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS host_submission_flags(
      line INTEGER PRIMARY KEY REFERENCES lines(id) ON DELETE CASCADE,
      private_flag INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS browser_observations(
      seq INTEGER PRIMARY KEY, thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
      execution TEXT NOT NULL, tab INTEGER NOT NULL, origin TEXT NOT NULL, observed TEXT NOT NULL,
      closed TEXT, call_id TEXT NOT NULL UNIQUE, observation TEXT UNIQUE, digest TEXT, body TEXT,
      truncated INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS observed_in_thread ON browser_observations(thread, seq);
    CREATE TABLE IF NOT EXISTS retired_submissions(
      thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
      submission TEXT NOT NULL, PRIMARY KEY(thread,submission)
    );
    CREATE TRIGGER IF NOT EXISTS host_retire_archive AFTER UPDATE OF archived ON threads
        WHEN new.archived=1 BEGIN
        UPDATE host_threads SET metadata=json_set(metadata,'$.loop_state.status','stopped_user')
          WHERE thread=new.id AND json_extract(metadata,'$.loop_state.status')='active';
    END;
    CREATE TRIGGER IF NOT EXISTS host_retire_trash AFTER UPDATE OF trashed ON host_threads
        WHEN new.trashed IS NOT NULL AND json_extract(new.metadata,'$.loop_state.status')='active' BEGIN
        UPDATE host_threads SET metadata=json_set(metadata,'$.loop_state.status','stopped_user')
          WHERE thread=new.thread;
    END;
    CREATE TRIGGER IF NOT EXISTS host_add_thread AFTER INSERT ON threads BEGIN
        INSERT INTO host_threads(thread,created) VALUES(new.id,new.updated);
    END;
    CREATE TRIGGER IF NOT EXISTS host_add_line AFTER INSERT ON lines BEGIN
        INSERT INTO host_messages(line,thread,created) VALUES(new.id,new.thread,CAST(unixepoch('subsec')*1000 AS INTEGER));
    END;
    CREATE TRIGGER IF NOT EXISTS host_digest_insert AFTER INSERT ON lines BEGIN
        UPDATE host_threads SET metadata=json_remove(metadata,'$.digest')
            WHERE thread=new.thread AND json_type(metadata,'$.digest') IS NOT NULL;
    END;
    CREATE TRIGGER IF NOT EXISTS host_digest_delete AFTER DELETE ON lines BEGIN
        UPDATE host_threads SET metadata=json_remove(metadata,'$.digest')
            WHERE thread=old.thread AND json_type(metadata,'$.digest') IS NOT NULL;
    END;
    CREATE TRIGGER IF NOT EXISTS host_digest_edit AFTER UPDATE OF user,body,state,thread ON lines BEGIN
        UPDATE host_threads SET metadata=json_remove(metadata,'$.digest')
            WHERE thread IN (old.thread,new.thread) AND json_type(metadata,'$.digest') IS NOT NULL;
    END;
    INSERT INTO host_threads(thread,created) SELECT id,updated FROM threads t
      WHERE NOT EXISTS(SELECT 1 FROM host_threads h WHERE h.thread=t.id);
    INSERT INTO host_messages(line,thread,created) SELECT l.id,l.thread,t.updated FROM lines l
      JOIN threads t ON l.thread=t.id WHERE NOT EXISTS(SELECT 1 FROM host_messages m WHERE m.line=l.id);
    UPDATE host_threads SET metadata=json_set(metadata,'$.loop_state.status','stopped_user')
      WHERE json_extract(metadata,'$.loop_state.status')='active';").map_err(db_error)?;
    if import_queries {
        db.execute_batch(
            "INSERT OR IGNORE INTO public_query_turns(line)
             SELECT l.id FROM native_diagnostics d JOIN lines l ON l.id=d.line
             WHERE l.user=0 AND l.state<>'' AND d.stage='route'
               AND d.delivery_mode IN ('public_research','isolated_cdp');",
        )
        .map_err(db_error)?;
    }
    db.execute_batch("COMMIT;").map_err(db_error)?;
    #[cfg(feature = "native-runtime")]
    super::migrate::protect_legacy_imports(db).map_err(db_error)?;
    Ok(())
}

pub(super) fn identify(db: &Connection, row: i64, client: &str) -> Result<()> {
    if client.is_empty() || client.len() > 256 || client.contains(char::is_control) {
        return Err("invalid_client_message_id".into());
    }
    changed_thread(db.execute(
        "UPDATE host_messages SET submission=? WHERE line=?",
        params![client, row],
    ))
}

#[cfg(feature = "native-runtime")]
fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}
#[cfg(feature = "native-runtime")]
fn title(alias: &Value) -> Result<String> {
    if alias.is_null() {
        return Ok(String::new());
    }
    Ok(alias
        .as_str()
        .ok_or("invalid_alias")?
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect())
}

#[cfg(feature = "native-runtime")]
mod branch;
#[cfg(feature = "native-runtime")]
pub(crate) mod manage;
#[cfg(feature = "native-runtime")]
mod protocol;
#[cfg(feature = "native-runtime")]
mod recycle;
#[cfg(feature = "native-runtime")]
pub(crate) use recycle::Recycled;
#[cfg(feature = "native-runtime")]
pub(crate) mod reviews;
#[cfg(feature = "native-runtime")]
pub use protocol::*;

#[cfg(all(test, feature = "native-runtime"))]
mod tests;
