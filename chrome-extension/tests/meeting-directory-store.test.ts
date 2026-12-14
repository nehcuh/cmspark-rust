import test from "node:test"
import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { meetingDirectoryStore } from "../src/sidepanel/voice/meeting-directory-store"
import {
  listMeetingFrames,
  readMeetingFrame,
  recordingStore,
  removeMeetingRecordings,
  saveMeetingFrame,
  type MeetingFrame,
  type ScreenRecording,
} from "../src/sidepanel/voice/workbench-recording-store"

function installInMemoryIndexedDb() {
  const stores = {
    recordings: new Map<string, any>(),
    chunks: new Map<string, any>(),
    frames: new Map<string, any>(),
  }
  const keyStr = (k: any) => JSON.stringify(k)
  function makeReq(run: () => any) {
    const req: any = { result: undefined, error: null, onsuccess: null, onerror: null }
    queueMicrotask(() => {
      try {
        req.result = run()
        req.onsuccess?.({ target: req })
      } catch (e) {
        req.error = e
        req.onerror?.({ target: req })
      }
    })
    return req
  }
  function makeCursorReq(keys: any[]) {
    const req: any = { result: null, onsuccess: null, onerror: null }
    let idx = 0
    const step = () => {
      if (idx < keys.length) {
        req.result = { key: keys[idx++], continue: () => queueMicrotask(step) }
      } else {
        req.result = null
      }
      req.onsuccess?.({ target: req })
    }
    queueMicrotask(step)
    return req
  }
  function makeObjectStore(name: keyof typeof stores) {
    const map = stores[name]
    return {
      put(val: any) {
        const k = name === "recordings" ? val.id : name === "chunks" ? [val.id, val.sequence] : [val.recordingId, val.frameId]
        map.set(keyStr(k), val)
        return makeReq(() => k)
      },
      add(val: any) {
        const k = name === "recordings" ? val.id : name === "chunks" ? [val.id, val.sequence] : [val.recordingId, val.frameId]
        map.set(keyStr(k), val)
        return makeReq(() => k)
      },
      get(k: any) { return makeReq(() => map.get(keyStr(k))) },
      getAll(bound?: any) {
        return makeReq(() => Array.from(map.values()).filter((v) => !bound || v.id === bound?.lower?.[0]))
      },
      delete(k: any) {
        return makeReq(() => {
          if (k && typeof k === "object" && "lower" in k) {
            const prefix = k.lower[0]
            for (const [mk, mv] of map) {
              if ((mv.recordingId ?? mv.id) === prefix) map.delete(mk)
            }
          } else {
            map.delete(keyStr(k))
          }
          return undefined
        })
      },
      index(idxName: string) {
        return {
          getAll(val: any) {
            return makeReq(() => Array.from(map.values()).filter((v) => (idxName === "meeting" ? v.meetingId === val : true)))
          },
          getKey(pair: [string, string]) {
            return makeReq(() => {
              for (const v of map.values()) {
                if (idxName === "digest" && v.recordingId === pair[0] && v.sha256 === pair[1]) return [v.recordingId, v.frameId]
              }
              return undefined
            })
          },
          openKeyCursor(bound: any) {
            const mid = bound?.lower?.[0]
            const keys = Array.from(map.values())
              .filter((v) => v.meetingId === mid)
              .map((v) => [v.meetingId, v.byteSize])
            return makeCursorReq(keys)
          },
        }
      },
    }
  }
  const db: any = {
    onversionchange: null,
    close() {},
    createObjectStore() { return { createIndex() {} } },
    transaction() {
      const tx: any = {
        error: null,
        onerror: null,
        onabort: null,
        oncomplete: null,
        abort() { tx.onabort?.() },
        objectStore(name: keyof typeof stores) { return makeObjectStore(name) },
      }
      setTimeout(() => tx.oncomplete?.(), 5)
      return tx
    },
  }
  const prevIdb = (globalThis as any).indexedDB
  const prevRange = (globalThis as any).IDBKeyRange
  ;(globalThis as any).IDBKeyRange = { bound: (lower: any, upper: any) => ({ lower, upper }) }
  ;(globalThis as any).indexedDB = {
    open() {
      const req: any = { result: db, onupgradeneeded: null, onsuccess: null, onerror: null }
      queueMicrotask(() => req.onsuccess?.({ target: req }))
      return req
    },
  }
  return () => {
    ;(globalThis as any).indexedDB = prevIdb
    ;(globalThis as any).IDBKeyRange = prevRange
  }
}

test("directory store sends the video in order and does not keep a browser copy", async () => {
  const sent: any[] = []
  const store = meetingDirectoryStore(async message => {
    sent.push(message)
    if (message.type === "meeting.video.append") {
      return { type: "meeting.video.appended", offset: Number(message.offset) + atob(String(message.data)).length }
    }
    return { type: "meeting.video.opened" }
  }, "mtg_abc", "11111111-1111-4111-8111-111111111111")
  await store.save({ id: "row", started: 0, mime: "video/webm", chunks: 0, bytes: 0, elapsedMs: 0, state: "open", detail: "" })
  const next = await store.append({ id: "row", started: 0, mime: "video/webm", chunks: 0, bytes: 0, elapsedMs: 0, state: "open", detail: "" }, new Blob(["hello"]), 1000)
  assert.equal(next.bytes, 5)
  await store.save({ ...next, state: "complete", detail: "" })
  assert.deepEqual(sent.map(item => item.type), ["meeting.video.open", "meeting.video.append", "meeting.video.finish"])
  assert.equal(sent[1].offset, 0)
  assert.equal(atob(sent[1].data), "hello")
  assert.equal(sent[2].offset, 5)
  assert.equal(sent[2].partial, false)
})

test("G-013: directory-backed recording owns frames without appearing in legacy recordingStore.list()", async () => {
  const restore = installInMemoryIndexedDb()
  try {
    const meetingId = "mtg_dir_frames"
    const recordingId = "cap_dir_1"
    const store = meetingDirectoryStore(async () => ({ type: "meeting.video.opened" }), meetingId, recordingId)
    const openRow: ScreenRecording = {
      id: recordingId, meetingId, started: 1000, mime: "video/webm", chunks: 0, bytes: 0, elapsedMs: 0, state: "open", detail: "",
    }
    await store.save(openRow)

    // Must NOT pollute legacy browser recordings list.
    assert.deepEqual(await recordingStore.list(meetingId), [])

    // Real saveMeetingFrame (unmocked!) must succeed while open.
    const blob = new Blob([new Uint8Array([1, 2, 3, 4])], { type: "image/jpeg" })
    const digest = await crypto.subtle.digest("SHA-256", await blob.arrayBuffer())
    const sha256 = Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("")
    const frame: MeetingFrame = {
      frameId: "f1", meetingId, recordingId, timeMs: 500, width: 640, height: 360, mime: "image/jpeg", sha256, blob,
    }
    assert.equal(await saveMeetingFrame(frame), "saved")

    // Finish recording -> late frames rejected as "closed", saved frame still readable.
    await store.save({ ...openRow, state: "complete", elapsedMs: 2000 })
    assert.equal(await saveMeetingFrame({ ...frame, frameId: "f2", sha256: "0".repeat(64) }), "closed")
    const listed = await listMeetingFrames(meetingId)
    assert.equal(listed.length, 1)
    assert.equal(listed[0].frameId, "f1")
    const verified = await readMeetingFrame(meetingId, listed[0])
    assert.equal(verified?.frameId, "f1")

    // Deleting meeting removes both owner row and frames.
    await removeMeetingRecordings(meetingId)
    assert.deepEqual(await listMeetingFrames(meetingId), [])
  } finally {
    restore()
  }
})

test("G-013 review fix: failed meeting.video.finish still closes IndexedDB owner row in finally", async () => {
  const restore = installInMemoryIndexedDb()
  try {
    const meetingId = "mtg_dir_fail"
    const recordingId = "cap_dir_fail_1"
    const store = meetingDirectoryStore(async (msg) => {
      if (msg.type === "meeting.video.finish") throw new Error("disconnected")
      return { type: "meeting.video.opened" }
    }, meetingId, recordingId)
    const openRow: ScreenRecording = {
      id: recordingId, meetingId, started: 1000, mime: "video/webm", chunks: 0, bytes: 0, elapsedMs: 0, state: "open", detail: "",
    }
    await store.save(openRow)
    let failed = false
    try { await store.save({ ...openRow, state: "partial", elapsedMs: 500 }) } catch { failed = true }
    assert.equal(failed, true)
    const blob = new Blob([new Uint8Array([9, 8, 7, 6])], { type: "image/jpeg" })
    const digest = await crypto.subtle.digest("SHA-256", await blob.arrayBuffer())
    const sha256 = Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("")
    assert.equal(await saveMeetingFrame({
      frameId: "late1", meetingId, recordingId, timeMs: 600, width: 640, height: 360, mime: "image/jpeg", sha256, blob,
    }), "closed")
  } finally {
    restore()
  }
})

test("negotiated verification repeats only the identical finish until a matching terminal receipt", async () => {
  const row: ScreenRecording = { id: "recording", started: 0, mime: "video/webm", chunks: 0,
    bytes: 0, elapsedMs: 2600, state: "open", detail: "" }
  const sent: Record<string, unknown>[] = []
  const reply = { v: 1, id: "meeting", capture_id: row.id, verification_contract: 1 }
  const store = meetingDirectoryStore(async (frame, timeout) => {
    assert.equal(timeout, 20_000)
    if (frame.type === "meeting.video.open") return { ...reply, type: "meeting.video.opened" }
    if (frame.type === "meeting.video.append") return { ...reply, type: "meeting.video.appended", offset: 5 }
    sent.push(frame)
    if (sent.length === 1) return { ...reply, type: "meeting.video.verifying" }
    return { ...reply, type: "meeting.video.finished", partial: false }
  }, reply.id, row.id)
  await store.save(row)
  const final = await store.append(row, new Blob(["hello"]), row.elapsedMs)
  await store.save({ ...final, state: "complete" })
  assert.equal(sent.length, 2)
  assert.equal(sent[0].offset, 5)
  assert.equal(sent[0].verification_contract, 1)
  assert.deepEqual(sent[0], sent[1])
})

test("an incorrect capture, progress downgrade or partial receipt cannot finish a negotiated recording", async () => {
  const row: ScreenRecording = { id: "recording", started: 0, mime: "video/webm", chunks: 0,
    bytes: 0, elapsedMs: 2600, state: "open", detail: "" }
  const base = { v: 1, id: "meeting", capture_id: row.id, verification_contract: 1 }
  for (const mismatch of [{ capture_id: "other" }, { verification_contract: undefined }, { partial: true }, { type: "unrelated" }]) {
    const store = meetingDirectoryStore(async frame => frame.type === "meeting.video.open"
      ? { ...base, type: "meeting.video.opened" }
      : { ...base, type: "meeting.video.finished", partial: false, ...mismatch }, base.id, row.id)
    await store.save(row)
    const rejected = await store.save({ ...row, state: "complete" }).then(() => false, () => true)
    assert.equal(rejected, true)
  }
})

function walkTsFiles(dir: string, out: string[] = []): string[] {
  if (!fs.existsSync(dir)) return out
  for (const name of fs.readdirSync(dir) as unknown as string[]) {
    const full = path.join(dir, name)
    if (fs.statSync(full).isDirectory()) walkTsFiles(full, out)
    else if (name.endsWith(".ts") || name.endsWith(".tsx")) out.push(full)
  }
  return out
}

function validateSingleDesktopCaptureGuard(rootDir: string, extraDupFile = false, injectedRef?: { file: string; content: string }): string[] {
  const errs: string[] = []
  const legacyPath = path.join(rootDir, "src/background/desktop-capture-guard.ts")
  if (extraDupFile || fs.existsSync(legacyPath)) {
    errs.push("Duplicate background/desktop-capture-guard.ts must not exist; import sidepanel/voice/desktop-capture-guard")
  }
  const canonicalPath = path.join(rootDir, "src/sidepanel/voice/desktop-capture-guard.ts")
  if (!fs.existsSync(canonicalPath)) {
    errs.push("Canonical sidepanel/voice/desktop-capture-guard.ts missing")
  }
  const scanFiles = [
    ...walkTsFiles(path.join(rootDir, "src")),
    ...walkTsFiles(path.join(rootDir, "tests")),
  ]
  const checkText = (file: string, text: string) => {
    if (file.endsWith("meeting-directory-store.test.ts")) return
    if (/background\/desktop-capture-guard/.test(text)) {
      errs.push(`Forbidden reference to deleted background/desktop-capture-guard in ${file}`)
    }
    if (!file.includes(path.join("sidepanel", "voice")) && /["']\.\/desktop-capture-guard["']/.test(text)) {
      errs.push(`Forbidden relative ./desktop-capture-guard outside sidepanel/voice in ${file}`)
    }
  }
  for (const file of scanFiles) checkText(file, fs.readFileSync(file, "utf8"))
  if (injectedRef) checkText(injectedRef.file, injectedRef.content)
  return errs
}

test("Batch 072 Deletion Test: single desktop-capture-guard SoT & real repo scan + negative checks", () => {
  const root = process.cwd()
  assert.deepEqual(validateSingleDesktopCaptureGuard(root), [])
  // Intentional violations must be rejected
  assert.ok(validateSingleDesktopCaptureGuard(root, true).length > 0)
  assert.ok(validateSingleDesktopCaptureGuard(root, false, { file: "src/background/foo.ts", content: 'import { x } from "./desktop-capture-guard"' }).length > 0)
  assert.ok(validateSingleDesktopCaptureGuard(root, false, { file: "tests/foo.test.ts", content: 'import { x } from "../src/background/desktop-capture-guard"' }).length > 0)
})
