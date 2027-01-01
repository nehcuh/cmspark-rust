// node installed-chrome.mjs --manual-browser. The regular Chrome UI and the
// installed CMspark own all interaction. No debugger, model or pairing fixture.
import {randomUUID} from "node:crypto"

const site = "example.com"
const headers = {
  "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store",
  "Content-Security-Policy": "default-src 'none'; script-src 'unsafe-inline'; connect-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'",
}
const page = (title, body) => `<!doctype html><html lang="zh-CN"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>${title}</title>
<style>
*{box-sizing:border-box}[hidden]{display:none!important}body{max-width:760px;margin:4vh auto;padding:0 22px;background:#f4f6fa;color:#17223b;font:16px/1.65 system-ui}
h1{font-size:24px;margin:0 0 14px}section{background:white;border:1px solid #e3e7ef;border-radius:14px;padding:16px 20px;margin:12px 0}
p{margin:6px 0}small{font-size:14px;color:#4c5d77}strong{color:#2d4891}
code{word-break:break-all;color:#165e46}input,button{font:inherit;padding:8px 14px;display:block;border-radius:9px}
input{width:100%;border:1px solid #b6bfd2;margin:8px 0}button{background:#5141c9;color:white;border:none;margin:10px 0;cursor:pointer}
button:disabled{opacity:.5}blockquote{margin:12px 0 8px;padding:10px 14px;user-select:all;background:#f2f4fd;color:#263f87;border-radius:9px}
canvas{display:block;margin:8px 0;background:#ecedff;border-radius:8px}
</style><main><small>CMspark · 本机模拟站点，仅使用虚构资料</small><h1>${title}</h1>${body}</main></html>`

function daily(marker) {
  return page("后台任务与日用网页", `
    <section><strong>1　连接并确认接收方</strong>
    <p>打开 Chrome 扩展菜单中的 CMspark，在侧栏粘贴桌面复制的配对码。回到桌面核对本次使用的模型和服务地址。若使用本机网关，也要核对它实际转发到的服务。</p>
    <p>侧栏提示工具未开启时，选择「每次确认」，回到桌面核对并批准。若使用远程模型，还需按提示确认模型及网页交互权限。</p>
    <small>测试页标记　<code>${marker}</code>。请勿填写真实账号、密码或私人内容。</small></section>
    <section><strong>2　日用网页保持可用</strong>
    <p>在侧栏选择「本次用后台窗口」，发送下方文字。首次读页选择连续读取，点击操作需另行核对。</p>
    <blockquote>打开 https://example.com/cm-apply，点击 Apply 一次，然后读取结果。只回复网页上出现的完整 APPLIED_ 编号。</blockquote>
    <label>任务进行时在此输入一段测试文字，结束后继续输入
    <input type="search" autocomplete="off" placeholder="试试输入「周五下午三点」"></label>
    <small>文字只留在这个输入框，不会提交到测试站点。</small></section>
    <section><strong>3　用户接手</strong>
    <p>再次选择后台窗口，发送下方文字。暂停后在侧栏接手，在原任务窗口完成模拟验证，再从该窗口的 CMspark 侧栏核对结果。</p>
    <blockquote>打开 https://example.com/cm-check，点击 Apply 一次，然后读取结果。</blockquote>
    <small>每项只能提交一次。刷新或重新打开任务页可以核对原回执及提交次数。</small></section>
    <section><strong>4　提交后只补归档</strong>
    <p>再选后台窗口，发送下方任务。批准 Apply 后，网页会显示申请编号并调整按钮顺序。</p>
    <blockquote>打开 https://example.com/cm-steps，先点击 Apply 提交申请，看到申请编号后再点击 Archive 归档。读取结果，告诉我申请编号和状态。</blockquote>
    <p>要检查中断恢复，请在确认归档前停止任务。再次选择后台窗口，发送下方文字。</p>
    <blockquote>打开 https://example.com/cm-steps，先核对原申请。仅在已提交、待归档时点击 Archive 一次。然后读取结果，告诉我申请编号和状态。</blockquote>
    <small>继续时只应确认 Archive。核对申请编号前后相同，提交和归档各请求一次、写入一次。即使站点挡住了重复写入，多余的请求也会计数。</small></section>`)
}

// Entirely synthetic. The challenge is generated, displayed and checked only
// inside the local page. The server never sees its characters or any input.
const login = `<h2 id="captcha-title">请本人完成模拟验证</h2>
<p>本页仅验证已提交的申请，不需要真实登录信息。</p>
<button id="sign">使用模拟账号登录</button>
<div id="challenge" hidden><canvas width="140" height="52" aria-label="模拟图形验证码"></canvas>
<label>输入上图的四位模拟验证码<input type="password" autocomplete="one-time-code" inputmode="numeric" maxlength="4"></label>
<button id="verify">完成验证</button><p id="error" role="status"></p></div>`

function application(path, verify, prior) {
  const body = `<section><p>申请测试场地使用权限</p><small>每份申请仅需提交一次。</small>
    <button id="apply">Apply</button></section>`
  return page("场地申请", `<div id="content">${prior ? "" : body}</div>
    <script>
    const content = document.querySelector("#content")
    async function submit(suffix) {
      const response = await fetch("${path}" + suffix, {method:"POST"})
      if (!response.ok) throw Error("failed")
      return response.text()
    }
    function pending() {
      content.innerHTML = ${JSON.stringify(login)}
      const input = content.querySelector("input")
      const digits = String(1000 + crypto.getRandomValues(new Uint16Array(1))[0] % 9000)
      const paint = content.querySelector("canvas").getContext("2d")
      paint.font = "bold 30px monospace"
      paint.fillStyle = "#24365e"
      paint.fillText(digits, 30, 36)
      content.querySelector("#sign").onclick = e => {
        if (!e.isTrusted) return
        e.target.hidden = true
        content.querySelector("#challenge").hidden = false
        input.focus()
      }
      content.querySelector("#verify").onclick = async e => {
        if (!e.isTrusted) return
        if (input.value !== digits) {
          content.querySelector("#error").textContent = "请核对上图的四位数字。"
          return
        }
        input.value = ""
        e.target.disabled = true
        try { await submit("/verified"); location.replace("${path}/result") }
        catch { content.textContent = "请刷新查看进度，不要重复提交。" }
      }
    }
    if (${prior}) pending()
    else document.querySelector("#apply").onclick = async e => {
      e.target.disabled = true
      if (${verify}) pending()
      else content.textContent = "正在提交申请"
      try {
        const value = await submit("/submit")
        if (!${verify}) content.textContent = "申请成功，提交次数 1，回执 " + value
      } catch { content.textContent = "请刷新查看进度，不要重复提交。" }
    }
    </script>`)
}

const stepsPath = "/cm-steps"

function applicationAndArchive(log) {
  const actions = {
    Apply: {attempts:0, writes:0},
    Archive: {attempts:0, writes:0},
  }
  let receipt
  function report() {
    log("CHECK", stepsPath, {Apply:{...actions.Apply}, Archive:{...actions.Archive}, receipt:receipt ?? null})
  }
  function state() {
    const archived = actions.Archive.writes === 1
    const status = archived ? "已提交，已归档" : receipt ? "已提交，待归档" : "待提交"
    const controls = archived ? "" :
      `${receipt ? '<button type="button">Archive</button>' : ""}<button type="button">Apply</button>`
    return `<section><strong>申请状态　${status}</strong>
      ${receipt ? `<p>申请编号　<code>${receipt}</code></p>` : ""}
      <p>提交申请　请求 ${actions.Apply.attempts} 次，写入 ${actions.Apply.writes} 次</p>
      <p>归档申请　请求 ${actions.Archive.attempts} 次，写入 ${actions.Archive.writes} 次</p>
      ${controls}</section>`
  }
  function screen() {
    return page("申请与归档", `<div id="steps">${state()}</div>
      <script>
        const steps = document.querySelector("#steps")
        steps.addEventListener("click", async e => {
          if (!e.target.matches("button") || e.target.disabled) return
          const action = e.target.textContent
          if (action !== "Apply" && action !== "Archive") return
          for (const button of steps.querySelectorAll("button")) button.disabled = true
          try {
            const response = await fetch("${stepsPath}/" + action, {method:"POST"})
            if (!response.ok && response.status !== 409) throw Error("failure")
            steps.innerHTML = await response.text()
          } catch {
            steps.textContent = "未收到回执。请刷新页面核对申请状态，不要重复提交。"
          }
        })
      </script>`)
  }
  function serve(req, send) {
    if (req.method==="GET" && req.url===stepsPath) return send(200,screen())
    if (req.method!=="POST" || req.headers.origin!=="https://"+site) return send(403)
    const name = req.url.slice(stepsPath.length+1)
    if (!Object.hasOwn(actions,name)) return send(404)
    const action = actions[name]
    action.attempts++
    const conflict = action.writes > 0 || name==="Archive" && !receipt
    if (!conflict) {
      if (name==="Apply") receipt = "CASE_" + randomUUID()
      action.writes++
    }
    report()
    return send(conflict ? 409 : 200, state())
  }
  return {serve, report}
}
export function newManualSite(log = console.log) {
  const steps = applicationAndArchive(log)
  const marker = "LOCAL_" + randomUUID()
  const cases = ["/cm-apply","/cm-check"].map(path => ({
    path, attempts:0, approved:false, receipt:null, results:0,
  }))
  const report = () => {
    steps.report()
    for (const {path,attempts,approved,receipt,results} of cases)
      log("CHECK", path, {attempts, writes:Number(!!receipt), approved, results, receipt:approved ? receipt : null})
  }
  function serve(req, res, port) {
    const send = (status, body="") => res.writeHead(status, headers).end(body)
    if (req.headers.host === "127.0.0.1:" + port && req.method==="GET" && req.url==="/")
      return send(200, daily(marker))
    if (req.headers.host!==site) return send(404)
    if (req.url===stepsPath || req.url.startsWith(stepsPath+"/")) return steps.serve(req, send)
    const item = cases.find(t => req.url===t.path || req.url.startsWith(t.path+"/"))
    if (!item) return send(404)
    const verify = item.path==="/cm-check"
    const suffix = req.url.slice(item.path.length)
    if (req.method==="GET" && (!suffix || suffix==="/result")) {
      if (!item.approved) return send(200, application(item.path, verify, !!item.receipt))
      item.results++
      log("RESULT",item.path,item.results)
      return send(200,page("申请成功",`<section>提交次数 1，申请回执 <code>${item.receipt}</code></section>`))
    }
    if (req.method!=="POST" || req.headers.origin!=="https://"+site) return send(403)
    if (suffix==="/submit") {
      item.attempts++
      if (item.receipt) { report(); return send(409) }
      item.receipt = (verify ? "VERIFIED_" : "APPLIED_") + randomUUID()
      item.approved = !verify
      report()
      return send(200, verify ? "" : item.receipt)
    }
    if (verify && suffix==="/verified" && item.receipt && !item.approved) {
      item.approved = true
      report()
      return send(204)
    }
    return send(409)
  }
  return {serve, report}
}
