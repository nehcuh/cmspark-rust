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
