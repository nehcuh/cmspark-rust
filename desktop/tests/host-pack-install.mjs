import assert from "node:assert/strict"
import {readFileSync} from "node:fs"
import {join} from "node:path"
import {setTimeout as delay} from "node:timers/promises"

// The original fixture is intentionally privileged. Its text may be reused,
// but no trusted settings, modules, old links, or tools may survive.
export async function exercisePackInstall(panel, command, calls) {
  async function click(step){
    for(let i=0;i<100;i++) {
      const reply=await command(step)
      if(reply.pending)return reply
      await delay(10)
    }
    throw Error("No native selection or review for "+step)
  }
  const {rpc}=panel
  const before=calls.length
  const pick={selection:"folder",user_gesture:true}
  const pack_id="user-review",thread_id="pack-import-test"
  const find=async()=>(await rpc("pack.list",{},"pack.list")).packs.find(p=>p.id===pack_id)
  const choose="docs-pick-.cmspark-agent/packs/installed/"+pack_id
  await rpc("pack.install",{...pick,dir:"forged"},"error")
  await rpc("pack.install",{...pick,force:true},"error")
  const cancelled=rpc("pack.install",pick,"error")
  const path=join((await click(choose)).path,"pack.yaml")
  const original=readFileSync(path,"utf8")
  await click("docs-answer-取消")
  await cancelled
  assert.equal(await find(),undefined)
  const receipt=rpc("pack.install",pick,"pack.installed")
  await click(choose)
  await click("docs-answer-安装文本模板")
  assert.equal((await receipt).pack_id,pack_id)
  const installed=await find()
  assert.equal(installed.origin,"installed")
  assert.equal(installed.editable,false)
  assert.equal(installed.has_trust,false)
  assert.deepEqual(installed.requires_modules,[])
  const pack=(await rpc("pack.get",{pack_id},"pack.get")).pack
  assert.equal(pack.system_prompt_append,"请逐条核实结论。")
  assert(!JSON.stringify(pack).includes("old-skill"))
  assert.deepEqual(pack.tools,{mode:"allowlist",allow:[],deny:[]})
  const action={pack_id,pack_revision:installed.pack_revision,user_gesture:true}
  await rpc("pack.delete_user",action,"error")
  await rpc("pack.uninstall",{...action,pack_revision:"a".repeat(64)},"error")
  await rpc("thread.create",{id:thread_id},"thread.created")
  const pending=rpc("pack.uninstall",action,"error")
  const applied=await rpc("pack.apply",{...action,thread_id},"pack.applied")
  assert.deepEqual(applied.thread.tool_whitelist,[])
  await click("pack-confirm-remove")
  await pending
  assert.equal((await find()).pack_revision,installed.pack_revision)
  await rpc("pack.uninstall",action,"error")
  await rpc("pack.unapply",{thread_id,user_gesture:true},"pack.unapplied")
  const removal=rpc("pack.uninstall",action,"pack.uninstalled")
  await click("pack-confirm-remove")
  assert.deepEqual((await removal).restored_threads,[])
  assert.equal(await find(),undefined)
  assert.equal(readFileSync(path,"utf8"),original)
  assert.equal(calls.length,before)
  console.log("PASS native pack choice, consent, restored text only, concurrent holder blocked, explicit removal, legacy manifest preserved")
}
