import { createContext, useContext, useEffect, useMemo, useRef, useState } from "react"
import type { KnowledgeMeta } from "../types"
import { tokens } from "../ui/tokens"

export type Review = { token:string; selected:number[] }
export type CurrentComposer = { thread:string; text:string; revision:number; submit(review?:Review, siteReview?:string):boolean }
export const ReviewComposer = createContext<{current: CurrentComposer | null} | null>(null)
export type Matches = { token:string; receiver:string; hostname:string|null; choices:{kind:string;title:string;name:string;site:boolean}[] }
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

// The review stays in the open popover. Closing it or changing thread drops
// all choices. It never mutates the per-thread settings in localStorage.
export function TurnReferences({thread, includePage, close, docs, suggestion}: {
  thread:string;includePage:boolean;close:()=>void;docs:Documents
  suggestion?: { input:string; revision?:number; result:Matches }
}) {
  const composer=useContext(ReviewComposer)
  const [matching,setMatching]=useState(false)
  const [error,setError]=useState("")
  const [result,setResult]=useState<Matches|undefined>(suggestion?.result)
  const duplicates=useMemo(()=>duplicateTitles(docs,result?.choices),[docs,result])
  const [selected,setSelected]=useState<number[]>([])
  const question=useRef(suggestion?.input ?? "")
  const revision=useRef<number|undefined>(suggestion?.revision)
  const generation=useRef(0)
  useEffect(()=>()=>{generation.current++},[])
  function problem() {
    setError("请先在当前空闲对话输入问题。附带文件或会话引用时，请单独发送。")
    setResult(undefined)
  }
  async function search() {
    const current=composer?.current
    if (!current || current.thread!==thread) return problem()
    question.current=current.text
    const startRevision = current.revision
    revision.current=startRevision
    const pending=++generation.current
    setError("")
    setResult(undefined)
    setSelected([])
    setMatching(true)
    const reply=await chrome.runtime.sendMessage({type:"knowledge.match_context",thread_id:thread,
      message:current.text,include_page:includePage,user_gesture:true}).catch(()=>undefined)
    if (generation.current!==pending) return
    setMatching(false)
    if (composer?.current?.thread!==thread || composer.current.text!==current.text ||
        composer.current.revision!==startRevision) return problem()
    if (!reply?.native || !Array.isArray(reply.choices)) return setError(reply?.error || "未能查找，请检查桌面连接。")
    if (!reply.choices.length) return setError("没有匹配的资料。可在下方手动查找。")
    setResult(reply)
  }
  function submit(skip = false) {
    const current=composer?.current
    if (!result || (!selected.length && !skip) || !current || current.thread!==thread ||
        current.text!==question.current ||
        (revision.current!==undefined && current.revision!==revision.current) ||
        !(skip ? current.submit(undefined,result.token) : current.submit({token:result.token,selected}))) return problem()
    close()
  }
  return <fieldset style={{minWidth:0,...(suggestion ? {fontSize:12,margin:"6px 10px",padding:10,
      borderRadius:12,border:"1px solid "+tokens.border,maxHeight:"36vh",overflowY:"auto"} as const : {})}}>
    <legend>{suggestion ? "本机找到相关资料 · 尚未发送" : "仅本次引用"}</legend>
    {!suggestion && <button type="button" data-testid="context-match" disabled={matching} onClick={()=>void search()}>
      {matching?"正在本机查找…":includePage?"按问题和网站域名查找":"按当前问题查找"}
    </button>}
    <div style={{color:tokens.textSecondary,marginTop:5}}>仅匹配本机标题、说明、标签{includePage?"和所选站点域名":""}，不读网页正文。</div>
    {error && <div role="status">{error}</div>}
    {result && <>
      {result.hostname && <div style={{overflowWrap:"anywhere"}}>站点提示 · {result.hostname}</div>}
      <div style={{display:"grid",gap:5,margin:"8px 0",maxHeight:142,overflowY:"auto"}}>
        {result.choices.map((item,index)=><label key={index} style={{overflowWrap:"anywhere"}}>
          <input type="checkbox" data-testid={"context-choice-"+index} checked={selected.includes(index)}
            onChange={e=>setSelected(e.target.checked?[...selected,index]:selected.filter(v=>v!==index))}/>
          {" "}{item.kind} · <ReferenceName kind={item.kind} title={item.title} id={item.name} site={item.site} duplicates={duplicates}/>
        </label>)}
      </div>
      <div style={{overflowWrap:"anywhere"}}>{result.receiver}</div>
      <p>本次发送当前问题、对话历史和勾选资料的正文。保留原模板，不额外带入常用资料。回答会保存在对话里。</p>
      <button type="button" data-testid="context-submit" disabled={!selected.length} onClick={()=>submit()}>引用并发送（{selected.length}）</button>
      {suggestion && <button type="button" data-testid="context-skip" onClick={()=>submit(true)}>按原设置发送</button>}
    </>}
    {suggestion && <button type="button" onClick={close}>返回编辑</button>}
  </fieldset>
}
