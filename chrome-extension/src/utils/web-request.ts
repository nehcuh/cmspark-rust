/** Hints only. The host resolves intent and requires the existing reviews. */
export function refersToCurrentPage(message:string) {
  const text = message.trim().slice(0,2048).replace(/[\s_-]/g,"")
  return /当前页|当前网页|这页|该网页|这个页面|这个网页|这个标签|此网页|当前标签|当前打开的?网页|当前打开的?页面|当前tab|thispage|currentpage|currenttab|thistab/i.test(text)
    && !/(?:其他|多个|所有|几个|哪些|各个|每个|全部|两个)(?:打开的?)?(?:网页|页面|标签页?|网站)|(?:对比|比较)(?:我)?当前打开的?(?:网页|页面|标签页?)[。！!？?]?$/.test(text)
}

/** Canonical addresses accepted by the worker after the host resolves a request. */
export function requestedAddress(raw: unknown): boolean {
  if (typeof raw !== "string" || raw.length > 512 ||
      !/^https:\/\/(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}(?:\/[A-Za-z0-9._~-]+)*\/?$/.test(raw)) return false
  try {
    const url = new URL(raw)
    return url.href === raw && url.hostname.length <= 253 &&
      !url.hostname.split(".").some(label => label.startsWith("xn--")) &&
      !/\.(localhost|internal|local|test|onion|invalid|home|lan|arpa|example)$/.test(url.hostname)
  } catch { return false }
}

// Mirror open_destination / explicit_target in desktop/src/host/web_intent.rs.
// Never use a URL mentioned later in the question as the opening destination.
export function canRequestWindow(message:string) {
  const text = message.trim()
  if (!text || text.length > 2048 || /[\r\n`“”"<>]/.test(text) || refersToCurrentPage(text)) return false
  const rest = /^(?:(?:顺便|请|帮我|麻烦|你|给我|现在|先|再|直接|一下|用|使用|通过|调用|computer[ _-]*use(?:能力)?|chrome|浏览器|在|里|中|，|,|please |can you |could you |\s))*(?:打开|访问|进入|前往|跳转到|浏览|查看|阅读|读取|总结|概括|翻译|open\s+|visit\s+|go to\s+)(?:一下|这个链接|这个网址|网页|网站|[:：]|\s)*(.*)$/i.exec(text)?.[1]
  if (!rest || new TextEncoder().encode(text).length > 2048) return false
  const name = rest.split(/[，。！；、]/,1)[0].trim()
  const address = name.split(/[ \t\f]/,1)[0]
  if (rest.includes("://") || name.includes(".")) {
    const https = address.startsWith("https://")
    if ((rest.match(/:\/\//g)?.length ?? 0) !== (https ? 1 : 0)) return false
    if (!https && !/^[a-z0-9.-]+\.(com|org|net|cn|io|ai|dev|edu|so|co|gov|me|app|tech)(\/|$)/.test(address)) return false
    const raw = https ? address : "https://" + address
    return requestedAddress(raw) || (!raw.slice(8).includes("/") && requestedAddress(raw + "/"))
  }
  const site = name.split(/并(?:搜索|查询|查看|阅读|总结|点击|翻译)|然后|搜索|查找| and /,1)[0]
    .trim().replace(/[ 的]/g,"").replace(/(?:首页|官网)$/,"")
  return /^(?:github|google|bing|百度|必应|谷歌|知乎|b站|bilibili|youtube|wikipedia|维基百科|推特(?:书签)?|twitter(?:bookmarks)?|x(?:书签|bookmarks)?)$/i.test(site)
}

export function taskWindowIssue(mode:{supported:boolean;canUseTaskWindow:boolean;regular:boolean;busy:boolean;files:boolean},text:string) {
  if (!mode.supported) return "请重新连接支持后台窗口的桌面端，或取消后台窗口。"
  if (!mode.canUseTaskWindow) return "请在桌面端授权远程浏览器交互、切回本机模型或取消后台窗口。"
  if (!mode.regular) return "请回到普通对话，或取消后台窗口。"
  if (mode.busy) return "请等当前任务完成，或取消后台窗口。"
  if (mode.files) return "请移除附件，或取消后台窗口。"
  if (!canRequestWindow(text)) return "请写明要打开的网页，如「打开 https://example.com/，读取正文」，或取消后台窗口。"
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
