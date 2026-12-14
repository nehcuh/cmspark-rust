// Locate the workspace from this file even in a child with a temporary HOME and cwd.
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { fileURLToPath } from "node:url"
import { join, resolve } from "node:path"

export const fixtures = fileURLToPath(new URL(".", import.meta.url))
export const workspace = resolve(fixtures, "../../..")
export const extension = join(workspace, "chrome-extension")

export function buildTestHost() {
  const output = execFileSync("cargo", ["test", "--locked", "--package", "cmspark-native",
    "--features", "standalone", "--bin", "cmspark-native", "--no-run", "--message-format=json-render-diagnostics"],
    { cwd: workspace, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"], maxBuffer: 32 << 20 })
  const hosts = output.trim().split("\n").map(JSON.parse).filter(entry =>
    entry.reason === "compiler-artifact" && entry.profile.test && entry.target.name === "cmspark-native" && entry.executable)
  assert.equal(hosts.length, 1, "Expected exactly one Rust test executable")
  return hosts[0].executable
}
