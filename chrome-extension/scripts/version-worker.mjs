// Chrome may reuse an unpacked extension's previous worker on browser restart
// when only the files at the same installation path were replaced. Give a
// changed bundle a new URL without changing the extension id or profile.
import { createHash } from "node:crypto"
import { readFile, rename, writeFile } from "node:fs/promises"

const root = new URL("../build/chrome-mv3-prod/", import.meta.url)
const file = new URL("manifest.json", root)
const manifest = JSON.parse(await readFile(file, "utf8"))
const entry = manifest.background?.service_worker
if (typeof entry !== "string" || !/^static\/background\/index(?:\.[a-f0-9]{16})?\.js$/.test(entry))
  throw new Error("Unexpected production worker entry")
const input = new URL(entry, root)
const stamp = createHash("sha256").update(await readFile(input)).digest("hex").slice(0, 16)
const next = "static/background/index." + stamp + ".js"
if (entry !== next) {
  await rename(input, new URL(next, root))
  manifest.background.service_worker = next
  await writeFile(file, JSON.stringify(manifest) + "\n")
}
