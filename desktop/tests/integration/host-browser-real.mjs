// After nvm use: CMSPARK_TEST_CHROME=/path/to/Chrome-for-Testing node
// tests/integration/host-browser-real.mjs /absolute/path/to/the/standalone/Rust/test/binary
// The real production extension drives the test page. The runner can type in
// the everyday fixture while the extension operates a different window.
import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { createHash, createPrivateKey, X509Certificate } from "node:crypto"
import { once } from "node:events"
import { existsSync, lstatSync, mkdirSync, writeFileSync, readdirSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs"
import { createServer } from "node:http"
import { createServer as createSecureServer } from "node:https"
import { connect } from "node:net"
import { tmpdir } from "node:os"
import { basename, dirname, join, resolve } from "node:path"
import { createInterface } from "node:readline"
import { setTimeout as sleep } from "node:timers/promises"
import { fileURLToPath } from "node:url"
import { answerMini, exerciseMiniWindows, miniPaths } from "./host-mini-window.mjs"
import { reviewThread, reviewPath, reviewModel, exerciseReview } from "./host-browser-review.mjs"
import { expectsInline, inlineReview } from "./browser-inline-review.mjs"
import { containsDailyDraft, localSearch, typeInOriginalTab } from "./browser-foreground.mjs"

const extension = realpathSync(process.env.CMSPARK_TEST_EXTENSION ||
  fileURLToPath(new URL("../../../chrome-extension/build/chrome-mv3-prod", import.meta.url)))
// Chromium `crx_file::id_util::GenerateIdForPath` uppercases the Windows drive letter
// and hashes native FilePath bytes (UTF-16LE on Windows, UTF-8 on POSIX).
const normalizedExtension = process.platform === "win32"
  ? extension.replace(/^[a-z]:/, (m) => m.toUpperCase())
  : extension
const extensionPathBytes = Buffer.from(normalizedExtension, process.platform === "win32" ? "utf16le" : "utf8")
const extensionId = createHash("sha256").update(extensionPathBytes).digest("hex").slice(0, 32)
  .replace(/./g, x => String.fromCharCode(97 + parseInt(x, 16)))
// Set CMSPARK_TEST_MCP_BIN to the standalone app binary to run only the outbound MCP flow.
const browser = process.env.CMSPARK_TEST_CHROME
assert(browser && process.argv[2], "Supply Chrome for Testing and the standalone test executable")
const bin = resolve(process.argv[2])
const profile = realpathSync(mkdtempSync(join(tmpdir(), "cm-browser-real-")))
const env = { PATH: process.env.PATH, SystemRoot: process.env.SystemRoot,
  ...Object.fromEntries(["HOME", "TMPDIR", "TEMP", "TMP", "USERPROFILE",
    "LOCALAPPDATA", "APPDATA", "XDG_DATA_HOME", "CMSPARK_DATA_DIR"].map(k => [k, profile])) }
const hosts = []
async function listen(fn, tls) {
  const server = tls ? createSecureServer(tls, fn) : createServer(fn)
  hosts.push(server)
  server.listen(0, "127.0.0.1")
  await once(server, "listening")
  return server.address().port
}
let failure, rust, chrome, send
async function wait(name, test) {
  const end = Date.now() + 8000
  while (Date.now() < end) {
    if (failure) throw failure
    if (rust?.exitCode != null || chrome?.exitCode != null) throw Error("Child exited during " + name)
    const result = await test()
    if (result) return result
    await sleep(35)
  }
  throw Error("Timeout waiting for " + name)
}

const base = "chrome-extension://" + extensionId + "/"
const pageEvents = []
const windowClicks = []
const phrase = "测试🌱"
const fixture = '<!doctype html><meta charset=utf-8><title>Isolated fixture</title>' +
  '<main><h1>Local fixture</h1><section hidden>HIDDEN_SECTION</section><aside style="opacity:0">suppressed</aside><input aria-label="Search"><button>Another</button><button draggable=true>Apply</button>' +
  '<input aria-label="Author"><input aria-label="City"><details><summary>Bucket</summary></details><a href="/next">More</a>' +
  '<select aria-label="View"><option>Basic</option><option value="HIDDEN_OPTION">Details</option></select>' +
  '<button aria-label="Clip' + " ".repeat(280) + 'tail">Clipped</button><button aria-label="' + "界".repeat(50) + '">Long</button>' +
  '<input type=password value=HIDDEN_SECRET><p hidden>HIDDEN_TEXT</p>' +
  '<div hidden role="status">HIDDEN_STATUS</div><table hidden><tbody><tr><td>HIDDEN_ROW</td></tr></tbody></table>' +
  '<div id=lane style="overflow-x:auto;width:320px;height:80px"><div style="width:1500px;height:48px"></div></div>' +
  '<p style="height:6000px">VISIBLE_TEXT</p></main>' +
  '<script>const field = document.querySelector("input");' +
  'const author=document.querySelector("[aria-label=Author]"),city=document.querySelector("[aria-label=City]");' +
  'city.oninput=()=>fetch(author.value==="名字甲"&&city.value==="城市乙"?"/filled":"/unexpected");' +
  'const bucket=document.querySelector("summary");bucket.ondragover=e=>e.preventDefault();bucket.ondrop=e=>{e.preventDefault();fetch("/dropped")};' +
  'field.oninput=()=>fetch(field.value==="测试🌱"?"/typed":"/unexpected");' +
  'document.querySelector("button[draggable]").onclick=()=>{sessionStorage.setItem("demo","active");fetch(field.value==="测试🌱"?"/clicked":"/unexpected")};' +
  'document.querySelector("button[draggable]").onmouseover=e=>{if(!e.isTrusted)fetch("/over")};' +
  'document.querySelector("button[draggable]").ondblclick=()=>fetch("/double");' +
  'document.querySelector("select").onchange=e=>fetch(e.target.value==="HIDDEN_OPTION"?"/choice":"/unexpected");' +
  'const lane=document.getElementById("lane");lane.onscroll=()=>fetch(lane.scrollLeft===275&&scrollY===0?"/right":lane.scrollLeft===0&&scrollY===0?"/left":"/unexpected");' +
  'addEventListener("keydown", e=>{if(e.key==="PageDown")fetch("/paged")});' +
  'addEventListener("scroll",()=>{if(scrollY>0)fetch("/scrolled")},{once:true})</script>'

let origin, other, tabId, round = 0
const sessionViews=[]
const fileBody="Synthetic document fixture"
const fileRequests=[]
const directFiles={
  "file-redirect":{path:"/redirect.txt",label:"Redirect",reject:true},
  "file-formula":{path:"/reports/invalid.csv",label:"Formula",mime:"text/csv",body:"name,value\nsample,=1+1",reject:true},
  "file-approved":{path:"/report.txt",label:"Report",mime:"text/plain",body:fileBody},
  "file-doc":{path:"/docs/guide.txt",label:"Guide",mime:"text/plain",body:"合成说明 SECRET_DOC"},
  "file-table":{path:"/reports/table.csv",label:"Table",mime:"text/csv",body:"列名,值\r\nSECRET_TABLE,123\r\n"},
  "file-data":{path:"/files/data.json",label:"Data",mime:"application/json",body:'{"synthetic":"SECRET_DATA"}'},
  "file-markdown":{path:"/downloads/readme.md",label:"Manual",mime:"text/markdown",body:"# SECRET_MANUAL\n\n- First item\n"},
}
const downloadCases=["file-redirect","file-formula","file-denied","file-approved","file-repeat","file-doc","file-table","file-data","file-markdown"]
const downloadCase=kind=>directFiles[kind==="file-denied" || kind==="file-repeat"?"file-approved":kind]
// These names are only exercised by tunnelling through our deny-by-default
// proxy to the same loopback TLS listener. No external DNS or target sockets.
const articleSource="https://developer.mozilla.org/en-US/docs/Web/API/Window"
const articleTarget="https://doc.rust-lang.org/book/ch01-01-installation.html"
const articleRedirect="https://doc.rust-lang.org/book/ch01-02-hello-world.html"
const articleFinal="https://doc.rust-lang.org/book/ch01-03-hello-cargo.html"
const articleHosts = [articleSource,articleTarget].map(url=>new URL(url).hostname)
const articleRequests=[]
const onPage = "帮我看看打开的网页里哪一页有三条收藏"
const currentPage = "顺便帮我看下，我当前打开网页中是否有三条收藏"
const actOnPage = "点击当前网页里的 Apply 按钮，然后读取结果"
const openPage = "帮我打开 " + articleTarget + "，读取正文"
const windowAction = "打开 " + articleTarget + "，点击 Apply，然后读取结果"
let articleTab, changeLink, linkChanged=false
let flow = "deny"
const issued = []
const desktopItems = ["ITEM_PLUM", "ITEM_MAPLE", "ITEM_OAK"]
const localDate = /设备本地日期 \d{4}-\d{2}-\d{2}（星期[一二三四五六日]，UTC[+-]\d{2}:\d{2}）/u
// Keep an explicit decision for every legacy BrowserBridge operation plus negotiated v2 tools.
// Newly added names must be reviewed before the integration fixture accepts them.
const allowedV1 = ["list_tabs","browser_download","downloads_find","screenshot","analyze_image","create_tab","close_tab","get_page_text","get_visible_page_structure","get_interactive_snapshot",
  "get_element_info","click","type","scroll","scroll_to","press_key","wait_for","hover","dblclick","select_option","navigate","fill_form","drag_and_drop"]
const allowed = [...allowedV1, "activate_link"]
const desktopTools = ["code_review_create","code_review_read","code_review_assess","code_review_render",
  "draft_create","draft_update","draft_read","draft_render","search_threads","thread_recall","use_skill","search_knowledge","browser_sources",
  "record_experience","skill_install","board_claim_intent","board_heartbeat_intent",
  "fleet_suggest_propose","spawn_worker","propose_expert_team","spawn_expert_team","list_workers","wait_workers","get_worker_status","worker_cancel","worker_release","collect_handback","board_read","cooperation_plan","cooperation_review","cooperation_status","ask_user","list_tab_locks","board_complete"]
const excluded = [
  // These can include hidden content, other sites, files or unrelated downloads.
  "analyze_image_fetch","get_page_html","upload_file",
  "download","downloads.find",
  // No arbitrary scripts.
  "evaluate",
]
const source = readFileSync(new URL("../../../chrome-extension/src/background/browser-bridge.ts", import.meta.url), "utf8")
const manifest = JSON.parse(readFileSync(join(extension, "manifest.json"), "utf8"))
for(const grants of [manifest.permissions,manifest.optional_permissions]) assert(!(grants||[]).includes("cookies"))
assert(!source.includes("chrome.cookies"))
const bridge = source.slice(source.indexOf("switch (toolName)"), source.indexOf("Unknown tool:"))
const legacy = Array.from(bridge.matchAll(/case\s+"([^"]+)":/g), m => m[1])
assert.deepEqual([...legacy,"get_interactive_snapshot"].sort(), [...allowedV1,...excluded].sort())
function decide(request) {
  assert.equal(request.stream, false)
  if(flow==="turn-context") {
    const text=JSON.stringify(request.messages)
    assert(!text.includes("PRIVATE_SKIP") && !text.includes("context_review"))
    if(round===0) {
      assert(text.includes("核对行程") && text.includes("ONE_SHOT_NOTE") && text.includes("ONE_SHOT_SKILL"))
    } else {
      assert.equal(round,1)
      assert(!text.includes("ONE_SHOT_NOTE") && !text.includes("ONE_SHOT_SKILL"))
      assert(text.includes("不引用继续"))
    }
    round++
    return []
  }
  if (flow === "stop") assert.equal(round, 0, "Stopping must not trigger another model call")
  if (flow === "deny" && round === 3) {
    assert.equal("tools" in request, false)
    assert.equal(request.messages.at(-1).role, "tool")
    assert.deepEqual(JSON.parse(request.messages.at(-1).content), {
      success: false,
      error_code: "user_denied",
      proven_not_dispatched: true,
      dispatched: false,
    })
    round++
    return []
  }
  if(flow==="file-denied" && round===2){
    assert.equal("tools" in request,false)
    assert.deepEqual(JSON.parse(request.messages.at(-1).content),{success:false,error_code:"user_denied",proven_not_dispatched:true,dispatched:false})
    round++
    return []
  }
  if (flow==="article-denied" && round===3) {
    assert.equal("tools" in request,false)
    assert.deepEqual(JSON.parse(request.messages.at(-1).content),{success:false,error_code:"user_denied",proven_not_dispatched:true,dispatched:false})
    round++
    return []
  }
  if (flow==="article-stale" && round===3) {
    assert.equal(request.messages.at(-1).role,"tool")
    assert.deepEqual(JSON.parse(request.messages.at(-1).content),{success:false,proven_not_dispatched:true,dispatched:false,error:"TASK_TAB_NOT_STARTED",error_code:"TASK_TAB_NOT_STARTED"})
    round++
    return []
  }
  if (flow === "cross" && round === 3) {
    assert.equal(request.messages.at(-1).role, "tool")
    const err = JSON.parse(request.messages.at(-1).content)
    assert.equal(err.success, false)
    assert.equal(err.error_code, "invalid_arguments")
    assert.equal(err.retryable, true)
    assert.equal(err.proven_not_dispatched, true)
    assert.equal(err.dispatched, false)
    assert.equal(typeof err.message, "string")
    assert(err.message.length > 0)
    round++
    return []
  }
  if (flow === "wait-timeout" && round === 2) {
    assert.equal("tools" in request, false)
    assert.deepEqual(request.messages.slice(-2).map(m => JSON.parse(m.content)), [
      { success:false, error_code:"WAIT_TIMEOUT" },
      { success:false, error_code:"skipped_after_failed_wait" },
    ])
    assert.equal(issued.shift(), "scroll")
    round++
    return []
  }
  if(flow.startsWith("picture-") && round===2){
    assert.equal("tools" in request,false)
    if(flow==="picture-denied"){
      assert.equal(request.messages.at(-1).role,"tool")
      assert.deepEqual(JSON.parse(request.messages.at(-1).content),{success:false,error_code:"user_denied",proven_not_dispatched:true,dispatched:false})
      assert(!JSON.stringify(request.messages).includes("base64,"))
    }else{
      const content=request.messages.at(-1).content
      assert.equal(content[1].type,"image_url")
      assert(content[1].image_url.url===picture,"only the exact reviewed bytes may reach the fixture")
      assert.equal(request.messages.at(-2).role,"tool")
      assert.equal(JSON.parse(request.messages.at(-2).content).data.reviewed,true)
      assert(!JSON.stringify(request.messages.slice(0,-1)).includes("base64,"))
    }
    round++
    return []
  }
  const expected = flow.startsWith("window-")
      ? ["get_page_text","get_visible_page_structure","get_interactive_snapshot","get_element_info","wait_for","click","select_option","type"]
      : flow === "desktop-web" ? [...allowed] : [...allowed,...desktopTools]
  assert.deepEqual(request.tools.map(t => t.function.name).sort(), expected.sort())
  assert(!JSON.stringify(request.messages).includes("HIDDEN_"))
  const results = request.messages.filter(m => m.role === "tool").map(m => JSON.parse(m.content))
  assert(results.every(x => x.success))
  const data = results.at(-1)?.data
  if (flow === reviewThread) return reviewModel(round++, data, issued)
  const tool = (name, extra = {}) => {
    assert(request.tools.some(t => t.function.name === name))
    const args = name === "list_tabs" || name === "create_tab" ? extra : { tabId, ...extra }
    issued.push(name)
    return { id: "call-" + issued.length, type: "function", function: { name, arguments: JSON.stringify(args) } }
  }
  if (flow.startsWith("window-")) {
    assert(!containsDailyDraft(request), "daily draft sent to the model")
    const id = Number(request.messages[0].content.match(/标签编号 (\d+)/)?.[1])
    assert(id > 0 && id !== tabId)
    assert.match(request.messages[0].content, /仅使用该任务窗口/)
    switch (round++) {
      case 0: return [tool("get_interactive_snapshot",{tabId:id})]
      case 1: {
        const button = data.rows.find(r=>r.label==="Apply")
        assert(button?.can_click && !button.ambiguous)
        return [tool("click",{tabId:id,snapshot_id:data.snapshot_id,element_id:button.id})]
      }
      case 2: return [tool("wait_for",{tabId:id,selector:"main"})]
      case 3: return [tool("get_page_text",{tabId:id})]
      case 4:
        assert.equal(data.tab_id,id)
        assert.match(data.text,/WINDOW_RECEIPT/)
        return []
      default: throw Error("Unexpected extra call in task window")
    }
  }
  if (flow === "panel-click") {
    assert.match(request.messages[0].content, /你正在执行 Chrome 网页任务/)
    assert.equal(request.messages.filter(m=>m.role==="user").at(-1).content,actOnPage)
    switch (round++) {
      case 0: return [tool("list_tabs")]
      case 1:
        assert.equal(data.find(t=>t.id===tabId)?.active,true)
        return [tool("get_interactive_snapshot")]
      case 2: {
        const button=data.rows.find(r=>r.label==="Apply")
        assert(button && !button.ambiguous && button.exact_label)
        return [tool("click",{snapshot_id:data.snapshot_id,element_id:button.id})]
      }
      case 3: return [tool("get_page_text")]
      case 4:
        assert.equal(data.tab_id,tabId)
        assert.match(data.text,/RESULT_APPLIED/)
        return []
      default: throw Error("Unexpected extra action on the fixture")
    }
  }
  if (flow === "panel-read" || flow === "desktop-web") {
    assert.equal(request.messages[0].role, "system")
    if (flow === "panel-read") {
      assert(request.messages[0].content.includes("你正在执行 Chrome 网页任务。"))
      assert.equal(request.messages.filter(m=>m.role==="user").at(-1).content,onPage)
    } else {
      assert.match(request.messages[0].content, localDate)
      assert.deepEqual(request.messages.filter(m => m.role === "user"), [
        { role: "user", content: "使用 Computer Use 查看前三项" },
      ])
    }
    switch (round++) {
      case 0: return [tool("list_tabs")]
      case 1:
        assert.equal(data.find(t => t.id === tabId)?.origin, origin)
        return [tool("get_page_text")]
      case 2:
        assert.equal(data.tab_id, tabId)
        assert.equal(data.origin, origin)
        assert.match(data.observation_id, /^[a-f0-9-]{36}$/)
        assert.deepEqual(data.text.match(/ITEM_[A-Z]+/g), desktopItems)
        return []
      default: throw Error("Unexpected desktop web tool request")
    }
  }
  if(flow.startsWith("article-")){
    const targetOrigin=new URL(articleTarget).origin
    // No path disclosure from listing, snapshots or navigation. Only the
    // separately reviewed page excerpt carries its displayed source URL.
    const checked = structuredClone(request.messages)
    if (flow === "article-open" && round === 5) {
      const last = checked.at(-1)
      assert.equal(last.role, "tool")
      const receipt = JSON.parse(last.content)
      assert.equal(receipt.data.display_url, articleTarget)
      delete receipt.data.display_url
      last.content = JSON.stringify(receipt)
    }
    assert(!JSON.stringify(checked).includes("ch01-") && !JSON.stringify(checked).includes("article_url"))
    switch(round++){
      case 0: return [tool("list_tabs")]
      case 1:
        assert.equal(data.find(t=>t.id===tabId)?.origin,new URL(articleSource).origin)
        return [tool("get_interactive_snapshot")]
      case 2: {
        assert.equal(data.complete,true)
        const links=data.rows.filter(r=>r.article_origin)
        assert.deepEqual(links.map(r=>r.label),["Install","Redirect"])
        assert(links.every(r=>r.article_origin===targetOrigin))
        const row=links[Number(flow==="article-redirect")]
        return [tool("navigate",{snapshot_id:data.snapshot_id,element_id:row.id,open_article:true})]
      }
      case 3:
        assert.equal(flow,"article-open")
        assert.deepEqual(data,{opened_background:true,address_matched:true,content_verified:false,refresh_required:true})
        return [tool("list_tabs")]
      case 4: {
        const article=data.find(t=>t.origin===targetOrigin)
        assert(article && !article.active && article.id!==tabId)
        assert(data.find(t=>t.id===tabId)?.active)
        articleTab=article.id
        return [tool("get_page_text",{tabId:articleTab})]
      }
      case 5: assert(data.text.includes("SYNTHETIC_ARTICLE"));return []
      default: throw Error("Unexpected model turn after article navigation")
    }
  }
  if(flow.startsWith("file-")){
    const file=downloadCase(flow)
    const filenameHint=file.path.split("/").at(-1)
    const bytes=Buffer.byteLength(file.body||"")
    const filename=flow==="file-repeat"?"report (1).txt":filenameHint
    const messages=JSON.stringify(request.messages)
    if (messages.includes(fileBody) || /SECRET_(?:DOC|TABLE|DATA|MANUAL)|=1\+1/.test(messages))throw Error("File disclosure")
    switch(round++){
      case 0:return [tool("list_tabs")]
      case 1:{
        tabId=data[0].id
        const directory=file.path.split("/").at(-2)
        const call=tool("browser_download",{text:file.label,filenameHint,...(directory?{sourceDirectory:directory}:{})})
        if(!file.reject) issued.push("browser_download")
        return [call]
      }
      case 2:
        assert.deepEqual(data,{dispatched:"browser_download",filename,bytes,state:"completed",transport:"downloads",source:"download"})
        return [tool("downloads_find",{filenameHint})]
      case 3:
        assert.deepEqual(data,{matches:[{filename,bytes,source:"cache"}],count:1,search_mode:"current_tab"})
        return []
    }
  }
  if(flow.startsWith("picture-")){
    if(round++ === 0) return [tool("list_tabs")]
    assert.equal(data.find(t=>t.id===tabId)?.active,true)
    const image=flow==="picture-area"
    const call=tool(image?"analyze_image":"screenshot",image?{selector:"img.chart",prompt:"图表数据"}:{prompt:"可见标题"})
    if(flow!=="picture-blocked") issued.push(call.function.name)
    return [call]
  }
  const locate = label => {
    assert.equal(data.complete, true)
    assert.equal(data.rows.length, 10)
    assert.equal(data.rows.find(r => r.label === "Clip")?.exact_label,false)
    assert.equal(data.rows.find(r => r.label === "界".repeat(42))?.exact_label,false)
    const row = data.rows.find(r => r.label === label)
    assert(row && !row.ambiguous && row.exact_label)
    return { snapshot_id: data.snapshot_id, element_id: row.id }
  }
  if (["member","guest","returning","reload","cross","switch"].includes(flow)) {
    switch (round++) {
      case 0: return [tool("list_tabs")]
      case 1:
        assert.equal(data.length,1)
        assert.equal(data[0].origin,flow==="guest"?other:origin)
        assert.equal(data[0].id,tabId)
        return [tool(flow==="cross" || flow==="switch" ? "get_interactive_snapshot" : "get_page_text")]
      case 2: {
        if (flow==="cross" || flow==="switch") {
          assert.equal(data.complete,true)
          const label=flow==="switch"?"Apply":"Elsewhere"
          const row=data.rows.find(r=>r.label===label)
          assert(row && !row.ambiguous && row.exact_label)
          const number={snapshot_id:data.snapshot_id,element_id:row.id}
          return flow==="switch" ? [tool("click",number)] : [tool("navigate",{...number,url:other+"/session"})]
        }
        assert.notEqual(flow,"reload","stale read was not cancelled")
        assert(data.text.includes(flow==="guest"?"DEMO_GUEST":"DEMO_ACTIVE"))
        assert(!data.text.includes(flow==="guest"?"DEMO_ACTIVE":"DEMO_GUEST"))
        return []
      }
      default: throw Error("Unexpected turn after a stale page request")
    }
  }
  if (flow === "tasktab") {
    switch (round++) {
      case 0: return [tool("list_tabs")]
      case 1: tabId=data[0].id; return [tool("create_tab",{url:origin+"/"})]
      case 2:
        assert.equal(data.origin,origin)
        assert.notEqual(data.id,tabId)
        tabId=data.id
        return [tool("close_tab")]
      case 3: assert.deepEqual(data,{closed:true,tabId,dispatched:"close_tab"});return []
      default: throw Error("Unexpected tab lifecycle call")
    }
  }
  if (flow === "horizontal") {
    switch (round++) {
      case 0: return [tool("list_tabs")]
      case 1: tabId=data[0].id; return [tool("scroll",{deltaX:275})]
      case 2:
        assert.deepEqual(data,{axis:"x",deltaRequested:275,moved:true,content_verified:false})
        return [tool("scroll_to",{deltaX:-275})]
      case 3:
        assert.deepEqual(data,{axis:"x",deltaRequested:-275,moved:true,content_verified:false})
        return []
      default: throw Error("Unexpected model call")
    }
  }
  if (flow === "wait-timeout" || flow === "wait-states") {
    switch (round++) {
      case 0: return [tool("list_tabs")]
      case 1:
        tabId = data[0].id
        if (flow === "wait-timeout") {
          return [tool("wait_for", { selector:"dialog[open]", timeout:250, interval:100 }), tool("scroll",{deltaY:200})]
        }
        return [tool("wait_for",{ selector:'[role="status"]' }),
          tool("wait_for",{ selector:"table tbody tr" }),
          tool("wait_for",{ selector:'[aria-busy="true"]', state:"hidden" })]
      case 2:
        assert.deepEqual(results.slice(1).map(x => x.data), [
          { selector:'[role="status"]', present:true, visibility_verified:false },
          { selector:"table tbody tr", present:true, visibility_verified:false },
          { selector:'[aria-busy="true"]', present:false, visibility_verified:false },
        ])
        return []
      default: throw Error("Unexpected wait continuation")
    }
  }
  if (flow === "structure") {
    switch (round++) {
      case 0: return [tool("list_tabs")]
      case 1: tabId = data[0].id; return [tool("get_visible_page_structure"),
        tool("wait_for", { selector:"article", state:"hidden", timeout:900, interval:120 }),
        tool("wait_for", { selector:"p", interval:100 }),
        tool("wait_for", { network_idle:true, timeout:500, settle_ms:0 })]
      case 2:
        assert.deepEqual(results[1].data, { tags:["main","h1","p"], scope:"viewport", truncated:false, complete_for_page:false })
        assert.deepEqual(results[2].data, { present:false, tag:"article", visibility_verified:false })
        assert.deepEqual(results[3].data, { present:true, tag:"p", visibility_verified:false })
        assert.deepEqual(results[4].data, { waited:true, load_verified:false })
        return []
      default: throw Error("Unexpected model call")
    }
  }
  if (flow === "fields") {
    switch (round++) {
      case 0: return [tool("list_tabs")]
      case 1: tabId=data[0].id; return [tool("get_interactive_snapshot")]
      case 2: return [tool("get_element_info", locate("Search"))]
      case 3:
        assert.equal(data.tag,"input")
        assert(data.width>0 && data.height>0)
        assert.deepEqual(Object.keys(data).sort(),["height","tag","width"])
        return [tool("get_interactive_snapshot")]
      case 4: return [tool("get_element_info", locate("View"))]
      case 5:
        assert.equal(data.tag,"select")
        assert(data.width>0 && data.height>0)
        assert.deepEqual(Object.keys(data).sort(),["height","tag","width"])
        return []
      default: throw Error("Unexpected field inspection call")
    }
  }
  if(flow==="form") {
    switch(round++) {
      case 0: return [tool("list_tabs")]
      case 1: tabId=data[0].id; return [tool("get_interactive_snapshot")]
      case 2: return [tool("fill_form",{fields:[
        {text:"Author",value:"名字甲",clear_first:true}, {text:"City",value:"城市乙"}]})]
      case 3: assert.equal(data.filled,2); return [tool("get_interactive_snapshot")]
      case 4: return [tool("drag_and_drop",{from_text:"Apply",to_text:"Bucket",exact:true})]
      case 5: assert.equal(data.dispatched,"drag_and_drop");return [tool("get_interactive_snapshot")]
      case 6: return [tool("navigate",{...locate("More"),url:origin+"/next"})]
      case 7: assert(data.refresh_required && !data.effect_verified);return []
      default: throw Error("Unexpected model call")
    }
  }
  if (flow === "options") {
    switch (round++) {
      case 0: return [tool("list_tabs")]
      case 1: tabId=data[0].id; return [tool("get_interactive_snapshot")]
      case 2: return [tool("hover", {text:"Apply", exact:true})]
      case 3: assert.equal(data.dispatched,"hover"); return [tool("get_interactive_snapshot")]
      case 4: return [tool("dblclick",{text:"Apply"})]
      case 5: assert.equal(data.dispatched,"dblclick"); return [tool("get_interactive_snapshot")]
      case 6: return [tool("select_option",{text:"View",value:"Details"})]
      case 7: assert.equal(data.selected,true); return []
      default: throw Error("Unexpected model call")
    }
  }
  switch (round++) {
    case 0: return [tool("list_tabs")]
    case 1:
      assert.equal(data.length, 1)
      assert.equal(data[0].origin, origin)
      tabId = data[0].id
      if (flow === "deny") return [tool("get_interactive_snapshot")]
      return [tool("wait_for", { selector: "main" }), tool("get_page_text"), tool("get_interactive_snapshot")]
    case 2:
      if (flow === "allow") {
        assert.equal(results[1].data.present, true)
        assert.match(results[2].data.text, /VISIBLE_TEXT/)
        assert.match(results[2].data.observation_id,/^[a-f0-9-]{36}$/)
      }
      return [tool("type", { ...(flow === "allow" ? {text:"Search", exact:true} : locate("Search")), value: phrase })]
    case 3:
      assert.equal(flow, "allow")
      assert.deepEqual(data, { typed: true, chars: 3, locator_kind: "snapshot" })
      return [tool("get_interactive_snapshot")]
    case 4: return [tool("get_element_info", {text:"Apply"})]
    case 5:
      assert.equal(data.tag, "button")
      assert(data.width > 0 && data.height > 0)
      assert(!("text" in data))
      return [tool("get_interactive_snapshot")]
    case 6: return [tool("click", {text:"Apply",exact:true}), tool("scroll_to", { amount: 420 }), tool("press_key", { key: "PageDown" })]
    case 7:
      assert.equal(results.at(-3).data.clicked, true)
      assert.equal(results.at(-2).data.deltaRequested, 420)
      assert.equal(data.key_sent, "PageDown")
      return []
    default: throw Error("Unexpected model call")
  }
}

function pipe(child) {
  let index = 0, buffer = ""
  const pending = new Map()
  child.stdio[4].setEncoding("utf8").on("data", text => {
    const rows = (buffer + text).split("\0")
    buffer = rows.pop()
    for (const raw of rows) {
      const msg = JSON.parse(raw)
      pending.get(msg.id)?.(msg)
    }
  })
  return (method, params = {}, sessionId) => new Promise((ok, fail) => {
    const id = ++index
    const timer = setTimeout(() => fail(Error("CDP timeout " + method)), 5000)
    pending.set(id, msg => {
      clearTimeout(timer)
      pending.delete(id)
      msg.error ? fail(Error(method + " failed")) : ok(msg.result)
    })
    child.stdio[3].write(JSON.stringify({ id, method, params, sessionId }) + "\0")
  })
}
async function attach(path) {
  assert(["sidepanel.html", "tabs/cockpit.html", "tabs/workspace.html", ...miniPaths].includes(path) || (!!path && path === reviewPath()))
  const page = await wait(path, async () => (await send("Target.getTargets")).targetInfos.find(t => t.url === base + path))
  const { sessionId } = await send("Target.attachToTarget", { targetId: page.targetId, flatten: true })
  const call = (method, params) => send(method, params, sessionId)
  const read = async expression => {
    const result = await call("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true })
    if (result.exceptionDetails) throw Error("Extension UI unavailable")
    return result.result.value
  }
  return { read, call, id: page.targetId }
}
let cockpit, picture, outboundPrompts = 0
async function confirm(name, action = "allow", stage) {
  if (flow === "outbound") {
    // Stdio requests are asynchronous. Wait for this prompt's actual
    // arrival before looking for the popup, as the previous one may
    // still be closing after a refusal, tab change or completed request.
    const seen = await wait("external approval " + name, () =>
      panel.read("events.filter(([k,t])=>k==='security.confirmation.request' && t?.startsWith('mcp-'))["+outboundPrompts+"]?.[5]"))
    assert.equal(seen,name)
    outboundPrompts++
  } else {
    await wait("model tool " + name, () => issued.length)
    assert.equal(issued.shift(), name)
  }
  const inline = flow !== "outbound" && expectsInline(name, flow.startsWith("window-"))
    ? await inlineReview(panel.read, wait, name, action) : null
  let read, call, code, preview
  if (inline) {
    preview = inline.preview
  } else {
    if (!cockpit || !(await send("Target.getTargets")).targetInfos.some(t => t.targetId === cockpit.id)) {
      cockpit = await attach("tabs/cockpit.html")
    }
    read = cockpit.read
    call = cockpit.call
    if(stage==="save") await wait("download review",()=>read('document.querySelector("section pre")?.innerText.includes("第 2 步")'))
    if(stage===2) await wait("second review",()=>read('document.querySelector("section pre")?.innerText.includes("第 2 步")'))
    code = await wait("review " + name, () => read('(()=>{const s=document.querySelector("input[maxlength=\\"6\\"]")?.closest("section");return s?.innerText.includes("确认抬升 · ' + name + '") && s.innerText.match(/不可粘贴）：([A-F0-9]{6})/)?.[1]})()'))
    preview = await read('document.querySelector("input[maxlength=\\"6\\"]").closest("section").querySelector("pre").innerText')
  }
  if (flow === "outbound") {
    assert(preview.includes("外部助手") && preview.includes("对方服务"))
    assert(!preview.includes("untrusted-test-client"))
  }
  if (name === "code_review_create") assert(preview.includes("https://fixture.invalid/example/demo") && preview.includes("不会读取仓库"))
  else if (flow === "panel-open" || flow === "panel-refuse" || flow.startsWith("window-")) {
    if (name === "create_tab") assert(preview.includes(articleTarget))
    else assert(preview.includes("#" + articleTab) && preview.includes(new URL(articleTarget).origin))
  }
  else if (flow.startsWith("article-") && name !== "list_tabs") {
    const readArticle=name==="get_page_text"
    assert(preview.includes(new URL(readArticle ? articleTarget : articleSource).origin))
    assert(preview.includes("#" + (readArticle ? articleTab : tabId)))
    if (name==="get_interactive_snapshot") assert(preview.includes("目标站点"))
    if (name==="navigate") {
      assert(preview.includes(flow==="article-redirect"?articleRedirect:articleTarget))
      assert(preview.includes("后台新标签页") && preview.includes("另行确认"))
      assert(preview.includes("手动核对") && preview.includes("未编辑且未接管"))
      if (flow==="article-stale") {
        const change=await wait("anchor change listener",()=>changeLink)
        change()
        await wait("changed live article href",()=>linkChanged)
      }
    }
  } else if (name !== "list_tabs") assert(preview.includes(flow==="guest"?other:origin) && preview.includes("#" + tabId))
  if(name==="browser_download"){
    const file=downloadCase(flow)
    assert(preview.includes("纯文本") && preview.includes(origin+file.path))
    if(stage==="save")assert(preview.includes(Buffer.byteLength(file.body)+" 字节"))
  }
  if(stage===1) assert(preview.includes("第 1 步") && preview.includes("不会把图片交给模型"))
  if(stage===2){
    assert(preview.includes("第 2 步") && preview.includes("http://127.0.0.1:"))
    picture=await wait("private reviewed PNG",()=>read('(()=>{const image=document.querySelector(\'img[alt="标注截图"]\');return image?.complete&&image.naturalWidth?image.src:null})()'))
    assert(picture.startsWith("data:image/png;base64,"))
    const bytes=Buffer.from(picture.split(",")[1],"base64")
    assert(bytes.length<=200*1024)
    if(flow==="picture-area"){
      assert.equal(bytes.readUInt32BE(16),140)
      assert.equal(bytes.readUInt32BE(20),80)
    }else assert(bytes.readUInt32BE(16)>140)
  }
  if (action === "hold") return
  if (action==="reload" || action==="switch") {
    // Deliberately leave the old prompt open while our test tab changes.
    await panel.read(action==="reload" ? "chrome.tabs.reload("+tabId+")" :
      "chrome.tabs.update("+tabId+",{url:"+JSON.stringify(other+"/session")+"})")
    return
  }
  if(flow==="horizontal" && name!=="list_tabs") assert(preview.includes(name==="scroll"?"向右滚动 275 像素":"向左滚动 275 像素"))
  if (name === "wait_for" && flow.startsWith("wait-")) {
    assert(preview.includes(stage) && preview.includes("不保证元素可见"))
  }
  if(name==="fill_form") for(const text of ["Author","City","名字甲","城市乙"]) assert(preview.includes(text))
  if(name==="drag_and_drop") assert(preview.includes("Apply") && preview.includes("Bucket"))
  if(name==="navigate" && !flow.startsWith("article-")) assert(preview.includes("More") && preview.includes(origin+"/next"))
  if (name === "select_option") assert(preview.includes("View") && preview.includes("Details"))
  if (name === "type") assert(preview.includes(phrase) && preview.includes("Search"))
  if (name === "click" || name === "get_element_info") {
    assert(preview.includes(flow === "fields" ? (round === 3 ? "Search" : "View") : "Apply"))
  }
  if (inline) {
    const point = await wait("visible " + name, () => panel.read(`(() => {
      const button = document.querySelector(${JSON.stringify(inline.selector)})
      if (!button?.offsetWidth || button.disabled) return
      button.scrollIntoView({block:"center",behavior:"instant"})
      const r = button.getBoundingClientRect(), x = r.x+r.width/2, y = r.y+r.height/2
      if (button.contains(document.elementFromPoint(x,y))) return { x, y }
    })()`))
    for (const type of ["mousePressed", "mouseReleased"]) {
      await panel.call("Input.dispatchMouseEvent", { type, ...point, button:"left", clickCount:1 })
    }
    console.log("Reviewed in panel", name, action)
    return
  }
  const click = async target => {
    const point = await wait("enabled " + target, () => read('(()=>{const input=document.querySelector("input[maxlength=\\"6\\"]");const el=' +
      (target === "input" ? 'input' : '[...input.closest("section").querySelectorAll("button")].find(b=>b.textContent.trim()==="' + target + '")') +
      ';if(!el||el.disabled)return;el.scrollIntoView({block:"center",behavior:"instant"});const r=el.getBoundingClientRect(),x=r.x+r.width/2,y=r.y+r.height/2;if(el.contains(document.elementFromPoint(x,y)))return {x,y}})()'))
    for (const type of ["mousePressed", "mouseReleased"]) {
      await call("Input.dispatchMouseEvent", { type, ...point, button: "left", clickCount: 1 })
    }
  }
  if (action === "allow") {
    await click("input")
    for (const key of code) {
      await call("Input.dispatchKeyEvent", { type: "keyDown", key, text: key })
      await call("Input.dispatchKeyEvent", { type: "keyUp", key })
    }
  }
  await click({allow: "允许", deny: "拒绝", stop: "拒绝并停止"}[action])
  console.log("Reviewed", name, action)
}

// The desktop fixture owns a throwaway account and its grant. Keep both out
// of argv, the real browser environment, terminal output and test artifacts.
async function exerciseOutbound(records, executable) {
  flow = "outbound"
  const hostAction = async action => {
    const start = records.length
    rust.stdin.write(action + "\n")
    return wait(action, () => records.slice(start).find(r => r.action === action))
  }
  const children = new Set()
  const spawnAssistant = (account, mode) => {
    assert(typeof account.grant === "string" && account.grant.startsWith("cmg_") && account.dir)
    const child = spawn(resolve(executable), [mode], {
      env: { PATH: env.PATH, SystemRoot: env.SystemRoot, HOME: account.dir,
        LOCALAPPDATA: account.dir, CMSPARK_OUTBOUND_GRANT: account.grant },
      cwd: profile, stdio: ["pipe", "pipe", "ignore"]
    })
    children.add(child)
    child.on("error", () => { failure = Error("Cannot start MCP client") })
    child.stdin.on("error", () => { failure = Error("MCP input closed unexpectedly") })
    child.once("close", () => children.delete(child))
    return child
  }
  const check = async (account, interactive) => {
    const child = spawnAssistant(account, "mcp-check")
    let output = ""
    child.stdout.setEncoding("utf8").on("data", chunk => { output += chunk })
    await wait("MCP status", () => !children.has(child))
    assert.equal(child.exitCode, 0)
    assert(!output.includes("cmg_"))
    let state
    try { state = JSON.parse(output) } catch { throw Error("Invalid MCP status") }
    assert(state.registered && state.browser && !state.task_active && state.interactive === interactive)
    assert.equal(state.assistant, interactive ? "其他 MCP 客户端" : "Kimi Code")
  }
  const session = async (account, interactive) => {
    const child = spawnAssistant(account, "mcp-serve")
    const responses = new Map()
    createInterface({ input: child.stdout }).on("line", line => {
      try {
        if (line.includes("cmg_")) throw Error()
        const response = JSON.parse(line)
        if (!Number.isSafeInteger(response.id) || responses.has(response.id)) throw Error()
        responses.set(response.id, response)
      } catch { failure = Error("Unexpected MCP stdout frame") }
    })
    let next = 0
    const request = (method, params) => {
      const id = ++next
      child.stdin.write(JSON.stringify({ jsonrpc:"2.0", id, method, params }) + "\n")
      return id
    }
    const reply = id => wait("MCP response #" + id, () => {
      if (child.exitCode != null) throw Error("MCP exited before its response")
      return responses.get(id)
    })
    const tool = (name, args = {}) => request("tools/call", {name:"cmspark__" + name, arguments:args})
    const result = async id => {
      const response = await reply(id)
      assert(response.result?.isError === false, "MCP call #" + id + " failed")
      try { return JSON.parse(response.result.content[0].text) }
      catch { throw Error("Malformed MCP result") }
    }
    const refused = async (id, reason) => {
      const response = await reply(id)
      assert.equal(response.result?.isError, true)
      if (reason) assert.equal(response.result.content[0].text, reason)
    }
    const close = async () => {
      child.stdin.end()
      await wait("MCP session closed", () => !children.has(child))
      assert.equal(child.exitCode, 0)
    }
    const crash = async () => {
      // Do not close stdin or run the normal MCP shutdown handler.
      assert(child.kill("SIGKILL"))
      await wait("MCP forced termination", () => !children.has(child))
      assert(child.signalCode === "SIGKILL" || (process.platform === "win32" && child.exitCode !== 0))
    }
    const hello = await reply(request("initialize", { protocolVersion:"2025-06-18",
      clientInfo:{name:"untrusted-test-client",version:"1"}, capabilities:{} }))
    assert.equal(hello.result?.serverInfo?.name, "cmspark")
    child.stdin.write(JSON.stringify({jsonrpc:"2.0", method:"notifications/initialized"}) + "\n")
    const list = await reply(request("tools/list", {}))
    const names = ["get_page_text","list_tabs","wait_for"]
    if (interactive) names.push("click","navigate","type")
    assert.deepEqual(list.result.tools.map(t => t.name).sort(), names.sort().map(t => "cmspark__" + t))
    for (const [name,args] of [["get_cookies",{}],["screenshot",{tabId:1}],
      ["get_interactive_snapshot",{tabId:1}],["get_page_text",{tabId:1,review_comparison:true}]]) {
      assert.equal((await reply(tool(name,args))).error?.code,-32602)
    }
    return {tool, request, reply, result, refused, close, crash}
  }
  const share = async ({tool,result}) => {
    const listing = tool("list_tabs")
    await confirm("list_tabs")
    await wait("desktop selected page", async () => (await hostAction("outbound-select")).selected)
    const items = await result(listing)
    assert.equal(items.length, 1)
    assert.deepEqual(Object.keys(items[0]).sort(), ["id", "origin", "title"])
    assert.equal(items[0].origin, origin)
    tabId = items[0].id
    assert(Number.isSafeInteger(tabId))
  }
  const readAndWait = async ({tool,result,refused}) => {
    await refused(tool("get_page_text", {tabId:tabId+1}),"PAGE_NOT_SHARED")
    const read = tool("get_page_text", {tabId})
    await confirm("get_page_text")
    const excerpt = await result(read)
    assert(excerpt.text.includes("VISIBLE_TEXT") && !excerpt.text.includes("HIDDEN_"))
    assert(!("observation_id" in excerpt) && !("provenance" in excerpt))
    const idle = tool("wait_for", {tabId})
    await confirm("wait_for")
    assert.equal((await result(idle)).waited, true)
  }
  const switchAway = async (client, id, choosing = false) => {
    const temp = await panel.read("chrome.tabs.get(" + tabId + ").then(t=>chrome.tabs.create({active:true,windowId:t.windowId,url:'about:blank'})).then(t=>t.id)")
    assert(Number.isSafeInteger(temp))
    if (choosing) {
      // The desktop still displays its candidate. A late click on that row
      // must fail even though the toolbar can still see the original tab.
      await wait("new tab activated", () => panel.read("chrome.tabs.get("+temp+").then(t=>t.active&&t.status==='complete')"))
      await hostAction("outbound-select")
    }
    await client.refused(id, "PAGE_CHANGED_OR_EXPIRED")
    await panel.read("chrome.tabs.remove("+temp+")")
    await panel.read("chrome.tabs.update("+tabId+",{active:true})")
    await client.refused(client.tool("get_page_text",{tabId}),"CALL_LIST_TABS_AND_SELECT_PAGE")
  }
  try {
    const readerAccount = await hostAction("outbound-issue-read")
    const writerAccount = await hostAction("outbound-issue")
    const writer = await session(writerAccount, true)
    const owner = await session(readerAccount, false)
    await share(owner)
    const previousTab = tabId
    await writer.refused(writer.tool("get_page_text",{tabId:previousTab}),"PAGE_BUSY")
    const killedAt = performance.now()
    await owner.crash()
    const reader = await session(readerAccount, false)
    // Never retry an approval or action. A fresh process must fail closed
    // on the old page both while it is busy and after the owner is reaped.
    await wait("orphaned MCP page released", async () => {
      const probe = await reader.reply(reader.tool("get_page_text",{tabId:previousTab}))
      assert.equal(probe.result?.isError,true)
      const reason = probe.result.content[0].text
      if (reason === "PAGE_BUSY") {
        await sleep(180)
        return false
      }
      assert.equal(reason,"CALL_LIST_TABS_AND_SELECT_PAGE")
      return true
    })
    const elapsed = Math.ceil(performance.now() - killedAt)
    assert(elapsed <= 8000, "Orphaned MCP page remained reserved for more than 8 seconds")
    await share(reader)
    assert.equal(tabId,previousTab)
    assert.deepEqual(pageEvents,[])
    console.log("PASS MCP idle owner killed, page released in",elapsed,"ms and new process approved independently")
    // Both mcp-check and EOF on another server use close. Neither may
    // release this process's selected page, even with the identical grant.
    await check(readerAccount,false)
    const other = await session(readerAccount, false)
    for (const client of [other,writer]) {
      await client.refused(client.tool("list_tabs"),"PAGE_BUSY")
      await client.refused(client.tool("get_page_text",{tabId}),"PAGE_BUSY")
    }
    await other.close()
    for (const [name,args] of [["click",{tabId,text:"Apply"}],["type",{tabId,text:"Search",value:phrase}],
      ["navigate",{tabId,text:"More",url:origin+"/next"}]]) {
      await reader.refused(reader.tool(name,args),"PROFILE_FORBIDDEN")
    }
    await readAndWait(reader)
    assert.deepEqual(pageEvents,[])
    await hostAction("outbound-revoke-read")
    await reader.refused(reader.tool("list_tabs"))
    await reader.close()
    console.log("PASS MCP read-only profile, mcp-check, cross-client and same-grant process isolation")
    const {request, reply, tool, result} = writer
    const staleChoice = tool("list_tabs")
    await confirm("list_tabs")
    await wait("user is choosing page", async () => (await hostAction("outbound-ready")).ready)
    await switchAway(writer, staleChoice, true)
    const original = tabId
    const duplicate = await panel.read("chrome.tabs.get("+original+").then(t=>chrome.tabs.create({active:true,windowId:t.windowId,url:"+JSON.stringify(origin+"/")+"})).then(t=>t.id)")
    assert(Number.isSafeInteger(duplicate) && duplicate!==original)
    for (const action of ["reload","remove"]) {
      await wait("duplicate page ready", () => panel.read("chrome.tabs.get("+duplicate+").then(t=>t.active&&t.status==='complete')"))
      await share(writer)
      assert.equal(tabId, duplicate)
      const outstanding = tool("get_page_text", {tabId})
      await confirm("get_page_text","hold")
      await panel.read("chrome.tabs."+action+"("+duplicate+")")
      await writer.refused(outstanding, "PAGE_CHANGED_OR_EXPIRED")
      await writer.refused(tool("get_page_text",{tabId}),"CALL_LIST_TABS_AND_SELECT_PAGE")
    }
    await panel.read("chrome.tabs.update("+original+",{active:true})")
    console.log("PASS MCP stale picker, same-URL reload and tab closure retire the reviewed page")
    await share(writer)
    assert.equal(tabId,original)
    await check(writerAccount,true)
    await readAndWait(writer)
    const write = tool("type", {tabId, text:"Search", value:phrase})
    await confirm("get_interactive_snapshot")
    await confirm("type")
    assert.deepEqual(await result(write), {typed:true, chars:3, locator_kind:"snapshot"})
    await wait("MCP input", () => pageEvents.includes("/typed"))
    const click = tool("click", {tabId, text:"Apply"})
    await confirm("get_interactive_snapshot")
    await confirm("click")
    assert.deepEqual(await result(click), {clicked:true, locator_kind:"snapshot"})
    await wait("MCP click", () => pageEvents.includes("/clicked"))
    assert.deepEqual(pageEvents.splice(0), ["/typed","/clicked"])
    console.log("PASS MCP approved current page only, read, wait, type and click with local snapshots")
    const refused = tool("click", {tabId, text:"Apply"})
    await confirm("get_interactive_snapshot")
    await confirm("click", "deny")
    const refusal = await reply(refused)
    assert.equal(refusal.result?.isError, true)
    assert.equal(refusal.result.content[0].text, "USER_DENIED")
    assert.equal((await reply(tool("get_page_text",{tabId}))).result?.isError,true)
    assert.deepEqual(pageEvents, [])
    const navigate = () => tool("navigate", {tabId, text:"More", url:origin+"/next"})
    await share(writer)
    const denied = navigate()
    await confirm("get_interactive_snapshot")
    await confirm("navigate","deny")
    await writer.refused(denied, "USER_DENIED")
    await writer.refused(tool("get_page_text",{tabId}),"CALL_LIST_TABS_AND_SELECT_PAGE")
    await share(writer)
    const stale = navigate()
    await confirm("get_interactive_snapshot")
    await confirm("navigate","hold")
    await switchAway(writer, stale)
    assert.deepEqual(pageEvents, [])
    console.log("PASS MCP navigation refused or invalidated before the second approval never runs")
    await share(writer)
    const open = navigate()
    await confirm("get_interactive_snapshot")
    await confirm("navigate")
    assert.equal((await result(open)).refresh_required, true)
    await wait("MCP same-site navigation", () => pageEvents.includes("/next"))
    assert.equal((await reply(tool("get_page_text",{tabId}))).result?.isError,true)
    assert.deepEqual(pageEvents.splice(0), ["/next"])
    console.log("PASS MCP refused click has no side effects, navigation retires the page grant")
    await share(writer)
    const switching = tool("get_page_text", {tabId})
    await confirm("get_page_text", "hold")
    await switchAway(writer, switching)
    console.log("PASS MCP pending read stays revoked after switching away and back")
    await share(writer)
    const pending = tool("get_page_text", {tabId})
    await confirm("get_page_text", "hold")
    await hostAction("outbound-revoke")
    assert.equal((await reply(pending)).result?.isError,true)
    assert.equal((await reply(tool("list_tabs"))).result?.isError,true)
    const revoked = await reply(request("tools/list", {}))
    assert(revoked.error || revoked.result?.tools.length===0)
    console.log("PASS MCP revocation cancels pending access and revokes the same stdio session")
    await writer.close()
  } finally {
    for (const child of children) child.kill()
  }
}

let panel
async function exerciseBrowser() {
  const servePage = (req, res) => {
    if(articleHosts.includes(req.headers.host)) {
      const address = "https://"+req.headers.host+req.url
      if(address===articleSource) {
        res.writeHead(200,{"Content-Type":"text/html; charset=utf-8","Cache-Control":"no-store"})
        return res.end('<!doctype html><title>Public docs</title><main><a href="'+articleTarget+'">Install</a> '+
          '<a href="'+articleRedirect+'">Redirect</a> <a href="'+articleTarget+'?token=private">Query</a> '+
          '<a href="'+articleTarget+'" download>Download</a> <a href="'+articleTarget+'" ping="/never">Ping</a></main>'+
          '<script>fetch("/change-link").then(r=>r.text()).then(url=>{document.links[0].href=url;fetch("/link-changed")})</script>')
      }
      if(req.url==="/change-link"){changeLink=()=>res.end(articleFinal);return}
      if(req.url==="/link-changed"){linkChanged=true;return res.end()}
      if(req.url==="/window-click"){windowClicks.push(flow);return res.end()}
      if([articleTarget,articleRedirect,articleFinal].includes(address)) {
        articleRequests.push(address)
        if(req.headers.referer) failure=Error("The new tab leaked the source referrer")
        if(address===articleRedirect) return res.writeHead(302,{"Location":articleFinal}).end()
        res.writeHead(200,{"Content-Type":"text/html; charset=utf-8","Cache-Control":"no-store"})
        if(flow==="window-task") return res.end(`<!doctype html><title>Task</title><button type=button
          onclick="fetch('/window-click');setTimeout(()=>document.body.insertAdjacentHTML('beforeend','<main>WINDOW_RECEIPT</main>'),80)">Apply</button>`)
        if(flow==="window-ignored" || flow==="window-takeover") return res.end(`<!doctype html><title>Task</title>
          <button type=button onclick="fetch('/window-click');if(event.isTrusted) document.body.append('TRUSTED')">Apply</button>`)
        return res.end('<!doctype html><title>Local docs</title><p>SYNTHETIC_ARTICLE</p>')
      }
      return res.writeHead(404).end()
    }
    const direct=Object.values(directFiles).find(file=>file.path===req.url)
    if(direct){
      fileRequests.push(req.url)
      if(req.headers.cookie || req.headers.authorization || req.headers.referer)failure=Error("Non-anonymous file request")
      if(req.url==="/redirect.txt"){
        res.writeHead(302,{"Location":other+"/report.txt"})
        return res.end()
      }
      res.writeHead(200,{"Content-Type":direct.mime+"; charset=utf-8","Content-Length":Buffer.byteLength(direct.body)})
      return res.end(direct.body)
    }
    if(req.url==="/chart.svg"){
      res.writeHead(200,{"Content-Type":"image/svg+xml"})
      return res.end('<svg xmlns="http://www.w3.org/2000/svg" width="140" height="80"><rect width="120" height="40" fill="teal"/></svg>')
    }
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store" })
    if (req.url === "/") return res.end(fixture)
    if (req.url === "/apply") return res.end('<!doctype html><title>Test form</title><main><button onclick="document.querySelector(\'p\').textContent=\'RESULT_APPLIED\'">Apply</button><p>Initial</p></main>')
    if (req.url === "/desktop-items") {
      return res.end("<!doctype html><title>Saved items</title>" + localSearch + "<main>" +
        desktopItems.map(item => "<p>" + item + "</p>").join("") +
        "<p hidden>HIDDEN_ITEM_SECRET</p></main>")
    }
    if(req.url==="/files")return res.end('<!doctype html><title>Text links</title>'+Object.values(directFiles)
      .map(file=>'<a href="'+file.path+'" download>'+file.label+'</a>').join("<br>"))
    if(req.url==="/picture") return res.end('<!doctype html><title>Review</title><h1>Fixture pictures</h1><img style="position:absolute;left:12px;top:105px" class="chart" src="/chart.svg">')
    if (req.url === "/session") {
      sessionViews.push(req.headers.host)
      // A synthetic display flag only. Neither the extension nor the test
      // driver receives any storage object, credential or session token.
      return res.end('<!doctype html><meta charset=utf-8><title>Session view</title><main><p></p>' +
        '<button type="button">Apply</button><a href="'+other+'/session">Elsewhere</a></main>' +
        '<script>document.querySelector("p").textContent=sessionStorage.getItem("demo")==="active"?"DEMO_ACTIVE":"DEMO_GUEST";'+
        'document.querySelector("button").onclick=()=>fetch("/unexpected")</script>')
    }
    if (req.url !== "/favicon.ico") pageEvents.push(req.url)
    if (req.url === "/next") return res.end(fixture)
    res.end()
  }
  const model = await listen(async (req, res) => {
    try {
      assert.equal(req.url, "/v1/chat/completions")
      let body = ""
      for await (const chunk of req) body += chunk
      const request = JSON.parse(body)
      if (flow === "panel-current") {
        assert.equal(request.stream, true)
        assert.equal(request.tools, undefined)
        assert.equal(round++, 0)
        const text = request.messages.at(-1).content
        assert(text.includes(currentPage))
        assert.deepEqual(text.match(/ITEM_[A-Z]+/g),desktopItems)
        assert.doesNotMatch(text,/navigation_key|HIDDEN_|task_tab|Saved items|127\.0\.0\.1/)
        res.writeHead(200, {"Content-Type":"text/event-stream"})
        return res.end("data: " + JSON.stringify({choices:[{delta:{content:"Fixture complete"},finish_reason:"stop"}]}) + "\n\ndata: [DONE]\n\n")
      }
      if (flow === "panel-open") {
        assert.equal(request.stream, true)
        assert.equal(request.tools, undefined)
        assert.equal(round++, 0)
        assert.match(request.messages[0].content, /你正在执行 Chrome 网页任务/)
        const user = request.messages.at(-1)
        assert.equal(user.role, "user")
        assert(user.content.includes(openPage) && user.content.includes("SYNTHETIC_ARTICLE"))
        assert.doesNotMatch(JSON.stringify(request.messages), /navigation_key|HIDDEN_|task_tab|ITEM_MAPLE/)
        res.writeHead(200, {"Content-Type":"text/event-stream"})
        return res.end("data: " + JSON.stringify({choices:[{delta:{content:"Fixture complete"},finish_reason:"stop"}]}) + "\n\ndata: [DONE]\n\n")
      }
      if (request.stream === true) return answerMini(request,res)
      const tool_calls = decide(request)
      const answer = flow === "desktop-web" || flow === "panel-read" ? desktopItems.join(", ") : "Fixture complete"
      const message = tool_calls.length ? { role: "assistant", content: null, tool_calls } : { role: "assistant", content: answer }
      res.writeHead(200, { "Content-Type": "application/json" })
      res.end(JSON.stringify({ choices: [{ index: 0, finish_reason: tool_calls.length ? "tool_calls" : "stop", message }] }))
    } catch (e) {
      failure = e
      res.writeHead(400).end()
    }
  })
  const block = await listen((_, res) => res.writeHead(403).end())
  // Background probes can abandon a rejected tunnel before our 403 flushes.
  // Only the deny-all proxy may absorb a peer reset. Fixture and model
  // sockets must continue to fail the test on transport errors.
  hosts.at(-1).on("connection", socket => socket.on("error", e => {
    if (e.code !== "ECONNRESET") failure=e
  }))
  const rejectSocket = socket => socket.end("HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
  hosts.at(-1).on("upgrade", (_, socket) => rejectSocket(socket))
  hosts.at(-1).on("connect",(req,socket,head)=>{
    if(!articleHosts.some(host=>req.url===host+":443")) return rejectSocket(socket)
    const loopback=connect(site,"127.0.0.1",()=>{
      socket.write("HTTP/1.1 200 Connection Established\r\n\r\n")
      if(head.length) loopback.write(head)
      socket.pipe(loopback).pipe(socket)
    })
    loopback.on("error",()=>socket.destroy())
    socket.on("close",()=>loopback.destroy())
  })
  const records = []
  rust = spawn(bin, ["--exact", "host::tests::paired_workspace", "--ignored", "--nocapture"], {
    env: { ...env, CMSPARK_HOST_FIXTURE: "isolated",
      CMSPARK_HOST_MODEL: "http://127.0.0.1:" + model + "/v1" },
    cwd: profile, stdio: ["pipe", "pipe", "inherit"],
  })
  createInterface({ input: rust.stdout }).on("line", line => {
    if (line.startsWith("NATIVE ")) records.push(JSON.parse(line.slice(7)))
  })
  const key = await wait("pairing", () => records.find(r => r.key)?.key)
  // Native creation deliberately accepts only an already reviewed HTTPS
  // origin. Trust just this ephemeral test key in this isolated browser.
  rust.stdin.write("loopback-certificate\n")
  const material = await wait("loopback certificate", () => records.find(v => v.action === "loopback-certificate"))
  const cert = new X509Certificate(Buffer.from(material.cert))
  const localKey = createPrivateKey({key:Buffer.from(material.pkcs8),format:"der",type:"pkcs8"})
  const pin = createHash("sha256").update(cert.publicKey.export({type:"spki",format:"der"})).digest("base64")
  const site = await listen(servePage,{cert:cert.toString(),key:localKey.export({format:"pem",type:"pkcs8"})})
  origin = "https://127.0.0.1:" + site
  other = "https://localhost:" + site
  const ws = Number(key.split(".").at(-1))
  assert(Number.isSafeInteger(ws) && ws > 0)
  const out=join(profile,"Downloads")
  mkdirSync(out,{recursive:true})
  mkdirSync(join(profile,"Default"),{recursive:true})
  writeFileSync(join(profile,"Default","Preferences"),JSON.stringify({
    download:{default_directory:out,directory_upgrade:true,prompt_for_download:false},
    savefile:{default_directory:out},
  }),{flag:"wx",mode:0o600})
  chrome = spawn(browser, [
    "--headless=new", "--ignore-certificate-errors-spki-list=" + pin, "--user-data-dir=" + profile, "--remote-debugging-pipe", "--load-extension=" + extension,
    "--disable-background-networking", "--disable-component-update", "--no-default-browser-check", "--no-first-run",
    "--disable-sync", "--disable-default-apps", "--password-store=basic", "--use-mock-keychain", "--mute-audio",
    "--proxy-server=http://127.0.0.1:" + block, "--proxy-bypass-list=<-loopback>;localhost:" + site + ";127.0.0.1:" + site + ";127.0.0.1:" + ws,
    "--host-resolver-rules=MAP localhost 127.0.0.1, MAP * ~NOTFOUND, EXCLUDE 127.0.0.1", origin + "/",
  ], { cwd: profile, env, stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] })
  send = pipe(chrome)
  console.log("Testing with", (await send("Browser.getVersion")).product)
  await wait("production extension", async () => (await send("Target.getTargets")).targetInfos
    .some(t => t.type === "service_worker" && t.url.startsWith(base)))
  await send("Target.createTarget", { url: base + "sidepanel.html" })
  panel = await attach("sidepanel.html")
  await wait("extension UI", () => panel.read("document.body?.innerText.length>5"))
  // Project only fixed stage/error labels. Never retain prompts, nonces, file data or raw errors.
  await panel.read(`(()=>{
    window.events=[]
    let stopRequest
    chrome.runtime.onMessage.addListener(m=>{
      let stage
      if (m.type==="security.confirmation.request" && m.thread_id==="stop") stopRequest=m.confirmation_id
      if (m.type==="security.confirmation.resolved" && stopRequest && stopRequest===m.confirmation_id && m.approved===false)
        stage="stop_resolved"
      if (m.type === "security.confirmation.request" && m.browser_task_window) stage="window:"+m.tool_name
      if (m.type === "chat.done" && m.content?.includes(${JSON.stringify(desktopItems.join(", "))})) stage = "three_items"
      if(m.type==="security.confirmation.request" && m.thread_id?.startsWith("mcp-")) stage=m.tool_name
      if(m.type==="security.confirmation.request" && m.tool_name==="browser_download" && typeof m.code_preview==="string")
        stage=m.code_preview.includes("第 2 步")?"save_review":m.code_preview.includes("第 1 步")?"fetch_review":"unknown_review"
      if(m.type==="chat.error"){
        const error=typeof m.error==="string"?m.error:""
        stage=error.includes("Chrome 未确认成功")?"chrome_refused":error.includes("浏览器回执无效")?"bad_receipt":
          error.includes("请重新确认标签页")?"stale_tab":error.includes("到期")?"expired":"other_error"
      }
      if(m.type==="security.confirmation.request" && m.browser_inline_review &&
        (m.nonce_challenge || m.full_preview || m.code_preview)) stage="private_review_broadcast"
      events.push([m.type,m.thread_id||m.thread?.id,m.request_type,m.stop_thread,m.stop_thread_id,stage])
    })
  })()`)
  const sendToExtension = m => panel.read("chrome.runtime.sendMessage(" + JSON.stringify(m) + ")")
  const message = async m => {
    const answer = await sendToExtension(m)
    assert.equal(answer?.ok, true)
    return answer
  }
  // No extension ID is sent to Rust. Exercise the same password field, paste
  // handler and service-worker probe as a user, with a throwaway clipboard event.
  const pairingField = "input[data-testid=pairing-code-banner]"
  await wait("visible pairing input", () => panel.read(`document.querySelector("${pairingField}")?.getBoundingClientRect().width > 0`))
  assert.equal(await panel.read(`(()=>{
    const input=document.querySelector("${pairingField}")
    if (input.type!=="password") return false
    const clipboardData=new DataTransfer()
    clipboardData.setData("text/plain",${JSON.stringify(" "+key+" ")})
    input.focus()
    const accepted=!input.dispatchEvent(new ClipboardEvent("paste",{clipboardData,bubbles:true,cancelable:true}))
    return accepted && !input.value
  })()`),true)
  await wait("automatic pairing via sidepanel paste", () => panel.read(`!document.querySelector("${pairingField}")`))
  console.log("PASS first pairing via sidepanel paste, no ID, no second click")
  await sleep(1200)
  rust.stdin.write("toggle\n")
  const enabled = await wait("enable tools", () => records.find(v => v.action === "toggle"))
  assert(enabled.tools && enabled.peers === 1)
  rust.stdin.write("grant-fixture-disclosure\n")
  await wait("grant fixture disclosure", () => records.find(v => v.action === "grant-fixture-disclosure"))
  // Keep the test page in the foreground of its window. Chrome defers
  // scroll event delivery while the extension UI covers a background tab.
  const page = (await send("Target.getTargets")).targetInfos.find(t => t.url === origin + "/")
  await send("Target.activateTarget", { targetId: page.targetId })
  if (process.env.CMSPARK_TEST_MCP_BIN) {
    return exerciseOutbound(records, process.env.CMSPARK_TEST_MCP_BIN)
  }
  const received = kind => wait(kind, () => panel.read("events.some(([k,t])=>k===" + JSON.stringify(kind) + " && t===" + JSON.stringify(flow) + ")"))
  const start = async () => {
    round = 0
    await message({ type: "thread.create", alias: "Fixture " + flow, id: flow })
    await received("thread.created")
    await message({ type: "chat.send", threadId: flow, message: "Synthetic " + flow, chat_context: { include_page: false } })
  }
  flow = reviewThread
  await exerciseReview({panel,send,attach,start,received,confirm,wait,records,rust})
  // The report remains the panel's active conversation. Use its real input
  // instead of opening a second thread that would not own this composer.
  flow="turn-context"
  round=0
  const contextDone=n=>wait("context reply "+n,()=>panel.read('events.filter(([k,t])=>k==="chat.done"&&t==='+
    JSON.stringify(reviewThread)+').length==='+n))
  await message({type:"skill.import",content:"---\nname: route-check\ndescription: 核对行程\ntags: [行程]\n---\nONE_SHOT_SKILL"})
  await message({type:"knowledge.import",user_gesture:true,title:"核对行程",content:"ONE_SHOT_NOTE"})
  await message({type:"knowledge.import",user_gesture:true,title:"核对行程备份",content:"PRIVATE_SKIP"})
  const writeQuestion=async text=>{
    const input='document.querySelector(\'textarea[aria-label="消息内容"]\')'
    await wait("editable question",()=>panel.read('!!'+input+'&&!'+input+'.disabled'))
    await panel.read('(()=>{const el='+input+';Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,"value").set.call(el,'+
      JSON.stringify(text)+');el.dispatchEvent(new Event("input",{bubbles:true}))})()')
    await wait("new input",()=>panel.read(input+'.value==='+JSON.stringify(text)))
  }
  const clickUI=async selector=>wait("context control "+selector,()=>panel.read(
    '(()=>{const el=document.querySelector('+JSON.stringify(selector)+');if(!el||el.disabled||!el.getBoundingClientRect().width)return false;el.click();return true})()'))
  await writeQuestion("核对行程")
  await clickUI('button[aria-label="对话上下文"]')
  await clickUI('[data-testid="context-match"]')
  await wait("three passive metadata matches",()=>panel.read('document.querySelectorAll("[data-testid^=context-choice-]").length===3'))
  assert.equal(round,0)
  const reviewed=await panel.read('document.querySelector("[data-testid=context-submit]").closest("fieldset").innerText')
  assert(reviewed.includes("本机") && reviewed.includes("route-check") && !reviewed.includes("ONE_SHOT"))
  await panel.read('[...document.querySelectorAll("[data-testid^=context-choice-]")].filter(c=>!c.closest("label").innerText.includes("备份")).forEach(c=>c.click())')
  await clickUI('[data-testid="context-submit"]')
  await contextDone(2)
  assert.equal(round,1)
  await sleep(850)
  await message({type:"chat.send",threadId:reviewThread,message:"不引用继续"})
  await contextDone(3)
  assert.equal(round,2)
  console.log("PASS real context chooser sends only reviewed local sources once and no unselected metadata or bodies")
  await sleep(850)
  await send("Target.activateTarget", { targetId: page.targetId })
  tabId=await panel.read("chrome.tabs.query({active:true,lastFocusedWindow:true}).then(t=>t[0].id)")
  const visit=async path=>{
    const url=JSON.stringify(origin+path)
    await panel.read("chrome.tabs.update("+tabId+",{url:"+url+"})")
    await wait("download fixture",()=>panel.read("chrome.tabs.get("+tabId+").then(t=>t.url==="+url+"&&t.status==='complete')"))
  }
  // Use the actual composer. There is no pre-selected skill, page text,
  // fake Chrome tab API or pre-existing destination grant.
  await visit("/desktop-items")
  flow = "panel-read"
  round = 0
  const cockpits = async () => (await send("Target.getTargets")).targetInfos
    .filter(t => t.url === base + "tabs/cockpit.html").map(t => t.targetId)
  const beforeRead = await cockpits()
  await writeQuestion(onPage)
  await clickUI('button[title="发送"]')
  await confirm("list_tabs")
  await confirm("get_page_text")
  await contextDone(4)
  assert((await cockpits()).every(id => beforeRead.includes(id)), "reading must not open a cockpit")
  assert(!await panel.read('events.some(e=>e[5]==="private_review_broadcast")'))
  assert.equal(round, 3)
  assert.equal(issued.length, 0)
  console.log("PASS ordinary question in extension finds the right loopback page and returns only visible items")
  await sleep(850)
  await writeQuestion("查看当前网页，核对行程")
  await clickUI('button[title="发送"]')
  await wait("automatic passive matches on send",()=>panel.read('!!document.querySelector("[data-testid=context-skip]")'))
  assert.equal(round,3)
  assert(await panel.read('document.querySelector("[data-testid=context-submit]").closest("fieldset").innerText.includes("route-check")'))
  await writeQuestion("")
  assert(await panel.read('!document.querySelector("[data-testid=context-skip]")'))
  console.log("PASS current-page question suggests local matches before sending and editing dismisses the choice")
  flow = "window-task"
  round = 0
  await clickUI('[data-testid=browser-window]')
  await wait("task window selected",()=>panel.read('document.querySelector("[data-testid=browser-window]")?.checked && document.body.innerText.includes("共享登录")'))
  await writeQuestion("点击当前网页")
  await wait("no silent switch to current page",()=>panel.read('document.querySelector("[data-testid=browser-window]")?.checked && document.body.innerText.includes("取消后台窗口") && document.querySelector(\'button[title="发送"]\')?.disabled'))
  assert.equal(round,0)
  await writeQuestion(windowAction)
  assert(await panel.read('document.querySelector("[data-testid=browser-window]")?.checked'))
  await send("Target.activateTarget",{targetId:page.targetId})
  const originalWindow=await panel.read("chrome.tabs.get("+tabId+").then(t=>t.windowId)")
  await panel.read("chrome.windows.update("+originalWindow+",{focused:true})")
  const initialWindow=await panel.read("chrome.windows.getLastFocused().then(w=>w.id)")
  assert.equal(initialWindow,originalWindow)
  const originalTab = async () => panel.read(`chrome.tabs.get(${tabId}).then(t=>[t.active,t.windowId,t.url])`)
  const beforeTask = await originalTab()
  assert.deepEqual(beforeTask, [true, originalWindow, origin + "/desktop-items"])
  issued.push("create_tab")
  await clickUI('button[title="发送"]')
  for (const tool of ["create_tab","get_interactive_snapshot","click","wait_for","get_page_text"]) {
    await wait("task-window approval "+tool,()=>panel.read('events.some(e=>e[5]==='+JSON.stringify("window:"+tool)+')'))
    if(tool==="create_tab") {
      assert.equal(await panel.read("chrome.windows.getLastFocused().then(w=>w.id)"),initialWindow)
    }
    if (tool==="get_interactive_snapshot") {
      articleTab = await wait("task tab",()=>panel.read("chrome.tabs.query({}).then(t=>t.find(v=>v.url==="+JSON.stringify(articleTarget)+")?.id)"))
      const state=await panel.read(`Promise.all([chrome.tabs.get(${articleTab}),chrome.tabs.get(${tabId})]).then(async ([task,original])=>
        [task.windowId!==original.windowId,task.active,original.active,(await chrome.windows.get(task.windowId)).focused])`)
      assert.deepEqual(state,[true,true,true,false])
    }
    assert.deepEqual(await originalTab(),beforeTask)
    if (tool === "click") {
      assert.deepEqual(windowClicks, [])
      assert.equal(await panel.read("chrome.windows.getLastFocused().then(w=>w.id)"),initialWindow)
      await typeInOriginalTab(send, page.targetId, beforeTask[2])
    }
    if (!expectsInline(tool, true)) await clickUI('[data-minimal-confirm]:not([data-testid=browser-inline-review]) button')
    await confirm(tool)
    await wait("approval cleared "+tool,()=>issued.length>0 || panel.read('!document.querySelector("[data-minimal-confirm]")'))
  }
  await contextDone(5)
  assert.equal(round,5)
  assert.deepEqual(articleRequests.splice(0),[articleTarget])
  assert.deepEqual(windowClicks.splice(0),["window-task"])
  assert.deepEqual(await originalTab(),beforeTask)
  await typeInOriginalTab(send, page.targetId, beforeTask[2], true)
  console.log("PASS daily tab accepts a private search draft during review, retains it and accepts continued typing")
  assert.equal(await panel.read(`chrome.debugger.getTargets().then(t=>t.some(v=>[${tabId},${articleTab}].includes(v.tabId)&&v.attached))`),false)
  await panel.read("chrome.tabs.remove("+articleTab+")")
  await send("Target.activateTarget",{targetId:page.targetId})
  console.log("PASS explicit window stays unfocused, original active tab survives, no debugger, scoped controls and async readback")
  let expiredToken
  for (const kind of ["window-ignored","window-takeover"]) {
    await sleep(850)
    flow=kind
    round=0
    await message({type:"thread.create",alias:"Fixture "+kind,id:kind})
    await received("thread.created")
    issued.push("create_tab")
    await message({type:"chat.send",threadId:kind,taskWindow:true,message:windowAction})
    for(const name of ["create_tab","get_interactive_snapshot","click"]) {
      await wait("scoped approval "+name,()=>panel.read('events.some(e=>e[1]==='+JSON.stringify(kind)+'&&e[5]==='+JSON.stringify("window:"+name)+')'))
      if(name==="get_interactive_snapshot")
        articleTab=await wait("original working tab",()=>panel.read("chrome.tabs.query({}).then(t=>t.find(v=>v.url==="+JSON.stringify(articleTarget)+")?.id)"))
      if(name==="click") {
        const status=()=>message({type:"browser.window.status",threadId:kind})
        const current=await status()
        assert.equal(current.state,"running")
        assert(typeof current.token==="string" && current.token.length>0)
        if(kind==="window-ignored") {
          expiredToken=current.token
        } else {
          const takeover={type:"browser.window.takeover",threadId:kind,user_gesture:true}
          assert(expiredToken && current.token!==expiredToken)
          for(const attempt of [takeover,{...takeover,token:expiredToken}]) {
            assert.equal((await sendToExtension(attempt))?.ok,false)
            const after=await status()
            assert(after.state==="running" && after.token===current.token)
            assert.deepEqual(windowClicks,[])
          }
          console.log("PASS missing or previous task token cannot interrupt the active task or release its click")
          assert.equal(issued.shift(),"click")
          await message({...takeover,token:current.token})
          await received("chat.aborted")
          break
        }
      }
      if (!expectsInline(name, true)) await clickUI('[data-minimal-confirm]:not([data-testid=browser-inline-review]) button')
      await confirm(name)
    }
    if(kind==="window-ignored") await received("chat.error")
    assert.equal(round,2)
    assert.deepEqual(articleRequests.splice(0),[articleTarget])
    assert.deepEqual(windowClicks.splice(0),kind==="window-takeover"?[]:[kind])
    assert.deepEqual(await originalTab(),beforeTask)
    assert.equal(await panel.read("chrome.tabs.get("+articleTab+").then(t=>t.url)"),articleTarget)
    await panel.read("chrome.tabs.remove("+articleTab+")")
    await panel.read("chrome.windows.update("+originalWindow+",{focused:true})")
  }
  console.log("PASS no-effect button fails without replay and takeover cancels pending click, retaining the page")
  await sleep(850)
  flow = "panel-current"
  round = 0
  await message({type:"thread.create",alias:"Fixture "+flow,id:flow})
  await received("thread.created")
  issued.push("list_tabs","get_page_text")
  await message({type:"chat.send",threadId:flow,message:currentPage})
  await confirm("list_tabs")
  assert.equal(round,0)
  await confirm("get_page_text")
  await received("chat.done")
  assert.equal(round,1)
  console.log("PASS current-page request reviews only the active page before a single tool-free model call")
  await sleep(850)
  flow = "panel-click"
  round = 0
  await visit("/apply")
  await message({type:"thread.create",alias:"Fixture "+flow,id:flow})
  await received("thread.created")
  await message({type:"chat.send",threadId:flow,message:actOnPage})
  for(const name of ["list_tabs","get_interactive_snapshot","click","get_page_text"]) await confirm(name)
  await received("chat.done")
  assert.equal(round,5)
  console.log("PASS natural action request inspects controls, presses the reviewed button and observes changed text")
  await sleep(850)
  // Opening must be tied to this turn's typed URL, before any model request.
  // The fixture proxy maps this hostname to the isolated TLS listener.
  for (const allowed of [false,true]) {
    flow = allowed ? "panel-open" : "panel-refuse"
    round = 0
    await message({type:"thread.create",alias:"Fixture "+flow,id:flow})
    await received("thread.created")
    issued.push("create_tab")
    await message({type:"chat.send",threadId:flow,message:openPage})
    await confirm("create_tab",allowed ? "allow" : "deny")
    if (allowed) {
      articleTab = await wait("independent tab",()=>panel.read("chrome.tabs.query({}).then(t=>t.find(v=>v.url==="+JSON.stringify(articleTarget)+"&&v.status==='complete')?.id)"))
      assert.notEqual(articleTab,tabId)
      assert.equal(round,0)
      issued.push("get_page_text")
      await confirm("get_page_text")
      await received("chat.done")
      assert.equal(round,1)
      assert.deepEqual(articleRequests.splice(0),[articleTarget])
      const created = await panel.read("chrome.tabs.get("+articleTab+").then(t=>[t.url,t.active])")
      assert.deepEqual(created,[articleTarget,false])
      await panel.read("chrome.tabs.remove("+articleTab+")")
    } else {
      await received("chat.error")
      assert.equal(round,0)
      assert.deepEqual(articleRequests,[])
    }
    await sleep(850)
  }
  console.log("PASS explicit HTTPS request refused without network access, then opened in a new tab and read after separate approval")
  await panel.read("chrome.tabs.update("+tabId+",{url:"+JSON.stringify(articleSource)+"})")
  await wait("local documentation fixture",()=>panel.read("chrome.tabs.get("+tabId+").then(t=>t.url==="+JSON.stringify(articleSource)+"&&t.status==='complete')"))
  await panel.read(`(() => {
    window.articleWarning = null
    chrome.runtime.onMessage.addListener(m => {
      if (m.type !== "chat.error" || m.thread_id !== "article-redirect") return
      const error = String(m.error)
      window.articleWarning = {
        privatePath: error.includes("ch01-"),
        specific: error.includes("手动关闭不需要的页面") && error.includes("勿重复操作"),
        uncertain: m.interrupted === true && m.outcome_unknown === true &&
          error.includes("请人工检查页面结果") && error.includes("勿自动重试")
      }
    })
  })()`)
  for (const kind of ["article-denied","article-redirect","article-open","article-stale"]) {
    flow=kind
    await send("Target.activateTarget", { targetId: page.targetId })
    await start()
    await confirm("list_tabs")
    await confirm("get_interactive_snapshot")
    await confirm("navigate",kind==="article-denied"?"deny":"allow")
    if(kind==="article-open"){
      await confirm("list_tabs")
      await confirm("get_page_text")
    }
    await received(kind==="article-redirect"?"chat.error":"chat.done")
    if(kind==="article-redirect") {
      const warning = await panel.read("window.articleWarning")
      assert(warning && !warning.privatePath && (warning.specific || warning.uncertain),
        "a redirect must warn the user to check manually and not replay the action")
      console.log("Redirect guidance", warning.specific ? "background tab" : "uncertain result")
    }
    assert.equal(round,kind==="article-open"?6:kind==="article-denied"||kind==="article-stale"?4:3)
    assert.deepEqual(articleRequests.splice(0),kind==="article-open"?[articleTarget]:
      kind==="article-redirect"?[articleRedirect,articleFinal]:[])
    const opened=await panel.read("chrome.tabs.query({}).then(t=>t.filter(v=>v.url?.startsWith("+JSON.stringify(new URL(articleTarget).origin+"/")+")).map(v=>({id:v.id,url:v.url,active:v.active})))")
    assert.equal(opened.length,Number(kind==="article-redirect" || kind==="article-open"))
    if(opened.length){
      assert(!opened[0].active && opened[0].url===(kind==="article-open"?articleTarget:articleFinal))
      await panel.read("chrome.tabs.remove("+opened[0].id+")")
    }
    assert(await panel.read("chrome.tabs.get("+tabId+").then(t=>t.url==="+JSON.stringify(articleSource)+"&&t.active)"))
    await sleep(850)
  }
  console.log("PASS document link reviewed once, denial, changed href and redirected receipt refused, background tab read only after fresh approvals")
  // Submit through the desktop composer while Chrome is on another thread.
  // Two independent reviews are required even with a panel cruise grant.
  await visit("/desktop-items")
  flow = "desktop-web"
  round = 0
  rust.stdin.write("desktop-web\n")
  const web = await wait("desktop web submission", () => records.find(r => r.action === "desktop-web"))
  assert(web.busy && web.tools && web.peers === 1 && web.remaining > 0)
  assert.match(web.thread, /^[0-9a-f]{24}$/)
  await confirm("list_tabs")
  await confirm("get_page_text")
  await wait("desktop web reply on the originating thread", () => panel.read(
    'events.some(([k,t,,,,stage])=>k==="chat.done"&&t===' + JSON.stringify(web.thread) + '&&stage==="three_items")'))
  assert.equal(round, 3)
  assert.equal(issued.length, 0)
  rust.stdin.write("desktop-web-receipts\n")
  const receipts = await wait("desktop web receipts", () => records.find(r => r.action === "desktop-web-receipts"))
  assert.equal(receipts.thread, web.thread)
  assert.equal(receipts.remaining, web.remaining)
  assert.equal(receipts.busy, false)
  console.log("PASS desktop web task, two manual approvals despite panel cruise, three visible items and matching history receipts")
  await sleep(850)
  await visit("/files")
  for(const kind of downloadCases){
    flow=kind
    const file=downloadCase(kind)
    const save=!file.reject && kind!=="file-denied"
    await start()
    await confirm("list_tabs")
    await confirm("browser_download")
    if(file.reject){
      await received("chat.error")
      assert.equal(round,2)
    } else {
      await confirm("browser_download",save?"allow":"deny","save")
      if(save){
        await confirm("downloads_find")
        const name=flow==="file-repeat"?"report (1).txt":file.path.split("/").at(-1)
        assert.equal(readFileSync(join(out,name),"utf8"),file.body)
      }
      await received("chat.done")
    }
    if(!save)assert.deepEqual(readdirSync(out),[])
    await sleep(850)
  }
  assert.deepEqual(fileRequests,downloadCases.map(kind=>downloadCase(kind).path))
  assert.deepEqual(readdirSync(out).sort(),["data.json","guide.txt","readme.md","report (1).txt","report.txt","table.csv"])
  console.log("PASS anonymous TXT, CSV, JSON and Markdown to isolated Downloads, redirect, formulas and denial refused, lookup by task receipt only")
  await visit("/")
  flow = "deny"
  await start()
  await confirm("list_tabs")
  await confirm("get_interactive_snapshot")
  await confirm("type", "deny")
  await received("chat.done")
  assert.equal(round,4)
  assert.deepEqual(pageEvents, [])
  console.log("PASS denied type sends no event to the page and permits one tool-free response")
  await sleep(850)
  flow = "stop"
  await start()
  await confirm("list_tabs", "stop")
  await received("chat.aborted")
  // Sender documents do not receive their own runtime messages. Verify the
  // host resolved this exact review without granting it and stopped only once.
  assert.equal(await panel.read('events.filter(e=>e[5]==="stop_resolved").length'), 1)
  assert.equal(await panel.read('events.filter(([k,t])=>k==="chat.aborted"&&t==="stop").length'), 1)
  assert.equal(round, 1)
  assert.deepEqual(pageEvents, [])
  console.log("PASS stop cancels the entire task without another model request")
  await sleep(850)
  flow = "structure"
  await start()
  for (const name of ["list_tabs","get_visible_page_structure","wait_for","wait_for","wait_for"]) await confirm(name)
  await received("chat.done")
  assert.equal(round,3)
  assert.deepEqual(pageEvents, [])
  console.log("PASS isolated visible structure only, absent tag and zero settle loading probe")
  await sleep(850)
  flow = "wait-states"
  await start()
  await confirm("list_tabs")
  for (const condition of ['[role="status"]', "table tbody tr", '[aria-busy="true"]']) {
    await confirm("wait_for", "allow", condition)
  }
  await received("chat.done")
  assert.equal(round,3)
  assert.deepEqual(pageEvents, [])
  console.log("PASS approved loading conditions return only presence without hidden content or claimed visibility")
  await sleep(850)
  flow = "wait-timeout"
  await start()
  await confirm("list_tabs")
  await confirm("wait_for","allow","dialog[open]")
  await received("chat.done")
  assert.equal(round,3)
  assert.deepEqual(pageEvents, [])
  console.log("PASS real wait timeout blocks later operations and only permits a tool-free explanation")
  await sleep(850)
  flow = "tasktab"
  await start()
  await confirm("list_tabs")
  await confirm("create_tab")
  const homepageTabs = async () => (await send("Target.getTargets")).targetInfos.filter(t => t.url === origin + "/")
  await wait("second homepage",async () => (await homepageTabs()).length === 2)
  await confirm("close_tab")
  await received("chat.done")
  assert.equal(round,4)
  assert.deepEqual((await homepageTabs()).map(t => t.targetId),[page.targetId])
  assert.deepEqual(pageEvents,[])
  console.log("PASS HTTPS task tab created in background and closed, original retained")
  await sleep(850)
  flow = "horizontal"
  await start()
  await confirm("list_tabs")
  await confirm("scroll")
  await wait("real horizontal right", () => pageEvents.includes("/right"))
  await confirm("scroll_to")
  await wait("real horizontal left", () => pageEvents.includes("/left"))
  await received("chat.done")
  assert.equal(round,4)
  assert.deepEqual(pageEvents.splice(0),["/right","/left"])
  console.log("PASS isolated horizontal scroll in both directions, no vertical motion or key fallback")
  await sleep(850)
  flow = "fields"
  await start()
  for (const name of ["list_tabs","get_interactive_snapshot","get_element_info","get_interactive_snapshot","get_element_info"]) await confirm(name)
  await received("chat.done")
  assert.equal(round,6)
  assert.deepEqual(pageEvents, [])
  console.log("PASS one-use input and dropdown dimensions with no text, value or coordinate disclosure")
  await sleep(850)
  flow = "options"
  await start()
  for (const name of ["list_tabs","get_interactive_snapshot","hover","get_interactive_snapshot","dblclick",
    "get_interactive_snapshot","select_option"]) await confirm(name)
  await received("chat.done")
  await wait("option change", () => pageEvents.includes("/choice"))
  assert.deepEqual(pageEvents.splice(0), ["/over","/double","/choice"])
  assert.equal(round, 8)
  console.log("PASS one-use snapshot events, native selection by visible label and no hidden option value sent to model")
  await sleep(850)
  flow = "form"
  await start()
  for(const name of ["list_tabs","get_interactive_snapshot","fill_form","get_interactive_snapshot",
    "drag_and_drop","get_interactive_snapshot","navigate"])await confirm(name)
  await received("chat.done")
  await wait("site path",()=>pageEvents.includes("/next"))
  assert.deepEqual(pageEvents.splice(0),["/filled","/dropped","/next"])
  assert.equal(round,8)
  console.log("PASS fully approved multi-field edit, drag events and document-bound same-origin navigation")
  await sleep(850)
  flow = "allow"
  await start()
  for (const name of ["list_tabs", "wait_for", "get_page_text", "get_interactive_snapshot", "type",
    "get_interactive_snapshot", "get_element_info", "get_interactive_snapshot", "click", "scroll_to", "press_key"]) {
    await confirm(name)
    if (name === "scroll_to") await wait("real scroll", () => pageEvents.includes("/scrolled"))
  }
  await received("chat.done")
  await wait("PageDown", () => pageEvents.includes("/paged"))
  assert.deepEqual(pageEvents, ["/typed", "/clicked", "/scrolled", "/paged"])
  assert.equal(round, 8)
  assert.equal(issued.length, 0)
  console.log("PASS real Rust tool loop, MV3 cockpit and synthetic page input, click, scroll and key events")

  await panel.read('(()=>{window.pictureLeaks=0;chrome.runtime.onMessage.addListener(m=>{if(JSON.stringify(m).includes("iVBORw0KGgo"))window.pictureLeaks++})})()')
  flow="picture-blocked"
  await sleep(850)
  await start()
  await confirm("list_tabs")
  await confirm("screenshot","allow",1)
  await received("chat.error")
  assert.equal(round,2)
  await panel.read("chrome.tabs.update("+tabId+",{url:"+JSON.stringify(origin+"/picture")+"})")
  await wait("isolated chart",async()=>await panel.read("chrome.tabs.get("+tabId+").then(t=>t.status==='complete'&&t.url.endsWith('/picture'))"))
  for(const kind of ["picture-denied","picture-area","picture-full"]){
    flow=kind
    const name=kind==="picture-area"?"analyze_image":"screenshot"
    await sleep(850)
    await start()
    await confirm("list_tabs")
    await confirm(name,"allow",1)
    await confirm(name,kind==="picture-denied"?"deny":"allow",2)
    await received("chat.done")
    assert.equal(round,3)
    assert.equal(await panel.read("window.pictureLeaks"),0)
    assert.equal(issued.length,0)
  }
  flow="picture-reload"
  await sleep(850)
  await start()
  await confirm("list_tabs")
  await confirm("screenshot","allow",1)
  await confirm("screenshot","reload",2)
  await received("chat.error")
  assert.equal(round,2)
  assert.equal(await panel.read("window.pictureLeaks"),0)
  console.log("PASS controls rejected, private previews, denial, reload, only reviewed viewport/chart pixels to local final answer")

  const readyPage = async (base,count) => wait("session view "+count, async () => {
    const page = await panel.read("chrome.tabs.get("+tabId+").then(t=>[t.url,t.status])")
    return sessionViews.length===count && page[0]===base+"/session" && page[1]==="complete"
  })
  const readSession = async kind => {
    flow=kind
    await sleep(850)
    await start()
    await confirm("list_tabs")
    await confirm("get_page_text")
    await received("chat.done")
    assert.equal(round,3)
  }
  const visitsBefore=pageEvents.slice()
  await panel.read("chrome.tabs.update("+tabId+",{url:"+JSON.stringify(origin+"/session")+"})")
  await readyPage(origin,1)
  await readSession("member")
  flow="reload"
  await sleep(850)
  await start()
  await confirm("list_tabs")
  await confirm("get_page_text","reload")
  await received("chat.error")
  await readyPage(origin,2)
  assert.equal(round,2)
  console.log("PASS same-address reload cancels an unapproved read without a second model call")
  flow="cross"
  await sleep(850)
  await start()
  await confirm("list_tabs")
  await confirm("get_interactive_snapshot")
  await received("chat.done")
  assert.deepEqual(issued.splice(0),["navigate"])
  assert.equal(round,4)
  assert.equal(sessionViews.length,2)
  flow="switch"
  await sleep(850)
  await start()
  await confirm("list_tabs")
  await confirm("get_interactive_snapshot")
  await confirm("click","switch")
  await received("chat.error")
  assert.equal(round,3)
  await readyPage(other,3)
  await readSession("guest")
  await panel.read("chrome.tabs.update("+tabId+",{url:"+JSON.stringify(origin+"/session")+"})")
  await readyPage(origin,4)
  await readSession("returning")
  assert.deepEqual(pageEvents,visitsBefore)
  console.log("PASS cross-site link rejected, pending action retired on user navigation, synthetic state isolated and retained after return")

  // The settings sender checks the actual extension document. A panel
  // emulated in a normal tab is ineligible, a workspace page is eligible.
  // Keep the isolated window containing the fixture as Chrome's selected
  // window. Headless Chrome can leave the approval popup as last focused.
  for (const target of (await send("Target.getTargets")).targetInfos) {
    if (target.type === "page" && target.url === base + "tabs/cockpit.html") {
      await send("Target.closeTarget", { targetId: target.targetId })
    }
  }
  await panel.read('window.events=[]')
  await panel.read('chrome.tabs.get('+tabId+').then(t=>chrome.tabs.create({windowId:t.windowId,active:true,url:chrome.runtime.getURL("tabs/workspace.html")}))')
  const workspace=await attach("tabs/workspace.html")
  await wait("workspace UI", () => workspace.read("document.body?.innerText.length>5"))
  // Hydration selects the first thread. Wait for its real response before
  // intentionally changing selection. The owner may change on every select.
  await wait("workspace initial selection",()=>panel.read('events.some(([kind])=>kind==="thread.messages")'))
  await workspace.read('(()=>{window.counter=[];chrome.runtime.onMessage.addListener(m=>{if(["site.counter.state","site.counter.error","thread.messages"].includes(m.type))counter.push(m)})})()')
  const counterSend = (sender, msg) => sender.read("chrome.runtime.sendMessage(" + JSON.stringify(msg) + ")")
  const selectionId="thread-select:"+flow+":site"
  assert.equal((await counterSend(workspace,{ type:"thread.select", threadId:flow, id:selectionId })).ok,true)
  await wait("selected thread",()=>workspace.read('counter.some(m=>m.type==="thread.messages"&&m.id==='+JSON.stringify(selectionId)+')'))
  const trust = {type:"enterprise.session_trust.status", thread_id:flow}
  const manual = {ok:true, type:trust.type, trust_key:"thread:"+flow, grant:null, available:false}
  assert.deepEqual(await counterSend(workspace,trust), manual)
  assert.equal((await counterSend(workspace,{...trust,thread_id:"deleted-or-unknown"})).ok,false)
  assert.equal((await counterSend(workspace,{...trust,grant:true})).ok,false)
  assert.deepEqual(await counterSend(workspace,{...trust,type:"enterprise.session_trust.revoke"}), {
    ...manual, type:"enterprise.session_trust.revoked", revoked:false, family:"all"
  })
  assert.deepEqual(await counterSend(workspace,trust), manual)
  console.log("PASS native session trust unavailable, checked thread and no-op receipt, no false grant")
  await workspace.read('(()=>{window.modulesLog=[];chrome.runtime.onMessage.addListener(m=>{if(m.id?.startsWith?.("native-module-"))modulesLog.push(m)})})()')
  const moduleCall = async payload => {
    const id="native-module-"+crypto.randomUUID()
    assert.equal((await counterSend(workspace,{...payload,id})).ok,true)
    return await wait(payload.type,()=>workspace.read('modulesLog.find(m=>m.id==='+JSON.stringify(id)+')'))
  }
  const modules = await moduleCall({type:"modules.list"})
  assert.equal(modules.capability_profile,"community")
  assert.equal(modules.shell_provision,"unavailable")
  assert.equal(modules.modules["devsec-workspace"].enabled,false)
  const profileReceipt = await moduleCall({type:"modules.list",profile_receipt_protocol:1})
  assert.equal(profileReceipt.type,"modules.profile.snapshot")
  assert.equal(profileReceipt.config_revision,modules.config_revision)
  for(const request of [
    {type:"modules.set_profile",profile:"enterprise"},
    {type:"modules.set_enabled",module:"shell",enabled:true},
    {type:"modules.set_enabled",module:"devsec-workspace",enabled:true},
    {type:"modules.update",module:"devsec-workspace",patch:{enabled:true}},
  ]) assert.equal((await moduleCall(request)).type,"error")
  const off = await moduleCall({type:"modules.set_enabled",module:"devsec-workspace",enabled:false,config_revision:profileReceipt.config_revision})
  assert.equal(off.type,"modules.updated")
  assert.equal(off.modules["devsec-workspace"].enabled,false)
  assert.notEqual(off.config_revision,profileReceipt.config_revision)
  assert.equal((await moduleCall({type:"modules.set_enabled",module:"devsec-workspace",enabled:true,config_revision:profileReceipt.config_revision})).type,"error")
  console.log("PASS native modules profile, explicit unavailability, unsafe changes rejected and stale revision refused")
  const query={type:"site.counter.status",id:"test-site-status",thread_id:flow,source:"settings"}
  assert.equal((await counterSend(workspace,query)).ok,false)
  await workspace.read('chrome.tabs.update('+tabId+',{active:true}).then(t=>chrome.windows.update(t.windowId,{focused:true}))')
  await wait("selected ordinary page",()=>workspace.read('chrome.tabs.query({active:true,lastFocusedWindow:true}).then(rows=>rows[0]?.id==='+tabId+')'))
  assert.equal((await counterSend(panel,query)).ok,false)
  const requestCounter=async m=>{
    const response=await counterSend(workspace,m)
    assert.deepEqual(response,{ok:true,id:m.id,context_tab_id:tabId})
    return await wait(m.id,()=>workspace.read('counter.find(m=>m.id==='+JSON.stringify(m.id)+')'))
  }
  assert.equal((await counterSend(workspace,{...query,context_tab_id:tabId})).ok,false)
  const state=await requestCounter(query)
  assert.equal(state.type,"site.counter.state")
  assert.equal(state.origin,origin)
  assert.equal(state.context_tab_id,tabId)
  assert.equal(state.health,"unknown")
  assert.equal(state.busy,false)
  assert.match(state.target_key,/^[a-f0-9]{64}$/)
  assert(!JSON.stringify(state).includes("/next"))
  const reset={...query,type:"site.counter.reset",id:"test-site-reset",target_key:state.target_key,user_gesture:true}
  const invalid=await requestCounter({...reset,id:"test-site-invalid",target_key:"0".repeat(64)})
  assert.equal(invalid.code,"SITE_COUNTER_STALE")
  assert.deepEqual(await requestCounter(reset),{...state,id:reset.id,reset:true})
  console.log("PASS actual settings sender, active tab, bound status, stale key refusal and two-probe reset")
  // Use the actual sidepanel form, SW sender fence, Rust proposal,
  // desktop buttons and live receipts. The fixture URL is never called.
  await panel.read('window.dispatchEvent(new CustomEvent("cmspark:open-context-panel",{detail:{panel:"mcp"}}))')
  const clickMcp = text => wait("MCP button " + text, () => panel.read(
    '(()=>{const b=[...document.querySelectorAll("button")].find(b=>b.innerText.trim()==='+JSON.stringify(text)+'&&!b.disabled);if(!b)return false;b.click();return true})()'))
  await clickMcp("+ 添加 MCP Server")
  const dialog = 'document.querySelector(\'[aria-label="添加 MCP Server"]\')'
  await wait("native form", () => panel.read(dialog+'?.innerText.includes("申请在桌面保存")'))
  const visible = await panel.read(dialog+'.innerText')
  for (const text of ["环境变量","首次确认","完全不确认","安全能力声明"]) assert(!visible.includes(text))
  await panel.read(dialog+'.querySelectorAll(\'input[name="transport"]\')[1].click()')
  await wait("anonymous HTTP",()=>panel.read(dialog+'.querySelector(\'input[placeholder="https://example.com/mcp"]\')!=null'))
  assert(!(await panel.read(dialog+'.innerText')).includes("Headers"))
  const field = (placeholder, value) => panel.read(
    '(()=>{const el='+dialog+'.querySelector('+JSON.stringify('input[placeholder="'+placeholder+'"]')+');'+
    'Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set.call(el,'+JSON.stringify(value)+');'+
    'el.dispatchEvent(new Event("input",{bubbles:true}));return el.value})()')
  await field("filesystem","fixture-demo")
  await field("https://example.com/mcp","https://fixture.invalid/mcp?token=fixture")
  await clickMcp("申请在桌面保存")
  await wait("credential rejection",()=>panel.read(dialog+'.innerText.includes("请填写不含凭据")'))
  await panel.read('chrome.runtime.sendMessage({type:"mcp.list"})')
  await field("https://example.com/mcp","https://fixture.invalid/mcp")
  const decideMcp = async action => {
    await clickMcp("申请在桌面保存")
    await wait("pending on desktop",()=>panel.read(dialog+'.innerText.includes("程序与工具")'))
    await wait("desktop "+action,async()=>{
      const i=records.length
      rust.stdin.write(action+"\n")
      const row=await wait("desktop click",()=>records.slice(i).find(v=>v.action===action))
      return row.clicked
    })
  }
  await decideMcp("mcp-fixture-no")
  await wait("real refusal",()=>panel.read(dialog+'.innerText.includes("桌面已拒绝")'))
  await decideMcp("mcp-fixture-yes")
  await wait("approved server",()=>panel.read('!'+dialog+' && document.body.innerText.includes("fixture-demo") && document.body.innerText.includes("仅桌面可运行")'))
  console.log("PASS actual MCP form rejects credentials, waits for GPUI confirmation, preserves denied draft and never starts HTTP")
  const refreshed = await moduleCall({type:"modules.list"})
  const scope={mode:"auto",selected:[]}
  const select = {type:"mcp.set_selection", thread_id:flow, require_connected:true,
    config_revision:refreshed.config_revision, expected_mcp_scope:scope, mcp_selection_mode:"manual"}
  assert.equal((await moduleCall({...select,active_mcp_server_ids:["fixture-demo"]})).type,"error")
  assert.equal((await moduleCall({...select,active_mcp_server_ids:[]})).type,"mcp.selection_updated")
  assert.equal((await moduleCall({...select,active_mcp_server_ids:[]})).type,"error")
  console.log("PASS manual selection receipt, no HTTP exposure or stale cross-window override")
  await exerciseMiniWindows({send,attach,base,wait})
}
try {
  await exerciseBrowser()
} catch (e) {
  console.error("FAIL", flow, e.stack?.match(/host-browser-real\.mjs:\d+/)?.[0],
    e.message, "model rounds", round, "page events", pageEvents)
  if (panel && flow === "article-redirect") {
    console.error("Redirect checkpoints", { requests: articleRequests.length,
      labels: await panel.read('events.filter(e=>e[1]==="article-redirect" && e[5]).map(e=>e[5])') })
  }
  if(panel && downloadCases.includes(flow)){
    const stages=await panel.read(`events.filter(row=>row[1]===${JSON.stringify(flow)}&&row[5]).slice(-4).map(row=>row[5])`).catch(()=>["panel_unavailable"])
    const review=await cockpit?.read(`({
      visible: !document.hidden,
      hasInput: !!document.querySelector('input[maxlength="6"]'),
      first: document.body.innerText.includes("第 1 步"),
      second: document.body.innerText.includes("第 2 步"),
      file: document.body.innerText.includes("browser_download"),
      read: !!document.querySelector('[data-testid="browser-inline-review"]')
    })`).catch(()=>undefined)
    console.error("Download checkpoints", {flow, stages, redirects:fileRequests.filter(x=>x==="/redirect.txt").length,
      reports:fileRequests.filter(x=>x==="/report.txt").length, review})
  }
  if (panel) console.error("Frame types", await panel.read("events.slice(-12).map(x=>x[2]||x[0])").catch(() => []))
  process.exitCode = 1
} finally {
  if (chrome && chrome.exitCode == null) {
    await send("Browser.close").catch(() => {})
    if (chrome.exitCode == null) await Promise.race([once(chrome, "exit"), sleep(1500)])
    if (chrome.exitCode == null) chrome.kill()
  }
  if (rust && rust.exitCode == null) {
    rust.stdin.end("quit\n")
    await Promise.race([once(rust, "exit"), sleep(4000)])
    if (rust.exitCode !== 0) { rust.kill(); process.exitCode = 1 }
  }
  for (const server of hosts) { server.closeAllConnections(); server.close() }
  // On Windows a final Chrome process may write to AppData after browser exit.
  // Retry the whole directory, not just rmdir on the previously empty root.
  for (let attempt = 0; existsSync(profile); attempt++) {
    assert.equal(dirname(profile), realpathSync(tmpdir()))
    assert.match(basename(profile), /^cm-browser-real-[a-zA-Z0-9]{6}$/)
    assert(!lstatSync(profile).isSymbolicLink() && realpathSync(profile) === profile)
    try {
      rmSync(profile, { recursive: true, force: true, maxRetries: 3 })
      break
    } catch (error) {
      if (attempt >= 4 || !["ENOTEMPTY", "EBUSY", "EPERM"].includes(error.code)) throw error
      await sleep(250 * (attempt + 1))
    }
  }
}
