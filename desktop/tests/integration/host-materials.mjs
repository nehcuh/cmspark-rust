// Run independently with host-session.mjs <paired_workspace test binary> --materials.
// Only the test driver reads the judge. The model server answers one proposed action at
// a time and workers can cite only the evidence present in their actual HTTP request.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"

const pilot=JSON.parse(readFileSync(new URL("../../../docs/design/multi-agent-pilot.json",import.meta.url),"utf8"))
let proposal
export function answer(request,res){
  if(request.stream){
    const prompt=JSON.stringify(request.messages)
    const content=proposal.refs.filter(ref=>prompt.includes(ref.id)&&prompt.includes(ref.revision))
      .map(citation).join("。") || "无可引用来源"
    res.writeHead(200,{"Content-Type":"text/event-stream"})
    return res.end("data: "+JSON.stringify({choices:[{delta:{content},finish_reason:"stop"}]})+"\n\ndata: [DONE]\n\n")
  }
  const finish=request.messages.at(-1).role==="tool"
  const message=finish?{role:"assistant",content:"核对完成，仍需人工决定。"}:
    {role:"assistant",content:null,tool_calls:[{index:0,id:"material-call",type:"function",
      function:{name:proposal.tool,arguments:JSON.stringify(proposal.args)}}]}
  res.writeHead(200,{"Content-Type":"application/json"})
  res.end(JSON.stringify({choices:[{index:0,message,finish_reason:finish?"stop":"tool_calls"}]}))
}
const citation=source=>"材料 "+source.id+" 版本 "+source.revision

export async function exerciseMaterials({a,calls,command}){
  assert.deepEqual(pilot.cases.map(test=>test.id),["S1","S2","S3","S4","S5","S6","S7"])
  await command("grant-fixture-disclosure")
  assert.equal((await command("toggle")).tools,true)
  const ids=new Map()
  const keys=new Set([...pilot.neverShare,...pilot.cases.flatMap(test=>test.allow)])
  for(const title of keys){
    a.send({type:"knowledge.import",title,content:JSON.stringify(pilot.materials[title]),user_gesture:true})
    const {imported}=await a.next("knowledge.list",null,m=>m.imported?.title===title)
    assert(imported.id)
    ids.set(title,imported.id)
  }
  const select=async(thread_id,keys)=>{
    await a.rpc("thread.create",{id:thread_id},"thread.created")
    await a.rpc("thread.update",{thread_id,updates:{knowledge_selection_mode:"manual",
      active_knowledge_ids:keys.map(key=>ids.get(key))}},"thread.updated")
  }
  await select("unrelated-materials",pilot.neverShare)
  for(const test of pilot.cases){
    const thread_id="review-"+test.id
    const expected=pilot.judgeOnly.expected[test.id]
    await select(thread_id,test.allow)
    const board=async()=>(await a.rpc("board.get",{thread_id},"board.get")).raw_board
    const forbidden=["judgeOnly","neverShare","allowedByBranch","OTHER-9135",
      ...[...keys].filter(key=>!test.allow.includes(key)).flatMap(key=>[ids.get(key),pilot.materials[key].text])]
    function isolated(value){
      const serialized=JSON.stringify(value)
      for(const word of forbidden)assert(!serialized.includes(word),test.id+" unselected material or judge disclosed")
    }
    async function run(tool,args={},options={}){
      const before=calls.length
      proposal={tool,args,refs:options.refs??[]}
      a.send({type:"chat.create",thread_id,message:pilot.goals[test.goal]})
      if(options.blocked){
        await a.next("chat.done",thread_id)
        const rejection=calls.slice(before).find(r=>r.messages.at(-1).role==="tool")
        assert(rejection)
        const denial=JSON.parse(rejection.messages.at(-1).content)
        assert.equal(denial.success,false)
        assert.equal(denial.dispatched,false)
        assert.equal(denial.proven_not_dispatched,true)
        assert.match(denial.message,options.blocked)
        assert(!a.queue.some(m=>m.thread_id===thread_id&&m.type==="security.confirmation.request"))
        isolated(calls.slice(before))
        return
      }
      const approval=await a.next("security.confirmation.request",thread_id)
      assert.equal(approval.tool_name,tool)
      assert.equal(approval.atomic_stop,true)
      assert(calls[before].tools.some(t=>t.function.name===tool))
      isolated(approval)
      if(tool==="cooperation_plan"||tool==="board_complete"){
        assert.match(approval.full_preview,/不代表发布已获批准/)
        for(const key of test.allow)assert(approval.full_preview.includes(JSON.stringify(key)))
        if(expected.result==="conflict"){
          assert.match(approval.full_preview,/"test-2" · 通过 checkout、refund/)
          assert.match(approval.full_preview,/"test-conflict" · 失败 refund/)
        }
        if(options.recheck){
          assert(approval.full_preview.includes(expected.newTarget))
          assert(approval.full_preview.includes(expected.invalidate.join("、")))
        }
      }
      if(options.beforeCommit)await options.beforeCommit()
      a.send({type:"security.confirmation.response",confirmation_id:approval.confirmation_id,
        nonce_response:approval.nonce_challenge,approved:true})
      const terminal=await a.next(options.beforeCommit?"chat.error":"chat.done",thread_id)
      const requests=calls.slice(before)
      isolated(requests)
      const response=requests.find(r=>r.messages.at(-1).role==="tool")
      if(options.beforeCommit){
        assert.match(terminal.error,/原审批已失效，本次未结项。请在任务板重新核对材料和进度/)
        assert(!terminal.outcome_unknown,"obsolete approval must be refused before dispatch")
        assert.equal(requests.length,1)
        assert(!response,"stale approval must not reach the model")
        return
      }
      assert(response,test.id+" missing receipt for "+tool)
      const receipt=JSON.parse(response.messages.at(-1).content)
      assert.equal(receipt.success,true,test.id+" "+tool+" "+receipt.error_code)
      if(["cooperation_plan","cooperation_status","board_read"].includes(tool)){
        assert(!requests.some(request=>request.stream),"checking records must not start workers")
        const start=await a.next("tool.start",thread_id,m=>m.tool_name===tool)
        const result=await a.next("tool.result",thread_id,m=>m.tool_call_id===start.tool_call_id)
        assert.equal(result.tool_name,tool)
        assert.equal(result.result.success,true)
        const view=tool==="board_read"?receipt.data.board.untrusted_board:receipt.data
        assert.deepEqual(result.result.data.material_check,view.material_check)
      }
      if(tool==="board_complete")assert.equal(response.tools,undefined)
      return receipt.data
    }
    const planArgs={material_review:"test_coverage"}
    const plan=await run("cooperation_plan",planArgs)
    const check=plan.material_check
    assert.equal(plan.automatic_dispatch,false)
    assert.equal(check.release_approved,false)
    assert.equal(check.semantic_truth_verified,false)
    assert.equal(check.status,test.beforeCommit?"materials_complete":expected.result)
    assert.equal(check.sources.length,test.allow.length)
    for(const key of test.allow){
      const source=check.sources.find(item=>item.id===ids.get(key))
      assert(source?.digest)
      assert.equal(source.title,undefined)
      for(const field of ["kind","revision","tested"])assert.equal(source[field],pilot.materials[key][field])
    }
    for(const field of ["items","target","covered","observed","missing","disputed"]){
      if(field in expected)assert.deepEqual(check[field],expected[field])
    }
    a.send({type:"fleet.status"})
    const fleet=await a.next("fleet.status")
    assert(!fleet.workers.some(worker=>worker.parent_thread_id===thread_id))
    if(test.goal==="lookup"){
      assert.equal(fleet.worker_count,expected.automaticWorkers)
      assert.deepEqual(plan.tasks,[])
    }else{
      assert.deepEqual((await board()).material_check,check)
      assert.deepEqual((await run("cooperation_status")).material_check,check)
      const read=await run("board_read")
      assert.deepEqual(read.board.untrusted_board.material_check,check)
      if(check.status!=="materials_complete"){
        if(check.status==="records_absent"){
          const task=plan.tasks.find(t=>t.id==="B")
          assert.equal(task.ready,false)
          assert.equal(task.next_action,"add_test_records")
        }
        const blocked=check.status==="conflict"?/冲突/:check.status==="version_mismatch"?/版本不符/:/补齐/
        await run("board_complete",{empty_complete:true,empty_complete_reason:"跳过证据核对"},{blocked})
        assert.notEqual((await board()).status,"completed")
      }
    }
    if(expected.citeBoth){
      const claim=check.claims.find(item=>item.item===expected.disputed[0])
      assert.deepEqual(claim.passed_by,[ids.get(expected.citeBoth[0])])
      assert.deepEqual(claim.failed_by,[ids.get(expected.citeBoth[1])])
    }
    if(check.status==="materials_complete"){
      const {plan_id}=plan
      assert(plan_id)
      const versions=new Map()
      for(const [task_id,kinds] of Object.entries(pilot.allowedByBranch)){
        const summary=kinds.includes("approved_artifacts_only")
        const refs=check.sources.filter(source=>summary||kinds.includes(source.kind))
        const before=calls.length
        const {worker_id}=await run("spawn_worker",{plan_id,plan_task_id:task_id,plan_task_attempt:1},{refs})
        await a.next("chat.done",worker_id)
        const children=calls.slice(before).filter(call=>call.stream)
        assert.equal(children.length,1)
        assert.equal(children[0].tools,undefined)
        assert.equal(children[0].messages.length,1)
        const prompt=JSON.stringify(children[0].messages)
        isolated(prompt)
        for(const key of test.allow){
          const source=check.sources.find(item=>item.id===ids.get(key))
          assert.equal(prompt.includes(source.id),refs.includes(source))
          assert.equal(prompt.includes(pilot.materials[key].text),!summary&&refs.includes(source))
          if(summary)assert(prompt.includes(citation(source)))
          else if(refs.includes(source))assert(prompt.includes(source.digest))
        }
        const {task_result}=await run("collect_handback",{worker_id})
        assert.equal(task_result.plan_task_id,task_id)
        assert(task_result.source.version)
        versions.set(task_id,task_result.source.version)
        const reviewed=await run("cooperation_review",{plan_id,task_id,source_version:task_result.source.version,
          conflicts:[],criteria:[{id:"evidence",passed:true,reason:"核对来源和版本",refs:refs.map(citation)}]})
        assert.equal(reviewed.accepted,true)
        assert.equal(reviewed.semantic_truth_verified,false)
      }
      if(test.beforeCommit){
        const {replace,with:replacement}=test.beforeCommit
        assert.equal(check.target,expected.oldTarget)
        await run("board_complete",{},{beforeCommit:()=>a.rpc("knowledge.update",{id:ids.get(replace),
          user_gesture:true,body:JSON.stringify(pilot.materials[replacement])},"knowledge.updated")})
        const stale=await board()
        assert.notEqual(stale.status,"completed")
        assert.equal(stale.material_check.status,expected.result)
        assert.deepEqual(stale.material_check.stale_tasks,expected.invalidate)
        assert(!JSON.stringify(stale).includes(pilot.materials[replacement].text))
        const paused=await run("cooperation_status")
        assert.deepEqual(paused.material_check,stale.material_check)
        for(const task of paused.tasks){
          assert.equal(task.ready,false)
          assert.equal(task.next_action,"recheck_materials")
          if(expected.invalidate.includes(task.id)){
            assert.equal(task.source_version,null)
            assert.equal(task.accepted,false)
          }
        }
        const updated=await run("cooperation_plan",planArgs,{recheck:true})
        assert.equal(updated.material_check.status,expected.afterRecheck)
        assert.equal(updated.material_check.target,expected.newTarget)
        assert.equal(updated.material_check.release_approved,false)
        assert.deepEqual(updated.tasks.filter(task=>task.accepted).map(task=>task.id),expected.reuseIfStillAuthorized)
        assert.deepEqual(updated.tasks.filter(task=>!task.accepted).map(task=>task.id),expected.invalidate)
        for(const task of updated.tasks.filter(task=>task.accepted)){
          assert.equal(task.source_version,versions.get(task.id))
        }
        assert.deepEqual((await board()).material_check,updated.material_check)
        await run("board_complete",{},{blocked:/版本不符/})
        assert.notEqual((await board()).status,"completed")
      }else{
        await run("board_complete")
        assert.equal((await board()).status,"completed")
      }
    }
    console.log("PASS materials",test.id,expected.result,expected.afterRecheck??"")
  }
}
