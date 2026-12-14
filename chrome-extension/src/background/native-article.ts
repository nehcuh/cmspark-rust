// Only these public documentation paths can be either end of an article
// navigation. Keep aligned with host/browser/tools/article.rs. This constant,
// never a page or model supplied expression, also runs in the isolated world.
export const articlePattern = String.raw`^https://(?:developer\.mozilla\.org/(?:en-US|zh-CN)/docs/Web/(?:API|CSS|HTML|JavaScript)(?:/[A-Za-z][A-Za-z0-9_-]{0,62}){1,6}|doc\.rust-lang\.org/book/ch[0-9]{2}-[0-9]{2}-[a-z][a-z0-9-]{0,75}\.html|docs\.python\.org/3/(?:tutorial|library|howto)/[a-z][a-z0-9_]{0,62}\.html)$`
const documentUrl = new RegExp(articlePattern)

export function articleOrigin(url: unknown): string | undefined {
  if (typeof url !== "string" || url.length > 192 || !documentUrl.test(url)) return
  const parsed = new URL(url)
  if (parsed.href === url) return parsed.origin
}
