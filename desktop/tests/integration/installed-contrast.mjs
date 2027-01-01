// host-chrome.mjs --installed --blind-pilot --contrast-pilot [--steps <fresh TEMP file>]
// Pair the isolated installation (127.0.0.1:19733/v1), then paste, smoke, transfer, guard, quit.
import { createHash } from "node:crypto"
import { wait } from "./installed-chrome-pipe.mjs"

export const model = "cmspark-p22-local"
const target = "http://127.0.0.1:1234/v1/chat/completions"
let pending, halted

function halt(reason) {
  halted ??= reason
  throw Error(halted)
}

// Claim exactly one new text turn. Never forward provider headers, tool definitions
// or any other request options from the installed desktop.
export async function receive(request) {
  const step = pending
  const { messages } = request
  const left = step?.deadline - performance.now()
  if (halted || !step?.sending || step.claimed || left <= 0 || request.model !== model ||
      request.tools?.length || request.functions?.length || !Array.isArray(messages) ||
      messages.at(-1)?.role !== "user" || messages.at(-1).content !== step.prompt ||
      messages.some((m,i) => m?.role !== (i === messages.length-1 ? "user" : "system") ||
        typeof m.content !== "string" || Object.keys(m).length !== 2) ||
      /judgeOnly|OTHER-9135|LOOPBACK_VISIBLE_TEXT|SECOND_VISIBLE_TEXT|allowedByBranch|neverShare/.test(JSON.stringify(messages)))
    halt("unexpected, repeated or non-isolated request")
  step.claimed = true
  const systemHash = createHash("sha256").update(JSON.stringify(messages.slice(0,-1))).digest("hex")
  try {
    const response = await fetch(target, {
      method:"POST", redirect:"error", signal:AbortSignal.timeout(Math.ceil(left)),
      headers:{"Content-Type":"application/json"},
      body:JSON.stringify({model, messages, stream:false, temperature:0.2,
        seed:step.seed, max_tokens:step.cap, reasoning_effort:"none"})
    })
    if (!response.ok) throw Error("model HTTP error")
    const result = await response.json()
    const {prompt_tokens:input, completion_tokens:output} = result.usage ?? {}
    if (![input,output].every(n => Number.isInteger(n) && n >= 0) || input + output > 8192 || output > step.cap)
      halt("unverifiable usage or exceeded budget")
    const {message, finish_reason:finish} = result.choices[0]
    const text = message.content ?? ""
    if (message.tool_calls?.length || message.function_call || message.refusal ||
        typeof text !== "string" || !["length","stop"].includes(finish))
      throw Error("invalid response")
    step.result = {text, input, output, finish, systemHash, textOnly:step.textOnly}
    // A metered stop without content is a real empty answer. The visible
    // notice must never be used as its draft or as the scored response.
    step.display = finish === "length" ? "本步输出达到长度上限，中间稿可能不完整。" :
      text.trim() ? text : "本步已结束，模型没有返回文字。"
  } catch (error) {
    step.failure = halted || (error.name === "TimeoutError" ? "timeout" : "model error")
    step.display = "本次试验未生成完整结果。"
  }
  return {content:step.display, fixtureLabel:"metered"}
}

export function pilotSteps({steps, pipe, panel, page, dom, tap, visible, idle, compose, outcomes, pass, chip}) {
  const rows = ".cm-chat-content .cmspark-msg-row"
  const textOnly = '[data-testid="page-text-only"]'
  async function startChat() {
    await pipe.send("Target.activateTarget", {targetId:page.targetId})
    if (await pipe.buttons(panel, "开始第一则对话")) await pipe.click(panel, "开始第一则对话")
    else {
      if (await visible(".cm-thread-manager-trigger")) await tap(".cm-thread-manager-trigger")
      else {
        if (!await visible("[data-open-thread-manager]")) await tap(".cm-navigation-toggle")
        await tap("[data-open-thread-manager]")
      }
      await tap('.cm-history-panel button[title="新建对话"]')
    }
    await wait("empty chat with tools off", async () => !await visible(".cm-history-panel") &&
      !await pipe.buttons(panel, "开始第一则对话") && await visible("textarea") && !await visible(rows) &&
      await dom('!document.hidden && document.querySelector("textarea").value===""') &&
      (await chip()).includes("工具未开启") && await idle())
  }

  async function ask({prompt, cap, seed, timeoutMs}) {
    if (halted || pending || !prompt?.trim() || !Number.isInteger(cap) || cap <= 0 || cap > 8192 ||
        !Number.isInteger(seed) || !Number.isFinite(timeoutMs) || timeoutMs <= 0)
      halt("invalid or concurrent pilot call")
    const deadline = performance.now() + timeoutMs
    const index = outcomes.length
    const step = pending = {prompt, cap, seed, deadline, textOnly:false}
    try {
      await startChat()
      if (halted || performance.now() >= deadline) halt("timeout")
      step.sending = true
      await compose(prompt)
      await wait("visible assistant reply", async () => {
        if (halted || outcomes.length > index + 1) halt("unexpected response")
        if (!step.claimed && !step.textOnly && await visible(textOnly)) {
          if (!await dom('document.querySelector("textarea")?.value === ' + JSON.stringify(prompt)))
            halt("unexpected text-only draft")
          step.textOnly = true
          await tap(textOnly)
        }
        if (!step.claimed && await dom('document.body.innerText.includes("已识别网页请求")'))
          halt("text question routed to browser approval")
        if (outcomes.length !== index + 1 || !await idle()) return false
        if (outcomes[index] !== "metered" || !step.display) halt("unmatched response")
        // Check the assistant's own row. The prompt can quote the same words.
        const fragment = step.display.match(/[\p{L}\d]{3,}/u)?.[0] ?? step.display.trim().slice(0,2)
        return dom(`!document.hidden && document.querySelectorAll("${rows}").length===2 &&
          document.querySelector("${rows}[data-role=assistant]")?.innerText.includes(${JSON.stringify(fragment)})`)
      }, deadline - performance.now())
      if (halted || performance.now() > deadline) halt("timeout")
    } catch {
      halt(performance.now() >= deadline ? "timeout" : "side panel check failed")
    } finally {
      pending = undefined
    }
    if (step.failure) throw Error(step.failure)
    return step.result
  }

  let phase = "paste"
  const paste = steps.get("paste")
  steps.delete("status")
  steps.set("paste", async () => {
    if (phase !== "paste") halt("unexpected pairing step")
    await paste()
    phase = "smoke"
  })
  steps.set("smoke", async () => {
    if (phase !== "smoke") halt("unexpected warm-up")
    phase = "running"
    const result = await ask({prompt:"仅回复中文三个字：已就绪", cap:320, seed:22700, timeoutMs:35000})
    if (result.finish !== "stop" || !result.text.includes("已就绪")) halt("warm-up failed")
    phase = "transfer"
    pass("visible warm-up and token usage outside the score")
  })
  steps.set("transfer", async () => {
    if (halted || phase !== "transfer") halt("unexpected transfer")
    phase = "running"
    const { runInstalled } = await import("./pilot-contrast.mjs")
    await runInstalled(ask)
    if (halted || pending) halt("unfinished transfer")
    phase = "guard"
    pass("transfer complete with all assigned attempts")
  })
  steps.set("guard",async ()=>{
    if (halted || phase !== "guard") halt("unexpected permission check")
    phase = "done"
    await startChat()
    const index = outcomes.length
    const question = "请读取当前网页并告诉我验收标记"
    await compose(question)
    await wait("page request still requires a choice",async () =>
      await visible('[data-testid="page-confirm-each"]') && await visible(textOnly))
    if (index !== outcomes.length || !await dom('document.querySelector("textarea").value === '+JSON.stringify(question)) ||
        !(await chip()).includes("工具未开启")) halt("page request bypassed the choice")
    pass("an actual page request retained its draft and offered a choice without sending")
  })
}
