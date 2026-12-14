// Keep aligned with the Rust host. This fixed expression is the only source
// for the isolated world. Never interpolate a pattern from a tool request.
export const mailtoPattern = /^mailto:[A-Za-z0-9][A-Za-z0-9._+-]{0,63}@[A-Za-z0-9][A-Za-z0-9-]{0,62}(?:\.[A-Za-z0-9][A-Za-z0-9-]{0,62})+$/.source
const address = new RegExp(mailtoPattern)

export function plainMailto(url: unknown): url is string {
  return typeof url === "string" && url.length <= 192 && address.test(url)
}

export function mailtoSource(tab: chrome.tabs.Tab) {
  return tab.active && !tab.discarded && !tab.incognito && !tab.pendingUrl && tab.url?.startsWith("https://")
}
