import { useEffect, useRef, useState } from 'react'
import { TRANSLATION_SOURCES, TRANSLATION_TARGETS, type TranslationLanguage, type TranslationMode, type TranslationResult, type TranslationSource } from '../shared/mini/translation-contract'
import { requestMini, type MiniTarget } from '../utils/mini-request'
import { MiniTranslationNotice, MiniTranslationResult } from './MiniTranslationResult'

const preferenceKey = 'miniTranslationTargetLanguage'
const labels: Record<string, string> = {
  auto: '自动识别', 中文: '中文（含简繁）', English: '英语', 日本語: '日语', 한국어: '韩语',
  Français: '法语', Deutsch: '德语', Español: '西班牙语', 简体中文: '简体中文', 繁體中文: '繁体中文',
}
const ocrLabels: Record<string, string> = { 'zh-Hans': '简体中文', 'zh-Hant': '繁体中文', 'en-US': '英语' }
export function defaultTranslationLanguage(locale: string): TranslationLanguage {
  if (/^zh(?:-|$)/i.test(locale)) return /(?:^|-)(?:hant|tw|hk|mo)(?:-|$)/i.test(locale) ? '繁體中文' : '简体中文'
  const supported: Record<string, TranslationLanguage> = { en: 'English', ja: '日本語', ko: '한국어', fr: 'Français', de: 'Deutsch', es: 'Español' }
  return supported[locale.toLowerCase().split('-')[0]] || '简体中文'
}
const explain = (err: unknown) => err instanceof Error ? err.message : '请求失败，请重试'
type OcrState = { phase: 'idle' | 'reading' | 'done' | 'failed'; language?: string; notice?: string }

export function MiniTranslationPage({ screenshot, windowImage }: { screenshot: boolean; windowImage?: string }) {
  const [mode, setMode] = useState<TranslationMode>(screenshot ? 'layout' : 'text')
  const [from, setFrom] = useState<TranslationSource>('auto')
  const [to, setTo] = useState<TranslationLanguage>(() => defaultTranslationLanguage(navigator.language))
  const [prefsReady, setPrefsReady] = useState(false)
  const targetTouched = useRef(false)
  const [image, setImage] = useState(windowImage || '')
  const [claimError, setClaimError] = useState('')
  const [expanded, setExpanded] = useState(false)
  const [draft, setDraft] = useState('')
  const [ocr, setOcr] = useState<OcrState>({ phase: 'idle' })
  const [ocrRetry, setOcrRetry] = useState(0)
  const ocrFinished = useRef(false)
  const [receiver, setReceiver] = useState<MiniTarget>()
  const [receiverError, setReceiverError] = useState('')
  const [receiverRetry, setReceiverRetry] = useState(0)
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<TranslationResult>()
  const [runError, setRunError] = useState('')
  const [runErrorCode, setRunErrorCode] = useState('')
  const [notice, setNotice] = useState('')
  const runRef = useRef<AbortController>()
  const claimRef = useRef<AbortController>()
  const receiverRef = useRef<AbortController>()
  const ocrRef = useRef<AbortController>()
  const title = screenshot ? '截图翻译' : '快速翻译'
  const words = screenshot && !windowImage && mode === 'text'

  function invalidate() {
    runRef.current?.abort()
    runRef.current = undefined
    setBusy(false)
    setResult(undefined)
    setRunError('')
    setRunErrorCode('')
    setNotice('')
  }

  useEffect(() => {
    document.title = title + ' · CMspark'
    let mounted = true
    void chrome.storage.local.get(preferenceKey).then(stored => {
      const saved = stored[preferenceKey]
      if (mounted && !targetTouched.current && TRANSLATION_TARGETS.some(value => value === saved)) setTo(saved)
    }).catch(() => {}).finally(() => { if (mounted) setPrefsReady(true) })
    function stopAll() {
      claimRef.current?.abort()
      receiverRef.current?.abort()
      ocrRef.current?.abort()
      runRef.current?.abort()
    }
    window.addEventListener('pagehide', stopAll)
    return () => { mounted = false; stopAll(); window.removeEventListener('pagehide', stopAll) }
  }, [title])

  useEffect(() => {
    if (!screenshot || windowImage) return
    const control = new AbortController()
    claimRef.current = control
    // StrictMode can replay a mount. Only the live document consumes the one-use ticket.
    queueMicrotask(async () => {
      if (control.signal.aborted) return
      try {
        const reply = await requestMini('claim', { action: 'translate_image', ticket: location.hash.slice(1) }, control.signal)
        if (!reply.ok || !reply.image_base64) throw new Error(reply.error || '截图已过期，请回到浮球重新框选')
        if (!control.signal.aborted) setImage(reply.image_base64)
      } catch (err) { if (!control.signal.aborted) setClaimError(explain(err)) }
    })
    return () => control.abort()
  }, [screenshot, windowImage])

  useEffect(() => {
    const control = new AbortController()
    receiverRef.current = control
    setReceiver(undefined)
    setReceiverError('')
    queueMicrotask(async () => {
      if (control.signal.aborted) return
      try {
        const reply = await requestMini('translation_target', { mode }, control.signal)
        if (!reply.ok || !reply.target) throw new Error(reply.error || '未取得模型接收方')
        if (!control.signal.aborted) setReceiver(reply.target)
      } catch (err) { if (!control.signal.aborted) setReceiverError(explain(err)) }
    })
    return () => control.abort()
  }, [mode, receiverRetry])

  useEffect(() => {
    if (!words || !image || ocrFinished.current) return
    const control = new AbortController()
    ocrRef.current = control
    setOcr({ phase: 'reading' })
    queueMicrotask(async () => {
      if (control.signal.aborted) return
      try {
        const reply = await requestMini('ocr', { image_base64: image }, control.signal)
        if (control.signal.aborted) return
        if (!reply.ok) throw new Error(reply.error || '本机文字识别失败')
        const text = reply.text || ''
        const cleanText = text.trim() ? text : ''
        ocrFinished.current = true
        setDraft(cleanText)
        setOcr({ phase: 'done', language: reply.ocr_language,
          notice: text.length >= 24000 ? '识别文字达到上限，请分段翻译或回到浮球缩小选区。' :
            cleanText ? undefined : '未识别到文字，可输入原文或回到浮球重新框选。' })
      } catch (err) {
        if (!control.signal.aborted) setOcr({ phase: 'failed', notice: explain(err).replace(/[。.\s]+$/, '') + '。可粘贴原文或重新识别。' })
      }
    })
    return () => control.abort()
  }, [words, image, ocrRetry])

  function changeMode(next: TranslationMode) {
    if (next === mode) return
    invalidate()
    ocrRef.current?.abort()
    receiverRef.current?.abort()
    setReceiver(undefined)
    setReceiverError('')
    setMode(next)
  }
  const canSubmit = prefsReady && !busy && !!receiver && !receiver.unavailable &&
    (mode === 'layout' ? !!image : ((!words || ocr.phase !== 'reading') && !!draft.trim() && draft.length <= 16000))
  async function submit() {
    if (!canSubmit || !receiver || runRef.current) return
    const control = new AbortController()
    runRef.current = control
    setBusy(true)
    setResult(undefined)
    setRunError('')
    setRunErrorCode('')
    setNotice('')
    try {
      const reply = await requestMini('translation_run', { mode, source_language: from, language: to, expected_target: receiver.id,
        ...(mode === 'text' ? { text: draft } : { image_base64: image }) }, control.signal)
      if (control.signal.aborted) return
      if (reply.target) setReceiver(reply.target)
      if (!reply.ok || !reply.translation) {
        setRunErrorCode(reply.error_code || '')
        throw new Error(reply.error || '未收到完整译文，请重试')
      }
      setResult(reply.translation)
    } catch (err) { if (!control.signal.aborted) setRunError(explain(err)) }
    finally {
      if (runRef.current === control) {
        runRef.current = undefined
        setBusy(false)
      }
    }
  }
  const detected = result?.detected && (labels[result.detected] || result.detected)

  return <main className="mini-tools mini-translation">
    <header><span className="mini-brand">CMspark Mini</span><h1>{title}</h1></header>
    <div className="mini-language-pair">
      <label>原文语言<select value={from} onChange={e => { invalidate(); setFrom(e.target.value as TranslationSource) }}>
        {TRANSLATION_SOURCES.map(value => <option key={value} value={value}>{labels[value]}</option>)}
      </select></label>
      <label>译为<select value={to} onChange={e => {
        invalidate()
        const language = e.target.value as TranslationLanguage
        targetTouched.current = true
        setTo(language)
        void chrome.storage.local.set({ [preferenceKey]: language }).catch(() => {})
      }}>
        {TRANSLATION_TARGETS.map(value => <option key={value} value={value}>{labels[value]}</option>)}
      </select></label>
    </div>
    <p className="mini-language-scope">{from !== 'auto' ? '只译' + (from === '中文' ? '中文' : labels[from]) + '，其他语言保留原文。' :
      detected && result?.status === 'translated' ? '识别为' + detected : '自动识别原文语言'}</p>
    {screenshot && <>
      {!windowImage && <div className="mini-translation-toggle" role="group" aria-label="截图处理方式">
        <button type="button" aria-pressed={mode === 'text'} onClick={() => changeMode('text')}>只译文字</button>
        <button type="button" aria-pressed={mode === 'layout'} onClick={() => changeMode('layout')}>保留版式</button>
      </div>}
      {image ? <div className="mini-selection">
        <button type="button" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>{expanded ? '收起原图' : '放大查看原图'}</button>
        <div className={expanded ? 'mini-selection-full' : 'mini-selection-thumb'}><img src={'data:image/png;base64,' + image} alt={windowImage ? '所选窗口截图' : '框选的原图'} /></div>
      </div> : claimError ? <p role="alert">{claimError.replace(/[。.\s]+$/, '')}。{mode === 'layout'
        ? '请回到浮球重新框选截图，或切换「只译文字」手动输入原文（仅发送文本）。'
        : '如需截图翻译请回到浮球重新框选；当前可直接在下方输入或粘贴原文，按纯文本翻译发送（不携带原图）。'}</p> : <p role="status">正在领取选区…</p>}
    </>}
    {mode === 'text' && <>
      <label htmlFor="mini-translation-input">{words && image ? '识别原文' : '原文'}</label>
      <textarea id="mini-translation-input" autoFocus={!screenshot} rows={5} value={draft}
        readOnly={words && ocr.phase === 'reading'} onChange={e => {
          invalidate()
          if (words) {
            ocrFinished.current = true
            setOcr(prev => prev.notice ? { ...prev, notice: undefined } : prev)
          }
          setDraft(e.target.value)
        }}
        onKeyDown={e => {
          if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.nativeEvent.isComposing && e.nativeEvent.keyCode !== 229) {
            e.preventDefault(); void submit()
          }
        }} />
      {words && <>
        {ocr.phase === 'reading' && <p role="status">正在本机识别文字… <button type="button" onClick={() => {
          ocrRef.current?.abort()
          setOcr({ phase: 'failed', notice: '已停止识别，可粘贴原文。' })
        }}>停止识别</button></p>}
        {ocr.language && <p className="mini-model">本机 OCR 语言 · {ocrLabels[ocr.language] || ocr.language}</p>}
        {ocr.notice && <p role="status">{ocr.notice}</p>}
        {image && ocr.phase !== 'reading' && !draft.trim() && <button type="button" onClick={() => {
          invalidate(); setDraft(''); ocrFinished.current = false; setOcrRetry(value => value + 1)
        }}>重新识别</button>}
      </>}
      {draft.length > 16000 && <p role="alert">原文超过 16,000 个字符，请分段翻译或缩小选区。</p>}
    </>}
    {receiver && !receiver.unavailable
      ? (mode !== 'layout' || !claimError) && <p className="mini-model">{mode === 'layout' ? '将把当前选区图片发送到' : '仅将上方文字发送到'} {receiver.label}{mode === 'layout' && typeof receiver.timeout_ms === 'number' && receiver.timeout_ms > 0 ? `（超时 ${Math.max(1, Math.round(receiver.timeout_ms / 1000))} 秒）` : ''}</p>
      : !receiver && !receiverError && <p className="mini-model" role="status">正在读取接收模型…</p>}
    {(receiver?.unavailable || receiverError) && <p role="alert">{receiver?.unavailable || receiverError} <button type="button"
      onClick={() => { invalidate(); setReceiverRetry(value => value + 1) }}>重新读取接收方</button></p>}
    <div className="mini-translation-bar">
      <button type="button" className="mini-primary" disabled={!canSubmit} onClick={() => void submit()}>{windowImage ? '发送截图并翻译为' : '翻译为'}{labels[to]}</button>
      {busy && <button type="button" onClick={() => { invalidate(); setNotice('已停止翻译。') }}>停止翻译</button>}
    </div>
    {busy && <p role="status">正在翻译…</p>}
    {runError && <p role="alert">
      {runError}
      {runErrorCode === 'timeout' && canSubmit && <> <button type="button" onClick={() => void submit()}>重试翻译</button></>}
    </p>}
    {notice && <p role="status">{notice}</p>}
    {result && result.status !== 'translated' && <MiniTranslationNotice translation={result} sourceLabel={from === 'auto' ? '原文' : labels[from]} layout={mode === 'layout'} />}
    {result?.status === 'translated' && <MiniTranslationResult translation={result} layout={mode === 'layout'} />}
  </main>
}
