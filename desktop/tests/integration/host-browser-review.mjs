import assert from "node:assert/strict"

export const reviewThread="report-fixture"
const scope = {request_id:"report-fixture",repository:"https://fixture.invalid/example/demo",base:"a".repeat(40),head:"b".repeat(40)}
const body="Synthetic report approved only in this test"
let reviewId
export const reviewPath=()=>reviewId?"tabs/embedded-terminal.html?readonly=1&thread_id="+reviewThread+"&review_id="+reviewId:null
export function reviewModel(round,data,issued){
  if (round===0) {
    issued.push("code_review_create")
    return [{id:"synthetic-request",type:"function",function:{name:"code_review_create",arguments:JSON.stringify(scope)}}]
  }
  assert.equal(round,1)
  assert.equal(data.repository,scope.repository)
  assert.equal(data.review_ready,false)
  assert.equal(data.receipt,null)
  assert.match(data.review_id,/^[a-f0-9-]{36}$/)
  reviewId=data.review_id
  return []
}
export async function exerciseReview({panel,send,attach,start,received,confirm,wait,records,rust}) {
  const activate=target=>send("Target.activateTarget",{targetId:target.id})
  const click=(target,text)=>wait("button "+text,()=>target.read(
    '(()=>{const b=[...document.querySelectorAll("button")].find(v=>v.textContent.trim()==='+JSON.stringify(text)+'&&!v.disabled);if(!b)return false;b.click();return true})()'))
  await activate(panel)
  await start()
  await confirm("code_review_create")
  await received("chat.done")
  await activate(panel)
  assert.deepEqual(await panel.read('events.filter(([k])=>k==="error").map(([k,t,r])=>r)'), [])
  assert(!(await panel.read('document.body.innerText.includes("unsupported_request")')))
  await click(panel,"核对并回传外部评审")
  const review=await attach(reviewPath())
  await activate(review)
  await click(review,"打开评审范围")
  await wait("report template",()=>review.read('document.querySelector("pre")?.innerText.includes('+JSON.stringify(reviewId)+')'))
  assert.equal(await review.read('document.querySelector(".xterm")===null'),true)
  const input=JSON.stringify({...scope,request_id:undefined,review_id:reviewId,status:"partial",diff_hash:null,
    summary:body,findings:[],reviewed_files:[],mappings:[]})
  await review.read('(()=>{const el=document.querySelector("textarea#report");'+
    'Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,"value").set.call(el,'+JSON.stringify(input)+');'+
    'el.dispatchEvent(new Event("input",{bubbles:true}));return true})()')
  await click(review,"提交桌面核对")
  await wait("check on desktop",()=>review.read('document.body.innerText.includes("程序与工具")'))
  await wait("desktop report approval",async()=>{
    const i=records.length
    rust.stdin.write("report-fixture-yes\n")
    const row=await wait("desktop report click",()=>records.slice(i).find(v=>v.action==="report-fixture-yes"))
    return row.clicked
  })
  await wait("saved report",()=>review.read('document.body.innerText.includes("桌面已保存报告")'))
  await received("code_review.handback.message")
  assert(!(await panel.read('document.body.innerText.includes('+JSON.stringify(body)+')')))
  await send("Target.closeTarget",{targetId:review.id})
  console.log("PASS actual tool card, dedicated report tab, explicit GPUI approval and private body")
}
