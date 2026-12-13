// Runs only in a dedicated temporary profile. Exercise the extracted app,
// native menu registration, in-use checks and removal without a user account.
import assert from "node:assert/strict"
import { execFileSync, spawnSync } from "node:child_process"
import { createHash } from "node:crypto"
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { createRequire } from "node:module"
import { tmpdir } from "node:os"
import { basename, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"

const root = fileURLToPath(new URL("../../../", import.meta.url))
const req = createRequire(join(root, "companion/package.json"))
const { version } = req("./package.json")
const Zip = req("adm-zip")
const win = process.platform === "win32"
assert(win || process.platform === "linux")
const arch = process.arch === "arm64" ? "arm64" : "x64"
const target = win ? "windows-x64" : "linux-" + arch
assert.equal(process.argv.length, 4)
const release = resolve(process.argv[2])
const zip = resolve(process.argv[3])
const name = win ? "CMsparkNative.exe" : "cmspark-native"
const hash = path => createHash("sha256").update(readFileSync(path)).digest("hex")
assert.equal(basename(zip), "CMspark-Native-v" + version + "-" + target + ".zip")
assert.equal(readFileSync(zip + ".sha256", "utf8").trim(), hash(zip) + "  " + basename(zip))
const packageFile = new Zip(zip)
assert.deepEqual(packageFile.getEntries().map(e => e.entryName), [name, "README.txt", "audio-licenses.txt"])
const scratch = mkdtempSync(join(tmpdir(), "CMspark preview "))
try {
  const dirs = ["USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "TMPDIR", "XDG_DATA_HOME"]
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !dirs.includes(k.toUpperCase())))
  for (const key of dirs) {
    env[key] = join(scratch, key)
    mkdirSync(env[key], { mode: 0o700 })
  }
  const exe = join(scratch, name)
  writeFileSync(exe, packageFile.readFile(name), { flag: "wx", mode: 0o700 })
  chmodSync(exe, 0o700)
  assert.equal(hash(exe), hash(release))
  const opts = { cwd: scratch, windowsHide: true, timeout: 15000, encoding: "utf8", env }
  const command = flag => execFileSync(exe, [flag], opts).trim()
  const refused = flag => {
    const r = spawnSync(exe, [flag], opts)
    assert(!r.error)
    assert.equal(r.status, 1)
  }
  assert.equal(command("--version"), "CMspark Native " + version)
  assert.equal(command("--licenses"), packageFile.readAsText("audio-licenses.txt").trim())
  const data = win ? join(env.LOCALAPPDATA, "CMspark Native") : join(env.XDG_DATA_HOME, "cmspark-native")
  mkdirSync(data, { mode: 0o700 })
  const marker = join(data, "conversations.sqlite3")
  writeFileSync(marker, "retained", { flag: "wx", mode: 0o600 })
  const program = win ? join(env.LOCALAPPDATA, "Programs", "CMspark Native", name)
                      : join(env.XDG_DATA_HOME, "cmspark-native-app", name)
  const menu = win ? join(env.APPDATA, "Microsoft", "Windows", "Start Menu", "Programs", "CMspark Native.lnk")
                   : join(env.XDG_DATA_HOME, "applications", "io.cmspark.Native.desktop")
  refused("--uninstall-user")
  const reply = JSON.parse(command("--install-user"))
  assert(reply.ok)
  assert.equal(resolve(reply.program), program)
  assert.equal(resolve(reply.menu), menu)
  assert.equal(hash(program), hash(exe))
  const entry = readFileSync(menu)
  if (win) assert.equal(entry.readUInt32LE(0), 76)
  else assert(entry.includes('Exec="' + program + '"\n'))
  assert.equal(execFileSync(program, ["--version"], opts).trim(), "CMspark Native " + version)
  command("--install-user")
  refused("--rollback-user")
  writeFileSync(menu, "foreign")
  refused("--uninstall-user")
  assert.equal(readFileSync(menu, "utf8"), "foreign")
  writeFileSync(menu, entry)
  command("--uninstall-user")
  assert(!existsSync(program) && !existsSync(menu))
  assert.equal(readFileSync(marker, "utf8"), "retained")
  console.log("PASS packaged binary, menu, reinstall, conflict refusal, uninstall and retained data")
} finally {
  rmSync(scratch, { recursive: true, force: true })
}
