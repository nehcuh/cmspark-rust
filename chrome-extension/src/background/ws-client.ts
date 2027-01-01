// WebSocket client for companion communication
//
// Designed for MV3 service worker lifecycle:
// - Uses chrome.alarms for reconnection (setInterval dies on worker suspend)
// - On worker wake, checks state and reconnects if needed
// - No setInterval for pings — relies on server-side WS protocol ping/pong
//
// P0-2B uses HMAC(secret, nonce). Native pairing additionally verifies a
// role-separated server proof on every connection. The locally saved code
// selects the protocol, never the remote peer. The code is pasted by the user
// (Settings → 连接 → WS 配对密钥) and stored in chrome.storage.local. "connected"
// means AUTHENTICATED — onStateChange("connected") fires only after auth.ok, so
// every existing send site (config.get on connect, tab.navigated push, log.event)
// is automatically gated behind auth. While not yet paired, we stop reconnecting
// (no storm) until a secret is provided.

import { ACP_DRAFT_BINDING } from "../shared/acp-draft-binding"

export const EXT_V2_CAPS = [
  "receipt_v2",
  "activate_link_v2",
  "param_nav_v2",
  "focused_enter_v2",
  "partial_snapshot_v2",
  "single_tab_auth_v2",
  "action_class_v2",
  "cruise_scope_v1",
  "desktop_confirm_v2",
] as const

export type ExtV2Cap = (typeof EXT_V2_CAPS)[number]
export type ProtocolMode = "pending" | "v1_only" | "v2_incomplete" | "v2"
export type PairingFailureReason =
  | "busy"
  | "invalid_code"
  | "unreachable"
  | "handshake_rejected"
  | "storage_read_error"
  | "storage_error"

export const reconnectDesktop = "请打开桌面端。连接已开启时会自动恢复，未开启时点「重连扩展」。无需重新粘贴。"
export const replaceExtension = "重装扩展或换浏览器后，在桌面端点「配对新扩展」（旧版叫「更换扩展」）。旧版没有此项时，请先更新桌面端。"

export function pairingFailureMessage(reason?: PairingFailureReason | string): string {
  switch (reason) {
    case "unreachable":
      return "暂时未能连接。请打开桌面端，首次配对请点「配对并复制」，已配对请点「重连扩展」，无需重新粘贴。" + replaceExtension
    case "handshake_rejected":
      return "未通过验证，扩展保留了原配对信息。请从桌面端重新复制有效配对码。" + replaceExtension
    case "storage_read_error":
      return "读取扩展本地存储失败，未更改现有配对。请重试。"
    case "storage_error":
      return "桌面端验证已通过，但扩展本地存储写入失败，扩展仍保留原配对信息。请在桌面端复制最新配对码后重试。"
    case "busy":
      return "当前正在处理配对或重连，请稍候再试。"
    case "invalid_code":
      return "配对码不完整，请从本机桌面端重新复制。"
    default:
      return "配对未更改。请从桌面端「设置 → 浏览器扩展」重新复制配对码，再粘贴一次。"
  }
}

type ConnectionState = "connected" | "connecting" | "disconnected"

interface WSClientOptions {
  url: string
  onMessage: (msg: any) => void
  onStateChange: (state: ConnectionState) => void
  /** Socket-owned channels must end even when badge updates are intentionally silent. */
  onConnectionLost?: () => void
}

const WS_SECRET_KEY = "wsSharedSecret"
const NATIVE_CODE = /^cmspark-rust-v1\.[a-f0-9]{64}(?:\.([1-9][0-9]{3,4}))?$/

function nativePort(code: string): number | null {
  const match = NATIVE_CODE.exec(code)
  const port = Number(match?.[1] ?? 23401)
  return match?.[0] === code && port >= 1024 && port <= 65535 ? port : null
}

function matchesProof(expected: string, actual: unknown): boolean {
  if (typeof actual !== "string" || actual.length !== expected.length) return false
  let difference = 0
  for (let i = 0; i < expected.length; i++) difference |= expected.charCodeAt(i) ^ actual.charCodeAt(i)
  return difference === 0
}

/** HMAC-SHA256(secret, message) → hex, via Web Crypto. Matches the companion's
 *  crypto.createHmac("sha256", secret).update(nonce): both use the UTF-8 bytes of
 *  the hex secret as the key and the UTF-8 bytes of the nonce as the message. */
async function hmacSha256Hex(secret: string, message: string): Promise<string> {
  const enc = new TextEncoder()
  const key = await crypto.subtle.importKey(
    "raw",
    enc.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  )
  const sig = await crypto.subtle.sign("HMAC", key, enc.encode(message))
  return Array.from(new Uint8Array(sig))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("")
}

type NativeReceipt = { transcript: string; proof: string }
type Auth = { fileUploadParts: boolean; chatContextControls: boolean; browserTaskWindows:boolean; browserHandoff:boolean; native: boolean; receipt?: NativeReceipt }
const HANDSHAKE_MS = 8000
const legacyCode = (s: string) => s.length === 64 && /^[a-f0-9]+$/.test(s)

/** Validate the complete value without opening a socket or remembering it. */
export function pairingCodeKind(code: string): "native" | "legacy" | null {
  return nativePort(code) ? "native" : legacyCode(code) ? "legacy" : null
}

/** Both reconnects and Settings use the very same handshake. The provisional
 *  socket never receives application handlers or a queue of outgoing frames. */
function authenticate(socket: WebSocket, url: string, load: () => Promise<string | null>,
  current: () => boolean, ready: (auth: Auth) => void, onChallenge?: () => void) {
  let receipt: NativeReceipt | undefined
  let enrollment: { expected: string; proof: string } | undefined
  let challenged = false
  let expected: string | null | undefined
  const live = () => current() && socket.readyState === WebSocket.OPEN
  const reject = () => { if (live()) socket.close() }

  async function answer(nonce: unknown, native: unknown) {
    const secret = await load()
    if (!live()) return
    if (!secret || typeof nonce !== "string" || nonce.length !== 32 || !/^[0-9a-f]+$/.test(nonce)) return reject()
    const port = nativePort(secret)
    if (port ? native !== 1 || url !== "ws://127.0.0.1:" + port : native !== undefined || !legacyCode(secret)) return reject()
    const clientNonce = port ? crypto.randomUUID().replaceAll("-", "") : ""
    const transcript = (role: string) => ["CMspark/ws/v1", role, port, chrome.runtime.id, nonce, clientNonce].join("|")
    const [proof, desktop, enroll, confirm] = await Promise.all([
      hmacSha256Hex(secret, port ? transcript("extension") : nonce),
      port ? hmacSha256Hex(secret, transcript("desktop")) : null,
      port ? hmacSha256Hex(secret, transcript("enroll")) : null,
      port ? hmacSha256Hex(secret, transcript("confirm")) : null,
    ])
    if (!live()) return
    if (enroll && confirm) enrollment = { expected: enroll, proof: confirm }
    if (desktop) receipt = { transcript: transcript("desktop"), proof: desktop }
    expected = desktop
    socket.send(JSON.stringify({ type: "auth.handshake", proof, protocol_version: 1,
      ...(port && { native_auth: 1, client_nonce: clientNonce }) }))
  }

  socket.onmessage = event => {
    if (!live()) return
    if (typeof event.data !== "string" || event.data.length > 16_384) return reject()
    let msg
    try { msg = JSON.parse(event.data) } catch { return reject() }
    if (msg?.type === "auth.challenge" && !challenged) {
      challenged = true
      onChallenge?.()
      void answer(msg.nonce, msg.native_auth).catch(reject)
      return
    }
    if (msg?.type === "auth.enroll") {
      if (msg.native_auth !== 1 || !enrollment || !matchesProof(enrollment.expected, msg.proof)) return reject()
      const proof = enrollment.proof
      enrollment = undefined
      socket.send(JSON.stringify({ type: "auth.confirm", proof }))
      return
    }
    if (msg?.type !== "auth.ok" || expected === undefined || (expected !== null
      ? msg.native_auth !== 1 || !matchesProof(expected, msg.proof)
      : msg.native_auth !== undefined)) return reject()
    // Legacy Companion can omit the version. Newer peers negotiate v1.
    const version = msg.negotiated_protocol_version ?? msg.protocol_version
    if (version != null && version !== 1) return reject()
    ready({ fileUploadParts: msg.file_upload_parts === 1, chatContextControls: msg.chat_context_controls === 1,
      browserTaskWindows: msg.browser_task_windows === 1, browserHandoff:msg.browser_handoff === 1,
      native: expected !== null, receipt })
  }
}

export class WSClient {
  private readonly defaultUrl: string
  private url: string
  private pairingChange = 0
  private changing = false
  private pairing = false
  private storageUnavailable = false
  private handshakeStarted = 0
  private ws: WebSocket | null = null
  private state: ConnectionState = "disconnected"
  private reconnectAttempts = 0
  private onMessage: (msg: any) => void
  private onStateChange: (state: ConnectionState) => void
  private onConnectionLost?: () => void

  /** Authenticated = companion accepted our handshake. App sends are gated on this. */
  private authenticated = false
  private fileUploadParts = false
  private chatContextControls = false
  private browserTaskWindows = false
  private browserHandoff = false
  private receipt?: NativeReceipt
  private native = false
  private meetingAuth: object = {}
  private meetingFile: { nonce: string; current: () => boolean } | null = null
  private dictationPermit: { nonce: string; session: string; current: () => boolean } | null = null
  private asrTarget: { identity: string; current: () => boolean; live?: boolean; request?: string; token?: string } | null = null
  private meetingObserved: { socket: WebSocket; gen: number; auth: object } | null = null
  private meetingPing: { socket: WebSocket; gen: number; auth: object; id: string } | null = null
  private meetingOwner: { captureId: string; socket: WebSocket; gen: number; auth: object } | null = null
  private meetingBegin: { id: unknown; captureId: string; socket: WebSocket; gen: number; auth: object } | null = null
  /** Messages sent before auth.ok; flushed once authenticated. */
  private pending: object[] = []
  /** No secret stored yet (first run, not paired). Suppress reconnect storm. */
  private unpaired = false
  /** Socket generation (#290): bumped on every connect(). Handlers capture the
   *  generation of their socket and ignore events once it has advanced, so an
   *  orphan socket's late onclose/onmessage can never tear down or answer on
   *  behalf of the current connection. */
  private generation = 0
  private protocolMode: ProtocolMode = "pending"
  private confirmEach = false
  private negotiatedCaps = new Set<string>()
  private capProbe: { socket: WebSocket; gen: number; id: string } | null = null
  private cockpitIdle: { socket: WebSocket; gen: number; id: string; settled: boolean;
    resolve: (value: { state: "IDLE" | "BUSY" | "UNKNOWN"; isCurrent(): boolean }) => void } | null = null

  private resetCapabilities(): void {
    this.confirmEach = false
    this.capProbe = null
    this.protocolMode = "pending"
    this.negotiatedCaps.clear()
  }

  /** Current v1/v2 capability negotiation mode (reset on disconnect/reconnect/SW restart). */
  getProtocolMode(): ProtocolMode {
    return this.authenticated ? this.protocolMode : "pending"
  }

  /** Fail-closed v2 gate (`docs/ROADMAP.md §3.4(1)`): requires BOTH `receipt_v2` and `cap`. */
  supportsV2Capability(cap: ExtV2Cap | string): boolean {
    return (
      this.authenticated &&
      this.protocolMode === "v2" &&
      this.negotiatedCaps.has("receipt_v2") &&
      this.negotiatedCaps.has(cap)
    )
  }

  getNegotiatedCapabilities(): string[] {
    return this.authenticated ? Array.from(this.negotiatedCaps) : []
  }

  invalidateCockpitIdle(): void {
    const pending = this.cockpitIdle; this.cockpitIdle = null
    if (pending && !pending.settled) { pending.settled = true; pending.resolve({ state: "UNKNOWN", isCurrent: () => false }) }
  }

  requestCockpitIdle(): Promise<{ state: "IDLE" | "BUSY" | "UNKNOWN"; isCurrent(): boolean }> {
    const socket = this.ws, gen = this.generation
    if (!this.authenticated || socket?.readyState !== WebSocket.OPEN || this.cockpitIdle) return Promise.resolve({ state: "UNKNOWN", isCurrent: () => false })
    return new Promise(resolve => {
      const probe = { socket, gen, id: crypto.randomUUID(), settled: false, resolve }
      this.cockpitIdle = probe
      try { socket.send(JSON.stringify({ type: "cockpit.idle.get", id: probe.id })) }
      catch { this.invalidateCockpitIdle() }
    })
  }


  private readonly ALARM_NAME = "cmspark-ws-reconnect"
  private readonly MAX_RECONNECT_DELAY = 30000

  constructor(opts: WSClientOptions) {
    this.defaultUrl = this.url = opts.url
    this.onMessage = opts.onMessage
    this.onStateChange = opts.onStateChange
    this.onConnectionLost = opts.onConnectionLost
  }

  /** On service-worker wake, select only an explicit loopback port from the saved code. */
  async connectStored() {
    if (this.pairing) return
    const change = ++this.pairingChange
    this.changing = true
    if (this.ws) {
      this.discardSocket()
      this.setState("disconnected")
    }
    const code = await this.loadSecret()
    if (this.pairingChange !== change) return
    this.storageUnavailable = code === undefined
    if (this.storageUnavailable) this.scheduleReconnect()
    this.applyPairing(code ?? null)
  }

  private applyPairing(code: string | null) {
    const port = nativePort(code ?? "")
    this.changing = false
    this.unpaired = !code || (!port && !legacyCode(code))
    if (this.unpaired) {
      this.setState("disconnected")
      return
    }
    this.url = port ? "ws://127.0.0.1:" + port : this.defaultUrl
    this.reconnectAttempts = 0
    this.connect()
  }

  connect(silent = false) {
    if (this.changing || this.unpaired) return
    // If still open or connecting, skip
    if (this.ws?.readyState === WebSocket.CONNECTING || this.ws?.readyState === WebSocket.OPEN) {
      return
    }

    this.setState("connecting", silent)
    this.invalidateMeetingPcm()

    try {
      this.ws = new WebSocket(this.url)
    } catch {
      this.setState("disconnected", silent)
      this.scheduleReconnect()
      return
    }

    this.attach(this.ws)
  }

  private attach(socket: WebSocket, verified?: Auth) {
    const gen = ++this.generation
    this.handshakeStarted = Date.now()
    // Stale-event guard: after any reconnect, events from the previous socket
    // (queued while the worker was suspended) must be ignored (#290).
    const stale = () => gen !== this.generation || this.ws !== socket

    const receive = (event: MessageEvent) => {
      if (stale() || !this.authenticated) return
      let msg
      try { msg = JSON.parse(event.data) } catch { return }
      if (typeof msg?.type !== "string") return
      if (msg.type.startsWith("auth.")) {
        this.authenticated = false
        this.resetCapabilities()
        this.invalidateCockpitIdle()
        this.invalidateMeetingPcm()
        socket.close()
        return
      }
      // Phase 1B v1-compatible bidirectional capability negotiation (`docs/ROADMAP.md §3.4(1)`):
      // Converge to `v1_only` ONLY on exact correlated old-host error frame
      // `{type:"error", id: probe.id, request_type:"client.capabilities", data:{error_code:"unsupported_request"}}`
      // on the active socket + generation.
      if (this.capProbe && this.capProbe.socket === socket && this.capProbe.gen === gen && msg.id === this.capProbe.id) {
        if (
          msg.type === "error" &&
          msg.request_type === "client.capabilities" &&
          msg.data?.error_code === "unsupported_request"
        ) {
          this.capProbe = null
          this.protocolMode = "v1_only"
          this.negotiatedCaps.clear()
          return
        }
        if (msg.type === "client.capabilities.ok" && Array.isArray(msg.negotiated)) {
          this.capProbe = null
          const known = new Set<string>(EXT_V2_CAPS)
          this.negotiatedCaps.clear()
          for (const cap of msg.negotiated) {
            if (typeof cap === "string" && known.has(cap)) this.negotiatedCaps.add(cap)
          }
          // Per §3.4(1), reserve `"v1_only"` exclusively for the exact correlated legacy
          // `unsupported_request` response; incomplete `client.capabilities.ok` without
          // `receipt_v2` stays fail-closed as `"v2_incomplete"`.
          this.protocolMode = this.negotiatedCaps.has("receipt_v2") ? "v2" : "v2_incomplete"
          if (this.supportsV2Cruise()) {
            this.send({ type: "native.cruise.get", id: "cap-cruise-" + crypto.randomUUID() })
          }
          return
        }
      }
      if (!this.native) {
        if (msg.type.startsWith("native.cruise.") || (msg.type === "error" && msg.family === "native.cruise")) return
        if ((msg.type === "config.updated" || msg.type === "config.conflict") && msg.config && typeof msg.config === "object") {
          delete msg.config.native_cruise
        }
      } else if (!this.supportsV2Cruise()) {
        // Never allow an unnegotiated or v1 host to advertise ActionClass v2 cruise guarantees.
        if (msg.type === "native.cruise.status") {
          msg.action_class_v2 = false
          delete msg.grant_version
          delete msg.confirm_each_v1
          delete msg.pending_each
        }
        if ((msg.type === "config.updated" || msg.type === "config.conflict") && msg.config?.native_cruise && typeof msg.config.native_cruise === "object") {
          msg.config.native_cruise.action_class_v2 = false
          delete msg.config.native_cruise.grant_version
          delete msg.config.native_cruise.confirm_each_v1
          delete msg.config.native_cruise.pending_each
        }
      }
      if (!this.supportsV2Capability("cruise_scope_v1")) {
        if (msg.type === "native.cruise.status") delete msg.cruise_scope_v1
        if (msg.config?.native_cruise && typeof msg.config.native_cruise === "object") delete msg.config.native_cruise.cruise_scope_v1
      }
      const cruiseStatus = msg.type === "native.cruise.status" ? msg :
        (msg.type === "config.updated" || msg.type === "config.conflict") ? msg.config?.native_cruise : undefined
      if (cruiseStatus) this.confirmEach = this.supportsV2Cruise() && cruiseStatus.confirm_each_v1 === true
      if (msg.type === "security.confirmation.request" || msg.type === "security.confirmation.resolved" ||
          msg.type === "security.confirmation.expired" || msg.type === "computer.task.event") this.invalidateCockpitIdle()
      if (msg.type === "error" && this.cockpitIdle?.id === msg.id) this.invalidateCockpitIdle()
      if (msg.type === "cockpit.idle.result") {
        const probe = this.cockpitIdle
        if (!probe || probe.id !== msg.id || probe.settled) return
        let state: "IDLE" | "BUSY" | "UNKNOWN" = "UNKNOWN"
        try {
          const d = Object.getOwnPropertyDescriptors(msg)
          if (Object.keys(d).sort().join() === "id,state,type" && Object.values(d).every(v => "value" in v) &&
              ["IDLE", "BUSY", "UNKNOWN"].includes(d.state.value)) state = d.state.value
        } catch { /* Unknown DTO never closes. */ }
        probe.settled = true
        probe.resolve({ state, isCurrent: () => state === "IDLE" && this.cockpitIdle === probe && this.ws === probe.socket && this.generation === probe.gen && this.authenticated && probe.socket.readyState === WebSocket.OPEN })
        return
      }
      if (msg.type === "meeting.asr.state" && msg.state?.desktop_file === true) {
        const nonce = msg.state.desktop_file_nonce
        this.meetingFile = typeof nonce === "string" && /^[a-f0-9-]{36}$/.test(nonce)
          ? { nonce, current: this.desktopBrowserConnectionCurrent() } : null
      }
      if (this.native && msg.type === "meeting.asr.state") {
        const identity = msg.state?.configIdentity
        if (msg.state?.desktop_remote !== true || typeof identity !== "string" || !/^[a-f0-9]{64}$/.test(identity)) {
          this.asrTarget = null
        } else if (this.asrTarget?.identity !== identity) {
          this.asrTarget = { identity, current: this.desktopBrowserConnectionCurrent() }
        }
        if (this.asrTarget) this.asrTarget.live = msg.state?.desktop_live === true && msg.state?.ready === true
      }
      if (msg.type === "meeting.asr.authorized" && this.asrTarget?.request && this.asrTarget.request === msg.id &&
          typeof msg.token === "string" && /^[a-f0-9-]{36}$/.test(msg.token)) {
        this.asrTarget.token = msg.token
        delete this.asrTarget.request
      }
      if (msg.type === "voice.model.state" && msg.models?.[msg.localModelId]?.status === "absent") this.meetingFile = null
      if (msg.type === "voice.model.state") {
        const nonce = msg.desktop_voice_nonce, session = msg.desktopVoice?.session
        delete msg.desktop_voice_nonce
        this.dictationPermit = this.native && typeof nonce === "string" && /^[a-f0-9-]{36}$/.test(nonce) &&
          typeof session === "string" && /^v-[a-f0-9]{32}-[a-f0-9]{32}$/.test(session)
          ? { nonce, session, current: this.desktopBrowserConnectionCurrent() } : null
      }
      if (msg.type === "system.pong" && this.meetingPing && this.meetingPing.id === msg.id) {
        const probe = this.meetingPing
        this.meetingPing = null
        if (probe.socket === socket && probe.gen === gen && probe.auth === this.meetingAuth && msg.meeting_pcm_contract === 1) {
          this.meetingObserved = { socket, gen, auth: this.meetingAuth }
        } else this.meetingObserved = null
      }
      if (this.meetingBegin && this.meetingBegin.id === msg.id) {
        const begin = this.meetingBegin; this.meetingBegin = null
        if (msg.type === "meeting.started" && msg.continuous_capture?.capture_id === begin.captureId &&
            begin.socket === socket && begin.gen === gen && begin.auth === this.meetingAuth) {
          this.meetingOwner = { captureId: begin.captureId, socket, gen, auth: this.meetingAuth }
        }
      }
      if (this.meetingBegin && msg.type === "meeting.capture.status" &&
          msg.capture_id === this.meetingBegin.captureId && ["finished", "failed"].includes(msg.phase)) this.meetingBegin = null
      try {
        this.onMessage(msg)
      } catch {
        // App handler must never break the WS loop.
      }
    }

    socket.onclose = () => {
      if (stale()) return
      const wasConnected = this.state === "connected"
      this.discardSocket(false)
      this.setState("disconnected", !wasConnected)
      // If unpaired (no secret), don't storm reconnect — wait for setSecret().
      if (!this.unpaired) {
        this.scheduleReconnect()
      }
    }

    socket.onerror = () => {
      if (stale()) return
      this.resetCapabilities()
      this.invalidateCockpitIdle()
      this.invalidateMeetingPcm()
      // onclose will fire after this
    }

    const activate = (auth: Auth) => {
      this.resetCapabilities()
      this.invalidateCockpitIdle()
      this.invalidateMeetingPcm()
      this.authenticated = true
      this.fileUploadParts = auth.fileUploadParts
      this.chatContextControls = auth.chatContextControls
      this.browserTaskWindows = auth.browserTaskWindows
      this.browserHandoff = auth.browserHandoff
      this.native = auth.native
      this.receipt = auth.receipt
      this.reconnectAttempts = 0
      this.clearReconnectAlarm()
      socket.onmessage = receive
      if (auth.native) {
        const probeId = `cap-${crypto.randomUUID()}`
        this.capProbe = { socket, gen, id: probeId }
        try {
          socket.send(JSON.stringify({ type: "client.capabilities", id: probeId, caps: [...EXT_V2_CAPS] }))
        } catch {
          this.resetCapabilities()
        }
      } else {
        this.protocolMode = "v1_only"
      }
      this.setState("connected")
      this.flushPending()
    }
    if (verified) activate(verified)
    else authenticate(socket, this.url, async () => {
      const secret = await this.loadSecret()
      if (secret === null && !stale()) this.unpaired = true
      // A concurrent storage change must never redirect a legacy proof to
      // a formerly paired native port. Native proofs also bind the port.
      if (!secret || (legacyCode(secret) && this.url !== this.defaultUrl)) return null
      return secret
    }, () => !stale(), activate)
  }

  /** null means absent. undefined means temporary storage failure. */
  private loadSecret(): Promise<string | null | undefined> {
    return new Promise((resolve) => {
      try {
        chrome.storage.local.get([WS_SECRET_KEY], (result) => {
          if (chrome.runtime?.lastError || !result) { resolve(undefined); return }
          const s = result[WS_SECRET_KEY]
          resolve(typeof s === "string" && s ? s : null)
        })
      } catch {
        resolve(undefined)
      }
    })
  }

  /** Verify first. Failed pairing (including a failed storage write) must not
   *  replace a working connection or its saved credentials. One writer at a time. */
  setSecret(secret: string, saved?: (ok: boolean, reason?: PairingFailureReason) => void) {
    const port = nativePort(secret)
    if (this.pairing || this.changing) {
      saved?.(false, "busy")
      return
    }
    if (!port && !legacyCode(secret)) {
      saved?.(false, "invalid_code")
      return
    }
    const url = port ? "ws://127.0.0.1:" + port : this.defaultUrl
    const receipt = this.receipt
    const current = this.desktopBrowserConnectionCurrent()
    if (port && this.url === url && receipt && current()) {
      // Repeating a paste must not create a temporary second panel, revoke
      // approvals or interrupt a recording. Match the already verified socket
      // and the remembered credential without retaining a plaintext copy.
      this.pairing = true
      void Promise.all([hmacSha256Hex(secret, receipt.transcript), this.loadSecret()]).then(([proof, stored]) => {
        this.pairing = false
        if (!current() || this.changing || this.receipt !== receipt) return saved?.(false, "busy")
        if (matchesProof(receipt.proof, proof)) {
          if (stored === secret) return saved?.(true)
          if (stored === undefined) return saved?.(false, "storage_read_error")
          // Live proof matched, but local storage lacks this exact secret (e.g. absent/stale).
          // Re-probe and commit cleanly rather than reporting a bogus handshake rejection.
          this.probePairing(url, secret, saved)
          return
        }
        this.probePairing(url, secret, saved)
      }, () => { this.pairing = false; saved?.(false, "handshake_rejected") })
      return
    }
    this.probePairing(url, secret, saved)
  }

  private probePairing(url: string, secret: string, saved?: (ok: boolean, reason?: PairingFailureReason) => void) {
    let socket: WebSocket
    try { socket = new WebSocket(url) } catch { saved?.(false, "unreachable"); return }
    this.pairing = true
    let waiting = true
    let opened = false
    let challenged = false
    const fail = (explicitReason?: PairingFailureReason) => {
      if (!waiting) return
      waiting = false
      this.pairing = false
      clearTimeout(timer)
      const reason: PairingFailureReason =
        explicitReason ?? (opened || challenged ? "handshake_rejected" : "unreachable")
      try { socket.close() } catch { /* closed */ }
      saved?.(false, reason)
    }
    const timer = setTimeout(() => fail(), HANDSHAKE_MS)
    socket.onopen = () => { opened = true }
    socket.onclose = () => fail()
    socket.onerror = () => fail()
    authenticate(socket, url, async () => secret, () => waiting, auth => {
      // A verified desktop can send its initial snapshot immediately. Never
      // broadcast it while another desktop still owns the application state.
      const queue: MessageEvent[] = []
      let bytes = 0
      socket.onmessage = event => {
        if (typeof event.data !== "string" || queue.length >= 32 || (bytes += event.data.length) > 1_048_576) socket.close()
        else queue.push(event)
      }
      clearTimeout(timer)
      socket.onopen = socket.onclose = socket.onerror = null
      const commit = () => {
        if (chrome.runtime?.lastError) return fail("storage_error")
        waiting = false
        this.changing = true
        this.discardSocket()
        this.setState("disconnected")
        this.url = url
        this.storageUnavailable = false
        this.changing = this.unpaired = this.pairing = false
        if (socket.readyState === WebSocket.OPEN) {
          this.ws = socket
          this.attach(socket, auth)
          for (const event of queue) {
            if (this.ws !== socket) break
            socket.onmessage?.(event)
          }
        } else this.connect()
        saved?.(true)
      }
      // Rotate only on successful pairing. Socket reconnects never reach
      // this write and therefore never invalidate drafts or receipts.
      try { chrome.storage.local.set({ [WS_SECRET_KEY]: secret, [ACP_DRAFT_BINDING]: crypto.randomUUID() }, commit) }
      catch { fail("storage_error") }
    }, () => { challenged = true })
  }

  /** Only public connection metadata goes back to Settings. */
  async pairingStatus() {
    const code = await this.loadSecret()
    if (code === undefined) return { unavailable: true }
    const port = nativePort(code ?? "")
    if (port) return { paired: true, desktop: "rust", port }
    return code && legacyCode(code) ? { paired: true, desktop: "legacy" } : { paired: false }
  }

  private flushPending() {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return
    while (this.pending.length > 0) {
      const data = this.pending.shift()!
      try { this.ws.send(JSON.stringify(data)) } catch { /* */ }
    }
  }

  send(data: object): boolean {
    if (Object.hasOwn(data,"browser_task_window") && !this.supportsTaskWindows()) return false
    if (Object.hasOwn(data,"browser_handoff") && !this.supportsTaskHandoff()) return false
    if ((data as any)?.queue_contract !== undefined) return this.sendMeetingPcm(data)
    if ((data as { chat_context?: unknown }).chat_context !== undefined && !this.supportsChatContext()) return false
    const type = (data as { type?: unknown }).type
    if ((type === "native.cruise.ask_each" || Object.hasOwn(data,"native_text_only")) && !this.supportsConfirmEach()) return false
    // Do not buffer authorization across pairing, socket replacement or a
    // switch back to the legacy companion, even during frame preparation.
    const cruise = typeof type === "string" && type.startsWith("native.cruise.")
    const brief = typeof type === "string" && type.startsWith("brief.")
    const acpAction = typeof type === "string" && type.startsWith("acp.") && type !== "acp.list"
    if (cruise || brief || acpAction || type === "security.confirmation.response") {
      if ((type === "acp.ui_start" || type === "acp.session.prompt" || type === "acp.session.followup") &&
          Object.hasOwn(data,"submission_id") !== this.isNativeDesktop()) return false
      if (((cruise || brief) && !this.isNativeDesktop()) || !this.ws) return false
      if (type === "native.cruise.set" && (data as { tier?: unknown }).tier !== "off" && !this.supportsV2Cruise()) {
        return false
      }
      if (type === "native.cruise.set" && Object.hasOwn(data, "scope") && !this.supportsV2Capability("cruise_scope_v1")) return false
      const current = this.desktopBrowserConnectionCurrent()
      const wire = JSON.stringify(data)
      if (!current()) return false
      try { this.ws.send(wire); return true } catch { return false }
    }
    // Legacy programmatic hints have no receipt ID (#660). The side panel
    // always supplies one. Never buffer a current UI operation or approval.
    const legacyHint = type === "board.add_hint" && !("id" in data) && !("require_connected" in data)
    if (!legacyHint && typeof type === "string" &&
        (/^(apps|computer|pack|history|fleet|worker|board|workspace|project_directory)\./.test(type) ||
         type.startsWith("terminal.review.") ||
         (type === "skill.import" && String((data as {id?: unknown}).id).startsWith("skill-save:")) ||
         (type === "knowledge.preview" && (data as {user_gesture?: unknown}).user_gesture === true) ||
         ["config.test","settings.test","config.testVision","llm.oneshot","skill.craft","knowledge.suggest","knowledge.folder_suggest","knowledge.graph",
          "knowledge.import_directory","knowledge.import_local_file","skill.import-path","skill.import-folder",
          "settings.assistant.propose","settings.assistant.apply",
          "thread.export_obsidian","obsidian.pick_vault_folder","obsidian.refresh_profile","obsidian.forget","obsidian.status"].includes(type)) &&
        !["apps.list","computer.get_state","pack.list","pack.expert_panel","pack.distill_status","fleet.status"].includes(type) &&
        (!this.authenticated || this.ws?.readyState !== WebSocket.OPEN)) return false
    const sid = (data as { sessionId?: unknown }).sessionId
    // Never allow a new socket (including a legacy Companion) to receive the
    // previous recipient's bearer or file. Scope both stages to observed state.
    if (typeof type === "string" && type.startsWith("meeting.asr.") && type !== "meeting.asr.get" &&
        (this.native || (data as any).desktop_remote === true)) {
      const target = this.asrTarget
      if (!target || !this.isNativeDesktop() || !target.current()) return false
      const { desktop_remote, ...frame } = data as Record<string,unknown>
      if (desktop_remote !== true || typeof frame.id !== "string") return false
      switch (type) {
        case "meeting.asr.set":
          if (frame.expected_identity !== target.identity) return false
          break
        case "meeting.asr.authorize":
          if (frame.config_identity !== target.identity || target.token) return false
          break
        case "meeting.asr.segment":
        case "meeting.asr.cancel":
          if (!target.token || frame.token !== target.token) return false
          break
        default: return false
      }
      const wire = JSON.stringify(frame)
      if (target !== this.asrTarget || !target.current() || !this.ws) return false
      if (type === "meeting.asr.authorize") target.request = frame.id
      try { this.ws.send(wire); return true } catch { this.asrTarget = null; return false }
    }
    const file = typeof type === "string" && type.startsWith("voice.stt.") && typeof sid === "string" && sid.startsWith("mtg-imp-")
    if (typeof type === "string" && type.startsWith("voice.") && !["voice.model.get_state", "voice.system.state"].includes(type)
        && (!this.authenticated || this.ws?.readyState !== WebSocket.OPEN)) return false
    const desktopSession = typeof sid === "string" && /^v-[a-f0-9]{32}-[a-f0-9]{32}(?:-|$)/.test(sid)
    if ((this.native || desktopSession) && !file && typeof type === "string" &&
        (type.startsWith("voice.stt.") || type.startsWith("voice.refine.") || type === "voice.dictation.hold_state")) {
      const grant = this.dictationPermit
      if (!this.native || !grant || typeof sid !== "string" || (sid !== grant.session && !sid.startsWith(grant.session + "-s"))) return false
      const wire = JSON.stringify({ ...data, desktop_voice_nonce: grant.nonce })
      if (grant !== this.dictationPermit || !grant.current() || !this.ws) return false
      try { this.ws.send(wire); return true } catch { this.dictationPermit = null; return false }
    }
    // Private file chunks and edits must never survive a handshake. A
    // replacement socket cannot inherit even an unexpired file approval.
    if (file && sid.startsWith("mtg-imp-native-")) {
      const permit = this.meetingFile
      const wire = JSON.stringify(data)
      if (!permit || permit !== this.meetingFile || !permit.current() || !this.ws || !sid.endsWith("-" + permit.nonce)) return false
      try { this.ws.send(wire); return true } catch { this.meetingFile = null; return false }
    }
    if ((file || type === "browser.tab.authorize" || (typeof type === "string" && type.startsWith("meeting.") && !["meeting.get", "meeting.list"].includes(type))) &&
        (!this.authenticated || this.ws?.readyState !== WebSocket.OPEN)) return false
    // Not paired yet — don't open a connection just to have it rejected; the
    // WSClient stays parked until setSecret() supplies a secret.
    if (this.unpaired) return false
    // Authenticated + open → send now.
    if (this.authenticated && this.ws?.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(data))
      return true
    }
    // Open but still handshaking → queue until auth.ok (sending pre-auth makes the
    // companion terminate the connection).
    if (this.ws && this.ws.readyState === WebSocket.OPEN && !this.authenticated) {
      if (this.pending.length >= 64) return false
      this.pending.push(data)
      return true
    }
    // Not open → trigger reconnect.
    if (this.ws && this.ws.readyState !== WebSocket.CONNECTING) {
      this.discardSocket()
      this.setState("disconnected")
      this.connect()
    }
    return false
  }

  isNativeDesktop(): boolean {
    return this.authenticated && this.native && this.ws?.readyState === WebSocket.OPEN
  }

  /** Cruise upgrades require BOTH negotiated `receipt_v2` and `action_class_v2` (`docs/ROADMAP.md §§3.3C, 3.4(1)`). */
  supportsV2Cruise(): boolean {
    return this.isNativeDesktop() && this.supportsV2Capability("action_class_v2")
  }

  supportsConfirmEach(): boolean {
    return this.supportsV2Cruise() && this.confirmEach
  }

  supportsChatContext() {
    return this.authenticated && this.chatContextControls && this.ws?.readyState === WebSocket.OPEN
  }

  supportsTaskWindows() { return this.isNativeDesktop() && this.browserTaskWindows }
  supportsTaskHandoff() { return this.supportsTaskWindows() && this.browserHandoff }

  supportsFileUploadParts(): boolean {
    return this.authenticated && this.fileUploadParts && this.ws?.readyState === WebSocket.OPEN
  }

  ping() {
    this.send({ type: "system.ping" })
  }

  /** Actual backend observation, not a local extension-version advertisement. */
  observeMeetingPcm(correlationId?: unknown): boolean {
    const socket = this.ws
    if (!socket || !this.authenticated || socket.readyState !== WebSocket.OPEN) return false
    const id = typeof correlationId === "string" && correlationId.length <= 200 ? correlationId : `meeting-pcm-${crypto.randomUUID()}`
    this.meetingPing = { socket, gen: this.generation, auth: this.meetingAuth, id }
    try { socket.send(JSON.stringify({ type: "system.ping", id })); return true }
    catch { this.invalidateMeetingPcm(); return false }
  }

  private sendMeetingPcm(data: object): boolean {
    const observation = this.meetingObserved
    const wire = JSON.stringify(data)
    // Serialization/preparation precedes the last synchronous fence. q1 never
    // enters pending or flushPending and never triggers automatic replay.
    if (!observation || this.ws !== observation.socket || this.generation !== observation.gen ||
        this.meetingAuth !== observation.auth || !this.authenticated || observation.socket.readyState !== WebSocket.OPEN) return false
    const m = data as any
    if (m.queue_contract !== 1) return false
    if (m.type === "meeting.start") {
      if (this.meetingBegin || typeof m.capture_id !== "string" || !m.id) return false
      if (this.native && m.live_asr !== "local" &&
          (!this.asrTarget?.live || this.asrTarget.identity !== m.live_asr || !this.asrTarget.current() ||
            m.privacy_ack_meeting_asr_v1 !== true || m.privacy_ack_v1 !== true || m.save_recording !== undefined)) return false
      this.meetingBegin = { id: m.id, captureId: m.capture_id, ...observation }
    } else if (!this.meetingOwner || this.meetingOwner.captureId !== (m.sessionId ?? m.capture_id) ||
        this.meetingOwner.socket !== observation.socket || this.meetingOwner.auth !== observation.auth) return false
    try { observation.socket.send(wire); return true }
    catch { this.invalidateMeetingPcm(); return false }
  }

  private invalidateMeetingPcm(): void {
    this.asrTarget = null
    this.meetingFile = null
    this.dictationPermit = null
    const hadMeeting = !!(this.meetingObserved || this.meetingPing || this.meetingOwner || this.meetingBegin)
    this.meetingObserved = null; this.meetingPing = null; this.meetingAuth = {}; this.meetingOwner = null; this.meetingBegin = null
    // Auth resets can precede socket close; end only the explicitly observed meeting actor now.
    if (hadMeeting) { try { this.onMessage({ type: "thread.mutation.connection", state: "disconnected" }) } catch { /* local cleanup only */ } }
  }

  /** Captured authenticated socket identity, invalidated on close/error/auth reset. */
  desktopBrowserConnectionCurrent(): () => boolean {
    const socket = this.ws, gen = this.generation, auth = this.meetingAuth
    return () => !!socket && this.ws === socket && this.generation === gen && this.meetingAuth === auth && this.authenticated && socket.readyState === WebSocket.OPEN
  }

  getState(): ConnectionState {
    return this.state
  }

  /**
   * Lightweight connection snapshot for diagnostics (no secrets).
   * Used by file.upload logging to distinguish unpaired / handshaking / open.
   */
  getDiag(): {
    state: ConnectionState
    authenticated: boolean
    unpaired: boolean
    readyState: number | null
    pending: number
  } {
    return {
      state: this.state,
      authenticated: this.authenticated,
      unpaired: this.unpaired,
      readyState: this.ws ? this.ws.readyState : null,
      pending: this.pending.length,
    }
  }

  /**
   * Called when the service worker wakes up.
   * Checks if the WebSocket is still alive; reconnects if dead.
   */
  checkAndReconnect() {
    if (this.pairing || this.changing) return
    if (this.storageUnavailable) { void this.connectStored(); return }
    // No secret stored — nothing to reconnect with; wait for setSecret().
    if (this.unpaired) return
    if (this.ws && !this.authenticated && Date.now() - this.handshakeStarted >= HANDSHAKE_MS) {
      this.discardSocket()
      this.setState("disconnected")
      this.connect(true)
      return
    }
    if (this.ws?.readyState === WebSocket.OPEN || this.ws?.readyState === WebSocket.CONNECTING) {
      // Keep an in-flight handshake intact without buffering pre-auth pings.
      if (this.authenticated) this.ping()
      return
    }

    // Connection lost while worker was suspended — reconnect. Close before
    // discarding (aligned with send()/forceReconnect()) so the old socket's
    // handlers can't crosstalk with the new connection; the generation guard
    // then ignores its late onclose (#290).
    this.discardSocket()
    this.setState("disconnected", true)
    this.connect(true)
  }

  /**
   * P1 C-RACE-07: user-initiated reconnect from DisconnectedBanner.
   * Resets backoff and forces a fresh socket even if mid-retry.
   */
  forceReconnect(): "busy" | "unpaired" | "connecting" {
    // Another panel can request a reconnect during a provisional switch. Keep
    // the original connection alive until the candidate has been committed.
    if (this.pairing || this.changing) return "busy"
    if (this.storageUnavailable) { void this.connectStored(); return "connecting" }
    if (this.unpaired) return "unpaired"
    this.discardSocket()
    this.reconnectAttempts = 0
    this.setState("connecting")
    this.connect(true)
    return "connecting"
  }

  private setState(state: ConnectionState, silent = false) {
    this.state = state
    if (!silent) {
      this.onStateChange(state)
    }
  }

  private discardSocket(close = true) {
    this.receipt = undefined
    this.resetCapabilities()
    this.invalidateCockpitIdle()
    this.invalidateMeetingPcm()
    const socket = this.ws
    this.ws = null
    this.authenticated = false
    this.pending = []
    if (!socket) return
    // Null first: a late onclose is stale, and callbacks cannot send on the old peer.
    try { this.onConnectionLost?.() } catch { /* channel cleanup is best-effort */ }
    if (close) { try { socket.close() } catch { /* closing */ } }
  }

  /**
   * Schedule reconnect using chrome.alarms (survives service worker suspension).
   * setInterval/setTimeout are NOT reliable in MV3 service workers.
   * Known limitation (#290, accepted): chrome.alarms clamps sub-minute delays
   * to ~30s, so the 1s/2s/4s backoff collapses to the clamp; the keep-alive
   * ping provides the liveness floor meanwhile. Switching to setTimeout would
   * not survive worker suspension, so alarms stay.
   */
  private scheduleReconnect() {
    const delay = Math.min(1000 * Math.pow(2, this.reconnectAttempts), this.MAX_RECONNECT_DELAY)
    this.reconnectAttempts++

    chrome.alarms.create(this.ALARM_NAME, { delayInMinutes: delay / 60000 })
  }

  private clearReconnectAlarm() {
    chrome.alarms.clear(this.ALARM_NAME)
  }
}
