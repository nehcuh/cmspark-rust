import type { Item } from "./brief-delivery"

// A literal occurrence is a lead, not proof of the action, subject or polarity.
// Keep these notices out of the model answer, citations and follow-up prompts.
function times(text: string) {
  return [...text.matchAll(/(?:星期|周|礼拜)[一二三四五六日天]|(?<!\d)(?:\d{4}-\d\d-\d\d|\d{1,2}月\d{1,2}日|\d{1,2}[:：]\d\d)(?!\d)/gu)]
}

export function timeNotices(item: Item, text: string) {
  const a = item.answer
  if (!a?.sources || item.status === "withdrawn") return []
  const quotes = a.quote.split("\n")
  const lines = a.answer.split("\n")
  const hints: string[] = []
  const original = times(text)
  a.sources.forEach((ids, i) => {
    const cited = new Set(ids.flatMap(id => times(quotes[id]).map(m => m[0])))
    for (const value of new Set(times(lines[i]).map(m => m[0]))) {
      if (cited.has(value)) continue
      const hits = original.filter(m => m[0] === value)
      const prefix = "第 " + (i + 1) + " 问的引文未出现「" + value + "」。"
      if (!hits.length) hints.push(prefix + "原文中也未找到相同写法，请核对。")
      else if (hits.length > 1) hints.push(prefix + "原文有 " + hits.length + " 处同样写法，请核对对应事项。")
      else {
        const start = hits[0].index!
        const before = text.slice(0, start).split(/\r\n?|\n/)
        const left = [...before.at(-1)!], right = [...text.slice(start).split(/\r\n?|\n/,1)[0]]
        const excerpt = (left.length > 64 ? "…" : "") + left.slice(-64).join("") +
          right.slice(0, 70).join("") + (right.length > 70 ? "…" : "")
        hints.push(prefix + "请核对原文第 " + before.length + " 行「" + excerpt + "」")
      }
    }
  })
  return hints
}
