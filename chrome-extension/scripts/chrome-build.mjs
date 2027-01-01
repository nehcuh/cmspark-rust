import { mkdir, readFile, rename, writeFile } from "node:fs/promises"

// Local builds use the lower half of the fourth component. Keep this counter
// outside the output tree so cleaning build/ cannot reset an installed worker.
// CI assigns an explicit, increasing number from the upper half.
export async function chromeBuild(directory, product, stamp, explicit) {
  if (!/^(?:0|[1-9]\d{0,4})(?:\.(?:0|[1-9]\d{0,4})){2}$/.test(product) ||
      product.split(".").some(n => Number(n) > 65535) || !/^[a-f0-9]{16}$/.test(stamp))
    throw new Error("Invalid Chrome product version or worker digest")
  if (explicit !== undefined) {
    if (!/^[1-9]\d{0,4}$/.test(explicit) || Number(explicit) > 65535)
      throw new Error("CMSPARK_CHROME_BUILD must be a positive integer up to 65535")
    return Number(explicit)
  }
  await mkdir(directory, {recursive: true})
  const file = new URL(product + ".json", directory)
  const previous = await readFile(file, "utf8").then(JSON.parse, error => {
    if (error.code !== "ENOENT") throw error
  })
  let build
  if (previous !== undefined) {
    if (!Number.isInteger(previous?.build) || previous.build < 1 || previous.build > 32767)
      throw new Error("Invalid local Chrome build state")
    if (previous.stamp === stamp) return previous.build
    build = previous.build + 1
  } else {
    // Independent worktrees should not all issue build 1 for different workers.
    build = 1 + (parseInt(stamp.slice(0, 4), 16) % 16384)
  }
  if (build > 32767) throw new Error("Local Chrome build range exhausted for " + product)
  const staged = new URL(product + ".tmp", directory)
  await writeFile(staged, JSON.stringify({build, stamp}) + "\n", {flag: "wx"})
  await rename(staged, file)
  return build
}
