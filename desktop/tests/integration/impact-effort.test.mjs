import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { assess, prepare, prompts, score, compare } from "./impact-effort.mjs"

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

function comparison(dir) {
  const prior=dir+"-old"
  const uuid=" · 编号 7ecb49aa-0da0-4433-b51e-ef2c63085621"
  const old="原依据 · test-2 · t2"+uuid
  const current={whole:cards.whole}, previous={whole:cards.whole}
  for (const [id,reason,revision] of [["changed","判断已改变（原判冲突）","t2"],
      ["lost","依据已缺失（原判通过）","t3"],["conflict","出现冲突（原判通过）","t5"]]) {
    const prefix="仅需重核 1 项 ", item="refund · "+reason+" "+old+" "
    previous[id]=banner(prefix+item+"判断未变（1 项） checkout · 判断未变（原判通过） "+old+" 本机比对，版本指原核对记录。")
    const notice=id==="conflict"?"待核实的冲突 1 项 · 复测。":"已有记录无需取舍"+(id==="lost"?" 需补证 1 项":"")
    const pass="当前通过 · "+revision+" · test-2"+uuid
    const records=id==="lost"?"":pass+(id==="conflict"?" 当前失败 · t5 · test-2"+uuid:" 仅剩单方记录，不能据此确认修复。")
    current[id]=banner(prefix+notice+" "+item+records+" checkout · 判断未变"+(id==="changed"?"":"，仅更新出处")+
      "（原判通过） "+old+" "+pass+" 仅在本机比对，未发送或改写原记录。原授权不沿用。")
  }
  prepare(prior,JSON.stringify(previous))
  const plan=JSON.parse(readFileSync(join(prior,"plan.json")))
  assert.throws(()=>compare(dir,JSON.stringify(current),{...plan,seal:"tampered"}))
  assert.throws(()=>compare(dir,JSON.stringify({...current,conflict:current.conflict.replace("当前失败 · t5","当前失败 · t3")}),plan))
  compare(dir,JSON.stringify(current),plan)
}

for (const compareCards of [false,true]) test("paired cards round-trip through pilot-effort, full views="+compareCards,t=>{
  const tmp=mkdtempSync(join(tmpdir(),"impact-test-"))
  t.after(()=>rmSync(tmp,{recursive:true,force:true}))
  const dir=join(tmp,"trial")
  const log=Object.entries(cards).map(([key,text])=>"IMPACT_CARD "+JSON.stringify({case:key,text})).join("\n")
  assert.throws(()=>prepare(dir,log+"\n"+log))
  if (compareCards) comparison(dir)
  else prepare(dir,log)
  assert.throws(()=>prepare(dir,JSON.stringify(cards)))
  const cli=fileURLToPath(new URL("./pilot-effort.mjs",import.meta.url))
  const read=path=>JSON.parse(readFileSync(path))
  const deck=op=>read(join(dir,op+".json"))
  const a=deck("a"), b=deck("b")
  assert.equal(a.length,3)
  if (!compareCards) assert.equal(a[0].focus,a[2].focus)
  assert.notEqual(a[0].focus,a[1].focus)
  for (const [i,c] of a.entries()) {
    assert.notEqual(c.focus,b[i].focus)
    if (compareCards) {
      const both=[c.focus,b[i].focus]
      assert(both.every(x=>x.startsWith("仅需重核") && !/编号|7ecb49aa|本机比对|不代表/.test(x)))
      assert.equal(both.filter(x=>x.includes("当前通过")).length,1)
    }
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
      if (!compareCards || !c.focus.includes("当前通过")) call("read",c.code,"3","3")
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
  const first=compareCards?report.current:report.local, second=compareCards?report.previous:report.whole
  assert.equal(first.passed+second.passed,5)
  assert.equal(first.unreadTests,compareCards?3:0)
  assert.equal(second.unreadTests,0)
  assert(report.rows.every(r=>r.opens===(r.method==="current"?0:2) && r.reopens===r.opens/2 && r.effortMs===r.verifyMs+r.reworkMs))
  const path=join(dir,"a","effort.json"), state=read(path)
  state.results[0].verifyMs++
  writeFileSync(path,JSON.stringify(state))
  assert.throws(()=>score(dir))
})
