// Registry microbenchmark, not a UI/IPC benchmark or release gate.
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { ComposerLeaseRegistry } from "../../companion/src/ws/composer-lease.ts"

const rounds = 12
for (const threads of [2, 100, 10_000]) {
  const iterations = threads > 100 ? 2_000 : 50_000
  const ts = new ComposerLeaseRegistry()
  for (let i = 0; i < threads; i++) ts.release({ thread_id: String(i), rev: 0 })

  const rust = execFileSync("cargo", [
    "run", "--release", "--locked", "--quiet", "--example", "switch", "--",
    String(threads), String(iterations), String(rounds),
  ], { cwd: import.meta.dirname, encoding: "utf8" })
    .trim().split("\n").map(row => row.split(" ").map(Number))
  assert.equal(rust.length, rounds)

  const samples = []
  let sum = 0
  for (let round = 0; round < rounds; round++) {
    const start = process.hrtime.bigint()
    for (let i = 0; i < iterations; i++) {
      const thread_id = i % 2 === 0 ? "0" : "1"
      const rev = ts.get(thread_id).rev
      const result = ts.claim({ thread_id, rev, holder: "overlay" })
      sum += result.released_siblings[0]?.rev ?? 0
    }
    const elapsed = Number(process.hrtime.bigint() - start)
    assert.equal(sum, rust[round][1])
    if (round >= 3) samples.push([elapsed, rust[round][0]].map(ns => Math.round(ns / iterations)))
  }
  const median = col => samples.map(row => row[col]).sort((a,b) => a-b)[4]
  console.log(JSON.stringify({ threads, iterations, medianNs: { ts: median(0), rust: median(1) }, samples }))
}
