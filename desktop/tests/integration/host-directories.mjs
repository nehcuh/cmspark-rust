// GPUI answers the actual native prompt with only its generated fixture paths.
// Neither WSClient gets to supply or open a path, a terminal or a command.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { setTimeout as delay } from "node:timers/promises"

export async function exerciseDirectories(a,b,command){
  async function prompt(step){
    for(let i=0;i<100;i++){
      const report=await command("docs-"+step)
      if(report.pending)return report
      await delay(10)
    }
    throw Error("missing native document prompt "+step)
  }
  const request=(type,fields={},peer=a)=>peer.rpc("project_directory."+type,fields,"project_directory.state")
  const read=()=>request("get")
  const settings=await read()
  assert.equal(settings.native_documents,true)
  const first={config_revision:settings.config_revision}
  assert.equal((await request("pick",{...first,path:"ignored"})).ok,false)
  assert.equal((await request("pick",{config_revision:"stale"})).error,"CONFIG_REVISION_CONFLICT")
  const pick=async(config_revision,name,answer)=>{
    const done=request("pick",{config_revision})
    const {path}=await prompt("pick-"+name)
    await prompt("answer-"+answer)
    return {path,view:await done}
  }
  const cancelled=await pick(first.config_revision,"source","取消")
  assert.equal(cancelled.view.error,"PROJECT_DIRECTORY_PICK_CANCELLED")
  assert.equal((await read()).config_revision,first.config_revision)
  const {path:source,view}=await pick(first.config_revision,"source","只切换目录")
  assert.equal(view.effective,source)
  assert.equal((await request("use_builtin",first,b)).error,"CONFIG_REVISION_CONFLICT")
  const {path:target,view:prepared}=await pick(view.config_revision,"target","预检文本资料")
  assert.equal(prepared.effective,source)
  assert.equal(prepared.migration.total_files,1)
  assert.equal(prepared.migration.phase,"awaiting_copy_confirmation")
  const receipt=(v,stage)=>({stage,migration_id:v.migration.id,revision:v.migration.revision})
  const advance=async(v,stage,label)=>{
    const id="project-directory-"+crypto.randomUUID()
    a.send({type:"project_directory.migration.confirm",id,...receipt(v,stage)})
    await prompt("answer-"+label)
    if(stage!=="keep")await a.next("project_directory.progress",null,m=>m.id===id)
    const reply=await a.next("project_directory.state",null,m=>m.id===id)
    assert.equal(reply.ok,true,reply.error)
    return reply
  }
  const copied=await advance(prepared,"copy","复制资料")
  assert.equal(copied.effective,source)
  assert.equal(copied.migration.phase,"awaiting_switch_confirmation")
  assert.equal((await request("migration.confirm",receipt(prepared,"copy"),b)).ok,false)
  const switched=await advance(copied,"switch","核验并切换")
  assert.equal(switched.migration.phase,"awaiting_keep_confirmation")
  assert.equal(switched.effective,join(target,"CMspark-"+prepared.migration.id))
  assert.equal((await request("migration.confirm",receipt(switched,"trash"))).ok,false)
  const finished=await advance(switched,"keep","完成并保留原件")
  assert.equal(finished.migration,null)
  for(const path of [source,join(target,"CMspark-"+prepared.migration.id)]){
    assert.equal(readFileSync(join(path,"note.md"),"utf8"),"fixture-doc\n")
  }
  const thread_id="first"
  const pickThread={purpose:"documents",thread_id,id:"packs-picker:"+crypto.randomUUID()}
  const result=a.rpc("workspace.pick",pickThread,"workspace.pick_result")
  const {path}=await prompt("pick-thread")
  assert.equal((await request("pick",{config_revision:finished.config_revision},b)).ok,false)
  await prompt("answer-绑定资料目录")
  const bound=await result
  assert.equal(bound.thread.workspace_scope,"documents")
  assert.equal(bound.thread.workspace_root,path)
  const current=async()=> (await b.rpc("thread.list",{},"thread.list")).threads.find(t=>t.id===thread_id)
  assert.equal((await current()).workspace_root,path)
  await a.rpc("workspace.set",{thread_id,path},"error")
  await a.rpc("coding.git_status",{thread_id,workspace_root:path},"error")
  await a.rpc("workspace.clear",{thread_id},"error")
  assert.equal((await current()).workspace_root,path)
  await a.rpc("workspace.clear",{thread_id,user_gesture:true},"workspace.clear_result")
  assert.equal((await current()).workspace_root,undefined)
  assert.equal((await read()).effective,finished.effective)
  console.log("PASS document picker, revision guards, verified copy and preserved originals, isolated thread binding and no program grant")

  const gesture={user_gesture:true}
  assert.equal((await a.rpc("knowledge.import_directory",{},"knowledge.import_directory_result")).error.length>0,true)
  await a.rpc("skill.import-path",{...gesture,dir_path:source},"error")
  const denied=a.rpc("knowledge.import_local_file",gesture,"knowledge.import_local_file_result")
  await prompt("pick-source/note.md")
  await prompt("answer-取消")
  assert.equal((await denied).error,"cancelled")
  const preview=a.rpc("knowledge.import_local_file",gesture,"knowledge.preview")
  await prompt("pick-source/note.md")
  const blocked=await b.rpc("knowledge.import_directory",gesture,"knowledge.import_directory_result")
  assert(blocked.error)
  await prompt("answer-发送预览")
  const payload=await preview
  assert.equal(payload.import_content,"fixture-doc\n")
  assert(!JSON.stringify(payload).includes(source))
  assert(!b.queue.some(m=>m.type==="knowledge.preview"))
  const folderImport=async()=>{
    const dir=a.rpc("knowledge.import_directory",gesture,"knowledge.import_directory_result")
    await prompt("pick-source")
    await prompt("answer-导入资料")
    return await dir
  }
  const imported=await folderImport()
  assert.equal(imported.imported,1)
  assert(!JSON.stringify(imported).includes(source))
  const duplicate=await folderImport()
  assert.equal(duplicate.imported,0)
  assert.equal(duplicate.skippedDuplicate,1)
  const skill=a.rpc("skill.import-path",gesture,"skill.list")
  await prompt("pick-thread")
  await prompt("answer-保存文本技能")
  const list=await skill
  assert.equal(list.native_documents,true)
  assert(list.skills.some(s=>s.name==="fixture-doc-skill"))
  assert(!JSON.stringify(list).includes("fixture-passive-skill"))
  a.send({type:"skill.delete",skill_name:"fixture-doc-skill",user_gesture:true})
  await a.next("skill.deleted",null,m=>m.skill_name==="fixture-doc-skill")
  a.send({type:"knowledge.delete",id:imported.docs.find(d=>d.title==="fixture-doc").id,user_gesture:true})
  await a.next("knowledge.deleted")
  console.log("PASS private knowledge preview, no post-cancel transfer, native directory import, deduplication and text-only skill picker")
}
