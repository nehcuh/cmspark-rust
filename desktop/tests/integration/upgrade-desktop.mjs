// Replace a synthetic GPUI host with an installed release. Never export,
// import or examine pairing material, and never touch the user's installation.
import assert from "node:assert/strict"
import { spawn, execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { once } from "node:events"
import { basename, dirname, isAbsolute, join } from "node:path"
import { lstatSync, readFileSync, realpathSync } from "node:fs"
import { tmpdir } from "node:os"
import { wait } from "./installed-chrome-pipe.mjs"

function hash(path) {
  assert(lstatSync(path).isFile())
  return createHash("sha256").update(readFileSync(path)).digest("hex")
}

export function upgradeDesktop(home, rust, command) {
  assert.equal(process.platform, "win32")
  assert.equal(realpathSync(home), home)
  assert.equal(dirname(home), realpathSync(tmpdir()))
  assert.match(basename(home), /^cm-window-host-[a-zA-Z0-9]{6}$/)
  const setup = process.env.CMSPARK_TEST_UPGRADE_SETUP
  const prior = process.env.CMSPARK_TEST_PRIOR_SETUP
  const program = join(home, "Programs", "CMspark Native", "CMsparkNative.exe")
  const env = { PATH: process.env.PATH, SystemRoot: process.env.SystemRoot,
    USERPROFILE: home, LOCALAPPDATA: home, APPDATA: home, HOME: home, TEMP: home, TMP: home, TMPDIR: home }
  const options = { env, cwd: home, windowsHide: true, stdio: "ignore" }
  let installed, child
  function install(file) {
    assert(isAbsolute(file))
    assert.match(basename(file), /^CMspark-Native-v\d+\.\d+\.\d+-windows-x64-Setup\.exe$/)
    const expected = hash(file)
    execFileSync(file, ["--install-user"], { ...options, timeout: 30000 })
    assert.equal(realpathSync(program), program)
    assert.equal(hash(program), expected)
    console.log("PASS installed image", expected.slice(0, 12))
    return expected
  }
  return {
    async ready() {
      await wait("fixture paired with startup enabled", async () => (await command("upgrade-ready")).ready)
    },
    async replace() {
      const exited = once(rust, "exit")
      rust.stdin.end("quit\n")
      assert.equal((await exited)[0], 0)
      if (prior) install(prior)
      installed = install(setup)
    },
    async start() {
      assert(!child && installed && installed === hash(program))
      child = spawn(program, [], options)
      await once(child, "spawn")
      console.log("READY installed desktop in temporary workspace")
    },
    async stop() {
      if (!child) return
      if (child.exitCode === null && !child.signalCode) {
        const exited = once(child, "exit")
        child.kill()
        await exited
      } else throw new Error("Installed QA instance exited unexpectedly")
      child = undefined
    },
  }
}
