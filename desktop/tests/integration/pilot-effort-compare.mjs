// Organizer only. Run after dealing a --focus deck, again after both audits
// have been masked, finally after the anonymous second vote. Never grade on
// file order, hint content, operator identity or method.
import assert from "node:assert/strict"
import {randomInt, randomUUID} from "node:crypto"
import {mkdirSync,readFileSync,writeFileSync} from "node:fs"
import {join} from "node:path"

const [root,mode]=process.argv.slice(2)
const plain=join(root,"plain")
const get=(folder,name)=>JSON.parse(readFileSync(join(folder,name+".json"),"utf8"))
const save=(folder,name,data)=>writeFileSync(join(folder,name+".json"),JSON.stringify(data,null,2)+"\n",{flag:"wx"})
const removeFocus=cards=>cards.map(({focus,...card})=>{
  assert.equal(typeof focus,"string")
  return card
})
function decks(){
  const pairs=[]
  for(const k of "abcd"){
    const file="deck-"+k
    const guided=get(root,file)
    assert.equal(guided.length,4)
    pairs.push([file,removeFocus(guided)])
  }
  assert.equal(new Set(pairs.flatMap(([,rows])=>rows.map(c=>c.code))).size,16)
  return pairs
}
if(mode==="plain"){
  const pairs=decks()
  mkdirSync(plain)
  mkdirSync(join(plain,"sealed"))
  save(plain,"transfer",get(root,"transfer"))
  for(const [file,rows] of pairs)save(plain,file,rows)
  console.log("已创建四套相同顺序的对照卷。")
}else{
  assert(["mask","score"].includes(mode))
  for(const [file,rows] of decks())assert.deepEqual(get(plain,file),rows)
  const key=r=>JSON.stringify([r.id,r.answer])
  const sets=[root,plain].map(folder=>get(folder,"post"))
  assert(sets.every(s=>s.length===16 && new Set(s.map(r=>r.code)).size===16))
  const pool=new Map(sets.flat().map(row=>[key(row),{id:row.id,answer:row.answer}]))
  if(mode==="mask"){
    const cards=[...pool.values()].map(r=>({...r,code:randomUUID().slice(0,12)}))
    for(let i=cards.length-1;i>0;i--){
      const j=randomInt(i+1)
      ;[cards[i],cards[j]]=[cards[j],cards[i]]
    }
    assert.equal(new Set(cards.map(r=>r.code)).size,cards.length)
    save(root,"union",cards)
    console.log(cards.length,"份不同的修订或保留稿，已重新编号。")
  }else{
    const union=get(root,"union"),votes=get(root,"scores-union")
    assert.equal(pool.size,union.length)
    assert.equal(pool.size,votes.length)
    const byCode=new Map(votes.map(v=>[v.code,v]))
    assert.equal(byCode.size,pool.size)
    const byText=new Map()
    for(const r of union){
      assert(pool.has(key(r)) && byCode.has(r.code))
      byText.set(key(r),byCode.get(r.code))
      byCode.delete(r.code)
    }
    assert.equal(byText.size,pool.size)
    for(const [i,folder] of [root,plain].entries()){
      save(folder,"scores-post",sets[i].map(r=>({...byText.get(key(r)),code:r.code})))
    }
    console.log("已逐字映射两套复评，完全相同的同题稿件计分一致。")
  }
}
