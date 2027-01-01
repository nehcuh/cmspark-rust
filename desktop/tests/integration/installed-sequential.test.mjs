import assert from "node:assert/strict"
import test from "node:test"
import * as sequential from "./installed-sequential.mjs"

async function scopedMode() {
  process.argv.push("--sequential", "--scoped-proposal")
  try {
    return await import("./installed-sequential.mjs?scoped")
  } finally {
    process.argv.splice(-2)
  }
}
const steps = () => new Map(["paste","ask","manual","status","import-materials","material-b"].map(s=>[s,null]))

test("the scoped pilot only requires pairing, the tool setting and the plan, leaving MA07/08 intact", async () => {
  const original = steps()
  sequential.sequentialSteps(original,{})
  for(const key of ["import-materials","work-a","material-b","work-b","history","archive-rejoin","decline"])
    assert(original.has(key),key)
  assert(!original.has("inspect"))
  const scoped = steps()
  const pilot = await scopedMode()
  pilot.sequentialSteps(scoped,{})
  assert.deepEqual([...scoped.keys()],["paste","ask","manual","status","suggest","accept","inspect"])
})

test("scoped fixture refuses a string-only model schema and an implicit authorization", async () => {
  const { sequentialReply } = await scopedMode()
  const prompt = "请分开核对例会决定与公告期限，再整理分歧，先给方案"
  const messages = [{role:"user",content:prompt}]
  const items = {type:"string"}
  const request = {messages,tools:[{function:{name:"fleet_suggest_propose",parameters:{properties:{subtasks:{items}}}}}]}
  assert.throws(()=>sequentialReply(request,prompt),assert.AssertionError)
  const properties = {handoff_from:{},depends_on:{},tool:{}}
  request.tools[0].function.parameters.properties.subtasks.items = {anyOf:[{type:"object",properties},items]}
  const call = sequentialReply(request,prompt).tool_calls[0].function
  const {subtasks} = JSON.parse(call.arguments)
  assert.deepEqual(subtasks.map(t=>t.tool),["search_knowledge","get_page_text",undefined])
  assert.deepEqual(subtasks[2].depends_on,[1,2])
  assert.deepEqual(subtasks[2].handoff_from,[1,2])
  const receipt = authorized => JSON.stringify({success:true,data:{surfaced:true,authorized}})
  messages.push({role:"tool",content:receipt(true)})
  assert.throws(()=>sequentialReply(request,prompt),assert.AssertionError)
  messages.at(-1).content=receipt(false)
  assert.match(sequentialReply(request,prompt).content,/尚未分派/)
})
