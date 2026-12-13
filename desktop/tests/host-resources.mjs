// From the repository root after nvm use and installing the project dependencies:
// uv run --no-project --with cmake -- node rust/desktop/tests/host-resources.mjs [Rust test executable]
import assert from "node:assert/strict"
import { connect, dispatch, emit, load, state } from "./host-config-peer.mjs"

const { useWebSocket, requestInitialSidePanelData } = load("sidepanel/hooks/useWebSocket.ts")
const { newKnowledgePreviewRequestId } = load("sidepanel/utils/knowledge-preview.ts")
const { close, exchange } = connect("resources")
const send = message => chrome.runtime.sendMessage(message)
try {
  useWebSocket()
  const frames = []
  requestInitialSidePanelData(frame => frames.push(frame), { current: false })
  const initial = frames.filter(f => f.type === "skill.list" || f.type === "knowledge.list")
  assert.equal(initial.length, 2)
  for (const frame of initial) {
    const { response } = await exchange(frame)
    assert.equal(response.type, frame.type)
    emit(response)
  }
  assert.deepEqual(state.skills, [])
  assert.deepEqual(state.knowledgeDocs, [])

  const skill = "---\nname: review\ndescription: 复核文字\ntype: prompt_template\n---\nfixture-skill"
  await send({ type: "skill.import", content: skill })
  assert.equal(state.skills[0].name, "review")
  assert.equal(state.skills[0].builtin, false)
  assert.equal(JSON.stringify(state.skills).includes("fixture-skill"), false)

  const file = { name: "项目.md", content: Buffer.from("项目笔记 💡").toString("base64") }
  const preview = async payload => {
    const id = newKnowledgePreviewRequestId()
    dispatch({ type: "SET_KNOWLEDGE_PREVIEW", pendingId: id, preview: { payload, preview: "正在解析…" } })
    await send({ type: "knowledge.preview", id, ...payload })
    assert.equal(state.knowledgePreviewPendingId, null)
    return state.knowledgePreview
  }
  assert.match((await preview({ file: { ...file, name: "../outside.md" } })).preview, /预览失败/)
  const ready = await preview({ file })
  assert.equal(ready.title, "项目")
  assert.equal(ready.char_count, "项目笔记 💡".length)
  assert.equal(ready.extractPending, undefined)
  assert.deepEqual(ready.payload, { file })
  await send({ type: "knowledge.import", ...ready.payload, title: "当前项目", tags: ["文字"], user_gesture: true })
  assert.equal(state.knowledgeDocs.length, 1)
  const id = state.knowledgeDocs[0].id
  assert.equal(state.knowledgeDocs[0].title, "当前项目")
  assert.equal(state.knowledgeDocs[0].body, undefined)
  assert.equal((await preview({ file })).duplicate_of.id, id)

  await send({ type: "knowledge.get", id })
  assert.equal(state.knowledgeViewer.body, "项目笔记 💡")
  await send({ type: "knowledge.update", id, body: "校阅后的文字", title: "校阅", user_gesture: true })
  assert.equal(state.knowledgeImportStatus.ok, true)
  assert.equal(state.knowledgeDocs[0].title, "校阅")
  await send({ type: "knowledge.get", id })
  assert.equal(state.knowledgeViewer.body, "校阅后的文字")

  const folder = { type: "knowledge.folder_create", path: "文件夹", bucket: "global", user_gesture: true }
  await send(folder)
  assert.equal(state.knowledgeFolders[0].path, "文件夹")
  await send({ type: "knowledge.move", id, folder: "文件夹", user_gesture: true })
  assert.equal(state.knowledgeDocs[0].folder, "文件夹")
  await send({ ...folder, type: "knowledge.folder_delete", mode: "reject_if_docs" })
  assert.equal(state.knowledgeImportStatus.ok, false)

  const downloads = []
  document.createElement = tag => {
    assert.equal(tag, "a")
    return { click() { downloads.push(this.download) } }
  }
  await send({ type: "knowledge.export", id, user_gesture: true })
  await send({ type: "skill.export", skill_name: "review" })
  assert.deepEqual(downloads, [id + ".md", "review.md"])
  await send({ type: "knowledge.delete", id, user_gesture: true })
  await send({ type: "skill.delete", skill_name: "review" })
  assert.deepEqual(state.knowledgeDocs, [])
  assert.deepEqual(state.skills, [])
  console.log("Rust resources / Side Panel startup, preview, import, duplicate, edit, folder, export and deletion passed")
} finally {
  await close()
}
