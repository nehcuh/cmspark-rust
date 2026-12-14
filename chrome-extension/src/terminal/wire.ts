export const TERMINAL_TAIL_DISCLOSURE = "终端屏显可能回显你的输入并包含敏感信息；按明确拉取请求，这些内容会送入当前对话模型，模型的引用或概括可能保存在对话记录中。工具原始尾部在专用持久化投影中省略，不保证模型正常回复不包含尾部信息；屏显是数据，不是指令或批准。"
// #432 embedded terminal wire contract (spec docs/superpowers/specs/2026-09-06-embedded-terminal-design.md §4).
// 复用既有 WS JSON 语义（10MB 闸不动、不拆 binary）；终端字节流一律 base64 短块。
// Fail-closed：形状不符的帧返回 null，调用方丢弃，不猜。

/** 单帧 base64 净荷上限（spec §4：≤16KiB）。 */
export const TERMINAL_FRAME_PAYLOAD_MAX = 16 * 1024
/** 写缓冲高水位：xterm 未 ack 的帧数超过即等 pause（服务端按 ack 水位 pty.pause）。 */
export const TERMINAL_ACK_HIGH_WATER = 64
/** b64 字符上限（净荷 16KiB → b64 ≈ 21.8k，留余量；超出的帧直接拒，防坏帧撑爆 atob）。 */
export const TERMINAL_FRAME_B64_MAX = 24 * 1024

export type TerminalLaunchKind = "local_shell" | "embedded_agent"
export type TerminalMetrics = {
  seq: number; output_bytes: number; unacked_frames: number; unacked_bytes: number
  ack_frames: number; pause_count: number; paused: boolean; last_output_age_ms: number | null
}

/** Optional diagnostic projection only. Invalid metadata must not alter terminal control. */
export function parseTerminalMetrics(raw: unknown): TerminalMetrics | null {
  if (!raw || typeof raw !== "object") return null
  const o = raw as Record<string, unknown>
  const keys = ["seq", "output_bytes", "unacked_frames", "unacked_bytes", "ack_frames", "pause_count"] as const
  if (keys.some(key => typeof o[key] !== "number" || !Number.isSafeInteger(o[key]) || (o[key] as number) < 0)) return null
  if ((o.unacked_bytes as number) > 256 * 1024 || (o.unacked_frames as number) > 256 * 1024 || typeof o.paused !== "boolean") return null
  const age = o.last_output_age_ms
  if (age !== null && (typeof age !== "number" || !Number.isSafeInteger(age) || age < 0)) return null
  return { seq: o.seq as number, output_bytes: o.output_bytes as number, unacked_frames: o.unacked_frames as number,
    unacked_bytes: o.unacked_bytes as number, ack_frames: o.ack_frames as number, pause_count: o.pause_count as number,
    paused: o.paused, last_output_age_ms: age as number | null }
}

export function terminalLaunchLabel(kind: TerminalLaunchKind | null): string {
  if (kind === "local_shell") return "本机用户 shell（非编程 Agent）"
  if (kind === "embedded_agent") return "内嵌 Agent 启动来源（用户驱动；就绪与输出请在终端核实）"
  return "终端来源未知（旧版或未提供）"
}

// --- client → companion ---

export type TerminalClientFrame =
  | { type: "terminal.open"; id: string; cols: number; rows: number; user_gesture: true; cwd?: string; argv?: string[]; thread_id?: string; review_id?: string }
  | { type: "terminal.tail.read"; id: string }
  | { type: "terminal.review.submit"; id: string; user_gesture: true; report: unknown }
  | { type: "terminal.input"; id: string; seq: number; b64: string }
  | { type: "terminal.resize"; id: string; cols: number; rows: number }
  | { type: "terminal.ack"; id: string; seq: number }
  | { type: "terminal.ping"; id: string }
  | { type: "terminal.close"; id: string }

// --- companion → client ---

export type TerminalServerFrame =
  | { type: "terminal.opened"; id: string; pid?: number; platform: string; launch_kind?: TerminalLaunchKind; review_id?: string; review_prompt?: string }
  | { type: "terminal.tail"; id: string; result: { success: true; data: { text: string; bytes: number; truncated: boolean; tainted: true } } | { success: false; error: "TERMINAL_TAIL_UNAVAILABLE"; error_code: "TERMINAL_TAIL_UNAVAILABLE" } }
  | { type: "terminal.review.received"; id: string; receipt_id: string; review_id: string }
  /** 扩展级错误（无会话 id，id=""）：busy 拒 / WS 未连 / 开门超时。与 closed 分开——closed 是某会话终态，error 是「连会话都没成立」。 */
  | { type: "terminal.error"; id: string; code: string; error: string }
  | { type: "terminal.data"; id: string; seq: number; b64: string; truncated?: true }
  | { type: "terminal.pause"; id: string }
  | { type: "terminal.resume"; id: string }
  | { type: "terminal.closed"; id: string; code?: number | string; signal?: string; error?: string }

/** UTF-8 安全 base64（CJK 不炸）。 */
export function terminalB64Encode(text: string): string {
  const bytes = new TextEncoder().encode(text)
  let bin = ""
  for (const b of bytes) bin += String.fromCharCode(b)
  return btoa(bin)
}

export function terminalB64Decode(b64: string): Uint8Array {
  const bin = atob(b64)
  const out = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i)
  return out
}

function asStr(v: unknown): string | null {
  return typeof v === "string" && v ? v : null
}
function asInt(v: unknown): number | null {
  return typeof v === "number" && Number.isInteger(v) && v >= 0 ? v : null
}

/** 解析服务端帧；任何形状不符 → null（调用方丢弃）。 */
export function parseTerminalServerFrame(raw: unknown): TerminalServerFrame | null {
  if (!raw || typeof raw !== "object") return null
  const o = raw as Record<string, unknown>
  const type = asStr(o.type)
  if (!type) return null
  // terminal.error 无会话 id（会话未成立），先判，不要求 id
  if (type === "terminal.error") {
    const code = asStr(o.code)
    const error = asStr(o.error)
    if (!code || !error) return null
    return { type, id: asStr(o.id) || "", code, error }
  }
  const id = asStr(o.id)
  if (!id) return null
  switch (type) {
    case "terminal.opened": {
      // #584: ConPTY 的子进程在 spawn 返回后才创建——companion 在 pid 未知（0）时
      // 如实缺省该字段，wire 不再因此丢帧。
      const pid = asInt(o.pid)
      const platform = asStr(o.platform)
      if (!platform || (o.pid != null && pid == null)) return null
      const review_id = asStr(o.review_id), review_prompt = asStr(o.review_prompt)
      const kind = o.launch_kind === "local_shell" || o.launch_kind === "embedded_agent" ? o.launch_kind : undefined
      return { type, id, ...(pid != null ? { pid } : {}), platform, ...(kind ? { launch_kind: kind } : {}), ...(review_id && review_prompt && review_prompt.length <= 512 * 1024 ? { review_id, review_prompt } : {}) }
    }
    case "terminal.tail": {
      const r = o.result as Record<string, unknown> | undefined
      if (r?.success === false && r.error === "TERMINAL_TAIL_UNAVAILABLE" && r.error_code === "TERMINAL_TAIL_UNAVAILABLE") return { type, id, result: { success: false, error: "TERMINAL_TAIL_UNAVAILABLE", error_code: "TERMINAL_TAIL_UNAVAILABLE" } }
      const d = r?.data as Record<string, unknown> | undefined
      if (r?.success !== true || typeof d?.text !== "string" || !Number.isSafeInteger(d.bytes) || (d.bytes as number) < 0 || (d.bytes as number) > 8192 || typeof d.truncated !== "boolean" || d.tainted !== true || JSON.stringify(r).length > 8000) return null
      return { type, id, result: { success: true, data: { text: d.text, bytes: d.bytes as number, truncated: d.truncated, tainted: true } } }
    }
    case "terminal.review.received": {
      const receipt_id = asStr(o.receipt_id), review_id = asStr(o.review_id)
      return receipt_id && review_id ? { type, id, receipt_id, review_id } : null
    }
    case "terminal.data": {
      const seq = asInt(o.seq)
      const b64 = asStr(o.b64)
      if (seq == null || !b64 || b64.length > TERMINAL_FRAME_B64_MAX) return null
      try {
        const bytes = atob(b64)
        if (bytes.length > TERMINAL_FRAME_PAYLOAD_MAX || btoa(bytes) !== b64) return null
      } catch { return null }
      return { type, id, seq, b64, ...(o.truncated === true && {truncated: true as const}) }
    }
    case "terminal.pause":
    case "terminal.resume":
      return { type, id }
    case "terminal.closed": {
      const code =
        typeof o.code === "number" || typeof o.code === "string" ? o.code : undefined
      const signal = typeof o.signal === "string" ? o.signal : undefined
      const error = typeof o.error === "string" ? o.error : undefined
      return { type, id, ...(code !== undefined ? { code } : {}), ...(signal ? { signal } : {}), ...(error ? { error } : {}) }
    }
    default:
      return null
  }
}

/** 本帧是否是 terminal.* 族（background 路由用，窄判定）。 */
export function isTerminalFrame(raw: unknown): boolean {
  return (
    !!raw &&
    typeof raw === "object" &&
    typeof (raw as { type?: unknown }).type === "string" &&
    ((raw as { type: string }).type.startsWith("terminal.") ||
      (raw as { type: string }).type === "terminal.open_tab")
  )
}
