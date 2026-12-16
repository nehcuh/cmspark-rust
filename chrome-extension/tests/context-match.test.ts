import assert from "node:assert/strict"
import test from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { createContextMatchRelay } from "../src/background/context-match"
import { duplicateTitles, ReferenceName } from "../src/sidepanel/components/TurnReferences"

test("same-title references expose the complete ID in both pickers without cluttering unique titles", ()=>{
  const ids=["81e19180-f4bb-44f8-9705-001000000001","81e19180-f4bb-44f8-9705-001000000002"]
  const choices=ids.map(name=>({name,kind:"知识",title:"产品报价",site:false}))
  const docs=choices.map(item=>({name:item.name,id:item.name,title:item.title}))
  const render=(item:typeof choices[number], duplicates:Set<string>)=>renderToStaticMarkup(
    createElement(ReferenceName,{kind:item.kind,title:item.title,id:item.name,site:item.site,duplicates}))
  for (const duplicates of [duplicateTitles(docs),duplicateTitles([],choices),duplicateTitles(docs,choices.slice(0,1))]){
    for (const [index,item] of choices.entries()) {
      const html=render(item,duplicates)
      assert.ok(html.includes("产品报价") && html.includes(ids[index]))
      assert.ok(!html.includes(ids[1-index]))
    }
  }
  const skill={...choices[0],kind:"技能",name:"quote"}
  const unique=duplicateTitles(docs.slice(0,1),[choices[0],skill])
  assert.equal(render(choices[0],unique),"产品报价")
  assert.ok(render(skill,unique).includes("quote"))
  const sameName={...skill,title:skill.name,site:true}
  const solo=render(sameName,duplicateTitles([],[sameName]))
  assert.match(solo,/ID.*<bdi>quote<\/bdi>.*站点匹配/)
  assert.equal(solo.split("quote").length,2)
  assert.match(render(skill,duplicateTitles([],[skill])),/ID.*<bdi>quote<\/bdi>/)
  const other={...skill,name:"<quote>",site:true}
  assert.match(render(other,duplicateTitles([],[skill,other])),/站点匹配.*ID.*&lt;quote&gt;/)
  const variant={...choices[1],title:" 产品报价  "}
  assert.ok(render(variant,duplicateTitles([],[choices[0],variant])).includes(variant.name))
})

test("one-shot context review keeps questions on the paired desktop, with optional hostname only and one exact sender", async()=>{
  const previous=(globalThis as any).chrome
  ;(globalThis as any).chrome={runtime:{id:"test"}}
  try {
    const sender={id:"test",url:"chrome-extension://test/sidepanel.html",frameId:0,documentId:"doc1"}
    const message={user_gesture:true,thread_id:"thread",message:"question",hostname:"forged",url:"private"}
    let lookups=0,online=true
    const relay=createContextMatchRelay(async()=>{lookups++;return {hostname:"docs.example",context_tab_id:42}})
    const frames:any[]=[], replies:any[]=[]
    const client={isNativeDesktop:()=>true,desktopBrowserConnectionCurrent:()=>()=>online,
      send(frame:any){frames.push(frame);return true}}
    const request={threadId:"thread",context_review:{token:"confirmed"}}
    assert.equal(relay.forward(message,{...sender,url:"https://invalid.example"},client,()=>{}),false)
    assert.equal(relay.forward(message,sender,{...client,isNativeDesktop:()=>false},()=>{}),false)
    assert.equal(frames.length,0)
    for (const include_page of [false,true]){
      assert.equal(relay.forward({...message,include_page},sender,client,r=>replies.push(r)),true)
      await new Promise(resolve=>setTimeout(resolve,0))
      const frame=frames.shift()
      assert.equal(frame.hostname,include_page?"docs.example":undefined)
      assert.equal(lookups,Number(include_page))
      assert.equal(frame.url,undefined)
      assert.equal(frame.context_tab_id,undefined)
      const response={id:frame.id,native:true,type:"knowledge.context_matches",thread_id:"thread",
        choices:[{}],token:"confirmed"}
      assert.equal(relay.receive(response),true)
      assert.deepEqual(replies.shift(),response)
      assert.equal(relay.claim(request,{...sender,documentId:"different"}),false)
      assert.equal(relay.claim(request,sender),true)
      assert.equal(relay.claim(request,sender),false)
    }
    assert.equal(relay.forward({...message,requested_site:true,include_page:true},sender,client,r=>replies.push(r)),true)
    const opening=frames.shift()
    assert.equal(lookups,1)
    assert.equal(opening.requested_site,true)
    assert.equal(opening.hostname,undefined)
    relay.receive({id:opening.id,native:true,type:"knowledge.context_matches",thread_id:"thread",choices:[],token:"explicit"})
    assert.equal(relay.claim({threadId:"thread",siteReview:"explicit"},sender),true)
    replies.shift()
    relay.forward(message,sender,client,r=>replies.push(r))
    online=false
    relay.receive({id:frames.shift().id,native:true,type:"knowledge.context_matches",thread_id:"thread",choices:[{}],token:"confirmed"})
    assert.equal(replies.shift().ok,false)
    assert.equal(relay.claim(request,sender),false)
  } finally { (globalThis as any).chrome=previous }
})
