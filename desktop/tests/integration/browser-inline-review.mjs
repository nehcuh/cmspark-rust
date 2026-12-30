import assert from "node:assert/strict"

const observations = new Set([
  "list_tabs", "get_page_text", "get_visible_page_structure", "get_interactive_snapshot",
  "get_element_info", "wait_for", "scroll", "scroll_to",
])

export function expectsInline(tool, taskWindow = false) {
  return observations.has(tool) || (taskWindow && tool === "create_tab")
}

// Exercise the visible review card. Don't read the private challenge from
// extension storage or send a response in place of the actual button.
export async function inlineReview(read, wait, tool, action = "allow") {
  const root = '[data-testid="browser-inline-review"][data-tool="' + tool + '"]'
  const id = { allow: "approve", deny: "deny", stop: "stop" }[action] || "approve"
  const selector = root + ' [data-testid="browser-inline-' + id + '"]'
  const review = await wait("one-click review " + tool, () => read(`(() => {
    const card = document.querySelector(${JSON.stringify(root)})
    const button = document.querySelector(${JSON.stringify(selector)})
    if (!card?.offsetWidth || !button?.offsetWidth || button.disabled) return
    return { text: card.innerText, code: !!card.querySelector('input[maxlength="6"]') }
  })()`), 15000)
  assert.equal(review.code, false, "ordinary review must not require typing a code")
  assert.match(review.text, /本机模型|远程模型/, "show who receives the observation")
  return { preview: review.text, selector }
}
