import test from "node:test"
import assert from "node:assert/strict"
import { externalCancelCopy } from "../src/sidepanel/voice/external-asr-ui"
import { reduceVoiceSession, shouldApplyDraft } from "../src/sidepanel/voice/session-reducer"
import { initialVoiceSession } from "../src/sidepanel/voice/types"
import {
  mergeFinalTranscript,
  isEmptyFinals,
  voiceLiveComposerText,
} from "../src/sidepanel/voice/text-merge"

test("happy path: start → result → stop → end commits finals", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "前缀",
  })
  assert.equal(s.phase, "starting")
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  assert.equal(s.phase, "listening")
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "你好" })
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_STOP" })
  assert.equal(s.phase, "stopping")
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.phase, "idle")
  assert.equal(s.committed, true)
  assert.deepEqual(s.finals, ["你好"])
  assert.equal(mergeFinalTranscript(s.baseText, s.finals), "前缀你好")
})

test("voiceLiveComposerText keeps finals during processing (no flash disappear)", () => {
  // Local continuous gap: after segment final, phase=processing — must still show text
  const listening = voiceLiveComposerText({
    phase: "listening",
    abortReason: null,
    baseText: "",
    finals: ["第一段"],
    interim: "临",
  })
  assert.equal(listening, "第一段临")

  const processing = voiceLiveComposerText({
    phase: "processing",
    abortReason: null,
    baseText: "",
    finals: ["第一段", "第二段"],
    interim: "",
  })
  assert.equal(processing, "第一段第二段")

  const idle = voiceLiveComposerText({
    phase: "idle",
    abortReason: null,
    baseText: "",
    finals: ["应隐藏"],
    interim: "",
  })
  assert.equal(idle, null)
})

test("voiceLiveComposerText keeps finals during refining", () => {
  const refining = voiceLiveComposerText({
    phase: "refining",
    abortReason: null,
    baseText: "",
    finals: ["识别原文"],
    interim: "",
  })
  assert.equal(refining, "识别原文")
})

test("ENGINE_RESULT empty interim keeps previous hypothesis", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_START", sessionId: "s1", baseText: "" })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", interim: "正在说" })
  assert.equal(s.interim, "正在说")
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", interim: "" })
  assert.equal(s.interim, "正在说")
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "定稿", interim: "" })
  assert.equal(s.interim, "")
  assert.deepEqual(s.finals, ["定稿"])
})

test("empty final → banner, no meaningful merge", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_STOP" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.committed, true)
  assert.ok(isEmptyFinals(s.finals))
  assert.match(s.banner || "", /未识别/)
})

test("CHAT_ABORT discards draft", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "危险命令" })
  s = reduceVoiceSession(s, { type: "CHAT_ABORT" })
  assert.equal(s.abortReason, "chat_abort")
  assert.equal(shouldApplyDraft(s), false)
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.phase, "idle")
  assert.equal(s.committed, false)
  assert.deepEqual(s.finals, [])
})

test("THREAD_SWITCH discards", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "x",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "y" })
  s = reduceVoiceSession(s, { type: "THREAD_SWITCH" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.committed, false)
  assert.deepEqual(s.finals, [])
})

test("timeout keeps finals with banner", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "超时保留" })
  s = reduceVoiceSession(s, { type: "TIMEOUT" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.committed, true)
  assert.deepEqual(s.finals, ["超时保留"])
  assert.match(s.banner || "", /上限/)
})

test("continuous-timeout banner copy differs from classic", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "长听" })
  s = reduceVoiceSession(s, { type: "TIMEOUT", code: "continuous-timeout" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.committed, true)
  assert.match(s.banner || "", /连续听写/)
})

test("SOFT_CAP_HINT keeps listening and sets banner", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, {
    type: "SOFT_CAP_HINT",
    message: "仍在连续听写，可点麦克风结束",
  })
  assert.equal(s.phase, "listening")
  assert.match(s.banner || "", /连续听写/)
  assert.equal(s.errorCode, null)
})

test("external cancel before send keeps the not-sent sentence and drops a late result", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_START", sessionId: "s1", baseText: "前缀" })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", interim: "半句" })
  s = reduceVoiceSession(s, { type: "CHAT_ABORT" })
  s = reduceVoiceSession(s, { type: "SOFT_CAP_HINT", message: externalCancelCopy(false), code: "external_cancel" })
  assert.equal(s.banner, null)
  s = reduceVoiceSession(s, { type: "EXTERNAL_CANCEL", message: externalCancelCopy(false) })
  assert.equal(s.phase, "idle")
  assert.equal(s.banner, externalCancelCopy(false))
  assert.deepEqual(s.finals, [])
  assert.equal(s.interim, "")
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "迟到" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.phase, "idle")
  assert.equal(s.banner, externalCancelCopy(false))
  assert.deepEqual(s.finals, [])
  assert.equal(mergeFinalTranscript(s.baseText, s.finals), "")
})

test("external cancel after send keeps the sent sentence and drops a late result", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_START", sessionId: "s1", baseText: "" })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "CAPTURE_STOPPED" })
  assert.equal(s.phase, "processing")
  s = reduceVoiceSession(s, { type: "CHAT_ABORT" })
  s = reduceVoiceSession(s, { type: "EXTERNAL_CANCEL", message: externalCancelCopy(true) })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "迟到" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.phase, "idle")
  assert.equal(s.banner, externalCancelCopy(true))
  assert.deepEqual(s.finals, [])
  assert.equal(s.committed, false)
})

test("SOFT_CAP_HINT local_fallback sets code; ENGINE_END keeps chip", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, {
    type: "SOFT_CAP_HINT",
    message: "本机模型未就绪，本次使用浏览器听写。可能经浏览器厂商云端",
    code: "local_fallback",
  })
  assert.equal(s.errorCode, "local_fallback")
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "你好" })
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_STOP" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.phase, "idle")
  assert.equal(s.errorCode, "local_fallback")
  assert.match(s.banner || "", /本次使用浏览器听写/)
})

test("code-less SOFT_CAP_HINT clears stale local_fallback code", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, {
    type: "SOFT_CAP_HINT",
    message: "本机模型未就绪，本次使用浏览器听写。可能经浏览器厂商云端",
    code: "local_fallback",
  })
  s = reduceVoiceSession(s, {
    type: "SOFT_CAP_HINT",
    message: "仍在连续听写，可点麦克风结束",
  })
  assert.equal(s.errorCode, null)
  assert.match(s.banner || "", /连续听写/)
})

test("D1b START_REFINE → REFINE_OK keeps committed raw path", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "前缀",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "配森" })
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_STOP" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.phase, "idle")
  assert.equal(s.committed, true)
  s = reduceVoiceSession(s, {
    type: "START_REFINE",
    refineGen: 1,
    rawSnapshot: "前缀配森",
  })
  assert.equal(s.phase, "refining")
  assert.equal(s.sessionId, "s1")
  assert.equal(s.rawSnapshot, "前缀配森")
  s = reduceVoiceSession(s, {
    type: "REFINE_OK",
    refineGen: 1,
    text: "前缀Python",
    unchanged: false,
  })
  assert.equal(s.phase, "idle")
  assert.equal(s.sessionId, null)
  assert.match(s.banner || "", /纠错/)
  assert.equal(s.rawSnapshot, "前缀配森")
})

test("D1b REFINE_FAIL stale gen ignored", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "hi" })
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_STOP" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  s = reduceVoiceSession(s, {
    type: "START_REFINE",
    refineGen: 2,
    rawSnapshot: "hi",
  })
  s = reduceVoiceSession(s, {
    type: "REFINE_OK",
    refineGen: 1,
    text: "stale",
  })
  assert.equal(s.phase, "refining")
})

test("a missing microphone banner says the selection is unavailable and survives ENGINE_END", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_ERROR", code: "microphone-missing" })
  assert.equal(s.phase, "error")
  assert.match(s.banner || "", /所选麦克风不可用/)
  assert.equal((s.banner || "").includes("占用"), false)
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.match(s.banner || "", /所选麦克风不可用/)
  assert.equal((s.banner || "").includes("未识别"), false)
})

test("not-allowed → error banner survives ENGINE_END (real Web Speech order)", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_ERROR", code: "not-allowed" })
  assert.equal(s.phase, "error")
  assert.match(s.banner || "", /麦克风/)
  // Chrome always fires onend after onerror — must not clobber §6.6 copy
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.phase, "idle")
  assert.match(s.banner || "", /麦克风/)
  assert.ok(!/未识别/.test(s.banner || ""), "must not clobber with empty-final banner")
})

test("network error → end keeps network banner", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_ERROR", code: "network" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.match(s.banner || "", /网络/)
})

test("session_unknown uses local banner, not empty-listen copy", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_ERROR", code: "session_unknown" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.match(s.banner || "", /会话已断开/)
  assert.equal(/未识别到内容/.test(s.banner || ""), false)
  assert.equal(/session_unknown/.test(s.banner || ""), false)
})

test("USER_TOGGLE_STOP while stopping forces idle (stuck recovery)", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s1",
    baseText: "",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_STOP" })
  assert.equal(s.phase, "stopping")
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_STOP" })
  assert.equal(s.phase, "idle")
})

test("mergeFinalTranscript spacing", () => {
  assert.equal(mergeFinalTranscript("hello", ["world"]), "hello world")
  assert.equal(mergeFinalTranscript("你好", ["世界"]), "你好世界")
  assert.equal(mergeFinalTranscript("", ["a", "b"]), "a b")
})

test("R31-P0-01: voice rawSnapshot binds owner+provenance and clears on idle THREAD_SWITCH", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, {
    type: "USER_TOGGLE_START",
    sessionId: "s-priv",
    baseText: "【内部会议纪要】机密议题",
  })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "补充说明" })
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_STOP" })
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  s = reduceVoiceSession(s, {
    type: "START_REFINE",
    refineGen: 7,
    rawSnapshot: "【内部会议纪要】机密议题 补充说明",
    owner: "thread-a",
    provenance: {
      privateMaterial: true,
      sourceTaints: 2,
      threadRefs: [{ id: "ref-m1", title: "机密会议" }],
    },
  })
  assert.equal(s.rawSnapshotOwner, "thread-a")
  assert.equal(s.rawSnapshotProvenance?.privateMaterial, true)
  assert.equal(s.rawSnapshotProvenance?.sourceTaints, 2)
  assert.deepEqual(s.rawSnapshotProvenance?.threadRefs, [{ id: "ref-m1", title: "机密会议" }])

  // After refine finishes, state returns to `idle` while retaining banner + bound snapshot
  s = reduceVoiceSession(s, {
    type: "REFINE_OK",
    refineGen: 7,
    text: "【内部会议纪要】机密议题，补充说明。",
    unchanged: false,
  })
  assert.equal(s.phase, "idle")
  assert.equal(s.rawSnapshot, "【内部会议纪要】机密议题 补充说明")
  assert.equal(s.rawSnapshotOwner, "thread-a")
  assert.equal(s.rawSnapshotProvenance?.privateMaterial, true)

  // Switching to clean thread B while `idle` MUST clear rawSnapshot, owner, provenance, and banner!
  s = reduceVoiceSession(s, { type: "THREAD_SWITCH" })
  assert.equal(s.phase, "idle")
  assert.equal(s.rawSnapshot, null)
  assert.equal(s.rawSnapshotOwner, null)
  assert.equal(s.rawSnapshotProvenance, null)
  assert.equal(s.banner, null)
})

test("R34-P0-02 Trace A: ENGINE_ERROR(aborted) -> ENGINE_END MUST NOT commit partial finals", () => {
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_START", sessionId: "s-eng-ab", baseText: "" })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "first segment" })
  s = reduceVoiceSession(s, { type: "ENGINE_ERROR", code: "aborted" })
  assert.equal(s.abortReason, "engine")
  assert.equal(shouldApplyDraft(s), false)
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.phase, "idle")
  assert.equal(s.committed, false)
  assert.deepEqual(s.finals, [])
})

test("R35-P0-02: ENGINE_ERROR(aborted) after USER_TOGGLE_STOP or TIMEOUT MUST take precedence, clear finals, and block late ENGINE_RESULT", () => {
  // Trace 1: USER_TOGGLE_START -> ENGINE_START -> ENGINE_RESULT("partial") -> USER_TOGGLE_STOP -> ENGINE_ERROR("aborted") -> ENGINE_END
  let s = initialVoiceSession(true)
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_START", sessionId: "s-stop-ab", baseText: "prefix" })
  s = reduceVoiceSession(s, { type: "ENGINE_START" })
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "partial" })
  s = reduceVoiceSession(s, { type: "USER_TOGGLE_STOP" })
  assert.equal(s.abortReason, "user")
  s = reduceVoiceSession(s, { type: "ENGINE_ERROR", code: "aborted" })
  assert.equal(s.abortReason, "engine", "engine abort MUST override ordinary user stop")
  assert.deepEqual(s.finals, [], "engine abort MUST clear buffered finals immediately")
  assert.equal(shouldApplyDraft(s), false)
  // Late ENGINE_RESULT after engine abort MUST be rejected
  s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "late" })
  assert.deepEqual(s.finals, [], "late ENGINE_RESULT after engine abort MUST be ignored")
  s = reduceVoiceSession(s, { type: "ENGINE_END" })
  assert.equal(s.phase, "idle")
  assert.equal(s.committed, false)
  assert.deepEqual(s.finals, [])

  // Trace 2: TIMEOUT -> ENGINE_ERROR("aborted") -> ENGINE_END MUST also not commit
  let s2 = initialVoiceSession(true)
  s2 = reduceVoiceSession(s2, { type: "USER_TOGGLE_START", sessionId: "s-to-ab", baseText: "" })
  s2 = reduceVoiceSession(s2, { type: "ENGINE_START" })
  s2 = reduceVoiceSession(s2, { type: "ENGINE_RESULT", finalChunk: "timed out partial" })
  s2 = reduceVoiceSession(s2, { type: "TIMEOUT", code: "timeout" })
  assert.equal(s2.abortReason, "timeout")
  s2 = reduceVoiceSession(s2, { type: "ENGINE_ERROR", code: "aborted" })
  assert.equal(s2.abortReason, "engine", "engine abort MUST override timeout")
  assert.deepEqual(s2.finals, [])
  s2 = reduceVoiceSession(s2, { type: "ENGINE_END" })
  assert.equal(s2.committed, false)
  assert.deepEqual(s2.finals, [])
})
