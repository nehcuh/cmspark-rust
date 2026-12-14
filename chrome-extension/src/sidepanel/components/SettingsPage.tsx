import { useId, type ReactNode } from "react"
import { IconApps, IconBrain, IconChevronRight, IconKnowledge, IconMic, IconMonitor, IconShield } from "../ui/icons"
import { nativeChatLabels, nativeChatStatus, type NativeChatState } from "../utils/native-chat"
import { resolveSettingsDestination, type SettingsCategoryId, SETTINGS_DESTINATIONS, type SettingsDestinationId } from "../utils/settings-navigation"

const categoryIcons = {
  models: IconBrain, input: IconMic, data: IconKnowledge,
  privacy: IconShield, tools: IconApps, connection: IconMonitor,
} satisfies Record<SettingsCategoryId, typeof IconBrain>

export function SettingsCategoryIcon({ category }: { category: SettingsCategoryId }) {
  const Icon = categoryIcons[category]
  return <span className="cm-category-icon"><Icon size={17} /></span>
}

export function SettingsShortcuts({ chat, connected, onOpen }: {
  chat?: NativeChatState
  connected: boolean
  onOpen: (destination: SettingsDestinationId) => void
}) {
  const current = connected ? chat : undefined
  return <div className="cm-settings-shortcuts" role="group" aria-label="常用设置">
    <button type="button" className="cm-model-shortcut" data-settings-shortcut="model-chat" onClick={() => onOpen("model-chat")}>
      <IconBrain size={19} />
      <span>
        <strong>对话模型</strong>
        <span>{current ? [nativeChatLabels[current.protocol], current.model_name].filter(Boolean).join(" · ")
          : connected ? "模型连接与思考强度" : "连接桌面端后查看当前模型"}</span>
      </span>
      {current && <small data-ready={current.authorized}>{nativeChatStatus(current)}</small>}
      <IconChevronRight size={15} />
    </button>
    <button type="button" data-settings-shortcut="privacy-autonomy" onClick={() => onOpen("privacy-autonomy")}><IconShield size={16} />操作权限</button>
    <button type="button" data-settings-shortcut="input-dictation" onClick={() => onOpen("input-dictation")}><IconMic size={16} />语音输入</button>
  </div>
}

/** Keep inactive forms mounted so navigation never discards a draft. */
export function SettingsPage({ id, active, badge, children }: {
  id: SettingsDestinationId; active: boolean; badge?: ReactNode; children: ReactNode
}) {
  const { section, title, description } = SETTINGS_DESTINATIONS[id]
  const headingId = resolveSettingsDestination(section) === id ? `settings-page-${section}` : `settings-destination-${id}`
  return <section data-settings-page={section} data-settings-destination={id} hidden={!active} aria-labelledby={headingId}>
    <header className="cm-settings-page-heading">
      <div className="cm-settings-page-title"><h3 id={headingId} tabIndex={-1}>{title}</h3>{badge}</div>
      <p>{description}</p>
    </header>
    {children}
  </section>
}

export function SettingsNavRow({ title, description, current, onClick, category, destination }: {
  title: string
  description: string
  current?: string
  onClick: () => void
  category?: SettingsCategoryId
  destination?: string
}) {
  const descriptionId = useId()
  return <button type="button" className="cm-settings-nav-row" aria-label={title} aria-describedby={descriptionId}
    data-settings-open-category={category} data-settings-open-destination={destination} onClick={onClick}>
    {category && <SettingsCategoryIcon category={category} />}
    <span className="cm-settings-nav-copy">
      <strong>{title}</strong>
      <span id={descriptionId}>
        {current && <span className="cm-settings-nav-current">{current}</span>}
        <span className="cm-settings-nav-description">{description}</span>
      </span>
    </span>
    <IconChevronRight size={15} className="cm-settings-arrow" />
  </button>
}
