// Called from host-session.mjs with a private SQLite file, the production
// pairing protocol, the extension's real WSClient, and a loopback fixture.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"

export function digestFixture(request, send, res, pending) {
  if(request.messages[0]?.content?.startsWith?.("提取可复用的技能。")){
    assert.equal(request.tools,undefined)
    const input=request.messages.at(-1).content
    assert.doesNotMatch(input,/synthetic-private|untrusted-title|manage-a/)
    assert.match(input,/REDACTED/)
    assert.equal(request.max_tokens,2048)
    const finish=()=>{
      send(JSON.stringify({name:"备份检查",description:"核对归档",body:"核实范围与备份结果。",quote:"请备份"}),"stop")
      res.end("data: [DONE]\n\n")
    }
    if(pending.delete("hold-skill"))pending.set("skill",finish)
    else finish()
    return true
  }
  if(request.messages[0]?.content?.startsWith?.("从用户选择的脱敏对话归纳")){
    assert.equal(request.model,"fixture")
    assert.equal(request.tools,undefined)
    const input=request.messages.at(-1).content
    assert.doesNotMatch(input,/synthetic-private|newer-secret|untrusted-title|older-document|manage-a|manage-b/)
    const rows=JSON.parse(input)
    const evidence=rows.flatMap(row=>row.evidence ?? (row.text.includes("归档复核")?[{index:row.index,quote:"归档复核"}]:[]))
    const drafts=evidence.length?[{name:"归档助手",description:"归档核对",system_prompt_append:"先核对依据，再给出结果。",
      tools:{mode:"allowlist",allow:["click"]},thread_ids:["invented"],evidence:[...evidence,{index:99,quote:"不存在的证据"}]}]:[]
    send(JSON.stringify({drafts}),"stop")
    res.end("data: [DONE]\n\n")
    return true
  }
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
  const aTaints = (await row(a.thread_id)).source_taints
  assert.equal(typeof aTaints, "number")
  assert.equal(title.thread.source_taints, aTaints)
  const batch = await rpc("thread.batch_auto_title",
    { thread_ids:[a.thread_id,b.thread_id], only_empty:true }, "thread.batch_auto_title.completed")
  const bTaints = (await row(b.thread_id)).source_taints
  assert.equal(typeof bTaints, "number")
  assert.deepEqual(batch.updated, [{id:b.thread_id,alias:"备份 [REDACTED]",source_taints:bTaints}])
  const update = await next("thread.updated", undefined, m => m.thread?.id===b.thread_id && m.thread?.alias==="备份 [REDACTED]")
  assert.equal(update.thread.preview, undefined)
  assert.equal(update.thread.source_taints, bTaints)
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

  const pick={...a,user_gesture:true}
  await rpc("pack.distill_expert",pick,"error")
  assert.equal(calls.length,before)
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
  const original=(await rpc("pack.list",{},"pack.list")).packs
  await later.rpc("pack.distill_expert",pick,"error")
  await rpc("pack.distill_expert",{...a,user_gesture:false},"error")
  await rpc("pack.distill_arm",{...pick,model:"private"},"error")
  const queued=await rpc("pack.distill_arm",pick,"pack.distill_armed")
  assert.equal(queued.queue.length,1)
  assert(!JSON.stringify(queued).includes("归档复核"))
  assert.equal(calls.length,before+2)
  const one=await rpc("pack.distill_drain",{user_gesture:true},"pack.distill_preview")
  assert(one.drained && one.used_digest)
  assert.equal(one.remaining,0)
  assert.deepEqual(one.draft.tools.allow,[])
  assert.deepEqual(one.draft.thread_ids,[a.thread_id])
  assert.deepEqual(one.draft.evidence,[{quote:"归档复核",thread_ids:[a.thread_id]}])
  await rpc("pack.distill_drain",{user_gesture:true},"error")
  const fromThread=await rpc("pack.distill_expert",pick,"pack.distill_preview")
  assert.deepEqual(fromThread.draft,one.draft)
  const craft={...a,user_gesture:true,message_count:5}
  const untouched=calls.length
  assert((await later.rpc("skill.craft",craft,"skill.crafted")).error)
  assert((await rpc("skill.craft",{...craft,message_count:1},"skill.crafted")).error)
  assert((await rpc("skill.craft",{...craft,user_gesture:false},"skill.crafted")).error)
  assert.equal(calls.length,untouched)
  const crafted=await rpc("skill.craft",craft,"skill.crafted")
  assert.equal(crafted.skill.name,"备份检查")
  assert.equal(crafted.auto_saved,false)
  assert.equal(crafted.evidence,"请备份")
  assert.equal(crafted.auto_activated,false)
  const scope={...craft,message_count:0}
  const reviewed=await rpc("skill.craft",{...scope,count_only:true},"skill.craft_count")
  assert.equal(reviewed.excerpts,2)
  assert.equal(reviewed.estimated_calls,1)
  assert.equal(reviewed.duplicate,false)
  pending.set("hold-skill",true)
  send({type:"skill.craft",...scope,id:"cancel-skill",count_id:reviewed.count_id})
  for(let i=0;i<200 && !pending.has("skill");i++)await delay(10)
  assert(pending.has("skill"))
  const cancel={user_gesture:true,target_id:"cancel-skill"}
  await later.rpc("pack.distill_cancel",cancel,"error")
  await rpc("pack.distill_cancel",{...cancel,target_id:"wrong"},"error")
  await rpc("pack.distill_cancel",cancel,"pack.distill_cancelled")
  pending.get("skill")()
  const stopped=await next("skill.crafted",a.thread_id,m=>m.id==="cancel-skill")
  assert(stopped.error && !stopped.skill)
  const unchanged=await rpc("skill.craft",{...scope,count_only:true},"skill.craft_count")
  assert.equal(unchanged.duplicate,false)
  const skill=await rpc("skill.craft",{...scope,count_id:unchanged.count_id},"skill.crafted")
  assert.equal(skill.evidence,"请备份")
  const prior=await rpc("skill.craft",{...scope,count_only:true},"skill.craft_count")
  assert(prior.duplicate)
  const beforeRepeat=calls.length
  assert((await rpc("skill.craft",{...scope,count_id:prior.count_id},"skill.crafted")).error)
  assert.equal(calls.length,beforeRepeat)
  const finalCheck=await rpc("skill.craft",{...scope,count_only:true},"skill.craft_count")
  assert.equal((await rpc("skill.craft",{...scope,count_id:finalCheck.count_id,repeat:true},"skill.crafted")).evidence,"请备份")
  console.log("PASS skill excerpts, explicit review and desktop consent, owner-only cancellation, scoped duplicate receipts, preview only")
  const total=calls.length
  const all={type:"pack.distill_all_scan",user_gesture:true}
  await rpc(all.type,all,"error")
  const count=await rpc(all.type,{...all,count_only:true},"pack.distill_all_count")
  assert(count.eligible>=2 && count.with_digest>=2)
  assert.equal(calls.length,total)
  assert(count.items.length<=15 && count.items.every(item=>!item.text && !item.thread_id))
  const select={user_gesture:true,count_id:count.count_id,page:0,omit:[0]}
  await later.rpc("pack.distill_page",select,"error")
  await rpc("pack.distill_page",{...select,omit:[0,0]},"error")
  await rpc("pack.distill_page",{...select,page:count.pages},"error")
  const reduced=await rpc("pack.distill_page",select,"pack.distill_all_count")
  assert.equal(reduced.selected,count.eligible-1)
  await rpc("pack.distill_page",select,"error")
  const restored=await rpc("pack.distill_page",{...select,count_id:reduced.count_id,omit:[]},"pack.distill_all_count")
  assert.equal(restored.selected,count.eligible)
  assert.equal(calls.length,total)
  send({...all,id:"all-live",count_id:restored.count_id})
  const progress=await next("pack.distill_all_progress",undefined,m=>m.id==="all-live")
  const combined=await next("pack.distill_all_result",undefined,m=>m.id==="all-live")
  assert.equal(combined.llm_calls,progress.total_batches)
  assert.equal(combined.llm_calls,restored.estimated_calls)
  const repeated=await rpc(all.type,{...all,count_only:true},"pack.distill_all_count")
  assert.equal(repeated.duplicate,true)
  const noRepeat=calls.length
  await rpc(all.type,{...all,count_id:repeated.count_id},"error")
  assert.equal(calls.length,noRepeat)
  assert.equal(combined.scanned,count.eligible)
  assert.deepEqual([...combined.drafts[0].thread_ids].sort(),["manage-a","manage-b"])
  assert.deepEqual((await rpc("pack.list",{},"pack.list")).packs,original)
  await rpc("pack.distill_arm",pick,"pack.distill_armed")
  await rpc(all.type,{...all,count_only:true},"pack.distill_all_count")
  const recommend=await rpc("pack.suggest_config",{user_gesture:true,mode:"generate",brief:"整理记录"},"pack.suggest_config")
  assert.match(recommend.suggestion.system_prompt_append,/整理记录/)
  assert.equal(recommend.suggestion.source,"heuristic")
  console.log("PASS reviewed local expert extraction, queue, provenance, batched merge and no automatic save")
  send({type:"chat.create",...a,message:"pause-digest password=newer-secret"})
  await next("chat.done",a.thread_id)
  const invalidation = await next("thread.updated", undefined, m => m.thread?.id === a.thread_id && m.thread?.digest === null && m.thread?.message_count === 4)
  assert.equal((await row(a.thread_id)).digest, null)
  const beforeChanged=calls.length
  await rpc("pack.distill_drain",{user_gesture:true},"error")
  await rpc(all.type,all,"error")
  assert.equal(calls.length,beforeChanged)
  assert.equal((await rpc("pack.distill_disarm",{user_gesture:true},"pack.distill_armed")).armed,false)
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
