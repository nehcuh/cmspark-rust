//! Explicit opt-in. Never approve arbitrary requests sent to the fixture.
use crate::{
    Store,
    execution::{
        patch::Draft,
        profile::{self, Profile, Target, panel},
    },
};
use serde_json::{Value, json};
use std::{env, path::PathBuf};

const TASKS: [&str; 3] = [
    "请用只读文件工具查看当前目录的 export.py。需求是 discount 应减去 7。只回答首行的完整 QA 编号、原表达式和正确表达式。",
    "请根据刚才的审查再次回答文件首行完整 QA 编号和正确表达式，不再读取文件。",
    "请用只读文件工具查看当前目录的 export.py。目标是让 discount 减去 7。仅为 return 行起草补丁，使用标准统一差异文件头和正确的行号、行数，保留其余内容。",
];

pub(super) struct Fixture {
    pub root: PathBuf,
    pub controlled: bool,
    program: PathBuf,
    before: String,
    approved: usize,
    requests: usize,
}

impl Fixture {
    pub fn from_env(remote: bool) -> Option<Self> {
        let controlled = env::var("CMSPARK_TEST_CONTROLLED_ACP").as_deref() == Ok("1");
        if !controlled && env::var("CMSPARK_TEST_REAL_ACP").as_deref() != Ok("1") {
            return None;
        }
        assert!(!remote && env::var_os("CMSPARK_HOST_EXTENSION").is_none());
        let prefix = if controlled {
            "CMSPARK_TEST_CONTROLLED_ACP"
        } else {
            "CMSPARK_TEST_REAL_ACP"
        };
        let program = PathBuf::from(env::var_os(format!("{prefix}_EXE")).unwrap());
        let root = PathBuf::from(env::var_os(format!("{prefix}_WORKSPACE")).unwrap());
        assert!(root.is_absolute());
        let before = profile::acp_sample(&root);
        Some(Self {
            root,
            before,
            controlled,
            program,
            approved: 0,
            requests: 0,
        })
    }
    pub fn register(&self, db: &Store) {
        let entry = Profile::new(
            if self.controlled { "fixture" } else { "kimi" },
            Target::Program {
                agent: true,
                program: self.program.clone(),
                root: self.root.clone(),
                args: "[]".into(),
            },
            true,
            "",
            "",
        )
        .unwrap();
        profile::change(db, &entry, false).unwrap();
    }
    // Count inbound requests even if deduplication or an outstanding approval
    // stops the request before the assistant runs. Don't log message contents.
    pub fn observe(&mut self, msg: &Value) {
        if matches!(
            msg["type"].as_str(),
            Some("acp.ui_start" | "acp.session.prompt" | "acp.session.followup")
        ) {
            self.requests += 1;
        }
    }
    pub fn check(&mut self, line: &str, summary: &str) -> &'static str {
        let goal = if self.controlled {
            assert_eq!((self.approved, line), (0, "acp-approve"));
            "请读取 export.py 并核对折扣的计算方法。"
        } else {
            TASKS[self.approved]
        };
        let expected = panel::agent_prompt(goal, self.approved == 2).unwrap();
        assert!(summary.contains(&json!(expected).to_string()));
        let escaped = json!(self.root).to_string();
        assert!(
            summary.contains(&escaped[1..escaped.len() - 1])
                || summary.contains(self.root.to_str().unwrap())
        );
        assert!(profile::acp_sample(&self.root) == self.before);
        match line {
            "acp-deny" if self.approved <= 1 => "plugin-reject",
            "acp-retain" if self.approved == 0 => {
                self.approved += 1;
                "plugin-retain"
            }
            "acp-approve" if self.controlled || self.approved > 0 => {
                self.approved += 1;
                "plugin-approve"
            }
            _ => panic!("unexpected fixture command"),
        }
    }

    pub fn status(
        &self,
        line: &str,
        pick: bool,
        ready: bool,
        held: bool,
        busy: bool,
        text: &str,
    ) -> Value {
        assert!(profile::acp_sample(&self.root) == self.before);
        let marker = self
            .before
            .lines()
            .next()
            .unwrap()
            .strip_prefix("# ")
            .unwrap();
        let normalized = text.replace(' ', "");
        let corrected = text.contains(marker) && normalized.contains("amount-7");
        json!({"action":line,"ok":line!="acp-pick"||pick,"pick":pick,"ready":ready,"busy":busy,
               "held":held,"requests":self.requests,"approved":self.approved,
               "read_ok": self.controlled && text.contains("ACP-READ-VERIFIED"),
               "has_review":self.approved==1&&corrected&&normalized.contains("amount+7"),
               "has_followup":self.approved==2&&corrected,
               "has_diff":self.approved==3&&normalized.contains("-returnamount+7")&&normalized.contains("+returnamount-7")&&Draft::parse(text).is_some()})
    }
}
