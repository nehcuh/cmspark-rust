import { useEffect, useState, type Dispatch } from "react"
import type { AgentAction } from "../store/agentStore"
import type { CodingDrafts } from "../coding-handoff/drafts"
import { clearCodingOperationFeedback } from "../utils/coding-operation-send"
import { ACP_DRAFT_BINDING } from "../../shared/acp-draft-binding"

// This document might miss re-pairing while closed. Store each browser
// window's drafts under the pairing's random local marker. Do not read
// credentials, and ignore delayed lookups once a pairing change occurs.
export function observeDraftBinding(
  storage: Pick<typeof chrome.storage, "local" | "session" | "onChanged">,
  windowId: Promise<number | undefined>,
  reset: () => void,
  ready: (key:string, snapshot:unknown) => void,
) {
  let revision = 0, key = ""
  async function load() {
    const request = ++revision
    const win = await windowId
    if (!win || win < 0 || request !== revision) return
    const tag = (await storage.local.get(ACP_DRAFT_BINDING))[ACP_DRAFT_BINDING]
    if (request !== revision || (tag !== undefined && (typeof tag !== "string" || !/^[a-z0-9-]{1,64}$/i.test(tag)))) return
    // Existing installations paired before the marker was introduced
    // get their own namespace until the first successful new pairing.
    const name = "acp.drafts.v2:" + (tag ?? "original") + ":" + win
    const snapshot = (await storage.session.get(name))[name]
    if (request !== revision) return
    key = name
    ready(key,snapshot)
  }
  const changed = (changes:Record<string,chrome.storage.StorageChange>, area:string) => {
    if (area !== "local" || !Object.hasOwn(changes,ACP_DRAFT_BINDING) && !Object.hasOwn(changes,"wsSharedSecret")) return
    revision++
    reset()
    if (key) void storage.session.remove(key).catch(() => {})
    key = ""
    if (changes[ACP_DRAFT_BINDING]?.newValue) void load().catch(() => {})
  }
  storage.onChanged.addListener(changed)
  void load().catch(() => {})
  return () => { revision++; storage.onChanged.removeListener(changed) }
}

// Chrome tears down the entire React tree when its side panel closes. Keep
// unsent text and outstanding receipts only for this browser window's session.
// Never fall back to storage.local, sync, or a key shared by other windows.
export function useCodingDraftMemory(drafts: CodingDrafts, dispatch: Dispatch<AgentAction>, closePanel:()=>void) {
  const [key,setKey] = useState("")
  useEffect(() => {
    if (typeof chrome === "undefined" || !chrome.storage?.session || !chrome.storage.onChanged || !chrome.windows?.getCurrent) return
    const current = chrome.windows.getCurrent().then(win=>win.incognito ? undefined : win.id)
    return observeDraftBinding(chrome.storage,current,() => {
      setKey("")
      clearCodingOperationFeedback()
      dispatch({type:"ACP_PAIRING_CHANGED"})
      closePanel()
    }, (name,snapshot) => {
      if (snapshot) dispatch({type:"ACP_DRAFT_RESTORE",snapshot})
      setKey(name)
    })
  }, [dispatch,closePanel])
  useEffect(() => {
    if (!key) return
    const rows = Object.values(drafts).filter(row => row.text || row.submission)
    const update = rows.length ? chrome.storage.session.set({[key]:rows}) : chrome.storage.session.remove(key)
    void update.catch(() => { /* no disk fallback for private drafts */ })
  }, [key,drafts])
}
