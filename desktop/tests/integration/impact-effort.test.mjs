import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { assess, prepare, prompts, score } from "./impact-effort.mjs"

const banner = text=>"当前材料核对 · 原目标 r2 "+text+" 仅核对材料，不代表已批准发布。"
const local = reason=>banner("仅需重核 1 项 refund · "+reason+" 原依据 · 不可透传 checkout · 判断未变（原判通过）")
const cards = {
  changed:local("判断已改变（原判冲突）"), conflict:local("出现冲突（原判通过）"),
  lost:local("依据已缺失（原判通过）"), whole:banner("材料已变化，需重新核对 原结论已失效。")
}

test("impact prompts require four matching captures and expose only scope",()=>{
  for (const key of Object.keys(cards)) {
    const partial={...cards}
    delete partial[key]
    assert.throws(()=>prompts(partial))
  }
  assert.throws(()=>prompts({...cards,conflict:cards.lost}))
  assert.throws(()=>prompts({...cards,changed:cards.changed.replace("r2","r3")}))
  assert.deepEqual(new Set(Object.values(prompts(cards))),new Set(["仅需重核 1 项 refund","材料已变化，需重新核对"]))
  assert(!assess("lost","checkout=P:t2:-\nrefund=M:-:-").pass)
  assert(!assess("conflict","checkout=P:t5:-\nrefund=C:t5:-").pass)
  assert(!assess("changed","checkout=P:t2:-\nrefund=P:t2:-\nrefund=C:t2:t4").pass)
})

test("paired local and global cards round-trip through pilot-effort, retaining wrong and repeated reads",t=>{
  const tmp=mkdtempSync(join(tmpdir(),"impact-test-"))
  t.after(()=>rmSync(tmp,{recursive:true,force:true}))
  const dir=join(tmp,"trial")
  const log=Object.entries(cards).map(([key,text])=>"IMPACT_CARD "+JSON.stringify({case:key,text})).join("\n")
  assert.throws(()=>prepare(dir,log+"\n"+log))
  prepare(dir,log)
  assert.throws(()=>prepare(dir,JSON.stringify(cards)))
  const cli=fileURLToPath(new URL("./pilot-effort.mjs",import.meta.url))
  const read=path=>JSON.parse(readFileSync(path))
  const deck=op=>read(join(dir,op+".json"))
  const a=deck("a"), b=deck("b")
  assert.equal(a.length,3)
  assert.equal(a[0].focus,a[2].focus)
  assert.notEqual(a[0].focus,a[1].focus)
  for (const [i,c] of a.entries()) {
    assert.notEqual(c.focus,b[i].focus)
    for (const key of ["goal","docs","answer"]) assert.deepEqual(c[key],b[i][key])
    assert(!JSON.stringify(c).includes("不可透传"))
  }
  for (const op of ["a","b"]) {
    const call=(...args)=>{
      const r=spawnSync(process.execPath,[cli,join(dir,op),...args],{encoding:"utf8"})
      assert.equal(r.status,0,r.stderr)
    }
    for (const [i,c] of deck(op).entries()) {
      call("begin",...(i?[]:[join(dir,op+".json")]))
      call("read",c.code,"3","3")
      if (op==="a" && !i) { call("verify",c.code,"keep"); continue }
      const rev=JSON.parse(c.docs[2]).revision
      call("verify",c.code)
      call("fix",c.code,...(rev==="t2"?[]:["checkout=P:t2:-","checkout=P:"+rev+":-"]),
        c.answer.split("\n")[1],"refund="+({t2:"P:t2:-",t3:"M:-:-",t5:"C:t5:t5"})[rev])
      call("done",c.code)
    }
    if (op==="a") assert.throws(()=>score(dir))
  }
  const report=score(dir)
  assert.equal(report.local.passed+report.whole.passed,5)
  assert(report.rows.every(r=>r.opens===2 && r.reopens===1 && r.effortMs===r.verifyMs+r.reworkMs))
  const path=join(dir,"a","effort.json"), state=read(path)
  state.results[0].verifyMs++
  writeFileSync(path,JSON.stringify(state))
  assert.throws(()=>score(dir))
})
