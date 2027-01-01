#!/usr/bin/env node
/**
 * Recursive extension test runner.
 * Discovers all `.test.js` files under `.test-dist/tests/` recursively so nested
 * test subdirectories are never silently skipped by a single-level shell glob,
 * uses relative paths + argv chunking to avoid Windows CreateProcess 32,767-char
 * ENAMETOOLONG limits (#546), and surfaces spawn errors loudly.
 */
import { existsSync, readdirSync, statSync } from "node:fs"
import { dirname, join, relative } from "node:path"
import { fileURLToPath } from "node:url"
import { spawnSync } from "node:child_process"

const EXT_ROOT = join(dirname(fileURLToPath(import.meta.url)), "..")
const TESTS_DIR = join(EXT_ROOT, ".test-dist", "tests")
const MAX_ARGV_CHARS = 32000 // stay clear of Windows CreateProcess 32767 hard cap

function collectTestFiles(dir) {
  if (!existsSync(dir)) return []
  const found = []
  for (const entry of readdirSync(dir).sort()) {
    const full = join(dir, entry)
    const st = statSync(full)
    if (st.isDirectory()) found.push(...collectTestFiles(full))
    else if (entry.endsWith(".test.js")) found.push(relative(EXT_ROOT, full))
  }
  return found
}

function argvChars(execPath, fixedArgs, batch) {
  let n = execPath.length + 2
  for (const a of fixedArgs) n += a.length + 1
  for (const f of batch) n += f.length + 1
  return n
}

function chunkByArgv(execPath, fixedArgs, files) {
  const batches = []
  let cur = []
  for (const f of files) {
    if (cur.length > 0 && argvChars(execPath, fixedArgs, [...cur, f]) > MAX_ARGV_CHARS) {
      batches.push(cur)
      cur = []
    }
    cur.push(f)
  }
  if (cur.length > 0) batches.push(cur)
  return batches
}

const requested = process.argv.slice(2)
const files = requested.length > 0 ? requested : collectTestFiles(TESTS_DIR)
if (!requested.length) files.push("scripts/chrome-build.test.mjs")
if (files.length === 0) {
  console.error(`[extension run-tests] No compiled test files found under ${TESTS_DIR}`)
  process.exit(1)
}

const fixedArgs = ["--test"]
const batches = chunkByArgv(process.execPath, fixedArgs, files)
let worst = 0
for (const batch of batches) {
  const result = spawnSync(process.execPath, [...fixedArgs, ...batch], {
    cwd: EXT_ROOT,
    stdio: "inherit",
  })
  if (result.error) {
    console.error(
      `[extension run-tests] failed to spawn node for a batch of ${batch.length} test file(s): ` +
        `${result.error.code || ""} ${result.error.message}`,
    )
    console.error(
      `[extension run-tests] argv chars were ~${argvChars(process.execPath, fixedArgs, batch)}; first file: ${batch[0]}`,
    )
    process.exit(1)
  }
  if (result.status !== 0) worst = result.status ?? 1
  if (result.signal) {
    console.error(`[extension run-tests] test batch terminated by signal ${result.signal}`)
    worst = worst || 1
  }
}
process.exit(worst)
