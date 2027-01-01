import { createContext, useContext, useEffect, useMemo, useRef, useState } from "react"
import type { KnowledgeMeta } from "../types"
import { matchComposerContext } from "../../utils/context-review-channel"
import { tokens } from "../ui/tokens"

export type Review = { token:string; selected:number[] }
export type CurrentComposer = { thread:string; afterRun?:string|null; text:string; revision:number; submit(review?:Review, siteReview?:string):boolean }
export const ReviewComposer = createContext<{current: CurrentComposer | null} | null>(null)
export type Matches = { token:string; receiver:string; hostname:string|null; choices:{kind:string;title:string;name:string;site:boolean}[]
  disclosure_required?: boolean; disclosure_hint?: string
  recheck?: boolean; previous?: {reason:string; positions:(number|null)[]} }
type Documents = readonly Pick<KnowledgeMeta, "id" | "name" | "title">[]

// Use the complete local list, not just the eight suggestions or the visible
// filter results. A document appearing in both lists is still a single source.
const titleKey = (kind:string, title:string) =>
  kind + "/" + title.normalize("NFKC").trim().replace(/\s+/g, " ").toLowerCase()

export function duplicateTitles(docs:Documents, choices:Matches["choices"] = []) {
  const first = new Map<string,string>()
  const duplicates = new Set<string>()
  const add = (kind:string, title:string, id:string) => {
    const key = titleKey(kind, title)
    if (first.has(key) && first.get(key) !== id) duplicates.add(key)
    else first.set(key, id)
  }
  for (const doc of docs) add("知识", doc.title || doc.name, doc.id || doc.name)
  for (const item of choices) add(item.kind, item.title, item.name)
  return duplicates
}

export function ReferenceName({kind, title, id, site, duplicates}: {
  kind:string; title:string; id:string; site?:boolean; duplicates:ReadonlySet<string>
}) {
  // Skills are keyed by name. Even a single suggestion may have a
  // namesake outside the visible results. Show its exact key once.
  if (kind === "技能" && id === title) {
    return <>ID · <bdi>{id}</bdi>{site ? " · 站点匹配" : ""}</>
  }
  const showId = kind === "技能" || duplicates.has(titleKey(kind, title))
  return <>
    {title}{site ? " · 站点匹配" : ""}
    {showId &&
      <span style={{display:"block",fontSize:11,color:tokens.textSecondary,overflowWrap:"anywhere"}}>
        ID · <bdi>{id}</bdi>
      </span>}
  </>
}

// Keep only the user's choices in this panel's memory. Neither the thread's
// persistent preferences nor the page's storage owns one-turn selections.
export type ReferenceDraft = {
  result: Matches
  selected: number[]
  revision: number
  checked: number
  includePage: boolean
  requestedSite: boolean
}

export const ReferenceDrafts = createContext<{
  items: ReadonlyMap<string, ReferenceDraft>
  latest: { current: ReadonlyMap<string, ReferenceDraft> }
  put(key: string, draft?: ReferenceDraft): void
} | null>(null)

export const referenceKey = (thread: string | null, run?: string | null) => JSON.stringify([thread, run ?? null])

export function refreshSelection(old: ReferenceDraft, next: Matches, revision: number, includePage: boolean) {
  const reasons: string[] = []
  const selected: number[] = []
  if (old.revision !== revision) reasons.push("草稿已编辑或重新打开，请核对本次选择。")
  if (old.includePage !== includePage || old.result.hostname !== next.hostname) reasons.push("网站匹配范围已变化。")
  if (old.result.receiver !== next.receiver) reasons.push("接收方已变化，请核对下方地址。")
  if (next.previous?.reason) reasons.push(next.previous.reason)
  if (!next.previous) reasons.push("桌面未能确认上次资料版本，请重新勾选。")
  for (const index of old.selected) {
    const prior = old.result.choices[index]
    const pos = next.previous?.positions?.[index]
    const current = typeof pos === "number" ? next.choices[pos] : undefined
    if (current && typeof pos === "number" && current.kind === prior.kind && current.name === prior.name) {
      selected.push(pos)
    } else if (next.previous?.positions?.length) {
      const found = next.choices.some(c => c.kind === prior.kind && c.name === prior.name)
      reasons.push("「" + prior.title + "」" + (found ? "已改版，请重新勾选。" : "已移除或不再匹配。"))
    }
  }
  return { selected, message: reasons.join(" ") }
}

export function TurnReferences({thread, afterRun, includePage, close, docs, suggestion, inline = false}: {
  thread:string;afterRun?:string|null;includePage:boolean;close:()=>void;docs:Documents;inline?:boolean
  suggestion?: { input:string; revision?:number; result:Matches; requestedSite?:boolean }
}) {
  const composer = useContext(ReviewComposer)
  const drafts = useContext(ReferenceDrafts)
  const key = referenceKey(thread,afterRun)
  const saved = drafts?.items?.get(key)
  const [local,setReview] = useState<ReferenceDraft|undefined>(() => suggestion && {
    result:suggestion.result, revision:suggestion.revision ?? -1, selected:[], checked:Date.now(),
    includePage, requestedSite:!!suggestion.requestedSite,
  })
  // The inline card and popover can both be mounted. A checked item has
  // exactly one owner, even when the other view clears it during a request.
  const review = saved ?? local
  const isCurrent = () => !drafts?.latest || drafts.latest.current.get(key) === saved
  const [matching,setMatching] = useState(false)
  const [error,setError] = useState("")
  const result = review?.result
  const blocked = result?.disclosure_required === true
  const selected = review?.selected ?? []
  const duplicates=useMemo(()=>duplicateTitles(docs,result?.choices),[docs,result])
  const generation=useRef(0)
  useEffect(()=>()=>{generation.current++},[])
  const [now,setNow] = useState(Date.now)
  useEffect(()=>{
    if (!review) return
    const timer=setTimeout(()=>setNow(Date.now()),Math.max(0,review.checked + 90001 - Date.now()))
    return ()=>clearTimeout(timer)
  },[review?.checked])
  const expired=review && now - review.checked >= 90000
  const changed=review && composer?.current && (review.revision!==composer.current.revision || includePage!==review.includePage)
  function update(next?:ReferenceDraft) {
    setReview(drafts?.items && next?.selected.length ? undefined : next)
    drafts?.put?.(key,next?.selected.length ? next : undefined)
  }
  function problem() {
    setReview(undefined)
    setError("草稿或对话已变化，请返回原问题重新核对。")
  }
  async function search(send = false) {
    const current=composer?.current
    if (!current || current.thread!==thread || (current.afterRun??null)!==(afterRun??null)) {
      setError("请在空闲的主对话输入问题。文件和会话引用需要分开发送。")
      return
    }
    if (matching || !isCurrent()) return
    const revision=current.revision
    const pending=++generation.current
    const requestedSite=review?.requestedSite === true && revision===review.revision
    setError("")
    setMatching(true)
    const reply:Matches & { native?:boolean; error?:string } | undefined=await matchComposerContext({
      type:"knowledge.match_context",thread_id:thread,
      ...(current.afterRun && {fleet_after_run_id:current.afterRun}),
      ...(review && {previous_token:review.result.token}),
      ...(requestedSite && {requested_site:true}),
      message:current.text,include_page:includePage,user_gesture:true,
    }).catch(()=>undefined)
    if (pending!==generation.current) return
    setMatching(false)
    if (!isCurrent()) {
      setError("本次选择已变化，请核对当前选择。")
      return
    }
    const latest=composer?.current
    if (!latest || latest.thread!==thread || latest.text!==current.text || latest.revision!==revision ||
        (latest.afterRun??null)!==(afterRun??null)) return problem()
    if (!reply?.native || !reply.token || !Array.isArray(reply.choices)) {
      setError(reply?.error || "无法核对，选择仍保留。请检查桌面连接后重试。")
      return
    }
    const compared=review ? refreshSelection(review,reply,revision,includePage) : {selected:[],message:""}
    const next={result:reply,selected:compared.selected,revision,checked:Date.now(),includePage,requestedSite}
    if (!reply.choices.length) {
      update()
      setError(compared.message || "没有匹配的资料。请修改问题后重试。")
      return
    }
    // A changed decision never falls through to a plain chat send. Both
    // transports use a new, single-use token bound to these exact indices.
    if (send && reply.disclosure_required !== true && !compared.message && next.selected.length) {
      if (latest.submit({token:reply.token,selected:next.selected})) {
        update()
        close()
        return
      }
      setError("当前无法发送，选择仍保留。请核对输入框和连接状态。")
    } else {
      setError(compared.message || (review && reply.disclosure_required !== true ? "已重新核对，可确认发送。" : ""))
    }
    update(next)
  }
  function submit() {
    if (blocked || !isCurrent()) return
    const current=composer?.current
    if (!review || !current || current.thread!==thread || current.revision!==review.revision ||
        (current.afterRun??null)!==(afterRun??null) || review.includePage!==includePage) return problem()
    // Older desktops validate the single-use review at consumption only.
    // Asking them to rematch on every click would discard every selection.
    if (!review.result.recheck && Date.now()-review.checked < 90000 && review.selected.length) {
      if (current.submit({token:review.result.token,selected:review.selected})) {
        update()
        close()
      } else setError("当前无法发送，选择仍保留。请核对输入框和连接状态。")
      return
    }
    void search(true)
  }
  function skip() {
    if (!isCurrent()) return
    const current=composer?.current
    if (!review || !current || current.thread!==thread || current.revision!==review.revision ||
        !current.submit(undefined,review.result.token)) return problem()
    update()
    close()
  }
  return <fieldset style={{minWidth:0,...(suggestion || inline ? {fontSize:12,margin:"6px 10px",padding:10,
      borderRadius:12,border:"1px solid "+tokens.border,maxHeight:"36vh",overflowY:"auto"} as const : {})}}>
    <legend>{suggestion ? "本机找到相关资料 · 尚未发送" : "仅本次引用"}</legend>
    <button type="button" data-testid="context-match" disabled={matching} onClick={()=>void search()}>
      {matching?"正在本机核对…":result?"重新核对":includePage?"按问题和网站域名查找":"按当前问题查找"}
    </button>
    {review && selected.length>0 && <button type="button" data-testid="context-clear" disabled={matching}
      onClick={()=>{update();setError("");if(inline || suggestion) close()}}>清除本次选择</button>}
    <div style={{color:tokens.textSecondary,marginTop:5}}>仅匹配本机标题、说明、标签{includePage?"和所选站点域名":""}，不读网页正文。</div>
    {selected.length>0 && <div data-testid="context-summary">已选 {selected.length} 项 · {selected.map(i=>result!.choices[i].title).join("、")}</div>}
    {(error || expired || changed) && <div role="status" data-testid="context-reason">{expired ?
      "上次确认已超过 90 秒，选择仍保留，请重新核对。" : changed ? "草稿或匹配条件有变化，请重新核对。" : error}</div>}
    {result && review && <>
      {result.hostname && <div style={{overflowWrap:"anywhere"}}>站点提示 · {result.hostname}</div>}
      <div style={{display:"grid",gap:5,margin:"8px 0",maxHeight:142,overflowY:"auto"}}>
        {result.choices.map((item,index)=><label key={index} style={{overflowWrap:"anywhere"}}>
          <input type="checkbox" data-testid={"context-choice-"+index} checked={selected.includes(index)} disabled={matching}
            onChange={e=>update({...review,selected:e.target.checked?[...selected,index]:selected.filter(v=>v!==index)})}/>
          {" "}{item.kind} · <ReferenceName kind={item.kind} title={item.title} id={item.name} site={item.site} duplicates={duplicates}/>
        </label>)}
      </div>
      <div style={{overflowWrap:"anywhere"}}>{result.receiver}</div>
      {blocked && <div data-testid="context-disclosure" role="status" style={{overflowWrap:"anywhere",marginTop:6}}>
        {typeof result.disclosure_hint === "string" && result.disclosure_hint.trim() ||
          "请在桌面端「设置 → 浏览器扩展 → 本机文件外发」核对接收方并授权。"}
        <div>授权后请点「重新核对」，再确认发送。问题和勾选会保留。</div>
      </div>}
      <p>本次发送当前问题、对话历史和勾选资料的正文。保留原模板，不额外带入常用资料。回答会保存在对话里。</p>
      <button type="button" data-testid="context-submit" disabled={blocked || matching || !!changed || !!expired || !selected.length} onClick={submit}>引用并发送（{selected.length}）</button>
      {suggestion && <button type="button" disabled={matching || !!expired || !!changed} data-testid="context-skip" onClick={skip}>按原设置发送</button>}
    </>}
    {(inline || suggestion) && <button type="button" onClick={close}>返回编辑</button>}
  </fieldset>
}
