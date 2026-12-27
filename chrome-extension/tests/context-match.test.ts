import assert from "node:assert/strict"
import test from "node:test"
import React, { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { bindContextReviewPort, createContextMatchRelay } from "../src/background/context-match"
import { matchComposerContext, REVIEW_PORT, sendComposerMessage } from "../src/utils/context-review-channel"
import {
  duplicateTitles,
  referenceKey,
  refreshSelection,
  ReferenceName,
  TurnReferences,
  type CurrentComposer,
} from "../src/sidepanel/components/TurnReferences"

test("one-turn recheck follows exact unchanged material across sorting, scoped to thread and delivery", ()=>{
  assert.ok(referenceKey("ab","c")!==referenceKey("a","bc"))
  assert.ok(referenceKey("a")!==referenceKey("a","c"))
  const choices=["a","b","c"].map(name=>({name,title:"周报",kind:"知识",site:false}))
  const result={token:"t", receiver:"本机", hostname:null, choices}
  const draft={result,selected:[0,2],revision:4,checked:0,includePage:false,requestedSite:false}
  const next={...result,choices:[choices[2],choices[0]], previous:{reason:"",positions:[1,null,0]}}
  assert.deepEqual(refreshSelection(draft,next,4,false),{selected:[1,0],message:""})
  assert.deepEqual(refreshSelection(draft,result,4,false).selected,[])
  const modified=refreshSelection(draft,{...next,receiver:"远程",previous:{reason:"90 秒",positions:[null,null,0]}},5,true)
  assert.deepEqual(modified.selected,[0])
  for(const detail of ["编辑","接收方","范围","90 秒","改版"]) assert.ok(modified.message.includes(detail))
  const missing=refreshSelection(draft,{...next,choices:[choices[1],{...choices[0],kind:"技能"}]},4,false)
  assert.deepEqual(missing.selected,[])
  assert.match(missing.message,/移除/)
})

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
    relay.forward({...message,fleet_after_run_id:"first"},sender,client,r=>replies.push(r))
    const scoped=frames.shift()
    assert.equal(scoped.fleet_after_run_id,"first")
    relay.receive({id:scoped.id,native:true,type:"knowledge.context_matches",thread_id:"thread",choices:[{}],token:"confirmed"})
    assert.equal(relay.claim(request,sender),false)
    assert.equal(relay.claim({...request,fleet_after_run_id:"second"},sender),false)
    assert.equal(relay.claim({...request,fleet_after_run_id:"first"},sender),true)
    replies.shift()
    relay.forward(message,sender,client,r=>replies.push(r))
    online=false
    relay.receive({id:frames.shift().id,native:true,type:"knowledge.context_matches",thread_id:"thread",choices:[{}],token:"confirmed"})
    assert.equal(replies.shift().ok,false)
    assert.equal(relay.claim(request,sender),false)
  } finally { (globalThis as any).chrome=previous }
})

function portEvent() {
  const listeners = new Set<(value: any) => void>()
  return {
    addListener(fn: (value: any) => void) { listeners.add(fn) },
    removeListener(fn: (value: any) => void) { listeners.delete(fn) },
    emit(value: any) { for (const fn of [...listeners]) fn(value) },
  }
}

// Chrome delivers a copy to the other end only. The caller of disconnect()
// does not get its own onDisconnect event.
function reviewPortPair(sender: chrome.runtime.MessageSender) {
  const ends = [0, 1].map(() => ({ onMessage: portEvent(), onDisconnect: portEvent() }))
  let closed = false
  const ports: chrome.runtime.Port[] = ends.map((end, i) => ({
    ...end, name: REVIEW_PORT, sender: i === 1 ? sender : undefined,
    postMessage(message: object) {
      if (closed) throw new Error("Port disconnected")
      const copy = structuredClone(message)
      queueMicrotask(() => { if (!closed) ends[1-i].onMessage.emit(copy) })
    },
    disconnect() {
      if (closed) return
      closed = true
      queueMicrotask(() => ends[1-i].onDisconnect.emit(ports[1-i]))
    },
  } as unknown as chrome.runtime.Port))
  return { panel: ports[0], background: ports[1], closed: () => closed }
}

function panelWithoutDocumentId() {
  const previous = (globalThis as any).chrome
  const sender = { id: "test", url: "chrome-extension://test/sidepanel.html", frameId: 0 }
  const relay = createContextMatchRelay()
  const ports: ReturnType<typeof reviewPortPair>[] = []
  const owners: chrome.runtime.MessageSender[] = []
  const counts = { matches: 0, sends: 0, directSends: 0 }
  const request = { type: "knowledge.match_context", thread_id: "thread", user_gesture: true, message: crypto.randomUUID() }
  const client = {
    isNativeDesktop: () => true, desktopBrowserConnectionCurrent: () => () => true,
    send(frame: any) {
      counts.matches++
      queueMicrotask(() => relay.receive({
        id: frame.id, type: "knowledge.context_matches", native: true, thread_id: frame.thread_id,
        choices: frame.requested_site ? [] : [{}], token: crypto.randomUUID(),
      }))
      return true
    },
  }
  function dispatch(message: any, respond: (reply: any) => void, from: chrome.runtime.MessageSender) {
    if (message.type === "knowledge.match_context") {
      if (from.documentId) owners.push(from)
      return relay.forward(message, from, client, respond)
    }
    if (!from.documentId) counts.directSends++
    const ok = message.type === "chat.send" && relay.claim(message, from)
    if (ok) counts.sends++
    respond({ ok })
    return false
  }
  function connect({ name }: { name: string }) {
    assert.equal(name === REVIEW_PORT, true)
    const pair = reviewPortPair({ ...sender })
    ports.push(pair)
    bindContextReviewPort(pair.background, dispatch, relay.release)
    return pair.panel
  }
  ;(globalThis as any).chrome = { runtime: {
    id: sender.id, connect,
    sendMessage: (message: any) => new Promise(resolve => dispatch(message, resolve, sender)),
  } }
  return {
    ports, owners, counts, relay,
    async review(site = false) {
      const reply = await matchComposerContext({ ...request, requested_site: site })
      assert.equal(Boolean(reply?.native && reply.token), true)
      return { type: "chat.send", threadId: request.thread_id, message: request.message,
        ...(site ? { siteReview: reply.token } : { context_review: { token: reply.token } }) }
    },
    restore() {
      for (const pair of ports) pair.panel.disconnect()
      relay.disconnect()
      ;(globalThis as any).chrome = previous
    },
  }
}

test("missing documentId: only the original panel port can consume the review, once", async () => {
  const panel = panelWithoutDocumentId()
  try {
    const send = await panel.review()
    assert.equal(panel.ports.length, 1)
    assert.equal(panel.counts.matches, 1)
    const other = chrome.runtime.connect({ name: REVIEW_PORT })
    other.postMessage(send)
    await Promise.resolve()
    assert.equal(panel.ports[1].closed(), true)
    assert.equal(panel.counts.sends, 0)
    assert.equal((await chrome.runtime.sendMessage(send))?.ok, false)
    const [first, duplicate] = await Promise.all([sendComposerMessage(send), sendComposerMessage(send)])
    assert.equal(first?.ok, true)
    assert.equal(duplicate?.ok, false)
    assert.equal(panel.counts.sends, 1)
    assert.equal(panel.ports[0].closed(), true)
    assert.equal(panel.relay.claim(send, panel.owners[0]), false)
  } finally { panel.restore() }
})

test("missing documentId: closing a reviewed panel releases its receipt before reopening the same URL", async () => {
  const panel = panelWithoutDocumentId()
  try {
    const stale = await panel.review(true)
    panel.ports[0].panel.disconnect()
    await Promise.resolve()
    assert.equal(panel.relay.claim(stale, panel.owners[0]), false)
    assert.equal((await sendComposerMessage(stale))?.ok, false)
    const fresh = await panel.review(true)
    assert.equal(panel.owners[0].documentId !== panel.owners[1].documentId, true)
    assert.equal(panel.relay.claim(fresh, panel.owners[0]), false)
    assert.equal((await sendComposerMessage(fresh))?.ok, true)
    assert.equal(panel.counts.matches, 2)
    assert.equal(panel.counts.sends, 1)
  } finally { panel.restore() }
})

test("missing documentId: losing the port after desktop acceptance never retries a chat send", async () => {
  const panel = panelWithoutDocumentId()
  try {
    const sending = sendComposerMessage(await panel.review())
    // The worker accepts the queued send, then closes before the reply reaches the panel.
    await Promise.resolve()
    assert.equal(panel.counts.sends, 1)
    panel.ports[0].background.disconnect()
    assert.equal(Boolean((await sending)?.ok), false)
    assert.equal(panel.counts.directSends, 0)
    assert.equal(panel.ports.length, 1)
  } finally { panel.restore() }
})

for (const scenario of ["stale", "disclosure"] as const) test(scenario === "stale"
  ? "R28-P2-01: manual TurnReferences popover rejects stale reviews after identical-text draft restoration"
  : "references survive blocked disclosure, explicit recheck and revocation before submit", async () => {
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
    let tree = renderPopover()
    const matchBtn = findByTestId(tree, "context-match")
    assert.ok(matchBtn)
    matchBtn.props.onClick()
    if (scenario === "disclosure") {
      const props = (id: string) => findByTestId(tree, "context-" + id)?.props
      async function reply(token: string, blocked: boolean) {
        resolveMatch!({
          native: true, token, receiver: "local-m", hostname: null, recheck: true,
          choices: [{ kind: "知识", title: "内部规范", name: "d1", site: false }],
          previous: { reason: "", positions: [0] },
          ...(blocked && { disclosure_required: true, disclosure_hint: "请先核对接收方" }),
        })
        await new Promise(resolve => setTimeout(resolve, 0))
        tree = renderPopover()
      }
      await reply("first", true)
      assert.equal(props("choice-0").disabled, false)
      props("choice-0").onChange({ target: { checked: true } })
      tree = renderPopover()
      assert.equal(props("clear").disabled, false)
      assert.equal(props("disclosure").children[0], "请先核对接收方")
      assert.equal(props("submit").disabled, true)
      props("submit").onClick()
      assert.equal(props("match").disabled, false)
      props("match").onClick()
      await reply("granted", false)
      assert.equal(props("choice-0").checked, true)
      assert.equal(props("disclosure"), undefined)
      assert.equal(props("submit").disabled, false)
      assert.equal(submitted, 0)
      props("submit").onClick()
      await reply("revoked", true)
      assert.equal(props("submit").disabled, true)
      assert.ok(props("disclosure"))
      assert.equal(props("choice-0").checked, true)
      assert.equal(closed, 0)
      assert.equal(submitted, 0)
      props("match").onClick()
      await reply("granted-again", false)
      assert.equal(submitted, 0)
      props("submit").onClick()
      await reply("confirmed", false)
      assert.equal(submitted, 1)
      assert.equal(closed, 1)
      return
    }
    // Case A: identical-text restoration bumps revision WHILE manual search is in-flight.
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
