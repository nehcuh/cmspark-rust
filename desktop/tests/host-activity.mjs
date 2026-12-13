// uv run --no-project --with cmake -- node rust/desktop/tests/host-activity.mjs [Rust test executable]
// Use the real personal-workspace consumer and its private image relay. Only
// Chrome's port transport and the in-memory peer's local OCR are substituted.
import assert from "node:assert/strict"
import { connect, load } from "./host-config-peer.mjs"

const { requestActivity, taskComplete } = load("sidepanel/components/personal-workspace/activity-request.ts")
const { createMiniRelay } = load("background/mini-actions.ts")
const relay = createMiniRelay()
const { close, exchange } = connect("activity")
const id = "a".repeat(32)
const url = "chrome-extension://" + id + "/tabs/workspace.html?view=activity"
const sender = { id, url, frameId: 0 }
chrome.runtime.id = id
chrome.runtime.getURL = path => "chrome-extension://" + id + "/" + path

function event() {
  const listeners = new Set()
  return {
    addListener: fn => listeners.add(fn),
    removeListener: fn => listeners.delete(fn),
    send(value) { for (const fn of [...listeners]) fn(value) },
  }
}

let imports = 0, reads = 0
chrome.runtime.connect = ({ name }) => {
  assert.equal(name, "cmspark-mini-private-request")
  const fromPage = event()
  const fromWorker = event()
  const onDisconnect = event()
  relay.attach({ sender, onMessage: fromPage, onDisconnect, postMessage: fromWorker.send }, message => {
    assert(["activity.import", "activity.source"].includes(message.type))
    assert.match(message.id, /^mini-/)
    if (message.type === "activity.import") imports++
    else reads++
    void exchange(message).then(({ response }) => assert.equal(relay.receive(response), true))
    return true
  })
  return { onMessage: fromWorker, onDisconnect, disconnect: onDisconnect.send, postMessage: fromPage.send }
}

try {
  const snapshot = (await requestActivity("activity.state")).state
  assert.equal(snapshot.runtime.capture_mode, "manual-only")
  assert.equal(snapshot.runtime.supported, false)
  assert.deepEqual(snapshot.sources, [])
  assert.deepEqual((await requestActivity("activity.apps")).apps, [])
  const setup = await requestActivity("activity.configure", {
    expected_revision: snapshot.revision,
    patch: { allowed_apps: [], interval_ms: 30000, retention_days: 3, max_storage_mb: 128,
      ocr_ai_enabled: false, ocr_language: "zh-Hans", extraction_mode: "ocr",
      title_ai_enabled: false, image_ai_enabled: false },
  })
  assert.equal(setup.state.config.retention_days, 3)
  await assert.rejects(requestActivity("activity.configure", {
    expected_revision: setup.state.revision, patch: { ocr_ai_enabled: true },
  }), /未开启/)
  await assert.rejects(requestActivity("activity.scan"), /未开启/)

  const { response: { image_base64 } } = await exchange({ type: "fixture.png" })
  assert.equal(relay.request({ type: "activity.import", image_base64 },
    { ...sender, url: "https://example.invalid/" }, reply => assert.equal(reply.ok, false),
    () => assert.fail("a web sender reached the host")), false)
  await assert.rejects(requestActivity("activity.import", {
    image_base64, expected_model_target: "a".repeat(64), once: true,
  }), /未开启/)
  const fresh = await requestActivity("activity.import", { image_base64 })
  assert.equal(imports, 2)
  assert.equal(fresh.state.sources.length, 1)
  assert.equal(JSON.stringify(fresh.state).includes("本机识别"), false)
  const source_id = fresh.state.sources[0].id
  const { source } = await requestActivity("activity.source", { source_id })
  assert.equal(source.image_data_url, "data:image/png;base64," + image_base64)
  assert.equal(source.ocr_text, "本机识别")
  const created = await requestActivity("todo.create", { source_id, expected_revision: fresh.state.revision,
    task: { title: "核对本机截图", owner: "测试", tracker: "", feedback_to: "", feedback_required: true,
      kind: "own", remind_at: "2030-03-01T09:00:00.000Z" } })
  const task = created.state.todos[0]
  assert.equal(task.reminder.status, "scheduled")
  assert.equal(task.evidence.quote, source.ocr_text)
  const edit = (revision, patch) => requestActivity("todo.update", { todo_id: task.id, expected_revision: revision, patch })
  const handled = (await edit(task.revision, { handling_status: "done" })).state.todos[0]
  assert.equal(taskComplete(handled), false)
  await assert.rejects(edit(task.revision, { title: "旧版本" }), /刷新/)
  const complete = (await edit(handled.revision, { feedback_status: "done" })).state.todos[0]
  assert.equal(taskComplete(complete), true)
  const deleted = (await requestActivity("activity.delete", { source_id })).state
  assert.deepEqual(deleted.sources, [])
  assert.equal(deleted.todos[0].evidence.quote, "")
  assert.equal(deleted.todos[0].title, task.title)
  await assert.rejects(requestActivity("activity.source", { source_id }), /不存在/)
  assert.equal(reads, 2)
  console.log("Rust activity OK: manual PNG, private relay, source, tasks, revisions, cleanup and denied access")
} finally {
  relay.disconnect()
  await close()
}
