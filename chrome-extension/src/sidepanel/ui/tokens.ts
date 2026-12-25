// Mirror the WCAG 2.2 AA dual-theme tokens in DESIGN.md and desktop/src/ui.rs.
// Muted captions keep >= 4.5:1 text contrast; control borders and focus rings >= 3.0:1.

export const workspacePalette = {
  bg: ["#ffffff", "#131418"],
  bgElevated: ["#ffffff", "#222530"],
  bgMuted: ["#f4f3ee", "#1a1c23"],
  bgHover: ["#ebe9e2", "#262936"],
  actionPrimary: ["#4f46e5", "#98a0ff"],
  actionInk: ["#ffffff", "#111226"],
  navSelected: ["#eef0ff", "#282a45"],
  bgActive: ["#eef0ff", "#282a45"],
  border: ["#e6e4dd", "#2b2e3a"],
  borderStrong: ["#8b8980", "#6b7085"],
  text: ["#181920", "#f2f3f7"],
  textSecondary: ["#4e5160", "#a8acbd"],
  textMuted: ["#565968", "#9fa4b6"],
  accent: ["#4338ca", "#8c95ff"],
  accentSoft: ["#eef0ff", "#282a45"],
  accentText: ["#4338ca", "#8c95ff"],
  accentHover: ["#3730a3", "#a5acff"],
  focusRing: ["#4f46e5", "#8c95ff"],
  userBubbleBg: ["#eef0ff", "#282a45"],
  userBubbleInk: ["#181920", "#f2f3f7"],
  userBubbleBorder: ["#d7dbfa", "#3a3e63"],
  assistantBubbleText: ["#181920", "#f2f3f7"],
  sendDisabledBg: ["#e6e4dd", "#2b2e3a"],
  userBubbleText: ["#ffffff", "#111226"],
  success: ["#157347", "#4ade80"],
  warning: ["#9a5b00", "#fbbf24"],
  danger: ["#c81e3a", "#fb7185"],
  successSoft: ["#ecfdf5", "#1c3328"],
  warningSoft: ["#fffbeb", "#362b16"],
  warningText: ["#9a5b00", "#fbbf24"],
  warningBorder: ["#e6c373", "#6e5833"],
  dangerSoft: ["#fef2f2", "#3e2228"],
  modeChatText: ["#4e5160", "#a8acbd"],
  modeChatBg: ["#f4f3ee", "#1a1c23"],
  modeBrowserBg: ["#eef0ff", "#282a45"],
  modeBrowserText: ["#4338ca", "#8c95ff"],
  scrollbar: ["rgba(57,67,92,0.23)", "rgba(212,220,240,0.26)"],
  scrollbarThumb: ["rgba(57,67,92,0.23)", "rgba(212,220,240,0.26)"],
} as const

function tone(role: keyof typeof workspacePalette): string {
  return `var(--cm-${role}, ${workspacePalette[role][0]})`
}

// Style portals and the main frame together. Standalone extension entry points
// that do not mount this sheet keep the light fallbacks.
export const workspaceThemeCSS = `
  :root { color-scheme: light; }
  @media (prefers-color-scheme: dark) {
    :root { color-scheme: dark; ${Object.entries(workspacePalette).map(([role, pair]) => `--cm-${role}:${pair[1]};`).join("\n")} }
  }
`

export const tokens = {
  font:
    "-apple-system, BlinkMacSystemFont, 'SF Pro Text', 'Segoe UI', 'PingFang SC', 'Helvetica Neue', sans-serif",
  fontMono: "ui-monospace, 'SF Mono', Menlo, Consolas, monospace",

  // Workspace surfaces adapt to system appearance.
  bg: tone("bg"),
  bgElevated: tone("bgElevated"),
  bgMuted: tone("bgMuted"),
  bgHover: tone("bgHover"),
  actionPrimary: tone("actionPrimary"),
  actionInk: tone("actionInk"),
  navSelected: tone("navSelected"),
  bgActive: tone("bgActive"),
  border: tone("border"),
  borderStrong: tone("borderStrong"),
  text: tone("text"),
  textSecondary: tone("textSecondary"),
  textMuted: tone("textMuted"),
  /** Empty-state hero only — not chrome. */
  emptyTitle: 22,

  // Indigo accent — links, focus and secondary highlighted controls
  accent: tone("accent"),
  accentSoft: tone("accentSoft"),
  accentText: tone("accentText"),
  accentHover: tone("accentHover"),
  focusRing: tone("focusRing"),
  /** Hairline indigo border on soft accent surfaces (status bubble). */
  accentBorderSoft: "rgba(79, 70, 229, 0.12)",

  /**
   * Brand red (terracotta / coral) — empty-state calf mark ONLY.
   * Independent of the danger family: hue 15° vs danger 0°, lighter + higher
   * chroma, so protanopia/deuteranopia simulation keeps ΔE00 ≫ 5 from
   * danger (#c96033 previously collapsed to ~3 under deutan). NEVER reuse
   * danger / dangerSoft / dangerSurface as brand red. Value pinned by
   * tests/calf-mark-323.test.ts (normal ≥10 AND Machado-deutan ≥5).
   */
  brandRed: "#d97757",

  success: tone("success"),
  successSoft: tone("successSoft"),
  warning: tone("warning"),
  warningSoft: tone("warningSoft"),
  /** Amber-200 border on warning surfaces (fakeEnd / compact banner). */
  warningBorder: tone("warningBorder"),
  /** Amber-800 text on warningSoft surfaces. */
  warningText: tone("warningText"),
  danger: tone("danger"),
  dangerSoft: tone("dangerSoft"),
  /** Soft confirm / FocusBand tint (G3; defined early for one SoT) */
  dangerSurface: "rgba(220, 38, 38, 0.08)",
  /** Danger border on light confirm surfaces (FocusBand confirm card). */
  dangerBorder: "rgba(220, 38, 38, 0.28)",
  /** Deep danger border on dark surfaces (急停 / abort buttons). */
  dangerDeep: "#7f1d1d",
  /** Mic-pulse keyframe ring (rgba of danger, start / fade-out end). */
  dangerPulse: "rgba(220, 38, 38, 0.35)",
  dangerPulseFade: "rgba(220, 38, 38, 0)",

  // Mode chips (badge only — no full-rail fill on L0/L1)
  modeChatBg: tone("modeChatBg"),
  modeChatText: tone("modeChatText"),
  modeBrowserBg: tone("modeBrowserBg"),
  modeBrowserText: tone("modeBrowserText"),
  modeComputerBg: "#052e16",
  modeComputerText: "#6ee7b7",
  /** 3–4px accent line under StatusRail when L1/L2 (not full tint fill) */
  modeBrowserLine: "rgba(79, 70, 229, 0.35)",
  modeComputerLine: "rgba(52, 211, 153, 0.45)",

  // Dark surface (L2 / Cockpit)
  darkBg: "#171717",
  darkElevated: "#222222",
  darkBorder: "rgba(255, 255, 255, 0.08)",
  darkText: "#f1f5f9",
  darkMuted: "#94a3b8",
  darkAccent: "#818cf8",
  darkLive: "#34d399",
  darkDanger: "#f87171",
  darkDangerBg: "#3b1f1f",
  darkWarning: "#fbbf24",
  darkWarningBg: "#422006",
  darkSuccess: "#34d399",

  // Tint separates the user turn from open assistant prose.
  userBubbleBg: tone("userBubbleBg"),
  /** User-bubble copy. Distinct from userBubbleText (on-accent/on-danger glyphs). */
  userBubbleInk: tone("userBubbleInk"),
  userBubbleBorder: tone("userBubbleBorder"),
  /**
   * On-accent / on-danger glyph (send armed, filled buttons). Historical name
   * The glyph and its filled background both respond to the active theme.
   * User bubble copy uses `userBubbleInk`.
   */
  userBubbleText: tone("userBubbleText"),
  assistantBubbleBg: "transparent",
  assistantBubbleText: tone("assistantBubbleText"),

  // Motion (Phase 3 — tightened from 150/220)
  transitionFast: "120ms",
  transition: "180ms",

  // Shape: controls 6/8/12; composer matches 看山 invitation (16)
  radiusSm: 6,
  radiusMd: 8,
  radiusLg: 12,
  radiusComposer: 20,
  radiusBubble: 14,
  /** Bottom sheet / 装配 drawer top corners */
  radiusSheet: 16,
  /** Popup menus (StatusRail ⋯ / panel ⋮) */
  radiusMenu: 10,
  radiusPill: 999,

  // One soft elevation ladder — hairline borders do most of the work
  shadowSm: "0 1px 2px rgba(15, 23, 42, 0.04)",
  shadowMd: "0 1px 3px rgba(15, 23, 42, 0.06), 0 4px 12px rgba(15, 23, 42, 0.04)",
  shadowLg: "0 4px 16px rgba(15, 23, 42, 0.08), 0 12px 28px rgba(15, 23, 42, 0.05)",
  shadowFocus: "0 0 0 2px var(--cm-bg, #ffffff), 0 0 0 4px var(--cm-focusRing, #4f46e5)",
  /** Quiet indigo glow for accent controls. Not a user-bubble fill. */
  shadowAccent: "0 2px 10px rgba(79, 70, 229, 0.20)",
  /** Lightweight popover/dialog elevation (summary card). */
  shadowPopover: "0 4px 16px rgba(0, 0, 0, 0.08)",

  /** Near-transparent tint for quiet containers (reasoning wrap). */
  bgSubtle: "rgba(15, 23, 42, 0.03)",
  /** Mono output surfaces inside bubbles (shell stdout / tool-progress tail). */
  shellOutputBg: "rgba(0, 0, 0, 0.28)",
  toolTailBg: "rgba(0, 0, 0, 0.25)",

  /**
   * Unarmed send button SoT (#321 PR-4). Dedicated zinc fill — not `bgMuted`
   * (canvas mute). FINAL-SYNTHESIS said "bgMuted"; PR-1 added this token for
   * the circular send and it remains the button-specific SoT.
   */
  sendDisabledBg: tone("sendDisabledBg"),

  /** Thin, quiet global scrollbar (App global css). */
  scrollbar: tone("scrollbar"),
  scrollbarThumb: tone("scrollbarThumb"),

  /** Modal / drawer scrim */
  scrim: "rgba(15, 23, 42, 0.28)",
  /** Stronger scrim for blocking import/confirm overlays. */
  scrimStrong: "rgba(0, 0, 0, 0.35)",
} as const

export type Tokens = typeof tokens

/** Risk level → light-surface color (never color-only; pair with text label). */
export function riskColor(level?: string): string {
  if (level === "low") return tokens.warning
  if (level === "medium") return tokens.warning
  return tokens.danger
}

/** Risk level → dark-surface color (SafetyStrip / MinimalConfirm). */
export function riskColorDark(level?: string): string {
  if (level === "low") return tokens.darkWarning
  if (level === "medium") return "#fb923c"
  return tokens.darkDanger
}

export function riskLabel(level?: string): string {
  if (level === "low") return "低风险"
  if (level === "medium") return "中风险"
  return "高风险"
}

/** Tool / task status → semantic color. */
export function statusColor(status?: string): string {
  if (status === "error" || status === "failed") return tokens.danger
  if (status === "success" || status === "ok" || status === "finished") return tokens.success
  if (status === "running" || status === "paused") return tokens.warning
  return tokens.textMuted
}

/** WS connection state — StatusRail / popup dots. Never Material #4CAF50/#FF9800/#F44336. */
export type ConnectionStatus = "connected" | "connecting" | "disconnected"

export function connectionColor(state: ConnectionStatus): string {
  if (state === "connected") return tokens.success
  if (state === "connecting") return tokens.warning
  return tokens.danger
}

export function connectionLabel(state: ConnectionStatus): string {
  if (state === "connected") return "已连接"
  if (state === "connecting") return "连接中"
  return "未连接"
}

/** Soft glow under connected dot (rgba of tokens.success #059669). */
export function connectionDotShadow(state: ConnectionStatus): string {
  if (state === "connected") return "0 0 0 3px rgba(5, 150, 105, 0.18)"
  return "none"
}

/**
 * Connection colors for dark surfaces (Cockpit title bar / L2 chrome).
 */
export function connectionColorDark(state: ConnectionStatus): string {
  if (state === "connected") return tokens.darkLive
  if (state === "connecting") return tokens.darkWarning
  return tokens.darkDanger
}

/** Soft glow under connected dot on dark (rgba of tokens.darkLive #34d399). */
export function connectionDotShadowDark(state: ConnectionStatus): string {
  if (state === "connected") return "0 0 0 3px rgba(52, 211, 153, 0.22)"
  return "none"
}
