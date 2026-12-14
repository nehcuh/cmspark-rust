import assert from "node:assert/strict"
import test from "node:test"
import { chatSurface } from "../src/sidepanel/utils/chat-surface"
import { emptyStateCopy } from "../src/sidepanel/empty-state-copy"

const state = {
  config: { native_approval_policy: "manual" },
  connectionState: "connected",
  configHydratedFromCompanion: true,
  nativeChat: { protocol: "gemini", ready: true, authorized: true, model_name: "remote-chat" },
} as const

test("a bound local profile takes precedence over the desktop's remote connection", () => {
  const remote = chatSurface(state, {})
  assert.equal(remote.mode, "remote")
  assert.equal(remote.label, "remote-chat")
  const local = chatSurface(state, { profile_id: "profile" })
  assert.equal(local.mode, "profile")
  assert.doesNotMatch(JSON.stringify(local), /remote-chat/)
  for (const mode of ["profile", "local"] as const) {
    const copy = emptyStateCopy("chat", "example", mode)
    assert.match(copy.pageChip!, /example/)
    assert.ok(copy.items.some(it => it.kind === "fill" && it.fill.includes("页面")))
  }
})

test("only local or legacy routes invite page operations, including during reconnection", () => {
  const { nativeChat } = state
  const routes = [
    chatSurface({ ...state, connectionState: "disconnected" }),
    chatSurface({ ...state, configEpochInvalid: true }),
    chatSurface({ ...state, nativeChat: undefined }),
    chatSurface({ ...state, nativeChat: { ...nativeChat, authorized: false, ready: false, model_name: "" } }),
    chatSurface({ ...state, nativeChat: { ...nativeChat, authorized: false } }),
    chatSurface(state),
  ]
  assert.deepEqual(routes.map(r => r.mode), ["offline", "unknown", "unknown", "setup", "grant", "remote"])
  for (const route of routes) {
    const copy = emptyStateCopy("browser", "private-title", route.mode)
    assert.equal(copy.pageChip, null)
    assert.doesNotMatch(JSON.stringify(copy.items), /页面|当前页|private-title/)
    if (route.mode === "remote") assert.ok(copy.items.every(it => it.kind === "fill"))
    else assert.equal(copy.items.length, 0)
  }
})
