// Run from the workspace with the pinned Node version. Node and the TS
// packages are test clients only, never dependencies of the app bundle.
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { fileURLToPath } from "node:url"
import { resolve } from "node:path"

const cwd = fileURLToPath(new URL("../", import.meta.url))
const stdio = "inherit"
execFileSync(process.execPath, ["../../scripts/version-lockstep.mjs", "--check"], { cwd, stdio })
const output = execFileSync("cargo", ["test", "--locked", "--bin", "cmspark-native",
  "--features", "standalone", "--no-run", "--message-format=json-render-diagnostics"], {
  cwd, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"], maxBuffer: 32 << 20
})
const artifact = output.trim().split("\n").map(JSON.parse).find(entry =>
  entry.reason === "compiler-artifact" && entry.profile.test && entry.target.name === "cmspark-native" && entry.executable)
assert(artifact, "missing test binary")
const bin = artifact.executable
function fixture(name) {
  console.log("Testing", name)
  execFileSync(process.execPath, [resolve(cwd, "tests/host-" + name + ".mjs"), bin], { cwd, stdio })
}
function ignored(name) {
  // libtest reports success when nothing matched, so check the selected count.
  const result = execFileSync(bin, ["--ignored", "--exact", name, "--nocapture"], {
    cwd, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"],
    env: { ...process.env, CMSPARK_FIXTURE_NODE: process.execPath }
  })
  process.stdout.write(result)
  assert.match(result, /test result: ok\. 1 passed;/)
}
for (const name of ["config", "resources", "activity", "wire", "session"]) fixture(name)
ignored("host::browser::tests::two_ws_clients")
if (process.platform === "darwin") ignored("execution::profile::tests::live_sdks")
if (process.platform === "darwin" && process.env.CMSPARK_SYNTHETIC_WAV && process.env.CMSPARK_TEST_WHISPER_GGML) fixture("meetings")
if (process.env.CMSPARK_TEST_CHROME) {
  fixture("chrome")
  fixture("browser-real")
}
