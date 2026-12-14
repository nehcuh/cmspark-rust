import { resourceDirectory } from '../../navigation/tool-groups'
import { IconList, IconChat, IconRefresh, IconSearch, IconChevronRight } from '../../ui/icons'
import { type ReactNode, useCallback, useEffect, useRef, useState } from 'react'
import { CONTEXT_PANEL_TABS, type ContextPanelId } from '../ContextPanelHost'
import { datetimeInput, taskDatePatch, dueToday, formatTaskTime, requestActivity, taskComplete, type ActivityApp, type ActivityConfig, type ActivityReply, type PersonalTodo, type TaskEvidence, type TodoCandidate } from './activity-request'
import type { ActivityBulkAction, ActivityBulkItem, ActivityBulkResult, ActivityController } from './useActivity'
import { RecentActivitySources, pendingCandidateCount, recognitionLabel } from './RecentActivitySources'
import { WindowScreenshotImport } from './WindowScreenshotImport'
import { ScreenshotTodoEntry } from './ScreenshotTodoEntry'
import { unavailableTargetMessage } from './OneTimeConfirm'
import { ChatScopeEditor } from './ChatScopeEditor'

/** Aliases help users find a process; only app_id grants the existing capture scope. */
export function matchesActivityAppSearch(app: ActivityApp, query: string): boolean {
  const aliases = [
    [/wechat|weixin|微信/i, '微信 wechat weixin'], [/wxwork|wecom|企业微信|企微/i, '企业微信 企微 wecom wxwork'],
    [/dingtalk|钉钉/i, '钉钉 dingtalk'], [/feishu|lark|飞书/i, '飞书 feishu lark'], [/qq/i, 'qq 腾讯'],
  ].filter(([pattern]) => (pattern as RegExp).test(app.app_name)).map(([, names]) => names).join(' ')
  return `${app.app_name} ${app.app_id} ${aliases}`.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())
}
const appWindowLabels = { visible: '有可见窗口', minimized: '窗口已最小化', hidden: '窗口已隐藏', none: '暂无窗口' }

export type WorkspaceDestination = 'meeting' | 'recording' | 'translation' | 'transcribe' | 'today' | 'todos' | 'chat' | 'materials' | 'activity'
export const WORKSPACE_DESTINATIONS: Array<{ id: Exclude<WorkspaceDestination, "recording" | "translation" | "transcribe">; label: string }> = [
  { id: 'today', label: '今日' }, { id: 'todos', label: '待办' }, { id: 'chat', label: '对话' }, { id: 'meeting', label: '会议' }, { id: 'materials', label: '资料与工具' }, { id: 'activity', label: '活动记录' },
]
const reminderLabels: Record<PersonalTodo['reminder']['status'], string> = { none: '未设置提醒', scheduled: '已排程', attempting: '正在提交系统通知', submitted: '已提交系统通知（不代表已读）', failed: '提醒提交失败', unknown: '提醒结果未知，请核实' }
type EvidenceInput = TaskEvidence | null | undefined
function displayEvidence(evidence: EvidenceInput): TaskEvidence {
  return {
    action_quote: typeof evidence?.action_quote === 'string' ? evidence.action_quote : undefined,
    context_quote: typeof evidence?.context_quote === 'string' ? evidence.context_quote : undefined,
    deadline_text: typeof evidence?.deadline_text === 'string' ? evidence.deadline_text : undefined,
    source_id: typeof evidence?.source_id === 'string' ? evidence.source_id : '',
    app_id: typeof evidence?.app_id === 'string' ? evidence.app_id : '',
    group: typeof evidence?.group === 'string' ? evidence.group : '',
    sender: typeof evidence?.sender === 'string' ? evidence.sender : '',
    message_time: typeof evidence?.message_time === 'string' ? evidence.message_time : '',
    quote: typeof evidence?.quote === 'string' ? evidence.quote : '',
  }
}

export function PersonalWorkspace({ destination, controller, connected, active, navigationOwner, navigate, openResource, actions, recent }: {
  actions?: ReactNode; recent?: ReactNode
  destination: 'today' | 'todos' | 'activity' | 'materials'; controller: ActivityController; connected: boolean; active: boolean; navigationOwner: object; navigate: (view: WorkspaceDestination) => void; openResource: (panel: ContextPanelId) => void
}) {
  const { snapshot, loading, busy, error, notice, refresh } = controller
  const title = WORKSPACE_DESTINATIONS.find(item => item.id === destination)!.label
  const descriptions = {
    today: new Intl.DateTimeFormat('zh-CN', { month: 'long', day: 'numeric', weekday: 'long' }).format(new Date()),
    todos: '跟进已确认的事项，核对聊天中发现的待办。',
    materials: '按用途查找。打开工具后，再选择要使用的内容。',
    activity: '只采集你指定的前台应用可见内容。先核对范围，再明确开启。',
  }
  return <section className="cm-personal" data-destination={destination} aria-label={`${title}工作区`}>
    <header className="cm-personal-head"><div>{destination === 'today' ? <><p>{descriptions.today}</p><h1>今日工作台</h1></> : <><h1>{title}</h1><p>{descriptions[destination]}</p></>}</div>
      {actions}
      {destination !== 'materials' && <div className="cm-personal-actions cm-personal-sync"><span className="cm-personal-count cm-connection-label" data-connected={connected}>{connected ? '本机 Companion 已连接' : '本机服务未连接'}</span><button className="cm-p-button" type="button" disabled={!connected || loading || busy} onClick={() => void refresh()}>{destination === 'today' && <IconRefresh size={14} />}{loading ? '刷新中…' : '刷新'}</button></div>}
    </header>
    {!connected && <div className="cm-personal-banner" role="alert">Companion 未连接。当前信息可能过期；连接恢复后才能保存或接收提醒。</div>}
    {destination !== 'materials' && error && <div className="cm-personal-banner" role="alert">{error}</div>}
    {destination !== 'materials' && notice && <div className="cm-personal-banner" role="status">{notice}</div>}
    <div className="cm-personal-body">
      {destination === 'materials' ? <MaterialsPanel openResource={openResource} /> : !snapshot ? <div className="cm-personal-empty"><h2>{loading ? '正在读取本机记录' : '还没有读取到工作记录'}</h2><p>{connected ? '点击刷新获取本机 Companion 的待办与采集状态。读取失败不会生成示例事项。' : '请先连接本机 Companion；待办与来源由同一后台服务保管。'}</p></div> : destination === 'activity' ? <ActivityPanel controller={controller} connected={connected} /> : <TodoPanel today={destination === 'today'} controller={controller} connected={connected} active={active} navigationOwner={navigationOwner} navigate={navigate} />}
      {recent}
    </div>
  </section>
}

function TodoPanel({ today, controller, connected, active, navigationOwner, navigate }: { today: boolean; controller: ActivityController; connected: boolean; active: boolean; navigationOwner: object; navigate: (view: WorkspaceDestination) => void }) {
  const { snapshot, busy, mutate } = controller
  const [filter, setFilter] = useState('open'), [query, setQuery] = useState(''), [selected, setSelected] = useState<string | null>(null)
  const [showCandidates, setShowCandidates] = useState(false)
  const [bulkSelected, setBulkSelected] = useState<ActivityBulkItem[]>([]), [bulkAction, setBulkAction] = useState<ActivityBulkAction | null>(null)
  const [bulkResults, setBulkResults] = useState<ActivityBulkResult[]>([])
  const bulkSelection = useRef(bulkSelected), selectionSession = useRef<typeof controller.session | null>(null), mounted = useRef(true), runningBulk = useRef<object | null>(null)
  bulkSelection.current = bulkSelected
  const bulkEnabled = !today && active && connected
  const bulkOwner = useRef({ enabled: bulkEnabled, session: controller.session, navigationOwner, filter, query, showCandidates })
  if (bulkOwner.current.enabled !== bulkEnabled || bulkOwner.current.session !== controller.session || bulkOwner.current.navigationOwner !== navigationOwner || bulkOwner.current.filter !== filter || bulkOwner.current.query !== query || bulkOwner.current.showCandidates !== showCandidates) {
    bulkOwner.current = { enabled: bulkEnabled, session: controller.session, navigationOwner, filter, query, showCandidates }
  }
  useEffect(() => { mounted.current = true; return () => { mounted.current = false } }, [])
  const clearBulk = () => { bulkSelection.current = []; selectionSession.current = null; setBulkSelected([]); setBulkAction(null); setBulkResults([]) }
  const toggleBulk = (kind: ActivityBulkItem['kind'], item: PersonalTodo | TodoCandidate) => {
    if (!bulkEnabled || busy) return
    if (bulkSelection.current.length && selectionSession.current !== controller.session) return
    const previous = bulkSelection.current, found = previous.some(value => value.kind === kind && value.id === item.id)
    const next = found ? previous.filter(value => value.kind !== kind || value.id !== item.id) : [...previous, { kind, id: item.id, revision: item.revision, title: item.title }]
    selectionSession.current = controller.session; bulkSelection.current = next; setBulkSelected(next); setBulkAction(null); setBulkResults([])
  }
  const bulkStale = bulkSelected.length > 0 && (selectionSession.current !== controller.session || bulkSelected.some(item => {
    const record = item.kind === 'candidate' ? snapshot!.candidates.find(value => value.id === item.id) : snapshot!.todos.find(value => value.id === item.id)
    return !record || record.revision !== item.revision
  }))
  const selectAction = (action: ActivityBulkAction) => { if (bulkEnabled && !busy && !bulkStale) { setBulkAction(action); setBulkResults([]) } }
  const submitBulk = async () => {
    const items = bulkSelection.current, owner = bulkOwner.current, action = bulkAction
    if (!action || !owner.enabled || busy || runningBulk.current || bulkStale || selectionSession.current !== controller.session) return
    const run = {}; runningBulk.current = run; setBulkAction(null)
    const current = () => mounted.current && bulkOwner.current === owner && owner.enabled && bulkSelection.current === items
    try {
      const results = await controller.mutateBulk(action, items, current)
      if (mounted.current) setBulkResults(results)
    } finally { if (runningBulk.current === run) runningBulk.current = null }
  }
  const candidates = snapshot!.candidates.filter(item => item.status === 'pending')
  const sourceAppName = (evidence: EvidenceInput) => evidence?.source_id ? snapshot!.sources.find(source => source.id === evidence.source_id)?.app_name : undefined
  const todos = snapshot!.todos.filter(item => {
    if (today && !dueToday(item)) return false
    if (!today && filter === 'open' && taskComplete(item)) return false
    if (!today && filter === 'own' && (item.kind !== 'own' || taskComplete(item))) return false
    if (!today && filter === 'supervise' && (item.kind !== 'supervise' || taskComplete(item))) return false
    if (!today && filter === 'feedback' && item.feedback_status !== 'pending') return false
    if (!today && filter === 'done' && !taskComplete(item)) return false
    return `${item.title} ${item.owner} ${item.tracker || ''} ${item.evidence?.group || ''} ${item.evidence?.sender || ''} ${item.feedback_to} ${sourceAppName(item.evidence) || ''} ${item.evidence?.app_id || ''}`.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())
  }).sort((a, b) => (a.due_at || '9999').localeCompare(b.due_at || '9999'))
  const selection = snapshot!.todos.find(item => item.id === selected) || candidates.find(item => item.id === selected)
  const [confirmDismiss, setConfirmDismiss] = useState<string | null>(null)
  useEffect(() => { setSelected(null); setShowCandidates(false); setQuery('') }, [today])
  const isCandidate = !!selection && 'status' in selection
  const listCandidates = showCandidates || today
  return <>
    {!today && <ScreenshotTodoEntry controller={controller} connected={connected} active={active}
      navigateToTodos={() => navigate('todos')} configure={() => navigate('activity')} review={id => {
        setSelected(id); setConfirmDismiss(null); setShowCandidates(true)
        requestAnimationFrame(() => document.getElementById('cm-todo-review')?.scrollIntoView?.({ block: 'start' }))
      }} manual={sourceId => <ManualScreenshotTodo key={sourceId} sourceId={sourceId} controller={controller} connected={connected} />} />}
    {!today && <div className="cm-personal-filters" aria-label="待办筛选">
      {[['open', '全部待处理'], ['own', '我的待办'], ['supervise', '我督办的'], ['feedback', '待反馈'], ['done', '已完成']].map(([id, label]) => <button key={id} type="button" aria-pressed={!showCandidates && filter === id} disabled={busy} onClick={() => { setBulkAction(null); setFilter(id); setShowCandidates(false); setSelected(null) }}>{label}</button>)}
      <button type="button" aria-pressed={showCandidates} disabled={busy} onClick={() => { setBulkAction(null); setShowCandidates(true); setSelected(null) }}>待整理 {candidates.length}</button>
      <input className="cm-personal-search" aria-label="搜索待办及来源" placeholder="查找事项、群或提出人" value={query} disabled={busy} onChange={event => { setBulkAction(null); setQuery(event.target.value) }} />
    </div>}
    {!today && <section className="cm-personal-bulk" aria-label="批量整理个人事项">
      <div className="cm-personal-actions"><span className="cm-personal-fieldnote">已选择 {bulkSelected.length} 项</span><button type="button" className="cm-p-link" disabled={busy || !bulkSelected.length} onClick={clearBulk}>清除选择</button>
        {showCandidates ? <button type="button" className="cm-p-button cm-p-danger" disabled={!bulkEnabled || busy || bulkStale || !bulkSelected.length || bulkSelected.some(item => item.kind !== 'candidate')} onClick={() => selectAction('dismiss')}>忽略所选候选</button> : <>
          <button type="button" className="cm-p-button" disabled={!bulkEnabled || busy || bulkStale || !bulkSelected.length || bulkSelected.some(item => item.kind !== 'todo' || snapshot!.todos.find(value => value.id === item.id)?.handling_status !== 'open')} onClick={() => selectAction('handling_done')}>记录所选已处理</button>
          <button type="button" className="cm-p-button" disabled={!bulkEnabled || busy || bulkStale || !bulkSelected.length || bulkSelected.some(item => { const todo = snapshot!.todos.find(value => value.id === item.id); return item.kind !== 'todo' || !todo?.feedback_required || todo.feedback_status !== 'pending' })} onClick={() => selectAction('feedback_done')}>记录所选已反馈</button>
        </>}
      </div>
      <p className="cm-personal-fieldnote">逐项保存，首项未确认即停止后续提交。处理与反馈分别记录；不会向来源聊天发送消息。候选仍需逐条核对后才能建立待办。</p>
      {bulkSelected.length > 0 && <details><summary className="cm-personal-fieldnote">核对所选 {bulkSelected.length} 项（包含当前筛选外的选择）</summary><ul className="cm-personal-bulk-results">{bulkSelected.map(item => <li key={`${item.kind}:${item.id}`}><span>{item.title}</span><span>{item.kind === 'candidate' ? '待整理候选' : '个人事项'}</span></li>)}</ul></details>}
      {bulkStale && <p role="alert" className="cm-personal-fieldnote">选择中的事项或连接已有变化。选择保留；请先刷新核实，再清除选择并重新核对。</p>}
      {bulkAction && <div className="cm-personal-save"><p className="cm-personal-fieldnote">{bulkAction === 'dismiss' ? `确认忽略这 ${bulkSelected.length} 条候选？来源记录保留。` : bulkAction === 'handling_done' ? `确认将所选 ${bulkSelected.length} 项记为已处理？需要反馈的事项仍保持待反馈。` : `确认你已实际完成所选 ${bulkSelected.length} 项的反馈？这里只保存记录，不发送消息。`}</p><button type="button" className="cm-p-button cm-p-primary" disabled={!bulkEnabled || busy || bulkStale} onClick={() => void submitBulk()}>确认逐项保存</button><button type="button" className="cm-p-link" disabled={busy} onClick={() => setBulkAction(null)}>取消</button></div>}
      {busy && bulkSelected.length > 0 && <p role="status" className="cm-personal-fieldnote">正在等待逐项后台回执…</p>}
      {bulkResults.length > 0 && <div role="status" aria-live="polite"><p className="cm-personal-fieldnote">后台确认 {bulkResults.filter(item => item.status === 'confirmed').length} 项，未确认 {bulkResults.filter(item => item.status === 'unconfirmed').length} 项，未发送 {bulkResults.filter(item => item.status === 'not_sent').length} 项。选择保留，不会自动重试。</p><ul className="cm-personal-bulk-results">{bulkResults.map(item => <li key={`${item.kind}:${item.id}`}><span>{item.title}</span><span>{item.message}</span></li>)}</ul></div>}
    </section>}
    <div className="cm-personal-split" data-detail={!!selection}>
      <div className="cm-personal-list">
        {!showCandidates && <section className="cm-todo-ledger-section"><div className="cm-personal-section-title"><h2>{today && <IconList size={19} />}{today ? '今天及已逾期' : filter === 'done' ? '已完成事项' : '确认的事项'}</h2><span className="cm-personal-count">{todos.length} 项</span></div>
          <div className="cm-personal-ledger">{todos.map(todo => <div className="cm-personal-selectable" key={todo.id}>{!today && <input type="checkbox" aria-label={`选择待办：${todo.title}`} checked={bulkSelected.some(item => item.kind === 'todo' && item.id === todo.id)} disabled={!bulkEnabled || busy || bulkStale} onChange={() => toggleBulk('todo', todo)} />}<button type="button" className="cm-personal-row" aria-current={selected === todo.id ? 'true' : undefined} onClick={() => { setSelected(todo.id); setConfirmDismiss(null) }}>
            <span className="cm-personal-row-main"><span className="cm-personal-row-title">{todo.title}</span><span className="cm-personal-source-line">{sourceLine(todo.evidence, sourceAppName(todo.evidence))} · 负责人 {todo.owner}{todo.tracker && ` · 跟踪人 ${todo.tracker}`}</span><span className="cm-personal-source-line">反馈至 {todo.feedback_to || '未指定'}{todo.kind === 'supervise' ? ' · 我督办的' : ''}</span></span>
            <span className="cm-personal-row-status"><span>{todo.due_at ? formatTaskTime(todo.due_at) : '无截止时间'}</span><span className="cm-personal-tag" data-warning={todo.feedback_status === 'pending'}>{todo.handling_status === 'open' ? '待处理' : todo.feedback_status === 'pending' ? '已处理 · 待反馈' : '已完成'}</span></span>
          </button></div>)}</div>
          {!todos.length && <div className="cm-personal-empty"><h2>{today ? '今天没有临期事项' : '这个分类还没有事项'}</h2><p>{today ? '有截止时间且尚未完成的事项会显示在这里。没有截止时间的事项仍可在待办中查看。' : '聊天抽取结果先进入待整理，只有你确认后才成为正式待办。'}</p><button type="button" className="cm-p-link" onClick={() => navigate(today ? 'todos' : 'activity')}>{today ? '查看全部待办' : '设置聊天采集'}</button></div>}
        </section>}
        {listCandidates && <section className="cm-candidates-section" aria-label="待整理候选"><div className="cm-personal-section-title"><h2>{today && <IconChat size={19} />}从聊天中发现</h2><span className="cm-personal-count">{candidates.length} 项待确认</span></div>
          <p className="cm-personal-fieldnote" style={{ marginBottom: 14 }}>抽取可能误认责任人或时间；请核对原文后确认。不会自动变成待办或发出反馈。</p>
          <div className="cm-personal-ledger">{candidates.filter(item => `${item.title} ${item.owner} ${item.tracker || ''} ${item.evidence?.group || ''} ${item.evidence?.sender || ''} ${sourceAppName(item.evidence) || ''} ${item.evidence?.app_id || ''}`.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())).map(candidate => <div className="cm-personal-selectable" key={candidate.id}>{!today && <input type="checkbox" aria-label={`选择候选：${candidate.title}`} checked={bulkSelected.some(item => item.kind === 'candidate' && item.id === candidate.id)} disabled={!bulkEnabled || busy || bulkStale} onChange={() => toggleBulk('candidate', candidate)} />}<button type="button" className="cm-personal-row cm-personal-candidate" aria-current={selected === candidate.id ? 'true' : undefined} onClick={() => { setSelected(candidate.id); setConfirmDismiss(null) }}><span className="cm-personal-row-main"><span className="cm-personal-row-title">{candidate.title}</span><span className="cm-personal-source-line">{sourceLine(candidate.evidence, sourceAppName(candidate.evidence))}</span></span><span className="cm-personal-tag">核对并整理</span></button></div>)}</div>
          {!candidates.length && <p className="cm-personal-fieldnote">暂无待整理内容。<button type="button" className="cm-p-link" onClick={() => navigate('activity')}>查看采集范围</button></p>}
        </section>}
      </div>
      {selection ? <div className="cm-personal-detail" id={today ? undefined : 'cm-todo-review'} key={selection.id}>
        <div className="cm-personal-detail-top"><span className="cm-personal-tag">{isCandidate ? '候选 · 需要你确认' : '个人事项'}</span><button className="cm-p-link" type="button" onClick={() => setSelected(null)}>返回列表</button></div>
        <h2>{selection.title}</h2><SourceEvidence appName={sourceAppName(selection.evidence)} evidence={selection.evidence} connected={connected} sourceAvailable={!!selection.evidence?.source_id && snapshot!.sources.some(source => source.id === selection.evidence?.source_id && !source.deleted)} />
        <TaskEditor item={selection} busy={busy || !connected} onSave={async (task, revision) => {
          const saved = await mutate(isCandidate ? 'todo.confirm' : 'todo.update', isCandidate ? { candidate_id: selection.id, expected_revision: revision, task } : { todo_id: selection.id, expected_revision: revision, patch: task }, isCandidate ? '待办已确认并保存。' : '事项更改已保存。')
          if (saved) setSelected(null)
          return saved
        }} />
        {!isCandidate && <p className="cm-personal-fieldnote" style={{ marginTop: 16 }}>提醒：{reminderLabels[(selection as PersonalTodo).reminder.status]}{(selection as PersonalTodo).reminder.error ? ` · ${(selection as PersonalTodo).reminder.error}` : ''}。通知要求 Companion 持续运行，系统免打扰可能抑制通知。</p>}
        {isCandidate && <div className="cm-personal-save">{confirmDismiss === selection.id ? <><span className="cm-personal-fieldnote">忽略这条候选？不会删除来源记录。</span><button type="button" className="cm-p-button" disabled={busy || !connected} onClick={async () => { if (await mutate('todo.dismiss', { candidate_id: selection.id, expected_revision: selection.revision }, '候选已忽略。')) setSelected(null) }}>确认忽略</button><button type="button" className="cm-p-link" onClick={() => setConfirmDismiss(null)}>取消</button></> : <button type="button" className="cm-p-link" disabled={busy || !connected} onClick={() => setConfirmDismiss(selection.id)}>忽略候选</button>}</div>}
      </div> : null}
    </div>
  </>
}

function sourceLine(input: EvidenceInput, appName?: string): string { const evidence = displayEvidence(input); return [appName || evidence.app_id || '应用未识别', evidence.group || '群 / 对话未识别', evidence.sender || '提出人未识别'].join(' / ') }
function SourceEvidence({ evidence: input, connected, onSource, sourceAvailable = true, appName, autoLoad = false, resultVersion }: { resultVersion?: string; evidence: EvidenceInput; appName?: string; connected: boolean; onSource?: (source: NonNullable<ActivityReply['source']>) => void; sourceAvailable?: boolean; autoLoad?: boolean }) {
  const evidence = displayEvidence(input)
  const [source, setSource] = useState<ActivityReply['source']>(), [error, setError] = useState(''), [loading, setLoading] = useState(false)
  const abort = useRef<AbortController | null>(null)
  const sourceId = evidence.source_id
  const load = useCallback(async () => {
    abort.current?.abort(); setLoading(true); setError(''); const controller = new AbortController(); abort.current = controller
    try { const result = await requestActivity('activity.source', { source_id: sourceId }, controller.signal); if (!controller.signal.aborted && result.source?.id === sourceId) { setSource(result.source); onSource?.(result.source) } }
    catch (e) { if (!controller.signal.aborted) setError((e as Error).message) }
    finally { if (!controller.signal.aborted) setLoading(false) }
  }, [sourceId, onSource])
  useEffect(() => {
    setSource(undefined); setError(''); setLoading(false)
    if (autoLoad && connected && sourceAvailable && sourceId) void load()
    return () => abort.current?.abort()
  }, [load, sourceId, evidence.quote, sourceAvailable, connected, autoLoad, resultVersion])
  return <><p className="cm-personal-source-line">{sourceLine(evidence, appName || source?.app_name)}</p><dl><dt>消息时间</dt><dd>{evidence.message_time || '未识别，请核对原文'}</dd><dt>原始应用</dt><dd>{evidence.app_id || '未识别'}</dd></dl>
    <blockquote>{evidence.quote || (sourceId ? '没有引用文本，可核对保存的截图。' : '这条旧记录没有来源标识或引用文本。')}</blockquote>
    {evidence.context_quote && <blockquote>相邻消息 · {evidence.context_quote}</blockquote>}
    {evidence.action_quote && <p className="cm-personal-fieldnote">行动原文 · {evidence.action_quote}</p>}
    {evidence.deadline_text && <p className="cm-personal-fieldnote">原文截止时间 · {evidence.deadline_text}（请核对日期）</p>}
    <button type="button" className="cm-p-link" disabled={!connected || loading || !sourceId || !sourceAvailable} onClick={() => void load()}>{!sourceId ? '来源未知（旧记录）' : !sourceAvailable ? '来源已清理' : loading ? '读取来源中…' : source ? '重新读取来源' : '查看原始截图'}</button>
    {error && <p role="alert" className="cm-personal-fieldnote">{error}</p>}
    {sourceAvailable && source && <details open><summary className="cm-personal-source-line">{source.origin === 'manual_import' ? '导入于（原消息时间未知）' : '采集于'} {formatTaskTime(source.captured_at)} · {source.app_name || source.app_id}</summary>{source.image_data_url && /^data:image\/(?:jpeg|png|webp);base64,[A-Za-z0-9+/=]+$/.test(source.image_data_url) ? <img className="cm-personal-source-image" src={source.image_data_url} alt={`${source.app_name || '应用'}在${formatTaskTime(source.captured_at)}的来源截图`} /> : <p className="cm-personal-fieldnote">截图已清理或不可读取。</p>}<p className="cm-personal-fieldnote" style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', marginTop: 10 }}>{source.ocr_text || '暂无识别文字'}</p></details>}
  </>
}

function ManualScreenshotTodo({ sourceId, controller, connected }: { sourceId: string; controller: ActivityController; connected: boolean }) {
  const [editing, setEditing] = useState(false)
  const { snapshot, busy, mutate } = controller
  return <div><button type="button" className="cm-p-link" onClick={() => setEditing(value => !value)}>{editing ? '取消补录' : '手动补录待办'}</button>
    {editing && snapshot && <TaskEditor item={{ id: sourceId, revision: snapshot.revision, created_at: '', title: '', owner: '', due_at: null,
      feedback_to: '', feedback_required: false, status: 'pending', evidence: { source_id: sourceId, app_id: 'manual.screenshot', group: '', sender: '', message_time: '', quote: '' } }}
      busy={busy || !connected} onSave={async (task, revision) => {
        const saved = await mutate('todo.create', { source_id: sourceId, expected_revision: revision, task }, '手动录入的待办已保存。')
        if (saved) setEditing(false)
        return saved
      }} />}
  </div>
}

function TaskEditor({ item, busy, onSave }: { item: PersonalTodo | TodoCandidate; busy: boolean; onSave: (task: Record<string, unknown>, revision: number) => Promise<boolean> }) {
  const candidate = 'status' in item
  const revision = useRef(item.revision)
  const [title, setTitle] = useState(item.title), [owner, setOwner] = useState(item.owner)
  const [tracker, setTracker] = useState(item.tracker || '')
  const initialDates = useRef({ due: datetimeInput(item.due_at), remind: datetimeInput(candidate ? null : item.remind_at) })
  const [due, setDue] = useState(initialDates.current.due), [remind, setRemind] = useState(initialDates.current.remind)
  const [feedbackTo, setFeedbackTo] = useState(item.feedback_to), [feedbackRequired, setFeedbackRequired] = useState(item.feedback_required)
  const [kind, setKind] = useState(candidate ? 'own' : item.kind)
  const [handlingDone, setHandlingDone] = useState(!candidate && item.handling_status === 'done')
  const [feedbackDone, setFeedbackDone] = useState(!candidate && item.feedback_status === 'done')
  const [error, setError] = useState('')
  const stale = revision.current !== item.revision
  return <form onSubmit={async event => {
    event.preventDefault(); setError('')
    if (stale) { setError('这条事项已在其他界面更改；请返回列表重新打开，再核对草稿。'); return }
    try {
      await onSave({ title: title.trim(), owner: owner.trim(), tracker: tracker.trim(), ...taskDatePatch(candidate, initialDates.current, { due, remind }), feedback_to: feedbackTo.trim(), feedback_required: feedbackRequired, kind, ...(!candidate ? { handling_status: handlingDone ? 'done' : 'open', feedback_status: !feedbackRequired ? 'not_required' : feedbackDone ? 'done' : 'pending' } : {}) }, revision.current)
    } catch { setError('日期无效，请重新核对。') }
  }}>
    <div className="cm-personal-form"><label className="cm-personal-wide">事项内容<input value={title} onChange={e => setTitle(e.target.value)} maxLength={300} required disabled={busy} /></label><label>负责人<input value={owner} onChange={e => setOwner(e.target.value)} maxLength={200} placeholder="核对后填写" required disabled={busy} /></label>
      <label>跟踪人<input value={tracker} onChange={e => setTracker(e.target.value)} maxLength={200} placeholder="负责跟进进度的人" disabled={busy} /></label><label>事项归类<select value={kind} onChange={e => setKind(e.target.value as PersonalTodo['kind'])} disabled={busy}><option value="own">我的待办</option><option value="supervise">我督办的</option></select></label>
      <label>截止时间<input type="datetime-local" value={due} onChange={e => setDue(e.target.value)} disabled={busy} /></label><label>提醒时间<input type="datetime-local" value={remind} onChange={e => setRemind(e.target.value)} disabled={busy} /></label>
      <p className="cm-personal-fieldnote cm-personal-wide">时间按当前设备时区（{Intl.DateTimeFormat().resolvedOptions().timeZone}）填写；空白表示不设置。</p>
      <label className="cm-personal-check cm-personal-wide"><input type="checkbox" checked={feedbackRequired} onChange={e => setFeedbackRequired(e.target.checked)} disabled={busy} />处理后需要反馈</label>
      <label className="cm-personal-wide">反馈给谁 / 在哪里反馈<input value={feedbackTo} onChange={e => setFeedbackTo(e.target.value)} maxLength={200} placeholder="例如：回项目群 @提出人，附方案链接" disabled={busy} /></label>
    </div>
    {!candidate && <div className="cm-personal-progress"><label><input type="checkbox" checked={handlingDone} onChange={e => setHandlingDone(e.target.checked)} disabled={busy} />处理已完成</label><label><input type="checkbox" checked={feedbackDone} onChange={e => setFeedbackDone(e.target.checked)} disabled={busy || !feedbackRequired} />已向来源反馈</label><p className="cm-personal-fieldnote">此处只记录你的确认，不会向聊天软件发送消息。</p></div>}
    {stale && <p role="alert" className="cm-personal-fieldnote">此事项已有更新。草稿保留；请返回列表重新打开后核对。</p>}{error && <p role="alert">{error}</p>}
    <div className="cm-personal-save"><span className="cm-personal-fieldnote">{candidate ? '确认后才建立正式事项和提醒。' : '分别核对处理与反馈状态。'}</span><button type="submit" className="cm-p-button cm-p-primary" disabled={busy || stale || !owner.trim() || !title.trim()}>{busy ? '等待后台确认…' : candidate ? '确认并加入待办' : '保存更改'}</button></div>
  </form>
}

function ActivityPanel({ controller, connected }: { controller: ActivityController; connected: boolean }) {
  const { snapshot, busy, mutate } = controller
  const [editing, setEditing] = useState(false), [deleteConfirm, setDeleteConfirm] = useState(false)
  const [sourceId, setSourceId] = useState<string | null>(null)
  const [visibleSources, setVisibleSources] = useState(30)
  // One confirmed retry for a saved manual screenshot, bound to the receiver the user saw.
  const [retryFor, setRetryFor] = useState<string | null>(null), [seenReceiver, setSeenReceiver] = useState('')
  const [retryNotice, setRetryNotice] = useState('')
  const sourceDetail = useRef<HTMLElement | null>(null)
  useEffect(() => { sourceDetail.current?.scrollIntoView?.({ block: 'nearest' }) }, [sourceId])
  const [loadedSource, setLoadedSource] = useState<ActivityReply['source']>(), [manual, setManual] = useState(false)
  const runtime = snapshot!.runtime, config = snapshot!.config
  const nativePicker = runtime.native_window_picker === true && runtime.fixed_window_supported === true
  const pickerGrant = nativePicker ? { expected_revision: snapshot!.revision, user_gesture: true } : {}
  const bindings = config.fixed_windows || []
  const bindable = (config.chat_scopes || []).filter(scope => scope.profiles.length && config.allowed_apps.includes(scope.app_id))
  const imageMode = (config.extraction_mode || 'ocr') !== 'ocr'
  const extractionAllowed = imageMode ? config.image_ai_enabled : config.ocr_ai_enabled
  const receiver = runtime.model_receiver_id, targetUnavailable = runtime.model_unavailable
  const source = snapshot!.sources.find(item => item.id === sourceId)
  useEffect(() => {
    if (!retryFor) return
    if (receiver !== seenReceiver) {
      setRetryFor(null)
      setRetryNotice(receiver ? '处理目标已变化，本次未发送。请核对后重新确认。' : '处理目标已不可用，本次未发送。')
    }
  }, [retryFor, receiver, seenReceiver])
  useEffect(() => {
    if (!retryFor || !targetUnavailable) return
    setRetryFor(null)
    setRetryNotice('处理目标已不可用，本次未发送。')
  }, [retryFor, targetUnavailable])
  function startManualRetry(id: string) {
    setRetryNotice('')
    if (targetUnavailable) { setRetryNotice(unavailableTargetMessage(targetUnavailable)); return }
    if (!receiver) { setRetryNotice('当前 Companion 未提供处理目标指纹，无法在来源列表内确认。请更新 Companion，或前往应用与隐私设置授权待办识别。'); return }
    setSeenReceiver(receiver); setRetryFor(id)
  }
  function cancelManualRetry() {
    setRetryFor(null); setRetryNotice('已取消，本次未发送。')
  }
  async function confirmManualRetry(id: string) {
    setRetryFor(null); setRetryNotice('')
    const saved = await mutate('activity.analyze', { source_id: id, queue_only: true, expected_model_target: seenReceiver, once: true }, '已重新提交识别。')
    if (!saved) setRetryNotice('本次重试未确认提交，请核对处理目标后重试。')
  }
  const status = !controller.snapshotCurrent ? '采集状态待确认' : !runtime.supported ? '当前环境仅支持主动导入截图' : runtime.scanning ? '正在检查窗口' : config.enabled && !runtime.running ? '采集后台未运行' : config.enabled ? '采集已开启' : '采集已暂停'
  return <>
    <div className="cm-personal-config"><div className="cm-personal-section-title"><h2>{status}</h2><button type="button" className="cm-p-button" disabled={!connected || busy || !runtime.supported || !config.enabled && (nativePicker ? !bindings.some(b => !b.paused) : !config.allowed_apps.length)} onClick={() => void mutate('activity.configure', { ...(!config.enabled && pickerGrant), expected_revision: snapshot!.revision, patch: { enabled: !config.enabled } }, config.enabled ? '已暂停后续采集。' : '采集已开启，请核对当前采集范围。')}>{config.enabled ? '暂停采集' : '开启采集'}</button></div>
      <p className="cm-personal-fieldnote">{runtime.coverage}</p><p className="cm-personal-fieldnote">{runtime.platform_note}</p>
      <div className="cm-personal-runtime"><div><span>最近新增截图</span><strong>{formatTaskTime(runtime.last_success_at || snapshot?.sources[0]?.captured_at || null)}</strong></div><div><span>最近检查</span><strong>{formatTaskTime(runtime.last_scan_at)}</strong></div><div><span>指定应用</span><strong>{config.allowed_apps.length} 个 · 每 {config.interval_ms / 1000} 秒检查 · 可设为 3 秒</strong></div><div><span>已保存来源</span><strong>{snapshot!.sources.length} 张 · {(snapshot!.sources.reduce((total, item) => total + item.bytes, 0) / 1024 / 1024).toFixed(1)} MiB</strong></div></div>
      {controller.snapshotCurrent && runtime.error && <p role="alert">采集未完成：{runtime.error}</p>}
      {connected && controller.snapshotCurrent && config.enabled && runtime.scope_note && <p role="status" className="cm-personal-fieldnote">{runtime.scope_note}</p>}
      {connected && controller.snapshotCurrent && config.enabled && !runtime.running && <p role="status" className="cm-personal-fieldnote">采集后台当前未运行，请重新启动 Companion 或稍后重新查看。</p>}
      {connected && controller.snapshotCurrent && config.enabled && runtime.running && runtime.status === 'no_visible_allowed_window' && <p role="status" className="cm-personal-fieldnote">本次未能安全完成前台窗口采集，未保存截图。请确认选择的是对应应用，并在检查期间保持目标窗口处于前台。</p>}
      {connected && controller.snapshotCurrent && config.enabled && runtime.running && runtime.status === 'unchanged' && <p role="status" className="cm-personal-fieldnote">已检查窗口，截图或识别文字与已有来源重复，因此没有新增截图。</p>}
      {nativePicker ? <p className="cm-personal-fieldnote">仅使用本机 OCR。需要提取待办时，可打开来源并单独确认本次模型请求。</p> : <p className="cm-personal-fieldnote">处理方式：{runtime.model_target || 'OCR 文本 → 主对话模型'}。{extractionAllowed ? imageMode ? '已授权截图处理；新截图直接生成待办候选。' : '已授权 OCR 文本抽取；原始截图留在本机。' : '尚未授权当前处理目标；请在应用与隐私设置中核对。'}</p>}
      <div className="cm-personal-actions" style={{ marginTop: 16 }}><button type="button" className="cm-p-button" disabled={busy || !connected} onClick={() => setEditing(value => !value)}>{editing ? '收起设置' : '设置应用与隐私'}</button><button type="button" className="cm-p-button" disabled={!connected || busy || !runtime.supported || !config.enabled} onClick={() => void mutate('activity.scan', {}, '本次采集请求已完成，请核对最近成功时间与待整理事项。')}>{busy ? '等待后台…' : '现在检查一次'}</button></div>
      {(runtime.fixed_window_supported || bindings.length > 0) && <section className="cm-personal-config-section">
        <h2>{nativePicker ? '本次连接的固定窗口' : bindings.length ? '固定可见窗口' : '跟随前台聊天'}</h2>
        <p className="cm-personal-fieldnote">{nativePicker ? '在设置中校准标题与聊天内容并保存，再选择窗口并开启采集。仅在所选应用位于前台时检查。编辑范围、暂停或重新绑定后需要再次开启。' : '固定后只轮流检查所选窗口。多显示器采集处于试验阶段。切到其他应用后仍会记录已校准的对话。请先在应用与隐私设置中保存对话范围。'}</p>
        {bindings.map(binding => {
          const receipt = runtime.fixed_window_status?.[binding.id]
          return <div className="cm-personal-source-entry" key={binding.id}>
            <span>{binding.title}<br /><small>{binding.paused ? '此窗口已暂停' : receipt?.reason || receipt?.status || '请重新选择窗口'}{receipt?.display && ' · 显示器 ' + receipt.display}
              {receipt?.last_checked_at && ' · 最近检查 ' + formatTaskTime(receipt.last_checked_at)}
              {receipt?.last_saved_at && ' · 最近新增 ' + formatTaskTime(receipt.last_saved_at)}</small></span>
            {runtime.fixed_window_supported && <button className="cm-p-link" disabled={!connected || busy} onClick={() => void mutate('activity.pause_window', { binding_id: binding.id, paused: !binding.paused }, binding.paused ? '已恢复此窗口检查。' : '已暂停此窗口检查。')}>{binding.paused ? '恢复检查' : '暂停此窗'}</button>}
            {runtime.fixed_window_supported && <button className="cm-p-link" disabled={!connected || busy} onClick={() => void mutate('activity.bind_window', { ...pickerGrant, binding_id: binding.id, app_id: binding.app_id }, '窗口已重新绑定。')}>重新选窗</button>}
            <button className="cm-p-link" disabled={!connected || busy} onClick={() => void mutate('activity.unbind_window', { binding_id: binding.id }, '固定窗口已移除。')}>{bindings.length === 1 ? '移除并暂停采集' : '移除窗口'}</button>
          </div>
        })}
        {runtime.fixed_window_supported && bindable.map(scope => <button key={scope.app_id} className="cm-p-button" disabled={!connected || busy || bindings.length >= 8}
          onClick={() => void mutate('activity.bind_window', { ...pickerGrant, app_id: scope.app_id }, '已固定所选窗口。')}>选择并固定窗口 · {scope.profiles[0].allowed_titles[0]}</button>)}
      </section>}
      {editing && <ActivityConfigEditor nativePicker={nativePicker} outputTokensDefault={runtime.image_output_tokens_default} modelTargetIds={runtime.model_target_ids} modelTargets={runtime.model_targets} platform={runtime.platform} autoSupported={runtime.supported} scopeSupported={runtime.chat_scope_supported ?? (runtime.platform === 'win32' && runtime.supported)} config={config} revision={snapshot!.revision} busy={busy || !connected} onSave={async (patch, expected_model_target, expectedRevision) => { if (!Number.isSafeInteger(expectedRevision) || expectedRevision < 0) throw new Error('未取得最新设置版本，请重新保存。'); const saved = await mutate('activity.configure', { expected_revision: expectedRevision, patch, ...(expected_model_target ? { expected_model_target } : {}) }, '采集设置已保存。'); if (saved) setEditing(false) }} />}
      <section className="cm-personal-config-section"><h2>保留与清理</h2><p className="cm-personal-fieldnote" style={{ margin: '12px 0' }}>来源最多保留 {config.retention_days} 天，容量上限 {config.max_storage_mb} MiB；清理截图与 OCR 后，已确认事项保留，引用原文也会移除。</p><p className="cm-personal-fieldnote">OCR 文本、来源信息和事项共享独立的 16 MiB 元数据上限；达到后会拒绝超额操作（QUOTA_EXCEEDED）。可先清理来源，再重试编辑或提醒，已确认事项会保留。</p>{deleteConfirm ? <div className="cm-personal-actions"><span className="cm-personal-fieldnote">删除全部截图、OCR 和未确认候选？此操作不可撤销。</span><button className="cm-p-button cm-p-danger" type="button" disabled={busy || !connected} onClick={async () => { if (await mutate('activity.delete', {}, '来源与未确认候选已清理；已确认事项保留。')) setDeleteConfirm(false) }}>确认清理来源</button><button className="cm-p-button" type="button" onClick={() => setDeleteConfirm(false)}>取消</button></div> : <button className="cm-p-button cm-p-danger" type="button" disabled={!connected || busy} onClick={() => setDeleteConfirm(true)}>清理全部来源</button>}</section>
    </div>
    <ImportScreenshot windowPicker={runtime.platform === 'win32' || runtime.platform === 'linux'} busy={busy || !connected} imageMode={imageMode} authorized={!!extractionAllowed} onImport={image_base64 => mutate('activity.import', { image_base64 }, imageMode ? extractionAllowed ? '截图抽取完成，请到待整理中核对候选。' : '截图已保存在本机。核对处理目标并授权后可抽取待办。' : '截图已在本机 OCR；未发送模型。请核对来源后整理待办，或单独点击抽取。')} />
    <RecentActivitySources localRetryOnly={!extractionAllowed} sources={snapshot!.sources} candidates={snapshot!.candidates} visibleCount={visibleSources} onMore={() => setVisibleSources(count => count + 30)}
      manualRetry={extractionAllowed ? undefined : { confirming: retryFor, receiver: runtime.model_target, busy, notice: retryNotice,
        onStart: startManualRetry, onConfirm: id => { void confirmManualRetry(id) }, onCancel: cancelManualRetry }}
      onAnalyze={connected && !busy && (extractionAllowed || !imageMode) ? id => { void mutate('activity.analyze', { source_id: id, queue_only: true }, '已提交识别，可在来源列表查看进度。') } : undefined} onSelect={id => { if (id === sourceId) { sourceDetail.current?.scrollIntoView?.({ block: 'nearest' }); return }; setSourceId(id); setLoadedSource(undefined); setManual(false) }} />
    {source && <section className="cm-personal-detail" ref={sourceDetail} key={source.id} style={{ maxWidth: 900, marginTop: 20 }}><div className="cm-personal-detail-top"><h2>采集来源</h2><span>{recognitionLabel(source.recognition, pendingCandidateCount(snapshot!.candidates, source.id))}</span><button className="cm-p-link" type="button" onClick={() => setSourceId(null)}>关闭来源</button></div><SourceEvidence appName={source.app_name} connected={connected} onSource={setLoadedSource} autoLoad resultVersion={source.recognition && ('completed_at' in source.recognition ? source.recognition.completed_at : source.recognition.status === 'saved' ? source.recognition.reason : undefined)} evidence={{ source_id: source.id, app_id: source.app_id, group: '', sender: '', message_time: '', quote: '' }} />
      <div className="cm-personal-actions" style={{ marginTop: 16 }}><button type="button" className="cm-p-button" disabled={busy || !connected || !loadedSource} onClick={() => setManual(value => !value)}>{manual ? '收起待办草稿' : '手动整理为待办'}</button><button type="button" className="cm-p-button" disabled={busy || !connected || !extractionAllowed} onClick={() => void mutate('activity.analyze', { source_id: source.id, queue_only: true }, '已提交识别，可在来源列表查看进度。')}>抽取待办</button></div>
      {!loadedSource && <p className="cm-personal-fieldnote">截图载入后即可手动整理。</p>}
      {!extractionAllowed && <p className="cm-personal-fieldnote">抽取前请在应用与隐私设置中核对模型和内容发送范围。</p>}
      {manual && loadedSource && <TaskEditor key={source.id} item={{ id: source.id, revision: snapshot!.revision, created_at: source.captured_at, title: '', owner: '', due_at: null, feedback_to: '', feedback_required: true, evidence: { source_id: source.id, app_id: source.app_id, group: '', sender: '', message_time: '', quote: loadedSource.ocr_text.slice(0, 2000) }, status: 'pending' }} busy={busy || !connected} onSave={async (task, revision) => { const saved = await mutate('todo.create', { source_id: source.id, expected_revision: revision, task }, '手动整理的待办已保存。'); if (saved) setManual(false); return saved }} />}
      </section>}
  </>
}

function ImportScreenshot({ busy, onImport, windowPicker, imageMode = false, authorized = false }: { imageMode?: boolean; authorized?: boolean; windowPicker?: boolean; busy: boolean; onImport: (image: string) => Promise<boolean> }) {
  const reader = useRef<FileReader | null>(null), alive = useRef(true)
  const [reading, setReading] = useState(false), [error, setError] = useState('')
  useEffect(() => { alive.current = true; return () => { alive.current = false; reader.current?.abort() } }, [])
  return <section className="cm-personal-config-section"><h2>主动导入截图</h2>
    <p className="cm-personal-fieldnote">适用于 Wayland、无法后台采集的环境，或只想整理一张截图。选择不超过 6 MiB 的 PNG。{imageMode ? authorized ? '按已授权目标直接识别并抽取待办。' : '仅保存在本机，授权后可抽取。' : '在本机 OCR，不会自动发送模型。'}来源标为用户导入，应用、群和消息时间均需核对。</p>
    {windowPicker && <WindowScreenshotImport busy={busy || reading} sendImage={imageMode && authorized} onImport={onImport} />}
    <label className="cm-personal-fieldnote" style={{ display: 'block', marginTop: 12 }}>{imageMode && authorized ? '选择 PNG 并抽取待办' : '选择 PNG 截图'}<input style={{ display: 'block', maxWidth: '100%', marginTop: 8 }} aria-label="主动导入 PNG 截图" type="file" accept="image/png,.png" disabled={busy || reading} onChange={event => {
      const file = event.currentTarget.files?.[0]; event.currentTarget.value = ''
      if (!file) return
      setError('')
      if (!file.size || file.size > 6 * 1024 * 1024 || file.type && file.type !== 'image/png') { setError('请选择非空且不超过 6 MiB 的 PNG 截图。'); return }
      reader.current?.abort(); const next = new FileReader(); reader.current = next; setReading(true)
      const done = () => { if (alive.current && reader.current === next) setReading(false) }
      next.onerror = () => { if (alive.current) setError('无法读取所选截图。'); done() }
      next.onabort = done
      next.onload = async () => {
        if (!alive.current || reader.current !== next) return
        try {
          if (typeof next.result !== 'string' || !next.result.startsWith('data:image/png;base64,')) throw new Error('PNG 数据无效')
          await onImport(next.result.slice(next.result.indexOf(',') + 1))
        } catch { if (alive.current) setError('截图处理未确认，请核对后台连接和所选模型。') }
        finally { done() }
      }
      next.readAsDataURL(file)
    }} /></label>{reading && <p role="status">{imageMode && authorized ? '正在识别截图与抽取待办…' : '正在导入截图…'}</p>}{error && <p role="alert">{error}</p>}
  </section>
}

function ActivityConfigEditor({ nativePicker = false, config, revision, busy, onSave, platform = 'darwin', autoSupported = true, scopeSupported = false, modelTargets, modelTargetIds, outputTokensDefault }: { nativePicker?: boolean; modelTargetIds?: Record<string, string>; modelTargets?: Record<string, string>; platform?: string; autoSupported?: boolean; scopeSupported?: boolean; outputTokensDefault?: number; config: ActivityConfig; revision: number; busy: boolean; onSave: (patch: Partial<ActivityConfig>, expectedModelTarget: string | undefined, expectedRevision: number) => Promise<void> }) {
  const baseline = useRef(JSON.stringify([config, modelTargetIds]))
  const saveRequest = useRef<AbortController | null>(null), live = useRef(true), saving = useRef(false)
  const busyNow = useRef(busy); busyNow.current = busy
  const [checking, setChecking] = useState(false)
  useEffect(() => { live.current = true; return () => { live.current = false; saveRequest.current?.abort() } }, [])
  useEffect(() => {
    const lost = (message: { type?: unknown; state?: unknown }) => {
      if (message.type === 'thread.mutation.connection' && (message.state === 'disconnected' || message.state === 'connecting')) saveRequest.current?.abort()
    }
    chrome.runtime.onMessage.addListener(lost)
    return () => chrome.runtime.onMessage.removeListener(lost)
  }, [])
  useEffect(() => { if (busy) saveRequest.current?.abort() }, [busy])
  const displayedTargets = useRef({ labels: modelTargets, ids: modelTargetIds })
  const [apps, setApps] = useState(config.allowed_apps.join('\n')), [interval, setIntervalValue] = useState(config.interval_ms / 1000), [days, setDays] = useState(config.retention_days), [storage, setStorage] = useState(config.max_storage_mb), [ai, setAi] = useState(config.ocr_ai_enabled)
  const [mode, setMode] = useState(config.extraction_mode || 'ocr'), [imageAi, setImageAi] = useState(config.image_ai_enabled === true)
  const [titleAi, setTitleAi] = useState(config.title_ai_enabled === true)
  const [outputTokens, setOutputTokens] = useState(config.image_output_tokens || 0)
  const [extractionPrompt, setExtractionPrompt] = useState(config.extraction_prompt ?? '')
  const [modelUrl, setModelUrl] = useState(config.dedicated_vision?.base_url || ''), [modelName, setModelName] = useState(config.dedicated_vision?.model_name || ''), [modelKey, setModelKey] = useState(''), [modelProtocol, setModelProtocol] = useState(config.dedicated_vision?.protocol || 'openai')
  const [language, setLanguage] = useState(config.ocr_language || 'zh-Hans')
  const [chatScopes, setChatScopes] = useState(config.chat_scopes || [])
  const [error, setError] = useState('')
  const [runningApps, setRunningApps] = useState<ActivityApp[] | null>(null), [loadingApps, setLoadingApps] = useState(false), [appsError, setAppsError] = useState('')
  const [page, setPage] = useState(1), [appSearch, setAppSearch] = useState('')
  const knownAppNames = useRef(new Map<string, string>())
  const appsRequest = useRef<AbortController | null>(null)
  useEffect(() => () => appsRequest.current?.abort(), [])
  const selectedApps = [...new Set(apps.split(/[\n,]/).map(app => app.trim()).filter(Boolean))]
  const choices: ActivityApp[] = [...(runningApps || []), ...selectedApps.filter(app => !runningApps?.some(choice => choice.app_id === app)).map(app_id => ({ app_id, app_name: knownAppNames.current.get(app_id) || app_id }))]
  const nameCounts = new Map<string, number>()
  for (const app of choices) nameCounts.set(app.app_name, (nameCounts.get(app.app_name) || 0) + 1)
  const filteredChoices = choices.filter(app => !appSearch.trim() || matchesActivityAppSearch(app, appSearch))
  const pageCount = Math.max(1, Math.ceil(filteredChoices.length / 6))
  const pageChoices = filteredChoices.slice((page - 1) * 6, page * 6)
  useEffect(() => { setPage(1) }, [runningApps])
  useEffect(() => { setPage(current => Math.min(current, pageCount)) }, [pageCount])
  async function loadApps() {
    appsRequest.current?.abort(); const controller = new AbortController(); appsRequest.current = controller
    setLoadingApps(true); setAppsError('')
    try { const reply = await requestActivity('activity.apps', {}, controller.signal); if (!controller.signal.aborted) { const found = reply.apps || []; const names = new Map(found.map(app => [app.app_id, app.app_name])); for (const app of selectedApps) if (!names.has(app) && knownAppNames.current.has(app)) names.set(app, knownAppNames.current.get(app)!); knownAppNames.current = names; setRunningApps(found) } }
    catch (e) { if (!controller.signal.aborted) setAppsError((e as Error).message) }
    finally { if (!controller.signal.aborted) setLoadingApps(false) }
  }
  async function submit(event: { preventDefault(): void }) {
    event.preventDefault()
    if (saving.current || busyNow.current) return
    setError('')
    if (JSON.stringify([config, modelTargetIds]) !== baseline.current) { setError('设置或图像处理目标已变化，请收起并重新打开设置后核对；草稿保留。'); return }
    const allowed = [...new Set(apps.split(/[\n,]/).map(app => app.trim()).filter(Boolean))]
    if (allowed.length > 20 || allowed.some(app => !/^[A-Za-z0-9][A-Za-z0-9.-]{2,199}$/.test(app) || /^(?:win|linux)\./.test(app) && !/^(?:win|linux)\.[a-f0-9]{64}$/.test(app))) { setError('请填写有效应用标识，每行一个，最多 20 个。'); return }
    const controller = new AbortController(); saveRequest.current = controller; saving.current = true; setChecking(true)
    try {
      const reply = await requestActivity('activity.state', {}, controller.signal), fresh = reply.state!
      if (!live.current || controller.signal.aborted || busyNow.current) return
      if (JSON.stringify([fresh.config, fresh.runtime.model_target_ids]) !== baseline.current) throw new Error('设置或图像处理目标已变化，请收起并重新打开设置后核对；草稿保留。')
      await onSave({ ...(scopeSupported ? { chat_scopes: chatScopes } : {}), allowed_apps: allowed, interval_ms: interval * 1000, retention_days: days, max_storage_mb: storage, ocr_ai_enabled: ai, ocr_language: language, extraction_mode: mode,
        ...(outputTokens !== (config.image_output_tokens || 0) ? { image_output_tokens: outputTokens } : {}),
        ...(extractionPrompt !== (config.extraction_prompt ?? '') ? { extraction_prompt: extractionPrompt } : {}),
        title_ai_enabled: (mode === 'vision' || mode === 'dedicated') && titleAi, image_ai_enabled: mode !== 'ocr' && imageAi, ...(mode === 'dedicated' ? { dedicated_vision: { base_url: modelUrl.trim(), model_name: modelName.trim(), api_key: modelKey, protocol: modelProtocol } } : {}) }, displayedTargets.current.ids?.[mode], fresh.revision)
    } catch (e) { if (live.current && !controller.signal.aborted) setError((e as Error).message) }
    finally { if (saveRequest.current === controller) { saveRequest.current = null; saving.current = false; if (live.current) setChecking(false) } }
  }
  return <form onSubmit={event => { void submit(event) }}><div className="cm-personal-form">{!nativePicker && <section className="cm-personal-wide cm-personal-app-picker" aria-label="选择记录应用"><div className="cm-personal-section-title"><h2>允许记录的应用</h2><span className="cm-personal-count">已选择 {selectedApps.length} / 20 个</span></div><p className="cm-personal-fieldnote">{platform === 'win32' ? '读取运行进程（含后台程序）；最小化、隐藏或暂无窗口时仍可选择。列表出现不等于当前可以采集。' : '点击后读取本机正在运行的应用名称。'}勾选只修改草稿，保存后仍需单独开启采集。</p><button type="button" className="cm-p-button" disabled={busy || checking || loadingApps || !autoSupported} onClick={() => void loadApps()}>{loadingApps ? '读取应用列表…' : '选择正在运行的应用'}</button>
      {choices.length > 0 && <><label>搜索应用或身份<input type="search" aria-label="搜索运行应用" value={appSearch} onChange={event => { setAppSearch(event.target.value); setPage(1) }} placeholder="微信、企微、钉钉、飞书、QQ 或进程名称" disabled={busy || checking} /></label><div className="cm-personal-app-choices">{pageChoices.map(app => <label key={app.app_id} className="cm-personal-check"><input type="checkbox" checked={selectedApps.includes(app.app_id)} disabled={busy || checking || selectedApps.length >= 20 && !selectedApps.includes(app.app_id)} onChange={event => { setApps(event.target.checked ? [...new Set([...selectedApps, app.app_id])].join('\n') : selectedApps.filter(id => id !== app.app_id).join('\n')) }} /><span>{app.app_name}{app.window_state && <span className="cm-personal-fieldnote"> · {appWindowLabels[app.window_state]}</span>}{(nameCounts.get(app.app_name) || 0) > 1 && <span className="cm-personal-fieldnote"> · {app.app_id}</span>}{runningApps !== null && !runningApps.some(choice => choice.app_id === app.app_id) && <span className="cm-personal-fieldnote"> · 已选择，当前列表未发现</span>}</span></label>)}</div><div className="cm-personal-actions" aria-label="应用候选分页"><button type="button" className="cm-p-button" disabled={busy || checking || page <= 1} onClick={() => setPage(current => Math.max(1, current - 1))}>上一页</button><span className="cm-personal-count">第 {page} / {pageCount} 页 · 共 {filteredChoices.length} 个应用</span><button type="button" className="cm-p-button" disabled={busy || checking || page >= pageCount} onClick={() => setPage(current => Math.min(pageCount, current + 1))}>下一页</button></div></>}
      {choices.length > 0 && !filteredChoices.length && <p className="cm-personal-fieldnote">没有匹配的应用；已有选择保留。</p>}{runningApps?.length === 0 && <p className="cm-personal-fieldnote">当前没有可选择的应用。请先打开目标聊天应用再刷新列表；已有选择保留。</p>}{appsError && <p role="alert" className="cm-personal-fieldnote">{appsError} 已有选择和草稿保留；可使用高级设置填写应用标识。</p>}
      <details className="cm-personal-advanced"><summary>高级设置：手动填写应用标识</summary><label>{platform === 'darwin' ? '应用 bundle ID（每行一个）' : '应用身份摘要（请从上方应用列表选择）'}<textarea value={apps} onChange={e => setApps(e.target.value)} placeholder={platform === 'darwin' ? 'com.tencent.xinWeChat\ncom.alibaba.DingTalkMac' : '通过应用选择器生成 win. 或 linux. 标识'} disabled={busy || checking} /></label></details></section>}{scopeSupported && <ChatScopeEditor nativePicker={nativePicker} modelTitleCheck={titleAi} appIds={selectedApps} apps={choices} scopes={chatScopes} language={language} busy={busy || checking} onChange={scopes => { setChatScopes(scopes); if (nativePicker) setApps(scopes.map(scope => scope.app_id).join('\n')) }} />}<p className="cm-personal-fieldnote cm-personal-wide">只支持前台应用当前可见窗口；密码管理器和系统敏感界面始终排除。不会打开、切换或滚动聊天。</p><label>最短检查间隔（秒）<input type="number" min={3} max={600} step={1} value={interval} onChange={e => setIntervalValue(Number(e.target.value))} disabled={busy || checking} required /><span className="cm-personal-fieldnote">最短 3 秒；上一轮采集或识别未完成时等待，不并发。处理较慢时实际间隔会增加。</span></label><label>保留天数<input type="number" min={1} max={90} step={1} value={days} onChange={e => setDays(Number(e.target.value))} disabled={busy || checking} required /></label><label>截图存储上限（MiB）<input type="number" min={16} max={10240} step={1} value={storage} onChange={e => setStorage(Number(e.target.value))} disabled={busy || checking} required /></label>
    <label>本地 OCR 语言<select value={language} onChange={e => setLanguage(e.target.value as typeof language)} disabled={busy || checking}><option value="zh-Hans">简体中文</option><option value="zh-Hant">繁体中文</option><option value="en-US">英语</option></select></label><p className="cm-personal-fieldnote">需安装相应系统 OCR / Tesseract 语言包；不会自动下载。Windows、Linux 应用标识由实际进程映像生成。</p>
    {!nativePicker && <><label className="cm-personal-wide">待办识别模型<select value={mode} onChange={e => { setMode(e.target.value as typeof mode); setImageAi(false); setTitleAi(false) }} disabled={busy || checking}>
      <option value="ocr">本机 OCR + 主对话模型</option><option value="vision">复用图像识别配置</option><option value="dedicated">单独配置图像模型</option><option value="qwen">本机 Qwen3-VL</option>
    </select></label>
    <label className="cm-personal-wide">自定义待办抽取提示词（可选）
      <textarea value={extractionPrompt} onChange={e => setExtractionPrompt(e.target.value)} maxLength={2000} rows={3} disabled={busy || checking} placeholder="例如：我在群里的昵称是小林。只提取明确交给我的任务，优先关注需要在群里反馈结果的事项。" />
      <span className="cm-personal-fieldnote">最多 2000 字符。抽取时随请求交给所选模型，留空使用默认规则。</span>
    </label></>}
    {(mode === 'vision' || mode === 'dedicated') && <label>图像输出上限（Token）<input type="number" min={1} max={128000} step={1} value={outputTokens || ''} placeholder={`留空时按截图待办默认 ${outputTokensDefault || 8000}`} onChange={e => setOutputTokens(Number(e.target.value))} disabled={busy || checking} /></label>}
    {mode === 'dedicated' && <><label>图像模型协议<select value={modelProtocol} onChange={e => { setModelProtocol(e.target.value as typeof modelProtocol); setImageAi(false); setTitleAi(false) }} disabled={busy || checking}><option value="openai">OpenAI 兼容</option><option value="anthropic">Anthropic Messages</option></select></label><label>模型名称<input required value={modelName} onChange={e => { setModelName(e.target.value); setImageAi(false); setTitleAi(false) }} disabled={busy || checking} /></label><label className="cm-personal-wide">服务地址<input type="url" required value={modelUrl} onChange={e => { setModelUrl(e.target.value); setImageAi(false); setTitleAi(false) }} placeholder="https://模型服务地址/v1" disabled={busy || checking} /></label><label className="cm-personal-wide">专用 API Key<input type="password" autoComplete="new-password" value={modelKey} onChange={e => { setModelKey(e.target.value); setImageAi(false); setTitleAi(false) }} placeholder={config.dedicated_vision?.api_key_set ? '已配置，留空保持不变' : '本机服务可留空；云端请填写'} disabled={busy || checking} /></label></>}
    {mode !== 'ocr' && <><p className="cm-personal-fieldnote cm-personal-wide">{mode === 'qwen' ? `${displayedTargets.current.labels?.qwen || '本机 Qwen3-VL'}。截图、识别文字与待办抽取均在本机处理，使用已下载权重和 Python 环境；无需开启电脑点击定位。` : mode === 'dedicated' ? `截图将交给 ${modelUrl || '待配置端点'} 的 ${modelName || '待配置模型'} 处理。` : `截图处理目标：${displayedTargets.current.labels?.vision || '请先保存并核对图像识别配置'}。`}模型失败时保留来源供重试，不自动切换云端。</p><label className="cm-personal-check cm-personal-wide"><input type="checkbox" checked={imageAi} onChange={e => setImageAi(e.target.checked)} disabled={busy || checking} />允许所选图像模型读取聊天截图并提出待办候选。截图可能包含个人或企业信息；更换处理目标后需重新授权。</label></>}
    {scopeSupported && (mode === 'vision' || mode === 'dedicated') && <label className="cm-personal-check cm-personal-wide"><input type="checkbox" checked={titleAi} onChange={e => setTitleAi(e.target.checked)} disabled={busy || checking} />允许所选图像模型辅助核验聊天标题。本机 OCR 无法匹配时，仅发送框选的标题图片，其中可能出现其他群或联系人的名字。请只框标题文字。正文识别需另行授权。</label>}
    {!nativePicker && mode === 'ocr' && <label className="cm-personal-check cm-personal-wide"><input type="checkbox" checked={ai} onChange={e => setAi(e.target.checked)} disabled={busy || checking} />允许将截图识别出的 OCR 文本发送给当前配置的模型，用于理解聊天并提出待办候选。聊天内容可能包含个人或企业信息。</label>}<p className="cm-personal-fieldnote cm-personal-wide">正式待办与提醒均需你核对确认。保存范围后仍需单独开启自动采集；暂停后仍可主动导入截图。</p></div>{error && <p role="alert">{error}</p>}<div className="cm-personal-save"><button type="submit" className="cm-p-button cm-p-primary" disabled={busy || checking}>{checking ? '正在核对并保存…' : '保存范围与隐私设置'}</button></div></form>
}

function MaterialsPanel({ openResource }: { openResource: (panel: ContextPanelId) => void }) {
  const [query, setQuery] = useState('')
  const groups = resourceDirectory(query)
  return <>
    <label className="cm-directory-search">
      <IconSearch size={17} />
      <input type="search" value={query} onChange={e => setQuery(e.target.value)}
        aria-label="查找资料与工具" placeholder="查找工具，例如专家、纪要、日志…"
        onKeyDown={e => {
          if (e.nativeEvent.isComposing) return
          if (e.key === 'Enter' && groups.length === 1 && groups[0].ids.length === 1) {
            e.preventDefault()
            openResource(groups[0].ids[0])
          }
        }} />
    </label>
    {groups.length === 0 && <p role="status">没有匹配的工具。<button type="button" className="cm-p-link" onClick={() => setQuery('')}>显示全部</button></p>}
    <div className="cm-personal-materials">{groups.map(group =>
      <section key={group.title} className="cm-personal-material" aria-label={group.title}>
        <h2>{group.title}</h2>
        {group.ids.map(id => {
          const tab = CONTEXT_PANEL_TABS.find(item => item.id === id)!
          return <button type="button" key={id} onClick={() => openResource(id)} aria-label={tab.label} aria-describedby={`tool-hint-${id}`}>
            <span className="cm-directory-icon"><tab.Icon size={18} /></span>
            <span><strong>{tab.label}</strong><small id={`tool-hint-${id}`}>{tab.hint}</small></span>
            <IconChevronRight size={15} />
          </button>
        })}
      </section>)}
    </div>
  </>
}
