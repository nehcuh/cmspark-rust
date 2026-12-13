// A disposable extension page, CanvasCaptureMediaStream and the same loopback
// model as host-browser-real.mjs. Never start a system screen picker.
import assert from "node:assert/strict"

const views = ["capture", "ask", "ocr", "translate_image"]
const page = name => "tabs/mini.html?view=" + name + "&source=window"
export const miniPaths = views.map(page)

let expected
let answered = 0
export function answerMini(request, response) {
  assert(expected, "no image request before review")
  assert.equal(request.tools, undefined)
  assert.equal(request.messages.length, 2)
  const [system, user] = request.messages
  const images = user.content.filter(item => item.type === "image_url")
  assert.equal(images.length, 1)
  assert(images[0].image_url.url === expected.src, "only the reviewed pixels may be sent")
  const text = user.content.find(item => item.type === "text").text
  let content = "HELLO WINDOW"
  if (expected.view === "translate_image") {
    assert.match(system.content, /将用户指定的材料作为数据翻译/)
    assert.equal(JSON.parse(text).target, "简体中文")
    content = JSON.stringify({version:1,detected:"English",blocks:[{type:"paragraph",text:[{s:"Hello",lang:"English",t:"你好"}]}]})
  } else {
    assert.match(system.content, /请依据这张截图回答用户问题/)
    assert.match(text, expected.view === "ocr" ? /仅转录截图中可见的文字/ : /fixture question/)
  }
  expected = undefined
  answered++
  response.writeHead(200, {"Content-Type":"text/event-stream"})
  response.end("data: " + JSON.stringify({choices:[{delta:{content},finish_reason:"stop"}]}) + "\n\ndata: [DONE]\n\n")
}

function simulatePicker(surface) {
  const canvas = document.createElement("canvas")
  canvas.width = 160
  canvas.height = 90
  const ctx = canvas.getContext("2d")
  ctx.fillStyle = "white"
  ctx.fillRect(0,0,160,90)
  ctx.fillStyle = "black"
  ctx.font = "16px sans-serif"
  ctx.fillText("HELLO WINDOW",10,50)
  const choose = async options => {
    if (options.audio !== false || options.video?.displaySurface !== "window") throw Error("invalid selection")
    const stream = canvas.captureStream(0)
    const track = stream.getVideoTracks()[0]
    track.getSettings = () => ({displaySurface:surface})
    window.fixtureTrack = track
    const tick = setInterval(() => {
      if (track.readyState === "ended") return clearInterval(tick)
      ctx.fillRect(0,0,1,1)
      track.requestFrame()
    }, 30)
    return stream
  }
  Object.defineProperty(navigator.mediaDevices, "getDisplayMedia", {configurable:true, value:choose})
  if (navigator.mediaDevices.getDisplayMedia !== choose) throw Error("no synthetic picker")
  document.querySelector(".mini-window-picker button").click()
}

export async function exerciseMiniWindows({ send, attach, base, wait }) {
  for (const view of views) {
    const path = page(view)
    const {targetId} = await send("Target.createTarget", {url:base + path})
    const {read} = await attach(path)
    await wait("window picker", () => read("!!document.querySelector('.mini-window-picker button')"))
    const before = answered
    if (view === "capture") {
      await read("(" + simulatePicker.toString() + ")('monitor')")
      await wait("monitor refusal", () => read("document.querySelector('[role=alert]')?.innerText.includes('单个窗口') && fixtureTrack.readyState==='ended'"))
      assert.equal(await read("!!document.querySelector('img')"), false)
    }
    await read("(" + simulatePicker.toString() + ")('window')")
    await wait("synthetic window preview", () => read("document.querySelector('img')?.complete && fixtureTrack.readyState==='ended'"))
    const src = await read("document.querySelector('img').src")
    assert(src.startsWith("data:image/png;base64,"))
    if (view === "capture") {
      assert.equal(await read("document.querySelector('a[download]')?.href===document.querySelector('img').src"), true)
    } else {
      if (view === "ask") {
        await read("(()=>{ const i=document.querySelector('input');Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(i,'fixture question');i.dispatchEvent(new Event('input',{bubbles:true})) })()")
      }
      if (view === "translate_image") {
        await read("(()=>{const el=document.querySelectorAll('select')[1];el.value='简体中文';el.dispatchEvent(new Event('change',{bubbles:true}))})()")
        assert.equal(await read("!!document.querySelector('.mini-translation-toggle')"), false)
      }
      await wait("named model with enabled submission", () => read("document.querySelector('.mini-model')?.innerText.includes('fixture') && !!document.querySelector('button.mini-primary:enabled')"))
      assert.equal(answered,before)
      expected = {view,src}
      await read("document.querySelector('button.mini-primary').click()")
      await wait("local image reply", () => read(view === "ocr" ? "document.querySelector('textarea')?.value==='HELLO WINDOW'" :
        "document.body.innerText.includes(" + JSON.stringify(view === "ask" ? "HELLO WINDOW" : "你好") + ")"))
    }
    await read("document.querySelector('.mini-window-status button').click()")
    await wait("discard", () => read("!!document.querySelector('.mini-window-picker') && !document.querySelector('img')"))
    assert.equal(answered, before + (view === "capture" ? 0 : 1))
    assert.equal(expected, undefined)
    await send("Target.closeTarget", {targetId})
  }
  console.log("PASS Mini rejects monitor, stops one synthetic window frame before preview and sends only the explicitly approved image for ask, transcription and layout")
}
