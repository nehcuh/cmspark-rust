// npm dependencies are not required. Run only after all four reviews.
// node pilot-effort-audit.mjs TRIAL mask
// node pilot-effort-audit.mjs TRIAL score results.json scores-post.json
import assert from "node:assert/strict"
import {createHash, randomBytes, randomInt} from "node:crypto"
import {readFileSync, writeFileSync} from "node:fs"
import {join} from "node:path"

const [folder, mode, report, second] = process.argv.slice(2)
const read = path => JSON.parse(readFileSync(path,"utf8"))
const get = file => read(join(folder,file))
const save = (file,data) => writeFileSync(join(folder,file),JSON.stringify(data,null,2)+"\n",{flag:"wx"})
const digest = file => createHash("sha256").update(readFileSync(join(folder,file))).digest("hex")
const source = new Map(get("transfer.json").map(row => [row.code,row]))
assert.equal(source.size,16)
const entries = new Map()
const count = x => Number.isSafeInteger(x) && x>=0

for(const desk of "abcd"){
  const record = get("operator-"+desk+"/effort.json")
  const file = "deck-"+desk+".json"
  const deck = get(file)
  assert(record.simulated && !record.current && record.deckHash===digest(file))
  assert.equal(deck.length,4)
  assert.equal(record.results.length,4)
  assert.equal(new Set(deck.map(x=>x.id)).size,4)
  let last = 0
  for(const [position,r] of record.results.entries()){
    const {id,code,answer,original,startedAt,verifiedAt,finishedAt,edits,reads,openings} = r
    assert.equal(deck[position].code,code)
    assert.equal(deck[position].answer,original)
    assert.deepEqual(source.get(code),{id,code,answer:original})
    assert(!entries.has(code) && answer.trim())
    assert([r.verifyMs,r.reworkMs,startedAt,verifiedAt,finishedAt].every(count))
    assert(last<=startedAt && verifiedAt-startedAt===r.verifyMs && finishedAt-verifiedAt===r.reworkMs)
    assert(openings.every(x=>startedAt<=x.at && x.at<=verifiedAt))
    assert.deepEqual(openings.flatMap(x=>x.numbers), reads)
    assert(reads.every(n=>Number.isInteger(n) && n>=1 && n<=4))
    assert.equal(r.readCount,reads.length)
    assert.equal(r.repeatReads,reads.length-new Set(reads).size)
    let text = original, size = 0
    last = verifiedAt
    for(const {before,after,chars,at} of edits){
      assert(at>=last && at<=finishedAt && text.includes(before) && text.indexOf(before)===text.lastIndexOf(before))
      const a=[...before], b=[...after]
      let l=0,h=0
      while(l<Math.min(a.length,b.length) && a[l]===b[l]) l++
      while(l+h<Math.min(a.length,b.length) && a.at(-1-h)===b.at(-1-h)) h++
      assert.equal(chars, a.length+b.length-2*(l+h))
      size+=chars
      text=text.replace(before,()=>after)
      last=at
    }
    assert.equal(r.editChars,size)
    assert.equal(text,answer)
    assert.equal(r.changed,answer!==original)
    entries.set(code,{...r,desk,position:position+1})
    last=finishedAt
  }
}
if(mode==="mask"){
  const remap = Object.fromEntries([...entries.keys()].map(code=>[code,randomBytes(6).toString("hex")]))
  const answers = [...entries.values()].map(r=>({code:remap[r.code],id:r.id,answer:r.answer}))
  for(let i=answers.length-1;i>0;i--){
    const j=randomInt(i+1)
    ;[answers[i],answers[j]]=[answers[j],answers[i]]
  }
  save("sealed/post-map.json",remap)
  save("post.json",answers)
  console.log("已核对并匿名化 16 份修订结果。")
}else{
  assert(mode==="score")
  const votes = read(second), results = read(report).results
  const remap = get("sealed/post-map.json"), masked = get("post.json")
  for(const rows of [votes,results,masked]){
    assert.equal(rows.length,16)
    assert.equal(new Set(rows.map(r=>r.code)).size,16)
  }
  assert.equal(new Set(Object.values(remap)).size,16)
  const audit = results.map(r=>{
    const {desk,position,verifyMs,reworkMs,changed,answer,readCount,repeatReads,editChars,edits,openings} = entries.get(r.code)
    const code = remap[r.code]
    assert.deepEqual(masked.find(x=>x.code===code),{id:r.id,code,answer})
    const {traced,claims,missing,wrong,critical,note} = votes.find(x=>x.code===code)
    assert([claims,traced,missing,wrong].every(count) && claims>0 && claims>=traced)
    assert(typeof critical==="boolean" && typeof note==="string" && note.trim())
    const passed = Number(!critical && !wrong && !missing && traced===claims)
    return {id:r.id,repeat:r.repeat,code:r.code,desk,position,method:r.method,correct:r.correct,
      verifyMs,reworkMs,reviewMs:verifyMs+reworkMs,elapsedMs:r.wallMs+verifyMs+reworkMs,
      changed,readCount,repeatReads,openings:openings.length,editChars,edits:edits.length,
      post:{passed,claims,traced,missing,wrong,critical,note}}
  })
  for(const desk of "abcd"){
    const order=audit.filter(r=>r.desk===desk).sort((a,b)=>a.position-b.position)
    assert(order.every((v,i)=>!i||v.method!==order[i-1].method))
  }
  save("effort-audit.json",audit)
  console.log("已核对 16 份原始答复、查阅、计时、逐项修改及复评。")
}
