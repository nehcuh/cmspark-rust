import assert from "node:assert/strict"
import { readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { setTimeout as delay } from "node:timers/promises"

export async function exerciseObsidian(panel,command,calls) {
  async function click(step){
    for(let i=0;i<100;i++){
      const report=await command(step)
      if(report.pending)return report
      await delay(10)
    }
    throw Error("missing native approval "+step)
  }
  const {send,next,rpc}=panel
  const status=()=>rpc("obsidian.status",{},"obsidian.status")
  const begin=await status()
  assert.equal(begin.path,null)
  const action=revision=>({revision,user_gesture:true})
  const pending=rpc("obsidian.pick_vault_folder",action(begin.revision),"obsidian.vault_folder_picked")
  const {path}=await click("docs-pick-vault")
  await click("docs-answer-记住选择")
  const selected=await pending
  assert.equal(selected.path,path)
  assert.equal(selected.profile,null)
  await rpc("obsidian.refresh_profile",{...action(selected.revision),vault_path:path},"error")
  const rejected=await rpc("obsidian.refresh_profile",action(begin.revision),"obsidian.profile_ready")
  assert.equal(rejected.ok,false)
  const scan=rpc("obsidian.refresh_profile",action(selected.revision),"obsidian.profile_ready")
  await click("docs-answer-开始分析")
  const ready=await scan
  assert.equal(ready.files_sampled,2)
  assert.equal(ready.index_count,1)
  assert.equal(ready.template_count,1)
  assert(!JSON.stringify(ready).includes("vault-body-never-shared"))
  const thread_id="fixture-markdown"
  await rpc("thread.create",{id:thread_id,alias:"导出测试"},"thread.created")
  send({type:"chat.create",thread_id,message:"请整理项目材料"})
  await next("chat.done",thread_id)
  const {messages}=await rpc("thread.select",{thread_id},"thread.messages")
  const exportDoc=(scope,extra={})=>rpc("thread.export_obsidian",{scope,thread_id,...extra,user_gesture:true},"thread.exported_obsidian")
  await rpc("thread.export_obsidian",{scope:"thread",thread_id},"error")
  const denied=await exportDoc("single",{anchor_message_id:"unknown"})
  assert.equal(denied.ok,false)
  assert(!denied.content)
  const cancelled=exportDoc("thread")
  await click("notes-answer-取消")
  assert.equal((await cancelled).ok,false)
  const single=exportDoc("single",{anchor_message_id:messages[1].id})
  await click("notes-answer-确认导出")
  const one=await single
  assert.match(one.content,/## 助手/)
  assert.doesNotMatch(one.content,/## 用户/)
  assert.match(one.content,/\[\[项目计划\]\]/)
  assert.match(one.content,/## 下一步/)
  assert.doesNotMatch(one.content,/vault-body-never-shared/)
  const pair=exportDoc("qa_pair",{anchor_message_id:messages[1].id})
  await click("notes-answer-确认导出")
  assert.match((await pair).content,/## 用户[\s\S]*## 助手/)
  const before=calls.length
  assert.equal((await exportDoc("summary")).ok,false)
  assert.equal(calls.length,before)
  assert.equal((await command("toggle-digests")).digests,true)
  const summary=exportDoc("summary")
  await click("notes-answer-确认导出")
  const note=await summary
  assert.equal(note.ok,true,note.error)
  assert.match(note.content,/## 对话摘要/)
  assert.match(note.content,/完整对话/)
  assert.equal(calls.length,before+1)
  assert.doesNotMatch(JSON.stringify(calls.at(-1)),/vault-body-never-shared|项目计划|下一步/)
  assert.equal((await command("toggle-digests")).digests,false)
  const forget=rpc("obsidian.forget",action(ready.revision),"obsidian.status")
  await click("notes-answer-清除档案")
  assert.equal((await forget).path,null)
  assert.equal((await status()).profile,null)
  assert.deepEqual(readdirSync(path).sort(),["templates","项目计划.md"])
  assert.match(readFileSync(join(path,"项目计划.md"),"utf8"),/vault-body-never-shared/)
  console.log("PASS read-only vault, metadata consent, scoped Markdown download, no implicit model, separately permitted summary and profile removal")
}
