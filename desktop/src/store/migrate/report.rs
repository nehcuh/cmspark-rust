//! An optional display title stays in memory, outside the exported receipt.
//! A retry follows the full origin hash even if the index moved.
use super::*;
use std::{collections::BTreeMap, fmt::Write};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Dialog,
    Meeting,
    Project,
    Membership,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(super) kind: Kind,
    origin: String,
}

impl Scope {
    pub(super) fn new(kind: Kind, id: &str) -> Self {
        let prefix = match kind {
            Kind::Dialog => "thread",
            Kind::Meeting => "meeting",
            Kind::Project => "project",
            Kind::Membership => "membership",
        };
        Self {
            kind,
            origin: key(prefix, id),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Backup {
    pub(super) path: PathBuf,
    pub(super) identity: Identity,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) scope: Scope,
    local_title: Option<String>,
    ordinal: usize,
    added: bool,
    recovered: bool,
    duplicate: bool,
    conflict: bool,
    reasons: String,
    committed: bool,
}

impl Row {
    pub(crate) fn local_title(&self) -> Option<&str> {
        self.local_title.as_deref()
    }

    pub(crate) fn label(&self) -> String {
        let prefix = match self.scope.kind {
            Kind::Dialog => "对话",
            Kind::Meeting => "会议",
            Kind::Project => "项目",
            Kind::Membership => "分组关系",
        };
        format!("{prefix} #{} · {}", self.ordinal, &self.scope.origin[..10])
    }

    pub(crate) fn attention(&self) -> bool {
        self.conflict || !self.reasons.is_empty() || self.recovered
    }

    pub(crate) fn status(&self, recover: bool) -> &'static str {
        if self.added || (self.recovered && recover) {
            if self.committed {
                "已导入"
            } else {
                "待导入"
            }
        } else if self.conflict {
            "冲突"
        } else if self.duplicate {
            "已存在"
        } else {
            "跳过"
        }
    }

    pub(crate) fn detail(&self, recover: bool) -> String {
        let mut notes = vec![];
        if self.conflict {
            notes.push("同一标识的内容或索引已变化，保留本机版本。请核对旧版备份");
        }
        if self.duplicate {
            notes.push("已有相同导入记录，不重复创建");
        }
        if self.recovered {
            notes.push(if recover {
                "只恢复截断前的完整帧"
            } else {
                "未选恢复截断的画面记录"
            });
        }
        if !self.reasons.is_empty() {
            notes.push(&self.reasons);
        }
        notes.join("。")
    }
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Notices(BTreeMap<&'static str, usize>);

impl Counts {
    pub(super) fn skip(&mut self, reason: &'static str) {
        self.skipped += 1;
        *self.notices.0.entry(reason).or_default() += 1;
    }

    pub(super) fn finish_rows(&mut self, recovered: bool) {
        for row in &mut self.rows {
            row.committed = true;
            if row.recovered && !recovered {
                row.recovered = false;
                if !row.reasons.is_empty() {
                    row.reasons.push('。');
                }
                row.reasons.push_str("未选恢复截断的画面记录");
            }
        }
    }
}

// Capture the per-source differences at the point the importer decides
// whether this exact record can be written, repaired or only supplemented.
pub(super) struct Mark {
    scope: Scope,
    local_title: Option<String>,
    ordinal: usize,
    conflicts: usize,
    duplicates: usize,
    masked: usize,
    missing: usize,
    recovered: usize,
    indexed: usize,
}

impl Mark {
    pub(super) fn start(scope: Scope, ordinal: usize, counts: &Counts) -> Self {
        Self {
            scope,
            local_title: None,
            ordinal,
            conflicts: counts.conflicts,
            duplicates: counts.duplicates,
            masked: counts.masked,
            missing: counts.missing_files,
            recovered: counts.recoverable_frames,
            indexed: counts.indexed_threads,
        }
    }

    pub(super) fn set_title(&mut self, title: &str, id: &str) {
        let title = title.trim();
        if title.is_empty()
            || title == id
            || title.len() > 1024
            || title.chars().any(char::is_control)
            || Path::new(title).is_absolute()
            || crate::library::policy::sensitive(&title.to_lowercase())
            || crate::store::host_search::redact(title).1 > 0
        {
            return;
        }
        self.local_title = Some(title.chars().take(120).collect());
    }

    pub(super) fn finish(self, c: &mut Counts, added: bool) {
        let mut reasons = Vec::new();
        for (reason, n) in std::mem::take(&mut c.notices.0) {
            reasons.push(if n > 1 {
                format!("{reason}（{n} 处）")
            } else {
                reason.to_owned()
            });
        }
        if c.missing_files > self.missing {
            reasons.push("附件未迁入，重新发送时请补选".into());
        }
        if c.masked > self.masked {
            reasons.push("已隐藏疑似敏感信息".into());
        }
        if c.indexed_threads > self.indexed && c.duplicates > self.duplicates {
            reasons.push("仅补入缺失的索引信息".into());
        }
        c.rows.push(Row {
            scope: self.scope,
            local_title: self.local_title,
            ordinal: self.ordinal,
            added,
            committed: false,
            duplicate: c.duplicates > self.duplicates,
            conflict: c.conflicts > self.conflicts,
            recovered: c.recoverable_frames > self.recovered,
            reasons: reasons.join("。"),
        });
    }
}

pub(crate) fn redacted(rows: &[Row], recover: bool) -> String {
    let mut text = String::from(
        "旧版迁移清单（脱敏）\n按旧版索引和会议目录名称排序定位，短码用于核对同一来源。\n",
    );
    for row in rows {
        let _ = writeln!(
            text,
            "{}　{}　{}",
            row.label(),
            row.status(recover),
            row.detail(recover)
        );
    }
    text
}

pub(crate) fn export(text: &str, path: &Path, stop: &AtomicBool) -> Result<()> {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
        || path.symlink_metadata().is_ok()
    {
        return Err("请使用尚未占用的 .txt 文件名，原文件不会被覆盖。".into());
    }
    let name = path.file_name().and_then(|s| s.to_str()).ok_or(WRITE)?;
    let output = stage::Output::for_export(path.parent().ok_or(WRITE)?)?;
    let mut staged = output.text(text, stop)?;
    output.check()?;
    check(stop)?;
    staged.publish(name)?;
    output.check()?;
    staged.verify()?;
    check(stop)?;
    staged.finish();
    Ok(())
}
