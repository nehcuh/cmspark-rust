import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import sharp from "sharp"

// Compare at toolbar size, allowing for platform-specific antialiasing and
// PNG encoders. Check transparency too so a baked-in background is caught.
test("desktop, tray, launcher and Chrome icons match the Mini cat", async () => {
  const dir = "../desktop/assets"
  // Transparent edge pixels can hold arbitrary RGB after a second resize.
  // Compare premultiplied colors and the original alpha channel.
  const sample = async (raster: sharp.Sharp): Promise<Uint8Array> => {
    const data: Uint8Array = await raster.resize(16).ensureAlpha().raw().toBuffer()
    return data.map((v, i) => i % 4 === 3 ? v : Math.round(v * data[i - i % 4 + 3] / 255))
  }
  const source = await sample(sharp(`${dir}/mini.svg`))
  const check = async (image: string | Uint8Array, size: number) => {
    const name = typeof image === "string" ? image : `ICO frame ${size}`
    const raster = sharp(image)
    const { width, height, hasAlpha } = await raster.metadata()
    assert.deepEqual([width, height, hasAlpha], [size, size, true], name)
    const pixels = await sample(raster)
    const error = pixels.reduce((n, channel, i) => n + Math.abs(channel - source[i]), 0)
    assert.ok(error / source.length < 10, name)
  }
  await check("assets/icon.png", 128)
  for (const size of [16, 32, 48, 64, 128]) await check(`assets/icon${size}.png`, size)
  await check(`${dir}/cmspark.png`, 256)
  for (const size of [16, 32, 128, 256, 512]) {
    const base = `${dir}/CMspark.iconset/icon_${size}x${size}`
    await check(base + ".png", size)
    await check(base + "@2x.png", size * 2)
  }
  const ico = readFileSync(`${dir}/cmspark.ico`)
  const header = new DataView(ico.buffer, ico.byteOffset, ico.length)
  const sizes = [16, 24, 32, 48, 64, 128, 256]
  assert.equal(header.getUint32(0, true), 0x10000)
  assert.equal(header.getUint16(4, true), sizes.length)
  for (const [i, size] of sizes.entries()) {
    const entry = 6 + 16 * i
    assert.equal(ico[entry] || 256, size)
    assert.equal(ico[entry + 1] || 256, size)
    const start = header.getUint32(entry + 12, true)
    const end = start + header.getUint32(entry + 8, true)
    assert.ok(end <= ico.length)
    await check(ico.subarray(start, end), size)
  }
})
