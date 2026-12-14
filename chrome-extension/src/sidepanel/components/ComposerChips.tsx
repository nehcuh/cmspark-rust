// ComposerDock context chips — mode-aware, ≤3 (UIUX v2 §4.4).
// Opens Host / 装配 / 确认台; never Abort (thumb-zone safety).
// #321 PR-4: only L0 装配 drops the accentSoft fill (ticket scope). L1 装配 and
// L2 确认台 keep chipPrimary. Chip label uses textSecondary (WCAG AA), never
// textMuted — quiet is the missing fill, not weaker ink.

import type { CSSProperties } from "react"
import type { CapabilityLevel } from "../types"
import {
  composerChipsForLevel,
  type ComposerChip,
  type ComposerChipAction,
} from "../composer/meta-slash"
import { IconCraft } from "../ui/icons"
import { tokens } from "../ui/tokens"

export type ComposerChipsProps = {
  capabilityLevel: CapabilityLevel
  onAction: (action: ComposerChipAction) => void
}

export function ComposerChips({ capabilityLevel, onAction }: ComposerChipsProps) {
  const chips = composerChipsForLevel(capabilityLevel)
  if (chips.length === 0) return null

  return (
    <div
      style={styles.row}
      role="toolbar"
      aria-label="组合快捷入口"
      data-testid="composer-chips"
    >
      {chips.map((chip) => (
        <ChipButton
          key={chip.id}
          chip={chip}
          onAction={onAction}
          emphasize={chip.primary === true && capabilityLevel !== "chat"}
        />
      ))}
    </div>
  )
}

function ChipButton({
  chip,
  onAction,
  emphasize,
}: {
  chip: ComposerChip
  onAction: (action: ComposerChipAction) => void
  emphasize: boolean
}) {
  return (
    <button
      type="button"
      style={{
        ...styles.chip,
        ...(emphasize ? styles.chipPrimary : null),
      }}
      data-primary={chip.primary ? "true" : undefined}
      onClick={() => onAction(chip.action)}
      data-testid={`composer-chip-${chip.id}`}
      title={chip.label}
    >
      {chip.id === "compose" && <IconCraft size={15} />}
      {chip.label}
    </button>
  )
}

const styles: Record<string, CSSProperties> = {
  row: {
    display: "flex",
    flexWrap: "wrap",
    gap: 6,
    justifyContent: "flex-end",
    alignItems: "center",
  },
  chip: {
    display: "inline-flex",
    alignItems: "center",
    gap: 5,
    minHeight: 30,
    border: "1px solid transparent",
    borderRadius: 8,
    background: "transparent",
    color: tokens.textSecondary,
    fontSize: 12,
    fontWeight: 500,
    padding: "4px 7px",
    cursor: "pointer",
    fontFamily: tokens.font,
    lineHeight: 1.3,
    letterSpacing: "0.01em",
  },
  chipPrimary: {
    borderColor: tokens.accentBorderSoft,
    background: tokens.accentSoft,
    color: tokens.accentText,
    fontWeight: 650,
  },
}
