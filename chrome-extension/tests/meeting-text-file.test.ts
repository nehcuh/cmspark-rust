import test from "node:test"
import assert from "node:assert/strict"
import { readMeetingText } from "../src/sidepanel/voice/meeting-text-file"

test("meeting file reader accepts complete UTF-8 text and never submits a partial transcript", async () => {
  const ok = "甲：测试\r\n\r\n乙：检查标点。"
  assert.equal(await readMeetingText(new File([ok], "meeting.MD")), ok)
  assert.equal((await readMeetingText(new File(["文".repeat(80_000)], "notes.txt"))).length, 80_000)
  let opened = false
  const tooBig = { name: "large.md", size: 320_001, arrayBuffer() { opened = true } } as unknown as File
  for (const file of [
    tooBig,
    new File(["text"], "notes.pdf"),
    new File([" \r\n"], "notes.md"),
    new File(["text\0hidden"], "notes.txt"),
    new File([new Uint8Array([0xff, 0x01])], "notes.txt"),
    new File(["文".repeat(80_001)], "notes.txt"),
  ]) {
    const saved = await readMeetingText(file).then(() => true, () => false)
    assert.equal(saved, false)
  }
  assert.equal(opened, false)
})
