//! An approved Chrome question has a desktop-only transcript. Nothing in this
//! module constructs a wire reply, grants a process lease or parses a patch.
use super::*;
use crate::{runtime::Runtime, store::acp_history::Entry};

pub(super) struct Origin {
    pub(super) project: Option<String>,
    pub(super) goal: String,
    // Created only for a retained process. Neither the panel's session ID
    // nor the external program's own session handle is stored on disk.
    pub(super) group: Option<Uuid>,
}

pub(super) struct Turn {
    thread: i64,
    project: Option<String>,
    entry: Entry,
}

impl Origin {
    pub(super) fn new(project: Option<String>, goal: &str) -> Self {
        Self {
            project,
            goal: goal.trim().to_owned(),
            group: None,
        }
    }

    pub(super) fn start(
        &mut self,
        thread: i64,
        job: u64,
        name: &str,
        connection_id: &str,
        propose: bool,
    ) -> Turn {
        Turn {
            thread,
            project: self.project.clone(),
            entry: Entry {
                job,
                session: self.group,
                name: name.to_owned(),
                connection_id: Some(connection_id.to_owned()),
                intent: if propose {
                    "起草修改"
                } else {
                    "请求仅审查"
                }
                .into(),
                goal: std::mem::take(&mut self.goal),
                tools: Vec::new(),
                response: None,
                status: "处理中".into(),
            },
        }
    }
}

impl Turn {
    pub(super) fn save(&self, db: &Store) -> Result<()> {
        db.save_acp_entry(self.thread, self.project.as_deref(), &self.entry)
    }

    fn finish(&mut self, runtime: &Runtime, outcome: &str) {
        let entry = &mut self.entry;
        if let Some(activity) = runtime.acp.as_ref().filter(|a| a.job == entry.job) {
            // Use only the host's tool labels. Never serialize raw tool input,
            // permission details, working directories or partial output.
            entry.tools = activity.snapshot().lines;
        }
        if outcome == "completed" && runtime.tool_output_job == Some(entry.job) {
            entry.response = runtime.tool_output.clone();
        }
        entry.status = match outcome {
            "completed" if entry.response.is_some() => "已完成",
            "stopped" => "已停止",
            "denied" => "操作未获授权",
            _ => "未完成",
        }
        .into();
    }
}

impl Workspace {
    pub(super) fn finish_panel_history(
        &mut self,
        turn: Option<Turn>,
        outcome: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(mut turn) = turn else { return };
        turn.finish(&self.studio.runtime, outcome);
        if self.local.as_ref().is_some_and(|db| turn.save(db).is_ok()) {
            self.refresh_panel_acp_history(turn.thread, cx);
        } else if self.notice.is_empty() {
            self.notice = "未能更新本机 ACP 历史，请核对所属对话和任务结果。".into();
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, AtomicBool, Origin, Runtime, Store, Uuid, json};

    #[test]
    fn only_final_output_for_the_approved_job_becomes_part_of_desktop_history() {
        let db = Store::memory();
        let thread = db.new_acp_thread(None).unwrap();
        let mut origin = Origin::new(None, "  审查折扣  ");
        origin.group = Some(Uuid::new_v4());
        let mut runtime = Runtime::default();
        for (n, outcome) in ["completed", "denied", "stopped", "unknown", "completed"]
            .into_iter()
            .enumerate()
        {
            let job = n as u64 + 1;
            let mut turn = origin.start(thread, job, "kimi", "fixture-id", false);
            assert!(origin.goal.is_empty());
            turn.save(&db).unwrap();
            let activity = crate::acp::Activity::new(
                job,
                "Chrome".into(),
                "private-path".into(),
                Arc::new(AtomicBool::new(false)),
            );
            activity.report(1, "read", "completed", Some("private.py"), true);
            activity.progress(None, Some("partial".into()));
            runtime.acp = Some(activity);
            runtime.tool_output_job = Some(if n == 4 { job + 1 } else { job });
            runtime.tool_output = Some(format!("**答案 {job}**"));
            turn.finish(&runtime, outcome);
            turn.save(&db).unwrap();
            origin.goal = format!("追问 {job}");
        }
        let rows = db.acp_history(thread, None, None).unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].intent, "请求仅审查");
        assert_eq!(rows[0].goal, "审查折扣");
        assert_eq!(rows[0].response.as_deref(), Some("**答案 1**"));
        assert_eq!(rows[0].tools, ["工具 1 · 读取文件 · 已完成"]);
        assert_eq!(rows[1].goal, "追问 1");
        assert_eq!(rows[1].status, "操作未获授权");
        assert_eq!(rows[2].status, "已停止");
        assert!(rows[1..].iter().all(|turn| turn.response.is_none()));
        assert!(rows.iter().all(|turn| turn.session == origin.group));
        assert_eq!(db.host_history(thread).unwrap()["messages"], json!([]));
    }

    #[gpui_kit::test]
    fn detached_panel_history_keeps_no_authority_or_late_answer(cx: &mut gpui_kit::TestAppContext) {
        let (_win, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_ref().unwrap();
                let thread = db.new_acp_thread(None).unwrap();
                let turn =
                    Origin::new(None, "起草修改建议").start(thread, 7, "kimi", "fixture-id", true);
                turn.save(db).unwrap();
                s.host.plugins.interrupted = Some(turn);
                s.studio.runtime.tool_output_job = Some(7);
                s.studio.runtime.tool_output = Some("部分差异".into());
                s.plugin_tick(cx);
                let db = s.local.as_ref().unwrap();
                let rows = db.acp_history(thread, None, None).unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].intent, "起草修改");
                assert!(rows[0].session.is_none());
                assert_eq!(rows[0].status, "未完成");
                assert!(rows[0].response.is_none());
                assert!(s.host.plugins.previous.is_none());
                assert!(s.host.plugins.interrupted.is_none());
            })
        });
    }
}
