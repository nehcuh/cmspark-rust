// Chrome for Testing. Use the actual extension UI and approve in the installed
// desktop. No protocol calls to the workspace.
// Run with host-chrome.mjs --installed --fleet. For a focused rerun, use
// --progress-only or --fleet --materials-only. Both require paste ask manual.
//
// paste ask manual fleet-progress
// --progress-only: stop the isolated desktop, offline-fleet, restart the
// same installation and workspace, rejoin-fleet, quit. Keep Chrome open.
// With --progress-only --retry-step, run retry-step after rejoin-fleet
// and before quit. Wait for each manual approval prompt separately.
// --progress-only --drop-approval instead: paste ask manual pending-plan
// Leave the plan unapproved, exit the isolated desktop, offline-plan,
// restart the same desktop and workspace, rejoin-plan, quit.
// --fleet continues in a fresh conversation:
// import-materials review-materials check-conflict block-conflict
// prepare-s7 review-s7 check-complete fleet-a fleet-b fleet-c fleet-d
// fleet-finish (leave the approval pending) revise (now act on the old approval)
// check-stale recheck check-mismatch block-mismatch quit
// Positive control: --fleet --materials-only --confirm-finish in a fresh
// workspace. At fleet-finish approve the unchanged board, then quit.
// Wait for each WAIT desktop line before approving the corresponding tool.
// With --fleet --materials-only --combine-handback, select 启动并允许收取一次
// on A/B/C/D launches only. Collection is still requested explicitly.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

const strip = 'button[title^="查看子任务 · "]'
const list = '[data-fleet-worker-list]'
const board = '.cm-context-panel[data-panel="board"]'
const progress = board + ' [role="progressbar"][aria-label="已完成步骤"]'
const card = board + ' [aria-label="当前材料核对"]'
const details = '.cm-chat-content [role="status"] + details'
const offline = "分工进度 · 已断线，只读"
const offlineBoard = "连接已断开。重连后将重新核对任务板。"
const counts = "1 项已中断 · 1 项待读取结果"
const pass = label => console.log("PASS", label)
const selector = css => "document.querySelector(" + JSON.stringify(css) + ")"

export function installFleetUI(steps, { panel, pipe, dom, tap, visible, contains, compose, outcomes }, model) {
  const button = label => pipe.click(panel, label)
  const text = css => dom(selector(css) + '?.innerText?.replace(/\\s+/g," ") || ""')
  const closed = () => dom('!document.querySelector(\'button[title="停止本轮"]\') && !document.querySelector("textarea")?.placeholder?.includes("纠偏")')
  const nav = ".cm-nav-tools > summary"
  async function closeBoard() {
    const close = '.cm-context-panel button[aria-label="收起面板"]'
    if (await visible(close)) await tap(close)
    await wait("closed task board", async () => !await visible(".cm-context-panel"))
  }
  async function navigation() {
    if (!await visible(nav)) await tap('button[aria-label="打开工作区导航"]')
    await wait("workspace navigation", () => visible(nav))
  }
  async function openBoard(done, count = 4) {
    if (!await visible(board)) {
      await navigation()
      if (!await visible(".cm-nav-tools[open] > summary")) await tap(nav)
      await tap('.cm-nav-tools button[title^="跟踪对话"]')
    }
    await wait("task board " + done + "/" + count, () =>
      visible(progress + '[aria-valuenow="' + done + '"][aria-valuemax="' + count + '"]'), 12000)
  }
  const progressOnly = process.argv.includes("--progress-only")
  const dropApproval = process.argv.includes("--drop-approval")
  const retryStep = process.argv.includes("--retry-step")
  const materialsOnly = process.argv.includes("--materials-only")
  const confirmFinish = process.argv.includes("--confirm-finish")
  const { combined } = model
  assert(!combined || (process.argv.includes("--fleet") && materialsOnly),
    "--combine-handback in the fleet flow requires --fleet --materials-only")
  assert(!confirmFinish || materialsOnly, "--confirm-finish requires --materials-only")
  assert(!(progressOnly && materialsOnly), "Choose a single installed flow")
  assert(!dropApproval || progressOnly, "--drop-approval requires --progress-only")
  assert(!retryStep || (progressOnly && !dropApproval), "--retry-step requires the normal --progress-only flow")
  if (progressOnly) {
    for (const name of steps.keys()) if (!["paste", "ask", "manual", "status"].includes(name)) steps.delete(name)
  }

  let flight, stage
  const finished = new Set()
  // Count observed A–D tool prompts and the final close separately from
  // pairing, input grants and the earlier material checks. Retries resume a label.
  const approvals = new Set()
  const handbacks = new Set()
  const rows = () => dom('[...document.querySelectorAll(' + JSON.stringify(list + " li") + ')].map(e=>e.innerText)')
  const fleetActions = ["查看现有摘录", "暂不合并", "合并暂存结果", "停止并暂停", "解除暂停", "查看结果摘录",
    "进入子任务", "继续等待", "接手任务板", "停止任务板", "交还编辑权", "停止跟踪", "合并到报告", "重新读取待核对报告"]
  const actions = [...fleetActions, "确认导入", "保存", "刷新", "取消"]
  const enabled = labels => dom(JSON.stringify(labels) +
    '.filter(t=>[...document.querySelectorAll("button:enabled")].some(e=>e.offsetWidth && e.innerText.trim()===t))')
  const hints = ["待复核", "待读取结果", "已中断", "查看各项结果", "运费核对", "库存核对", "待确认启动",
    "分析助手", "已暂停", "已失效", "未通过本机请求核对", "待确认结束", "已变化", "审核", "批准",
    "暂未合并", "1 份可读", "1 项中断", "需复核", "未连接", "请在桌面", "授权", "等待", "失败", "过期",
    offline, offlineBoard, "上次同步", counts, "已保存配对。", "当前只读。"]
  async function diagnose() {
    // Allowlisted markers, never print the transcript, fixture IDs or input.
    console.log("FLEET", {
      stage, completed: finished.size, waiting: flight?.next.name, proposed: !!flight?.next.proposed,
      responses: flight && (outcomes.length - flight.index),
      disconnected: dropApproval ? await contains("已保存配对。") : model.disconnected(),
      ready: await closed(), strip: await visible(strip), list: await visible(list), members: (await rows()).length,
      board: await visible(board), done: await dom(selector(progress) + '?.getAttribute("aria-valuenow")'),
      actions: await enabled(actions), requests: outcomes.length, pendingApproval: await visible("[data-minimal-confirm]"),
      hints: await dom(JSON.stringify(hints) + '.filter(t=>document.body.innerText.includes(t))'),
    })
  }
  const status = steps.get("status")
  steps.set("status", async () => {
    await status()
    await diagnose()
  })
  function command(name, fn) {
    steps.set(name, async () => {
      stage = name
      const heartbeat = setInterval(() => diagnose().catch(() => {}), 25000)
      try { await fn() }
      catch (error) {
        const location = error.stack?.match(/^\s+at .*?(installed-(?:fleet(?:-steps)?|materials)\.mjs:\d+:\d+)/m)
        console.error("FAIL checkpoint", stage, location?.[1],
          "repeat", name, "to inspect/resume; failure retained")
        await diagnose().catch(() => {})
        throw error
      } finally { clearInterval(heartbeat) }
    })
  }
  // Resume completed substeps when a slow desktop approval or a panel refresh
  // runs past the wait. The outer runner still records the first failure.
  async function once(label, fn) {
    if (finished.has(label)) return
    stage = label
    await fn()
    finished.add(label)
  }
  if (dropApproval) {
    const notice = "[data-minimal-confirm]"
    let cockpitUrl, cockpit
    // Check only the visible approval heading and controls. Never read the
    // challenge, preview or the extension's private confirmation queue.
    async function cockpitPending() {
      const target = await pipe.findTarget(cockpitUrl)
      if (!target) return false
      try {
        if (cockpit?.id !== target.targetId)
          cockpit = { id: target.targetId, session: await pipe.attach(target.targetId) }
        return await pipe.read(cockpit.session,
          '[...document.querySelectorAll("section > div:first-child > span:first-child")].some(e => e.offsetWidth && e.innerText.includes("cooperation_plan"))')
      } catch {
        cockpit = undefined
        return undefined // A closing popup is not proof of clearance until it disappears.
      }
    }
    function noReplay() {
      assert.deepEqual(outcomes.slice(flight.index), ["cooperation_plan"],
        "only the initial plan proposal may reach the model")
    }
    async function cleared() {
      noReplay()
      return !await visible(notice) && !await pipe.buttons(panel, "前往确认台") &&
        await cockpitPending() === false && !(await text(".cm-chat-content")).includes(flight.next.answer)
    }
    command("pending-plan", () => once("pending-plan", async () => {
      if (!flight) {
        await closeBoard()
        assert(await closed() && !await visible(notice) && await contains("真实侧栏应答"))
        cockpitUrl = await dom('new URL("tabs/cockpit.html", location.href).href')
        const next = model.begin("plan")
        flight = { next, index: outcomes.length }
        console.log("WAIT 如需授权本轮输入，请核对后处理。保留协作计划审批，不要批准或拒绝")
        await compose(next.prompt)
      }
      await wait("model proposed the plan", () => outcomes.length > flight.index, 95000)
      noReplay()
      await wait("pending plan in side panel and confirmation center", async () =>
        await visible(notice) && (await text(notice)).includes(flight.next.name) &&
        await pipe.buttons(panel, "前往确认台") && await cockpitPending(), 12000)
      noReplay()
      pass("one plan proposed, still awaiting approval on both Chrome surfaces")
      console.log("WAIT 保留 Chrome 和待审批计划，完全退出隔离桌面端后执行 offline-plan")
    }))
    command("offline-plan", () => once("offline-plan", async () => {
      assert(finished.has("pending-plan"))
      const offline = async () => await contains("已保存配对。") && await cleared()
      await wait("saved pairing disconnected and both approval surfaces cleared", offline, 30000)
      await delay(3250) // Include the next side-panel connection poll.
      assert(await offline())
      pass("offline with saved pairing, pending plan cleared without a tool receipt")
      console.log("WAIT 保留原配对，重新启动同一安装版和工作区，执行 rejoin-plan")
    }))
    command("rejoin-plan", () => once("rejoin-plan", async () => {
      assert(finished.has("offline-plan"))
      const connected = async () => !await contains("已保存配对。") &&
        await visible("textarea:enabled") && await closed() &&
        (await text(".cm-chat-content")).includes("真实侧栏应答") && await cleared()
      await wait("original conversation reconnected without the pending plan", connected, 55000)
      await delay(4200)
      assert(await connected())
      noReplay()
      model.end()
      flight = undefined
      pass("P0.7 original pairing and chat restored, no stale plan approval or model replay")
    }))
    return
  }
  async function run(type, key, prompt) {
    const label = [type, key].filter(Boolean).join("-")
    await once(label, async () => {
      if (!flight) {
        await closeBoard()
        await wait("ready composer for " + type, closed)
        const next = model.begin(type, key, prompt)
        flight = { label, index: outcomes.length, next }
        console.log("WAIT", label, "如要求授权本轮输入，先核对桌面提示")
        await compose(next.prompt)
      }
      // Once submitted, never send the same question again on a retry.
      assert.equal(flight.label, label, "finish pending action first")
      const { next, index } = flight
      await wait("tool offered " + next.name, () => outcomes.length > index, 95000)
      assert.equal(outcomes[index], next.name)
      const covered = combined && type === "collect"
      const material = ["A", "B", "C", "D"].includes(key)
      const closing = type === "confirm" || type === "finish"
      const pendingApproval = async () => await visible("[data-minimal-confirm]") &&
        (await text("[data-minimal-confirm]")).includes(next.name)
      if ((material || closing) && !covered && !approvals.has(label)) {
        await wait("separate approval for " + label, pendingApproval, 12000)
        approvals.add(label)
      }
      if (type === "finish") return
      if (next.retry) await once("retry-approval", async () => {
        // Observe a fresh request for this tool before either the worker or
        // the parent can reach the model. A tools grant alone is insufficient.
        await wait("separate approval for the stock retry", pendingApproval, 12000)
        assert.deepEqual(outcomes.slice(index), [next.name])
        pass("stock retry awaiting its own approval, no worker request yet")
      })
      if (covered) console.log("CHECK", next.name, key, "仅凭本次启动时的一次授权收取首段，无需再次批准")
      else if (!next.blocked) console.log("WAIT desktop", next.name, key || "",
        combined && type === "spawn" ? "核对原件范围后选择「启动并允许收取一次」" : "核对后仅批准本次")
      const expected = [next.answer]
      if (next.child) expected.push(next.childLabel)
      await wait(next.name + " response", async () => {
        if (covered) assert(!await pendingApproval(), "first handback requested an extra approval")
        return outcomes.length >= index + 1 + expected.length || outcomes.at(-1) === "未通过本机请求核对"
      }, 95000)
      assert.deepEqual(outcomes.slice(index + 1).sort(), expected.sort())
      await wait("visible " + label + " response", async () =>
        await closed() && (await text(".cm-chat-content")).includes(next.answer), 12000)
      if (covered) handbacks.add(key)
      flight = undefined
      model.end()
      pass(label + " checked actual request and response" + (covered ? " with matching one-time handback" : ""))
    })
  }

  const checks = {}
  const started = Date.now()
  let before
  function boardChecks(view) {
    return { uncollected: /待读取结果\s*运费核对/.test(view), interrupted: /已中断\s*库存核对/.test(view) }
  }
  async function checkProgress() {
    await run("plan")
    await run("spawn", "shipping")
    await run("spawn", "stock")
    await once("preview", async () => {
      before ??= outcomes.length
      await wait("partial result available", () => pipe.buttons(panel, "查看现有摘录"), 12000)
      await button("查看现有摘录")
    })
    await once("open-list", async () => {
      await wait("one readable report and one pending", async () =>
        await contains("1 份可读") && await contains("仍在跟踪 1 个子任务"), 12000)
      if (!await visible(list)) await tap(strip)
      await wait("list has a completed generation and a running worker", async () =>
        /待读取结果/.test(await text(list)) && await pipe.buttons(panel, "停止并暂停"))
      const active = await rows()
      checks.runningNamed = active.length === 2 && active.some(item => /库存核对[\s\S]*运行中/.test(item)) &&
        active.some(item => /运费核对[\s\S]*待读取结果/.test(item))
      assert(!model.disconnected())
    })
    await once("pause-stock", () => button("停止并暂停"))
    await once("interrupted", async () => {
      await wait("only the unfinished task interrupted", async () =>
        model.disconnected() && /已中断/.test(await text(list)) && /待读取结果/.test(await text(list)), 12000)
      const items = await rows()
      const named = (goal, status) => items.some(item => item.includes(goal) && item.includes(status))
      checks.listIdentified = items.length === 2 && named("运费核对", "待读取结果") && named("库存核对", "已中断")
      pass("held request disconnected after 停止并暂停")
    })
    await once("unpause-stock", () => button("解除暂停"))
    await once("verify-unpause", async () => {
      await wait("unpause without replay", async () =>
        !await pipe.buttons(panel, "解除暂停") && /已中断/.test(await text(list)) && !await pipe.buttons(panel, "停止并暂停"))
      assert.equal(outcomes.length, before)
      await tap(list + " > div:first-child button:last-child")
    })
    await once("defer", async () => {
      await wait("child list closed", async () => !await visible(list))
      await wait("late result offered", () => pipe.buttons(panel, "暂不合并"), 12000)
      await button("暂不合并")
    })
    await once("merge", async () => {
      await wait("late result deferred", () => contains("1 份结果暂未合并"))
      await button("合并暂存结果")
    })
    await once("collapsed", async () => {
      await wait("collapsed summary includes missing result", async () =>
        await visible(details + ":not([open])") && await contains("1 份可读，1 项中断，需复核"), 12000)
      checks.stripInterrupted = (await text(strip)).includes(counts)
      await tap(details + " > summary")
    })
    await once("expanded", async () => {
      await wait("per-task outcomes expanded", () => visible(details + "[open]"))
      const items = await dom('[...document.querySelectorAll(' + JSON.stringify(details + "[open] > div") +
        ')].map(e=>[e.querySelector("strong")?.innerText,e.querySelector("div")?.innerText])')
      const has = (label, result) => items.some(([name, body]) => name?.includes(label) && body?.includes(result))
      checks.identified = items.length === 2 && has("库存核对", "任务已中断，未取得完整结果") &&
        has("运费核对", "运费核对已取得结果")
      await tap(details + " > summary")
    })
    await once("board-check", async () => {
      await openBoard(0, 2)
      Object.assign(checks, boardChecks(await text(board)))
      checks.noAutoRetry = outcomes.length === before
      console.log("FLEET progress", checks)
      assert(Object.values(checks).every(Boolean))
      pass("P0.7 receipt, interruption, unpause, defer, merge and 0/2 on the task board")
    })
    if (progressOnly) {
      console.log("WAIT 保留侧栏与任务板，退出隔离桌面端后执行 offline-fleet")
      return
    }
    await once("new-thread", async () => {
      await closeBoard()
      if (await visible(".cm-header-new")) await tap(".cm-header-new")
      else { await navigation(); await tap(".cm-nav-new") }
    })
    await wait("independent materials conversation", async () => await visible("textarea") && !await contains("运费核对"))
  }
  // On a new workspace authorize 每次确认 only, then run this probe.
  // The operator explicitly selects 本机文件外发 before fleet-progress.
  if (retryStep && process.argv.includes("--check-grant")) {
    command("check-receiver", async () => {
      const before = outcomes.length
      await compose("请分别安排运费核对和库存核对")
      await wait("specific local grant recovery hint", async () =>
        await contains("设置 → 浏览器扩展") && await contains("本机文件外发") && await closed(), 15000)
      assert.equal(outcomes.length,before)
      assert(!await visible("[data-minimal-confirm]"))
      pass("missing local grant explains exact setting, no model request or task approval")
    })
  }
  if (!materialsOnly) command("fleet-progress", checkProgress)
  if (progressOnly) {
    async function checkSnapshot() {
      // Scope both counts to the visible offline card. The live transcript
      // may already contain the same task names and an earlier result.
      const summary = await dom(`(() => {
        const card = [...document.querySelectorAll('[role="status"]')].find(e =>
          e.offsetWidth && e.querySelector(':scope > strong')?.innerText === ${JSON.stringify(offline)})
        if (!card || document.hidden || card.querySelector("button,input,textarea,a,details")) return
        return [...card.querySelectorAll(":scope > div")].map(e => e.innerText.trim())
      })()`)
      assert(summary?.length === 2, "read-only summary and timestamp required")
      const [date, summaryText] = summary
      assert(summaryText === counts + "。重连后再核对。", "offline counts must match the interrupted pair")
      const stamp = Date.parse(/^上次同步 (\d{4}\/\d{1,2}\/\d{1,2} \d{1,2}:\d{2}:\d{2})$/.exec(date)?.[1])
      assert(stamp >= started - 1000 && stamp <= Date.now(), "sync time must belong to this run")
      assert(!await visible(strip) && !await visible(list) && !await visible(details))
      assert(!await visible("[data-minimal-confirm]") && !await visible('button[title="停止本轮"]'))
      assert.deepEqual(await enabled(fleetActions), [])
      assert.equal(outcomes.length, before)
      return stamp
    }
    command("offline-fleet", async () => {
      assert(finished.has("board-check") && model.disconnected())
      await once("offline-board", async () => {
        await wait("disconnected task board", async () => (await text(board)).includes(offlineBoard), 30000)
        assert(!await visible(progress))
        const inputs = 'button:enabled:not([aria-label="收起面板"]),input:enabled,textarea:enabled'
        assert(await dom(selector(board) + '.querySelector(' + JSON.stringify(inputs) + ') === null'))
        await closeBoard()
      })
      await once("offline-summary", async () => {
        await wait("visible dated read-only progress", () => contains(offline))
        const stamp = await checkSnapshot()
        await delay(3250) // Span the side panel's 3-second getStatus poll.
        assert.equal(await checkSnapshot(), stamp, "offline polls must not advance the last sync time")
        pass("dated read-only progress, 1 interrupted, 1 unread, no live task or approval controls")
      })
      console.log("WAIT 使用原工作区重新启动同一安装版，保留原配对，执行 rejoin-fleet")
    })
    command("rejoin-fleet", async () => {
      assert(finished.has("offline-summary"))
      await once("live-progress", async () => {
        await wait("original pairing and fresh progress", async () =>
          !await contains(offline) && !await contains("已保存配对。") && await visible("textarea") &&
          await visible(strip) && (await text(strip)).includes(counts), 55000)
        assert(!await visible("[data-minimal-confirm]") && await closed())
        assert.equal(outcomes.length, before)
      })
      await once("live-board", async () => {
        await openBoard(0, 2)
        await delay(4200) // Include a post-reconnect fleet refresh.
        const view = await text(board)
        assert(!await contains(offline) && !view.includes(offlineBoard) && !view.includes("当前只读。"))
        assert(await visible(progress + '[aria-valuenow="0"][aria-valuemax="2"]'))
        assert(Object.values(boardChecks(view)).every(Boolean), "same interrupted and uncollected tasks")
        assert(await visible(board + ' input[aria-label="补充任务信息"]:enabled'), "live board accepts user input")
        assert(!await visible("[data-minimal-confirm]") && await closed())
        assert.equal(outcomes.length, before, "reconnect must not replay model requests")
        pass("P0.7 reconnected without a new paste, live 0/2 board restored, no retained approval or replay")
      })
      if (retryStep) console.log("WAIT 执行 retry-step，按提示分别确认工具权限和库存核对第二次分派")
    })
    let retryPrompt
    if (retryStep) command("retry-step", async () => {
      assert(finished.has("live-board"), "rejoin-fleet must finish first")
      await once("retry-guide", async () => {
        await openBoard(0, 2)
        const view = await text(board)
        assert(Object.values(boardChecks(view)).every(Boolean) && view.includes("有步骤可单独重做"))
        const suggestions = [...view.matchAll(/可在原对话发送「([^」]+)」/g)]
        assert(suggestions.length === 1 && /已中断\s*库存核对\s*可在原对话发送/.test(view))
        retryPrompt = suggestions[0][1]
        await closeBoard()
      })
      await once("retry-tools", async () => {
        // Restart can reset the per-connection grant. Request only 每次确认
        // from the ordinary composer menu, never a cruise tier.
        const chip = '[data-testid="composer-cruise-chip"]'
        const menu = '[data-testid="composer-cruise-menu"]'
        const off = '[data-testid="composer-cruise-slot-off"]:enabled'
        const mode = () => dom(selector(chip) + '?.title || ""')
        await wait("manual tool mode visible", () => visible(chip))
        const current = await mode()
        if (current.includes("工具未开启") && !current.includes("等待桌面批准")) {
          if (!await visible(menu)) await tap(chip)
          await wait("request per-operation confirmation", async () =>
            await visible(off) && (await text(off)).includes("申请开启"), 12000)
          await tap(off)
          await wait("pending manual tool grant", async () => (await mode()).includes("等待桌面批准"))
        }
        if ((await mode()).includes("等待桌面批准")) console.log("WAIT desktop approve 每次确认")
        await wait("manual tools available after reconnect", async () => await mode() === "每次确认", 93000)
        if (await visible(menu)) await tap(chip)
        assert(await closed() && !await visible("[data-minimal-confirm]"))
        assert.equal(outcomes.length, before, "enabling tools must not replay any task")
      })
      await run("retry", "stock", retryPrompt)
      await once("retry-workers", async () => {
        if (!await visible(list)) await tap(strip)
        await wait("shipping retained and only stock rerun", async () => {
          const items = await rows()
          return items.length === 3 && items.some(item => /运费核对[\s\S]*待读取结果/.test(item)) &&
            items.some(item => /库存核对[\s\S]*已中断/.test(item)) &&
            items.some(item => /第 2 步（第 2 次）[\s\S]*库存核对[\s\S]*待读取结果/.test(item))
        }, 12000)
        await tap(list + " > div:first-child button:last-child")
        await wait("worker list closed", async () => !await visible(list))
      })
      await once("retry-board", async () => {
        await openBoard(0, 2)
        await wait("both results await collection", async () => {
          const view = await text(board)
          return boardChecks(view).uncollected && /待读取结果\s*库存核对/.test(view) &&
            !view.includes("可单独重做") && !view.includes("只重做第")
        }, 12000)
        assert(!await visible("[data-minimal-confirm]") && await closed())
        assert.equal(outcomes.length, before + 3, "only one proposal, one worker and one parent reply")
        pass("stock attempt 2 on the original plan, shipping preserved, both await collection at 0/2")
      })
    })
    return
  }
  for (const name of ["import-materials", "review-materials", "check-conflict", "prepare-s7", "review-s7",
    "check-complete", "revise", "recheck", "check-mismatch"]) {
    const invoke = steps.get(name)
    command(name, () => once(name, invoke))
  }

  command("block-conflict", async () => {
    await run("conflict")
    await openBoard(0)
    assert(await visible(card + '[data-status="conflict"]'))
  })
  for (const [i, key] of ["A", "B", "C", "D"].entries()) {
    command("fleet-" + key.toLowerCase(), async () => {
      if (i) assert(finished.has("review-" + "ABCD"[i - 1]))
      await run("spawn", key)
      await once("generated-" + key, async () => {
        await openBoard(i)
        await wait("generated, not yet read", async () => (await text(board)).includes("待读取结果"), 12000)
      })
      await run("collect", key)
      await once("received-" + key, async () => {
        await openBoard(i)
        await wait("received, not yet reviewed", async () => (await text(board)).includes("待复核"), 12000)
      })
      await run("review", key)
      await once("approved-" + key, () => openBoard(i + 1))
      pass(key === "D" ? "summary received the three approved excerpts, report versions and message IDs with separately approved source fields"
        : key + " received one selected document and no other source or tools")
    })
  }
  let closeIndex
  command("fleet-finish", async () => {
    assert(finished.has("approved-D"))
    if (closeIndex === undefined) {
      assert.equal(approvals.size, combined ? 8 : 12)
      assert.equal(handbacks.size, combined ? 4 : 0)
      assert((await text(board)).includes("待确认结束"))
      closeIndex = outcomes.length
    }
    await run(confirmFinish ? "confirm" : "finish")
    assert.equal(approvals.size, combined ? 9 : 13)
    console.log("FLEET A-D and close", { approvalPrompts: approvals.size, usedHandbacks: handbacks.size,
      close: confirmFinish ? "approved" : "pending" })
    if (confirmFinish) {
      await openBoard(4)
      await wait("closed board", async () => (await text(board)).includes("已完成") &&
        !(await text(board)).includes("待确认结束") && !await pipe.buttons(panel, "停止任务板"))
      await closeBoard()
      await openBoard(4)
      assert((await text(board)).includes("已完成"))
      assert.equal(outcomes.length, closeIndex + 2)
      pass("current approval completed the unchanged board, reopened 4/4, no replay")
      return
    }
    await openBoard(4)
    assert(!await closed(), "completion must still be pending")
    console.log("WAIT desktop 先核对结项审批但不要批准，执行 revise，保存 r3 后再处理原审批")
  })
  if (confirmFinish) {
    for (const name of ["revise", "check-stale", "recheck", "check-mismatch"]) steps.delete(name)
    return
  }
  const stale = steps.get("check-stale")
  command("check-stale", async () => {
    assert.equal(flight?.label, "finish")
    await wait("obsolete approval no longer active", closed, 95000)
    await stale()
    await openBoard(2)
    assert.equal(outcomes.length, flight.index + 1, "old approval must not return a tool result to the model")
    assert((await text(board)).includes("需重新核对"))
    flight = undefined
    model.end()
    pass("r3 invalidated old completion, no model replay and 2/4 retained")
  })
  command("block-mismatch", async () => {
    await run("mismatch")
    await openBoard(2)
    assert(await visible(card + '[data-status="version_mismatch"]'))
    pass("P0.8 old test cannot close a new version, unchanged B/C preserved")
  })
}
