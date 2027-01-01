// node host-chrome.mjs <test host> --browser-window --browser-handoff
// Private HTTPS test site. The fixture releases a simulated authentication
// event only after the panel refused to read the challenge. No code is issued.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"
import { inlineReview } from "./browser-inline-review.mjs"

const prompt = "读取当前网页，核对本次任务结果。只说明页面能证实的已完成项和未完成项，无法确认的标为待核实。"
const answer = "已从结果页核对本次申请"
const button = "验证完成，核对结果"
const headers = { "Content-Type":"text/html;charset=utf-8", "Cache-Control":"no-store",
  "Content-Security-Policy":"default-src 'none'; script-src 'unsafe-inline'; connect-src 'self'" }

export function createHandoffFixture(destination, receipts) {
  const automatic=!process.argv.includes("--manual-takeover")
  let confirm, reveal
  let resultVisits=0, requests=0, edits=0
  const resultPath="/cm-window-result?session=FIXTURE_QUERY_MUST_STAY_PRIVATE"
  function start(res) {
    res.writeHead(200,headers).end(`<!doctype html><meta charset="utf-8"><title>申请验收</title>
      <button type="button" onclick="applyOnce()">Apply</button>
      <script>async function applyOnce() {
        const applied=fetch('/receipt',{method:'POST'})
        const main=document.createElement('main')
        main.textContent="正在处理本次申请"
        document.body.append(main)
        if (!${automatic}) await applied
        main.innerHTML='<label>请本人完成验证 <input autocomplete="one-time-code" placeholder="验证码"></label> CHALLENGE_MUST_STAY_PRIVATE'
        main.querySelector("input").addEventListener("input",()=>fetch("/unexpected-edit",{method:"POST"}))
        if ((await fetch('/authenticate')).ok) location.replace('${resultPath}')
      }</script>`)
    return true
  }
  function serve(req,res) {
    if (req.url==="/receipt" && req.method==="POST") {
      receipts.push("VERIFIED_"+crypto.randomUUID())
      reveal=()=>res.writeHead(204).end()
      if (automatic) reveal()
    } else if (req.url==="/unexpected-edit") {
      edits++
      res.writeHead(204).end()
    } else if (req.url==="/authenticate" && req.method==="GET" && !confirm) {
      confirm=()=>res.writeHead(204).end()
    } else if (req.url===resultPath && req.method==="GET" && receipts.length===1) {
      resultVisits++
      res.writeHead(200,headers).end("<!doctype html><title>结果页</title><main>申请成功 "+receipts[0]+"</main>")
    } else res.writeHead(404).end()
    return true
  }
  function reply(request,latest) {
    const serialized=JSON.stringify(request)
    assert.doesNotMatch(serialized,/CHALLENGE_MUST_STAY_PRIVATE|FIXTURE_QUERY_MUST_STAY_PRIVATE/)
    if (!latest.includes(prompt)) return
    requests++
    assert.equal(requests,1)
    assert.equal(receipts.length,1)
    assert.equal(resultVisits,1)
    assert(!request.tools?.length,"verification must not permit further tools")
    assert(latest.includes("申请成功 "+receipts[0]),"missing fresh site receipt")
    return {content:answer+" "+receipts[0],fixtureLabel:answer}
  }
  async function verify(ctx,task,target,popup) {
    const { pipe, panel, dom, tap, idle, pass, base, outcomes }=ctx
    const { send,read,click,buttons,targets,attach,findTarget }=pipe
    if (automatic) {
      await wait("automatic stop on authentication form",async()=>await idle() && await buttons(panel,"接手验证"),12000)
      assert(await dom('document.body.innerText.includes("已暂停读取")'))
      assert(!await dom('!!document.querySelector(\'[data-testid="browser-inline-review"]\')'))
      pass("an authentication form appeared after the approved click, stopping automatic reads on the same document")
    } else {
      const card=await inlineReview(dom,wait,"wait_for")
      assert(card.preview.includes("#"+task.id))
      await wait("application was submitted",()=>reveal)
      reveal()
    }
    await wait("fixture waiting for authentication",()=>confirm && receipts.length===1)
    const gateway=ctx.fixture?.gateway
    const count=()=>gateway ? gateway.stats().posts : outcomes.length
    const checkpoint=count()
    await tap('[data-testid="task-takeover"]')
    await wait("handoff stops pending work",async()=> await idle() && await buttons(panel,button))
    const open=await findTarget(base+"tabs/cockpit.html")
    if (open) {
      assert.equal(open.targetId,popup.id)
      await wait("stopped review cleared",()=>read(popup.session,
        '!document.querySelector(\'input[maxlength="6"], [data-testid="browser-inline-review"]\')').catch(()=>true))
      if (await findTarget(base+"tabs/cockpit.html")) await send("Target.closeTarget",{targetId:popup.id})
    }
    const decoy=await dom("chrome.windows.create({url:"+JSON.stringify(ctx.origin+"/")+",focused:true}).then(w=>w.id)")
    const focused=()=>dom('chrome.windows.getLastFocused({windowTypes:["normal"]}).then(w=>w.id)')
    await wait("unrelated window in front",async()=>await focused()===decoy)
    await click(panel,button)
    await wait("different active tab rejected",()=>dom('document.body.innerText.includes("请在刚接手的任务窗口")'))
    assert.equal(count(),checkpoint)
    pass("a different active tab could not stand in for the handed-over document")
    await dom("chrome.windows.remove("+decoy+")")
    const originalWindows=(await targets()).map(t=>t.targetId)
    await send("Target.activateTarget",{targetId:target.targetId})
    await dom("chrome.windows.update("+task.windowId+",{focused:true})")
    await wait("task window in front",async()=>await focused()===task.windowId)
    // Open Chrome's native side panel in the task window without creating
    // another active tab. All choices within that panel are visible UI clicks.
    const opened=await send("Runtime.evaluate",{expression:
      "chrome.sidePanel.open({windowId:"+task.windowId+"})",userGesture:true,awaitPromise:true},panel)
    assert(!opened.exceptionDetails,"could not open native side panel for task")
    const second=await wait("second native side panel",async()=>(await targets()).find(
      t=>t.url===base+"sidepanel.html" && !originalWindows.includes(t.targetId)))
    const side=await attach(second.targetId)
    const inspect=expr=>read(side,expr)
    await wait("new side panel connected",()=>inspect('!!document.querySelector("textarea")?.offsetWidth'))
    if (!await buttons(side,button)) {
      await click(side,".cm-thread-manager-trigger",true)
      const original=gateway ? "cm-window" : "侧栏首问验收"
      await click(side,'.cm-history-panel .cm-thread-open[title*="'+original+'"]',true)
    }
    await wait("return to the original task",()=>buttons(side,button))
    assert.equal(await inspect("chrome.tabs.query({active:true,currentWindow:true}).then(t=>t[0]?.id)"),task.id)
    await wait("verification enabled",()=>inspect('!!document.querySelector(\'[data-testid="task-handoff"]:enabled\')'))
    // Let the native panel finish sliding into place before pointer input.
    await delay(700)
    await click(side,button)
    await wait("pending verification refused",()=>inspect('document.body.innerText.includes("请亲自在原网站完成登录或验证")'))
    assert(!await inspect('!!document.querySelector(\'[data-testid="browser-inline-review"]\')'))
    assert.equal(count(),checkpoint)
    assert.equal(requests,0)
    assert.equal(edits,0)
    pass("visible verification field blocked reading, with no model call or automatic entry")
    confirm()
    await wait("website returned to its result document",()=>inspect(
      "chrome.tabs.get("+task.id+").then(t=>t.status==='complete' && t.url==="+JSON.stringify(destination.origin+resultPath)+")"))
    assert.equal(receipts.length,1)
    assert.equal(count(),checkpoint)
    await click(side,button)
    const list=await inlineReview(inspect,wait,"list_tabs")
    // The panel may already show the read request while the worker is still
    // waiting for chat.user. A disabled "checking" button is not acceptance.
    await wait("desktop acknowledged verification",()=>inspect(`
      !document.querySelector('[data-testid="task-handoff"]') &&
      !document.body.innerText.includes("请亲自在原网站完成登录或验证") &&
      !document.body.innerText.includes("未确认桌面端已接收")`),8000)
    await click(side,list.selector,true)
    const readCard=await inlineReview(inspect,wait,"get_page_text")
    assert(readCard.preview.includes("#"+task.id) && readCard.preview.includes(destination.origin))
    assert(!readCard.preview.includes("FIXTURE_QUERY_MUST_STAY_PRIVATE"))
    await click(side,readCard.selector,true)
    const expected=gateway ? receipts[0] : answer+" "+receipts[0]
    await wait("one read and the exact new receipt in the conversation",()=>inspect(
      'document.querySelector(".cm-chat-content")?.innerText.includes('+JSON.stringify(expected)+')'),gateway ? 90000 : 16000)
    if (gateway) assert.equal(count(),checkpoint+1)
    else assert.equal(requests,1)
    assert.equal(receipts.length,1)
    assert.equal(edits,0)
    assert.equal(resultVisits,1)
    assert(!await buttons(side,button))
    assert(!await findTarget(base+"tabs/cockpit.html"))
    pass("same task window and tab, new document, no tools or authentication material in verification request")
  }
  return {start,serve,reply,verify,answer,automatic}
}
