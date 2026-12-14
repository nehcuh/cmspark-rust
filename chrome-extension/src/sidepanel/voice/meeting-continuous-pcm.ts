/** Browser-only canonical streaming resampler and credit admission. No Chrome/Node API. */
export type MeetingCredit = { credit_id: number; sample_offset: number; max_frames: number }
export type MeetingBlock = { credit_id: number; sample_offset: number; frame_count: number; pcm: Uint8Array }

export function validateMeetingCredit(c: MeetingCredit): void {
  if (!Number.isSafeInteger(c.credit_id) || c.credit_id <= 0 || c.sample_offset !== (c.credit_id - 1) * 640 ||
      !Number.isSafeInteger(c.max_frames) || c.max_frames <= 0 || c.max_frames > 640) throw new Error("queue_protocol_error")
}

export class ContinuousMeetingResampler {
  private sourceIndex = -1
  private next = 0
  private previous = 0
  private rate = 0
  push(input: Float32Array, rate: number, emit: (sample: number) => boolean): void {
    if (!(rate > 0) || (this.rate && this.rate !== rate)) throw new Error("input_gap")
    this.rate = rate
    for (const current of input) {
      this.sourceIndex++
      while (this.next <= this.sourceIndex * 16000) {
        const fraction = this.next / 16000 - (this.sourceIndex - 1)
        const value = this.sourceIndex === 0 ? current : this.previous + fraction * (current - this.previous)
        this.next += rate
        if (!emit(value)) return
      }
      this.previous = current
    }
  }
}

export class MeetingPcmEncoder {
  private readonly resampler = new ContinuousMeetingResampler()
  private readonly grants = new Map<number, MeetingCredit>()
  private current: MeetingCredit | null = null
  private bytes: Uint8Array | null = null
  private frames = 0
  private lastUsed = 0
  private ended = false
  private end = 0
  // The handshake may spool one prefix before the first credit. After that,
  // a missing credit buffers at most two seconds of resampled PCM instead of
  // sealing the whole capture on the first ungranted frame.
  private prefix: Float32Array | null = null
  private head = 0
  private queued = 0
  private sealAfterDrain: string | null = null
  private backlog: Float32Array | null = null
  private backlogHead = 0
  private backlogQueued = 0
  private sealing = false
  rawFrames = 0
  constructor(private readonly block: (block: MeetingBlock) => void,
    private readonly sealed: (end: number, reason: string) => void,
    private readonly startupFull?: () => void) {
    if (startupFull) this.prefix = new Float32Array(2 * 16000)
  }

  get admittedEnd() { return this.end }
  get closed() { return this.ended }

  grant(credits: MeetingCredit[]): void {
    if (this.ended) return
    if (!Array.isArray(credits) || credits.length > 8) throw new Error("queue_protocol_error")
    for (const c of credits) {
      validateMeetingCredit(c)
      if (c.credit_id <= this.lastUsed || c.credit_id === this.current?.credit_id) continue
      const old = this.grants.get(c.credit_id)
      if (old && (old.sample_offset !== c.sample_offset || old.max_frames !== c.max_frames)) throw new Error("queue_protocol_error")
      if (!old && this.grants.size + (this.current ? 1 : 0) >= 8) throw new Error("queue_protocol_error")
      this.grants.set(c.credit_id, { ...c })
    }
    if (this.prefix && credits.length) {
      while (this.queued && (this.current || this.grants.has(this.lastUsed + 1))) {
        const sample = this.prefix[this.head]
        this.head = (this.head + 1) % this.prefix.length
        this.queued--
        this.encode(sample)
      }
      if (!this.queued) this.prefix = null
    }
    if (!this.ended) this.drainBacklog()
    if (this.sealAfterDrain && !this.queued && !this.backlogQueued) this.seal(this.sealAfterDrain)
  }

  push(input: Float32Array, rate: number): void {
    if (this.ended || this.sealAfterDrain) return
    this.rawFrames += input.length
    this.resampler.push(input, rate, value => {
      if (!this.prefix) return this.encode(value)
      if (this.queued === this.prefix.length) {
        this.sealAfterDrain = "startup_timeout"
        this.startupFull?.()
        return false
      }
      this.prefix[(this.head + this.queued) % this.prefix.length] = value
      this.queued++
      return true
    })
  }

  private encode(value: number): boolean {
    if (this.ended) return false
    if (this.end >= 172800000) { this.seal("hard_limit"); return false }
    if (!this.takeGrant()) {
      // Startup drain still refuses to invent a second spool. Steady state waits.
      if (this.prefix) { this.seal("transport_backpressure"); return false }
      return this.buffer(value)
    }
    return this.write(value)
  }

  private takeGrant(): boolean {
    if (this.current) return true
    const next = [...this.grants.values()].find(c => c.sample_offset === this.end)
    if (!next) return false
    this.grants.delete(next.credit_id); this.current = next
    this.bytes = new Uint8Array(next.max_frames * 2); this.frames = 0
    return true
  }

  private write(value: number): boolean {
    if (this.ended) return false
    const clipped = Math.max(-1, Math.min(1, Number.isFinite(value) ? value : 0))
    new DataView(this.bytes!.buffer).setInt16(this.frames * 2, Math.round(clipped < 0 ? clipped * 32768 : clipped * 32767), true)
    this.frames++; this.end++
    if (this.frames === this.current!.max_frames) this.flush()
    return true
  }

  /** Hold already-resampled frames until a credit can take a prefix. Past 2s, seal. */
  private buffer(value: number): boolean {
    if (!this.backlog) this.backlog = new Float32Array(32_000)
    if (this.backlogQueued >= this.backlog.length) {
      this.seal("transport_backpressure")
      return false
    }
    this.backlog[(this.backlogHead + this.backlogQueued) % this.backlog.length] = value
    this.backlogQueued++
    return true
  }

  private drainBacklog(): void {
    if (!this.backlog || this.ended) return
    while (this.backlogQueued && this.takeGrant()) {
      const sample = this.backlog[this.backlogHead]
      this.backlogHead = (this.backlogHead + 1) % this.backlog.length
      this.backlogQueued--
      if (!this.write(sample)) return
    }
  }

  seal(reason: string): void {
    if (this.ended) return
    // A normal Stop can race a delayed ACK. Keep its captured tail until
    // already outstanding requests free enough slots, within the controller's flush deadline.
    if (this.queued || (this.backlogQueued && reason === "user_stop")) {
      this.sealAfterDrain ??= reason
      return
    }
    if (!this.sealing) {
      this.sealing = true
      this.drainBacklog()
      this.sealing = false
      if (this.ended) return
    }
    this.ended = true
    this.flush()
    this.grants.clear()
    this.backlogQueued = 0
    this.sealed(this.end, reason)
  }

  private flush(): void {
    if (!this.current || !this.frames || !this.bytes) return
    const c = this.current, frames = this.frames
    const pcm = frames === c.max_frames ? this.bytes : this.bytes.slice(0, frames * 2)
    this.lastUsed = c.credit_id; this.current = null; this.bytes = null; this.frames = 0
    this.block({ credit_id: c.credit_id, sample_offset: c.sample_offset, frame_count: frames, pcm })
  }
}

/** Read-only summary copy for the two meeting views, independent of identity or permission. */
export function meetingSourceRangeLabel(summary: any): string {
  if (!summary || !Number.isSafeInteger(summary.committed_end) || summary.committed_end < 0) return "采集完整性未知；仅显示已保存文字"
  if (summary.sticky_incomplete) return `采集曾提前停止或取消，范围不完整；已存前缀到 ${(summary.committed_end / 16000).toFixed(1)} 秒`
  if (summary.outcome === "complete") return `已处理采集前缀到 ${(summary.committed_end / 16000).toFixed(1)} 秒；不代表整场声音均已采集`
  return `采集边界待确认；已存前缀到 ${(summary.committed_end / 16000).toFixed(1)} 秒`
}

export function meetingCaptureErrorMessage(code: string): string {
  const messages: Record<string, string> = {
    contract_unavailable: "当前连接未确认连续会议能力，请更新后重新开始",
    network_unknown: "连接中断，未确认的音频范围不能视为完整；请重连查看已存原稿",
    stale_capture: "当前会议或录制已变化，请重新开始",
    queue_protocol_error: "音频排队信息不一致，录制已停止；已存原稿保留",
    capture_busy: "另一个工作台正在采集，请返回正在录制的标签页",
    capture_cancelled: "已取消本次采集。",
    desktop_selection_failed: "未取得所选画面和声音，请检查共享来源后重新开始。",
    desktop_permission_denied: "未获共享画面、声音或麦克风权限，桌面会议录制未开始。请在系统选择器中允许共享后重新开始。",
    desktop_no_shared_audio: "所选画面没有共享声音，未开始录制。请重新选择并勾选共享声音，或在提示时显式选择「仅画面+我的麦克风」。",
    desktop_no_media: "未取得可用的画面或麦克风，桌面会议录制未开始。请检查共享来源和麦克风设备后重新开始。",
    desktop_source_lost: "桌面共享或声音来源已断开，采集已停止。",
    desktop_video_partial: "桌面录屏未完整保存。请核对已有视频和转写后生成纪要。",
    permission_denied: "麦克风访问被拒绝。请在系统和当前应用的权限设置中允许使用麦克风，再开始录制。",
    startup_timeout: "麦克风或本机转写启动超时，请检查后重新开始",
    audio_retention_unsupported: "现有会议选择了保留原始音频，连续录制暂不支持此模式；原有选择未改变",
    capture_flush_timeout: "末尾音频未按时送达，不能视为完整转写",
    cleanup_pending: "正在等待转写资源结束，暂不能开始新的录制",
    save_failed: "原稿保存未确认，录制已停止，请保留现有文字并检查存储",
    drain_timeout: "排空超过处理期限，剩余音频未完成",
  }
  return messages[code] || "本机转写未完成，已保存前缀保留；请检查转写状态后重试"
}
export function meetingCaptureStopLabel(reason: string): string {
  return ({ capacity: "积压达到上限", hard_limit: "录制达到时限", input_gap: "检测到输入断续", permission_revoked: "麦克风权限已撤销",
    startup_timeout: "识别启动超时，已停止收音，请重试", suspended: "音频采集已挂起", transport_backpressure: "音频发送积压", unload: "录制页面已关闭", user_stop: "已停止" } as Record<string, string>)[reason] || "录制已停止"
}
