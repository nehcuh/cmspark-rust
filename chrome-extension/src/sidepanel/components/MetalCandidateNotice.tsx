import type { CSSProperties } from "react"
import { tokens } from "../ui/tokens"

/** Unpublished arm64 Metal candidate. The button asks; the companion keeps it off. */
export function MetalCandidateNotice({ onChoose }: { onChoose: () => void }) {
  return (
    <section aria-label="Metal 候选" style={styles.section}>
      <div style={styles.heading}>Metal 候选</div>
      <div>
        公开安装包尚未包含这个组件。默认仍使用不含 Metal 的 CPU 组件，不会加载可选后端。
        同一 Metal 二进制即使加上 -ng 也会先初始化 Metal，所以不能把它当作没有 Metal 设备时的回退。
      </div>
      <button type="button" style={styles.button} onClick={onChoose}>选择 Metal 候选</button>
      <div>选择会保持关闭，直到单独发布并校验的 arm64 组件可以安装。Intel、旧版 macOS 和没有 Metal 的机器尚未验证。</div>
    </section>
  )
}

const styles: Record<string, CSSProperties> = {
  section: {
    margin: "10px 0",
    padding: "8px 0",
    borderBlock: `1px solid ${tokens.border}`,
    color: tokens.textSecondary,
    fontSize: 11,
    lineHeight: 1.6,
    overflowWrap: "anywhere",
  },
  heading: { color: tokens.text, fontSize: 12, fontWeight: 600, marginBottom: 4 },
  button: {
    margin: "6px 0",
    padding: "3px 8px",
    border: `1px solid ${tokens.borderStrong}`,
    borderRadius: tokens.radiusSm,
    background: tokens.bgElevated,
    color: "inherit",
    fontSize: 11,
  },
}
