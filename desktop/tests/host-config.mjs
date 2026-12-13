// From repository root after nvm use and installing the project dependencies:
// uv run --no-project --with cmake -- node rust/desktop/tests/host-config.mjs [Rust test executable]
// The real Side Panel listener + reducer and model-center client consume Rust
// replies. Only React mounting and Chrome's IPC/storage APIs are simulated.
import assert from "node:assert/strict"
import { connect, dispatch, emit, load, state } from "./host-config-peer.mjs"

const { prepareSettingsSubmission, compareSettingsRevisions } = load("sidepanel/utils/settings-draft.ts")
const { requestModelCenter } = load("sidepanel/utils/model-center.ts")
const { forwardConfigGet } = load("background/config-get-forward.ts")

const { exchange, close } = connect("config")

function submit(config, id) {
  dispatch({ type: "EDIT_SETTINGS_DRAFT", config })
  const submission = prepareSettingsSubmission(state.settingsDraft, "settings-save:" + id)
  dispatch({ type: "BEGIN_SETTINGS_SAVE", submission })
  assert.equal(state.settingsSave.status, "pending")
  return { type: "config.set", id: submission.id, config_revision: submission.revision, config: submission.patch }
}

try {
  load("sidepanel/hooks/useWebSocket.ts").useWebSocket()
  let read
  const id = "shortcut-config-get:fixture"
  assert.ok(forwardConfigGet({ id }, { send(value) { read = value; return true } }).ok)
  const initial = (await exchange(read)).response
  assert.equal(initial.id, id)
  emit(initial)
  assert.equal(state.configHydratedFromCompanion, true)
  assert.equal(state.companionConfig.base_url, initial.config.llm.base_url)
  assert.equal(state.companionConfig.api_key_set, false)
  assert.equal(state.companionConfig.auto_approve_dangerous, false)
  assert.equal(state.companionConfig.auto_approve_enterprise_tools, false)
  assert.ok(["manual", "manual_with_app_launch"].includes(state.config.native_approval_policy))
  assert.equal(state.config.native_approval_policy, initial.config.native_approval_policy)
  const first = state.configRevision
  const saved = await exchange(submit({ base_url: "http://127.0.0.1:8999/v1", model_name: "local" }, "one"))
  assert.equal(saved.model_changed, true)
  assert.equal(saved.broadcast.id, undefined)
  assert.equal(saved.broadcast.config_applied_revision, undefined)
  emit(saved.broadcast)
  assert.equal(state.settingsSave.status, "pending")
  emit(saved.response)
  assert.equal(state.settingsSave.status, "saved")
  assert.equal(state.companionConfig.model_name, "local")
  assert.equal(compareSettingsRevisions(first, state.configRevision), "newer")

  const pending = submit({ model_name: "mine" }, "two")
  const other = await exchange({ ...pending, id: "settings-save:other", config: { model_name: "theirs" } })
  const conflict = await exchange(pending)
  assert.equal(conflict.broadcast, null)
  emit(conflict.response)
  assert.equal(state.settingsSave.status, "conflict")
  assert.equal(state.settingsDraft.value.model_name, "mine")
  assert.equal(state.companionConfig.model_name, "theirs")
  assert.equal(state.configRevision, other.response.config_revision)
  dispatch({ type: "END_SETTINGS_DRAFT" })

  const denied = await exchange(submit({ api_key: "fixture-secret" }, "three"))
  assert.equal(denied.response.type, "error")
  assert.equal(JSON.stringify(denied).includes("fixture-secret"), false)
  emit(denied.response)
  assert.equal(state.settingsSave.status, "unknown")
  assert.equal(state.settingsDraft.value.api_key, "fixture-secret")
  assert.equal(state.companionConfig.api_key_set, false)
  dispatch({ type: "END_SETTINGS_DRAFT" })

  const font = await exchange({ type: "config.set", id: "settings-save:font", config_revision: state.configRevision,
    config: { summoner: { conversation_font_size: "large" } } })
  emit(font.response)
  assert.equal(state.conversationFontSize, "large")
  assert.equal(font.response.config_applied_revision, state.configRevision)
  const { signal } = new AbortController()
  const catalog = await requestModelCenter(signal)
  const create = { kind: "create", name: "local test", provider: {
    protocol: "openai", base_url: "http://[::1]:8998/v1", model_name: "local-two",
  } }
  const created = await requestModelCenter(signal, { action: create, config_revision: catalog.config_revision })
  assert.equal(created.model_center.profiles[0].has_key, false)
  const bind = { kind: "bind", scope: "chat", profile_id: created.model_center.profiles[0].id }
  await assert.rejects(requestModelCenter(signal, { action: bind, config_revision: catalog.config_revision }), /其他页面/)
  const bound = await requestModelCenter(signal, { action: bind, config_revision: created.config_revision })
  assert.equal(bound.model_center.main_model.profile_name, create.name)
  assert.equal(state.companionConfig.model_name, create.provider.model_name)
  assert.equal(state.configRevision, bound.config_revision)
  console.log("Rust config / Side Panel receipt, conflict, refusal, font and model binding passed")
  assert.equal(state.companionConfig.thread_digest_enabled,false)
  assert.equal(state.companionConfig.file_upload_vision,false)
  const preferences={thread_digest_enabled:true,thread_digest_on_idle_hours:12,
    thread_digest_max_per_day:3,file_upload_max_size:3*1024*1024,file_upload_max_tokens:7500}
  const updates=await exchange(submit(preferences,"preferences"))
  assert.equal(updates.model_changed,false)
  emit(updates.response)
  assert.equal(state.settingsSave.status,"saved")
  for (const [key,value] of Object.entries(preferences)) {
    assert.equal(state.companionConfig[key],value)
    assert.equal(state.config[key],value)
  }
  const rejected=await exchange(submit({file_upload_max_size:100*1024*1024},"oversized"))
  assert.equal(rejected.response.type,"error")
  assert.equal(rejected.broadcast,null)
  assert.equal((await exchange({type:"config.get"})).response.config_revision,state.configRevision)
  console.log("Rust bounded document settings and lazy digest round-trip passed")
} finally {
  await close()
}
