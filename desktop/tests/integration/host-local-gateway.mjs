// Opt-in only. The local test host uses "fixture" as its model name. This
// bridge replaces only that field and never forwards client headers or keys.
// node host-chrome.mjs <test-host> --browser-window --continuous --local-steps [--inject-504]
// node host-chrome.mjs <test-host> --browser-window --continuous --local-handoff
import assert from "node:assert/strict"
import http from "node:http"
import {isDeepStrictEqual} from "node:util"
import {containsDailyDraft} from "./browser-foreground.mjs"

const tools = new Set(["get_interactive_snapshot","get_visible_page_structure","get_page_text",
  "get_element_info","click","wait_for","list_tabs"])
const handoffPrompt = "读取当前网页，核对本次任务结果。"

export function localConfiguration(env, flags) {
  const allowed = ["--browser-window","--continuous","--local-steps","--local-handoff","--inject-504"]
  const handoff = flags.includes("--local-handoff")
  if (flags[0] !== "--browser-window" || !flags.includes("--continuous") ||
      flags.some(f => !allowed.includes(f)) || new Set(flags).size !== flags.length ||
      handoff === flags.includes("--local-steps") || handoff && flags.includes("--inject-504"))
    throw Error("Choose one isolated --browser-window --continuous local scenario")
  // Never resolve names or follow redirects, even with a system proxy set.
  const address = /^http:\/\/(127\.0\.0\.1|localhost|\[::1\]):([1-9]\d{0,4})\/v1\/?$/.exec(env.CMSPARK_TEST_LOCAL_BASE)
  if (!address || Number(address[2])>65535) throw Error("Set CMSPARK_TEST_LOCAL_BASE to http://127.0.0.1:<port>/v1")
  const model = env.CMSPARK_TEST_LOCAL_MODEL
  const alias = env.CMSPARK_TEST_LOCAL_ALIAS
  for (const value of [model,alias]) {
    if (typeof value!=="string" || !/^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$/.test(value) || value.includes("://"))
      throw Error("Set the explicit, non-secret CMSPARK_TEST_LOCAL_MODEL and CMSPARK_TEST_LOCAL_ALIAS")
  }
  return {model,alias,hostname:address[1]==="[::1]" ? "::1" : "127.0.0.1",
    port:Number(address[2]),handoff,inject:flags.includes("--inject-504")}
}

async function bounded(stream,limit) {
  const chunks=[]
  let total=0
  for await (const chunk of stream) {
    total+=chunk.length
    if (total>limit) throw Error("oversized local test message")
    chunks.push(chunk)
  }
  return Buffer.concat(chunks)
}

async function forward(config, bytes, signal) {
  const reply = await new Promise((resolve,reject) => {
    const request=http.request({
      hostname:config.hostname,port:config.port,method:"POST",path:"/v1/chat/completions",
      agent:false,signal,headers:{"Content-Type":"application/json","Content-Length":bytes.length},
    },resolve)
    request.on("error",reject)
    request.end(bytes)
  })
  if (reply.statusCode!==200) {
    reply.destroy()
    throw Error("gateway did not return HTTP 200")
  }
  return bounded(reply,4*1024*1024)
}

function responseTools(bytes, streaming, alias) {
  const content=bytes.toString("utf8")
  const values=streaming ? content.split(/\r?\n/).filter(line=>line.startsWith("data:"))
    .map(line=>line.slice(5).trim()).filter(line=>line && line!=="[DONE]").map(line=>JSON.parse(line)) :
    [JSON.parse(content)]
  const names=[]
  let reported=false
  for (const value of values) {
    if (value.error) throw Error("gateway error")
    if (value.model!=null) {
      if (value.model!==alias) throw Error("unexpected response alias")
      reported=true
    }
    for (const choice of value.choices??[]) {
      for (const call of (choice.message??choice.delta)?.tool_calls??[]) {
        const name=call.function?.name
        if (name) names.push(tools.has(name) ? name : "other")
      }
    }
  }
  if (!reported) throw Error("no response alias")
  return names
}

export function localGateway(config, site) {
  const requests=[]
  let posts=0, interrupted, recovered=false, checks=0, failed=false, inflight=false
  const stats=()=>({posts,responses:requests.length,verified:!failed && posts===requests.length,requests})
  function finish() {
    assert(posts && !failed && posts===requests.length && !inflight, "local gateway verification incomplete")
    assert.equal(recovered,config.inject,"one injected HTTP 504 must be followed by the exact pending request")
    assert.equal(checks,Number(config.handoff),"one verified readback after manual handoff")
    console.log("PASS local gateway response alias and request counts",{posts,recovered,checks})
  }
  async function handle(req,res) {
    if (req.method!=="POST" || req.url!=="/v1/chat/completions" || req.headers.authorization ||
        req.headers.origin || req.headers.cookie || req.headers["x-api-key"] || inflight || failed || posts>=16)
      return res.writeHead(403).end()
    inflight=true
    const abort=new AbortController()
    const deadline=setTimeout(()=>abort.abort(),80000)
    res.once("close",()=>abort.abort())
    let stage="request"
    try {
      const request=JSON.parse((await bounded(req,1024*1024)).toString("utf8"))
      const text=JSON.stringify(request)
      const conversation=JSON.stringify(request.messages)
      if (request.model!=="fixture" || !Array.isArray(request.messages) || containsDailyDraft(request) ||
          /CHALLENGE_MUST_STAY_PRIVATE|FIXTURE_QUERY_MUST_STAY_PRIVATE/.test(text))
        throw Error("unexpected test data")
      if (config.handoff && conversation.includes(handoffPrompt)) {
        stage="handoff"
        if (site.receipts.length!==1 || !site.receipts[0] || !conversation.includes(site.receipts[0]) ||
            Object.hasOwn(request,"tools") || checks!==0) throw Error("invalid result check")
        checks++
      } else if (!conversation.includes(site.destination.href) || config.handoff && site.receipts.length) {
        throw Error("unexpected request after handoff")
      }
      request.model=config.model
      const trace=site.stepTrace
      if (config.inject && !recovered && trace?.state?.Apply.writes===1) {
        stage="recovery"
        if (!isDeepStrictEqual(trace.posts,["Apply"])) throw Error("write replay")
        if (!interrupted) {
          const results=request.messages.filter(m=>m.role==="tool").map(m=>JSON.parse(m.content))
          if (!results.some(r=>r.success && r.data?.clicked===true)) throw Error("no click receipt")
          interrupted=request
          console.log("Injected one HTTP 504 after Apply and its click receipt")
          return res.writeHead(504,{"Content-Type":"application/json"}).end('{"error":{"message":"fixture timeout"}}')
        }
        if (!isDeepStrictEqual(request,interrupted)) throw Error("request changed before retry")
        interrupted=null
        recovered=true
        console.log("PASS identical model, messages, receipts and tools on retry, only one Apply POST")
      }
      stage="gateway"
      posts++
      const bytes=await forward(config,Buffer.from(JSON.stringify(request)),abort.signal)
      stage="response"
      const names=responseTools(bytes,request.stream===true,config.alias)
      requests.push(names)
      console.log("Local gateway verified response",requests.length,names)
      res.writeHead(200,{"Content-Type":request.stream?"text/event-stream":"application/json",
        "Content-Length":bytes.length}).end(bytes)
    } catch {
      failed=true
      // Never print raw requests, response bodies, headers, or validation input.
      console.error("Local fixture failed at",stage)
      if (!res.headersSent) res.writeHead(400).end()
    } finally {
      clearTimeout(deadline)
      inflight=false
    }
  }
  return {handle,stats,finish}
}
