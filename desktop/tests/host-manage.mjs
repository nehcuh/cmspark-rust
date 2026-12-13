// Called from host-session.mjs with a private SQLite file, the production
// pairing protocol, the extension's real WSClient, and a loopback fixture.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"

export function digestFixture(request, send, res, pending) {
  if (!request.messages[0]?.content?.startsWith?.("为对话建立检索索引")) return false
  assert.equal(request.model, "fixture")
  assert.equal(request.tools, undefined)
  assert.equal(request.messages.length, 2)
  const text = request.messages.at(-1).content
  const excerpts = JSON.parse(text)
  assert.ok(excerpts.length <= 8 && excerpts.every(s => s.text.length <= 400))
  assert.doesNotMatch(text, /synthetic-private|newer-secret|untrusted-title|older-document/)
  assert.match(text, /REDACTED/)
  const finish = () => {
    send(JSON.stringify({ tldr: "归档复核 password=hidden-response",
      tags: ["#RUST", "rust", "示例", "Token", "secret"], bullets: ["重点一", "重点二"] }), "stop")
    res.end("data: [DONE]\n\n")
  }
  if (text.includes("pause-digest")) pending.set("digest", finish)
  else finish()
  return true
}

export async function exerciseManagement({ client, command, calls, pending, connect }) {
  const { send, rpc, next } = client
  const a = { thread_id: "manage-a" }, b = { thread_id: "manage-b" }
  const digest = data => rpc("thread.extract_digest", data, "thread.extract_digest.completed")
  const row = async id => (await rpc("thread.list", {}, "thread.list")).threads.find(t => t.id === id)
  for (const id of [a.thread_id,b.thread_id,"manage-empty","manage-held"]) {
    await rpc("thread.create", { id }, "thread.created")
  }
  for (const item of [a, b]) {
    send({type:"chat.create", ...item, message:"请备份 password=synthetic-private"})
    await next("chat.done", item.thread_id)
  }
  await rpc("thread.update", {...a,updates:{alias:"untrusted-title",user_tags:["Rust","设计"]}}, "thread.updated")
  await rpc("thread.update", {...b,updates:{alias:"",user_tags:["Rust","设计"]}}, "thread.updated")
  const before = calls.length
  const title = await rpc("thread.generate_title", a, "thread.title_generated")
  assert.equal(title.thread.alias, "备份 [REDACTED]")
  assert.equal(title.mode, "rules")
  const batch = await rpc("thread.batch_auto_title",
    { thread_ids:[a.thread_id,b.thread_id], only_empty:true }, "thread.batch_auto_title.completed")
  assert.deepEqual(batch.updated, [{id:b.thread_id,alias:"备份 [REDACTED]"}])
  const update = await next("thread.updated", undefined, m => m.thread?.id===b.thread_id && m.thread?.alias==="备份 [REDACTED]")
  assert.equal(update.thread.preview, undefined)
  const scan = await rpc("thread.suggest_cleanup", {except_thread_id:"manage-held"}, "thread.cleanup_suggestions")
  assert(scan.suggestions.some(x=>x.thread_id==="manage-empty" && x.reason==="empty" && x.precheck))
  assert(!scan.suggestions.some(x=>x.thread_id==="manage-held"))
  await rpc("thread.cleanup_empty", {thread_ids:["manage-empty"]}, "error")
  assert(await row("manage-empty"))
  const cleaned = await rpc("thread.cleanup_empty", {except_thread_id:"manage-held"}, "thread.cleanup_empty.completed")
  assert(cleaned.deleted_ids.includes("manage-empty") && !cleaned.deleted_ids.includes("manage-held"))
  assert(await row("manage-held"))
  const distill = await rpc("thread.distill_preview", a, "thread.distill_preview")
  assert.match(distill.markdown, /REDACTED/)
  assert.equal(distill.redacted_hits, 2)
  assert.doesNotMatch(distill.markdown, /synthetic-private/)
  const related = await rpc("thread.related", {...a,limit:1}, "thread.related")
  assert.equal(related.related[0].thread_id, b.thread_id)
  assert.equal(related.related[0].signals.co_tag, 3)
  assert.equal(related.related[0].signals.tf, 0)
  assert.equal((await digest(a)).failed[0].id, a.thread_id)
  assert.equal(calls.length, before)

  assert.equal((await command("toggle-digests")).digests, true)
  const later = await connect()
  assert.equal((await later.rpc("thread.extract_digest", a, "thread.extract_digest.completed")).extracted_count, 0)
  await rpc("thread.extract_digest", {...a, model:"side-door"}, "error")
  const complete = await digest({thread_ids:[a.thread_id,b.thread_id,"manage-held"], batch_id:"sample"})
  assert.equal(complete.extracted_count, 2)
  assert.equal(complete.batch_id, "sample")
  assert.equal(complete.failed[0].id, "manage-held")
  const indexed = await next("thread.digest_updated", a.thread_id)
  assert.deepEqual(indexed.digest.tags, ["rust","示例"])
  assert.doesNotMatch(JSON.stringify(indexed), /synthetic-private|hidden-response/)
  assert.equal((await row(a.thread_id)).digest.content_fingerprint,indexed.digest.content_fingerprint)
  const enhanced = await rpc("thread.related", {...a,limit:1}, "thread.related")
  assert.equal(enhanced.related[0].thread_id, b.thread_id)
  assert(Math.abs(enhanced.related[0].signals.tf - 1.5) < 1e-9)
  const hits = await rpc("thread.search",{query:"归档复核"}, "thread.search_result")
  assert(hits.threads.some(t=>t.id===a.thread_id))
  assert.equal((await digest(a)).extracted_count,1)
  assert.equal(calls.length,before+2)

  send({type:"chat.create",...a,message:"pause-digest password=newer-secret"})
  await next("chat.done",a.thread_id)
  const invalidation = await next("thread.updated", undefined, m => m.thread?.id === a.thread_id && m.thread?.digest === null && m.thread?.message_count === 4)
  assert.equal((await row(a.thread_id)).digest, null)
  const waiting = digest({...a,force:true})
  for(let i=0;i<200 && !pending.has("digest");i++) await delay(10)
  assert(pending.has("digest"))
  assert.equal((await command("toggle-digests")).digests,false)
  pending.get("digest")()
  assert.equal((await waiting).extracted_count,0)
  assert.equal((await row(a.thread_id)).digest, null)
  assert.equal((await digest(a)).extracted_count,0)

  assert.equal((await command("toggle-digests")).digests, true)
  const settings = await rpc("config.get", {}, "config.updated")
  await rpc("config.set", { config_revision: settings.config_revision, config: { model_name:"other-fixture" } }, "config.updated")
  assert.equal((await command("status")).digests, false)
  assert.equal((await digest(b)).extracted_count, 0)

  // Drive the actual side-panel reducer and custom events with the live replies.
  const previous = globalThis.chrome
  const peer = await import("./host-config-peer.mjs")
  try {
    globalThis.window = new EventTarget()
    const observed = {}
    for (const name of ["cleanup_suggestions", "thread_related", "extract_digest_completed"]) {
      window.addEventListener("cmspark:"+name, evt => { observed[name] = evt.detail })
    }
    chrome.runtime.sendMessage = async m => assert(["getStatus","thread.list"].includes(m.type))
    peer.load("sidepanel/hooks/useWebSocket.ts").useWebSocket()
    for (const frame of [title,batch,update,scan,cleaned,distill,related,indexed,complete]) peer.emit(frame)
    const current = peer.state.threads.find(t=>t.id===a.thread_id)
    assert.equal(current.alias,title.thread.alias)
    assert.deepEqual(current.digest.tags,indexed.digest.tags)
    peer.emit(invalidation)
    assert.equal(peer.state.threads.find(t=>t.id===a.thread_id).digest, null)
    assert.equal(peer.state.knowledgePreview.payload.content,distill.markdown)
    assert.equal(observed.cleanup_suggestions.count,scan.count)
    assert.deepEqual(observed.thread_related.related,related.related)
    assert.equal(observed.extract_digest_completed.extracted_count,2)
  } finally {
    peer.disposePanel()
    globalThis.chrome=previous
  }
  console.log("PASS native thread cleanup, local titles, relatedness, redaction, scoped digest opt-in, cache, revocation and panel reducer")
}
