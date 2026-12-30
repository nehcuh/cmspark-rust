//! Local sidebar projections. Grouping does not edit a conversation, inject
//! project context, create summaries, or send titles to a model.
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Projects,
    Time,
    Related,
}

// Identical words in a deliberate folder and an inferred title must never
// merge. A project scopes weak title matches, not explicit cross-project tags.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Reason {
    Folder(String),
    Tag(String),
    Title(String, Option<String>),
}

impl Reason {
    fn label(&self, project: Option<&str>) -> String {
        match self {
            Self::Folder(s) => format!("主题 · {s}"),
            Self::Tag(s) => format!("标签 · {s}"),
            Self::Title(s, _) => match project {
                Some(p) => format!("标题 · {s} · {p}"),
                None => format!("标题 · {s}"),
            },
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Section {
    Project(String),
    Outside,
    Date(&'static str),
    Related(Reason),
    Anchor,
    Other,
}

struct Focus {
    anchor: i64,
    matches: HashMap<i64, Reason>,
}

pub(crate) struct State {
    mode: Mode,
    folded: HashSet<Section>,
    related: HashMap<i64, Reason>,
    neighbors: HashSet<i64>,
    focus: Option<Focus>,
    filtering: bool,
    query: String,
    pub(super) scroll: gpui_kit::ScrollHandle,
    pub(super) long_scroll: gpui_kit::UniformListScrollHandle,
    reveal: std::cell::Cell<bool>,
}

impl State {
    pub(crate) fn new(pref: Option<&str>, rows: &[store::Thread]) -> Self {
        let mode = match pref {
            Some("related") => Mode::Related,
            Some("time") => Mode::Time,
            _ if cfg!(feature = "native-runtime") => Mode::Projects,
            _ => Mode::Time,
        };
        let long_scroll = gpui_kit::UniformListScrollHandle::new();
        let mut view = Self {
            mode,
            folded: HashSet::new(),
            related: HashMap::new(),
            neighbors: HashSet::new(),
            focus: None,
            filtering: false,
            query: String::new(),
            // Share the offset when folding or filtering crosses the threshold.
            scroll: long_scroll.0.borrow().base_handle.clone(),
            long_scroll: long_scroll.clone(),
            reveal: std::cell::Cell::new(false),
        };
        view.sync(rows, 0, false, "");
        view
    }

    fn group(&self, row: &store::Thread) -> Option<Section> {
        match self.mode {
            Mode::Time => None,
            Mode::Projects => Some(
                row.project_id
                    .clone()
                    .map_or(Section::Outside, Section::Project),
            ),
            Mode::Related => Some(
                self.related
                    .get(&row.id)
                    .cloned()
                    .map_or(Section::Other, Section::Related),
            ),
        }
    }

    pub(crate) fn leave_focus(&mut self) {
        self.focus = None;
    }

    fn focus_for(&self, selected: i64) -> Option<&Focus> {
        self.focus
            .as_ref()
            .filter(|f| f.anchor == selected || f.matches.contains_key(&selected))
    }

    /// Refresh only when the history changes, never on animation frames.
    /// During search the store has already ranked a subset. Do not infer
    /// different relationships from whichever rows survived the filter.
    pub(crate) fn sync(
        &mut self,
        rows: &[store::Thread],
        selected: i64,
        archived: bool,
        raw: &str,
    ) {
        let query = store::ThreadLookup::list_query(raw);
        let filtering = archived || !query.is_empty();
        let changed = self.query != query;
        if changed {
            query.clone_into(&mut self.query);
        }
        let previously_filtered = std::mem::replace(&mut self.filtering, filtering);
        if self.mode != Mode::Related || filtering {
            self.focus = None;
            self.related.clear();
            self.neighbors.clear();
            if filtering && (changed || !previously_filtered) {
                self.scroll.set_offset(Default::default());
            }
        } else {
            let anchor = self.focus_for(selected).map(|f| f.anchor);
            self.index(rows, anchor);
        }
        // Clearing a search restores the selection in every view, including
        // a hit inside a previously collapsed project.
        if previously_filtered
            && !filtering
            && let Some(row) = rows.iter().find(|r| r.id == selected)
        {
            if let Some(section) = self.group(row) {
                self.folded.remove(&section);
            }
            self.reveal.set(true);
        }
    }

    fn index(&mut self, rows: &[store::Thread], anchor: Option<i64>) {
        self.related.clear();
        self.neighbors.clear();
        self.focus = anchor.map(|anchor| Focus {
            anchor,
            matches: HashMap::new(),
        });
        let mut buckets: HashMap<Reason, Vec<i64>> = HashMap::new();
        for r in rows {
            let mut add = |reason| {
                let members = buckets.entry(reason).or_default();
                // Tags can occur both on the thread and in its saved digest.
                if members.last() != Some(&r.id) {
                    members.push(r.id);
                }
            };
            // A manual topic takes precedence even when its label happens to
            // be another chat's inferred title. Explicit tags can still link it.
            if let Some(folder) = r.folder.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                add(Reason::Folder(folder.to_owned()));
            } else if let Some(subject) = title_subject(&r.title) {
                add(Reason::Title(subject, r.project_id.clone()));
            }
            for tag in r.tags.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                add(Reason::Tag(tag.to_lowercase()));
            }
        }
        // Resolve whole buckets in a deterministic order. An earlier broad
        // word must not split a more specific match into two singletons.
        let mut groups: Vec<_> = buckets
            .into_iter()
            .filter(|(key, ids)| ids.len() > 1 || matches!(key, Reason::Folder(_)))
            .collect();
        let order = |key: &Reason, size: usize| {
            let (kind, len) = match key {
                Reason::Folder(_) => (0, 0),
                Reason::Tag(_) => (1, 0),
                Reason::Title(term, _) => (2, term.len()),
            };
            (kind, std::cmp::Reverse(len), size)
        };
        groups.sort_unstable_by(|(a, left), (b, right)| {
            order(a, left.len())
                .cmp(&order(b, right.len()))
                .then_with(|| a.cmp(b))
        });
        for (key, ids) in groups {
            if ids.len() > 1 {
                self.neighbors.extend(ids.iter().copied());
                // Preserve secondary links in the focused view even if a
                // stronger primary heading owns either conversation.
                if let Some(f) = &mut self.focus
                    && ids.contains(&f.anchor)
                {
                    for &id in &ids {
                        if id != f.anchor {
                            f.matches.entry(id).or_insert_with(|| key.clone());
                        }
                    }
                }
            }
            if !matches!(key, Reason::Folder(_))
                && ids
                    .iter()
                    .filter(|id| !self.related.contains_key(*id))
                    .take(2)
                    .count()
                    < 2
            {
                continue;
            }
            for id in ids {
                self.related.entry(id).or_insert_with(|| key.clone());
            }
        }
        if self.focus.as_ref().is_some_and(|f| f.matches.is_empty()) {
            self.focus = None;
        }
    }
}

// Emit complete subjects. Treating separate runs as alternative matches
// loses short qualifiers such as a district, a product name or an asset ID.
// Keep only one bounded key, so indexing never needs pairwise title scans.
fn title_subject(title: &str) -> Option<String> {
    use unicode_normalization::UnicodeNormalization;

    // Decline to infer a link rather than truncate a distinguishing suffix.
    if title.chars().nth(144).is_some() {
        return None;
    }
    let mut text = String::with_capacity(title.len());
    let mut previous = ' ';
    for c in title.nfkc() {
        // "南区 A-07 管网" and "南区A-07管网" denote the same object.
        if c.is_ascii() != previous.is_ascii() && c.is_alphanumeric() && previous.is_alphanumeric()
        {
            text.push(' ');
        }
        text.push(c.to_ascii_lowercase());
        previous = c;
    }
    let mut words = Vec::new();
    for clause in text.split([',', '。', ';', '!', '?', '\n']) {
        let clause = strip_request(clause.trim());
        // A format request can itself contain the scope, e.g. “只给杭州市数据”.
        // Drop only a complete formatting instruction, never an unknown tail.
        let clause = [
            "只给出",
            "仅给出",
            "只回答",
            "只回复",
            "只返回",
            "只输出",
            "只给",
            "仅回答",
            "仅回复",
            "仅返回",
            "仅输出",
            "仅给",
            "用一句话",
            "用中文",
            "用英文",
            "直接回答",
            "直接给",
            "简短回答",
            "简要回答",
            "简洁回答",
            "不要解释",
        ]
        .iter()
        .find_map(|prefix| clause.strip_prefix(*prefix))
        .map(|rest| {
            let rest = rest.trim();
            if matches!(
                rest,
                "数字"
                    | "表格"
                    | "列表"
                    | "答案"
                    | "结果"
                    | "结论"
                    | "简短回答"
                    | "简要回答"
                    | "简洁回答"
            ) {
                return "";
            }
            // Put an explicit final location in the same position as a leading one.
            rest.strip_suffix("数据")
                .filter(|place| place.ends_with(['区', '省', '县', '市', '镇', '乡']))
                .unwrap_or(rest)
        })
        .unwrap_or(clause);
        if matches!(
            clause,
            "等于多少" | "是多少" | "有多少" | "是什么" | "为什么" | "怎么办" | "有什么" | "有哪些"
        ) {
            continue;
        }
        words.extend(clause.split(|c: char| !c.is_alphanumeric()).filter(|w| {
            !w.is_empty()
                && !matches!(
                    *w,
                    "please" | "the" | "首版" | "初版" | "初稿" | "修订版" | "修订"
                )
        }));
    }
    // Preserve the qualifying place even when it appears after the subject
    // as a parenthesis or a separate field, e.g. "检查清单（北海区）".
    if words.len() > 1
        && let Some(place) = words.last()
        && (place.ends_with(['区', '省', '县', '市', '镇', '乡']) || place.ends_with("街道"))
        && place.chars().count() >= 2
    {
        words.rotate_right(1);
    }
    let action = |w: &str| {
        matches!(
            w,
            "review"
                | "draft"
                | "prepare"
                | "edit"
                | "write"
                | "check"
                | "verify"
                | "summarize"
                | "update"
                | "revise"
                | "audit"
                | "generate"
                | "create"
                | "analyze"
        )
    };
    let mut words = words.as_slice();
    if let [verb, rest @ ..] = words
        && action(verb)
    {
        words = rest;
    }
    if let [rest @ .., verb] = words
        && rest.len() >= 2
        && action(verb)
    {
        words = rest;
    }

    // Compound names may use spaces, punctuation or a mix of both. Keep
    // English word boundaries and all numbers (including leading zeroes).
    let mut subject = String::new();
    for (i, &word) in words.iter().enumerate() {
        let word = if i == 0 && words.len() > 1 {
            city_name(word)
        } else {
            word
        };
        if !subject.is_empty()
            && (word.starts_with(|c: char| c.is_ascii())
                || subject.ends_with(|c: char| c.is_ascii()))
        {
            subject.push(' ');
        }
        subject.push_str(word);
    }

    // An ordinal within a series (第 2 笔) identifies a related installment.
    // Never discard an actual identifier such as ticket #02 or 2 号机.
    if let Some((topic, n)) = subject.strip_suffix('笔').and_then(|s| s.rsplit_once('第'))
        && !n.trim().is_empty()
        && n.trim().bytes().all(|b| b.is_ascii_digit())
    {
        subject.truncate(topic.len());
    }
    let subject = subject.trim();
    let subject = [
        "整理",
        "导出",
        "复核",
        "核对",
        "检查",
        "审阅",
        "校对",
        "修订",
        "起草",
        "撰写",
        "编制",
        "编写",
        "生成",
        "归档",
        "翻译",
        "初稿",
        "修订版",
    ]
    .iter()
    .find_map(|suffix| subject.strip_suffix(*suffix))
    .filter(|s| s.trim().chars().nth(3).is_some())
    .unwrap_or(subject)
    .trim();
    if subject
        .chars()
        .filter(|c| c.is_alphabetic())
        .nth(3)
        .is_none()
        || matches!(
            subject,
            "使用方法"
                | "解决方案"
                | "方案设计"
                | "工作总结"
                | "详细介绍"
                | "主要内容"
                | "编程语言"
                | "官方网站"
        )
    {
        return None;
    }
    Some(canonical_subject(subject))
}

fn strip_request(mut clause: &str) -> &str {
    while let Some(rest) = [
        "请问", "请", "帮我", "帮忙", "麻烦", "一下", "如何", "怎么", "继续", "现在", "我们",
        "你看", "看下", "能否", "可以", "需要", "关于", "分析", "整理", "核对", "检查", "总结",
        "介绍", "搜索", "查找", "查询", "阅读", "改进", "优化", "解释", "编写", "导出", "生成",
        "对比", "比较", "起草", "草拟", "拟定", "撰写", "编制", "复核", "审阅", "校对", "修订",
    ]
    .iter()
    .find_map(|p| clause.strip_prefix(*p))
    {
        clause = rest.trim_start();
    }
    clause
}

// Only shorten a distinct leading city field. Keep every explicitly named
// province, county or district. A bare province name can be ambiguous when a
// city shares the name, and a word like “大超市” is not a city.
fn city_name(field: &str) -> &str {
    let Some(name) = field.strip_suffix('市') else {
        return field;
    };
    if (2..=6).contains(&name.chars().count())
        && name.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        && !matches!(name, "吉林" | "海南" | "台湾")
        && !name.ends_with(['超', '集', '股', '夜', '楼', '车', '上', '退', '开', '收'])
    {
        name
    } else {
        field
    }
}

// Equivalence is local to a phrase. Never match merely because two titles
// both contain an alias. The entire surrounding subject must still agree.
fn canonical_subject(subject: &str) -> String {
    let mut key = subject.to_owned();
    if subject.bytes().any(|b| b.is_ascii_alphabetic()) {
        // Match complete words, never a substring inside a product name.
        key = format!(" {key} ");
        for (variant, canonical) in [
            (" meeting minutes ", " 会议纪要 "),
            (" meeting notes ", " 会议纪要 "),
            (" travel costs ", " 差旅费 "),
            (" travel expenses ", " 差旅费 "),
            (" monthly report ", " 月报 "),
            (" weekly report ", " 周报 "),
            (" action items ", " 待办事项 "),
            (" todo list ", " 待办清单 "),
        ] {
            if key.contains(variant) {
                key = key.replace(variant, canonical);
            }
        }
        key = key.trim().to_owned();
    }
    for (variant, canonical) in [
        ("报销步骤", "报销流程"),
        ("月度报告", "月报"),
        ("月度汇总", "月报"),
        ("每月报告", "月报"),
        ("每周报告", "周报"),
        ("周度报告", "周报"),
        ("年度报告", "年报"),
        ("差旅费用", "差旅费"),
        ("出差费用", "差旅费"),
        ("出差费", "差旅费"),
        ("出差报销", "差旅报销"),
        ("差旅费报销", "差旅报销"),
        ("设备点检", "设备巡检"),
        ("设备巡查", "设备巡检"),
        ("停车泊位", "停车位"),
        ("公交车站", "公交站"),
        ("公共汽车站", "公交站"),
        ("故障排查", "故障诊断"),
    ] {
        if key.contains(variant) {
            key = key.replace(variant, canonical);
        }
    }
    // A record is not generally a log or minutes. Only collapse the document
    // type for these contexts and never inside another noun (e.g. 记录仪).
    if let Some(topic) = key.strip_suffix("记录") {
        let equivalent = if topic.ends_with("故障") {
            Some("日志")
        } else if [
            "会议",
            "周会",
            "晨会",
            "早会",
            "例会",
            "月会",
            "评审会",
            "座谈会",
        ]
        .iter()
        .any(|kind| topic.ends_with(kind))
        {
            Some("纪要")
        } else {
            None
        };
        if let Some(kind) = equivalent {
            key.truncate(topic.len());
            key.push_str(kind);
        }
    }
    key
}

// Only the visible range should create buttons or accessibility nodes in
// large histories. Store a row locator instead of duplicating transcript hits.
pub(super) const VIRTUALIZE_AFTER: usize = 64;
pub(super) enum Item {
    Heading(Heading),
    Chat(String, usize),
    More,
}

#[derive(Clone)]
pub(super) struct Heading {
    section: Section,
    title: String,
    count: usize,
    folded: bool,
    index: usize,
    collapsible: bool,
}

impl Heading {
    pub(super) fn render(&self, cx: &Context<Workspace>) -> AnyElement {
        let Self {
            section,
            title,
            count,
            folded,
            index,
            collapsible,
        } = self.clone();
        if !collapsible {
            muted(title, cx)
                .w_full()
                .truncate()
                .flex_none()
                .px_3()
                .pt_3()
                .pb_1()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .into_any_element()
        } else {
            Button::new(("history-group", index))
                .ghost()
                .w_full()
                .h(px(29.))
                .flex_none()
                .px_2()
                .gap_1p5()
                .justify_start()
                .text_color(cx.theme().secondary_foreground)
                .accessibility_label(format!(
                    "{}{}，{count} 条对话",
                    if folded { "展开" } else { "收起" },
                    title
                ))
                .tooltip(title.clone())
                .child(
                    icon(if folded {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    })
                    .size(px(13.)),
                )
                .when(matches!(section, Section::Project(_)), |b| {
                    b.child(icon("folder").size(px(14.)))
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(muted(count.to_string(), cx).text_size(px(11.5)))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if !s.history_view.folded.remove(&section) {
                        s.history_view.folded.insert(section.clone());
                    }
                    cx.notify();
                }))
                .into_any_element()
        }
    }
}

impl Workspace {
    // Only explicit actions request a reveal. Deltas, background refreshes and
    // changes to other threads must not pull someone out of their scroll position.
    pub(crate) fn reveal_history_selection(&mut self) {
        let Some(db) = &self.local else { return };
        if let Some(row) = self.rows.iter().find(|r| r.id == db.selected) {
            if let Some(group) = self.history_view.group(row) {
                self.history_view.folded.remove(&group);
            }
            self.history_view.reveal.set(true);
        }
    }

    pub(super) fn scroll_history_to_selection(&self, rows: &[Item], selected: &str) {
        if self.history_view.reveal.take()
            && let Some(i) = rows
                .iter()
                .position(|item| matches!(item, Item::Chat(id,..) if id == selected))
        {
            // Keep a nearby heading in sight as well as the selected chat.
            let start = rows[..i]
                .iter()
                .rposition(|item| matches!(item, Item::Heading(_)));
            let nearby = start.filter(|h| i - h <= 2);
            if rows.len() > VIRTUALIZE_AFTER {
                if let Some(start) = nearby {
                    self.history_view
                        .long_scroll
                        .scroll_to_item_strict(start, ScrollStrategy::Top);
                } else {
                    self.history_view
                        .long_scroll
                        .scroll_to_item(i, ScrollStrategy::Nearest);
                }
            } else if let Some(start) = nearby {
                self.history_view.scroll.scroll_to_top_of_item(start);
            } else {
                self.history_view.scroll.scroll_to_item(i);
            }
        }
    }

    pub(crate) fn history_query_pending(&self, cx: &gpui_kit::App) -> bool {
        self.local.is_some()
            && self.history_view.query != store::ThreadLookup::list_query(&self.history_query(cx))
    }

    pub(super) fn history_modes(&self, cx: &Context<Self>) -> Div {
        let mut buttons = h_flex().flex_none().w_full().mt_2().gap_1();
        for (mode, key, id, name, hint) in [
            (
                Mode::Projects,
                "projects",
                "history-projects",
                "项目",
                "按所属项目分组，未归入的对话放在项目外",
            ),
            (
                Mode::Time,
                "time",
                "history-time",
                "时间",
                "置顶优先，按最近更新时间排列",
            ),
            (
                Mode::Related,
                "related",
                "history-related",
                "关联",
                "优先使用已有主题和标签，同项目内再按标题词组关联。只在本机整理",
            ),
        ] {
            if mode == Mode::Projects && !cfg!(feature = "native-runtime") {
                continue;
            }
            let selected = self.history_view.mode == mode;
            buttons = buttons.child(
                Button::new(id)
                    .ghost()
                    .small()
                    .flex_1()
                    .h(px(28.))
                    .rounded(px(8.))
                    .text_color(cx.theme().secondary_foreground)
                    .when(selected, |b| {
                        b.bg(cx.theme().background)
                            .text_color(cx.theme().primary)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .label(name)
                    .accessibility_label(if selected {
                        format!("{name}视图，已选择")
                    } else {
                        format!("切换到{name}视图")
                    })
                    .tooltip(hint)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.history_view.mode == mode {
                            return;
                        }
                        s.history_view.mode = mode;
                        let selected = s.local.as_ref().map_or(0, |db| db.selected);
                        if !s.history_query_pending(cx) {
                            s.history_view.sync(
                                &s.rows,
                                selected,
                                s.archived,
                                &s.history_query(cx),
                            );
                            s.reveal_history_selection();
                        }
                        if let Some(db) = &s.local
                            && let Err(e) = db.set("history_view", key)
                        {
                            s.notice = format!("本次已切换，未能保存列表偏好。{e}");
                        }
                        cx.notify();
                    })),
            );
        }
        let selected = self.local.as_ref().map_or(0, |db| db.selected);
        if self.history_view.mode != Mode::Related
            || selected == 0
            || self.history_view.filtering
            || self.history_query_pending(cx)
        {
            return buttons;
        }
        let focused = self.history_view.focus_for(selected).is_some();
        if !focused && !self.history_view.neighbors.contains(&selected) {
            return v_flex().flex_none().w_full().child(buttons).child(
                muted("当前对话暂无关联", cx)
                    .px_3()
                    .pt_2()
                    .text_size(px(12.)),
            );
        }
        let label = if focused {
            "查看全部对话"
        } else {
            "只看与当前对话相关"
        };
        v_flex().flex_none().w_full().gap_1().child(buttons).child(
            Button::new("history-focus-related")
                .ghost()
                .small()
                .w_full()
                .justify_start()
                .text_color(cx.theme().primary)
                .icon(icon(if focused { "chevron-left" } else { "search" }).size(px(13.)))
                .label(label)
                .accessibility_label(label)
                .tooltip(if focused {
                    "返回全部对话，定位到正在阅读的这一条"
                } else {
                    "包括同主题、共用标签或同项目标题相似的对话。点开另一条不会改变查找起点。"
                })
                .on_click(cx.listener(move |s, _, _, cx| {
                    if s.local.as_ref().map(|db| db.selected) != Some(selected)
                        || s.history_view.mode != Mode::Related
                        || s.history_view.filtering
                    {
                        return;
                    }
                    if focused {
                        s.history_view.leave_focus();
                        s.reveal_history_selection();
                    } else {
                        s.history_view.index(&s.rows, Some(selected));
                        s.history_view.scroll.set_offset(Default::default());
                    }
                    cx.notify();
                })),
        )
    }

    pub(super) fn history_items(&self, cx: &Context<Self>) -> Vec<Item> {
        let today = chrono::Local::now().date_naive();
        let yesterday = (today - chrono::Days::new(1)).to_string();
        let today = today.to_string();
        let searching = !store::ThreadLookup::list_query(&self.history_query(cx)).is_empty();
        let focus = self
            .local
            .as_ref()
            .and_then(|db| self.history_view.focus_for(db.selected));
        let date_section = |date: &str, pinned: bool| {
            Section::Date(if self.archived {
                "已归档"
            } else if pinned {
                "置顶"
            } else if date == today {
                "今天"
            } else if date == yesterday {
                "昨天"
            } else if date.is_empty() {
                "最近"
            } else {
                "更早"
            })
        };
        // Keep database order within a group, including pins and exact
        // public ID searches. Never identify a project by its display name.
        let mut groups: Vec<(Section, String, Vec<Item>)> = vec![];
        let mut positions = HashMap::new();
        let mut push = |section: Section, project: Option<&str>, row| {
            let i = *positions.entry(section.clone()).or_insert_with(|| {
                let name = match &section {
                    Section::Project(_) => project.unwrap_or("原项目不可用").to_owned(),
                    Section::Outside => "项目外".to_owned(),
                    Section::Related(reason) => reason.label(project),
                    Section::Anchor => "起始对话".to_owned(),
                    Section::Other => "其他对话".to_owned(),
                    Section::Date(name) => name.to_string(),
                };
                groups.push((section, name, vec![]));
                groups.len() - 1
            });
            groups[i].2.push(row);
        };
        if self.linked() {
            // Development Companion only supplies a legacy title projection.
            for (i, r) in self.client.threads.iter().enumerate() {
                push(
                    date_section(r.updated_at.get(..10).unwrap_or_default(), false),
                    None,
                    Item::Chat(r.id.clone(), i),
                );
            }
        } else {
            for (i, r) in self.rows.iter().enumerate() {
                let section = if self.archived {
                    Section::Date("已归档")
                } else if searching && self.history_view.mode == Mode::Related {
                    Section::Date("搜索结果")
                } else if let Some(f) = focus {
                    if r.id == f.anchor {
                        Section::Anchor
                    } else if let Some(key) = f.matches.get(&r.id) {
                        Section::Related(key.clone())
                    } else {
                        continue;
                    }
                } else {
                    self.history_view
                        .group(r)
                        .unwrap_or_else(|| date_section(&r.date, r.pinned))
                };
                push(
                    section,
                    r.project.as_deref(),
                    Item::Chat(r.id.to_string(), i),
                );
            }
        }
        if !searching {
            groups.sort_by_key(|(k, _, _)| match k {
                Section::Anchor => 0,
                Section::Outside | Section::Other => 2,
                _ => 1,
            });
        }
        let mut project_counts = HashMap::new();
        for (section, title, _) in &groups {
            if matches!(section, Section::Project(_)) {
                *project_counts.entry(title.clone()).or_insert(0usize) += 1;
            }
        }
        let mut items = vec![];
        for (index, (section, mut title, rows)) in groups.into_iter().enumerate() {
            if let Section::Project(id) = &section
                && (project_counts[&title] > 1 || title == "项目外")
            {
                title = format!("{title} · {}", id.chars().take(8).collect::<String>());
            }
            let count = rows.len();
            if searching {
                title.push_str(&format!(" · {count} 条"));
            }
            let folded =
                !searching && focus.is_none() && self.history_view.folded.contains(&section);
            let collapsible = !searching && focus.is_none() && !matches!(section, Section::Date(_));
            items.push(Item::Heading(Heading {
                section,
                title,
                count,
                folded,
                index,
                collapsible,
            }));
            if !folded {
                items.extend(rows);
            }
        }
        if self.linked() && self.client.truncated {
            items.push(Item::More);
        }
        items
    }
}

#[cfg(all(test, feature = "native-runtime"))]
mod tests {
    use super::{Mode, Reason, Section, State};
    use crate::Store;
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    fn completed(db: &mut Store, title: &str) -> i64 {
        db.select(0).unwrap();
        let req = db.begin(title, false).unwrap();
        db.delta(req.ticket, "已完成");
        db.finish(req.ticket, Ok(())).unwrap();
        db.selected
    }

    #[test]
    fn related_groups_use_existing_folders_shared_tags_and_literal_titles_only() {
        let mut db = Store::memory();
        let first = completed(&mut db, "会议纪要整理");
        let second = completed(&mut db, "会议纪要导出");
        let solo = completed(&mut db, "新对话");
        for title in ["签收", "装车"] {
            let id = completed(&mut db, title);
            db.host_update(id, &serde_json::json!({"updates":{"user_tags":["物流"]}}))
                .unwrap();
        }
        let folder = completed(&mut db, "会议纪要归档");
        db.host_update(
            folder,
            &serde_json::json!({"updates":{"topic_folder":"记录", "user_tags":["物流"]}}),
        )
        .unwrap();
        let groups = State::new(Some("related"), &db.list("", false).unwrap()).related;
        assert_eq!(groups[&first], Reason::Title("会议纪要".into(), None));
        assert_eq!(groups[&first], groups[&second]);
        assert_eq!(groups[&folder], Reason::Folder("记录".into()));
        assert_eq!(
            groups
                .values()
                .filter(|v| matches!(v, Reason::Tag(t) if t == "物流"))
                .count(),
            2
        );
        assert!(!groups.contains_key(&solo));
        db.select(first).unwrap();
        db.archive(true).unwrap();
        assert!(
            !State::new(Some("related"), &db.list("", false).unwrap())
                .related
                .contains_key(&second)
        );
    }

    #[test]
    fn output_request_keeps_the_actual_location() {
        let a = super::title_subject("停车泊位月度汇总，只给杭州市数据");
        assert!(a.is_some());
        assert_eq!(a, super::title_subject("杭州 停车位月报"));
        assert_ne!(a, super::title_subject("停车位月报，只给宁波市数据"));
        assert_ne!(
            super::title_subject("停车位月报，只返回滨江区"),
            super::title_subject("停车位月报，只返回上城区")
        );
    }

    #[test]
    fn title_matches_respect_section_kind_project_and_specific_phrase() {
        let subject = super::title_subject("请用中文简短回答，城市更新规划");
        assert_eq!(subject.as_deref(), Some("城市更新规划"));
        assert!(super::title_subject("请只返回列表，谁？").is_none());
        let mut db = Store::memory();
        let a = completed(&mut db, "CMspark 会议纪要整理");
        let b = completed(&mut db, "CMspark 会议纪要导出");
        let other = completed(&mut db, "CMspark 浏览器配对");
        let folder = completed(&mut db, "只属于手工主题");
        db.host_update(
            folder,
            &serde_json::json!({"updates":{"topic_folder":"会议纪要"}}),
        )
        .unwrap();
        let project = completed(&mut db, "会议纪要归档");
        let p = db.quick_create_project("另一个项目", 0).unwrap();
        db.quick_set_project(&db.public_id(project).unwrap(), Some(&p.0), 1)
            .unwrap();
        completed(&mut db, "请帮我整理一下报销发票");
        completed(&mut db, "请帮我整理一下婚礼菜单");
        completed(&mut db, "请只回答数字，24 加 13 等于多少？");
        completed(&mut db, "只回答数字。仓库有 58 箱，还剩多少箱？");
        completed(&mut db, "只给出数字，长方形面积等于多少？");
        completed(&mut db, "仅输出表格，列出差旅明细");
        completed(&mut db, "仅输出表格，展示展馆人流");
        let mut rows = db.list("", false).unwrap();
        let mut state = State::new(Some("related"), &rows);
        assert_eq!(state.related.len(), 3);
        assert_eq!(
            state.related[&a],
            Reason::Title("cmspark 会议纪要".into(), None)
        );
        assert_eq!(state.related[&b], state.related[&a]);
        assert_eq!(state.related[&folder], Reason::Folder("会议纪要".into()));
        assert!(!state.neighbors.contains(&other));
        assert!(!state.neighbors.contains(&project));
        rows.reverse();
        let groups = state.related.clone();
        state.index(&rows, Some(a));
        assert_eq!(groups, state.related);
        let matches = &state.focus_for(a).unwrap().matches;
        assert_eq!(matches.len(), 1);
        assert!(matches.contains_key(&b));
    }

    #[test]
    fn title_actions_vary_but_common_prefixes_are_not_secondary_links() {
        let mut db = Store::memory();
        let chinese = completed(&mut db, "起草河谷隧道排水技术备忘录");
        let check = completed(&mut db, "请核对河谷隧道排水技术备忘录");
        let revise = completed(&mut db, "河谷隧道排水技术备忘录修订版");
        let other = completed(&mut db, "核对河谷隧道排水技术验收标准");
        let english = completed(&mut db, "Please prepare Opal QA report");
        let peer = completed(&mut db, "CHECK Opal QA report");
        let unrelated = completed(&mut db, "Check Opal QA calendar");
        let manual = completed(&mut db, "河谷隧道排水技术备忘录");
        db.host_update(
            manual,
            &serde_json::json!({"updates":{"topic_folder":"河谷隧道排水技术备忘录"}}),
        )
        .unwrap();
        let mut rows = db.list("", false).unwrap();
        let mut state = State::new(Some("related"), &rows);
        for _ in 0..2 {
            state.index(&rows, Some(chinese));
            let links = &state.focus_for(chinese).unwrap().matches;
            assert_eq!(links.len(), 2);
            for id in [check, revise] {
                assert_eq!(links[&id], state.related[&chinese]);
            }
            assert!(matches!(state.related[&manual], Reason::Folder(_)));
            state.index(&rows, Some(english));
            let links = &state.focus_for(english).unwrap().matches;
            assert_eq!(links.len(), 1);
            assert_eq!(links[&peer], state.related[&english]);
            for id in [other, unrelated, manual] {
                assert!(!state.neighbors.contains(&id));
            }
            rows.reverse();
        }
    }

    #[test]
    fn aliases_keep_district_subject_period_and_project_in_both_views() {
        let mut db = Store::memory();
        let anchor = completed(&mut db, "请核对银海区 排水设备点检月报");
        let peer = completed(&mut db, "排水设备巡检月度汇总（银海区）");
        let other_project = completed(&mut db, "银海区：排水设备巡检月度报告");
        let project = db.quick_create_project("水务", 0).unwrap();
        db.quick_set_project(&db.public_id(other_project).unwrap(), Some(&project.0), 1)
            .unwrap();
        for title in [
            "东海区 排水设备点检月报",
            "银海区 供水设备巡检月报",
            "银海区 排水设备巡检周报",
            "排水设备巡检月度报告",
        ] {
            completed(&mut db, title);
        }
        let mut rows = db.list("", false).unwrap();
        let mut view = State::new(Some("related"), &rows);
        for _ in 0..2 {
            view.index(&rows, Some(anchor));
            assert_eq!(view.related.len(), 2);
            assert_eq!(view.related[&anchor], view.related[&peer]);
            let links = &view.focus_for(anchor).unwrap().matches;
            assert_eq!(links.len(), 1);
            assert_eq!(links[&peer], view.related[&anchor]);
            rows.reverse();
        }
    }

    #[test]
    fn title_aliases_require_the_right_document_type_and_scope() {
        let subject = |title| super::title_subject(title).unwrap();
        for event in ["例会", "晨会", "周会"] {
            assert_eq!(
                super::title_subject(&format!("客房部{event}记录复核")),
                super::title_subject(&format!("客房部{event}纪要")),
            );
        }
        assert_eq!(
            subject("后勤出差费用报销步骤"),
            subject("后勤差旅费报销流程")
        );
        assert_ne!(
            subject("后勤出差费用报销步骤"),
            subject("后勤差旅费报销标准")
        );
        assert_eq!(subject("电机 04 的故障日志"), subject("电机04的故障记录"));
        for (a, b) in [
            ("田间巡查记录", "田间巡查日志"),
            ("电机故障记录仪", "电机故障日志仪"),
            ("电机 04 故障记录", "电机 05 故障日志"),
            ("电机 04 故障记录", "电表 04 故障日志"),
        ] {
            assert_ne!(subject(a), subject(b));
        }
    }

    #[test]
    fn only_a_separate_city_qualifier_can_use_the_short_name() {
        let subject = |title| super::title_subject(title).unwrap();
        assert_eq!(subject("青岛市 公交站月度报告"), subject("青岛 公交站月报"));
        for (a, b) in [
            ("青岛市 公交站月报", "青岛市 供水月报"),
            ("青岛市 公交站月报", "济南市 公交站月报"),
            ("吉林省 造林月报", "吉林市 造林月报"),
            ("朝阳市 公交站月报", "朝阳县 公交站月报"),
            ("朝阳市 公交站月报", "朝阳区 公交站月报"),
            ("夜间超市 经营月报", "夜间 经营月报"),
        ] {
            assert_ne!(subject(a), subject(b));
        }
    }

    #[test]
    fn mixed_script_aliases_preserve_the_whole_name_and_asset_number() {
        let subject = |title| super::title_subject(title).unwrap();
        assert_eq!(
            subject("导出 Atlas meeting notes"),
            subject("Atlas 会议记录整理")
        );
        assert_eq!(
            subject("Check Pine Q3 travel costs"),
            subject("Pine Q3 travel expenses")
        );
        assert_ne!(subject("Atlas 会议纪要"), subject("Orion 会议纪要"));
        assert_ne!(
            subject("华北 Orion access checklist"),
            subject("华南 Orion access checklist")
        );
        let asset = subject("青川 A-07 设备点检清单");
        assert_eq!(asset, subject("青川Ａ-０７设备巡检清单"));
        for other in [
            "青川 A-08 设备巡检清单",
            "青川 B-07 设备巡检清单",
            "青川 A-7 设备巡检清单",
        ] {
            assert_ne!(asset, subject(other));
        }
        assert_ne!(
            subject("青川 2 号排水管检修"),
            subject("青川 3 号排水管检修")
        );
    }

    #[gpui_kit::test]
    fn focus_follows_shared_tags_across_folders_without_moving_the_start(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                for (title, folder) in [("签收", "入库"), ("装车", "发运")] {
                    let id = completed(db, title);
                    let updates = serde_json::json!({
                        "updates":{"topic_folder":folder,"user_tags":["物流"]}
                    });
                    db.host_update(id, &updates).unwrap();
                }
                completed(db, "美术课程");
                db.select(1).unwrap();
                s.refresh(cx);
                s.sync_list(true, cx);
                s.set_input("签收时的草稿\n📦".into(), w, cx);
            });
            w.render_frame(cx);
            w.click("history-related", cx);
            w.render_frame(cx);
            w.click("history-focus-related", cx);
            w.render_frame(cx);
            w.render_frame(cx);
            assert!(w.find("thread-1").visible());
            assert!(w.find("thread-2").visible());
            assert!(w.try_find("thread-3").is_none());
            let focused = app.read(cx).history_view.focus_for(1).unwrap();
            assert_eq!(focused.matches[&2], Reason::Tag("物流".into()));
            w.click("thread-2", cx);
            w.render_frame(cx);
            assert_eq!(app.read(cx).local.as_ref().unwrap().selected, 2);
            assert_eq!(app.read(cx).history_view.focus_for(2).unwrap().anchor, 1);
            assert_eq!(
                w.find("history-focus-related").label(),
                Some("查看全部对话")
            );
            w.click("thread-1", cx);
            w.render_frame(cx);
            w.input("再补一箱", cx);
            w.render_frame(cx);
            assert_eq!(
                app.read(cx).input.read(cx).value().as_ref(),
                "签收时的草稿\n📦再补一箱"
            );
            w.click("history-focus-related", cx);
            w.render_frame(cx);
            assert!(w.find("thread-3").visible());
            assert_eq!(app.read(cx).local.as_ref().unwrap().selected, 1);
            assert!(app.read(cx).history_view.focus.is_none());
            w.click("history-focus-related", cx);
            w.render_frame(cx);
            w.click("new", cx);
            w.render_frame(cx);
            assert!(app.read(cx).history_view.focus.is_none());
            assert!(w.find("thread-3").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn searching_from_focus_finds_every_chat_and_reveals_the_hit_after_clearing(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                completed(db, "独立展览清单");
                for i in 0..44 {
                    completed(db, &format!("通勤车票报销第{i}笔"));
                }
                s.refresh(cx);
                s.sync_list(true, cx);
            });
            w.render_frame(cx);
            w.click("history-related", cx);
            w.render_frame(cx);
            w.click("history-focus-related", cx);
            w.render_frame(cx);
            assert!(w.try_find("thread-1").is_none());
            app.update(cx, |s, cx| {
                s.search.update(cx, |i, cx| i.set_value("独立展览", w, cx));
                s.refresh(cx);
                assert!(s.history_view.focus.is_none());
                assert!(s.history_view.related.is_empty());
            });
            w.render_frame(cx);
            assert!(w.find("thread-1").visible());
            w.click("thread-1", cx);
            app.update(cx, |s, cx| {
                s.search.update(cx, |i, cx| i.set_value("", w, cx));
                s.refresh(cx);
            });
            w.render_frame(cx);
            w.render_frame(cx);
            assert_eq!(app.read(cx).local.as_ref().unwrap().selected, 1);
            assert_eq!(app.read(cx).history_view.related.len(), 44);
            assert!(w.find("thread-1").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn changing_search_hides_stale_results_until_the_new_rows_arrive(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                completed(db, "港口报告");
                completed(db, "车辆调度");
                s.search.update(cx, |v, cx| v.set_value("港口", w, cx));
                s.refresh(cx);
            });
            w.render_frame(cx);
            assert!(w.find("thread-1").visible());
            app.update(cx, |s, cx| {
                s.search.update(cx, |v, cx| v.set_value("车辆", w, cx));
            });
            w.render_frame(cx);
            assert!(w.try_find("thread-1").is_none(), "old hit still actionable");
            app.update(cx, |s, cx| s.refresh(cx));
            w.render_frame(cx);
            assert!(w.find("thread-2").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn long_history_renders_a_window_and_reveals_deep_matches(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                completed(db, "河岸设计简图");
                for i in 1..600 {
                    completed(db, &format!("出差报销记录第{i}笔"));
                }
                s.refresh(cx);
                s.sync_list(true, cx);
            });
            w.render_frame(cx);
            w.render_frame(cx);
            assert!(w.find("thread-600").visible());
            assert!(w.try_find("thread-1").is_none());
            w.click("history-related", cx);
            w.render_frame(cx);
            w.click(("history-group", 0usize), cx);
            w.render_frame(cx);
            assert!(w.find("thread-1").visible());
            assert!(w.try_find("thread-600").is_none());
            w.click("thread-1", cx);
            w.render_frame(cx);
            w.click(("history-group", 0usize), cx);
            w.render_frame(cx);
            assert!(w.try_find("thread-1").is_none());
            // A single search hit leaves virtual mode. Clearing it returns
            // to the selected item rather than the start of the long group.
            app.update(cx, |s, cx| {
                s.search.update(cx, |v, cx| v.set_value("河岸设计", w, cx));
                s.refresh(cx);
            });
            w.render_frame(cx);
            assert!(w.find("thread-1").visible());
            app.update(cx, |s, cx| {
                s.search.update(cx, |v, cx| v.set_value("", w, cx));
                s.refresh(cx);
            });
            w.render_frame(cx);
            w.render_frame(cx);
            assert!(w.find("thread-1").visible());
            assert!(w.try_find("thread-600").is_none());
            app.update(cx, |s, cx| {
                s.search.update(cx, |v, cx| v.set_value("已完成", w, cx));
                s.refresh(cx);
            });
            w.render_frame(cx);
            w.render_frame(cx);
            assert!(w.find("thread-hit-600").visible());
            // A background refresh keeps the reader's position. Replacing a
            // broad search with another broad search starts at the best hit.
            app.read(cx)
                .history_view
                .long_scroll
                .scroll_to_item(425, gpui_kit::ScrollStrategy::Top);
            w.render_frame(cx);
            w.render_frame(cx);
            app.update(cx, |s, cx| s.refresh(cx));
            w.render_frame(cx);
            assert!(w.try_find("thread-600").is_none());
            app.update(cx, |s, cx| {
                s.search.update(cx, |v, cx| v.set_value("出差报销", w, cx));
                s.refresh(cx);
            });
            w.render_frame(cx);
            w.render_frame(cx);
            assert!(w.find("thread-hit-600").visible());
            w.click("thread-600", cx);
            assert_eq!(app.read(cx).local.as_ref().unwrap().selected, 600);
            assert!(app.read(cx).history_find.is_some());
            for mode in ["history-time", "history-projects"] {
                w.click(mode, cx);
                w.render_frame(cx);
                app.update(cx, |s, cx| {
                    s.search.update(cx, |v, cx| v.set_value("河岸设计", w, cx));
                    s.refresh(cx);
                });
                w.render_frame(cx);
                w.click("thread-1", cx);
                app.update(cx, |s, cx| {
                    s.search.update(cx, |v, cx| v.set_value("", w, cx));
                    s.refresh(cx);
                });
                w.render_frame(cx);
                w.render_frame(cx);
                assert!(w.find("thread-1").visible(), "{mode}");
                assert!(w.try_find("thread-600").is_none(), "{mode}");
                app.update(cx, |s, cx| {
                    s.search.update(cx, |v, cx| v.set_value("已完成", w, cx));
                    s.refresh(cx);
                });
                w.render_frame(cx);
                w.render_frame(cx);
                assert!(w.find("thread-hit-600").visible(), "{mode}");
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn reveal_after_send_finds_the_current_chat_below_a_long_topic(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            let id = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                for i in 0..32 {
                    completed(db, &format!("外地出差报销第{i}笔"));
                }
                let id = completed(db, "河岸设计简图");
                s.refresh(cx);
                s.sync_list(true, cx);
                id
            });
            w.render_frame(cx);
            w.click("history-related", cx);
            w.render_frame(cx);
            w.render_frame(cx);
            let key = format!("thread-{id}");
            assert!(w.find(gpui_kit::SharedString::from(key)).visible());
            app.update(cx, |s, _| {
                assert!(!s.history_view.reveal.get());
                s.history_view.folded.insert(Section::Other);
                s.reveal_history_selection();
                assert!(!s.history_view.folded.contains(&Section::Other));
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn narrow_history_keeps_equal_names_separate_and_does_not_interrupt_turn(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = crate::tests::fixture(cx, true);
        cx.update_window(win, |_, w, cx| {
            let ticket = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                for rev in [0, 2] {
                    let row = completed(db, "核对清单");
                    let (id, _) = db.quick_create_project("月报", rev).unwrap();
                    db.quick_set_project(&db.public_id(row).unwrap(), Some(&id), rev + 1)
                        .unwrap();
                    if rev == 0 {
                        db.pin().unwrap()
                    }
                }
                let req = db.begin("继续核对", false).unwrap();
                s.refresh(cx);
                s.sync_list(true, cx);
                assert!(s.rows[0].pinned);
                assert_ne!(s.rows[0].project_id, s.rows[1].project_id);
                assert_eq!(s.rows[0].project, s.rows[1].project);
                assert_eq!(s.history_items(cx).len(), 4);
                req.ticket
            });
            w.render_frame(cx);
            w.click("expand", cx);
            w.render_frame(cx);
            for id in ["history-time", "history-related", "history-projects"] {
                assert!(w.find(id).visible());
                w.click(id, cx);
                w.render_frame(cx);
                let db = app.read(cx).local.as_ref().unwrap();
                assert_eq!(db.ticket_for(db.selected), Some(ticket));
            }
            app.update(cx, |s, _| {
                let db = s.local.as_mut().unwrap();
                db.delta(ticket, "完成核对");
                db.finish(ticket, Ok(())).unwrap();
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn history_switches_preserve_draft_reveal_folded_matches_and_save_view(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let first = completed(db, "账单确认");
                let project = db.quick_create_project("交付台账", 0).unwrap();
                db.quick_set_project(&db.public_id(first).unwrap(), Some(&project.0), 1)
                    .unwrap();
                completed(db, "会议纪要");
                s.refresh(cx);
                s.set_input("这一段暂不发送".into(), w, cx);
                assert!(s.history_view.mode == Mode::Projects);
                assert_eq!(s.rows[0].project_id, None);
                assert_eq!(s.rows[1].project.as_deref(), Some("交付台账"));
            });
            w.render_frame(cx);
            w.click(("history-group", 0usize), cx);
            w.render_frame(cx);
            assert!(w.try_find("thread-1").is_none());
            assert!(w.find("thread-2").visible());
            app.update(cx, |s, cx| {
                s.search.update(cx, |i, cx| i.set_value("交付台账", w, cx));
                s.refresh(cx);
                assert_eq!(s.rows.len(), 1);
            });
            w.render_frame(cx);
            assert!(w.find("thread-1").visible());
            app.update(cx, |s, cx| {
                s.search.update(cx, |i, cx| i.set_value("", w, cx));
                s.refresh(cx);
            });
            for (id, key) in [("history-time", "time"), ("history-related", "related")] {
                w.render_frame(cx);
                w.click(id, cx);
                w.render_frame(cx);
                assert!(w.find("thread-1").visible());
                assert!(w.find("thread-2").visible());
                let s = app.read(cx);
                let db = s.local.as_ref().unwrap();
                assert_eq!(db.get("history_view").unwrap().as_deref(), Some(key));
                assert_eq!(db.selected, 2);
                assert_eq!(s.input.read(cx).value().as_ref(), "这一段暂不发送");
                assert_eq!(db.quick_projects().unwrap().0, 2);
            }
        })
        .unwrap();
    }
}
