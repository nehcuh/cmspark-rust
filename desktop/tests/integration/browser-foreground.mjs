import assert from "node:assert/strict"

export const localSearch = '<input type="search" aria-label="Search" autocomplete="off" data-daily-fixture>'
const draft = "local-" + crypto.randomUUID()
export const containsDailyDraft = request => JSON.stringify(request).includes(draft)

// Attach only to our synthetic everyday page, never to a task window. Click and
// type through Chrome, then detach before checking browser debugger ownership.
export async function typeInOriginalTab(send, targetId, originalURL, resume = false) {
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true })
  const call = (method, params) => send(method, params, sessionId)
  try {
    const before = resume ? draft : ""
    const text = resume ? "-continued" : draft
    const point = (await call("Runtime.evaluate", { returnByValue: true, expression: `(() => {
      const input = document.querySelector('input[data-daily-fixture]')
      if (location.href !== ${JSON.stringify(originalURL)} || document.hidden ||
          input?.value !== ${JSON.stringify(before)}) return
      const r = input.getBoundingClientRect()
      const x = r.left + r.width / 2, y = r.top + r.height / 2
      if (document.elementFromPoint(x, y) === input) return {x, y}
    })()` })).result.value
    assert(point, "daily page, search box or existing input changed")
    for (const type of ["mousePressed", "mouseReleased"])
      await call("Input.dispatchMouseEvent", { type, ...point, button: "left", clickCount: 1 })
    if (resume) {
      for (const type of ["rawKeyDown", "keyUp"])
        await call("Input.dispatchKeyEvent", { type, key: "End", code: "End", windowsVirtualKeyCode: 35 })
    }
    await call("Input.insertText", { text })
    assert((await call("Runtime.evaluate", { expression: `
      document.activeElement.matches('input[data-daily-fixture]') &&
      document.activeElement.value === ${JSON.stringify(before + text)}
    ` })).result.value, "the original tab must still accept typing")
  } finally {
    await send("Target.detachFromTarget", { sessionId })
  }
}
