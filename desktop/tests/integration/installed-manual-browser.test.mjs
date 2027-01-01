import assert from "node:assert/strict"
import {test} from "node:test"
import {newManualSite} from "./installed-manual-browser.mjs"

function fixture() {
  const logs = []
  const service = newManualSite((...args) => logs.push(args))
  function request(url, {host="example.com", method="GET", origin="https://example.com"} = {}) {
    const result = {}
    service.serve({url, method, headers:{host,origin}}, {
      writeHead(status,headers) { Object.assign(result,{status,headers}); return this },
      end(body) { result.body=body },
    }, 40101)
    return result
  }
  return {request, logs, report:service.report}
}

test("the manual fixture separates the everyday tab from the test task", () => {
  const {request} = fixture()
  const host = "127.0.0.1:40101"
  const home = request("/",{host})
  assert.equal(home.status,200)
  assert.match(home.body,/type="search"/)
  assert.match(home.body,/本机网关/)
  assert.match(home.body,/每次确认/)
  assert.doesNotMatch(home.body,/<script|<form/)
  assert.equal(request("/cm-apply",{host}).status,404)
  assert.equal(request("/cm-apply/submit",{method:"POST",origin:"https://"+host}).status,403)
  assert.equal(request("/cm-apply",{host:"other.invalid"}).status,404)
})

test("each manual task accepts one write and distinguishes repeat attempts from successful writes", () => {
  const {request, logs, report} = fixture()
  const write = {method:"POST"}
  const receipt = request("/cm-apply/submit",write)
  assert.equal(receipt.status,200)
  assert.match(receipt.body,/^APPLIED_/)
  assert.equal(request("/cm-apply/submit",write).status,409)
  const result = request("/cm-apply")
  assert.ok(result.body.includes(receipt.body))
  assert.ok(!result.body.includes("Apply"))
  report()
  assert.deepEqual(logs.at(-2)[2],{
    attempts:2,writes:1,approved:true,results:1,receipt:receipt.body,
  })
  assert.deepEqual(logs.at(-1)[2],{
    attempts:0,writes:0,approved:false,results:0,receipt:null,
  })
})

test("pending verification masks the receipt even on reload and returns the original result once verified", () => {
  const {request, logs} = fixture()
  const write = {method:"POST"}
  assert.equal(request("/cm-check/verified",write).status,409)
  const submission = request("/cm-check/submit",write)
  assert.equal(submission.status,200)
  assert.equal(submission.body,"")
  const pending = request("/cm-check/result")
  assert.match(pending.body,/one-time-code/)
  assert.match(JSON.parse(pending.body.match(/content\.innerHTML = (.+)/)[1]),/id="captcha-title"/)
  assert.doesNotMatch(pending.body,/VERIFIED_|>Apply</)
  assert.equal(logs.at(-1)[2].receipt,null)
  // Simulate only the fixture's boolean completion event, no actual account
  // or code. The real browser workflow is a separate manual acceptance step.
  assert.equal(request("/cm-check/verified",write).status,204)
  assert.equal(request("/cm-check/verified",write).status,409)
  const result = request("/cm-check/result")
  assert.match(result.body,/VERIFIED_/)
  assert.equal(result.body,request("/cm-check").body)
  assert.equal(request("/cm-check/submit",write).status,409)
  assert.equal(logs.at(-1)[2].writes,1)
})

test("manual Apply can be interrupted, reopened and followed by Archive on the same receipt", () => {
  const {request, logs} = fixture()
  const path="/cm-steps", write={method:"POST"}
  const home = request("/",{host:"127.0.0.1:40101"}).body
  assert.match(home,/先点击 Apply 提交申请，看到申请编号后再点击 Archive/)
  assert.match(home,/仅在已提交、待归档时点击 Archive 一次/)
  const first = request(path)
  const controls = page => [...page.body.matchAll(/<button type="button">(\w+)<\/button>/g)].map(m => m[1])
  assert.deepEqual(controls(first),["Apply"])
  assert.doesNotMatch(first.body,/<input|<form|body:/)
  const applied = request(path+"/Apply",write)
  assert.equal(applied.status,200)
  const receipt = applied.body.match(/CASE_[a-f0-9-]{36}/)?.[0]
  assert.ok(receipt)
  const reopened = request(path)
  assert.match(reopened.body,/已提交，待归档/)
  assert.ok(reopened.body.includes(receipt))
  assert.deepEqual(controls(reopened),["Archive","Apply"])
  assert.deepEqual(logs.at(-1)[2],{
    Apply:{attempts:1,writes:1},Archive:{attempts:0,writes:0},receipt,
  })
  const archived = request(path+"/Archive",write)
  assert.equal(archived.status,200)
  assert.ok(archived.body.includes(receipt))
  const final = request(path)
  assert.match(final.body,/已提交，已归档/)
  assert.ok(final.body.includes(receipt))
  assert.deepEqual(controls(final),[])
  assert.deepEqual(logs.at(-1)[2],{
    Apply:{attempts:1,writes:1},Archive:{attempts:1,writes:1},receipt,
  })
  assert.equal(logs.length,2)
})

test("the site reports premature and duplicate attempts independently of accepted writes", () => {
  const {request, logs} = fixture()
  const path="/cm-steps"
  const post = (name,options={}) => request(path+"/"+name,{method:"POST",...options})
  assert.equal(post("Apply",{origin:"https://other.invalid"}).status,403)
  assert.equal(post("Archive").status,409)
  assert.equal(logs.at(-1)[2].receipt,null)
  const applied = post("Apply")
  const receipt = logs.at(-1)[2].receipt
  assert.ok(applied.body.includes(receipt))
  assert.equal(post("Apply").status,409)
  assert.equal(post("Archive").status,200)
  assert.equal(post("Archive").status,409)
  assert.deepEqual(logs.at(-1)[2],{
    Apply:{attempts:2,writes:1},Archive:{attempts:3,writes:1},receipt,
  })
  const final = request(path)
  assert.ok(final.body.includes(receipt))
  assert.match(final.body,/提交申请　请求 2 次，写入 1 次/)
  assert.match(final.body,/归档申请　请求 3 次，写入 1 次/)
  assert.doesNotMatch(fixture().request(path).body,/CASE_/)
})
