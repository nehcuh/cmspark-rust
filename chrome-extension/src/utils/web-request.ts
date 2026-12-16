/** Hints only. The host resolves intent and requires the existing reviews. */
export function refersToCurrentPage(message:string) {
  const text = message.trim().slice(0,2048).replace(/[\s_-]/g,"")
  return /当前页|当前网页|这页|该网页|这个页面|这个网页|这个标签|此网页|当前标签|当前打开的?网页|当前打开的?页面|当前tab|thispage|currentpage|currenttab|thistab/i.test(text)
    && !/(?:其他|多个|所有|几个|哪些|各个|每个|全部|两个)(?:打开的?)?(?:网页|页面|标签页?|网站)|(?:对比|比较)(?:我)?当前打开的?(?:网页|页面|标签页?)[。！!？?]?$/.test(text)
}

export function canRequestWindow(message:string) {
  if (refersToCurrentPage(message)) return false
  return /^(?:(?:顺便|请|帮我|麻烦|你|给我|现在|先|再|直接|一下|用|使用|通过|调用|chrome|浏览器|在|里|中|，|,|please |can you |could you |\s))*(?:打开|访问|进入|前往|跳转到|浏览|查看|阅读|读取|总结|概括|翻译|open\s+|visit\s+|go to\s+).+/i.test(message.trim().slice(0,2048)) &&
    /https:\/\/|\.[a-z]{2,}|github|google|bing|百度|必应|谷歌|知乎|b站|bilibili|youtube|wikipedia|维基百科|推特|twitter|x书签/i.test(message.slice(0,2048))
}

// An active conversation always owns its own draft. Move the unsaved
// first draft once on activation, before even the first paint.
export function adoptDraft(previous:Map<string|null,string>, thread:string) {
  const text = previous.get(null)
  if (text === undefined) return previous
  const next = new Map(previous)
  next.delete(null)
  if (!next.has(thread)) next.set(thread,text)
  return next
}

export function restoreDraft(previous:Map<string|null,string>, thread:string, text:string) {
  return previous.has(thread) ? previous : new Map(previous).set(thread,text)
}
