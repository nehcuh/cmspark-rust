import assert from "node:assert/strict"
import test from "node:test"
import React, { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { createContextMatchRelay } from "../src/background/context-match"
import {
  duplicateTitles,
  ReferenceName,
  TurnReferences,
  type CurrentComposer,
} from "../src/sidepanel/components/TurnReferences"

test("same-title references expose the complete ID in both pickers without cluttering unique titles", ()=>{
  const ids=["81e19180-f4bb-44f8-9705-001000000001","81e19180-f4bb-44f8-9705-001000000002"]
  const choices=ids.map(name=>({name,kind:"知识",title:"产品报价",site:false}))
  const docs=choices.map(item=>({name:item.name,id:item.name,title:item.title}))
  const render=(item:typeof choices[number], duplicates:Set<string>)=>renderToStaticMarkup(
    createElement(ReferenceName,{kind:item.kind,title:item.title,id:item.name,site:item.site,duplicates}))
  for (const duplicates of [duplicateTitles(docs),duplicateTitles([],choices),duplicateTitles(docs,choices.slice(0,1))]){
    for (const [index,item] of choices.entries()) {
      const html=render(item,duplicates)
      assert.ok(html.includes("产品报价") && html.includes(ids[index]))
      assert.ok(!html.includes(ids[1-index]))
    }
  }
  const skill={...choices[0],kind:"技能",name:"quote"}
  const unique=duplicateTitles(docs.slice(0,1),[choices[0],skill])
  assert.equal(render(choices[0],unique),"产品报价")
  assert.ok(render(skill,unique).includes("quote"))
  const sameName={...skill,title:skill.name,site:true}
  const solo=render(sameName,duplicateTitles([],[sameName]))
  assert.match(solo,/ID.*<bdi>quote<\/bdi>.*站点匹配/)
  assert.equal(solo.split("quote").length,2)
  assert.match(render(skill,duplicateTitles([],[skill])),/ID.*<bdi>quote<\/bdi>/)
  const other={...skill,name:"<quote>",site:true}
  assert.match(render(other,duplicateTitles([],[skill,other])),/站点匹配.*ID.*&lt;quote&gt;/)
  const variant={...choices[1],title:" 产品报价  "}
  assert.ok(render(variant,duplicateTitles([],[choices[0],variant])).includes(variant.name))
})

test("one-shot context review keeps questions on the paired desktop, with optional hostname only and one exact sender", async()=>{
  const previous=(globalThis as any).chrome
  ;(globalThis as any).chrome={runtime:{id:"test"}}
  try {
    const sender={id:"test",url:"chrome-extension://test/sidepanel.html",frameId:0,documentId:"doc1"}
    const message={user_gesture:true,thread_id:"thread",message:"question",hostname:"forged",url:"private"}
    let lookups=0,online=true
    const relay=createContextMatchRelay(async()=>{lookups++;return {hostname:"docs.example",context_tab_id:42}})
    const frames:any[]=[], replies:any[]=[]
    const client={isNativeDesktop:()=>true,desktopBrowserConnectionCurrent:()=>()=>online,
      send(frame:any){frames.push(frame);return true}}
    const request={threadId:"thread",context_review:{token:"confirmed"}}
    assert.equal(relay.forward(message,{...sender,url:"https://invalid.example"},client,()=>{}),false)
    assert.equal(relay.forward(message,sender,{...client,isNativeDesktop:()=>false},()=>{}),false)
    assert.equal(frames.length,0)
    for (const include_page of [false,true]){
      assert.equal(relay.forward({...message,include_page},sender,client,r=>replies.push(r)),true)
      await new Promise(resolve=>setTimeout(resolve,0))
      const frame=frames.shift()
      assert.equal(frame.hostname,include_page?"docs.example":undefined)
      assert.equal(lookups,Number(include_page))
      assert.equal(frame.url,undefined)
      assert.equal(frame.context_tab_id,undefined)
      const response={id:frame.id,native:true,type:"knowledge.context_matches",thread_id:"thread",
        choices:[{}],token:"confirmed"}
      assert.equal(relay.receive(response),true)
      assert.deepEqual(replies.shift(),response)
      assert.equal(relay.claim(request,{...sender,documentId:"different"}),false)
      assert.equal(relay.claim(request,sender),true)
      assert.equal(relay.claim(request,sender),false)
    }
    assert.equal(relay.forward({...message,requested_site:true,include_page:true},sender,client,r=>replies.push(r)),true)
    const opening=frames.shift()
    assert.equal(lookups,1)
    assert.equal(opening.requested_site,true)
    assert.equal(opening.hostname,undefined)
    relay.receive({id:opening.id,native:true,type:"knowledge.context_matches",thread_id:"thread",choices:[],token:"explicit"})
    assert.equal(relay.claim({threadId:"thread",siteReview:"explicit"},sender),true)
    replies.shift()
    relay.forward(message,sender,client,r=>replies.push(r))
    online=false
    relay.receive({id:frames.shift().id,native:true,type:"knowledge.context_matches",thread_id:"thread",choices:[{}],token:"confirmed"})
    assert.equal(replies.shift().ok,false)
    assert.equal(relay.claim(request,sender),false)
  } finally { (globalThis as any).chrome=previous }
})

test("R28-P2-01: manual TurnReferences popover rejects stale reviews after identical-text draft restoration", async () => {
  const react = React as any
  const previousChrome = (globalThis as any).chrome
  let resolveMatch: ((reply: any) => void) | null = null
  ;(globalThis as any).chrome = {
    runtime: {
      sendMessage: () => new Promise((resolve) => {
        resolveMatch = resolve
      }),
    },
  }

  function findByTestId(node: any, testId: string): any {
    if (Array.isArray(node)) {
      for (const child of node) {
        const hit = findByTestId(child, testId)
        if (hit) return hit
      }
      return undefined
    }
    if (!React.isValidElement(node)) return undefined
    const props = node.props as any
    if (props["data-testid"] === testId) return node
    return findByTestId(props.children, testId)
  }

  const stateSlots: any[] = []
  const refSlots: any[] = []
  const memoSlots: any[] = []
  let submitted = 0
  let closed = 0
  const composerRef: { current: CurrentComposer | null } = {
    current: {
      thread: "t-r28",
      text: "相同问题文本",
      revision: 1,
      submit() {
        submitted += 1
        return true
      },
    },
  }

  const origUseState = react.useState
  const origUseRef = react.useRef
  const origUseMemo = react.useMemo
  const origUseEffect = react.useEffect
  const origUseContext = react.useContext

  function renderPopover() {
    let sIdx = 0
    let rIdx = 0
    let mIdx = 0
    react.useState = (initial: any) => {
      const idx = sIdx++
      if (idx >= stateSlots.length) {
        stateSlots.push(typeof initial === "function" ? initial() : initial)
      }
      return [
        stateSlots[idx],
        (next: any) => {
          stateSlots[idx] = typeof next === "function" ? next(stateSlots[idx]) : next
        },
      ]
    }
    react.useRef = (initial: any) => {
      const idx = rIdx++
      if (idx >= refSlots.length) refSlots.push({ current: initial })
      return refSlots[idx]
    }
    react.useMemo = (factory: () => any) => {
      const idx = mIdx++
      memoSlots[idx] = factory()
      return memoSlots[idx]
    }
    react.useEffect = () => {}
    react.useContext = () => composerRef
    return TurnReferences({
      thread: "t-r28",
      includePage: false,
      close: () => {
        closed += 1
      },
      docs: [{ id: "d1", name: "d1", title: "内部规范" }],
    })
  }

  try {
    // Case A: identical-text restoration bumps revision WHILE manual search is in-flight.
    let tree = renderPopover()
    const matchBtn = findByTestId(tree, "context-match")
    assert.ok(matchBtn)
    matchBtn.props.onClick()
    composerRef.current = {
      ...composerRef.current!,
      revision: 2,
    }
    resolveMatch!({
      native: true,
      token: "tok-stale-a",
      receiver: "local-m",
      hostname: null,
      choices: [{ kind: "知识", title: "内部规范", name: "d1", site: false }],
    })
    await new Promise(resolve => setTimeout(resolve, 0))
    tree = renderPopover()
    assert.equal(
      findByTestId(tree, "context-submit"),
      undefined,
      "R28-P2-01: in-flight manual search reply MUST be dropped after identical-text draft revision bump",
    )

    // Case B: manual search completes at revision 2, user selects choice 0, THEN identical-text
    // restoration bumps revision to 3 while popover remains open -> submit MUST fail closed!
    const matchBtn2 = findByTestId(tree, "context-match")
    assert.ok(matchBtn2)
    matchBtn2.props.onClick()
    resolveMatch!({
      native: true,
      token: "tok-rev-2",
      receiver: "local-m",
      hostname: null,
      choices: [{ kind: "知识", title: "内部规范", name: "d1", site: false }],
    })
    await new Promise(resolve => setTimeout(resolve, 0))
    tree = renderPopover()
    const checkbox = findByTestId(tree, "context-choice-0")
    assert.ok(checkbox, "R28-P2-01 positive control: matching revision renders choices")
    checkbox.props.onChange({ target: { checked: true } })
    tree = renderPopover()
    const submitBtn = findByTestId(tree, "context-submit")
    assert.ok(submitBtn && submitBtn.props.disabled === false)
    // Now identical-text restoration replaces composer draft (new revision 3, identical text)!
    composerRef.current = {
      ...composerRef.current!,
      revision: 3,
    }
    submitBtn.props.onClick()
    assert.equal(
      submitted,
      0,
      "R28-P2-01: clicking submit on stale manual review MUST NOT apply to replaced identical-text draft",
    )
    assert.equal(closed, 0)
    tree = renderPopover()
    assert.equal(
      findByTestId(tree, "context-submit"),
      undefined,
      "R28-P2-01: stale submit attempt MUST clear obsolete choices",
    )
  } finally {
    react.useState = origUseState
    react.useRef = origUseRef
    react.useMemo = origUseMemo
    react.useEffect = origUseEffect
    react.useContext = origUseContext
    ;(globalThis as any).chrome = previousChrome
  }
})
