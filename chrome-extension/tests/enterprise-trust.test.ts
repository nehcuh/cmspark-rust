import test from "node:test"
import assert from "node:assert/strict"
import {createEnterpriseTrustRelay} from "../src/background/enterprise-trust"
import {enterpriseSession} from "../src/sidepanel/components/EnterpriseSession"

const sender = {id:"fixture",url:"chrome-extension://fixture/sidepanel.html",frameId:0}
const status = {type:"enterprise.session_trust.status",thread_id:"first"}
const revoke = {...status,type:"enterprise.session_trust.revoke"}
const grant = {families:["shell"],remaining_shell_ms:60_000,remaining_netsec_ms:0}
const response = {type:status.type,trust_key:"thread:first",grant}
const revoked = {type:"enterprise.session_trust.revoked",trust_key:"thread:first",family:"all"}

function fixture(native = false) {
  let current = true
  const sent:any[] = [], replies:any[] = []
  const relay = createEnterpriseTrustRelay()
  const client = { getState:()=>"connected", isNativeDesktop:()=>native,
    desktopBrowserConnectionCurrent:()=>()=>current,
    send: (body:object)=>{sent.push(body);return true} }
  function send(message:object = status, owner:chrome.runtime.MessageSender = sender) {
    return relay.forward(message,owner,sender.id,client,reply=>replies.push(reply))
  }
  return { relay, sent, replies, send, expire(){current = false} }
}

test("real legacy receipt is correlated, scoped and projected, never a transport-only success", () => {
  const f = fixture()
  assert.equal(f.send(),true)
  assert.equal(f.send(revoke),true)
  assert.deepEqual(f.replies,[])
  assert.ok(f.sent[0].id!==f.sent[1].id)
  assert.equal(f.relay.receive({...response,id:"another-client"}),false)
  f.relay.receive({...response,id:f.sent[0].id,grant:{...grant,private:"remove"}})
  f.relay.receive({...revoked,id:f.sent[1].id})
  f.relay.receive({...response,id:f.sent[0].id})
  assert.deepEqual(f.replies,[{ok:true,...response},{ok:true,...revoked,revoked:true}])
})

test("missing selection, web sender, pretend grant, thread or family mismatch, expired socket and timeout fail closed", () => {
  const f = fixture()
  for(const owner of [{...sender,id:"another"},{...sender,url:"https://test.invalid/"},{...sender,frameId:1}]) {
    assert.equal(f.send(status,owner),false)
  }
  for(const msg of [{...status,id:"stolen"}, {...status,thread_id:""}, {...revoke,family:"all+"}, {...status,grant:true}]) {
    assert.equal(f.send(msg),false)
  }
  assert.equal(f.sent.length,0)
  for(const malformed of [{...response,trust_key:"thread:other"}, {...response,grant:{...grant,remaining_shell_ms:1800001}},
    {...response,grant:{...grant,families:["netsec"]}}, {ok:true}, {...revoked,family:"netsec"}]) {
    assert.equal(f.send(("type" in malformed && malformed.type === revoked.type) ? revoke : status),true)
    f.relay.receive({...malformed,id:f.sent.at(-1).id})
  }
  const original = globalThis.setTimeout
  let timeout = () => { throw Error("missing timeout") }
  try {
    globalThis.setTimeout = ((fn: () => never, ms:number) => {
      assert.equal(ms,5_000)
      timeout = fn
      return 0
    }) as typeof setTimeout
    f.send()
  } finally { globalThis.setTimeout = original }
  const previous = f.replies.length
  timeout()
  assert.equal(f.replies.length,previous+1)
  for (let i=0;i<8;i++) assert.equal(f.send(),true)
  assert.equal(f.send(),false)
  f.expire()
  f.relay.receive({...response,id:f.sent.at(-1).id})
  f.relay.disconnect()
  assert.equal(f.replies.length,previous+10)
  assert.ok(f.replies.every(r=>r.ok===false && !r.grant))
})

test("native host cannot report legacy grants or successful removal of nonexistent grants", () => {
  const f = fixture(true)
  const manual = {mode:"manual",grant:null,available:false}
  f.send()
  f.relay.receive({...response,id:f.sent[0].id})
  f.send(revoke)
  f.relay.receive({...revoked,...manual,revoked:true,id:f.sent[1].id})
  f.send(revoke)
  f.relay.receive({...revoked,...manual,revoked:false,id:f.sent[2].id})
  assert.equal(f.replies[0].ok,false)
  assert.equal(f.replies[1].ok,false)
  assert.deepEqual(f.replies[2],{ok:true,...revoked,available:false,revoked:false,grant:null})
})

test("SafetyStrip preserves a retry after lost revoke and ignores concurrent polls or a closed selection", async () => {
  const updates:any[] = [], resolvers:Array<(value:any)=>void> = []
  const owner = enterpriseSession("first",()=>new Promise(resolve=>resolvers.push(resolve)),s=>updates.push(s))
  const pull = owner.refresh()
  resolvers.shift()!({ok:true,...response})
  await pull
  assert.equal(updates.at(-1).status,"granted")
  const failed = owner.revoke()
  resolvers.shift()!({ok:true}) // legacy relay only acknowledged the send
  await failed
  assert.equal(updates.at(-1).status,"unknown")
  assert.ok(updates.at(-1).label)
  const older = owner.refresh()
  const confirmed = owner.revoke()
  await owner.revoke()
  await owner.refresh()
  assert.equal(resolvers.length,2)
  resolvers.pop()!({ok:true,...revoked,revoked:true})
  await confirmed
  resolvers.pop()!({ok:true,...response})
  await older
  assert.equal(updates.at(-1).status,"none")
  const after = owner.refresh()
  owner.close()
  const count = updates.length
  resolvers.shift()!({ok:true,...response})
  await after
  assert.equal(updates.length,count)
})
