// Uses host-session.mjs's private HOME, real WSClient and loopback model.
import assert from "node:assert/strict"
import {randomUUID} from "node:crypto"

export async function exerciseMiniSearch(a,b) {
  const mini=(op,args)=>a.rpc("mini.request",{id:"mini-"+randomUUID(),op,...args},"mini.result")
  const scope="passages"
  const query="body-stays-private"
  const page=await mini("search",{scope,query,offset:0})
  assert.equal(page.ok,true)
  assert.equal(typeof page.has_more,"boolean")
  const hit=page.hits.find(item=>item.kind==="knowledge" && item.title==="lookup-note")
  assert(hit && hit.snippet.includes(query) && !hit.body)
  const source={scope,kind:hit.kind,doc_id:hit.id,query}
  const opened=await mini("read",source)
  assert.equal(opened.doc.body,query)
  assert.deepEqual(opened.doc.highlight,{start:0,length:query.length})
  assert.equal((await mini("read",{...source,query:"检索"})).doc.matched_field.label,"标签")
  assert.equal((await mini("read",{...source,query:"noexactxyzmissing"})).ok,false)
  assert.equal((await mini("read",{...source,path:"forbidden"})).ok,false)
  assert.equal((await mini("search",{scope,query,offset:-1})).ok,false)
  assert.equal((await mini("search",{scope,query,offset:1,anchor:"broken"})).stale,true)
  assert.equal((await mini("search",{query})).hits.some(item=>item.id===hit.id),false)

  const thread_id="mini-passage-"+randomUUID()
  await a.rpc("thread.create",{id:thread_id,alias:"只读测试"},"thread.created")
  await a.rpc("thread.update",{thread_id,updates:{tool_whitelist:[]}},"thread.updated")
  const marker="mini-zebra"
  a.send({type:"chat.create",thread_id,message:"🔎 "+marker+" password=not-for-a-panel"})
  await a.next("chat.done",thread_id)
  const results=await mini("search",{scope,query:marker})
  const message=results.hits.find(row=>row.id===thread_id && row.role==="user")
  assert(message && message.kind==="message" && message.message_id)
  assert.doesNotMatch(JSON.stringify(results),/not-for-a-panel/)
  const item={scope,query:marker,kind:"message",thread_id,message_id:message.message_id}
  const read=await mini("read",item)
  assert.match(read.doc.body,/\[REDACTED\]/)
  assert.deepEqual(read.doc.highlight,{start:3,length:marker.length})
  assert.equal((await mini("read",{...item,thread_id:"second"})).ok,false)
  assert.equal((await mini("read",{...item,query:"not-for-a-panel"})).ok,false)
  await a.rpc("thread.delete",{thread_id,mode:"trash"},"thread.trashed")
  assert.equal((await mini("read",item)).ok,false)
  assert.deepEqual((await mini("search",{scope,query:marker})).hits,[])
  await a.rpc("thread.delete",{thread_id,mode:"hard"},"thread.deleted")
  await b.rpc("thread.list",{},"thread.list")
  assert(!b.queue.some(m=>m.type==="mini.result" && (m.doc || m.hits)))
  console.log("PASS private Mini document and message search, verified source, UTF-16 highlights, stale pagination, no broadcast or trash reads")
}
