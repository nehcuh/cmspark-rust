// Isolated installed desktop + dedicated Chrome for Testing. Only create an
// empty QA conversation, open its panel and type the three synthetic drafts.
// No host command, clipboard, send/stop, permission or disclosure automation.
import { wait } from "./installed-chrome-pipe.mjs"

const samples = {
  review: "工单 MX-5816。请用只读文件工具查看当前目录的 export.py。需求是 discount 应减去 7。只用 Markdown 表格回答工单、首行注释的完整 QA 编号、原表达式和正确表达式。",
  followup: "补充工单 NX-9375。请用 Markdown 表格列出首问工单和补充工单，并核对文件首行完整 QA 编号和正确表达式，不再读取文件。",
  draft: "请用只读文件工具查看当前目录的 export.py。目标是让 discount 减去 7。仅为 return 行起草补丁，使用标准统一差异文件头和正确的行号、行数，保留其余内容。",
}
const dialog = '[role="dialog"][aria-label="编程接力 面板"]'
const goal = dialog + ' textarea[placeholder="描述要审查或修改的问题…"]'
const follow = dialog + ' input[placeholder^="继续对编程助手说"]'
const mode = dialog + ' select:has(option[value="propose_diff"])'
const more = 'button[aria-label="更多工具与设置"]'
const fresh = '.cm-header-new[aria-label="新对话"]'
const wide = "button.cm-nav-new"

export function checkInstalledAcp() {
  const args = process.argv.slice(2)
  if (process.env.CMSPARK_TEST_UPGRADE_KIMI === "1") {
    if (process.platform !== "win32" || process.env.CMSPARK_TEST_INSTALLED_ACP !== "1" ||
      !process.env.CMSPARK_TEST_UPGRADE_SETUP || !process.env.CMSPARK_TEST_EXTENSION ||
      process.env.CMSPARK_TEST_REAL_ACP !== "1" || process.env.CMSPARK_TEST_INSTALLED_ACP_AGENT !== "kimi" ||
      args.length !== 7 || args[0].startsWith("--") || args[1] !== "--browser-window" ||
      args[2] !== "--upgrade-from" || args[4] !== "--windows-focus" || args[5] !== "--steps" ||
      !args[6] || args[6].startsWith("--")) throw Error("Use a temporary paired Kimi upgrade workspace")
    return
  }
  const profile = process.env.CMSPARK_TEST_INSTALLED_ACP_PROFILE
  if (profile !== undefined && profile !== "acp-qa")
    throw Error("Use CMSPARK_TEST_INSTALLED_ACP_PROFILE=acp-qa for a dedicated QA browser, or unset it")
  if (process.env.CMSPARK_TEST_INSTALLED_ACP !== "1" ||
    args.slice(0, 3).join(" ") !== "--installed --browser-window --acp" ||
    !(args.length === 3 || (args.length === 5 && args[3] === "--steps" && !args[4].startsWith("--"))))
    throw Error("Use CMSPARK_TEST_INSTALLED_ACP=1 with an isolated installed QA desktop and --installed --browser-window --acp [--steps <new TEMP file>]")
}

// Evaluated in the production panel. No raw text, workspace, conversation or
// account information is logged. Session identity stays in memory for matching.
function inspect({ field, dialog, goal, follow, mode, more, fresh, wide, samples, expected }) {
  const get = selector => document.querySelector(selector)
  const visible = node => !!node?.offsetWidth
  const root = get(dialog)
  const button = (parent, text) => [...(parent?.querySelectorAll("button") ?? [])]
    .some(node => visible(node) && node.textContent.trim() === text)
  const result = {
    pairing: visible(get(field)) && !get(field).closest("details"),
    reconnect: button(document, "重新连接"), panel: visible(root), menu: visible(get(more)),
    first: button(document, "开始第一则对话"), fresh: visible(get(fresh)), wide: visible(get(wide)),
  }
  if (!result.panel) return result
  const turn = root.querySelector("[data-acp-phase]")
  const delivery = root.querySelector("[data-acp-delivery]")
  const agent = [...root.querySelectorAll("label")].find(n => n.textContent.includes("本机 Agent"))?.querySelector("select")
  const content = node => !visible(node) ? "absent" : !node.value ? "empty" :
    Object.keys(samples).find(key => node.value === samples[key]) ?? "edited"
  const only = (text, list) => !text ? "none" : list.includes(text) ? text : "other"
  return {
    ...result,
    native: root.innerText.includes("授权和结果请到桌面核对"),
    create: button(root, "新建对话并继续"), unbound: button(root, "选择…"), bound: button(root, "更换"),
    agent: !!agent?.value && (!expected || agent.value === expected),
    disclosure: !!root.querySelector('input[type="checkbox"]:checked'),
    limited: root.innerText.includes("不附网页或历史对话"),
    mode: only(get(mode)?.value, ["review_readonly","propose_diff"]),
    goal: content(get(goal)), follow: content(get(follow)),
    phase: only(turn?.dataset.acpPhase, ["approval","starting","working","permission","stopping",
      "completed","denied","failed","stopped","rejected","unknown","ended"]),
    delivery: only(delivery?.dataset.acpDelivery, ["waiting","accepted","failed","stopped","rejected","unknown"]),
    retained: turn?.dataset.acpFollowUp === "true" && visible(get(follow)) && !get(follow).disabled,
    session: root.querySelector('select[aria-label="选择本对话编程提案"]')?.value || "",
    apply: button(root, "应用 diff"), separate: root.innerText.includes("应用差异需要另行确认"),
    privateOutput: /QA-\d{4}|amount\s*[+-]\s*7|return amount/.test(turn?.innerText ?? ""),
  }
}

export async function installedAcp({ pipe, panel, dom, tap, field, input, show, desktop }) {
  checkInstalledAcp()
  const config = { field, dialog, goal, follow, mode, more, fresh, wide, samples,
    expected: process.env.CMSPARK_TEST_INSTALLED_ACP_AGENT || "" }
  const inspectUI = () => dom("(" + inspect.toString() + ")(" + JSON.stringify(config) + ")")
  const element = selector => "document.querySelector(" + JSON.stringify(selector) + ")"
  const read = async predicate => wait("ACP view", async () => predicate(await inspectUI()), 5000)
  const completed = new Set()
  let prepared = "", reviewSession = "", observed = false, opened = false
  let created = false, current = "", failed = false, polling = false, closed = false
  const pause = reason => console.log("WAIT", reason)
  const fail = reason => { failed = true; console.log("FAIL", reason) }
  const active = s => ["approval","starting","working","permission","stopping"].includes(s.phase) ||
    ["waiting","accepted"].includes(s.delivery)

  function observe(s, explicit = false) {
    if (closed) return
    const { session, ...summary } = s
    if (explicit) console.log("STATE", JSON.stringify({ ...summary, prepared, observed, passed: [...completed] }))
    if (!prepared || !s.panel || s.pairing) return
    const stage = [prepared, s.phase, s.delivery].join("/")
    if (stage !== current) {
      current = stage
      console.log("ACP", stage)
      if (s.privateOutput) fail("private-result-in-progress")
    }
    if (active(s)) { observed = true; return }
    if (!observed) return
    const isFollow = prepared === "followup"
    const content = isFollow ? s.follow : s.goal
    if (["rejected","denied","stopped","failed","unknown"].includes(s.phase) ||
      ["rejected","stopped","failed","unknown"].includes(s.delivery)) {
      if (content === prepared) {
        observed = false
        console.log("CHECK", prepared, "draft-retained-no-replay-by-driver")
      }
      return
    }
    if (s.phase !== "completed" || s.delivery !== "none" || !session || content === prepared) return
    if (prepared === "review") {
      if (!s.retained) return
      reviewSession = session
    } else if (isFollow) {
      if (!s.retained || session !== reviewSession) return
    } else if (!s.apply || session === reviewSession) return
    completed.add(prepared)
    console.log("PASS", prepared, "side-panel-receipt")
    prepared = ""
    observed = false
  }

  async function open() {
    const s = await inspectUI()
    if (s.pairing) return pause("pair-manually")
    if (s.reconnect) return pause("reconnect-existing-desktop")
    if (!s.panel) {
      if (!s.menu && s.first && !created) {
        await pipe.click(panel, "开始第一则对话")
        created = true
        await read(v => v.menu && !v.first)
      } else if (!s.menu) return pause("open-chat")
      if (!opened && !created && !s.first && (s.fresh || s.wide)) {
        await tap(s.fresh ? fresh : wide)
        created = true
      }
      if (!await dom(element(more) + '?.getAttribute("aria-expanded") === "true"')) await tap(more)
      await wait("coding menu item", () => dom(`[...document.querySelectorAll('[role="menu"] [role="menuitem"]')].some(b => b.offsetWidth && b.textContent.trim() === "编程接力")`))
      await pipe.click(panel, "编程接力")
      await read(v => v.panel)
    }
    const view = await inspectUI()
    if (!view.native) return pause("check-native-pairing")
    if (view.create) {
      if (view.goal !== "empty") return pause("preserve-existing-draft")
      await pipe.click(panel, "新建对话并继续")
      created = true
      await read(v => v.panel && !v.create && (v.bound || v.unbound))
    }
    const ready = await inspectUI()
    if (!opened && (!ready.unbound || ready.session || ready.goal !== "empty"))
      return pause("open-a-new-empty-qa-conversation")
    opened = true
    console.log("PASS panel-open")
    if (!ready.bound) {
      // Reveal the actual control. The user alone chooses and shares a directory.
      const reachable = await dom(`(() => {
        const node = [...${element(dialog)}.querySelectorAll("button")].find(b => b.textContent.trim() === "选择…")
        if (!node || node.disabled) return false
        node.scrollIntoView({ block: "center", behavior: "instant" })
        const r = node.getBoundingClientRect()
        return node.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))
      })()`)
      pause(reachable ? "share-test-folder-manually" : "directory-picker-not-visible")
    }
  }

  async function prepare(name) {
    const s = await inspectUI()
    observe(s)
    if (!opened || !s.panel || s.pairing || !s.native) return pause("open")
    if (prepared || active(s)) return pause("finish-current-step-manually")
    if (Object.keys(samples).find(key => !completed.has(key)) !== name) return pause("check-step-order")
    if (!s.bound) return pause("share-test-folder-manually")
    if (name === "followup") {
      if (!s.retained || s.session !== reviewSession) return pause("need-retained-review")
    } else {
      if (s.retained) return pause("end-session-manually")
      if (!s.agent || !s.limited) return pause("select-shared-test-agent")
      if (s.disclosure) return pause("review-disclosure-manually")
      const choice = name === "draft" ? "propose_diff" : "review_readonly"
      if (s.mode !== choice) {
        if (s.mode === "none") return pause("check-operation-mode")
        await dom(element(mode) + ".focus()")
        if (!await dom("document.activeElement === " + element(mode))) return pause("focus-mode")
        const key = name === "draft" ? "End" : "Home"
        for (const type of ["rawKeyDown","keyUp"])
          await pipe.send("Input.dispatchKeyEvent", { type, key, code: key, windowsVirtualKeyCode: key === "End" ? 35 : 36 }, panel)
        await read(v => v.mode === choice)
      }
      const now = await inspectUI()
      if (now.disclosure || (name === "draft" && !now.separate)) return fail("scope-not-reset")
    }
    const selector = name === "followup" ? follow : goal
    const key = name === "followup" ? "follow" : "goal"
    if ((await inspectUI())[key] !== "empty") return pause("preserve-existing-draft")
    await tap(selector)
    if (!await dom("document.activeElement === " + element(selector) + " && !document.activeElement.value"))
      return pause("focus-empty-composer")
    await pipe.send("Input.insertText", { text: samples[name] }, panel)
    await read(v => v[key] === name && !active(v))
    prepared = name
    observed = false
    console.log("READY", name, "manual-send-and-approval")
  }

  // Watch transient acceptance so a cleared input or an earlier completed
  // session cannot stand in for the new turn. Never retry a user operation.
  const timer = setInterval(async () => {
    if (!prepared || polling || closed) return
    polling = true
    const before = prepared
    try {
      const state = await inspectUI()
      if (before === prepared) observe(state)
    } catch { /* A temporary navigation can be checked again with status. */ }
    finally { polling = false }
  }, 200)
  console.log("WAIT STEPS open review followup draft verify status quit", show ? "show restart" : "")
  try {
    for await (const line of input) {
      const step = line.trim()
      try {
        if (step === "open") await open()
        else if (step === "show" && show) {
          await show()
          console.log("READY test tab")
        } else if (step === "restart" && desktop) {
          const s = await inspectUI()
          if (prepared || active(s) || s.retained) { pause("finish-current-step-manually"); continue }
          await desktop.stop()
          await desktop.start()
          console.log("READY restarted installed app")
        }
        else if (Object.hasOwn(samples, step)) await prepare(step)
        else if (step === "status" || step === "verify" || step === "quit") {
          const s = await inspectUI()
          observe(s, step === "status")
          if (step === "status") continue
          if (active(s) || s.retained) {
            pause(s.retained && !completed.has("followup") ? "followup-or-end-manually" : "wait-or-end-manually")
            continue
          }
          if (step === "quit" && !opened && !prepared && desktop &&
              process.env.CMSPARK_TEST_ACP_LAUNCHER === "1" && !failed) {
            console.log("CLOSED desktop launcher fixture · no side panel submissions tested")
            return
          }
          const done = completed.size === 3 && !failed
          if (!done) pause("not-all-three-receipts-verified")
          else console.log("PASS installed-acp-side-panel-only")
          if (step === "quit") {
            if (!done) process.exitCode = 1
            return
          }
        } else pause("known-step-only")
      } catch (error) {
        fail(error?.message?.startsWith("timeout ") ? "expected-ui-not-ready" : "panel-interaction")
      }
    }
    fail("manual-session-interrupted")
    process.exitCode = 1
  } finally {
    closed = true
    clearInterval(timer)
  }
}
