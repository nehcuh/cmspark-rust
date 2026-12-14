import { useEffect, useRef, useState } from 'react'
import type { TranslationBlock, TranslationResult } from '../shared/mini/translation-contract'
import { copyTranslation, formatTranslation, type TranslationFormat } from '../utils/mini-translation-output'

function SourcePreview({ blocks }: { blocks: TranslationBlock[] }) {
  return blocks.length ? <details>
    <summary>查看识别原文</summary><div className="mini-prose">{formatTranslation(blocks, 'text')}</div>
  </details> : null
}

export function MiniTranslationNotice({ translation, sourceLabel, layout }: { translation: TranslationResult; sourceLabel: string; layout: boolean }) {
  const uncertain = translation.status === 'no_match' && translation.warnings.length > 0
  let message = '没有可辨认的文字，请核对原文或缩小选区。'
  if (translation.status === 'mixed') message = '检测到多种语言，请选择只翻译哪一种。'
  if (translation.status === 'no_match') message = uncertain
    ? '模型未能确认可翻译的' + sourceLabel + '片段。' + (layout ? '可选择「只译文字」，核对或修改本机识别的原文，再提交翻译。' : '请核对原文和所选语言，再提交翻译。')
    : '未找到可翻译的' + sourceLabel + '片段，请调整原文语言。'
  return <div className="mini-translation-result">
    <p role="status">{message}</p>
    {!!translation.warnings.length && <ul>{translation.warnings.map(warning => <li key={warning}>{warning}</li>)}</ul>}
    {layout && <SourcePreview blocks={translation.source_blocks} />}
  </div>
}

export function MiniTranslationResult({ translation, layout }: { translation: TranslationResult; layout: boolean }) {
  const [format, setFormat] = useState<TranslationFormat>(layout ? 'markdown' : 'text')
  const [view, setView] = useState<'rendered' | 'source'>('rendered')
  const [feedback, setFeedback] = useState('')
  const [plainFallback, setPlainFallback] = useState(false)
  const content = useRef<HTMLDivElement>(null)
  const clipboardEpoch = useRef(0)
  useEffect(() => () => { clipboardEpoch.current++ }, [])
  const blocks: TranslationBlock[] = translation.warnings.length
    ? [...translation.blocks, { type: 'footnote', text: ['待核对', ...translation.warnings].join('\n') }]
    : translation.blocks

  const rich = format !== 'text'
  const showRendered = rich && view === 'rendered'
  function changePresentation(nextFormat: TranslationFormat, nextView: typeof view) {
    clipboardEpoch.current++
    setFormat(nextFormat)
    setView(nextView)
    setFeedback('')
    setPlainFallback(false)
  }
  async function copy(asText = false) {
    const epoch = ++clipboardEpoch.current
    try {
      await copyTranslation(blocks, asText ? 'text' : format, asText ? 'source' : view)
      if (epoch === clipboardEpoch.current) { setFeedback('已复制'); setPlainFallback(false) }
    } catch {
      if (epoch !== clipboardEpoch.current) return
      const selection = window.getSelection()
      if (content.current && selection) {
        const range = document.createRange()
        range.selectNodeContents(content.current)
        selection.removeAllRanges()
        selection.addRange(range)
      }
      setFeedback(selection && !selection.isCollapsed ? '写入剪贴板失败。已选中当前内容，可手动复制。' : '写入剪贴板失败，可选中当前内容后手动复制。')
      setPlainFallback(showRendered)
    }
  }
  const label = format === 'markdown' ? 'Markdown' : 'HTML'
  return <section className="mini-translation-result" aria-label="译文">
    <h2>译文</h2>
    <div className="mini-translation-bar">
      {layout && <label>结果格式 <select value={format} onChange={e => changePresentation(e.target.value as TranslationFormat, 'rendered')}>
        <option value="markdown">Markdown</option><option value="html">HTML</option><option value="text">纯文本（保留换行）</option>
      </select></label>}
      {rich && <div className="mini-translation-toggle" role="group" aria-label="结果显示方式">
        <button type="button" aria-pressed={view === 'rendered'} onClick={() => changePresentation(format, 'rendered')}>渲染</button>
        <button type="button" aria-pressed={view === 'source'} onClick={() => changePresentation(format, 'source')}>源码</button>
      </div>}
      <button type="button" onClick={() => void copy()}>{showRendered ? '复制渲染结果' : rich ? '复制 ' + label + ' 源码' : '复制译文'}</button>
      {plainFallback && <button type="button" onClick={() => void copy(true)}>复制纯文本</button>}
      <span role="status">{feedback}</span>
    </div>
    <div ref={content} className="mini-translation-body">
      {showRendered
        ? <div className="mini-translation-document" dangerouslySetInnerHTML={{ __html: formatTranslation(blocks, 'html') }} />
        : rich ? <pre><code>{formatTranslation(blocks, format)}</code></pre>
          : <div className="mini-prose">{formatTranslation(blocks, 'text')}</div>}
    </div>
    {layout && <SourcePreview blocks={translation.source_blocks} />}
  </section>
}
