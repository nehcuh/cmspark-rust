import test from "node:test"
import assert from "node:assert/strict"
import { readDesktopMeeting } from "../src/sidepanel/voice/desktop-meeting-share"

test("desktop text never outlives a revoked or disconnected share, including late replies", async () => {
  const prior = (globalThis as any).chrome
  const listeners = new Set<(value: any) => void>()
  let sent: any
  const emit = (value: any) => { for (const fn of listeners) fn(value) }
  ;(globalThis as any).chrome = {
    runtime: {
      onMessage: { addListener(fn: any) { listeners.add(fn) }, removeListener(fn: any) { listeners.delete(fn) } },
      sendMessage(message: any, ack: (result: any) => void) { sent = message; ack({ ok: true }) },
    },
  }
  try {
    for (const mode of ["disconnect", "late", "revoke", "wrong", "untrusted", "expired"]) {
      const shown: any[] = []
      const release = readDesktopMeeting("shared", value => shown.push(value))
      assert.equal(sent.meeting_id,"shared")
      const reply = {
        type: "meeting.get_result", id: sent.id,
        meeting: { id: mode === "wrong" ? "old" : "shared", desktop_read_only: mode !== "untrusted", desktop_expires_in_ms: mode === "expired" ? 0 : 9000,
          transcript: [{ text: "original" }], minutes: { raw_md: "selected" }, private: "never returned" }
      }
      const revoked = { type: "meeting.list_changed", expired_share_id: "shared" }
      if (mode === "late") emit(revoked)
      emit(reply)
      await Promise.resolve()
      if (mode === "disconnect" || mode === "revoke") {
        assert.deepEqual(shown,[{ transcript: "original", minutes: "selected" }])
        emit({type: "meeting.list_changed", expired_share_id: "other"})
        assert.equal(shown.length,1)
        emit(mode === "disconnect" ? {type:"thread.mutation.connection",state:"disconnected"} : revoked)
      } else assert.deepEqual(shown,[null])
      assert.equal(shown.at(-1),null)
      assert.equal(listeners.size,0)
      release()
    }
  } finally { (globalThis as any).chrome = prior }
})
