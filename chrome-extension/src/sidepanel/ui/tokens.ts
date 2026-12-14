// Mirror the GPUI day/night surfaces and action roles in desktop/src/ui.rs.
// Muted captions keep additional contrast at sidebar font sizes.

export const workspacePalette = {
  bg: ["#ffffff", "#191a21"],
  bgElevated: ["#ffffff", "#20212b"],
  bgMuted: ["#f6f6fa", "#20212b"],
  bgHover: ["#f2f1f9", "#2c2e3b"],
  actionPrimary: ["#6051d6", "#9588fc"],
  actionInk: ["#ffffff", "#1d1749"],
  navSelected: ["#eeeefe", "#343359"],
  bgActive: ["#eeeefe", "#343359"],
  border: ["#e6e6ef", "#323440"],
  borderStrong: ["#c5c5d6", "#52546a"],
  text: ["#222337", "#eeeef5"],
  textSecondary: ["#4c5069", "#c7c8db"],
  textMuted: ["#696c81", "#a4a6bc"],
  accent: ["#594cce", "#b4aaff"],
  accentSoft: ["#eeeefe", "#343359"],
  accentText: ["#5445bc", "#c4baff"],
  accentHover: ["#4739b0", "#cdcaff"],
  userBubbleBg: ["#f0efff", "#343359"],
  userBubbleInk: ["#222337", "#eeeef5"],
  userBubbleBorder: ["#e7e4ff", "#41416a"],
  assistantBubbleText: ["#222337", "#eeeef5"],
  sendDisabledBg: ["#eeedf7", "#353646"],
  userBubbleText: ["#ffffff", "#1e194f"],
  success: ["#059669", "#83d5ae"],
  warning: ["#d97706", "#e8b569"],
  danger: ["#dc2626", "#ef9693"],
  successSoft: ["#ecfdf5", "#263d31"],
  warningSoft: ["#fffbeb", "#3b321f"],
  warningText: ["#92400e", "#f8d69a"],
  warningBorder: ["#fde68a", "#726044"],
  dangerSoft: ["#fef2f2", "#452d2d"],
  modeChatText: ["#4c5069", "#c7c8db"],
  modeChatBg: ["#f6f6fa", "#282937"],
  modeBrowserBg: ["#eeeefe", "#343359"],
  modeBrowserText: ["#5445bc", "#c4baff"],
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
  shadowFocus: "0 0 0 3px rgba(79, 70, 229, 0.16)",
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
