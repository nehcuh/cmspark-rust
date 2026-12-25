// Non-exportable per-worker key. A plain digest would let recipients test
// guesses of low-entropy query secrets offline. A worker restart invalidates
// old navigation fingerprints conservatively; the key is never persisted.
let navigationKey: Promise<CryptoKey> | undefined
let nextGeneration = 0
const documents = new Map<number,number>()
const consumedApprovalHandles = new Set<string>()
const MAX_CONSUMED_APPROVAL_HANDLES = 4096

function getWorkerHmacKey(): Promise<CryptoKey> {
  navigationKey ??= crypto.subtle.generateKey({ name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"])
  return navigationKey
}

function bytesToHex(buf: ArrayBuffer | Uint8Array): string {
  const arr = buf instanceof Uint8Array ? buf : new Uint8Array(buf)
  return Array.from(arr, value => value.toString(16).padStart(2, "0")).join("")
}

/** SHA-256 hex digest of UTF-8 text (used for `target_sha256` and `effective_submit_digest`). */
export async function sha256Hex(text: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text))
  return bytesToHex(digest)
}

/** Worker-key HMAC-SHA256 binding (`ext_binding`) per `docs/ROADMAP.md §3.4(3)-(4)`. */
export async function signExtBinding(parts: Array<string | number>): Promise<string> {
  const bytes = new TextEncoder().encode(JSON.stringify(["CMspark/ext-binding/v2", ...parts]))
  const digest = await crypto.subtle.sign("HMAC", await getWorkerHmacKey(), bytes)
  return bytesToHex(digest)
}

export async function verifyExtBinding(parts: Array<string | number>, expectedHex: unknown): Promise<boolean> {
  if (typeof expectedHex !== "string" || !/^[a-f0-9]{64}$/.test(expectedHex)) return false
  const actual = await signExtBinding(parts)
  let diff = 0
  for (let i = 0; i < actual.length; i++) diff |= actual.charCodeAt(i) ^ expectedHex.charCodeAt(i)
  return diff === 0
}

/** Single-use approval_handle deduplication in SW memory (returns true ONLY on first consumption). */
export function consumeApprovalHandleOnce(handle: unknown): boolean {
  if (typeof handle !== "string" || !/^ah-[a-f0-9]{32}$/.test(handle)) return false
  if (consumedApprovalHandles.has(handle)) return false
  if (consumedApprovalHandles.size >= MAX_CONSUMED_APPROVAL_HANDLES) {
    consumedApprovalHandles.delete(consumedApprovalHandles.keys().next().value!)
  }
  consumedApprovalHandles.add(handle)
  return true
}

export function clearConsumedApprovalHandles(): void {
  consumedApprovalHandles.clear()
}

function isHighEntropySegment(seg: string): boolean {
  const docExt = seg.match(/^(.+)\.(?:html?|md|txt|json|csv|xml)$/i)
  const candidate = docExt ? docExt[1]! : seg
  if (candidate.length < 16) return false
  if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(candidate)) return true
  if (/^[0-9a-f]+$/i.test(candidate)) return true
  const tokenChars = /^[A-Za-z0-9._~-]+$/.test(candidate)
  if (!tokenChars) return false
  const dots = (candidate.match(/\./g) || []).length
  if (dots >= 2 && candidate.length >= 24 && candidate.split(".").every(p => p.length > 0)) return true
  const uppers = (candidate.match(/[A-Z]/g) || []).length
  const lowers = (candidate.match(/[a-z]/g) || []).length
  const digits = (candidate.match(/[0-9]/g) || []).length
  if (candidate.length >= 20 && (uppers > 0 || lowers > 0) && digits > 0) {
    if ((uppers >= 3 && digits >= 2) || (!candidate.includes("-") && digits >= 4) || digits >= 8) return true
  }
  if (candidate.length >= 24 && !candidate.includes("-") && !candidate.includes("_") && uppers >= 6 && lowers >= 6) {
    return true
  }
  return false
}

/** Three-representation URL separation (`docs/ROADMAP.md §3.4(2)`):
 *  strips userinfo, query, fragment and masks high-entropy path tokens. */
export function redactDisplayUrl(rawUrl: string): string | undefined {
  try {
    const url = new URL(rawUrl)
    if (url.protocol !== "http:" && url.protocol !== "https:") return undefined
    const path = url.pathname || "/"
    if (path === "/") return url.origin + "/"
    const masked = path
      .split("/")
      .map(seg => (seg && isHighEntropySegment(seg) ? "[redacted]" : seg))
      .join("/")
    return url.origin + masked
  } catch {
    return undefined
  }
}

// A same-URL reload and a second tab with the same address are distinct
// targets. Eviction can only invalidate an old observation, never revive it.
export function forgetBrowserDocument(tabId: number) {
  documents.delete(tabId)
}

/** Synchronously read the current monotonic document generation for `tabId` (`R58-P1-12`). */
export function getBrowserDocumentGeneration(tabId: number): number | undefined {
  return documents.get(tabId)
}

/**
 * Compute document-bound `browserSiteTarget` AND verify live tab stability + unchanged
 * monotonic document generation synchronously after `chrome.tabs.get(tabId)` (`R57-P1-14`,
 * `R58-P1-12`). Any discard, navigation, or same-URL reload during signing OR during the
 * subsequent tab lookup fails closed before returning!
 */
export async function verifyLiveBrowserSiteTarget(
  tabId: number,
  expectedUrl: string | undefined,
): Promise<
  | {
      target: NonNullable<Awaited<ReturnType<typeof browserSiteTarget>>>
      tab: chrome.tabs.Tab
      generation: number
    }
  | undefined
> {
  if (!Number.isSafeInteger(tabId) || tabId < 0 || !expectedUrl) return undefined
  const target = await browserSiteTarget(tabId, expectedUrl)
  const signedGeneration = documents.get(tabId)
  if (!target || signedGeneration === undefined) return undefined
  let afterTab: chrome.tabs.Tab | undefined
  try {
    afterTab = await chrome.tabs.get(tabId)
  } catch {
    return undefined
  }
  if (
    !afterTab ||
    afterTab.id !== tabId ||
    afterTab.incognito ||
    afterTab.discarded === true ||
    afterTab.pendingUrl ||
    afterTab.url !== expectedUrl ||
    documents.get(tabId) !== signedGeneration
  ) {
    return undefined
  }
  return { target, tab: afterTab, generation: signedGeneration }
}

/** Browser-side context metadata. Fingerprint before discarding route/query; never
 * forward the original URL through this context-only response. */
export async function browserSiteTarget(tabId: number, rawUrl: string | undefined) {
  if (!Number.isSafeInteger(tabId) || tabId < 0 || !rawUrl) return undefined
  try {
    const url = new URL(rawUrl)
    if (url.protocol !== "http:" && url.protocol !== "https:") return undefined
    const safeUrl = redactDisplayUrl(rawUrl) ?? (url.origin + url.pathname)
    url.username = ""
    url.password = ""
    const key = await getWorkerHmacKey()
    let generation = documents.get(tabId)
    if (generation === undefined) {
      if (documents.size >= 1024) documents.delete(documents.keys().next().value!)
      generation = ++nextGeneration
      documents.set(tabId, generation)
    }
    const bytes = new TextEncoder().encode(JSON.stringify([tabId, generation, url.href]))
    const digest = await crypto.subtle.sign("HMAC", key, bytes)
    if (documents.get(tabId) !== generation) return undefined
    return {
      kind: "browser" as const, tab_id: tabId,
      url: url.origin + url.pathname, display_url: safeUrl, origin: url.origin, hostname: url.hostname, path: url.pathname,
      has_query: Boolean(url.search || url.hash),
      navigation_key: bytesToHex(digest),
    }
  } catch { return undefined }
}
