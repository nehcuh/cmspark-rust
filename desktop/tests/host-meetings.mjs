// Run with the standalone test executable, CMSPARK_SYNTHETIC_WAV (16 kHz
// mono S16) and CMSPARK_TEST_WHISPER_GGML (public local weights). No media
// devices or personal profile. The TS controller gets a synthetic AudioContext.
import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { once } from "node:events"
import { createServer } from "node:http"
import { randomUUID } from "node:crypto"
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs"
import { createRequire } from "node:module"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { createInterface } from "node:readline"
import { setTimeout as delay } from "node:timers/promises"
import { fileURLToPath } from "node:url"

const { CMSPARK_TEST_WHISPER_GGML, CMSPARK_SYNTHETIC_WAV } = process.env
assert(CMSPARK_SYNTHETIC_WAV && CMSPARK_TEST_WHISPER_GGML && process.argv[2])
const wav = readFileSync(CMSPARK_SYNTHETIC_WAV)
assert.equal(wav.readUInt32LE(24), 16000)
assert.equal(wav.readUInt16LE(22), 1)
assert.equal(wav.readUInt16LE(34), 16)
const start = wav.indexOf("data") + 8
assert(start > 8)
const frames = wav.readUInt32LE(start - 4) / 2
assert(frames && frames < 160000)
const samples = new Float32Array(Math.max(frames, 128000) + 117)
for (let n = 0; n < frames; n++) samples[n] = wav.readInt16LE(start + n * 2) / 32768
const id = "abcdefghijklmnopabcdefghijklmnop"
const req = createRequire(new URL("../../../companion/package.json", import.meta.url))
const { WebSocket } = req("ws")
const load = file => req("tsx/cjs/api").require(fileURLToPath(new URL("../../../" + file, import.meta.url)), fileURLToPath(import.meta.url))
const { WSClient } = load("chrome-extension/src/background/ws-client.ts")
const { createPanelMeetingCapture } = load("chrome-extension/src/sidepanel/voice/meeting-panel-continuous.ts")
const { checkedMeetingPcmReply, projectCaptureStatus } = load("companion/src/voice/meeting-pcm-contract.ts")
const { validMeetingPcmMessage } = load("companion/src/voice/meeting-pcm-schema.ts")
const { createMeetingPersistence, saveMeetingMaterials } = load("chrome-extension/src/sidepanel/voice/meeting-close.ts")
// Node 22 lacks navigator.locks. Give this isolated capture the same
// exclusive single-owner semantics as an uncontended browser Web Lock.
let owner = false
if (!navigator.locks) Object.defineProperty(navigator, "locks", { value: {
  async request(name, options, hold) {
    assert.equal(name, "cmspark-workbench-capture")
    assert.equal(options.ifAvailable, true)
    if (owner) return hold(null)
    owner = true
    try { return await hold({ name }) } finally { owner = false }
  },
} })
const dir = mkdtempSync(join(tmpdir(), "cm-meeting-"))
const calls = []
let held, cancelled = false
const server = createServer(async (req,res) => {
  try {
    assert.equal(req.url,"/v1/chat/completions")
    let body = ""
    for await (const chunk of req) body += chunk
    const request = JSON.parse(body)
    assert(request.stream && !("tools" in request))
    assert.equal(request.model,"fixture")
    assert.equal(request.messages.length,2)
    const data = JSON.parse(request.messages.at(-1).content)
    calls.push(data)
    res.writeHead(200, { "Content-Type": "text/event-stream" })
    const send = result => res.end("data: " + JSON.stringify({ choices:[{delta:{content:JSON.stringify(result)},finish_reason:"stop"}] }) + "\n\ndata: [DONE]\n\n")
    if (data.target) {
      assert.deepEqual(Object.keys(data).sort(), ["target","text"])
      if (data.text === "cancel this") {
        held = true
        res.on("close",()=>{cancelled=true})
        res.flushHeaders()
        return
      }
      return send({translation:"Translated."})
    }
    const source=data.transcript[0].text
    if (data.mode === "ask") return send({claims:[{text:"Synthetic answer",quote:data.prompt==="bad quote"?"fabricated hidden quote":source,source:"transcript"}]})
    if (data.mode === "edit") return send({edits:[{before:"Synthetic decision",after:"Reviewed decision"}]})
    assert.equal(data.selected[0].text,"SYNTHETIC GLOSSARY")
    return send({items:[{line:1,point:"Synthetic decision",quote:source}]})
  } catch (e) {
    failure=e;res.destroy()
  }
})
server.listen(0,"127.0.0.1")
await once(server,"listening")
const child = spawn(resolve(process.argv[2]), ["--exact","host::tests::paired_workspace","--ignored","--nocapture"], {
  env: { PATH: process.env.PATH, HOME: dir, TMPDIR: dir, CMSPARK_HOST_FIXTURE: "isolated",
    CMSPARK_HOST_EXTENSION: id, CMSPARK_HOST_MODEL: "http://127.0.0.1:"+server.address().port+"/v1", CMSPARK_TEST_WHISPER_GGML },
  cwd: dir, stdio: ["pipe","pipe","inherit"],
})
const records = [], queue = [], sockets = [], listeners = new Set(), pending = new Map()
let failure, opened = 0, closed = 0, processor, seq = 0
createInterface({ input: child.stdout }).on("line", line => {
  if (line.startsWith("NATIVE ")) records.push(JSON.parse(line.slice(7)))
})
async function wait(name, predicate) {
  const until = Date.now() + 18000
  while (Date.now() < until) {
    if (failure) throw failure
    if (child.exitCode != null) throw Error("child exited")
    const result = predicate()
    if (result) return result
    await delay(4)
  }
  throw Error("timeout " + name + ": " + queue.slice(-6).map(m => m.type))
}
const take = (q, kind, test) => wait(kind, () => {
  const i = q.findIndex(test)
  if (i !== -1) return q.splice(i, 1)[0]
})
async function command(action) {
  child.stdin.write(action + "\n")
  return take(records, action, m => m.action === action)
}
const env = {
  navigator: { mediaDevices: { async getUserMedia() {
    opened++
    const track = { stop() { closed++ } }
    return { getTracks: () => [track] }
  } } },
  AudioContext: class {
    sampleRate = 16000
    state = "running"
    createGain() { return { gain: {}, connect() {} } }
    createMediaStreamSource() { return { connect() {}, disconnect() {} } }
    createScriptProcessor() { return (processor = { connect() {}, disconnect() {} }) }
    async close() {}
  },
}
try {
  const key = (await take(records,"key",v => v.key)).key
  globalThis.WebSocket = class extends WebSocket {
    constructor(address) {
      assert.equal(new URL(address).hostname, "127.0.0.1")
      assert.equal(new URL(address).port, key.split(".").at(-1))
      super(address, { origin: "chrome-extension://" + id })
      sockets.push(this)
    }
  }
  globalThis.chrome = {
    runtime: { id, onMessage: {
      addListener(f) { listeners.add(f) }, removeListener(f) { listeners.delete(f) },
    }, sendMessage(m, done) {
      if (m.queue_contract) {
        assert(validMeetingPcmMessage(m))
        pending.set(m.id, m)
      }
      done({ ok: m.type === "system.ping" ? client.observeMeetingPcm(m.id) : client.send(m) })
    } },
    storage: { local: { get(_, done) { done({ wsSharedSecret: key }) } } },
    alarms: { create() {}, clear() {} },
  }
  const client = new WSClient({ url: "ws://127.0.0.1:23401", onStateChange() {}, onMessage(m) {
    try {
      const sent = pending.get(m.id)
      if (sent) {
        checkedMeetingPcmReply(sent.type, sent, m)
        pending.delete(m.id)
      }
      if (m.type === "meeting.capture.status") assert(projectCaptureStatus(m))
      for (const f of listeners) f(m)
      if (!sent) queue.push(m)
    } catch (e) { failure = e }
  } })
  await client.connectStored()
  await take(queue,"connection",m => m.type === "connected")
  const rpc = async (type, args = {}) => {
    const id = "rpc-" + ++seq
    assert(client.send({ type, v: 1, ...args, id }))
    return take(queue,type,m => m.id === id)
  }
  assert.equal((await rpc("meeting.create")).code, "need_privacy_ack")
  assert.equal(client.send({ type: "meeting.start", queue_contract: 1, id: "spoof" }), false)
  async function capture(meetingId, modelId = "medium") {
    let state = {}
    const actor = createPanelMeetingCapture({
      meetingId, modelId, env, speaker: "Fixture",
      onStarted() {}, onStart() { state.started = true }, onStopped() {},
      onStatus(status) { state.status = status }, onEnd(status) { state.end = status }, onError(code) { state.error = code },
    })
    await actor.start()
    return { actor, state }
  }
  const refused = await capture("unowned")
  assert(!refused.state.started && refused.state.error)
  assert.equal(refused.state.error, "stale_capture")
  assert.equal(opened, 0)
  refused.actor.destroy()
  console.log("PASS no desktop authorization, no audio graph")
  async function approve() {
    await command("approve-meeting")
    const ready = await take(queue,"model",m => m.type === "voice.model.state" && m.models[m.localModelId].status === "ready")
    const created = await rpc("meeting.create", { title: "Synthetic" })
    assert.equal(created.type, "meeting.created")
    return { meeting: created.meeting.id, model: ready.localModelId }
  }
  const { meeting, model } = await approve()
  const inMeeting=(type,fields={})=>rpc("meeting."+type,{meeting_id:meeting,...fields})
  assert.equal((await inMeeting("live",{action:"prepare"})).code,"assistant_not_approved")
  await command("approve-assistant")
  const item={name:"glossary.md",content:Buffer.from("SYNTHETIC GLOSSARY").toString("base64")}
  const add=()=>inMeeting("material",{action:"add",kind:"knowledge",file:item})
  const selected=await add()
  assert.equal(selected.type,"meeting.material.result",selected.message)
  assert.equal(selected.selected.length,1)
  assert.deepEqual((await add()).selected,selected.selected)
  const live=await inMeeting("live",{action:"prepare"})
  assert.equal(live.model,"fixture")
  assert.equal(live.epoch,1)
  assert.equal(calls.length,0)
  const { actor, state } = await capture(meeting, model)
  assert.equal(state.started, true, state.error)
  const accept = async (from, to, position = from) => {
    processor.onaudioprocess({ currentFrame: position, inputBuffer: { getChannelData: () => samples.subarray(from, to) } })
    if (to - from === 640) await wait("accepted", () => state.status.server_received_end >= to)
  }
  for (let i = 0; i < samples.length; i += 640) {
    await accept(i, Math.min(i+640, samples.length))
  }
  await wait("durable segment", () => state.status.saved_text_segments >= 1)
  const files = () => readdirSync(dir, { recursive: true }).filter(name => name.includes("Meetings/"))
  assert.equal(files().length, 1)
  assert(files()[0].endsWith(".txt"))
  const original = join(dir,files()[0])
  const first = readFileSync(original, "utf8")
  assert(first.length > 20)
  const draft=await inMeeting("live",{action:"run",token:live.token,run:randomUUID()})
  assert.equal(draft.type,"meeting.live.result",draft.message)
  assert(draft.draft.includes("Synthetic decision") && draft.corrected)
  assert.equal((await inMeeting("live",{action:"run",token:live.token,run:randomUUID()})).code,"stale")
  assert.equal(calls.length,1)
  console.log("PASS explicit desktop grant, immutable glossary and live summary bound to committed transcript")
  await actor.stop()
  const status = await wait("drained", () => state.end)
  assert.equal(status.completion.outcome, "complete")
  assert.equal(status.server_received_end, samples.length)
  assert.equal(status.committed_end, samples.length)
  const saved = (await rpc("meeting.get", { meeting_id: meeting })).meeting
  assert(saved.original_transcript[0].text && first.includes(saved.original_transcript[0].text.slice(0, 4)))
  assert.equal(saved.privacy.audio_retained, false)
  assert.equal((await rpc("meeting.end", { meeting_id: meeting })).type, "meeting.ended")
  assert.equal(closed, 1)
  console.log("PASS real TS credit flow, committed Whisper text, final partial block, local TXT only")
  const persist=createMeetingPersistence({
    send(m,done){done({ok:client.send(m)})},
    subscribe(f){listeners.add(f);return ()=>listeners.delete(f)},
  })
  const row=(await inMeeting("translation.list")).segments[0]
  const lang={language:"English"}
  const {token}=await inMeeting("translation.prepare",lang)
  const tr={...lang,token,segment_id:row.id,version:row.version}
  assert.equal((await inMeeting("translation.run",{...tr,version:"0".repeat(64)})).code,"stale")
  const translated=await inMeeting("translation.run",tr)
  assert.equal(translated.entry.text,"Translated.")
  assert.deepEqual((await inMeeting("translation.list")).translations,[translated.entry])
  assert.equal(calls[1].text,row.text)
  assert.equal((await inMeeting("translation.run",tr)).entry.text,"Translated.")
  assert.equal(calls.length,2)
  const text=saved.transcript.map(line=>line.speaker+": "+line.text).join("\n")
  const fields={text,reference_notes:"SYNTHETIC NOTE",reference_name:"notes.md",expected_revision:null,include_visual:false}
  const current=await saveMeetingMaterials({id:meeting,text,referenceNotes:fields.reference_notes,referenceName:fields.reference_name,
      persistence:persist,expectedRevision:null})
  assert.equal(current.reference_notes,fields.reference_notes)
  const reviewed=await persist.prepareMinutes(meeting,fields)
  assert.equal(reviewed.material.selected.length,1)
  const confirmed={...fields,consent_token:reviewed.consent_token,selected_confirmed:1}
  assert.equal((await inMeeting("generate_minutes",{...confirmed,template_md:"changed"})).code,"minutes_consent_changed")
  assert.equal(calls.length,2)
  const generated=await inMeeting("generate_minutes",confirmed)
  assert.equal(generated.type,"meeting.minutes_result",generated.message)
  assert.equal(calls[2].reference,fields.reference_notes)
  assert.equal((await inMeeting("generate_minutes",confirmed)).code,"minutes_consent_changed")
  const ask=async (mode,prompt,extra={})=>{
    const input={mode,prompt,...extra}
    const p=await persist.assist(meeting,false,input)
    return persist.assist(meeting,true,{...input,consent_token:p.consent_token})
  }
  const answer=await ask("ask","Evidence?")
  assert.equal(answer.answer,"Synthetic answer")
  assert.equal(answer.citations[0].source,"transcript")
  await assert.rejects(ask("ask","bad quote"),e=>e.code==="model_failed")
  const edits=await ask("edit","Change decision",{context_id:answer.context_id})
  assert.equal(edits.expected_revision,generated.minutes.revision)
  assert.equal(calls.at(-1).history.length,1)
  const edit={markdown:edits.proposed_md,expected_revision:edits.expected_revision}
  const edited=await persist.request(meeting,"meeting.save_minutes","meeting.updated",edit)
  assert(edited.minutes.raw_md.includes("Reviewed decision"))
  await assert.rejects(persist.request(meeting,"meeting.save_minutes","meeting.updated",edit))
  const exportDoc=async()=>persist.exportKnowledge(meeting,(await persist.prepareKnowledgeExport(meeting)).consent_token)
  const doc=await exportDoc()
  assert.equal((await exportDoc()).doc_id,doc.doc_id)
  assert.equal((await inMeeting("material",{action:"catalog"})).catalog.length,1)
  assert.equal((await inMeeting("recordings.list")).recordings.length,0)
  assert.equal(files().filter(name=>name.endsWith(".md")).length,3)
  assert.equal(readFileSync(original,"utf8"),first)
  console.log("PASS segment translation, evidence and forged-quote rejection, changed scope, manual revision and deduplicated knowledge export")
  const free={text:"cancel this",...lang}
  const permit=await rpc("meeting.translation.prepare",free)
  const running=rpc("meeting.translation.run",{...free,token:permit.token})
  await wait("local text generation",()=>held)
  await command("revoke-assistant")
  assert.equal((await running).code,"aborted")
  await wait("closed model transport",()=>cancelled)
  assert.equal((await inMeeting("translation.prepare",lang)).code,"assistant_not_approved")
  assert.equal((await inMeeting("get")).meeting.id,meeting)
  const completed=files().length
  console.log("PASS revoked assistant closes in-flight model stream without revoking access to the current meeting")
  await command("revoke-meeting")
  assert.equal((await rpc("meeting.get", { meeting_id: meeting })).type, "meeting.error")
  const other = await approve()
  const active = await capture(other.meeting, other.model)
  assert(active.state.started)
  await command("revoke-meeting")
  assert.equal((await wait("revoked", () => active.state.end)).completion.outcome, "cancelled")
  assert.equal(closed, 2)
  assert.equal((await rpc("meeting.list")).meetings.length, 0)
  assert.equal(readFileSync(original, "utf8"), first)
  console.log("PASS desktop revocation stopped tracks, hid previous sessions and preserved the committed local transcript")
  // Red close has to request sealing from the real controller, keep handling
  // its final partial block, then await the worker before the app may quit.
  const last = await approve()
  const exit = await capture(last.meeting, last.model)
  assert(exit.state.started)
  processor.onaudioprocess({ currentFrame:0, inputBuffer:{ getChannelData:()=>new Float32Array(737) } })
  await wait("prefix before close", () => exit.state.status.server_received_end === 640)
  assert.equal((await command("quit-meeting")).accepted,false)
  const end = await wait("quit drain", () => exit.state.end)
  assert.equal(end.completion.outcome, "complete")
  assert.equal(end.committed_end, 737)
  assert.equal(closed, 3)
  assert.equal(files().length,completed)
  console.log("PASS desktop close requested a normal seal and drained the final 97 silent frames")
} finally {
  server.closeAllConnections()
  server.close()
  for (const socket of sockets) socket.terminate()
  if (child.exitCode == null) {
    const ended = once(child,"exit")
    child.stdin.end("quit\n")
    await ended
  }
  rmSync(dir, { recursive:true, force:true })
  assert.equal(child.exitCode, 0)
}
// WSClient intentionally keeps reconnect timers after an unsolicited drop.
process.exit(0)
