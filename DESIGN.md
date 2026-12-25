# Design

## Source of truth
- **Status**: Active · 2026-12-17 (Phase 0 V3 Freeze)
- **Architecture Contract**: [docs/ROADMAP.md](docs/ROADMAP.md)
- **Surfaces Covered**: CMspark Native Desktop Main Window (GPUI), Mini Quick Chat & Floating Cat, In-App Approval Cards, Evidence-First Browser Task Drawer, and synchronized Chrome Extension visual tokens (`chrome-extension/src/sidepanel/ui/tokens.ts`).
- **Evidence & Methodologies Synthesized**:
  - Local codebase inspection (`desktop/src/ui.rs`, `desktop/src/ui/studio.rs`, `desktop/src/ui/web_turn.rs`, `desktop/src/main.rs`, `chrome-extension/src/sidepanel/ui/tokens.ts`)
  - Apple Human Interface Guidelines Desktop Craft (`apple-design-skill`: Clarity, Deference, Depth, 4/8px grid, WCAG accessibility, native window restraint)
  - Google Stitch & Material 3 Expressive (`stitch-skills`: canonical `DESIGN.md` semantic tokens, tonal hierarchy, explicit interaction states)
  - Baoyu Design Craft (`baoyu-design`: single primary visual focus per surface, structured IA convergence before pixel styling)

## Brand
- **Personality**: Calm, precise, trustworthy, and quietly capable — an everyday native AI desktop companion with warm craft and honest evidence.
- **Identity Anchor**: Original Mini cat mark (`desktop/assets/mini.svg`) as the recognizable brand presence on welcome state and tray, never crowding active workstreams.
- **Trust Signals**: Real-time transparent tool steps, clickable sanitized sources with timestamps, unmistakable inline approval cards for high-risk actions, and honest reporting of unknown outcomes (never pretending an unverified action succeeded).
- **Avoid**:
  - Bureaucratic "status landfill" (stacked warning banners, noisy `#id` badges on every sidebar row, 30-second countdown pressure on users).
  - Generic Inter-purple SaaS neon glow or heavy border-inside-border dashboard clutter.
  - Multi-rail enterprise portal sprawl or duplicating a full desktop app inside the Chrome extension.

## Product goals
- **Primary Goal**: Make CMspark Native the single calm, fast, model-agnostic Rust desktop home for everyday AI chat and verifiable web tasks — working standalone out-of-the-box and scaling seamlessly into the user's logged-in Chrome when explicitly authorized.
- **First-Screen Promise**: "把网页上的事交给 CMspark。查公开资料，处理已登录页面，每一步有据可查，重要操作由你确认。"
- **Non-Goals**:
  - Not a vendor-locked cloud chat wrapper.
  - Not expanding the Meetings studio into a competing primary product pillar in V3 (preserve existing functionality cleanly; allow hiding from sidebar).
  - Not silently escalating public browsing into logged-in Chrome credentials or hiding real risk gates.
- **Success Signals**: First visible progress feedback < 1s on web tasks; zero blank error lines on ordinary web queries; zero unintended authorization bypasses; clean keyboard navigation across narrow and wide viewports.

## Personas and jobs
1. **Everyday Knowledge Worker & Researcher**: Opens CMspark Native standalone (no extension required), asks time-sensitive or research questions in natural language, sees transparent search/reading progress, and receives sourced, timestamped answers.
2. **Logged-in Web Operator**: Pairs Chrome extension when work touches authenticated sites (X bookmarks, GitHub, enterprise portals, SaaS tools), selects or approves specific sites/tabs, watches progress, and confirms high-risk writes inline.
3. **Builder / Coding-Agent User**: Connects preferred BYOK/local/gateway models, attaches Skills/MCP cleanly, and optionally rents CMspark's controlled browser hand to external coding agents (Codex / Claude Code) via Outbound MCP.

## Information architecture
**Principle**: "One primary home, two secondary utilities, and always-visible live task/approval status."

```text
┌──────────────────┬───────────────────────────────────┬──────────────────┐
│ CMspark          │                                   │ 网页任务证据      │
│ ＋ 新对话         │  今日 A 股大盘如何？                │                  │
│ 搜索历史          │                                   │ 脱敏站点 · 引擎   │
│                  │  ✓ 搜索公开资料       0.8s         │ 已核验来源 (3)   │
│ ● 对话 (默认主场) │  ✓ 阅读 3 份来源      1.9s         │                  │
│   会议 (可隐藏)   │  ✓ 核对时间依据       0.4s         │ 执行步骤与耗时    │
│   能力           │                                   │ 来源与摘录证据    │
│                  │  回答正文 + 可点击脱敏来源          │                  │
│ 最近对话          │                                   │ [按需页面预览]    │
│ …                │                                   │                  │
│                  │  ┌─────────────────────────────┐  │                  │
│ 运行中/待审批  1  │  │ 输入消息…                    │  │ 暂停  接管  停止  │
│ 连接状态 · 设置   │  │ 模型  模式(自动)  附件  发送  │  │                  │
└──────────────────┴──┴─────────────────────────────┴──┴──────────────────┘
```

- **Sidebar (248px wide, collapsible; drawer below 820px)**:
  1. Brand header + `+ 新对话` primary action + clean search field.
  2. **3 Destinations Only**:
     - `对话` (Default Home)
     - `会议` (Preserved local recording/minutes workspace; hideable in Settings)
     - `能力` (Unified hub consolidating Assistants/Templates, Skills, MCP, Workspace Resources, and Extension Pairing)
  3. **Clean History List**: Pinned / Today / Yesterday / Earlier. Remove noisy `#abcd1234` ID badges from every row (keep "Copy ID" inside thread overflow menu).
  4. **Always-Visible Footer Anchor**: Compact `运行中任务 / 待审批` live badge (never buried inside sub-pages!) + Connection pill (`独立模式` / `Chrome 已连接`) + `设置`.
- **On-Demand Right Drawer ("网页任务证据抽屉")**: Replaces the isolated manual `Page::Web` form. Opens when a web task is running or clicked from inline step chips. Defaults to evidence-first display (sanitized `display_url`, engine badge, step timeline & elapsed time, verified sources/excerpts, and `暂停` / `接管或打开` / `停止`). Page preview is opt-in and automatically pauses during human takeover or sensitive input.
- **Mini Quick Chat**: Shares the exact same unified task coordinator, mode model, and inline approval service as the main window.

## Design principles
1. **Clarity over Ceremony**: Ask for confirmation ONLY where real risk or trust-boundary crossing exists — never bury the user in repetitive confirmations for safe public lookups.
2. **Evidence-First Honesty**: Always separate `Observed`, `Verified`, and `OutcomeUnknown`. Never show a blank error row or claim an unverified write succeeded.
3. **One Dominant Focus per View**: Chat canvas stays centered (`max-w: 740px`) and airy; secondary panels open on demand and yield immediately to pending approvals.
4. **Progressive GPUI Refactoring**: Phase 3A reorganizes visible navigation, tokens, composer, timeline, and drawer while retaining internal `Page` lifecycle hooks (`main.rs:954-984`, `plugins.rs:551-563`); Phase 3B decouples lifecycle hooks before retiring legacy `Page` variants.

## Visual language

### Typography & Spacing
- **Font Stack**: Native Chinese + Latin system sans (`-apple-system, "PingFang SC", "Microsoft YaHei UI", "Segoe UI", sans-serif`); monospace with `tabular-nums` for elapsed times, step counts, and code.
- **Type Scale**:
  - Welcome Title: `24px` / `32px` Semibold
  - Section Title: `17px` / `24px` Semibold
  - Conversation Body: `15px` / `25px` (`1.68` line-height) Regular
  - UI Controls & Labels: `13px` / `18px` Medium
  - Metadata / Tool Timestamps: `11.5px` / `16px` Regular (`tabular-nums`)
- **Spacing Grid**: Strict `4px / 8px / 12px / 16px / 24px / 32px` scale.
- **Corner Radii**: `10px` buttons/nav rows, `14px` cards/approval panels, `20px` composer shell.

### WCAG 2.2 AA Verified Color Tokens (Shared by Rust GPUI & Chrome Extension)
All text pairs exceed `4.5:1`; all interactive control borders and focus rings exceed `3.0:1` (WCAG 2.2 SC 1.4.11). Hairline dividers are strictly decorative and never act as the sole boundary of interactive controls.

| Semantic Token | Light Hex | Contrast Verified (Light) | Dark Hex | Contrast Verified (Dark) |
| :--- | :--- | :--- | :--- | :--- |
| `canvas` (Main Reading Surface) | `#FFFFFF` | — | `#131418` | — |
| `surface_muted` (Sidebar / Cards) | `#F4F3EE` | — | `#1A1C23` | — |
| `surface_elevated` (Popovers / Drawers) | `#FFFFFF` | — | `#222530` | — |
| `ink_primary` | `#181920` | `17.52:1` on `#FFFFFF` | `#F2F3F7` | `16.60:1` on `#131418` |
| `ink_secondary` | `#4E5160` | `7.87:1` on `#FFFFFF` | `#A8ACBD` | `8.15:1` on `#131418` |
| `ink_muted` | `#565968` | `6.25:1` on `#F4F3EE` (`4.88:1` worst-case tint) | `#9FA4B6` | `6.85:1` on `#1A1C23` |
| `accent_text` (Active nav / links) | `#4338CA` | `7.90:1` on `#FFFFFF` | `#8C95FF` | `6.89:1` on `#131418` |
| `accent_soft` (Selected tint) | `#EEF0FF` | — | `#282A45` | — |
| `button_primary_bg` / `_fg` | `#4F46E5` / `#FFFFFF` | `6.29:1` | `#98A0FF` / `#111226` | `7.74:1` |
| `border_control` (Interactive boundary) | `#8B8980` | `3.51:1` on `#FFFFFF` (`3.16:1` on `#F4F3EE`) | `#6B7085` | `3.75:1` on `#131418` (`3.47:1` on `#1A1C23`) |
| `border_hairline` (Decorative only) | `#E6E4DD` | Decorative separator only | `#2B2E3A` | Decorative separator only |
| `focus_ring` (2px ring with outer offset) | `#4F46E5` | `6.29:1` (with `2px` offset from button fill) | `#8C95FF` | `6.89:1` (with `2px` offset from button fill) |
| `semantic_success` | `#157347` | `5.87:1` | `#4ADE80` | `10.56:1` |
| `semantic_warning` | `#9A5B00` | `5.43:1` | `#FBBF24` | `11.03:1` |
| `semantic_danger` | `#C81E3A` | `5.67:1` | `#FB7185` | `6.84:1` |

## Components
1. **Unified Composer Dock**:
   - Single calm rounded-20 container with crisp `border_control` and `focus_ring`.
   - Bottom action row: `[Model Picker]` · `[Mode Pill: 自动 | 公开浏览 | 我的 Chrome | 仅对话]` · `[+ 附件/模板]` ... `[发送 / 停止]`.
   - Mode semantics:
     - `自动`: Public research & isolated browser as needed; asks before touching logged-in Chrome.
     - `公开浏览`: Anonymous public research & isolated browser only.
     - `我的 Chrome`: Explicitly selected/authorized logged-in Chrome tabs only.
     - `仅对话`: No web tools (model connection still operates per user configuration; never mislabeled as "离线").
2. **Inline Tool Step Timeline**: Compact, collapsible execution strip inside assistant messages (`🔍 搜索公开资料 · 0.8s`, `📄 已读 3 份来源 · 1.9s`), clickable to open the Browser Task Evidence Drawer.
3. **Inline Approval Card**: Structured card rendered directly inside the active conversation stream (and mirrored in Mini Quick Chat), showing exact target (`display_url`, origin, action class, receiver, risk badge) and explicit actions (`批准本次` / `同站允许` / `拒绝`).
4. **Browser Task Evidence Drawer**: Collapsible right pane showing sanitized site, engine tag, live step log, verified sources & excerpts, opt-in preview toggle, and distinct `暂停` / `接管或打开` / `停止` actions.

## Accessibility
- **Target Standard**: WCAG 2.2 AA (verified mathematically for text ≥ 4.5:1 and non-text UI ≥ 3.0:1).
- **Focus & Keyboard**: Visible `2px` focus ring separated from filled button backgrounds via explicit offset; full keyboard traversal (`Tab`, `Shift+Tab`, `Enter`, `Escape`, `Ctrl/Cmd+N`, `Ctrl/Cmd+B`); focus returns cleanly after closing drawers/dialogs.
- **Semantics & Safety**: Never rely on color alone for risk/status — always pair icons + explicit Chinese labels (`只读`, `需确认`, `结果待核对`, `已停止`). Minimum interactive target height `32px` (primary `36px+`). Respect reduced-motion preferences.

## Responsive behavior
- **Wide (`≥ 1120px`)**: Persistent `248px` left sidebar + centered `max-w: 740px` conversation + optional `320px` right Browser Task Evidence Drawer.
- **Medium (`820px – 1119px`)**: Collapsible `248px` sidebar + full conversation; Evidence Drawer overlays or auto-collapses sidebar cleanly so reading width never drops below `460px`.
- **Narrow (`< 820px`) & Mini Quick Chat**: Sidebar becomes non-modal overlay drawer; composer controls compact gracefully without clipping or hiding `发送`/`停止` or pending approval cards.

## Interaction states
- **Empty / Welcome**: Centered Mini cat + warm greeting + 3 concise high-value starter cards (including public web lookup and logged-in page summary).
- **Running / Streaming**: Immediate (< 1s) inline step indicator showing active stage (`正在分析问题…` → `正在搜索公开资料…` → `正在核验来源…`) with reachable `停止` button.
- **Awaiting Approval**: Highlighted inline approval card + persistent footer indicator; composer remains non-destructive and retains any unsent draft.
- **OutcomeUnknown**: Explicit amber notice ("动作已发出但结果未确认 — 请先核对页面，不要自动重试") with read-only re-observe / open-page controls.
- **Recoverable Error / Offline**: Clear Chinese explanation, preserved draft, and explicit one-click recovery (`重试` / `切换模式` / `仅发文字`). Zero blank assistant messages.

## Content voice
- Concise, calm, direct Chinese UI copy.
- Preferred terms: `对话`, `会议`, `能力`, `设置`, `自动`, `公开浏览`, `我的 Chrome`, `仅对话`, `网页任务`, `待确认`, `已核验来源`, `暂停`, `接管`, `停止`.
- Never dump internal protocol errors (`SNAPSHOT_STALE`, `unsupported_request`, raw Rust errors) or long legalistic warning paragraphs into primary UI bars; move technical details to expandable disclosures or diagnostic logs.

## Implementation constraints
- Rust 2024 + `gpui-kit = 0.13.0` (`desktop/src/ui.rs` theme & components); Chrome extension TypeScript/React (`chrome-extension/src/sidepanel/ui/tokens.ts`).
- Must maintain `--locked` Cargo builds, `cargo clippy --workspace --locked --all-targets --all-features -- -D warnings`, and Chrome extension `tsc` + unit tests + production build.
- Phase 3A preserves existing internal `Page` lifecycle hooks (`main.rs:954-984`, `plugins.rs:551-563`) until Phase 3B decouples them cleanly.

## Open questions
- [ ] **Owner: Phase 3A/3B** — Confirm whether `会议` sidebar visibility defaults to shown (with Settings toggle to hide) for upgrading users vs hidden for brand-new installs.
- [ ] **Owner: Phase 4** — Finalize scope of Chrome Extension Thin-UI slimming after Desktop V3 ships and stabilizes.
