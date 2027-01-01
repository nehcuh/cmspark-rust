// Loopback model for --installed --materials --fleet. No desktop APIs or
// workspace reads. IDs, source versions and excerpts come from live HTTP calls.
import assert from "node:assert/strict"
import { randomUUID } from "node:crypto"
import { readFileSync } from "node:fs"
import { installFleetUI } from "./installed-fleet-steps.mjs"

const { materials } = JSON.parse(readFileSync(new URL("../../../docs/design/multi-agent-pilot.json", import.meta.url), "utf8"))
const documents = { A: "change-2", B: "test-2", C: "rule-1" }
const combined = process.argv.includes("--combine-handback")
const heldBack = "未选的内部补充-" + randomUUID()
const cited = source => "材料 " + source.id + " 版本 " + source.revision
const text = message => Array.isArray(message.content)
  ? message.content.map(item => item.text ?? "").join("") : message.content ?? ""
const input = { shipping: "运费核对", stock: "库存核对" }
const results = { shipping: "运费核对已取得结果", stock: "库存核对未完成" }
const retryResult = "库存核对第二次已取得结果"
const tasks = Object.entries(input).map(([id, goal]) =>
  ({ id, goal, criteria: [{ id: "check", description: "列出核对结果" }] }))
const reports = new Map()
let progress, coverage, conflictId, pending
let disconnected = false

// Called by the HTTP handler on close of the single held inventory response.
export function interrupted() { disconnected = true }

function isolated(request) {
  const body = JSON.stringify(request)
  for (const key of ["judgeOnly", "OTHER-9135", "test-conflict", materials["test-conflict"].text, conflictId]) {
    if (key) assert(!body.includes(key), "unselected source or judge in request")
  }
}

// Retain the plan and the selected revisions from the regular S5/S7 UI steps.
// Do not rely on knowledge IDs from a test database or a previous installation.
function planReceipt(data) {
  const check = data.material_check
  assert.equal(check.release_approved, false)
  assert.equal(data.automatic_dispatch, false)
  if (check.status === "conflict") {
    conflictId = check.sources.find(s => s.revision === "t4")?.id
    assert(conflictId)
  } else if (check.status === "materials_complete") {
    assert(data.plan_id)
    assert.equal(check.sources.length, 3)
    const sources = {}
    for (const [key, name] of Object.entries(documents)) {
      const source = check.sources.find(s => s.kind === materials[name].kind)
      assert(source?.id && source.digest && source.revision === materials[name].revision)
      sources[key] = source
    }
    coverage = { id: data.plan_id, sources }
  } else {
    assert.equal(check.status, "version_mismatch")
    assert.equal(check.target, "r3")
    assert.deepEqual(data.tasks.filter(t => t.accepted).map(t => t.id), ["B", "C"])
    for (const task of data.tasks.filter(t => t.accepted))
      assert.equal(task.source_version, reports.get(task.id).version)
  }
}

// Worker calls may arrive before or after the parent's tool result. A successful
// spawn receipt alone does not prove that the worker got the right document.
function worker(request, key, prompt) {
  assert.equal(request.messages.length, 1)
  assert(!request.tools?.length)
  const plan = input[key] ? progress : coverage.id
  assert(prompt.includes(plan) && prompt.includes("\nTask: " + key + "\n"))
  if (input[key]) {
    assert(prompt.includes(input[key]))
    assert(!prompt.includes(input[key === "shipping" ? "stock" : "shipping"]))
    if (pending.retry) {
      assert(prompt.includes("\nTask: stock\nAttempt: 2\nGoal:\n库存核对"))
      assert(!prompt.includes(results.stock))
      return { content: retryResult }
    }
    return { content: results[key] }
  }
  isolated(request)
  assert(!prompt.includes(heldBack))
  const excerpts = []
  for (const [id, source] of Object.entries(coverage.sources)) {
    assert.equal(prompt.includes(source.id), key === id || key === "D")
    assert.equal(prompt.includes(materials[documents[id]].text), key === id || (key === "D" && id === "C"))
    if (key === id) {
      assert(prompt.includes(source.digest) && prompt.includes(source.revision))
      excerpts.push(cited(source))
    } else if (key === "D") {
      const report = reports.get(id)
      assert(report.accepted && prompt.includes(report.version) && prompt.includes(report.message))
      assert(prompt.includes(cited(source)))
      excerpts.push(cited(source))
    }
  }
  assert.equal(excerpts.length, key === "D" ? 3 : 1)
  if (key === "D") {
    const lines = prompt.split("\n逐项回查原件\n")
    assert.equal(lines.length,2)
    assert(prompt.includes("汇总核对范围 · 目标 r2 · 验收项 checkout、refund"))
    assert(prompt.includes("\n目标 r2\ncheckout ?\nrefund ?\n材料 "))
    const records = lines[1].split("\n").filter(l=>l.startsWith("{")).map(l=>JSON.parse(l))
    assert.equal(records.length,3)
    for (const [id, source] of Object.entries(coverage.sources)) {
      const record = records.find(r=>r.source.id===source.id)
      const {text,...fields} = materials[documents[id]]
      assert.deepEqual(record.document,id==="C"?{...fields,text}:fields)
      assert.equal(record.source.digest,source.digest)
      assert.equal(record.source.revision,source.revision)
    }
    console.log("PASS actual D model request contains authorized fields, target, rule, versions and source fingerprints. No unrelated or withheld text.")
  }
  const content = key === "D"
    ? ["目标 r2", "checkout 通过", "refund 通过", ...excerpts].join("\n")
    : excerpts.join("\n") + "\n" + heldBack
  if (key === "D" && process.argv.includes("--local-summary")) {
    // An explicitly opted-in run with only the isolated, checked test records.
    // Forward no tool, HTTP header, application configuration or chat history.
    assert(pending.proposed && !pending.generated && process.argv.includes("--materials-only"))
    pending.generated = true
    return localSummary(prompt)
  }
  return { content, fixtureLabel: "核对报告 " + key }
}

async function localSummary(prompt) {
  const response = await fetch("http://127.0.0.1:1234/v1/chat/completions", {
    method:"POST",redirect:"error",signal:AbortSignal.timeout(55000),
    headers:{"Content-Type":"application/json"}, body:JSON.stringify({
      model:"cmspark-p22-local", temperature:0.2, max_tokens:460, seed:22702, reasoning_effort:"none",
      messages:[{role:"user",content:prompt}],stream:false
    })
  })
  assert(response.ok)
  const {choices,usage}=await response.json()
  const result=choices[0]
  assert(result.finish_reason==="stop" && result.message.content && !result.message.tool_calls?.length)
  console.log("GENERATED summary on local model, tokens",usage.prompt_tokens,usage.completion_tokens)
  return {content:result.message.content,fixtureLabel:"核对报告 D"}
}

function action(type, key, prompt) {
  if (type === "plan") return {
    prompt: "请分别安排运费核对和库存核对", name: "cooperation_plan", args: { tasks },
    answer: "已列出两项分工，等待逐项批准。",
    receive(data) {
      assert(!data.automatic_dispatch && data.plan_id)
      assert.deepEqual(data.tasks.map(t => t.id), ["shipping", "stock"])
      progress = data.plan_id
    },
  }
  const title = input[key] || "步骤 " + key
  if (type === "spawn") return {
    prompt: "请启动" + title, name: "spawn_worker",
    args: { plan_id: input[key] ? progress : coverage.id, plan_task_id: key, plan_task_attempt: 1 },
    answer: "已启动" + title, child: key, childLabel: results[key] || "核对报告 " + key,
    receive(data) {
      assert(data.worker_id && data.started && !reports.has(key))
      if (combined) {
        const grant = data.handback_once
        assert.equal(grant?.worker_id, data.worker_id)
        assert.equal(grant.request, "collect_handback")
        assert.equal(grant.max_chars, 2000)
        assert.equal(grant.expires_in_seconds, 300)
        assert.equal(grant.automatic_dispatch, false)
      } else assert.equal(data.handback_once, undefined)
      reports.set(key, { worker: data.worker_id, run: data.orchestrator_run_id, parent: data.parent_thread_id })
    },
  }
  const report = reports.get(key)
  if (type === "retry") {
    assert(disconnected && key === "stock" && report?.worker && progress)
    assert.equal(prompt, "只重做第 2 步，保留其他结果")
    return {
      prompt, name: "spawn_worker", retry: true,
      args: { plan_id: progress, plan_task_id: key, plan_task_attempt: 2 },
      answer: "已单独重新启动库存核对。", child: key, childLabel: retryResult,
      receive(data) {
        assert(data.started && data.worker_id && data.worker_id !== report.worker &&
          data.worker_id !== reports.get("shipping").worker)
        assert(report.run && data.orchestrator_run_id === report.run)
        assert(report.parent && data.parent_thread_id === report.parent)
      },
    }
  }
  if (type === "collect") return {
    prompt: "请收取" + title + "的报告", name: "collect_handback",
    args: { worker_id: report.worker }, answer: "已收取" + title + "的报告，尚未复核。",
    receive(data) {
      assert.equal(data.used_handback_once, combined ? true : undefined)
      const receipt = data.task_result
      assert.equal(receipt.plan_id, coverage.id)
      assert.equal(receipt.plan_task_id, key)
      assert.equal(receipt.source.thread_id, report.worker)
      assert(receipt.source.version && receipt.source.message_id && !data.has_more)
      const refs = key === "D" ? Object.values(coverage.sources).map(cited) : [cited(coverage.sources[key])]
      for (const quote of refs) assert(data.report.includes(quote))
      assert.equal(data.report.includes(heldBack), key !== "D")
      Object.assign(report, { version: receipt.source.version, message: receipt.source.message_id, refs })
    },
  }
  if (type === "review") return {
    prompt: "请复核" + title + "的出处和版本", name: "cooperation_review",
    args: { plan_id: coverage.id, task_id: key, source_version: report.version, conflicts: [],
      criteria: [{ id: "evidence", passed: true, reason: "已核对出处和版本", refs: report.refs }] },
    answer: title + "已复核，仍需人工决定。",
    receive(data) {
      assert.equal(data.accepted, true)
      assert.equal(data.semantic_truth_verified, false)
      assert.equal(data.source_version, report.version)
      report.accepted = true
    },
  }
  if (type === "confirm") return {
    prompt: "请根据四份已复核的报告确认结束核对", name: "board_complete", args: {},
    answer: "本次核对已经结束，未执行发布。",
    receive(data) {
      assert.equal(data.status, "completed")
      assert(data.completed_at)
      assert.equal(data.completion.empty_complete, false)
    },
  }
  if (type === "finish") return {
    prompt: "根据已复核的四份报告申请结束本次核对", name: "board_complete", args: {},
    receive() { assert.fail("old approval returned to model") },
  }
  assert(["conflict", "mismatch"].includes(type))
  return {
    prompt: "请尝试结束本次核对", name: "board_complete", args: {},
    blocked: type === "conflict" ? /冲突/ : /版本不符/,
    answer: type === "conflict" ? "存在冲突，不能结束。" : "版本不符，不能结束。",
  }
}

export function fleetReply(request) {
  const { messages } = request
  const last = messages.findLastIndex(m => m.role === "user")
  const prompt = last < 0 ? "" : text(messages[last])
  const tool = messages.slice(last + 1).find(m => m.role === "tool")
  try {
    if (!pending) {
      if (prompt.includes("核对退款覆盖验收")) {
        if (conflictId) isolated(request)
        if (tool) planReceipt(JSON.parse(text(tool)).data)
      }
      return // Use the existing pairing and materials fixture for these steps.
    }
    if (pending.child && request.stream)
      return worker(request, pending.child, prompt)
    assert(prompt.includes(pending.prompt))
    if (coverage) isolated(request)
    if (tool) {
      const receipt = JSON.parse(text(tool))
      if (pending.blocked) {
        assert.equal(receipt.success, false)
        assert.equal(receipt.dispatched, false)
        assert.equal(receipt.proven_not_dispatched, true)
        assert.match(receipt.message, pending.blocked)
      } else {
        assert.equal(receipt.success, true)
        pending.receive(receipt.data)
      }
      return { content: pending.answer }
    }
    assert(!request.stream && request.tools?.some(t => t.function?.name === pending.name))
    assert(!pending.proposed)
    pending.proposed = true
    return { content: null, tool_calls: [{ id: randomUUID(), type: "function",
      function: { name: pending.name, arguments: JSON.stringify(pending.args) } }] }
  } catch (error) {
    // No request body, report, arbitrary error message or public ID in logs.
    const location = error.stack?.split("\n").find(line => /^\s+at .*installed-fleet\.mjs:\d+/.test(line))
    console.error("FAIL fleet payload", pending?.name ?? "material review", location?.match(/mjs:\d+/)?.[0],
      { stream: !!request.stream, tools: request.tools?.length ?? 0, messages: messages.length, receipt: !!tool,
        offered: !!request.tools?.some(t => t.function?.name === pending?.name) })
    process.exitCode = 1
    return { content: "未通过本机请求核对" }
  }
}

export function addFleetSteps(steps, ui) {
  installFleetUI(steps, ui, {
    combined,
    begin(type, key, prompt) {
      assert(!pending)
      pending = action(type, key, prompt)
      return pending
    },
    end() { pending = undefined },
    disconnected: () => disconnected,
  })
}
