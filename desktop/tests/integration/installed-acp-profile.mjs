// Only the installed ACP harness can opt into this one launcher-owned profile.
// Only Chrome reads and writes its own pairing state.
import { createHash, randomUUID } from "node:crypto"
import { execFileSync } from "node:child_process"
import { cpSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync,
  realpathSync, renameSync, unlinkSync, writeFileSync } from "node:fs"
import { homedir } from "node:os"
import { isAbsolute, join, relative, sep } from "node:path"
import { checkInstalledAcp } from "./installed-acp-manual.mjs"

function refuse() {
  throw Object.assign(Error("Close the isolated QA browser and check its launcher markers and production build"), { code: "ACP_QA" })
}
function directory(path) {
  if (!lstatSync(path).isDirectory() || realpathSync(path) !== path) refuse()
}
function marker(path) {
  const stat = lstatSync(path)
  if (!stat.isFile() || stat.nlink !== 1 || stat.size !== 36) refuse()
  return readFileSync(path, "utf8")
}

// Hash package files only. Reject links rather than copying from outside the build.
function revision(path) {
  directory(path)
  const entry = join(path, "manifest.json")
  const stat = lstatSync(entry)
  if (!stat.isFile() || stat.nlink !== 1) refuse()
  const manifest = JSON.parse(readFileSync(entry, "utf8"))
  if (manifest.name !== "CMspark Browser Agent" || manifest.manifest_version !== 3 || manifest.key) refuse()
  const hash = createHash("sha256")
  function visit(dir) {
    directory(dir)
    for (const name of readdirSync(dir).sort()) {
      const file = join(dir, name)
      const stat = lstatSync(file)
      if (stat.isDirectory()) visit(file)
      else if (stat.isFile() && stat.nlink === 1)
        hash.update(JSON.stringify([relative(path, file), stat.size])).update(readFileSync(file))
      else refuse()
    }
  }
  visit(path)
  return hash.digest("hex")
}

export function acquireAcpProfile(production) {
  checkInstalledAcp()
  if (process.env.CMSPARK_TEST_INSTALLED_ACP_PROFILE !== "acp-qa") refuse()
  const root = join(realpathSync(homedir()), ".cmspark-installed-acp-qa")
  const markerFile = join(root, "launcher-id")
  if (!existsSync(root)) {
    mkdirSync(root, { mode: 0o700 })
    const id = randomUUID()
    const created = join(root, "profile-" + id)
    mkdirSync(created, { mode: 0o700 })
    for (const path of [join(created, ".cmspark-acp-qa"), markerFile])
      writeFileSync(path, id, { flag: "wx", mode: 0o600 })
  }
  directory(root)
  const id = marker(markerFile)
  if (!/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(id)) refuse()
  const profile = join(root, "profile-" + id)
  directory(profile)
  if (marker(join(profile, ".cmspark-acp-qa")) !== id) refuse()
  const lock = join(root, "browser-in-use")
  // A crashed launcher leaves the lock intact. Never guess that a running
  // browser can be replaced, and never remove a profile or its contents.
  try { writeFileSync(lock, "", { flag: "wx", mode: 0o600 }) } catch { refuse() }
  const release = () => unlinkSync(lock)
  try {
    if (lstatSync(join(profile, "SingletonLock"), { throwIfNoEntry: false })) refuse()
    if (process.platform === "win32") {
      // Windows uses a named mutex. Check for a surviving Chrome with only
      // this random QA profile identifier. Never return command lines.
      const shell = join(process.env.SystemRoot, "System32", "WindowsPowerShell", "v1.0", "powershell.exe")
      execFileSync(shell, ["-NoProfile", "-NonInteractive", "-Command",
        "$ErrorActionPreference='Stop'; if (Get-CimInstance Win32_Process -Property ProcessId -Filter \"Name='chrome.exe' AND CommandLine LIKE '%profile-" + id + "%'\") { exit 1 }"],
        { windowsHide: true, stdio: "ignore", timeout: 10000 })
    }
    const extension = join(root, "extension")
    for (const path of [relative(root, production), relative(production, root)])
      if (!isAbsolute(path) && !path.startsWith(".." + sep)) refuse()
    const build = revision(production)
    const present = existsSync(extension)
    if (!present || revision(extension) !== build) {
      const stage = mkdtempSync(join(root, "build-"))
      cpSync(production, stage, { recursive: true })
      if (revision(stage) !== build) refuse()
      if (present) renameSync(extension, join(root, "previous-" + randomUUID()))
      renameSync(stage, extension)
    }
    return { profile, extension, release }
  } catch {
    release()
    refuse()
  }
}
