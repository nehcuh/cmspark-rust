// Real MV3 side panel, isolated installed desktop and loopback model only.
// --installed --sequential, with fixture on 19733 and local-file permission.
// Old binaries only: append --baseline, then paste ask manual suggest legacy quit.
// New: paste ask manual import-materials suggest accept; exit the desktop,
// offline, restart desktop and reconnect, rejoin manual check-a work-a next
// material-b work-b history; exit desktop, archive-offline, restart/reconnect,
// archive-rejoin manual decline quit. Approve each requested fixture step in
// the desktop. Use --steps for manual progress. No product RPCs or DB writes.
// With --combine-handback only, use "启动并允许收取一次" on each spawn.
// No separate approval should be needed for its first unpaged collection.
// --sequential --scoped-proposal: paste ask manual suggest accept inspect quit.
// The only desktop approval is for manual. No read or dispatch is requested.
import { randomUUID } from "node:crypto"
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

const baseline = process.argv.includes("--baseline")
const combined = process.argv.includes("--combine-handback")
const scoped = process.argv.includes("--scoped-proposal")
if (scoped) assert(!baseline && !combined, "Use --scoped-proposal on its own with --sequential")
const first = scoped ? "请分开核对例会决定与公告期限，再整理分歧，先给方案" : "请为青松春季出行提出并行分工"
const advice = {reason:"两项行程可以分别核对",subtasks:["青松春季车次","青松春季餐食"]}
const scopedAdvice = {
  reason: "会议和公告可分别取证，合并依赖两项核验",
  subtasks: [
    {goal:"核对例会决定",scope:"例会纪要",output:"决定清单",check:"逐项附负责人原话",tool:"search_knowledge"},
    {goal:"核对公告期限",scope:"项目公告",output:"日期清单",check:"附生效日期的原文",tool:"get_page_text"},
    {goal:"合并两份结论",scope:"已核对的摘录",output:"分歧表",check:"并列保留冲突日期",depends_on:[1,2],handoff_from:[1,2]},
  ],
}
const answer = "请查看分工建议，尚未分派。"
const declined = "请列出两项独立建议，暂不执行"
const single = "请直接说明要准备的事项"
const call = (name,args) => ({content:null,tool_calls:[{id:randomUUID(),type:"function",
  function:{name,arguments:JSON.stringify(args)}}]})

const second = "请为白帆秋季出行安排核对"
const goals = { A: advice.subtasks, B: ["白帆秋季住宿"] }
const docs = { A: "Q-521", B: "H-923" }
const plans = {}, facts = {}, workers = {}
let flight, received, task = "A"
const result = (round,key) => goals[round][key] + "已按清单逐项核实"
function action(round,kind,key=0) {
  const title = goals[round][key]
  const step = "step"+(key+1)
  const goal = round==="A" ? "青松春季" : "白帆秋季"
  const question = goal+"清单已核实"
  const report = workers[round+key]
  const plan = (data)=>{
    assert(data.plan_id && !data.automatic_dispatch)
    assert.deepEqual(data.tasks.map(t=>t.goal),goals[round])
    assert(!plans[round] && data.plan_id!==plans.A)
    plans[round]=data.plan_id
  }
  if(kind==="status")return ["请核对刚接收的步骤","cooperation_status",{},"分工待逐项确认",plan]
  if(kind==="plan")return [second,"cooperation_plan",
    {tasks:[{id:step,goal:title,criteria:[{id:"evidence",description:"提供可核对的结果和依据"}]}]},
    "新任务待分派",plan]
  if(kind==="spawn")return ["请启动"+title,"spawn_worker",
    {plan_id:plans[round],plan_task_id:step,plan_task_attempt:1},"正在核对"+title,
    data=>{
      assert(data.started && data.worker_id && !report)
      if(combined) {
        assert.equal(data.handback_once?.worker_id,data.worker_id)
        assert.equal(data.handback_once.request,"collect_handback")
        assert.equal(data.handback_once.max_chars,2000)
        assert.equal(data.handback_once.expires_in_seconds,300)
        assert.equal(data.handback_once.automatic_dispatch,false)
      } else assert.equal(data.handback_once,undefined)
      workers[round+key]={id:data.worker_id}
    }]
  if(kind==="collect")return ["请收取"+title+"结果","collect_handback",
    {worker_id:report.id},"已收取"+title,data=>{
      assert.equal(data.task_result.plan_id,plans[round])
      assert.equal(data.task_result.plan_task_id,step)
      assert.equal(data.report,result(round,key))
      assert.equal(data.task_result.source.thread_id,report.id)
      assert.equal(data.used_handback_once,combined?true:undefined)
      report.version=data.task_result.source.version
      assert(report.version)
    }]
  if(kind==="review")return ["请复核"+title+"依据","cooperation_review",
    {plan_id:plans[round],task_id:step,source_version:report.version,conflicts:[],
    criteria:[{id:"evidence",passed:true,reason:"与本次清单一致",refs:[result(round,key)]}]},
    "已复核"+title,data=>{assert(data.accepted && data.source_version===report.version)}]
  if(kind==="fact")return ["登记"+question,"ask_user",{record_fact:true,question},"已记录"+goal+"的确认",
    data=>{assert(data.fact_id && data.fact_id!==facts.A);facts[round]=data.fact_id}]
  if(kind==="finish")return ["申请结束"+goal+"任务","board_complete",{supporting_fact_ids:[facts[round]]},
    goal+"核对完毕",data=>{assert(data.status==="completed" && !data.completion.empty_complete)}]
}

function verify(request,prompt,tool) {
  const body=JSON.stringify(request)
  const round=task
  const other=round==="A"?"B":"A"
  const foreign=[docs[other],...goals[other],plans[other],facts[other],round==="B"?"青松春季":"白帆秋季",
    "OTHER-9135","judgeOnly","同意多路并行"].filter(Boolean)
  for(const x of foreign)assert(!body.includes(x))
  if (flight && request.stream && flight.kind==="spawn") {
    const {key}=flight
    assert(!flight.worker && request.messages.length===1 && !request.tools?.length)
    assert(prompt.includes(plans[round]) && prompt.includes(goals[round][key]))
    assert(!body.includes(docs[round]))
    if(round==="A")assert(!prompt.includes(goals.A[1-key]))
    flight.worker=true
    return {content:result(round,key),fixtureLabel:"report "+round+key}
  }
  if(flight || prompt.includes(first)) {
    if(!flight || flight.kind==="plan")assert(body.includes(docs[round]))
    if(!flight)return
    const [question,name,args,answer,check]=flight.spec
    assert(prompt.includes(question))
    if(!tool){
      assert(!flight.proposed && request.tools.some(t=>t.function.name===name))
      flight.proposed=true
      return call(name,args)
    }
    const receipt=JSON.parse(tool.content)
    assert(receipt.success && flight.proposed && !flight.checked)
    check(receipt.data)
    flight.checked=true
    return {content:answer}
  }
}

export function sequentialReply(request, prompt) {
  if (prompt.includes("同意多路并行")) {
    assert(baseline, "unexpected synthetic user message")
    return {content:"旧版收到代发消息"}
  }
  const tool = request.messages.slice(request.messages.findLastIndex(m=>m.role==="user")+1).find(m=>m.role==="tool")
  if(scoped && prompt.includes(first)) {
    if(tool) {
      const receipt = JSON.parse(tool.content)
      assert(receipt.success && receipt.data.surfaced && receipt.data.authorized === false)
      return {content:answer}
    }
    const schema = request.tools?.find(t=>t.function.name==="fleet_suggest_propose")?.function.parameters
    const variants = schema?.properties.subtasks.items.anyOf
    const fields = variants?.find(s=>s.type==="object")?.properties
    assert(fields?.handoff_from && fields.depends_on && fields.tool)
    assert(variants.some(s=>s.type==="string"))
    return call("fleet_suggest_propose", scopedAdvice)
  }
  if(prompt.includes(declined)) {
    if(!tool)return call("fleet_suggest_propose",{reason:"准备事项可分开核对",subtasks:["核对时间","查看安排"]})
    assert.equal(JSON.parse(tool.content).data.authorized,false)
    return {content:"你可以只用一个助手继续。"}
  }
  if(prompt.includes(single))return {content:"准备好时间和地点即可。"}
  if(!baseline) {
    try {
      const response=verify(request,prompt,tool)
      if(response)return response
    }catch(error){
      process.exitCode=1
      console.error("FAIL request",flight?.label,error.stack?.match(/installed-sequential.mjs:\d+/)?.[0])
      return {content:"未通过本机请求核对"}
    }
  }
  if (prompt.includes(first)) {
    if (tool) {
      const receipt = JSON.parse(tool.content)
      assert(receipt.success && receipt.data.surfaced && !receipt.data.authorized)
      return {content:answer}
    }
    assert(request.tools.some(t=>t.function.name==="fleet_suggest_propose"))
    return call("fleet_suggest_propose",advice)
  }
}
export function sequentialSteps(steps,{panel,pipe,dom,tap,visible,contains,compose,outcomes,idle,chat,page}) {
  const card = '[data-testid="fleet-suggest-card"]'
  const pass = s=>console.log("PASS",s)
  const status = steps.get("status")
  steps.set("status",async()=>{
    await status()
    console.log("UI",await dom(JSON.stringify(["待确认","需要","未连接","已接收","待分派","下一项","本次","建议","审批","旧版收到代发消息","未获准","工具","无法","错误","手动","已保存配对","分工","等待","取消","确认","只读","断开","当前","外发","本机文件","重新连接","未发送","拒绝","已结束","未通过","失败","不可用","不允许","任务板"])+'.filter(s=>document.body.innerText.includes(s))'),await dom('[...document.querySelectorAll(\'button:enabled\')].filter(b=>b.offsetWidth&&/任务板|重试|分工|接收|并行|继续|确认|下一项|步骤|交付|核对/.test(b.innerText)).map(b=>b.innerText.slice(0,24)).slice(-12)'))
  })
  steps.set("suggest",async()=>{
    await compose(first)
    await wait("suggestion visible with final text",async()=>await visible(card)&&await chat(answer)&&await idle(),95000)
    assert.deepEqual(outcomes.slice(-2),["fleet_suggest_propose",answer])
    if(scoped) {
      const items = await dom(`[...document.querySelectorAll('${card} li')].map(e=>e.innerText)`)
      assert.equal(items.length,3)
      for (const [i,{goal,scope,output,check}] of scopedAdvice.subtasks.entries()) {
        for(const expected of [goal,scope,output,check]) assert(items[i].includes(expected))
      }
      assert(items[0].includes("申请查知识库") && items[1].includes("申请列标签并读正文"))
      assert(items[2].includes("仅文字") && items[2].includes("等待第1、2项") && items[2].includes("引用已验收摘录第1、2项"))
      assert(await dom(`document.querySelector('${card}').scrollWidth <= document.querySelector('${card}').clientWidth+1`))
      pass("full scoped steps, outputs, checks, tools, prerequisites and handoff before acceptance")
    }
    pass("proposal visible and no dispatch")
  })
  if(baseline) {
    steps.set("legacy",async()=>{
      await pipe.click(panel,"派 worker 并行做")
      await wait("old card gone",async()=>!await visible(card))
      await delay(1700)
      console.log("BASELINE", {card:await visible(card),fake:await chat("同意多路并行"),delivered:outcomes.at(-1)==="旧版收到代发消息"})
    })
  }

  if(baseline)return
  const board='.cm-context-panel[data-panel="board"]'
  const progress=board+' [role="progressbar"][aria-label="已完成步骤"]'
  const notice='[data-testid="fleet-suggest-receipt"]'
  const click=t=>pipe.click(panel,t)
  const state=async()=>dom("document.querySelector("+JSON.stringify(board)+")?.innerText || ''")
  const close=async()=>{
    const css='.cm-context-panel button[aria-label="收起面板"]'
    if(await visible(css))await tap(css)
    await wait("board closed",async()=>!await visible(board))
  }
  const open=async()=>{
    if(await visible(board))return
    const nav=".cm-nav-tools > summary"
    if(!await visible(nav))await tap('button[aria-label="打开工作区导航"]')
    if(!await visible(".cm-nav-tools[open] > summary"))await tap(nav)
    await tap('.cm-nav-tools button[title^="跟踪对话"]')
    await wait("open task board",()=>visible(board))
  }
  const done=(n,total)=>visible(progress+'[aria-valuenow="'+n+'"][aria-valuemax="'+total+'"]')
  const same=async()=>{
    await wait("accepted receipt restored",async()=>await visible(notice)&&await contains("分工已接收")&&!await visible(card),45000)
    assert(!await chat("同意多路并行") && outcomes.length===received)
  }
  steps.set("accept",async()=>{
    received=outcomes.length
    await click("接受分工")
    await same()
    pass("accepted, no user message or model request")
  })
  if(scoped) {
    for(const key of steps.keys()) if(!["paste","ask","manual","status","suggest","accept"].includes(key))steps.delete(key)
    steps.set("inspect",async()=>{
      await tap(notice+" button")
      await wait("three scoped steps",()=>done(0,3),15000)
      const check = async () => {
        const text = await state()
        assert(text.includes(first))
        for(const task of scopedAdvice.subtasks) assert(text.includes(task.goal))
        assert.equal(text.split("待确认启动").length-1,2)
        assert(text.includes("等待第 1 步、第 2 步"))
        assert.equal(outcomes.length, received)
      }
      await check()
      await close()
      await open()
      await wait("saved plan without dispatch",()=>done(0,3),15000)
      await check()
      pass("two ready, merge blocked by both, 0/3 after reopening, no implicit dispatch")
    })
    return
  }
  steps.set("offline",async()=>{
    await wait("offline with saved binding",()=>contains("已保存配对。"),25000)
    assert.equal(outcomes.length,received)
    pass("installed desktop fully disconnected")
  })
  steps.set("rejoin",async()=>{
    await wait("rejoin",async()=>!await contains("已保存配对。")&&await visible("textarea:enabled")&&await chat(first),55000)
    await same()
    await tap(notice+" button")
    await wait("same two planned steps",async()=>await done(0,2)&&(await state()).includes(first),14000)
    assert.equal(received,outcomes.length)
    pass("MA07 saved pairing, receipt and 0/2 plan restored, no replay")
    await close()
  })
  let finished=new Set()
  async function run(kind,key=0){
    const label=task+kind+key
    if(finished.has(label))return
    if(!flight){
      await close()
      const spec=action(task,kind,key)
      flight={kind,key,spec,label,index:outcomes.length}
      console.log("WAIT",label,spec[1])
      await compose(spec[0])
    }
    assert.equal(flight.label,label)
    const {spec,index}=flight
    await wait(label+" tool",()=>outcomes.length>index,120000)
    assert.equal(outcomes[index],spec[1])
    await wait(label+" confirmation and reply",()=>flight.checked&&(kind!=="spawn"||flight.worker),140000)
    await wait(label+" in original conversation",async()=>await idle()&&await chat(spec[3]),18000)
    assert.equal(outcomes.length-index,kind==="spawn"?3:2)
    pass(label+" "+spec[1]+" checked actual request, scope and result"+
      (combined && kind==="collect"?" with matching one-time handback":""))
    finished.add(label)
    flight=null
  }
  async function work(key) {
    for(const kind of ["spawn","collect","review"])await run(kind,key)
  }
  async function finish(){
    await run("fact")
    await run("finish")
    await open()
    const n=goals[task].length
    await wait(task+" closed task",async()=>await done(n,n)&&await pipe.buttons(panel,"开始下一项任务"),13000)
    assert((await state()).includes(task==="A"?first:second))
    pass(task+" completed with its own verified fact and explicit close")
    if(combined) pass(task+" confirmed "+n+" scoped handbacks, no separate first-page approval")
  }
  steps.set("check-a",()=>run("status"))
  steps.set("work-a",async()=>{await work(0);await work(1);await finish()})
  steps.set("next",async()=>{
    const count=outcomes.length
    await click("开始下一项任务")
    await wait("clean task board in same conversation",async()=> (await state()).includes("上一项任务已存入历史"),15000)
    assert(await chat(first)&&!await visible(notice)&&!await visible(progress))
    assert.equal(outcomes.length,count)
    task="B"
    pass("old conversation retained, next task empty and no automatic request")
  })
  steps.set("work-b",async()=>{await run("plan");await work(0);await finish()})
  const history=async()=>{
    const count=outcomes.length
    await open()
    await tap(board+' details:has([data-testid="board-history-item"]) > summary')
    await tap('[data-testid="board-history-item"]')
    await wait("read-only first task",async()=>await done(2,2)&&(await state()).includes("历史任务 · 只读"))
    const old=await state()
    assert(old.includes(first)&&!old.includes(second)&&!await pipe.buttons(panel,"开始下一项任务"))
    await click("返回当前任务")
    await wait("second task after history",async()=>await done(1,1)&&(await state()).includes(second))
    assert(!((await state()).includes(goals.A[0])))
    await close()
    assert(await chat(first)&&await chat(second)&&!await chat("同意多路并行"))
    assert.equal(outcomes.length,count)
    pass("MA08 same transcript, old 2/2 read-only and current 1/1, distinct plans and approvals")
  }
  steps.set("history",history)
  let closing
  steps.set("archive-offline",async()=>{
    await wait("closed desktop",()=>contains("已保存配对。"),25000)
    closing=outcomes.length
    pass("second disconnect, both tasks closed")
  })
  steps.set("archive-rejoin",async()=>{
    await wait("original conversation restored",async()=>!await contains("已保存配对。")&&await visible("textarea:enabled")&&await chat(second),55000)
    await history()
    assert.equal(outcomes.length,closing)
    pass("both deliveries survived desktop restart without another model call")
  })
  steps.set("decline",async()=>{
    if(await visible(".cm-header-new")) await tap(".cm-header-new")
    else {
      if(!await visible(".cm-nav-new"))await tap('button[aria-label="打开工作区导航"]')
      await tap(".cm-nav-new")
    }
    await wait("fresh conversation",async()=>!await chat(second)&&await visible("textarea"))
    await compose(declined)
    await wait("second suggestion",async()=>await visible(card)&&await chat("你可以只用一个助手继续。")&&await idle(),18000)
    const count=outcomes.length
    await click("继续用单助手")
    await wait("dismissal acknowledged",async()=>!await visible(card)&&!await visible(notice))
    await delay(600)
    assert.equal(outcomes.length,count)
    await compose(single)
    await wait("single reply",async()=>await idle()&&await chat("准备好时间和地点即可。"),15000)
    assert.equal(outcomes.length,count+1)
    assert(!await chat("同意多路并行")&&!await visible(card))
    pass("declined proposal, no fabricated user message, single assistant continued")
  })
}
