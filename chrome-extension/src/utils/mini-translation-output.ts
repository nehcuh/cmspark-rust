import type { TranslationBlock } from '../shared/mini/translation-contract'

export type TranslationFormat = 'text' | 'markdown' | 'html'

function escapeHtml(text: string): string {
  return text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
}
function htmlText(text: string): string { return escapeHtml(text).replace(/\r\n|\r|\n/g, '<br>') }
function headingLevel(level: number) { return Math.min(6, Math.max(1, Math.trunc(level) || 1)) }

function html(block: TranslationBlock): string {
  switch (block.type) {
    case 'heading': return '<h' + headingLevel(block.level) + '>' + htmlText(block.text) + '</h' + headingLevel(block.level) + '>'
    case 'paragraph': return '<p>' + htmlText(block.text) + '</p>'
    case 'footnote': return '<p><small>' + htmlText(block.text) + '</small></p>'
    case 'code': return '<pre><code>' + escapeHtml(block.text) + '</code></pre>'
    case 'list': {
      const tag = block.ordered ? 'ol' : 'ul'
      return '<' + tag + '>' + block.items.map(s => '<li>' + htmlText(s) + '</li>').join('') + '</' + tag + '>'
    }
    case 'table': {
      const row = (cells: string[], tag: 'td' | 'th') => '<tr>' + cells.map(s => '<' + tag + '>' + htmlText(s) + '</' + tag + '>').join('') + '</tr>'
      return '<table>' + (block.headers ? '<thead>' + row(block.headers, 'th') + '</thead>' : '')
        + '<tbody>' + block.rows.map(cells => row(cells, 'td')).join('') + '</tbody></table>'
    }
  }
}

function plain(block: TranslationBlock): string {
  if (block.type === 'table') return [...(block.headers ? [block.headers] : []), ...block.rows].map(row => row.join('\t')).join('\n')
  if (block.type === 'list') return block.items.map((s, i) => block.ordered ? (i + 1) + '. ' + s : '• ' + s).join('\n')
  return block.text
}

// Entity escapes keep literal markup, cell separators and autolinks inert in Markdown consumers.
function markdownText(s: string): string {
  return escapeHtml(s)
    .replace(/[\\`*_\[\]~|]/g, c => '&#' + c.charCodeAt(0) + ';')
    .replace(/(https?)(:)(?=\/\/)/gi, '$1&#58;').replace(/\bwww\./gi, match => match.slice(0, 3) + '&#46;')
    .replace(/([\w.+-])@(?=[\w.-]+\.[A-Za-z])/g, '$1&#64;')
    .replace(/^(#{1,6}|[-+=]+|\d+[.)])(?=[ \t]|$)/gm, mark =>
      mark.slice(0, -1) + '&#' + mark.charCodeAt(mark.length - 1) + ';')
    .replace(/^[ \t]+/gm, indent => Array.from(indent, c => c === ' ' ? '&#32;' : '&#9;').join(''))
    .replace(/\r\n|\r|\n/g, '<br>')
}
function markdown(block: TranslationBlock): string {
  switch (block.type) {
    case 'heading': return '#'.repeat(headingLevel(block.level)) + ' ' + markdownText(block.text)
    case 'paragraph': case 'footnote': return markdownText(block.text)
    case 'code': {
      let length = 3
      for (const ticks of block.text.matchAll(/`+/g)) length = Math.max(length, ticks[0].length + 1)
      const fence = '`'.repeat(length)
      return fence + '\n' + block.text + '\n' + fence
    }
    case 'list': return block.items.map((s, i) => (block.ordered ? (i + 1) + '. ' : '- ') + markdownText(s)).join('\n')
    case 'table': {
      const header = block.headers ?? Array<string>(block.rows[0]?.length ?? 0).fill('')
      const row = (cells: string[]) => '| ' + cells.join(' | ') + ' |'
      return [row(header.map(markdownText)), row(header.map(() => '---')), ...block.rows.map(cells => row(cells.map(markdownText)))].join('\n')
    }
  }
}
export function formatTranslation(blocks: TranslationBlock[], format: TranslationFormat): string {
  return blocks.map(format === 'html' ? html : format === 'markdown' ? markdown : plain).join(format === 'html' ? '\n' : '\n\n')
}

export async function copyTranslation(blocks: TranslationBlock[], format: TranslationFormat, view: 'source' | 'rendered'): Promise<void> {
  if (format === 'text' || view === 'source') {
    await navigator.clipboard.writeText(formatTranslation(blocks, format))
    return
  }
  const item = new ClipboardItem({
    'text/plain': new Blob([formatTranslation(blocks, 'text')], { type: 'text/plain' }),
    'text/html': new Blob([formatTranslation(blocks, 'html')], { type: 'text/html' }),
  })
  await navigator.clipboard.write([item])
}
