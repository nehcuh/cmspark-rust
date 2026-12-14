import test from "node:test"
import assert from "node:assert/strict"
import { frameMetadata, retryFrames, type VisualRetry } from "../src/sidepanel/voice/meeting-visual-client"
import type { MeetingFrame } from "../src/sidepanel/voice/workbench-recording-store"

const retryId = "0f846ad6-5d48-43e0-9094-c8018414ce97"
function sample(frameId: string): MeetingFrame {
  return { meetingId: "meeting", recordingId: "recording", frameId, timeMs: 500, sha256: "a".repeat(64),
    mime: "image/png", width: 2, height: 3, blob: new Blob(["private-image"]) }
}

test("retry uses the exact original frames in server order and sends only metadata for a new preview", () => {
  const a = sample("a"), b = sample("b")
  const retry: VisualRetry = { retry_id: retryId, frames: [a, b] }
  const found = retryFrames("meeting", retry, [sample("other"), b, a])!
  assert.deepEqual(found.map(f => f.frameId), ["a", "b"])
  const encoded = JSON.stringify(found.map(frameMetadata))
  assert.doesNotMatch(encoded, /base64|blob|private-image|consent_token/)
  assert.match(encoded, /byteLength/)
})

test("missing, changed or ambiguous frames cannot silently reduce the batch", () => {
  const a = sample("a"), b = sample("b")
  const retry: VisualRetry = { retry_id: retryId, frames: [a, b] }
  assert.equal(retryFrames("another", retry, [a,b]), null)
  assert.equal(retryFrames("meeting", retry, [a]), null)
  for (const change of [{ timeMs: 1 }, { recordingId: "changed" }, { sha256: "changed" }]) {
    assert.equal(retryFrames("meeting", retry, [a,{ ...b, ...change }]), null)
  }
  assert.equal(retryFrames("meeting", { ...retry, frames: [a,a] }, [a,b]), null)
  assert.equal(retryFrames("meeting", { ...retry, retry_id: "" }, [a,b]), null)
})
