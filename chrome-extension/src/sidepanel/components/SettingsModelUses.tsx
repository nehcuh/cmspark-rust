import { useEffect, useState } from "react"
import { useAgentStore } from "../store/agentStore"
import { nativeChatLabels, nativeChatSummary } from "../utils/native-chat"
import { modelEndpointLabel, type SettingsDestinationId } from "../utils/settings-navigation"
import { hasNativeTaskProfiles, isNativeModelEndpoint, requestModelCenter, type ModelCenterState } from "../utils/model-center"
import { useMeetingAsrState } from "./MeetingExternalAsrSettings"
import { SettingsNavRow } from "./SettingsPage"
import { useActivity } from "./personal-workspace/useActivity"
import { resolveNativeVision } from "./vision-reuse-logic"

export function SettingsModelUses({ active, onOpen }: { active: boolean; onOpen: (id: SettingsDestinationId) => void }) {
  const { state } = useAgentStore()
  const connected = state.connectionState === "connected"
  const { snapshot, snapshotCurrent } = useActivity(active && connected, state.codingHistoryConnectionRevision)
  const activity = snapshotCurrent ? snapshot : null
  const { snapshot: meetingAsr } = useMeetingAsrState(active && connected)
  const [modelCenter, setModelCenter] = useState<ModelCenterState | null>(null)
  useEffect(() => {
    if (!active || !connected) return
    const controller = new AbortController()
    setModelCenter(null)
    void requestModelCenter(controller.signal).then(next => {
      if (!controller.signal.aborted) setModelCenter(next)
    }).catch(() => {})
    return () => controller.abort()
  }, [active, connected, state.configRevision])
  const config = state.config
  const currentBindings = connected && modelCenter?.config_revision === state.configRevision ? modelCenter.model_center : null
  const native = hasNativeTaskProfiles(currentBindings)
  const ready = (model: { model_name: string; base_url: string; has_key: boolean }) =>
    native ? !!model.model_name && isNativeModelEndpoint(model.base_url) : model.has_key
  const localMain = currentBindings?.main_model
  const main = native
    ? localMain && ready(localMain) ? [localMain.model_name, modelEndpointLabel(localMain.base_url)].filter(Boolean).join(" · ") : "未配置本机模型"
    : config.model_name && (config.api_key_set || state.companionConfig?.api_key_set || config.api_key)
    ? [config.model_name, modelEndpointLabel(config.base_url)].filter(Boolean).join(" · ")
    : "未配置模型"
  const nativeVision = resolveNativeVision({ modelName: config.model_name, baseUrl: config.base_url, mode: config.native_vision })
  // The persisted profile can differ from the active route. Only unbound tasks
  // inherit that route, and the extension's local-only features must say so.
  const chat = connected && state.nativeChat ? nativeChatSummary(state.nativeChat)
    : config.native_approval_policy ? (connected ? "请在桌面端核对当前连接" : "等待桌面端连接") : main
  const activeChat = connected && state.nativeChat
  const inherited = activeChat && activeChat.ready
    ? [activeChat.model_name, nativeChatLabels[activeChat.protocol]].join(" · ") : chat
  const needsLocal = activeChat && (!activeChat.ready || activeChat.protocol !== "local")
  const vision = config.vision_enabled && config.vision_model_name
    ? [config.vision_model_name, modelEndpointLabel(config.vision_base_url)].filter(Boolean).join(" · ")
    : undefined
  const attachmentVision = nativeVision ? main : config.file_upload_vision !== false ? vision : undefined
  const screenshotVision = config.vision_enabled
    ? nativeVision && config.vision_reuse_main_model !== false ? main : vision
    : undefined
  const chatVision = attachmentVision === screenshotVision
    ? attachmentVision ?? "未启用视觉服务"
    : `附图 · ${attachmentVision ?? "未启用"} / 截图 · ${screenshotVision ?? "未启用"}`
  const voice = state.voiceModel
  const external = voice?.external
  const engine = voice?.sttEngine === "local" ? `本机 Whisper · ${voice.localModelId}`
    : voice?.sttEngine === "system" ? "Windows 系统语音识别"
    : voice?.sttEngine === "external" ? [
      "外部转写",
      external?.style === "deepseek" ? "DeepSeek" : external?.model,
      modelEndpointLabel(external?.normalizedUrl || external?.baseUrl),
    ].filter(Boolean).join(" · ")
    : voice ? "浏览器语音识别" : "等待引擎状态"
  const voiceData = voice?.sttEngine === "local" || voice?.sttEngine === "system"
    ? "音频在本机识别，回退时按浏览器识别的确认流程处理。"
    : voice?.sttEngine === "external" ? "录音按听写确认发送到已选转写服务。"
    : "浏览器语音识别可能由浏览器厂商处理录音。"
  const nativeTarget = (id: string | null | undefined) => {
    if (!id) return needsLocal ? "需选择本机模型" : `跟随本机主模型 · ${inherited}`
    const profile = currentBindings?.profiles.find(p => p.id === id)
    return profile && ready(profile)
      ? [profile.name, profile.model_name, modelEndpointLabel(profile.base_url)].filter(Boolean).join(" · ")
      : "所选本机方案未就绪"
  }
  const activityTarget = native
    ? `本机 OCR → ${nativeTarget(currentBindings?.screenshot_todo_profile_id)}`
    : activity?.config.extraction_mode === "ocr" || (activity && !activity.config.extraction_mode)
    ? activity.config.ocr_ai_enabled ? `OCR → ${main}` : "本机 OCR"
    : activity?.runtime.model_target?.replace(/ · (openai|anthropic)$/, "")
  const minutesId = currentBindings?.meeting_minutes_profile_id
  const minutesProfile = currentBindings?.profiles.find(profile => profile.id === minutesId)
  const minutes = !currentBindings ? "等待配置状态" : !minutesId ? `跟随主对话模型 · ${inherited}`
    : minutesProfile && ready(minutesProfile) ? [minutesProfile.name, minutesProfile.model_name, modelEndpointLabel(minutesProfile.base_url)].filter(Boolean).join(" · ")
    : "独立纪要模型未就绪"
  const translation = currentBindings?.translation
  const translationProfile = translation?.mode === "profile" ? currentBindings?.profiles.find(profile => profile.id === translation.profile_id) : undefined
  const translationMain = native && (activeChat || config.native_approval_policy) ? inherited : currentBindings?.main_model
    ? (ready(currentBindings.main_model)
        ? [currentBindings.main_model.profile_name, currentBindings.main_model.model_name, modelEndpointLabel(currentBindings.main_model.base_url)].filter(Boolean).join(" · ")
        : "主对话模型未就绪")
    : main
  const translationCurrent = !currentBindings ? "等待配置状态"
    : !translation || translation.mode === "inherit"
      ? (translation?.legacy_inherit_minutes ? `沿用旧设置（会议纪要）· ${minutes}` : `跟随主对话模型 · ${translationMain}`)
    : translation.mode === "profile" ? (translationProfile && ready(translationProfile) ? [translationProfile.name, translationProfile.model_name, modelEndpointLabel(translationProfile.base_url)].filter(Boolean).join(" · ") : "所选翻译配置未就绪")
    : translation.mode === "local" ? ["本地模型", translation.local?.model_name, modelEndpointLabel(translation.local?.base_url), translation.layout_receiver === "local" ? "保留版式用本地" : undefined].filter(Boolean).join(" · ")
    : translation.custom?.has_key ? ["远程模型", translation.custom.model_name, modelEndpointLabel(translation.custom.base_url)].filter(Boolean).join(" · ")
    : "远程翻译模型未就绪"
  const visualId = currentBindings?.meeting_visual_profile_id
  const visual = visualId === "configured_vision" ? currentBindings?.configured_vision : currentBindings?.profiles.find(profile => profile.id === visualId)
  const meetingEngine = connected && meetingAsr?.mode === "external"
    ? [meetingAsr.ready ? "麦克风与导入共用外部转写" : "外部转写未就绪", meetingAsr.model, modelEndpointLabel(meetingAsr.normalizedUrl)].filter(Boolean).join(" · ")
    : connected && meetingAsr ? "本机转写" : "录制音频在本机转写"
  const local = state.computerModel
  const rows: { group?: string; id: SettingsDestinationId; title: string; current?: string; description: string }[] = [
    { group: "模型连接", id: "model-chat", title: "对话模型", current: chat, description: config.native_approval_policy ? "跟随桌面端的模型连接。使用远程服务需要单独授权。" : "日常对话优先选响应快、工具调用稳定的文本模型。处理对话、附件内容和所需工具结果。" },
    { id: "model-profiles", title: "文本模型配置", description: native ? "保存可供会议、翻译等任务复用的本机连接。" : "保存供其他任务复用的模型连接。" },
    { group: "图像与网页", id: "model-vision", title: "看图与截图", current: chatVision, description: "选支持图片输入的模型。启用时将附图或截图发送给对应服务。" },
    { group: "语音与听写", id: "input-asr-refiner", title: "听写纠错", current: !state.asrRefinerEnabled ? "已关闭" : needsLocal ? "需切换到本机模型" : `继承对话模型 · ${inherited}`, description: "启用后，按听写的确认流程发送转写文本。" },
    { id: "input-dictation-engine", title: "聊天听写", current: engine, description: voiceData },
    { group: "会议", id: "model-meeting-transcribe", title: "会议转写", current: meetingEngine, description: native ? "会议麦克风和导入录音共用此设置。扩展会议助手需本机主模型并单独授权。" : "会议麦克风和导入录音共用此设置。提交前核对本次音频和接收方。" },
    { id: "model-meeting-visual", title: "会议画面理解", current: !currentBindings ? "等待配置状态" : native ? nativeTarget(visualId) : visual?.model_name ?? (visualId ? "所选服务未就绪" : "已关闭"), description: native ? "仍需逐次授权，确认后才会发送所选画面和相邻转写。" : "确认后，向所选模型发送截图和相邻转写。" },
    { id: "model-meeting-minutes", title: "会议纪要", current: minutes, description: "长会议适合能稳定处理长文本并按模板输出的模型。确认后发送逐字稿、模板和所选参考笔记。" },
    { group: "任务模型", id: "model-translation", title: "翻译", current: translationCurrent, description: native ? `截图翻译 · ${nativeTarget(currentBindings?.image_translation_profile_id)}。请在桌面端「设置 → 任务模型」选择。` : "可跟随主对话模型或单独设置本地/远程/已保存模型，配置温度、思考强度、截图「保留版式」接收方与截图翻译超时。" },
    { id: "model-activity", title: "活动提取", current: activityTarget ?? "打开活动记录核对目标", description: native ? "截图提取待办需单独确认，只发送识别文字。请在桌面端「设置 → 任务模型」选择。" : "取决于活动设置，可使用本机 OCR、文本模型或视觉模型。" },
    { id: "model-background", title: "后台任务", current: needsLocal ? "需切换到本机模型" : `继承对话模型 · ${inherited}`, description: native ? "后台摘要和技能归纳需保存本机模型并单独授权。" : "摘要与标签适合低延迟、结构化输出稳定的模型，处理相应会话文本。" },
    { group: "本机资源", id: "model-local", title: "本机模型", current: local ? `Qwen3-VL ${local.variant}` : "等待本机状态", description: "管理工作中心本机图像处理所用的模型和运行环境。" },
  ]
  return <div className="cm-settings-nav-list">
    {rows.map(({ group, id, title, current, description }) => <div key={id}>
      {group && <h4 className="cm-settings-group">{group}</h4>}
      <SettingsNavRow title={title} current={current} description={description} destination={id} onClick={() => onOpen(id)} />
    </div>)}
  </div>
}
