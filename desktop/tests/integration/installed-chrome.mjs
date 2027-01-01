// Run with CMSPARK_TEST_CHROME pointing to Chrome for Testing and the production
// extension already built. This manual harness never drives the desktop, touches
// the clipboard or attaches to an existing browser. --blind-pilot and
// --local-summary explicitly opt in to generation on a loopback model.
import { spawn, execFileSync } from "node:child_process"
import { createHash, X509Certificate } from "node:crypto"
import { once } from "node:events"
import { cpSync, readFileSync, renameSync, existsSync, mkdtempSync, realpathSync, rmSync } from "node:fs"
import http from "node:http"
import https from "node:https"
import { tmpdir } from "node:os"
import { upgradeReply } from "./upgrade-panel.mjs"
import { basename, dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { localSearch, containsDailyDraft } from "./browser-foreground.mjs"

const loopback = "127.0.0.1"
const localFlow = process.argv.some(a=>["--local-steps","--local-handoff","--inject-504"].includes(a))
if (localFlow && (basename(process.argv[1] ?? "")!=="host-chrome.mjs" ||
    process.argv[2]?.startsWith("--") || !process.env.CMSPARK_TEST_EXTENSION))
  throw Error("Use an isolated native test executable and unpacked production extension")
const local = localFlow ? await import("./host-local-gateway.mjs") : null
const gatewayConfig = local?.localConfiguration(process.env,process.argv.slice(3))
const manualBrowser = process.argv.includes("--manual-browser")
if (manualBrowser && (process.argv.length !== 3 || !process.env.CMSPARK_TEST_EXTENSION))
  throw Error("Use --manual-browser alone with CMSPARK_TEST_EXTENSION set to the unpacked release")
const manual = manualBrowser ? (await import("./installed-manual-browser.mjs")).newManualSite() : null
const windowTest = manual || process.argv.includes("--browser-window") ? await import("./installed-browser-window.mjs") : null
const live = !!manual || process.argv.includes("--remote-browser")
if (!manual && live && (!windowTest || process.env.CMSPARK_TEST_REMOTE_LIVE !== "1" ||
  process.argv.some(a => a.startsWith("--") && !["--browser-window", "--remote-browser",
    "--continuous", "--windows-focus", "--observe-foreground", "--expect-window-blocked", "--remote-steps"].includes(a))))
  throw Error("Select the isolated browser-window test host and explicitly enable remote testing")
if (process.argv.includes("--observe-foreground") && (!live || !process.argv.includes("--windows-focus")))
  throw Error("Foreground observation requires --remote-browser --windows-focus")
const fleet = process.argv.some(a => ["--fleet","--progress-only"].includes(a)) ? await import("./installed-fleet.mjs") : null
const visual = process.argv.includes("--visual") ? await import("./installed-visual-review.mjs") : null
const sequential = process.argv.includes("--sequential") ? await import("./installed-sequential.mjs") : null
const turnReferences = process.argv.includes("--turn-references") ? await import("./installed-turn-references.mjs") : null
const paths = process.argv.includes("--paths") || process.argv.includes("--public-only")
const contrast = process.argv.includes("--contrast-pilot")
if (contrast && !process.argv.includes("--blind-pilot"))
  throw new Error("--contrast-pilot requires --blind-pilot")
if (contrast && process.argv.some(a => a.startsWith("--") &&
    !["--installed", "--blind-pilot", "--contrast-pilot", "--steps"].includes(a)))
  throw new Error("Use a separate installed run for the contrast pilot")
export const pilot = process.argv.includes("--audit-brief") ? await import("./installed-audit.mjs") :
  process.argv.includes("--brief-delivery") ? await import("./installed-brief.mjs") :
  contrast ? await import("./installed-contrast.mjs") :
  process.argv.includes("--blind-pilot") ? await import("./installed-blind-pilot.mjs") : null
const modelName = pilot ? pilot.model : "fixture"
const modelPort = 19732
const marker = "LOOPBACK_VISIBLE_TEXT-" + crypto.randomUUID()
const switched = "SECOND_VISIBLE_TEXT-" + crypto.randomUUID()
const first = "侧栏首问验收", answer = "真实侧栏应答"
const desktop = "桌面接力验收", started = "桌面对话已建立"
const follow = "继续桌面验收", continued = "已从侧栏接续桌面对话"
const question = "巡航测试，请读取当前网页并告诉我验收标记"
const page = `<!doctype html><html lang="zh-CN"><meta charset="utf-8">
<title>CMspark 本机验收页</title>
<style>
body{max-width:680px;margin:6vh auto;padding:0 32px;font:18px/1.7 system-ui;color:#162440;background:#f5f7fb}
li{margin-bottom:16px} code{color:#195b41;font-weight:600} small{display:block;color:#47566f}
</style><main>
<h1>CMspark 本机验收</h1>
<p>仅使用本机合成内容。打开扩展侧栏，将桌面复制的配对码粘贴到配对框。</p>
<ol>
<li>在侧栏提问「${first}」<small>预期收到「${answer}」。</small></li>
<li>在桌面新建对话，发送「${desktop}」<small>预期收到「${started}」。在侧栏找到并打开这条对话。</small></li>
<li>从侧栏接着问「${follow}」<small>预期收到「${continued}」。</small></li>
<li>侧栏选择网页巡航和不限网站，桌面批准后在侧栏发送「${question}」
<small>确认一次列出标签后，模型应读取本页并返回下方标记。</small></li>
</ol><p>本页验收标记为 <code>${marker}</code></p></main></html>`

function certificate() {
  // 32-bit Node on x64 Windows maps ProgramFiles to the x86 directory.
  const gitSSL = join(process.env.ProgramW6432 || process.env.ProgramFiles || "C:\\Program Files", "Git", "usr", "bin", "openssl.exe")
  const executable = process.env.CMSPARK_TEST_OPENSSL || (existsSync(gitSSL) ? gitSSL : "openssl")
  // One ephemeral key, kept in memory. Trust only this public key in this profile.
  const pem = execFileSync(executable, [
    "req", "-x509", "-newkey", "rsa:2048", "-days", "1", "-nodes", "-subj", "/CN=127.0.0.1",
    "-addext", "subjectAltName=IP:127.0.0.1", "-keyout", "-", "-out", "-",
  ], { windowsHide: true, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"],
    ...(live || localFlow ? { env: { PATH: process.env.PATH, SystemRoot: process.env.SystemRoot,
      TEMP: process.env.TEMP, TMP: process.env.TMP } } : {}) })
  const key = pem.match(/-----BEGIN (?:RSA )?PRIVATE KEY-----[\s\S]*?-----END (?:RSA )?PRIVATE KEY-----/)?.[0]
  const cert = pem.match(/-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/)?.[0]
  if (!key || !cert) throw new Error("Unable to create the temporary localhost certificate")
  const publicKey = new X509Certificate(cert).publicKey.export({ type: "spki", format: "der" })
  return { cert, key, pin: createHash("sha256").update(publicKey).digest("base64") }
}

function text(message) {
  if (Array.isArray(message.content)) return message.content.map(part => part.text || "").join("")
  return typeof message.content === "string" ? message.content : ""
}

// Use only the current turn's tool results. A previous successful read, page
// title or text supplied by the user must not satisfy the read assertion.
function reply(request, origin) {
  const { messages } = request
  const last = messages.findLastIndex(m => m.role === "user")
  const prompt = last < 0 ? "" : text(messages[last])
  if (process.argv[2] !== "--installed" && process.argv.includes("--upgrade-from")) return upgradeReply(prompt)
  if (windowTest) {
    if (containsDailyDraft(request)) throw Error("unexpected daily search disclosure")
    const result = windowTest.reply(request, prompt, last)
    if (result) return result
  }
  if (turnReferences) return turnReferences.referenceReply(request, messages.map(text))
  if (sequential) {
    const result = sequential.sequentialReply(request, prompt)
    if (result) return result
  }
  if (paths && prompt.includes("核对 Rust 语言公开资料")) {
    if ([marker, switched, "松柏计划42", "白桦演练73", "侧栏首问验收"].some(s => JSON.stringify(request).includes(s))) {
      process.exitCode = 1
      return { content: "公开请求意外包含其他对话的材料" }
    }
    const receipts = messages.slice(last + 1).filter(m => m.role === "tool").map(m => {
      try { return JSON.parse(text(m)) } catch { return null }
    })
    const candidates = receipts[0]?.results
    const read = receipts.find(r => r?.success && r?.excerpt?.length >= 32 && r?.url?.startsWith("https://"))
    if (read) return { content: "已核对 Rust 公开页面正文 [" + read.id + "]" }
    const next = receipts.length
    const name = next ? "web_read" : "web_search"
    if (JSON.stringify(request).includes(marker) || !request.tools?.some(t => t.function.name === name) ||
        (next && (!candidates?.[next-1] || next > 3))) return { content: "没有可核对的公开正文" }
    const args = next ? { id: candidates[next-1].id } : { query: "rust programming language" }
    return { content: null, tool_calls: [{ id: "public-" + next, type: "function",
      function: { name, arguments: JSON.stringify(args) } }] }
  }
  if (visual) {
    const result = visual.visualReply(request, origin)
    if (result) return result
  }
  if (fleet) {
    const result = fleet.fleetReply(request)
    if (result) return result
  }
  if (paths && prompt.startsWith("已使用独立隔离浏览器")) {
    const snapshot = JSON.parse(prompt.slice(prompt.indexOf("\n") + 1))
    const expected = (snapshot.display_url === "https://example.com/" && snapshot.title.includes("Example Domain") &&
      snapshot.text.includes("documentation")) || (snapshot.display_url === "https://8.8.8.8/robots.txt" &&
      /User-agent:/i.test(snapshot.text))
    const ok = snapshot.success && snapshot.untrusted_page_data && expected && request.tools?.length &&
      request.tools.every(t => t.function.name.startsWith("isolated_")) &&
      !JSON.stringify(request).includes(marker)
    console.log("PUBLIC", { expected, isolated: request.tools?.every(t => t.function.name.startsWith("isolated_")) })
    return { content: ok ? "已从隔离浏览器核对公开页正文" : "公开页面来源或工具不符" }
  }
  if (process.argv.includes("--workspace")) {
    // Return only fixed labels. Inspect the real model payload, including
    // system instructions and earlier context, for synthetic source markers.
    const content = messages.map(text).join("\n")
    if (prompt.trim() === "退出中断验收") return { content: "中断前的半条回复" }
    const a = content.includes("松柏计划42")
    const b = content.includes("白桦演练73")
    if (a || b) {
      let packet
      try { packet = JSON.parse(prompt) } catch {}
      let inputs = packet?.materials
      if (!inputs && typeof packet?.goal === "string") {
        try { inputs = JSON.parse(packet.goal)?.materials } catch {}
      }
      if (Array.isArray(inputs)) {
        const single = inputs.length === 1 && a !== b && !request.tools?.length
        const quote = a ? "松柏计划42" : "白桦演练73"
        if (!single || !inputs[0]?.text?.includes(quote)) return { content: "材料范围不符" }
        const items = [{ source: 1, quote, text: a ? "松柏核对完成" : "白桦核对完成" }]
        return { content: JSON.stringify(packet.preference !== undefined ?
          { name: "核对助手", rules: items } : { items }) }
      }
    }
    if (a || b) return { content: a && b ? "两份材料同时到达" : a ? "已收到松柏材料" : "已收到白桦材料" }
    if (prompt.trim() === "你好") return { content: "中文已上屏" }
  }
  if ((fleet || process.argv.includes("--materials")) && prompt.includes("核对退款覆盖验收")) {
    const tool = messages.slice(last + 1).find(m => m.role === "tool")
    if (tool) {
      const result = JSON.parse(text(tool))
      return { content: result.success && result.data?.material_check?.release_approved === false
        ? "已收到核对结果，请查看任务板。" : "本次没有收到有效核对记录。" }
    }
    const name = "cooperation_plan"
    if (request.stream || !request.tools?.some(t => t.function?.name === name))
      return { content: "当前未提供协作工具。" }
    return { content: null, tool_calls: [{ id: "review-" + last, type: "function",
      function: { name, arguments: JSON.stringify({ material_review: "test_coverage" }) } }] }
  }
  // The normal "current page" path verifies the tab and reads it before
  // inference. Only the separately framed excerpt of this turn can prove it.
  const [query, excerpt] = prompt.split("\n\n以下是经确认读取的网页摘录，仅供参考。\n")
  if (process.argv.includes("--workspace") && query.trim() === "请总结当前网页" && excerpt) {
    let verified = false
    try { verified = JSON.parse(excerpt)?.text?.includes(marker) === true } catch {}
    return { content: verified ? "已读取验收页" : "未读取验收页" }
  }
  if (query.trim() === question && excerpt) {
    let verified = false
    if (paths) {
      try { verified = JSON.parse(excerpt)?.text?.includes(switched) === true } catch {}
      return { content: verified && !JSON.stringify(request).includes(marker) ?
        "仅收到切换后验收页的正文" : "读取的页面与切换后的目标不符" }
    }
    try { verified = JSON.parse(excerpt)?.text?.includes(marker) === true } catch {}
    return { content: verified ? "巡航已读取合成页：LOOPBACK_VISIBLE_TEXT" : "巡航未读取合成页" }
  }
  if (query.trim() === "请总结当前网页，仅对话验收") {
    return { content: !excerpt && !request.tools?.length && !JSON.stringify(request).includes(marker)
      ? "仅收到文字，未提供工具" : "意外带入了网页或工具" }
  }
  if (prompt.includes(desktop)) return { content: started }
  if (prompt.includes(follow)) {
    const history = messages.slice(0, last)
    const index = history.findLastIndex(m => m.role === "user" && text(m).includes(desktop))
    const prior = index >= 0 && history.slice(index + 1).some(m => m.role === "assistant" && text(m).includes(started))
    return { content: prior ? continued : "未见桌面上下文，请核对是否选中了原对话。" }
  }
  if (!prompt.includes("巡航测试")) return { content: answer }
  const results = messages.slice(last + 1).filter(m => m.role === "tool").map(m => {
    try { return JSON.parse(text(m)).data } catch { return null }
  })
  if (results.length >= 2) {
    const read = JSON.stringify(results.at(-1) ?? null).includes(marker)
    return { content: read ? "巡航已读取合成页：" + marker : "巡航未读取合成页" }
  }
  const source = Array.isArray(results[0]) && results[0].find(tab => tab.origin === origin)
  if (results.length && !source) return { content: "未找到本机验收页，请确认标签页列表和授权。" }
  const name = results.length ? "get_page_text" : "list_tabs"
  if (request.stream || !request.tools?.some(t => t.function?.name === name)) {
    return { content: "当前请求未提供网页工具，请检查本机模型、浏览器工具和网页授权。" }
  }
  const args = source ? { tabId: source.id } : {}
  return { content: null, tool_calls: [{ id: "c-" + results.length, type: "function",
    function: { name, arguments: JSON.stringify(args) } }] }
}

function modelHandler(origin, outcomes) {
  return async (req, res) => {
    res.setHeader("Content-Type", "application/json; charset=utf-8")
    if (req.method === "GET" && req.url === "/v1/models") {
      res.end(JSON.stringify({ object: "list", data: (paths ? [modelName,"fixture-b"] : [modelName])
        .map(id => ({ id, object: "model", owned_by: "local" })) }))
      return
    }
    if (req.method !== "POST" || req.url !== "/v1/chat/completions") {
      res.writeHead(404).end()
      return
    }
    try {
      let body = ""
      req.setEncoding("utf8")
      for await (const chunk of req) {
        body += chunk
        if (body.length > 4 * 1024 * 1024) { res.writeHead(413).end(); return }
      }
      const request = JSON.parse(body)
      if (!(request.model === modelName || (paths && request.model === "fixture-b") || (process.argv.includes("--light-04") && request.model === "fixture-light")) || !Array.isArray(request.messages)) {
        res.writeHead(400).end()
        return
      }
      const result = pilot ? await pilot.receive(request) : await reply(request, origin)
      if (process.argv.includes("--multi-step") && result.interrupt === 504) {
        res.writeHead(504).end()
        console.log("INTERRUPTED model request after first website write (504)")
        return
      }
      // Log only our fixed response labels, never a request, title or message.
      outcomes.push(result.tool_calls?.[0].function.name || result.fixtureLabel || result.content)
      delete result.fixtureLabel
      if (paths) console.log("RECEIVER", request.model, "tools", request.tools?.length || 0)
      console.log("MODEL", outcomes.length, outcomes.at(-1))
      if ((process.argv.includes("--workspace") && result.content === "中断前的半条回复") ||
          (fleet && result.content === "库存核对未完成")) {
        if (request.stream) {
          res.writeHead(200, { "Content-Type": "text/event-stream" })
          res.write("data: " + JSON.stringify({ choices: [{ index: 0, delta: result }] }) + "\n\n")
        }
        const expiry = setTimeout(() => res.destroy(), fleet ? 600_000 : 120_000)
        res.once("close", () => {
          clearTimeout(expiry)
          if (fleet && result.content === "库存核对未完成") fleet.interrupted()
          console.log("CLOSED interrupted request")
        })
        return
      }
      if (request.stream) {
        res.writeHead(200, { "Content-Type": "text/event-stream" })
        res.end("data: " + JSON.stringify({ choices: [{ index: 0, delta: result, finish_reason: "stop" }] }) +
          "\n\ndata: [DONE]\n\n")
      } else {
        res.end(JSON.stringify({ choices: [{ index: 0, finish_reason: result.tool_calls ? "tool_calls" : "stop",
          message: { role: "assistant", ...result } }] }))
      }
    } catch (error) {
      if (process.argv.includes("--scoped-proposal"))
        console.error("scoped response rejected", error.stack?.match(/installed-[\w-]+\.mjs:\d+/)?.[0])
      res.writeHead(400).end()
    }
  }
}

export async function fixtures(port = modelPort) {
  const { pin, cert, key } = certificate()
  const servers = []
  const outcomes = []
  const close = () => {
    for (const server of servers) {
      server.close()
      server.closeAllConnections()
    }
  }
  async function listen(server, port = 0) {
    servers.push(server)
    server.listen(port, loopback)
    await once(server, "listening")
    return server.address().port
  }
  try {
    const sitePort = await listen(https.createServer({ cert, key }, (req, res) => {
      if (manual) return manual.serve(req, res, sitePort)
      if (windowTest?.serve(req, res)) return
      if (!(req.url === "/" || (paths && req.url === "/second")) || req.method !== "GET") { res.writeHead(404).end(); return }
      res.writeHead(200, { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store",
        "Content-Security-Policy": "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'" })
      const first = live ? '<!doctype html><meta charset="utf-8"><title>本机合成页</title>' +
        localSearch + '<main>验收标记 ' + marker + '</main>' :
        windowTest ? page.replace("<main>", "<main>" + localSearch) : page
      res.end(req.url === "/" ? first : page.replaceAll("CMspark 本机验收", "切换后的第二页").replace(marker, switched))
    }))
    const origin = "https://" + loopback + ":" + sitePort
    const gateway = local?.localGateway(gatewayConfig,windowTest)
    const model = live ? null : await listen(http.createServer(gateway?.handle ?? modelHandler(origin, outcomes)), port)
    const block = http.createServer((_req, res) => res.writeHead(403).end())
    block.on("upgrade", (_req, socket) => socket.destroy())
    block.on("connect", (req, socket, head) =>
      windowTest ? windowTest.tunnel(req, socket, head, sitePort) : socket.destroy())
    const proxy = await listen(block)
    return { sitePort, origin, model, proxy, pin, cert, close, outcomes, gateway }
  } catch (error) { close(); throw error }
}

export async function freshChrome(driver, previous, fixture) {
  const browser = process.env.CMSPARK_TEST_CHROME
  if (!browser || !existsSync(browser)) throw new Error("Set CMSPARK_TEST_CHROME to Chrome for Testing")
  const production = realpathSync(((!driver || windowTest) && process.env.CMSPARK_TEST_EXTENSION) ||
    fileURLToPath(new URL("../../../chrome-extension/build/chrome-mv3-prod", import.meta.url)))
  if (!existsSync(join(production, "manifest.json"))) throw new Error("Build the production extension first")
  const root = realpathSync(tmpdir())
  const reuse = driver && !previous && !fixture && process.argv[2] === "--installed" &&
    process.argv.includes("--acp") && process.env.CMSPARK_TEST_INSTALLED_ACP_PROFILE !== undefined
  const qa = reuse ? (await import("./installed-acp-profile.mjs")).acquireAcpProfile(production) : null
  const profile = qa?.profile ?? mkdtempSync(join(root, "cm-installed-"))
  let services, qaBrowser
  try {
    services = await fixtures(fixture ? 0 : driver ? 19733 : modelPort)
    if (fixture) return await fixture(services.model, run, services.gateway)
    if (qa) return await launch(qa.extension, "acp-qa")
    await run()

    async function run(host) {
      if (!previous) return launch(production, "fresh", host)
      // Preserve path (unpacked ID) and storage across an actual browser restart.
      const old = realpathSync(previous)
      const manifest = JSON.parse(readFileSync(join(old, "manifest.json"), "utf8"))
      const supported = ["2.6.0", "3.0.0"].includes(manifest.version) ||
        (manifest.version_name === "3.0.0" && /^3\.0\.0\.[1-9]\d{0,4}$/.test(manifest.version) &&
          Number(manifest.version.split(".")[3]) <= 65535)
      if (manifest.name !== "CMspark Browser Agent" || !supported)
        throw new Error("Expected the unpacked CMspark 2.6.0 or 3.0.0 release")
      const extension = join(profile, "extension-under-test")
      cpSync(old, extension, { recursive: true })
      await launch(extension, "legacy", host)
      if (process.exitCode) return
      if (host?.desktop) {
        await host.desktop.replace()
        await host.desktop.start()
      }
      if (host?.desktop && process.env.CMSPARK_TEST_INTERMEDIATE_EXTENSION) {
        const intermediate = realpathSync(process.env.CMSPARK_TEST_INTERMEDIATE_EXTENSION)
        const mid = JSON.parse(readFileSync(join(intermediate, "manifest.json"), "utf8"))
        const next = JSON.parse(readFileSync(join(production, "manifest.json"), "utf8"))
        if (mid.name !== manifest.name || mid.version_name !== next.version_name ||
            mid.version === next.version || mid.background.service_worker === next.background.service_worker)
          throw Error("Expected two distinct builds of the same extension product version")
        cpSync(intermediate, extension, { recursive: true })
        await launch(extension, "intermediate", host)
        if (process.exitCode) return
      } else renameSync(extension, join(profile, "prior-build"))
      cpSync(production, extension, { recursive: true })
      await launch(extension, "upgraded", host)
      if (host?.desktop && !host.kimi && !process.exitCode) await launch(extension, "reopened", host)
    }
  } finally {
    services?.close()
    if (qa) {
      if (!qaBrowser?.pid || qaBrowser.exitCode !== null || qaBrowser.signalCode) qa.release()
    } else {
      const path = realpathSync(profile)
      if (dirname(path) !== root || !basename(path).startsWith("cm-installed-") || path !== profile)
        throw new Error("Refusing to remove an unexpected profile path")
      rmSync(path, { recursive: true, force: true, maxRetries: 12, retryDelay: 150 })
    }
  }

  async function launch(extension, phase, host) {
    const { pin, proxy, sitePort, origin, model } = services
    // The single-tab invitation binds a random loopback port.
    const allowed = host ? [sitePort, host.port] : [sitePort, 23401, 23402, 23403]
    const ports = paths || process.argv.includes("--share-only") ? loopback :
      allowed.map(n => loopback + ":" + n).join(";")
    const env = { HOME: profile, TMPDIR: profile, TEMP: profile, TMP: profile, USERPROFILE: profile,
      LOCALAPPDATA: profile, APPDATA: profile, PATH: process.env.PATH, SystemRoot: process.env.SystemRoot }
    const chrome = spawn(browser, [
      ...(fixture && !process.argv.includes("--windows-focus") ? ["--headless=new"] : []),
      ...(driver ? ["--remote-debugging-pipe"] : []), "--disable-background-mode",
      "--user-data-dir=" + profile, "--load-extension=" + extension, "--disable-extensions-except=" + extension,
      "--no-default-browser-check", "--no-first-run", "--disable-background-networking", "--disable-sync",
      "--disable-component-update", "--disable-default-apps", "--disable-domain-reliability", "--disable-quic",
      "--password-store=basic", "--use-mock-keychain", "--mute-audio", "--window-size=1280,940",
      "--proxy-server=http://" + loopback + ":" + proxy, "--proxy-bypass-list=<-loopback>;" + ports,
      "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
      "--ignore-certificate-errors-spki-list=" + pin, origin + "/",
    ], { env, stdio: driver ? ["ignore", "ignore", "ignore", "pipe", "pipe"] : "ignore" })
    if (qa) qaBrowser = chrome
    await once(chrome, "spawn")
    if (qa) console.log("READY isolated ACP QA browser")
    else if (services.gateway) console.log("READY isolated local test host and explicit loopback gateway")
    else if (manual) console.log("READY manual browser", "page=" + origin + "/", "chrome_pid=" + chrome.pid)
    else if (live) console.log("READY native remote test, no local model listener")
    else console.log("READY", "model=http://" + loopback + ":" + model + "/v1", "name=" + modelName,
      "page=" + origin + "/", "chrome_pid=" + chrome.pid)
    const stop = () => chrome.kill()
    process.once("SIGINT", stop)
    process.once("SIGTERM", stop)
    const exited = once(chrome, "exit")
    try {
      if (driver) await driver({ chrome, extension, origin, outcomes: services.outcomes, phase, marker }, host)
      else console.log("Manual mode. Close this Chrome window to stop the fixtures and remove the temporary profile.")
      const [code] = await exited
      if (manual) manual.report()
      if (code) process.exitCode = code
    } finally {
      process.off("SIGINT", stop)
      process.off("SIGTERM", stop)
      if (chrome.exitCode === null && !chrome.signalCode) {
        stop()
        await exited
      }
    }
  }
}

if (process.argv.includes("--public-only")) {
  const server = http.createServer(modelHandler(null, []))
  server.listen(19733, loopback, () => console.log("READY local model without extension"))
  const input = (await import("node:readline")).createInterface({ input: process.stdin })
  for await (const command of input) if (command.trim() === "quit") break
  server.close()
} else if (process.argv[1] && realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))) {
  await freshChrome()
}
