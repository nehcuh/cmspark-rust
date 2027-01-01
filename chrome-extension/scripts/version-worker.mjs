// Chromium compares the registered extension version before consulting the
// worker URL. Keep the product label, but also identify the actual build.
import { createHash } from "node:crypto"
import { readFile, rename, writeFile } from "node:fs/promises"
import { chromeBuild } from "./chrome-build.mjs"

const root = new URL("../build/chrome-mv3-prod/", import.meta.url)
const file = new URL("manifest.json", root)
const manifest = JSON.parse(await readFile(file, "utf8"))
const entry = manifest.background?.service_worker
if (typeof entry !== "string" || !/^static\/background\/index(?:\.[a-f0-9]{16})?\.js$/.test(entry))
  throw new Error("Unexpected production worker entry")
const input = new URL(entry, root)
const stamp = createHash("sha256").update(await readFile(input)).digest("hex").slice(0, 16)
const next = "static/background/index." + stamp + ".js"
const product = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8")).version
if (manifest.version !== product && manifest.version_name !== product)
  throw new Error("Unexpected Chrome product version")
const build = await chromeBuild(new URL("../.chrome-builds/", import.meta.url), product, stamp, process.env.CMSPARK_CHROME_BUILD)
manifest.version_name = product
manifest.version = product + "." + build
if (entry !== next) {
  await rename(input, new URL(next, root))
  manifest.background.service_worker = next
}
await writeFile(file, JSON.stringify(manifest) + "\n")
