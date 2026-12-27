import assert from "node:assert/strict"

export async function testWorkerRead({a,b,parent,calls,delegation,status,run}){
  const prior=await a.rpc("config.get",{},"config.updated")
  const budget=await a.rpc("config.set",{config_revision:prior.config_revision,config:{max_tokens:777}},"config.updated")
  const after=calls.length
  const advice = {reason:"两个独立来源",subtasks:["核对需求","检查测试"]}
  async function suggest(first){
    const message="delegate-"+delegation.size
    delegation.set(message,["fleet_suggest_propose",advice])
    a.send({type:"chat.create",...parent,message})
    if(first){
      const card=await a.next("fleet.suggest",parent.thread_id)
      assert.deepEqual(card.subtasks,advice.subtasks)
    }
    await a.next("chat.done",parent.thread_id)
    assert(!b.queue.some(m=>m.type==="fleet.suggest"))
    assert.equal((await status()).worker_count,0)
    const input=calls.find(v=>v.messages.at(-1).role==="tool" && v.messages.some(m=>m.content===message))
    return JSON.parse(input.messages.at(-1).content).data
  }
  assert.equal((await suggest(true)).authorized,false)
  const dismiss={...parent,user_gesture:true}
  await b.rpc("fleet.suggest.dismiss",dismiss,"error")
  await a.rpc("fleet.suggest.dismiss",{...parent,user_gesture:false},"error")
  await a.rpc("fleet.suggest.dismiss",dismiss,"fleet.suggest.dismissed")
  assert.equal((await suggest(false)).reason,"suppressed")
  console.log("PASS private suggestion, no implicit task, owner-only dismissal and silence")
  const target={thread_id:"receipt-retry"}
  await a.rpc("thread.create",{id:target.thread_id},"thread.created")
  const message="delegate-"+delegation.size
  delegation.set(message,["fleet_suggest_propose",advice])
  a.send({type:"chat.create",...target,message})
  const {proposal_id,version}=await a.next("fleet.suggest",target.thread_id)
  await a.next("chat.done",target.thread_id)
  const requests=calls.length
  const decision={...target,proposal_id,version,request_id:crypto.randomUUID(),user_gesture:true,choice:"accept"}
  const choose=(peer,body=decision,result="fleet.suggest.receipt")=>peer.rpc("fleet.suggest.decide",body,result)
  const snapshot=async peer=>(await peer.rpc("fleet.suggest.status",target,"fleet.suggest.snapshot")).proposal
  await choose(a,{...decision,user_gesture:false},"error")
  await choose(a,{...decision,version:version+1},"error")
  await choose(a,{...decision,...parent},"error")
  assert.equal((await snapshot(a)).status,"pending")
  // Drop the direct response at the consumer. Reconcile over another
  // authenticated connection, then repeat and race opposite choices.
  a.send({type:"fleet.suggest.decide",...decision})
  const recovered=await snapshot(a)
  assert.equal(recovered.status,"accepted")
  assert.equal(recovered.request_id,decision.request_id)
  assert(recovered.plan_id)
  assert.equal((await snapshot(b)).plan_id,recovered.plan_id)
  const clicks=await Promise.all([choose(a),choose(b,{...decision,request_id:crypto.randomUUID(),choice:"dismiss"})])
  for(const receipt of clicks) {
    assert.equal(receipt.status,"accepted")
    assert.equal(receipt.request_id,decision.request_id)
    assert.equal(receipt.plan_id,recovered.plan_id)
  }
  const visible=await a.rpc("board.get",target,"board.get")
  assert.equal(visible.raw_board.intents.length,2)
  assert.equal(visible.raw_board.goal,message)
  assert.equal((await status()).worker_count,0)
  assert.equal(calls.length,requests)
  await a.rpc("board.stop",{...target,expected_revision:visible.stop_revision,user_gesture:true},"board.stopped")
  const closed=await a.rpc("board.get",target,"board.get")
  const advance={...target,run_id:closed.run_id,expected_revision:closed.next_revision,user_gesture:true}
  await a.rpc("board.next",advance,"board.started")
  await a.rpc("board.next",advance,"error")
  await choose(a,decision,"error")
  assert.equal(await snapshot(a),null)
  const empty=await a.rpc("board.get",target,"board.get")
  assert.equal(empty.raw_board,null)
  assert.equal(empty.history.length,1)
  a.send({type:"chat.create",...target,message:"late previous turn"})
  await a.next("chat.error",target.thread_id)
  assert.equal(calls.length,requests)
  console.log("PASS one persisted acceptance across two peers, no unapproved work, stale choice and old send rejected")
  for(const [tool,decision] of [["search_knowledge","allow"],["search_threads","allow"],["search_threads","deny"],["search_knowledge","revoke"],["search_threads","revoked-denial"]]){
    const goal="index-check-"+tool+"-"+decision
    const thread_id="worker-"+goal
    await a.rpc("thread.create",{id:thread_id,alias:"only-metadata-parent"},"thread.created")
    const knowledge=tool==="search_knowledge"
    const started=await run("spawn_worker",{goal,index_read:tool},true,knowledge?"知识库的标题":"其他对话的标题",thread_id)
    const child=started.worker_id
    assert.deepEqual(started.tool_whitelist,[tool])
    const prompt=await a.next("security.confirmation.request",child)
    assert.equal(prompt.tool_name,tool)
    assert.match(prompt.worker_role_label,/本机资料 · 分析助手/)
    assert.equal(prompt.parent_thread_id,thread_id)
    assert(prompt.full_preview.includes(thread_id)&&prompt.full_preview.includes(child))
    const parentBoard=await a.rpc("board.get",{thread_id},"board.get")
    assert.equal(parentBoard.release_key,null)
    const blocked=await a.rpc("board.stop",{thread_id,user_gesture:true,expected_revision:parentBoard.stop_revision || "stale"},"error")
    assert.equal(blocked.error,"BOARD_PENDING")
    const unrelated = await a.rpc("board.get",{thread_id:"personal-board"},"board.get")
    assert.equal(unrelated.writable,true)
    assert.equal((await b.rpc("chat.abort",{thread_id:child},"chat.error")).error,"WORKER_NOT_OWNED")
    const confirm={type:"security.confirmation.response",confirmation_id:prompt.confirmation_id,
      nonce_response:prompt.nonce_challenge,approved:decision!=="deny"&&decision!=="revoked-denial"}
    const returned=()=>calls.find(v=>v.messages[0].content?.endsWith?.("任务："+goal)&&v.messages.at(-1).role==="tool")
    b.send(confirm)
    await b.rpc("thread.list",{},"thread.list")
    assert(!returned())
    if(decision.startsWith("revoke")){
      await a.rpc("thread.update",{thread_id,updates:{tool_whitelist:[]}},"thread.updated")
      a.send(confirm)
      await a.next("chat.aborted",child)
      assert(!returned())
      await a.rpc("thread.update",{thread_id,updates:{tool_whitelist:null}},"thread.updated")
    }else{
      a.send(confirm)
      await a.next("chat.done",child)
      const output=returned().messages.at(-1).content
      if(decision==="deny")assert.equal(JSON.parse(output).error_code,"user_denied")
      else assert.match(output,knowledge?/lookup-note/:/only-metadata/)
      assert.doesNotMatch(output,/body-stays-private|other-private-body/)
      if(!knowledge&&decision==="allow"){
        const hits=JSON.parse(output).data.hits
        assert(hits.some(h=>h.thread_id==="only-metadata"))
        assert(!hits.some(h=>h.thread_id===thread_id))
      }
      await run("collect_handback",{worker_id:child},true,null,thread_id)
    }
    await run("worker_release",{worker_id:child},true,null,thread_id)
    assert.equal((await status()).worker_count,0)
  }
  for(const decision of ["allow","deny","revoke"]){
    const thread_id="planned-index-"+decision
    await a.rpc("thread.create",{id:thread_id},"thread.created")
    const plan=await run("cooperation_plan",{tasks:[{id:"verify",goal:"index-check-search_knowledge-"+decision,
      required_tools:["search_knowledge"],criteria:[{id:"source",description:"核对来源标题"}]}]},true,null,thread_id)
    const selector={plan_id:plan.plan_id,plan_task_id:"verify",plan_task_attempt:1}
    assert.deepEqual(plan.tasks[0].required_tools,["search_knowledge"])
    const spoof="delegate-"+delegation.size
    delegation.set(spoof,["spawn_worker",{...selector,index_read:"search_threads"}])
    const beforeSpoof=calls.length
    a.send({type:"chat.create",thread_id,message:spoof})
    await a.next("chat.done",thread_id)
    const spoofToolCall=calls.slice(beforeSpoof).find(v=>v.messages.at(-1).role==="tool")
    assert(spoofToolCall,"expected recoverable tool error receipt for spoofed index_read")
    assert.equal(JSON.parse(spoofToolCall.messages.at(-1).content).success,false)
    assert.equal((await status()).worker_count,0)
    assert(!a.queue.some(m=>m.type==="security.confirmation.request"&&m.thread_id===thread_id))
    const before=calls.length
    const launched=await run("spawn_worker",selector,true,"知识库的标题",thread_id)
    const child=launched.worker_id
    assert.deepEqual(launched.tool_whitelist,["search_knowledge"])
    const prompt=await a.next("security.confirmation.request",child)
    assert.equal(prompt.tool_name,"search_knowledge")
    assert.equal(prompt.parent_thread_id,thread_id)
    if(decision==="revoke")await a.rpc("thread.update",{thread_id,updates:{tool_whitelist:[]}},"thread.updated")
    a.send({type:"security.confirmation.response",confirmation_id:prompt.confirmation_id,
      nonce_response:prompt.nonce_challenge,approved:decision!=="deny"})
    await a.next(decision==="revoke"?"chat.aborted":"chat.done",child)
    const reply=calls.slice(before).find(v=>v.messages[0].content?.includes?.(plan.plan_id)&&v.messages.at(-1).role==="tool")
    if(decision==="revoke"){
      assert(!reply)
      await a.rpc("thread.update",{thread_id,updates:{tool_whitelist:null}},"thread.updated")
    }else{
      const data=reply.messages.at(-1).content
      if(decision==="allow")assert.match(data,/lookup-note/)
      else assert.equal(JSON.parse(data).error_code,"user_denied")
      assert.doesNotMatch(data,/body-stays-private/)
      const result=await run("collect_handback",{worker_id:child},true,null,thread_id)
      assert.equal(result.task_result.plan_id,plan.plan_id)
      assert(result.task_result.source.version)
    }
    await run("worker_release",{worker_id:child},true,null,thread_id)
    const board=await a.rpc("board.get",{thread_id},"board.get")
    assert.equal(board.open_intent_count,1)
    assert.equal((await a.rpc("board.stop",{thread_id,user_gesture:true,expected_revision:board.stop_revision},"board.stopped")).raw_board.status,"abandoned")
  }
  console.log("PASS planned index reads enforce immutable scope, per-query consent, denial and revocation")
  for (const decision of ["allow","deny","revoke"]){
    const thread_id="page-worker-"+decision
    await a.rpc("thread.create",{id:thread_id},"thread.created")
    const plan=await run("cooperation_plan",{tasks:[{id:"read",goal:"approved-article-read",
      required_tools:["get_page_text"],criteria:[{id:"source",description:"核实公开页面"}]}]},true,null,thread_id)
    const selector={plan_id:plan.plan_id,plan_task_id:"read",plan_task_attempt:1}
    const started=await run("spawn_worker",selector,true,"查看 Chrome 的标签列表",thread_id)
    const child=started.worker_id
    assert.deepEqual(started.tool_whitelist,["list_tabs","get_page_text"])
    const nav="e".repeat(64)
    const before=calls.length
    for(const tool of ["list_tabs","get_page_text"]){
      const p=await a.next("security.confirmation.request",child)
      assert.equal(p.tool_name,tool)
      assert.equal(p.parent_thread_id,thread_id)
      assert(p.worker_role_label.includes("网页阅读"))
      const accept={type:"security.confirmation.response",confirmation_id:p.confirmation_id,nonce_response:p.nonce_challenge,
        approved:tool==="list_tabs"||decision!=="deny"}
      b.send(accept)
      await b.rpc("thread.list",{},"thread.list")
      assert(!a.queue.some(v=>v.type==="tool.execute"))
      if(tool==="get_page_text"&&decision==="revoke"){
        await a.rpc("thread.update",{thread_id,updates:{tool_whitelist:[]}},"thread.updated")
      }
      a.send(accept)
      if(tool==="get_page_text"&&decision!=="allow")break
      const exec=await a.next("tool.execute")
      assert.equal(exec.tool_name,tool)
      const data=tool==="list_tabs"?[{id:9,url:"https://example.test/page",navigation_key:nav,title:"验证文档"}]:
        {text:"approved-worker-fixture",provenance:{capture_status:"eligible",frame:"top",scope:{kind:"document"},
          target:{tab_id:9,origin:"https://example.test",path:"/page",navigation_key:nav},truncated:false}}
      a.send({type:"tool.result",tool_call_id:exec.tool_call_id,result:{success:true,data}})
    }
    await a.next(decision==="revoke"?"chat.aborted":"chat.done",child)
    assert(!a.queue.some(v=>v.type==="tool.execute"))
    const output=calls.slice(before).filter(v=>v.messages[0].content?.includes?.("approved-article-read"))
    assert.equal(JSON.stringify(output).includes("approved-worker-fixture"),decision==="allow")
    if(decision==="revoke"){
      await a.rpc("thread.update",{thread_id,updates:{tool_whitelist:null}},"thread.updated")
    }else{
      const received=await run("collect_handback",{worker_id:child},true,null,thread_id)
      assert.equal(received.task_result.plan_id,plan.plan_id)
      assert(received.task_result.source.version)
    }
    await run("worker_release",{worker_id:child},true,null,thread_id)
    const board=await a.rpc("board.get",{thread_id},"board.get")
    await a.rpc("board.stop",{thread_id,user_gesture:true,expected_revision:board.stop_revision},"board.stopped")
  }
  console.log("PASS named plan worker requests its own list and separate page read, no extra tools, foreign approval blocked, denial and revocation")
  const restricted="restricted-index"
  await a.rpc("thread.create",{id:restricted},"thread.created")
  await a.rpc("thread.update",{thread_id:restricted,updates:{tool_whitelist:["list_tabs","spawn_worker"]}},"thread.updated")
  const intent="delegate-"+delegation.size
  delegation.set(intent,["spawn_worker",{goal:"no second prompt",index_read:"search_threads"}])
  const beforeRestricted=calls.length
  a.send({type:"chat.create",thread_id:restricted,message:intent})
  await a.next("chat.done",restricted)
  const restrictedToolCall=calls.slice(beforeRestricted).find(v=>v.messages.at(-1).role==="tool")
  assert(restrictedToolCall,"expected recoverable tool error receipt for disallowed index_read")
  assert.equal(JSON.parse(restrictedToolCall.messages.at(-1).content).success,false)
  assert(!a.queue.some(v=>v.type==="security.confirmation.request"&&v.thread_id===restricted))
  assert.equal((await status()).worker_count,0)
  console.log("PASS block premature closure, foreign abort, late denial and disallowed index before consent")
  const turns=calls.slice(after)
  assert(turns.some(v=>v.tools)&&turns.some(v=>v.messages.at(-1).role==="tool"))
  assert(turns.every(v=>v.max_tokens===777))
  await a.rpc("config.set",{config_revision:budget.config_revision,config:{max_tokens:prior.config.llm.max_tokens}},"config.updated")
  console.log("PASS chat output cap passed to parent, approved child, refusal and tool followups")
  console.log("PASS one worker index, per-query consent, metadata only, denial and late approval after revocation")
}
