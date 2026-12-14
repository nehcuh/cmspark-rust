import assert from "node:assert/strict"

export async function exercisePacks({a,b,calls,pending}){
  const thread_id="pack-thread",pick={thread_id,user_gesture:true,pack_id:"expert-architect"}
  await a.rpc("thread.create",{id:thread_id},"thread.created")
  const catalog=(await a.rpc("pack.list",{},"pack.list")).packs
  assert(catalog.some(p=>p.id==="expert-architect" && !p.apply_blocked))
  assert(catalog.some(p=>p.id==="netsec-port-survey" && p.apply_blocked))
  await a.rpc("pack.apply",{...pick,pack_id:"netsec-port-survey"},"error")
  await a.rpc("pack.apply",{...pick,force_takeover:true},"error")
  await a.rpc("pack.apply",{...pick,user_gesture:false},"error")
  assert.equal((await a.rpc("pack.apply",pick,"pack.applied")).thread.mission_pack_id,pick.pack_id)
  await a.rpc("task_loop.arm",{thread_id,user_gesture:true},"error")
  const ask=async(tag)=>{
    const message="pack-probe-"+tag
    a.send({type:"chat.create",thread_id,message})
    if(tag==="wait"){
      for(let i=0;i<300&&!pending.has(message);i++)await new Promise(r=>setTimeout(r,10))
      assert(pending.has(message))
      assert.equal((await b.rpc("pack.unapply",{thread_id,user_gesture:true},"error")).family,"pack")
      pending.get(message)()
    }
    await a.next("chat.done",thread_id)
    return calls.find(r=>r.messages.at(-1).content===message)
  }
  const initial=await ask("wait")
  assert.equal(initial.messages[0].role,"system")
  assert.match(initial.messages[0].content,/architect-deliverable.md/)
  assert.deepEqual(initial.tools.map(t=>t.function.name).sort(),["get_page_text","list_tabs","screenshot","use_skill"])
  await a.rpc("pack.unapply",{thread_id,user_gesture:true},"pack.unapplied")
  const plain=await ask("plain")
  assert(!plain.messages.some(m=>String(m.content).includes("architect-deliverable.md")))
  assert(plain.tools.some(t=>t.function.name==="click"))
  const doc={type:"pack.save_user",name:"周计划",kind:"expert",user_gesture:true,system_prompt_append:"按交付日期排序",
    tools:{mode:"unchanged",deny:["click"]}}
  async function save(request_id,fields,expected="pack.saved_user"){
    a.send({...doc,...fields,request_id})
    return a.next(expected,null,m=>m.request_id===request_id)
  }
  await save("edit-0",{knowledge_ids:["missing"]},"error")
  await save("edit-1",{trust:{skip_l2:true}},"error")
  const saved=await save("edit-2",{apply_thread_id:thread_id})
  assert.equal(saved.applied,true)
  const pack_id=saved.pack_id
  await save("edit-3",{id:pack_id,system_prompt_append:"按状态排序"})
  assert.equal((await b.rpc("pack.get",{pack_id},"pack.get")).pack.system_prompt_append,"按状态排序")
  const old=await ask("preserved")
  assert.match(old.messages[0].content,/按交付日期排序/)
  assert(!old.tools.some(t=>t.function.name==="click"))
  await a.rpc("pack.apply",{...pick,pack_id},"pack.applied")
  assert.match((await ask("changed")).messages[0].content,/按状态排序/)
  const deleted=await a.rpc("pack.delete_user",{user_gesture:true,pack_id},"pack.deleted_user")
  assert.deepEqual(deleted.restored_threads,[thread_id])
  assert((await ask("restored")).tools.some(t=>t.function.name==="click"))
  console.log("PASS template activation, busy guard, authoritative prompt and tools, editing isolation and detach")
}
