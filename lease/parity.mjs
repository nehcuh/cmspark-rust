// Node from .nvmrc. Use the shipping TS class directly, without a second JS model.
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  ComposerLeaseRegistry, broadcastOverlayLeasesOnSocketClose, claimOverlayLeaseCas,
  gateChatCreateOnLease, handleComposerLeaseFamily, releaseOverlayLeaseAtRev,
  shouldBroadcastLease,
} from "../../companion/src/ws/composer-lease.ts"

const ids = ["a", "b", "🔑租约测试-001", "é", "e\u0301", "1\n2\n3", "__proto__", 'quote"\\']
const registry = new ComposerLeaseRegistry()
const ops = []
const expected = []

function step(op) {
  let result
  switch (op.kind) {
    case "get": result = registry.get(op.thread_id); break
    case "claim": result = registry.claim(op); break
    case "release": result = registry.release(op); break
    case "clear": result = registry.releaseAllOverlay(op.except); break
    default: throw new Error("unknown fixture")
  }
  const snapshot = ids.map(id => registry.get(id))
  assert.ok(snapshot.filter(s => s.holder === "overlay").length <= 1)
  ops.push(op)
  expected.push(structuredClone([result, snapshot]))
  return result
}

const claim = (thread_id, rev, holder = "overlay") => step({ kind: "claim", thread_id, holder, rev })
claim("a", 0)
claim("a", 1)
claim("b", 1) // future version must leave a alone
claim("b", 0)
step({ kind: "release", thread_id: "a", rev: 2 }) // stale after b claimed
step({ kind: "clear", except: "b" })
step({ kind: "clear" })
step({ kind: "clear" })
step({ kind: "release", thread_id: ids[2], rev: 0 })
claim(ids[3], 0)
claim(ids[4], 0)
claim(ids[4], 1, "panel")

// Fixed seed. Drive versions from the reference so the trace includes successful
// switches as well as retries, stale requests and future revisions.
let seed = 1086
function pick(n) {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0
  return Math.floor(seed * n / 2 ** 32)
}
for (let i = 0; i < 10_000; i++) {
  const thread_id = ids[pick(ids.length)]
  const current = registry.get(thread_id).rev
  const rev = [current, current, current, Math.max(0, current - 1), current + 1, Number.MAX_SAFE_INTEGER][pick(6)]
  switch (pick(7)) {
    case 0: step({ kind: "get", thread_id }); break
    case 1: step({ kind: "clear", except: thread_id }); break
    case 2: step({ kind: "clear" }); break
    case 3: step({ kind: "release", thread_id, rev }); break
    case 4: claim(thread_id, rev, "panel"); break
    default: claim(thread_id, rev)
  }
}

// Record calls made by the actual Companion helpers, then replay Rust answers
// through those same helpers. Registry access remains synchronous in both runs.
async function session(call) {
  const store = {
    get: thread_id => call({ kind: "get", thread_id }),
    claim: args => call({ kind: "claim", ...args }),
    release: args => call({ kind: "release", ...args }),
    releaseAllOverlay: except => call({ kind: "clear", except }),
  }
  const frames = []
  const rpc = (type, body, surface = "summoner") => {
    const result = handleComposerLeaseFamily(type, body, store, surface)
    frames.push({ type, result, broadcast: shouldBroadcastLease(type, result) })
    return result
  }
  rpc("composer.lease.release_overlay", {})
  const denied = rpc("composer.lease.claim", { thread_id: "a", rev: 0, holder: "overlay" }, "tray")
  assert.equal(denied.error_code, "LEASE_HOLDER_SURFACE_MISMATCH")
  let race = true
  const acquired = await claimOverlayLeaseCas("a", async (type, body) => {
    if (race && type === "composer.lease.claim") {
      race = false
      rpc(type, { ...body, holder: "panel" }, "tray")
    }
    return rpc(type, body)
  })
  assert.equal(acquired.ok, true)
  assert.equal(frames.filter(f => f.result.error_code === "LEASE_REV_MISMATCH").length, 1)
  const next = await claimOverlayLeaseCas("b", async (type, body) => rpc(type, body))
  assert.equal(next.released_siblings[0].thread_id, "a")
  const stale = await releaseOverlayLeaseAtRev("a", acquired.state.rev, async (type, body) => rpc(type, body))
  assert.equal(stale.error_code, "LEASE_REV_MISMATCH")
  const closed = []
  const disconnect = survivors =>
    broadcastOverlayLeasesOnSocketClose("summoner", frame => closed.push(frame), store, survivors)
  assert.equal(disconnect(1), 0)
  for (const surface of ["desktop", "tray"]) {
    assert.equal(gateChatCreateOnLease("b", surface, store).data.error_code, "OVERLAY_STANDBY")
  }
  assert.equal(disconnect(0), 1)
  assert.deepEqual(closed, [{ type: "composer.lease", thread_id: "b", holder: "panel", rev: next.state.rev + 1 }])
  for (const surface of ["desktop", "tray"]) assert.equal(gateChatCreateOnLease("b", surface, store), null)
  return { frames, closed }
}

function compare(cwd, count) {
  const output = execFileSync("cargo", ["run", "--locked", "--quiet", "--example", "replay"], {
    cwd, input: JSON.stringify({ ids, ops: ops.slice(0, count) }),
    encoding: "utf8", maxBuffer: 32 * 1024 * 1024,
  })
  const rows = output.trimEnd().split("\n")
  assert.equal(rows.length, count)
  return rows.map((row, i) => {
    const actual = JSON.parse(row)
    try {
      assert.deepStrictEqual(actual, expected[i])
    } catch (cause) {
      throw Object.assign(new Error(`lease divergence at step ${i} ${JSON.stringify(ops[i])}`, { cause }), { step: i })
    }
    return actual[0]
  })
}

let cursor = ops.length
const baseline = await session(step)
const rust = compare(import.meta.dirname, ops.length)
const replayed = await session(op => {
  assert.deepStrictEqual(op, ops[cursor])
  return rust[cursor++]
})
assert.equal(cursor, ops.length)
assert.deepStrictEqual(replayed, baseline)
console.log(`Lease parity: ${ops.length} operations, ${ids.length} threads checked after each step`)

// Compile real mutants in a disposable copy. Build/JSON errors cannot pass as divergence.
const scratch = mkdtempSync(join(tmpdir(), "cmspark-lease-"))
try {
  for (const name of ["Cargo.lock", "Cargo.toml", "src", "examples"]) {
    cpSync(join(import.meta.dirname, name), join(scratch, name), { recursive: true })
  }
  for (const [file, before, after, at] of [
    ["revision.rs", "current == requested", "current <= requested", 2],
    ["lib.rs", "self.release_all_overlay(Some(id))?", "None", 3],
    ["lib.rs", "Ok(current + 1)", "Ok(current)", 0],
    ["lib.rs", "if Some(id) == except", "if Some(id) == except && id.is_empty()", 1],
    ["lib.rs", "else if current.holder == Holder::Overlay", "else if current.holder == Holder::Panel", 11],
  ]) {
    const path = join(scratch, "src", file)
    const src = readFileSync(path, "utf8")
    assert.equal(src.split(before).length, 2, "mutation anchor must be unique")
    writeFileSync(path, src.replace(before, after))
    assert.throws(() => compare(scratch, at + 1), e => e.cause?.code === "ERR_ASSERTION" && e.step === at)
    writeFileSync(path, src)
    console.log(`Rejected mutant at step ${at}: ${before} -> ${after}`)
  }
} finally {
  rmSync(scratch, { recursive: true, force: true })
}
