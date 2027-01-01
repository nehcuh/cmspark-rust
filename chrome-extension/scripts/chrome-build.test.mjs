import test from "node:test"
import assert from "node:assert/strict"
import {mkdtemp, rm} from "node:fs/promises"
import {tmpdir} from "node:os"
import {join, sep} from "node:path"
import {pathToFileURL} from "node:url"
import {chromeBuild} from "./chrome-build.mjs"

test("unchanged workers keep their build and replacements advance even on rollback", async t => {
  const dir = await mkdtemp(join(tmpdir(), "cm-worker-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const local = stamp => chromeBuild(pathToFileURL(dir + sep), "3.0.0", stamp)
  const a = "ab".repeat(8), b = "cd".repeat(8)
  const original = await local(a)
  assert.ok(original > 0)
  assert.equal(await local(a), original)
  assert.equal(await local(b), original + 1)
  assert.equal(await local(a), original + 2)
})

test("CI build numbers are exact and never wrap or use local state", async () => {
  const ci = value => chromeBuild(undefined, "3.0.0", "ab".repeat(8), value)
  for (const n of ["1", "32769", "65535"]) assert.equal(await ci(n), Number(n))
  for (const n of ["", "0", "01", "-1", "2.3", "65536", "NaN"]) await assert.rejects(ci(n))
})
