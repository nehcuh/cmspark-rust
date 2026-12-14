// #258 status capsule mapping (pure). Only the local engine's capsule follows the microphone
// level; the other engines keep a steady pulse and name the engine in use (#860).

import { ENGINE_BROWSER_LABEL, ENGINE_SYSTEM_LABEL } from "./whisper-settings-copy"
import type { VoicePhase } from "./types"

export type CapsuleTone = "red" | "blue" | "warmup"

/** Every engine the chat dictation can run on, as the store reports it. */
export type CapsuleEngine = "browser" | "local" | "system" | "external"

export type CapsuleView = {
  visible: boolean
  tone: CapsuleTone
  useLevel: boolean
  pulse: boolean
  label: string
  hint: string
  live: string
}

/** Engines without a level meter, named as the settings page names them. */
const NO_LEVEL_HINT: Record<Exclude<CapsuleEngine, "local">, string> = {
  browser: `${ENGINE_BROWSER_LABEL}无电平`,
  external: "外部转写无电平",
  system: `${ENGINE_SYSTEM_LABEL}无电平`,
}

export function capsuleView(opts: {
  phase: VoicePhase
  engine: CapsuleEngine
  locked: boolean
  level: number
}): CapsuleView {
  const hidden: CapsuleView = {
    visible: false,
    tone: "red",
    useLevel: false,
    pulse: false,
    label: "",
    hint: "",
    live: "",
  }
  const { phase, engine, locked } = opts
  if (phase === "idle" || phase === "unsupported" || phase === "error") return hidden

  if (phase === "starting") {
    return {
      visible: true,
      tone: "warmup",
      useLevel: false,
      pulse: false,
      label: engine === "local" ? "预热中…" : "正在开始…",
      hint: "",
      live: engine === "local" ? "模型预热中" : "正在开始听写",
    }
  }

  if (phase === "listening") {
    const lock = locked ? "已锁定 · 再按结束" : "录音中"
    if (engine !== "local") {
      return {
        visible: true,
        tone: "red",
        useLevel: false,
        pulse: true,
        label: lock,
        hint: NO_LEVEL_HINT[engine],
        live: `${lock}，匀速脉冲，无麦克风电平`,
      }
    }
    return {
      visible: true,
      tone: "red",
      useLevel: true,
      pulse: false,
      label: lock,
      hint: "",
      live: lock,
    }
  }

  if (phase === "processing" || phase === "stopping" || phase === "refining") {
    const label = phase === "refining" ? "纠错中…" : "转写中…"
    return {
      visible: true,
      tone: "blue",
      useLevel: false,
      pulse: false,
      label,
      hint: "",
      live: label,
    }
  }

  return hidden
}
