// In the isolated --installed Chrome for Testing run:
//   --meeting-prep [--wave] [--grouping] [--meeting-wav <TEMP/P13-long.wav>]
// paste meeting-open ; allow live in installed desktop ; meeting-live
// (--wave only: allow storing audio ; meeting-wave)
// End desktop grant, allow one local file, optionally approve grouping.
// meeting-upload ; approve editing in desktop ; meeting-edit quit
// No microphone, chat model, direct app RPCs, production accounts or DB writes by this driver.
import assert from "node:assert/strict"
import { lstatSync, realpathSync } from "node:fs"
import { basename, dirname, resolve } from "node:path"
import { tmpdir } from "node:os"
import { wait } from "./installed-chrome-pipe.mjs"

export function meetingSteps(steps, { panel, pipe, base, outcomes }) {
  const i = process.argv.indexOf("--meeting-wav")
  const wav = resolve(i < 0 ? resolve(tmpdir(), "P13-meeting.wav") : process.argv[i + 1])
  const wave = process.argv.includes("--wave"), group = process.argv.includes("--grouping")
  assert.equal(realpathSync(dirname(wav)), realpathSync(tmpdir()))
  assert(["P13-meeting.wav", "P13-long.wav"].includes(basename(wav)))
  const { send, click, buttons } = pipe
  let tab, target, original, timed
  const title = "春日例会 P13"
  const note = "术语清单 P13"
  const label = " 校订核对 P13"
  const test = name => '[data-testid="meeting-' + name + '"]'
  const setup = test("preparation"), start = test("start-capture"), box = setup + ' input[type="checkbox"]'
  const titleInput = '.meeting-title-field input'
  const read = exp => pipe.read(tab, exp)
  const field = css => "document.querySelector("+JSON.stringify(css)+")"
  const visible = css => read("!!" + field(css) + "?.offsetWidth")
  const value = css => read(field(css) + "?.value || ''")
  const ready = css => read(field(css) + "?.matches(':enabled') === true && !!" + field(css) + ".offsetWidth")
  const text = css => read(field(css) + "?.innerText || ''")
  const contains = async s => (await text(setup)).includes(s)
  const focus = async () => send("Target.activateTarget", { targetId: target.targetId })
  const tap = css => click(tab, css, true)
  const type = async (css, s) => {
    await tap(css)
    assert(await read("document.activeElement === "+field(css)))
    await send("Input.insertText", { text: s }, tab)
    await wait("typed material", async () => (await value(css)).includes(s))
  }
  const unchanged = async () => {
    assert.equal(await value(titleInput),title)
    assert.equal(await value(test("reference-input")),note)
    assert.equal(outcomes.length,0)
  }
  const open = async () => { await tap(test("prepare-open")); console.log("WAIT desktop approval") }
  steps.set("status",async()=>{
    if(!tab){ console.log("WAIT meeting-open"); return }
    console.log("MEETING", {
      prep:(await text(setup)).slice(0,280),
      start:await text(start), enabled:await ready(start),
      title:await value(titleInput)===title, note:await value(test("reference-input"))===note,
      transcript:!!(await value(test("transcript"))).trim(), error:(await text('[data-testid="meeting-panel"] [role=alert]')).slice(0,125),
      importStatus:(await text(test("import-status"))).slice(0,92),
      save:await text(test("save-status"))
    })
  })
  steps.set("meeting-open",async()=>{
    if(!tab) {
      await click(panel,'button[aria-label="个人工作台"]',true)
      target = await wait("workbench tab",async()=>(await pipe.targets()).find(t=>t.url.startsWith(base+"tabs/workspace.html")))
      tab=await pipe.attach(target.targetId)
      await focus()
      await click(tab,"开始会议")
    }
    await wait("native meeting preparation",()=>visible(setup),15000)
    assert(await contains("Whisper"))
    assert(!await ready(start))
    if(await visible(test("voice-privacy-v2-accept")))await tap(test("voice-privacy-v2-accept"))
    if(await buttons(tab,"我已了解"))await click(tab,"我已了解")
    if(!await value(titleInput))await type(titleInput,title)
    await click(tab,"材料与设置")
    if(!await value(test("reference-input")))await type(test("reference-input"),note)
    assert(!await ready(test("import-audio")))
    await click(tab,"转写")
    await unchanged()
    console.log("PASS visible local requirement before start:",await contains("下载 Whisper")?"model missing":"needs fresh desktop approval")
    await open()
  })
  steps.set("meeting-live",async()=>{
    await focus()
    await wait("local live permission",async()=>await contains("实时转写已允许")&&await ready(start),15000)
    assert.equal(await read(field(box)+".checked"),false)
    assert((await text(test("retention-notice"))).includes("不保留音频"))
    assert(await contains("声音分组可选") && await contains("校订可在原稿保存后"))
    await tap(box)
    await wait("separate recording approval",async()=>!await ready(start))
    await tap(box)
    await wait("transcribe alone",()=>ready(start))
    await unchanged()
    console.log("PASS only transcription can start, optional audio requires an independent grant, no microphone opened")
    if(wave)await tap(box)
    await open()
  })
  if(wave)steps.set("meeting-wave",async()=>{
    await focus()
    await wait("audio grant only",async()=>await contains("桌面已允许")&&await ready(start))
    assert(await contains("声音分组可选"))
    await tap(box)
    assert(await ready(start))
    assert((await text(test("retention-notice"))).includes("不保留音频"))
    console.log("PASS optional audio separately approved then deselected without live capture")
    await open()
  })
  steps.set("meeting-upload",async()=>{
    await focus()
    await wait("file grant",async()=>await contains("已允许转写一份音频文件") && await ready(start),15000)
    assert(await contains(group?"已允许临时声音分析":"声音分组可选"))
    assert(!await visible(box))
    assert.equal(await text(start),"选择录音文件")
    await unchanged()
    assert(lstatSync(wav).isFile() && lstatSync(wav).size > 44)
    await send("Page.enable",{},tab)
    await send("Page.setInterceptFileChooserDialog",{enabled:true},tab)
    try {
      await tap(start)
      const doc=await send("DOM.getDocument",{},tab)
      const {nodeId}=await send("DOM.querySelector",{nodeId:doc.root.nodeId,selector:test("panel")+' input[type=file][accept^="audio/"]'},tab)
      assert(nodeId)
      await send("DOM.setFileInputFiles",{nodeId,files:[wav]},tab)
    } finally { await send("Page.setInterceptFileChooserDialog",{enabled:false},tab) }
    console.log("WAIT local Whisper file transcription")
    await wait("saved local transcript",async()=>{
      const state = await text(setup)
      if (state.includes("转写原稿，未保留音频") && state.includes("允许校订本次转写")) return true
      if (state.includes("没有识别到可用语音") || await visible(test("panel")+' fieldset > [role="alert"]')) {
        await steps.get("status")()
        throw new Error("local transcription not confirmed")
      }
      return false
    },330000)
    await unchanged()
    if(group)assert(await contains("已准备好声音分组") || await contains("可用语音段不足"))
    else assert(await contains("无可用的声音分组"))
    original=await value(test("transcript"))
    assert(original.trim())
    timed=await text('[aria-label="原始发言"]')
    if(await buttons(tab,"查看编辑稿"))await click(tab,"查看编辑稿")
    await wait("edit held until separate desktop consent",()=>visible(test("transcript")))
    assert(await read("[...document.querySelectorAll('button')].some(b=>b.textContent.trim()==='保存转写'&&b.disabled)"))
    await click(tab,"收起会议")
    await wait("unsaved reference warning",()=>visible(test("close-draft")))
    assert((await text(test("close-draft"))).includes("参考笔记尚未保存"))
    await click(tab,"继续编辑")
    await unchanged()
    console.log("PASS original transcript, no retained wave, title and reference draft survived, saving edits waits for explicit grant")
    await open()
  })
  steps.set("meeting-edit",async()=>{
    await focus()
    await wait("edit enabled",()=>contains("已允许另存校订稿"),15000)
    assert.equal(await value(test("transcript")),original)
    await tap(test("transcript"))
    const corrected=original.replace("车刺","车次")+label
    await send("Input.dispatchKeyEvent",{type:"rawKeyDown",commands:["SelectAll"]},tab)
    await send("Input.insertText",{text:corrected},tab)
    await wait("edited",async()=>(await value(test("transcript")))===corrected)
    await click(tab,"收起会议")
    await wait("unsaved edit warning",()=>visible(test("close-draft")))
    assert((await text(test("close-draft"))).includes("转写编辑稿尚未保存"))
    await click(tab,"继续编辑")
    assert.equal(await value(test("transcript")),corrected)
    await click(tab,"保存转写")
    await wait("saved edited copy",async()=>(await text(test("save-status"))).includes("已保存"),15000)
    if(timed) {
      await click(tab,"查看带时间的原始发言")
      assert.equal(await text('[aria-label="原始发言"]'),timed)
    }
    await unchanged()
    console.log("PASS manual correction saved separately; original transcript and meeting materials retained")
    await click(tab,"收起会议")
    await wait("back to personal workspace",async()=>!await visible(setup) && await buttons(tab,"返回会议"),15000)
    await click(tab,"返回会议")
    await wait("saved meeting reopened",()=>visible(setup))
    await click(tab,"材料与设置")
    await unchanged()
    assert.equal(await text(test("import-status")),"已在桌面保存转写原稿，未保留音频。")
    assert((await text(test("reference-status"))).includes("参考笔记已保存"))
    console.log("PASS unsaved edits protected, reference saved on collapse, reopened original meeting without an assistant")
  })
}
