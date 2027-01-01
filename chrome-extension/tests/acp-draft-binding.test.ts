import test from "node:test"
import assert from "node:assert/strict"
import { ACP_DRAFT_BINDING } from "../src/shared/acp-draft-binding"
import { observeDraftBinding } from "../src/sidepanel/hooks/useCodingDraftMemory"

const tick = () => new Promise(resolve => setTimeout(resolve,0))

test("ACP draft memory ignores an old lookup across pairing changes and never reads credential bytes",async () => {
  let tag = "first", resets = 0, changed!: (...args:any[])=>void
  const windows = new Map<string,string[]>(), ready:unknown[]=[]
  let delayed!: (snapshot:unknown)=>void
  const storage = {
    local: { async get(key:string) {
      assert.equal(key,ACP_DRAFT_BINDING)
      return {[key]:tag}
    }},
    session: {
      get(key:string) {
        if (key.includes("first:")) return new Promise(resolve=>{ delayed=resolve })
        return Promise.resolve({[key]: windows.get(key)})
      },
      async remove(key:string){ windows.delete(key) }
    },
    onChanged: {addListener(cb:typeof changed){changed=cb}, removeListener(cb:typeof changed){assert.equal(cb,changed)}}
  } as any
  const listen = (win:number) => observeDraftBinding(storage,Promise.resolve(win),()=>resets++,
    (key,snapshot)=>ready.push([key,snapshot]))
  const stop = listen(7)
  await tick()
  tag = "second"
  changed({[ACP_DRAFT_BINDING]:{newValue:tag}},"local")
  delayed({"acp.drafts.v2:first:7":["旧配对"]})
  await tick()
  assert.equal(resets,1)
  assert.deepEqual(ready,[["acp.drafts.v2:second:7",undefined]])
  windows.set("acp.drafts.v2:second:7",["未完成"])
  changed({unrelated:{}},"local")
  assert.equal(resets,1)
  stop()
  const reopen = listen(7)
  await tick()
  assert.deepEqual(ready[1],["acp.drafts.v2:second:7",["未完成"]])
  reopen()
  const other = listen(8)
  await tick()
  assert.deepEqual(ready[2],["acp.drafts.v2:second:8",undefined])
  changed({wsSharedSecret:{}},"local")
  assert.equal(resets,2)
  other()
})
