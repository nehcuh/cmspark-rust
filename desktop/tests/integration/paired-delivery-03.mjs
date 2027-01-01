// Use only after delivery-03 has masked each complete installation separately.
// Pool by visible input/output, never by group or order. Keep the private
// correspondence in the evaluator's directory, not in the ballots.
import assert from "node:assert/strict"
import { randomUUID } from "node:crypto"
import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"

const [action, out, ...dirs] = process.argv.slice(2)
assert(["pool","restore"].includes(action) && dirs.length >= 2 && new Set([out,...dirs]).size === dirs.length + 1)
const read = (dir, file) => JSON.parse(readFileSync(join(dir, file + ".json"), "utf8").replace(/^\uFEFF/,""))
const write = (dir, file, data) => writeFileSync(join(dir, file + ".json"),
  JSON.stringify(data, null, 2) + "\n", { flag:"wx" })
const ballots = dirs.map(d => read(d,"blind"))
const seen = new Map()
const saved = action === "restore" && read(out, "correspondence")
const map = ballots.map((rows,n) => Object.fromEntries(rows.map(({code,...item}) => {
  const key = JSON.stringify(item)
  if (!seen.has(key)) {
    const value = saved ? saved[n][code] : randomUUID().slice(0,8)
    assert(/^[a-f0-9]{8}$/.test(value))
    seen.set(key, value)
  }
  return [code,seen.get(key)]
})))
const blind = Array.from(seen, ([key,code]) => ({ code,...JSON.parse(key) }))
  .sort((a,b) => a.code.localeCompare(b.code))
assert.equal(new Set(seen.values()).size, blind.length)
if (!saved) {
  mkdirSync(out)
  write(out,"blind",blind)
  write(out,"correspondence",map)
  console.log("Masked replies",blind.length)
} else {
  assert.deepEqual(saved,map)
  assert.deepEqual(read(out,"blind"),blind)
  const votes = ["reader-east","reader-west"].map(name=>[name,read(out,name)])
  for(const [,review] of votes)
    assert.deepEqual(Object.keys(review).sort(),[...seen.values()].sort())
  for(const [name,review] of votes)
    dirs.forEach((dir,i)=>write(dir,name,Object.fromEntries(
      Object.entries(map[i]).map(([id,code])=>[id,review[code]]))))
}
