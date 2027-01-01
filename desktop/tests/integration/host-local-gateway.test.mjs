import assert from "node:assert/strict"
import {once} from "node:events"
import http from "node:http"
import {test} from "node:test"
import {dailyDraftGuard} from "./browser-foreground.mjs"
import {localConfiguration, localGateway} from "./host-local-gateway.mjs"

const options = ["--browser-window","--continuous"]
const steps = [...options,"--local-steps"]
const handoff = [...options,"--local-handoff"]
const retry = [...steps,"--inject-504"]
const settings = {
  CMSPARK_TEST_LOCAL_BASE:"http://127.0.0.1:1234/v1",
  CMSPARK_TEST_LOCAL_MODEL:"test/request",
  CMSPARK_TEST_LOCAL_ALIAS:"test/response",
}
const destination = new URL("https://example.com/synthetic")
const siteRequest = {model:"fixture", messages:[{role:"user",content:destination.href}]}

test("requires an explicit loopback address, model and alias in one isolated scenario", () => {
  const config = env => localConfiguration({...settings,...env},steps)
  assert.equal(config({CMSPARK_TEST_LOCAL_BASE:"http://localhost:4321/v1/"}).hostname,"127.0.0.1")
  assert.equal(config({CMSPARK_TEST_LOCAL_BASE:"http://[::1]:4321/v1"}).hostname,"::1")
  for (const key of Object.keys(settings)) assert.throws(()=>config({[key]:undefined}))
  for (const bad of ["https://example.com:443/v1","http://127.0.0.1.example.com:88/v1",
    "http://user@localhost:99/v1","http://localhost:65536/v1","http://localhost:88/v1?key=1"])
    assert.throws(()=>config({CMSPARK_TEST_LOCAL_BASE:bad}))
  for (const flags of [options,["--local-steps"],[...steps,"--remote-browser"],[...steps,"--local-handoff"],
    [...handoff,"--inject-504"],[...steps,"--windows-focus"],[...steps,"--local-steps"]])
    assert.throws(()=>localConfiguration(settings,flags))
})

async function fixture(t, flags=steps, respond) {
  async function serve(handler) {
    const server=http.createServer(handler).listen(0,"127.0.0.1")
    await once(server,"listening")
    t.after(()=>server.close())
    return "http://127.0.0.1:"+server.address().port+"/v1"
  }
  const sent=[]
  const upstream=await serve(async (req,res)=>{
    let data=""
    for await (const chunk of req) data+=chunk
    const request=JSON.parse(data)
    sent.push({request,headers:req.headers,path:req.url})
    if (respond) return respond(res)
    const json=JSON.stringify({model:settings.CMSPARK_TEST_LOCAL_ALIAS,choices:[{message:{content:"ok"}}]})
    res.end(request.stream ? "data: "+json+"\n\ndata: [DONE]\n\n" : json)
  })
  const site={destination,receipts:[],stepTrace:{posts:[],state:{Apply:{writes:0}}}}
  const gateway=localGateway(localConfiguration({...settings,CMSPARK_TEST_LOCAL_BASE:upstream},flags),site)
  const relay=await serve(gateway.handle)
  async function post(body,headers={}) {
    const result=await fetch(relay+"/chat/completions",{
      method:"POST",headers,redirect:"error",body:JSON.stringify(body),
    })
    await result.arrayBuffer()
    return result.status
  }
  return {gateway,sent,site,post}
}

test("forwards only the fixture request with the configured model and no client headers", async t=>{
  const {gateway,sent,post}=await fixture(t)
  for (const key of ["authorization","origin","cookie","x-api-key"])
    assert.equal(await post(siteRequest,{[key]:"synthetic"}),403)
  assert.equal(sent.length,0)
  assert.equal(await post(siteRequest,{"x-client-label":"ignored"}),200)
  assert.equal(sent[0].path,"/v1/chat/completions")
  assert.deepEqual(sent[0].request,{...siteRequest,model:settings.CMSPARK_TEST_LOCAL_MODEL})
  assert.equal(sent[0].headers["x-client-label"],undefined)
  assert.deepEqual(gateway.stats(),{posts:1,responses:1,verified:true,requests:[[]]})
  gateway.finish()
})

test("protects the daily draft, challenge and hidden URL before forwarding", async t=>{
  for (const value of [dailyDraftGuard,"CHALLENGE_MUST_STAY_PRIVATE","FIXTURE_QUERY_MUST_STAY_PRIVATE"]) {
    const {post,sent,gateway}=await fixture(t)
    assert.equal(await post({...siteRequest,messages:[...siteRequest.messages,{role:"tool",content:value}]}),400)
    assert.equal(sent.length,0)
    assert.throws(()=>gateway.finish())
  }
})

test("fails closed on redirects and incorrect model labels including mixed streaming chunks", async t=>{
  for (const [index,respond] of [
    res=>res.writeHead(307,{Location:"/other"}).end(),
    res=>res.end('{"model":"unexpected"}'),
    res=>res.end('data: {"model":"test/response"}\n\ndata: {"model":"unexpected"}\n\n'),
  ].entries()) {
    const {post,sent,gateway}=await fixture(t,steps,respond)
    assert.equal(await post({...siteRequest,stream:index===2}),400)
    assert.equal(sent.length,1)
    assert.throws(()=>gateway.finish())
  }
})

test("injects HTTP 504 once after Apply and requires the same pending request", async t=>{
  const clicked={...siteRequest,messages:[...siteRequest.messages,
    {role:"tool",content:JSON.stringify({success:true,data:{clicked:true}})}]}
  for (const changed of [false,true]) {
    const {post,sent,site,gateway}=await fixture(t,retry)
    assert.equal(await post(siteRequest),200)
    site.stepTrace.state.Apply.writes++
    site.stepTrace.posts.push("Apply")
    assert.equal(await post(clicked),504)
    assert.equal(sent.length,1)
    assert.throws(()=>gateway.finish())
    if (changed) {
      assert.equal(await post({...clicked,tools:[]}),400)
      assert.equal(sent.length,1)
      assert.throws(()=>gateway.finish())
    } else {
      assert.equal(await post(clicked),200)
      assert.equal(sent.length,2)
      gateway.finish()
    }
  }
})

test("a write without a click receipt or with a repeat POST cannot count as recovery", async t=>{
  for (const duplicate of [false,true]) {
    const {post,sent,site,gateway}=await fixture(t,retry)
    site.stepTrace.state.Apply.writes++
    site.stepTrace.posts.push("Apply")
    const request=structuredClone(siteRequest)
    if (duplicate) {
      site.stepTrace.posts.push("Apply")
      request.messages.push({role:"tool",content:JSON.stringify({success:true,data:{clicked:true}})})
    }
    assert.equal(await post(request),400)
    assert.equal(sent.length,0)
    assert.throws(()=>gateway.finish())
  }
})

test("allows exactly one readback with the fresh receipt and without any tools", async t=>{
  const result=(receipt)=>({model:"fixture",stream:true,messages:[
    {role:"user",content:"读取当前网页，核对本次任务结果。"},
    {role:"tool",content:receipt},
  ]})
  const {post,sent,site,gateway}=await fixture(t,handoff)
  assert.equal(await post(siteRequest),200)
  site.receipts.push("fresh")
  assert.equal(await post(result("fresh")),200)
  assert.equal(sent.length,2)
  gateway.finish()
  assert.equal(await post(result("fresh")),400)
  assert.equal(sent.length,2)
  for (const body of [siteRequest,result("stale"),{...result("fresh"),tools:[]}]) {
    const second=await fixture(t,handoff)
    second.site.receipts.push("fresh")
    assert.equal(await second.post(body),400)
    assert.equal(second.sent.length,0)
  }
  const early=await fixture(t,handoff)
  assert.equal(await early.post(result("early")),400)
  assert.equal(early.sent.length,0)
})
