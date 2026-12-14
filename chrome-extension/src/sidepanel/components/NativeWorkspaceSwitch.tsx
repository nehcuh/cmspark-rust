import { useState } from "react"
import { tokens } from "../ui/tokens"

type Props = {
  workspace?: { available?: boolean; enabled?: boolean }
  revision?: string
  busy: boolean
  request: (enabled: boolean, revision: string) => void
  refresh: () => void
}

/** An extra restriction on enrolled ACP profiles, never a desktop grant. */
export function NativeWorkspaceSwitch({workspace, revision, busy, request, refresh}: Props) {
  const [review, setReview] = useState<string | null>(null)
  const ready = !!revision && typeof workspace?.enabled === "boolean" && typeof workspace.available === "boolean"
  const available = ready && workspace?.available === true
  const enabled = available && workspace?.enabled === true
  return <div style={{display:"grid", gap:8, color:tokens.textSecondary, fontSize:12, lineHeight:1.6}}>
    <strong style={{color:tokens.text}}>工作区 · 编程接力</strong>
    <span>{!ready ? "请连接桌面端并刷新本机能力。"
      : !available ? "需要先在桌面分享可用的 ACP 连接，并在编程接力设置中启用。"
      : enabled ? "已允许申请。选择工作目录、运行和写入文件仍需在桌面分别确认。"
      : "已停用。恢复后需重新选择目录，不会重启旧会话。"}</span>
    {available && revision && (enabled && review === revision ? <>
      <span role="alert">停用会取消所有对话的工作区授权、终端共享和编程接力。已写入的文件会保留。</span>
      <div>
        <button type="button" disabled={busy} onClick={() => {
          setReview(null)
          request(false,revision)
        }}>确认停用</button>
        <button type="button" disabled={busy} onClick={() => setReview(null)}>取消</button>
      </div>
    </> : <button type="button" disabled={busy} onClick={() => {
      if (enabled) setReview(revision)
      else request(true,revision)
    }}>{enabled ? "停用工作区请求" : "申请在桌面恢复"}</button>)}
    <span>独立版仅提供 community 档，不提供企业命令、网络扫描或独立的应用安全工具。</span>
    <button type="button" disabled={busy} onClick={refresh}>刷新本机能力</button>
  </div>
}
