// Mini is the only artwork. Desktop builds consume the committed icons offline.
import { readFile, mkdir, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import sharp from "sharp"

const desktop = fileURLToPath(new URL("../../desktop/assets/", import.meta.url))
const extension = fileURLToPath(new URL("../assets/", import.meta.url))
const source = await readFile(join(desktop, "mini.svg"))
const cache = new Map()

async function png(size) {
  if (!cache.has(size)) {
    // Oversample fine strokes before shrinking so the eyes survive at 16px.
    const image = await sharp(source, { density: Math.max(72, size * 2 * 72 / 256) })
      .resize(size, size).png({ compressionLevel: 9 }).toBuffer()
    cache.set(size, image)
  }
  return cache.get(size)
}

async function windowsIcon() {
  const sizes = [16, 24, 32, 48, 64, 128, 256]
  const header = Buffer.alloc(6 + sizes.length * 16)
  header.writeUInt16LE(1, 2)
  header.writeUInt16LE(sizes.length, 4)
  const parts = [header]
  let offset = header.length
  for (const [index, size] of sizes.entries()) {
    const frame = await png(size)
    const at = 6 + index * 16
    header[at] = header[at + 1] = size === 256 ? 0 : size
    header.writeUInt16LE(1, at + 4)
    header.writeUInt16LE(32, at + 6)
    header.writeUInt32LE(frame.length, at + 8)
    header.writeUInt32LE(offset, at + 12)
    parts.push(frame)
    offset += frame.length
  }
  return Buffer.concat(parts)
}

await mkdir(extension, { recursive: true })
for (const size of [16, 32, 48, 64, 128]) {
  await writeFile(join(extension, `icon${size}.png`), await png(size))
}
await writeFile(join(extension, "icon.png"), await png(128))

if (!process.argv.includes("--extension-only")) {
  const iconset = join(desktop, "CMspark.iconset")
  await mkdir(iconset, { recursive: true })
  for (const size of [16, 32, 128, 256, 512]) {
    const name = `icon_${size}x${size}`
    await writeFile(join(iconset, name + ".png"), await png(size))
    await writeFile(join(iconset, name + "@2x.png"), await png(size * 2))
  }
  await writeFile(join(desktop, "cmspark.png"), await png(256))
  await writeFile(join(desktop, "cmspark.ico"), await windowsIcon())
}
