import type { CodingSessionEvent, CodingSessionState } from "../store/agentStore"
import { receiptOutcome } from "./drafts"

const wirePhases = ["starting", "working", "permission", "stopping", "completed", "denied", "failed", "stopped", "unknown", "ended"] as const
type Phase = typeof wirePhases[number] | "approval" | "rejected"
type Round = { id: string; question: string; phase: Phase; actions: string[] }
export type NativeTurn = {
  phase: Phase
  submissionId?: string
  stopSubmissionId?: string
  retained: boolean
  followUp: boolean
  legacyPrompt: boolean
  detached?: boolean
  rounds?: Round[]
}

// Memory only, scoped to this panel's session. Retain the exact submitted
// question, never a later edit, a host-supplied goal or desktop output.
const toolSummary = /^工具 \d{1,6} · (读取文件|编辑文件|删除文件|移动文件|搜索|执行命令|分析|访问网络|调用工具) · (待执行|已完成|失败|执行中|未授权|已允许本次读取|等待更新|结果未确认)$/
function updateRounds(event: CodingSessionEvent, phase: Phase, history: Round[] = [], sent?: string) {
  const id = event.submission_id
  if (!id || phase === "ended") return history
  const previous = history.find(row => row.id === id)
  const question = previous?.question ?? sent
  if (!question) return history
  const actions = new Map((previous?.actions ?? []).map(line => [line.split(" · ")[0],line]))
  // Tool reports are snapshots. Later states replace earlier states for the
  // same action; never copy arbitrary progress or permission target strings.
  if (typeof event.progress_tail === "string") {
    for (const line of event.progress_tail.slice(0,1500).split("\n")) {
      if (toolSummary.test(line)) actions.set(line.split(" · ")[0],line)
    }
  }
  const row = {id, question, phase, actions:[...actions.values()].slice(-16)}
  if (previous) return history.map(item => item === previous ? row : item)
  return [...history, row].slice(-24)
}

// The wire state describes the session, not the outcome of the turn. A
// retained process can have finished successfully or declined a follow-up.
export function readNativeTurn(event: CodingSessionEvent, previous?: NativeTurn, sent?: string): NativeTurn {
  const submissionId = event.submission_id || previous?.submissionId
  const wire = wirePhases.find(phase => phase === event.acp_phase)
  const phase: Phase = event.turn_outcome === "rejected" ? "rejected"
    : event.state === "offered" ? "approval"
    : wire ?? event.turn_outcome ?? (
      event.state === "confirmed" ? "approval"
        : event.state === "closed" ? event.error === "cancelled" ? "stopped" : event.error ? "failed" : "ended"
        : event.state === "running" ? "working" : previous?.phase ?? "unknown")
  const ready = (phase === "completed" || phase === "rejected") && event.state === "running"
  const oldHost = !wire && event.can_follow_up === undefined && event.process_retained === undefined
  const retained = ready && (oldHost || event.process_retained === true)
  return {
    submissionId, phase, retained, rounds:updateRounds(event,phase,previous?.rounds,sent),
    stopSubmissionId: phase === "rejected" && retained ? event.retained_submission_id : event.submission_id,
    followUp: retained && (oldHost || event.can_follow_up === true),
    legacyPrompt: oldHost && phase === "working",
  }
}

// A persisted outcome can settle this particular turn after reconnect.
// It never authorizes using the previous socket's process or stop button.
export function disconnectTurns(rows: Record<string,CodingSessionState>) {
  let result = rows
  for (const row of Object.values(rows)) {
    const turn = row.nativeTurn
    if (!turn || turn.detached || turn.legacyPrompt || row.state === "closed") continue
    if (result === rows) result = {...rows}
    result[row.sessionId] = {...row, stopPending:false,stopAccepted:false, progressTail:undefined,
      nativeTurn:{...turn,detached:true,retained:false,followUp:false,
        phase:turn.phase === "completed" || turn.phase === "rejected" ? turn.phase : "unknown"}}
  }
  return result
}

export function reconcileTurns(rows:Record<string,CodingSessionState>, threadId:string, receipts:unknown) {
  let result = rows
  for (const row of Object.values(rows)) {
    const turn = row.nativeTurn
    if (row.threadId !== threadId || !turn?.detached || !turn.submissionId || turn.phase !== "unknown") continue
    const phase = receiptOutcome(turn.submissionId,receipts)
    if (!phase) continue
    if (result === rows) result = {...rows}
    const rounds = turn.rounds?.map(item => item.id === turn.submissionId ? {...item,phase} : item)
    result[row.sessionId] = {...row,nativeTurn:{...turn,phase,rounds}}
  }
  return result
}

const titles: Record<Phase,string> = {
  approval: "等待桌面批准本次任务",
  starting: "正在启动助手",
  working: "助手正在处理",
  permission: "等你在桌面确认工具权限",
  stopping: "正在停止",
  completed: "本轮已完成",
  denied: "本次操作未获授权",
  rejected: "本次请求已拒绝",
  failed: "本轮执行失败",
  stopped: "本轮已停止",
  unknown: "本轮结果待核对",
  ended: "会话已结束",
}

export function turnView(session: CodingSessionState | null | undefined, connected = true) {
  if (!session?.nativeTurn) return null
  const turn = session.nativeTurn
  const active = ["approval","starting","working","permission","stopping"].includes(turn.phase)
  const uncertain = !connected && (active || turn.retained || session.stopPending)
  const phase: Phase = uncertain ? "unknown" : session.stopPending ? "stopping" : turn.phase
  const followUp = phase !== "stopping" && connected && turn.followUp
  const canStop = connected && !!turn.stopSubmissionId && (active || turn.retained || !!session.stopPending) && session.state !== "closed"
  const stopping = phase === "stopping"
  const end = turn.retained
  const title = uncertain || !connected && turn.detached && phase === "unknown" ? "连接已断开，请重连核对"
    : stopping && end ? "正在结束会话"
    : followUp ? titles[phase] + "，可继续追问" : titles[phase]
  const hint = uncertain ? "尚不能确认助手是否仍在运行。"
    : stopping ? (session.stopAccepted ? "桌面已受理，正在等待会话结束。" : "正在等待桌面确认停止结果。")
    : turn.detached && phase === "unknown" ? "无法确认原会话状态，请到桌面核对后再决定是否新建任务。"
    : phase === "completed" ? (turn.retained ? "助手进程已保留。请到桌面查看结果。" : "请到桌面查看结果。再次提问需新建任务。")
    : phase === "ended" ? "如需再问，请新建任务。"
    : phase === "rejected" && followUp ? "原会话仍可使用。"
    : !active ? "请到桌面核对已执行的操作和进程状态。" : ""
  // Use one current instruction in both the chip and the panel. Older hosts
  // sometimes include a second, obsolete navigation path in progress_tail.
  const progress = uncertain || stopping ? undefined
    : phase === "permission" ? "助手申请读取文件。在桌面点击「待审批」，核对文件路径并决定是否允许本次读取。"
    : phase === "approval" ? "在桌面点击「待审批」，核对任务和工作目录，再决定是否确认本次运行。"
    : session.progressTail?.trim().slice(0,1500)
  return {
    phase, title, hint, followUp, stopping, canStop,
    rounds: turn.rounds?.map(row => {
      // The live status card owns the latest result and cancellation control.
      const current = row.id === turn.submissionId && phase !== "ended"
      const unresolved = current && active && !turn.detached
      const actions = row.actions.filter(line => !current || !progress?.includes(line))
        .map(line => unresolved ? line : line.replace(/ · (执行中|待执行|已允许本次读取|等待更新)$/, " · 结果未确认"))
      return {...row, current, actions, outcome: titles[row.phase]}
    }),
    canSend: !stopping && connected && (followUp || turn.legacyPrompt),
    stopLabel: stopping ? title : end ? "结束会话" : "停止本轮",
    // Never fall back to raw handback, timeline, parameters or file paths.
    progress,
  }
}
