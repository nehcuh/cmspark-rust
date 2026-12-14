import assert from "node:assert/strict"
import { crc32, deflateSync } from "node:zlib"
// Same private test bitmap as store/host_activity/tests.rs. No window access.
function bitmap() {
  const glyphs=[[17,17,17,31,17,17,17],[31,16,16,30,16,16,31],[16,16,16,16,16,16,31],[16,16,16,16,16,16,31],[14,17,17,17,17,17,14]]
  const buf=Buffer.alloc(481*150,255)
  for(let y=0;y<150;y++)buf[481*y]=0
  glyphs.forEach((rows,i)=>{
    for(let y=0;y<84;y++)for(let x=0;x<60;x++){
      if(rows[Math.floor(y/12)] & (16 >> Math.floor(x/12)))buf[(y+33)*481+40+i*84+x]=0
    }
  })
  const int=n=>{const v=Buffer.alloc(4);v.writeUInt32BE(n);return v}
  const chunk=(tag,data)=>{const body=Buffer.concat([Buffer.from(tag),data]);return Buffer.concat([int(data.length),body,int(crc32(body))])}
  return Buffer.concat([Buffer.from("89504e470d0a1a0a","hex"),
    chunk("IHDR",Buffer.concat([int(480),int(150),Buffer.from([8,0,0,0,0])])),
    chunk("IDAT",deflateSync(buf)),chunk("IEND",Buffer.alloc(0))]).toString("base64")
}
export async function exerciseScreenshots(a,b,calls) {
  const rpc=(peer,kind,args={})=>peer.rpc(kind,args,"activity.result")
  const snapshot=(await rpc(a,"activity.state")).state
  const expected_model_target=snapshot.runtime.model_receiver_id
  assert.match(expected_model_target,/^[a-f0-9]{64}$/)
  const consent={image_base64:bitmap(),once:true,expected_model_target}
  const n=calls.length
  for(const args of [{app_id:"native.window.picker"},{app_id:"com.apple.Safari",user_gesture:true},{app_id:"native.window.picker",user_gesture:true,window_id:4}]){
    assert.equal((await rpc(a,"activity.preview",args)).ok,false)
  }
  const readRect=rect=>rpc(a,"activity.preview_ocr",{image_base64:consent.image_base64,rect,ocr_language:"en-US"})
  assert.equal((await readRect({x:1,y:0,width:480,height:150})).ok,false)
  const title=await readRect({x:12,y:4,width:458,height:140})
  assert(title.ok && title.recognized_title.replaceAll(" ","").toUpperCase().includes("HELLO"))
  assert.equal((await rpc(a,"activity.state")).state.revision,snapshot.revision)
  assert.equal(calls.length,n)
  console.log("PASS native preview refuses preset windows and missing gesture, bounded crop OCR writes nothing and sends nothing")
  assert.equal((await rpc(b,"activity.import",consent)).ok,false)
  assert.equal((await rpc(a,"activity.configure",{expected_revision:snapshot.revision,patch:{ocr_language:"en-US"}})).ok,true)
  const manual=await rpc(a,"activity.import",{image_base64:consent.image_base64})
  assert(manual.ok,manual.error)
  assert.equal(calls.length,n)
  const res=await rpc(a,"activity.import",consent)
  assert(res.ok,res.error)
  assert.equal(res.state.todos.length,0)
  assert.equal(res.state.candidates.length,1)
  assert.equal(calls.length,n+1)
  const source_id=res.source_id
  const retry={source_id,once:true,expected_model_target,queue_only:true}
  assert.equal((await rpc(a,"activity.analyze",retry)).ok,false)
  assert.equal((await rpc(b,"activity.analyze",retry)).ok,false)
  assert.equal(calls.length,n+1)
  const candidate_id=res.state.candidates[0].id
  const confirm={candidate_id,expected_revision:0,task:{title:"核对候选",owner:"用户"}}
  assert.equal((await rpc(a,"todo.confirm",confirm)).state.todos.length,1)
  assert.equal((await rpc(b,"todo.confirm",confirm)).ok,false)
  const removed=await rpc(a,"activity.delete",{source_id})
  assert.equal(removed.state.todos[0].evidence.quote,"")
  assert.equal(removed.state.candidates.length,0)
  console.log("PASS real Vision OCR bitmap to paired local model once, no image, replay rejected, candidate review and source deletion")
}

export async function exerciseMiniTranslation(a,b,calls,pending){
  const document_id=crypto.randomUUID()
  const mini=(client,op,data)=>client.rpc("mini.request",{id:"mini-"+crypto.randomUUID(),document_id,op,...data},"mini.result")
  const text={mode:"text",language:"简体中文",source_language:"auto",text:"Hello"}
  const target=(await mini(a,"translation_target",{mode:"text"})).target
  const run={...text,expected_target:target.id}
  const n=calls.length
  assert.equal((await mini(b,"translation_run",run)).ok,false)
  assert.equal((await mini(a,"translation_run",{...run,document_id:"another"})).ok,false)
  assert.equal((await mini(a,"translation_run",{...run,mode:"layout",image_base64:bitmap()})).ok,false)
  assert.equal((await mini(a,"translation_run",{...run,tools:[]})).ok,false)
  assert.equal((await mini(a,"translation_run",{...run,text:"x".repeat(16001)})).ok,false)
  assert.equal(calls.length,n)
  assert.equal((await mini(a,"translation_run",run)).translation.blocks[0].text,"你好")
  assert.equal((await mini(a,"translation_run",{...run,text:"changed"})).ok,false)
  const layout=(await mini(a,"translation_target",{mode:"layout"})).target
  const reply=await mini(a,"translation_run",{mode:"layout",source_language:"English",language:text.language,image_base64:bitmap(),expected_target:layout.id})
  assert.equal(reply.translation.source_blocks[0].text,"Hello")
  const ask=(await mini(a,"target",{})).target
  assert.equal((await mini(a,"ask",{image_base64:bitmap(),question:"图上写了什么",expected_target:ask.id})).text,"图中为 HELLO")
  const beforeOcr=calls.length
  if(process.platform==="darwin"){
    const ocr=await mini(a,"ocr",{image_base64:bitmap()})
    assert(ocr.ok && ocr.text.toUpperCase().replaceAll(" ","").includes("HELLO"))
    console.log("PASS Mini reads synthetic text with local Vision OCR")
  }else{
    for(const image_base64 of ["not_an_image",bitmap()]){
      const denied=await mini(a,"ocr",{image_base64})
      assert.equal(denied.ok,false)
      assert.match(denied.error,/暂不支持本机截图 OCR/)
    }
    console.log("PASS Mini declines unavailable OCR before decoding an image")
  }
  assert.equal(calls.length,beforeOcr)
  const id="mini-"+crypto.randomUUID()
  const wait=mini(a,"translation_run",{...run,text:"mini-hold",id})
  for(let i=0;i<200&&!pending.has("mini-hold");i++)await new Promise(r=>setTimeout(r,10))
  assert(pending.has("mini-hold"))
  assert.equal((await mini(a,"translation_cancel",{request_id:id,document_id:"wrong"})).cancelled,false)
  assert.equal((await mini(b,"translation_cancel",{request_id:id})).cancelled,false)
  assert.equal((await mini(a,"translation_cancel",{request_id:id})).cancelled,true)
  assert.equal((await mini(a,"translation_run",run)).translation.blocks[0].text,"你好")
  pending.get("mini-hold")()
  assert(!(await wait).ok)
  console.log("PASS Mini text, layout, one-image question, model and document binding, immediate retry after cancellation and no late delivery")
}
