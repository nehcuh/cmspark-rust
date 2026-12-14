import { copyFile, cp, mkdir, readFile, writeFile } from "node:fs/promises"

const pkg = new URL("../node_modules/mediabunny/", import.meta.url)
const target = new URL("../build/chrome-mv3-prod/licenses/", import.meta.url)
const { version } = JSON.parse(await readFile(new URL("package.json", pkg), "utf8"))
const license = await readFile(new URL("LICENSE", pkg), "utf8")
const notice = [
  `Mediabunny ${version} (MPL-2.0)`,
  "Copyright (c) 2026-present, Vanilagy and contributors",
  `Source: https://registry.npmjs.org/mediabunny/-/mediabunny-${version}.tgz`,
  "",
  license,
].join("\n")
await mkdir(target, { recursive: true })
await writeFile(new URL("mediabunny.txt", target), notice)
const aac = new URL("../node_modules/@mediabunny/aac-encoder/", import.meta.url)
const aacNotices = new URL("aac-encoder/", target)
const ffmpegRev = (await readFile(new URL("aac-ffmpeg-revision.txt", import.meta.url), "utf8")).trim()
const recipe = await readFile(new URL("README.md", aac), "utf8")
if (!/^[0-9a-f]{40}$/.test(ffmpegRev) || !recipe.includes(`https://github.com/FFmpeg/FFmpeg/commit/${ffmpegRev})`)) {
  throw new Error("FFmpeg release source must match the AAC encoder's build provenance")
}
const extensionVersion = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8")).version
const aacVersion = JSON.parse(await readFile(new URL("package.json", aac), "utf8")).version
await mkdir(aacNotices, { recursive: true })
for (const name of ["LICENSE", "README.md", "licenses", "src"]) {
  await cp(new URL(name, aac), new URL(name, aacNotices), { recursive: true })
}
await writeFile(new URL("SOURCE.txt", aacNotices), [
  `@mediabunny/aac-encoder ${aacVersion} (MPL-2.0), including FFmpeg (LGPL-2.1-or-later).`,
  "The unmodified FFmpeg source used to build the worker is available with this release:",
  `https://github.com/nehcuh/cmspark-rust/releases/download/v${extensionVersion}/ffmpeg-${ffmpegRev}.tar.gz`,
  `Encoder source distribution: https://registry.npmjs.org/@mediabunny/aac-encoder/-/aac-encoder-${aacVersion}.tgz`,
  "README.md includes the FFmpeg and Emscripten revisions, build commands and WASM hash.",
  "The bridge and worker source are in src/. The upstream licenses are in LICENSE and licenses/ffmpeg/.",
  "",
].join("\n"))
await copyFile(new URL("dist/bundles/mediabunny.worker.js", pkg), new URL("../meeting-export-worker.js", target))
const encoder = new URL("../node_modules/@mediabunny/aac-encoder/dist/bundles/", import.meta.url)
for (const name of ["mediabunny-aac-encoder.min.js", "mediabunny-aac-encoder.worker.js"]) {
  await copyFile(new URL(name, encoder), new URL("../" + name, target))
}
