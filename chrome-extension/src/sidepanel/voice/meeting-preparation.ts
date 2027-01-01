import type { MeetingAsrState } from "./meeting-external-asr"

/** Display-only. The host separately checks every operation and meeting id. */
export type MeetingSetup = {
  stage: "busy" | "missing" | "authorize" | "loading" | "live" | "file" | "text" | "capturing" | "done"
  system?: boolean
  meeting_id?: string | null
  media?: "wave" | "video" | "none"
  grouping?: "off" | "enabled" | "short" | "ready" | "failed" | "unavailable"
  edits?: "ready" | "authorize" | "unavailable" | "after"
}

export function prepareMeeting(target: MeetingAsrState | null, meetingId: string | null, screen: boolean, save: boolean, hasTranscript = false) {
  // desktop_remote means the host supports external endpoints. It doesn't
  // identify the active recognizer. Local Whisper hosts set both flags.
  const setup = target?.mode === "local" && target.desktop_file === true && target.desktop_setup
  if (!setup) return null
  const { stage, media, grouping, edits } = setup
  const file = stage === "file"
  const done = stage === "done"
  const same = (setup.meeting_id ?? null) === meetingId
  const mismatch = !same && (file || done || stage === "live" || stage === "text")
  const canSave = !screen && stage === "live" && media === "wave" && save && same
  const editReady = same && edits === "ready"
  const groupReady = same && done && grouping === "ready"
  const hints: Record<MeetingSetup["stage"],string> = {
    missing: "请在桌面选择或下载 Whisper 模型。" + (setup.system ? "也可允许一次 macOS 系统转写。" : ""),
    authorize: "模型已选择。请在桌面允许一次 Whisper 转写或转写一份音频文件。",
    busy: "请只保留一个已配对连接，并结束其他语音或会议操作。",
    loading: "正在校验本机转写模型…",
    live: "本机实时转写已允许。请在授权有效期内开始。",
    file: "已允许转写一份音频文件。只保存文字，不保留原音频。",
    text: "本次仅允许编辑会议文字，不会启动采集。",
    capturing: "本次转写正在进行。",
    done: "本次转写已结束。"
  }
  const status = mismatch ? "当前授权与这份材料不匹配。请保留当前草稿，回到桌面核对原会议。" :
    hints[stage] || "请重新核对本次授权。"
  const liveBlocker = mismatch || stage !== "live" || !target.ready ? status :
    screen && media !== "video" ? "请在桌面单独允许保存录屏，或改用麦克风。" :
    !screen && save && !canSave ? "请在桌面单独允许保存录音，或取消勾选直接转写。" : ""
  const fileBlocker = mismatch ? status : !file || !target.ready || !target.desktop_file_nonce
    ? "请在桌面「会议」允许转写一份音频文件。" : hasTranscript ? "请先保存当前转写，在空白会议中导入。" : ""
  const groupHint = grouping === "enabled" ? "已允许临时声音分析，转写后可分组。" :
    groupReady ? "已准备好声音分组。请在「材料与设置」中操作。" :
    grouping === "short" ? "可用语音段不足，仍可手动署名。" :
    grouping === "failed" ? "3D-Speaker 未取得完整特征，原稿已保留。" :
    done ? "当前无可用的声音分组。可手动署名。" :
    "声音分组可选，需在转写前单独允许。"
  const editHint = editReady ? (done ? "已允许另存校订稿和参考笔记，原稿保留。" : "已允许另存校订稿，原稿保留。") :
    edits === "authorize" ? "如需保存校订稿或笔记，请在桌面允许校订本次转写并保存笔记。" :
    done ? "未取得可校订的完整原稿。" : "校订可在原稿保存后单独允许。"
  const retention = file ? "本次只转写文件，不另存录音。" :
    stage === "text" || done ? "原稿保留在本机。" :
    screen ? "录屏会在本机保存画面和所选声音，需要单独允许。" :
    save ? "已选择保留本次麦克风录音，需桌面单独允许。" : "仅转写，在本机保存原稿，不保留音频。"
  return { stage, file, done, mismatch, status, groupHint, editHint, retention, editReady, groupReady,
    liveBlocker, fileBlocker, canSave, audioGranted: media === "wave" }
}
