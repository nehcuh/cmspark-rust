// Run with the standalone test executable, CMSPARK_SYNTHETIC_WAV (16 kHz
// mono S16) and CMSPARK_TEST_WHISPER_GGML (public local weights). No media
// devices or personal profile. The TS controller gets a synthetic AudioContext.
// Optionally pass CMSPARK_SYNTHETIC_WEBM to exercise video and frame review.
// CMSPARK_TEST_CONTINUOUS_PCM=1 models a real microphone that continues to
// deliver silence while a CPU-only decoder processes the first segment.
import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { once } from "node:events"
import { createServer } from "node:http"
import { createHash, randomUUID } from "node:crypto"
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs"
import { createRequire } from "node:module"
import { tmpdir } from "node:os"
import { join, resolve, sep } from "node:path"
import { createInterface } from "node:readline"
import { setTimeout as delay } from "node:timers/promises"
import { fileURLToPath } from "node:url"

const { CMSPARK_TEST_WHISPER_GGML, CMSPARK_SYNTHETIC_WAV } = process.env
assert(CMSPARK_SYNTHETIC_WAV && CMSPARK_TEST_WHISPER_GGML && process.argv[2])
function syntheticSpeech(path) {
  const wav = readFileSync(path)
  assert.equal(wav.readUInt32LE(24), 16000)
  assert.equal(wav.readUInt16LE(22), 1)
  assert.equal(wav.readUInt16LE(34), 16)
  const start = wav.indexOf("data") + 8
  assert(start > 8)
  const frames = wav.readUInt32LE(start - 4) / 2
  assert(frames && frames < 160000)
  const samples = new Float32Array(Math.max(frames, 128000) + 117)
  for (let n = 0; n < frames; n++) samples[n] = wav.readInt16LE(start + n * 2) / 32768
  return {frames, samples}
}
const {frames,samples}=syntheticSpeech(CMSPARK_SYNTHETIC_WAV)
const otherVoice=process.env.CMSPARK_SYNTHETIC_WAV_SECOND && syntheticSpeech(process.env.CMSPARK_SYNTHETIC_WAV_SECOND).samples
const id = "abcdefghijklmnopabcdefghijklmnop"
const req = createRequire(import.meta.url)
const { WebSocket } = req("ws")
const load = file => req("tsx/cjs/api").require(fileURLToPath(new URL("../../../" + file, import.meta.url)), fileURLToPath(import.meta.url))
const { WSClient } = load("chrome-extension/src/background/ws-client.ts")
const { createLocalSttAdapter } = load("chrome-extension/src/sidepanel/voice/local-stt-adapter.ts")
const { encodeMonoFloatToWav16k } = load("chrome-extension/src/sidepanel/voice/pcm-encode.ts")
const { readDesktopMeeting } = load("chrome-extension/src/sidepanel/voice/desktop-meeting-share.ts")
const { createPanelMeetingCapture } = load("chrome-extension/src/sidepanel/voice/meeting-panel-continuous.ts")
const { fileToWavSegments,transcribeWavViaStt } = load("chrome-extension/src/sidepanel/voice/meeting-audio-import.ts")
const { meetingDirectoryStore } = load("chrome-extension/src/sidepanel/voice/meeting-directory-store.ts")
const { createRecordingReader, recordingResponse } = load("chrome-extension/src/background/meeting-recording-playback.ts")
const { createMeetingVisualRelay }=load("chrome-extension/src/background/meeting-visual-relay.ts")
const { visualRequest, encodeMeetingFrame, frameMetadata }=load("chrome-extension/src/sidepanel/voice/meeting-visual-client.ts")
const { validVisualMessage } = req("tsx/cjs/api").require("./fixtures/meeting-visual-schema.ts", import.meta.url)
const visualRelay=createMeetingVisualRelay()
const visualSender={id,url:"chrome-extension://"+id+"/sidepanel.html",documentId:randomUUID(),frameId:0}
const imageCalls=[]
function hookVisual(client) {
  const channel=()=>{
    const handlers=new Set()
    return { addListener:f=>handlers.add(f), removeListener:f=>handlers.delete(f), emit:m=>{for (const f of handlers) f(m)} }
  }
  const checked={ getState:()=>client.getState(),
    desktopBrowserConnectionCurrent:()=>client.desktopBrowserConnectionCurrent(),
    send:m=>{
      if(m.type==="meeting.visual.recover" && m.retry_id!==undefined){
        // Native retry is an extension of the archived visual.prepare schema.
        // The legacy corrupt-file quarantine fixture remains immutable.
        const {retry_id,acknowledge,...preview}=m
        assert.equal(acknowledge,true)
        assert.match(retry_id,/^[a-f\d-]{36}$/)
        assert(validVisualMessage({...preview,type:"meeting.visual.prepare"}))
      } else assert(validVisualMessage(m))
      return client.send(m)
    }}
  chrome.runtime.connect=({name})=>{
    assert.equal(name,"cmspark-meeting-visual")
    const rx=channel(), tx=channel(), onDisconnect=channel(), disconnect=()=>onDisconnect.emit()
    visualRelay.attach({sender:visualSender,onMessage:tx,onDisconnect,disconnect,postMessage:rx.emit},id,checked)
    return {onMessage:rx,onDisconnect,disconnect,postMessage:tx.emit}
  }
  const request=chrome.runtime.sendMessage
  chrome.runtime.sendMessage=(m,done)=>m.type.startsWith("meeting.visual.") ?
    Promise.resolve(visualRelay.forward(m,visualSender,id,checked)) : request(m,done)
}
const movie = process.env.CMSPARK_SYNTHETIC_WEBM && readFileSync(process.env.CMSPARK_SYNTHETIC_WEBM)
const { checkedMeetingPcmReply, projectCaptureStatus } = req("tsx/cjs/api").require("./fixtures/meeting-pcm-contract.ts", import.meta.url)
const { validMeetingPcmMessage } = req("tsx/cjs/api").require("./fixtures/meeting-pcm-schema.ts", import.meta.url)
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
const probes = []
let held, cancelled = false
let finishDraft
const server = createServer(async (req,res) => {
  try {
    if (req.url==="/v1/models") {
      assert.equal(req.method,"GET")
      assert(!req.headers.authorization)
      probes.push(req.url)
      res.writeHead(200,{"Content-Type":"application/json"})
      return res.end(JSON.stringify({data:[{id:"fixture"},{id:"fixture-tr"},{id:"fixture-tr"}]}))
    }
    assert.equal(req.url,"/v1/chat/completions")
    let body = ""
    for await (const chunk of req) body += chunk
    const request = JSON.parse(body)
    assert(request.stream && !("tools" in request))
    assert.equal(request.model,process.env.CMSPARK_TEST_TRANSLATION==="1"?"fixture-tr":"fixture")
    if (request.model==="fixture-tr") assert(!req.headers.authorization)
    assert.equal(request.messages.length,2)
    const content=request.messages.at(-1).content
    res.writeHead(200, { "Content-Type": "text/event-stream" })
    const send = result => res.end("data: " + JSON.stringify({ choices:[{delta:{content:JSON.stringify(result)},finish_reason:"stop"}] }) + "\n\ndata: [DONE]\n\n")
    if (Array.isArray(content)) {
      assert.equal(content.length,2)
      const data=JSON.parse(content[0].text)
      assert.deepEqual(Object.keys(data),["nearbyTranscript"])
      assert(data.nearbyTranscript)
      assert.match(content[1].image_url.url,/^data:image\/(png|jpeg);base64,/)
      assert(!Buffer.from(content[1].image_url.url.split(",")[1],"base64").includes("SHOULD_BE_STRIPPED"))
      imageCalls.push(data)
      return send({recognizedText:"Test",description:"Synthetic frame",uncertainties:[]})
    }
    const data = JSON.parse(content)
    calls.push(data)
    if (typeof data.dictation === "string") {
      assert.deepEqual(Object.keys(data),["dictation"])
      return send({text:data.dictation+"。"})
    }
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
    if (calls.length===1 && !data.template && !data.visual) {
      const frame=text=>"data: "+JSON.stringify({choices:[{delta:{content:text}}]})+"\n\n"
      const first=JSON.stringify({items:[{line:1,point:"Synthetic decision",quote:source}]}).slice(0,-1)
      res.write(frame(first.slice(0,15)))
      res.write(frame(first.slice(15)))
      // Finish only after a verified interim line reached the original peer.
      finishDraft=()=>res.end(frame(',"corrections":[]}')+"data: [DONE]\n\n")
      return
    }
    return send({items:[{line:1,point:"Synthetic decision",quote:source}]})
  } catch (e) {
    failure=e;res.destroy()
  }
})
server.listen(0,"127.0.0.1")
await once(server,"listening")
const child = spawn(resolve(process.argv[2]), ["--exact","host::tests::paired_workspace","--ignored","--nocapture"], {
  env: { PATH: process.env.PATH, HOME: dir, TMPDIR: dir, CMSPARK_HOST_FIXTURE: "isolated",
    CMSPARK_TEST_EXTERNAL_ASR: ["1","live"].includes(process.env.CMSPARK_TEST_EXTERNAL_ASR) ? process.env.CMSPARK_TEST_EXTERNAL_ASR : "0",
    CMSPARK_TEST_SPEAKER_ONNX: process.env.CMSPARK_TEST_SPEAKER_ONNX,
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
    const result = await predicate()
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
      if (visualRelay.receive(m)) return
      for (const f of listeners) f(m)
      if (!sent) queue.push(m)
    } catch (e) { failure = e }
  } })
  await client.connectStored()
  hookVisual(client)
  await take(queue,"connection",m => m.type === "connected")
  const rpc = async (type, args = {}) => {
    const id = "rpc-" + ++seq
    assert(client.send({ type, v: 1, ...args, id }))
    return take(queue,type,m => m.id === id)
  }
  assert.equal((await rpc("meeting.create")).code, "need_privacy_ack")
  assert.equal(client.send({ type: "meeting.start", queue_contract: 1, id: "spoof" }), false)
  async function capture(meetingId, modelId = "medium", saveRecording = false, speaker = "Fixture", liveAsr) {
    let state = {}
    const actor = createPanelMeetingCapture({
      meetingId, modelId, env, saveRecording, speaker: speaker||undefined, liveAsr, lang:liveAsr?"zh-Hans":undefined,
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
    // The actual button remains disabled until the previous model has
    // finished retiring. Use the same state, not a timing assumption.
    await wait("previous meeting worker retirement",async ()=>(await command("meeting-status")).available)
    assert.equal((await command("approve-meeting")).granted,true)
    const ready = await take(queue,"model",m => m.type === "voice.model.state" && m.models[m.localModelId].status === "ready")
    const created = await rpc("meeting.create", { title: "Synthetic" })
    assert.equal(created.type, "meeting.created")
    return { meeting: created.meeting.id, model: ready.localModelId }
  }
  const files = () => readdirSync(dir, { recursive: true }).filter(name => name.includes("Meetings"+sep) && !name.endsWith(".webm"))
  const persist=createMeetingPersistence({
    send(m,done){done({ok:client.send(m)})},
    subscribe(f){listeners.add(f);return ()=>listeners.delete(f)},
  })
  async function testFileImport() {
    const neural = process.env.CMSPARK_TEST_GROUP_FILE === "1"
    if(neural){
      await command("register-speaker")
      await take(queue,"speaker",m=>m.type==="voice.model.state"&&m.diarizeModel?.status==="ready")
    }
    const prevCalls=calls.length,before=opened
    await wait("new desktop file approval",async ()=>(await command("meeting-status")).available)
    assert.equal((await rpc("meeting.asr.get")).state.desktop_file_nonce,null)
    assert.equal((await command("approve-meeting-file")).granted,true)
    const fileReady=await take(queue,"file model",m=>m.type==="voice.model.state" && m.models[m.localModelId].status==="ready")
    const target=(await rpc("meeting.asr.get")).state
    const fileOwner=(await persist.create({title:"Synthetic voice import"})).id
    const fileRead=()=>persist.request(fileOwner,"meeting.get","meeting.get_result")
    assert(target.desktop_file && target.ready && target.model===fileReady.localModelId)
    assert.equal((await fileRead()).desktop_file_nonce,target.desktop_file_nonce)
    assert.equal((await command(neural?"approve-embedding":"approve-meeting-grouping")).allowed,true)
    const combined=new Float32Array(45*16000+samples.length)
    if(neural) combined.set(otherVoice || samples,0)
    combined.set(samples,45*16000)
    const fileData=await fileToWavSegments(new Blob([combined]),{
      encodeOnDemand:true,
      audioContextFactory:()=>({
        decodeAudioData:async()=>({sampleRate:16000,numberOfChannels:1,length:combined.length,duration:combined.length/16000,getChannelData:()=>combined}),
        async close(){},
      }),
    })
    assert(fileData.ok && fileData.segments.length===2)
    const fileSid=i=>"mtg-imp-native-"+fileOwner+"-"+i+"-"+target.desktop_file_nonce
    assert.equal(client.send({type:"voice.stt.start",v:1,sessionId:fileSid(0)+"x"}),false)
    const fileCount=files().length
    let sendCount=0
    for (const segment of fileData.segments) {
      const result=await transcribeWavViaStt({
        wav:segment.wav,sessionId:fileSid(segment.index),modelId:target.model,lang:"system",
        desktop:{totalFrames:combined.length,endFrame:Math.round(segment.t1Sec*16000)},
        send(m){assert(client.send(m));if(m.type==="voice.stt.chunk")sendCount++},
        onMessage(f){listeners.add(f);return ()=>listeners.delete(f)},
      })
      assert.equal(result.ok,true,result.code)
      if(segment.index===0 && !neural){
        assert.equal(result.text,"")
        assert.equal(files().length,fileCount)
        assert.equal(sendCount,6)
        assert.equal(client.send({type:"voice.stt.end",v:1,sessionId:fileSid(0),totalSeq:6}),true)
        assert.equal((await take(queue,"old file block",m=>m.type==="voice.stt.error"&&m.sessionId===fileSid(0))).code,"stale_capture")
      }else assert(result.text.length>0)
    }
    const imported=await fileRead()
    assert(imported.ended_at && !imported.privacy.audio_retained)
    assert.deepEqual(imported.transcript,imported.original_transcript)
    if(neural){
      const {diarizeViaEmbeddingUpload,wavToRawPcm}=load("chrome-extension/src/sidepanel/voice/meeting-diarize-upload.ts")
      assert.equal(imported.transcript.length,2)
      assert.equal(imported.desktop_acoustic.method,"embedding")
      assert.equal(imported.desktop_acoustic.failed,false)
      assert.equal(imported.desktop_acoustic.usable,2)
      let request
      const pcms=fileData.segments.map(s=>wavToRawPcm(s.wav))
      const group=pcmSegments=>diarizeViaEmbeddingUpload({meetingId:fileOwner,pcmSegments,k:2,mode:"embedding",
        send(m){if(m.type==="meeting.auto_diarize")request=m;assert(client.send(m))},
        onMessage(f){listeners.add(f);return ()=>listeners.delete(f)}})
      const tampered=pcms.map(p=>new Uint8Array(p))
      tampered[0][0]^=1
      const rejected=await group(tampered)
      assert(!rejected.ok && rejected.code==="pcm_mismatch",JSON.stringify(rejected))
      await fileRead()
      const result=await group(pcms)
      assert(result.ok,JSON.stringify(result))
      const after=await fileRead()
      assert(!after.desktop_acoustic)
      assert.deepEqual(after.transcript.map(v=>v.speaker),["发言人1","发言人2"])
      assert.deepEqual(after.original_transcript,imported.original_transcript)
      assert(request && client.send(request))
      await take(queue,"spent pcm session",m=>m.type==="meeting.error")
      assert.equal(calls.length,prevCalls)
      assert(!files().some(n=>n.endsWith(".wav")))
      await command("revoke-meeting")
      console.log("PASS 3D-Speaker original TS upload, tampered PCM denial, verified local embeddings, anonymous grouping and one-use receipt")
      return
    }
    assert.equal(imported.transcript.length,1)
    assert.equal(imported.transcript[0].t0,45)
    assert.equal(imported.transcript[0].t1,combined.length/16000)
    assert.equal(imported.desktop_acoustic.usable,1)
    assert.equal((await rpc("meeting.auto_diarize",{meeting_id:fileOwner,mode:"audio_cluster",privacy_ack_v1:true,preserve_manual:true,k:2,
      desktop_acoustic_token:imported.desktop_acoustic.token})).code,"acoustic_insufficient")
    assert.equal(files().length,fileCount+1)
    assert(!files().some(n=>n.endsWith(".wav")))
    assert.equal(calls.length,prevCalls)
    assert.equal(opened,before)
    await command("revoke-meeting")
    await wait("revoke native preview",()=>queue.some(m=>m.type==="voice.model.state"&&m.models[m.localModelId].status==="absent"))
    assert.equal((await rpc("meeting.asr.get")).state.desktop_file_nonce,null)
    assert.equal(client.send({type:"voice.stt.start",v:1,sessionId:fileSid(0)}),false)
    console.log("PASS explicit file-only grant, real TS WAV splitting and Whisper, stale sequence rejection, no saved audio")
  }
  async function testVoiceInput() {
    const send = data => assert(client.send({v:1,...data}),data.type)
    const state = test => take(queue,"voice state",m=>m.type==="voice.model.state" && test(m.desktopVoice))
    const noAuth = {type:"voice.dictation.hold_state",v:1,sessionId:"v-unapproved-voice",active:true}
    assert.equal(client.send(noAuth),false)
    send({type:"voice.model.get_state"})
    const initial = await state(d=>!d.dictation)
    assert.equal(initial.lastDownloadError,null)
    assert.equal(initial.modelPrewarm,false)
    assert.deepEqual(initial.desktopVoice.registered,[])
    const denied=await rpc("voice.model.download",{modelId:"small",source:"settings"})
    assert.equal(denied.type,"voice.model.error")
    const prefs=await rpc("voice.model.set_prefs",{source:"settings",postprocessFillers:false,
      postprocessLowercase:true,postprocessStripPunct:false})
    assert.equal(prefs.postprocessLowercase,true)
    assert.equal((await rpc("voice.model.set_prefs",{source:"settings",modelDownloadEndpoint:"https://fixture.invalid"})).type,"error")
    const propose=(type,modelId)=>rpc("voice.model."+type,{source:"settings",modelId,user_gesture:true})
    const candidate=await propose("download","small")
    assert.equal(candidate.desktopVoice.operation.status,"install")
    assert(!readdirSync(dir,{recursive:true}).some(n=>n.includes("SpeechModels")))
    assert.equal((await propose("cancel","small")).desktopVoice.operation,undefined)
    const speaker = initial.diarizeModel.modelId
    assert.equal(speaker,"3dspeaker_speech_eres2net_sv_en_voxceleb_16k")
    assert.equal(initial.diarizeModel.status,"absent")
    const request={source:"settings",user_gesture:true}
    for (const extra of [{user_gesture:false},{source:"meeting"},{modelId:"small"},{url:"https://fixture.invalid"},{path:"speaker.onnx"}]) {
      assert.equal((await rpc("voice.model.diarize_download",{...request,...extra})).type,"voice.model.error")
    }
    assert.equal((await propose("download",speaker)).type,"voice.model.error")
    assert.equal((await rpc("voice.model.diarize_delete",request)).type,"voice.model.error")
    const pending = await rpc("voice.model.diarize_download",request)
    assert.equal(pending.desktopVoice.operation.status,"install")
    assert.equal(pending.desktopVoice.operation.modelId,speaker)
    assert.equal(pending.diarizeModel.status,"absent")
    assert.equal((await propose("cancel",speaker)).type,"voice.model.error")
    assert.equal((await rpc("voice.model.diarize_cancel",request)).desktopVoice.operation,undefined)
    assert.equal((await rpc("voice.model.diarize_cancel",request)).type,"voice.model.error")
    assert(!readdirSync(dir,{recursive:true}).some(n=>n.includes("SpeechModels")))
    if(process.env.CMSPARK_TEST_SPEAKER_ONNX){
      await command("register-speaker")
      const registered=await take(queue,"verified speaker model",m=>m.type==="voice.model.state"&&m.diarizeModel?.status==="ready")
      assert.equal(registered.diarizeModel.bytesOnDisk,26485264)
      assert.deepEqual(registered.desktopVoice.registered,[])
      assert(!JSON.stringify(registered).includes("speaker.onnx"))
      assert.equal((await rpc("voice.model.diarize_delete",request)).desktopVoice.operation.status,"remove")
      assert.equal((await rpc("voice.model.diarize_cancel",request)).diarizeModel.status,"ready")
    }
    await command("register-weight")
    const enrolled = await state(d=>d.registered.includes("medium"))
    assert.equal(enrolled.desktopVoice.active,"medium")
    assert.equal((await propose("delete","medium")).desktopVoice.operation.status,"remove")
    assert.deepEqual((await propose("cancel","medium")).desktopVoice.registered,["medium"])
    assert(!JSON.stringify(enrolled).includes("ggml-medium"))
    const change = {type:"voice.model.set_active",modelId:"medium",source:"settings",user_gesture:true}
    send({...change,expected_active:"small"})
    await take(queue,"stale switch refused",m=>m.type==="voice.model.error")
    send({...change,expected_active:"medium"})
    await state(d=>d.active==="medium")
    assert.equal(client.send(noAuth),false)
    const preload=process.env.CMSPARK_TEST_PRELOAD==="1"
    const warm=(enabled,other={})=>rpc("voice.model.set_prefs",{
      source:"settings",expected_active:"medium",user_gesture:true,modelPrewarm:enabled,...other,
    })
    if(preload) {
      assert.equal((await warm(true,{user_gesture:false})).type,"error")
      assert.equal((await warm(true,{expected_active:"small"})).type,"error")
      const start=Date.now()
      assert.equal((await command("approve-dictation")).granted,true)
      const cold=await state(d=>d.dictation)
      assert.equal(cold.desktopVoice.preloadHits,0)
      const loaded=Date.now()-start
      assert.equal((await warm(true)).type,"error")
      await command("revoke-meeting")
      await wait("cold engine retirement",async()=>(await command("meeting-status")).available)
      const before=Date.now()
      const enabled=await warm(true)
      assert.equal(enabled.modelPrewarm,true)
      const prepared=enabled.desktopVoice.preload==="ready"?enabled:await state(d=>d.preload==="ready")
      assert.equal(prepared.desktopVoice.preloadHits,0)
      assert.equal(prepared.desktopVoice.dictation,false)
      assert.equal(client.send(noAuth),false)
      console.log("PASS cold authorization "+loaded+"ms, background preload "+(Date.now()-before)+"ms, no audio permission")
    }
    const started=Date.now()
    assert.equal((await command("approve-dictation")).granted,true)
    const granted=await state(d=>d.dictation)
    assert.equal(granted.desktopVoice.preloadHits,preload?1:0)
    if(preload) console.log("PASS warm authorization "+(Date.now()-started)+"ms, independent state")
    assert(!("desktop_voice_nonce" in granted))
    assert.equal(granted.models.medium.status,"ready")
    assert.equal(granted.desktopVoice.refine,false)
    const sessionId=granted.desktopVoice.session
    assert.equal(client.send(noAuth),false)
    assert.notEqual((await rpc("meeting.create")).type,"meeting.created")
    await command("approve-assistant")
    await state(d=>d.refine && d.session===sessionId)
    console.log("PASS real verified enrollment, stale selection rejected, single-purpose consent, no path or token in panel")
    const press=async active=>{
      send({type:"voice.dictation.hold_state",active,chord:"Alt+Space",sessionId})
      await take(queue,"press acknowledgement",m=>m.type==="voice.dictation.hold_state_ack" && m.active===active)
    }
    const classic=process.env.CMSPARK_TEST_DICTATION==="classic"
    if(!classic)await press(true)
    const transcript=[]
    let ready=false, ended=false, pushed
    const adapter=createLocalSttAdapter({
      onStart(){ready=true},onEnd(){ended=true},onError(code){failure=Error("dictation "+code)},
      onResult(result){if(result.finalChunk)transcript.push(result.finalChunk)},
    },{
      modelId:"medium",send,onMessage(fn){listeners.add(fn);return ()=>listeners.delete(fn)},
      startCapture:async()=>({
        abort(){}, async stop(){return encodeMonoFloatToWav16k(samples,16000)}
      }),
      startPcmStreamCapture:async opts=>{
        pushed=opts.onPcmChunk
        return {backend:"audioworklet",abort(){},async stop(){}}
      },
    })
    try{
      adapter.start({sessionId,modelId:"medium",mode:classic?"classic":"continuous",streamPartial:!classic,segmentMs:30000,hardCapMs:45000})
      await wait("capture opened",()=>ready)
      if(!classic){
        const pcm=encodeMonoFloatToWav16k(samples,16000).slice(44)
        for(let i=0;i<pcm.length;i+=4096) pushed(pcm.subarray(i,i+4096))
        await press(false)
      }
      adapter.stop()
      await wait("dictated result",()=>ended)
    }finally{adapter.destroy()}
    if(failure) throw failure
    const text=transcript.join("").trim()
    assert(text.length>0)
    await state(d=>d.session===sessionId && !d.dictation)
    const refine={type:"voice.refine.request",sessionId,refineGen:1,text}
    send({...refine,text:"substituted text"})
    await take(queue,"refuse unrelated text",m=>m.type==="voice.refine.error")
    assert.equal(calls.length,0)
    send(refine)
    const corrected=await take(queue,"verified refine",m=>m.type==="voice.refine.result")
    assert.equal(corrected.sessionId,sessionId)
    assert.equal(corrected.text,text+"。")
    send(refine)
    await take(queue,"refuse replay",m=>m.type==="voice.refine.error")
    assert.deepEqual(calls,[{dictation:text}])
    // Discard old selection snapshots. Only the post-revocation state can
    // attest that the SW has already removed its socket-bound nonce.
    while(queue.some(m=>m.type==="voice.model.state")) queue.splice(queue.findIndex(m=>m.type==="voice.model.state"),1)
    await command("revoke-meeting")
    await state(d=>!d.session && !d.dictation)
    assert.equal(client.send(refine),false)
    if(preload) {
      await wait("first decoder retirement",async()=>(await command("meeting-status")).available)
      const start=Date.now()
      assert.equal((await command("approve-dictation")).granted,true)
      const second=await state(d=>d.dictation && d.session!==sessionId)
      assert.equal(second.desktopVoice.preloadHits,2)
      assert.equal(client.send(refine),false)
      console.log("PASS second warm authorization "+(Date.now()-start)+"ms, no replay")
      await command("revoke-meeting")
      await wait("second decoder retirement",async()=>(await command("meeting-status")).available)
      const disabled=await warm(false)
      assert.equal(disabled.modelPrewarm,false)
      assert.equal(disabled.desktopVoice.preload,"idle")
      assert.equal(disabled.desktopVoice.preloadHits,0)
    }
    assert.equal(files().length,0)
    assert.equal(opened,0)
    console.log("PASS "+(classic?"classic WAV":"press/release PCM")+", TS adapter to real Whisper, single bound local refinement, revoke, no archive")
  }
  async function testExternalFile(){
    // Only the test host replaces the reserved .invalid destination by its
    // loopback TLS peer and pins that individual synthetic certificate.
    const { beginMeetingExternalImport, meetingAsrState }=load("chrome-extension/src/sidepanel/voice/meeting-external-asr.ts")
    const get=async()=>meetingAsrState(await rpc("meeting.asr.get"))
    const initial=await get()
    assert(initial.desktop_remote && initial.mode==="local")
    const set={desktop_remote:true,source:"settings",mode:"external",expected_identity:initial.configIdentity,
      external:{style:"openai",baseUrl:"https://fixture.invalid/v1",model:"fixture-transcribe",apiKey:"fixture-synthetic-key"}}
    const proposed=meetingAsrState(await rpc("meeting.asr.set",set))
    assert.equal(proposed.ready,false)
    assert(!JSON.stringify(proposed).includes("fixture-synthetic-key"))
    assert.equal(client.send({...set,type:"meeting.asr.set",id:"stale"}),false)
    assert.equal((await rpc("meeting.create")).code,"need_privacy_ack")
    const media={index:0,wav:encodeMonoFloatToWav16k(samples.subarray(0,32000),16000),t0Sec:0,t1Sec:2}
    const options={desktop:true,request:m=>rpc(m.type,m),configIdentity:proposed.configIdentity,segments:[media],
      requestTimeoutMs:proposed.requestTimeoutMs,lang:"zh-CN",signal:new AbortController().signal}
    assert.equal((await beginMeetingExternalImport(options)).ok,false)
    assert((await command("approve-external-fixture")).granted)
    const ready=await wait("confirmed recipient",async()=>{const target=await get();return target.ready && target})
    assert(ready.ready && ready.normalizedUrl==="https://fixture.invalid/v1/audio/transcriptions")
    const {meeting}=await rpc("meeting.create",{title:"Synthetic transfer"})
    assert.equal((await capture(meeting.id)).state.started,undefined)
    if(process.env.CMSPARK_TEST_EXTERNAL_ASR==="live"){
      assert.equal(ready.desktop_live,true)
      assert.equal((await beginMeetingExternalImport(options)).ok,false)
      const wrong=await capture(meeting.id,"medium",false,null,initial.configIdentity)
      assert(!wrong.state.started)
      wrong.actor.destroy()
      assert.equal(opened,0)
      const save=await capture(meeting.id,"medium",true,null,ready.configIdentity)
      assert(!save.state.started)
      save.actor.destroy()
      assert.equal(opened,0)
      const active=await capture(meeting.id,"medium",false,null,ready.configIdentity)
      assert(active.state.started,active.state.error)
      for(let offset=0;offset<32000;offset+=640){
        processor.onaudioprocess({currentFrame:offset,inputBuffer:{getChannelData:()=>samples.subarray(offset,offset+640)}})
      }
      await active.actor.stop()
      const end=await wait("external live seal",()=>active.state.end)
      assert.equal(end.completion.outcome,"complete")
      assert.equal(end.committed_end,32000)
      const loaded=(await rpc("meeting.get",{meeting_id:meeting.id})).meeting
      assert.deepEqual(loaded.transcript.map(t=>t.text),["Synthetic transcript"])
      await wait("consume live recipient",async()=> !(await get()).keyConfigured)
      assert(!files().some(n=>n.endsWith(".wav")))
      assert.equal(opened,1)
      assert.equal(closed,1)
      assert.equal(calls.length,0)
      console.log("PASS live mic grant only, no file or retention, TS continuous capture, q1 to confirmed TLS fixture, real journal and end")
      return
    }
    const task=await beginMeetingExternalImport(options)
    assert.equal(task.ok,true)
    const wrong=media.wav.slice()
    wrong[62]^=1
    assert.equal((await task.transcribe({...media,wav:wrong})).code,"external_segment_mismatch")
    const result=await task.transcribe(media)
    assert.deepEqual(result,{ok:true,text:"Synthetic transcript"})
    task.dispose()
    assert(await persist.write(meeting.id,"meeting.append_transcript",{source:"stt",text:result.text}))
    assert(await persist.write(meeting.id,"meeting.set_transcript",{text:result.text,source:"user_edit",silence_cut:false}))
    const loaded=(await rpc("meeting.get",{meeting_id:meeting.id})).meeting
    assert.deepEqual(loaded.transcript.map(t=>t.text),[result.text])
    const after=await get()
    assert.equal(after.mode,"local")
    assert.equal(after.keyConfigured,false)
    assert.notEqual(after.configIdentity,proposed.configIdentity)
    assert.equal((await task.transcribe(media)).ok,false)
    assert.equal(opened,0)
    assert(!files().some(n=>n.endsWith(".wav")))
    assert.equal(calls.length,0)
    console.log("PASS native WS, one-file desktop grant, TS SHA-256 manifest, tamper/replay refusal, TLS fixture and saved transcript")
  }
  async function testTranslationModel(){
    const send=async m=>{
      const id="model-center-"+randomUUID()
      assert(client.send({...m,id}))
      return take(queue,"configuration reply",r=>r.id===id)
    }
    const base="http://127.0.0.1:"+server.address().port+"/v1"
    const ask={type:"model.translation.models",base_url:base}
    assert.equal((await send({...ask,base_url:"https://fixture.invalid/v1"})).type,"error")
    assert.equal((await send({...ask,arbitrary:"untrusted"})).type,"error")
    const listed=await send(ask)
    assert.deepEqual(listed.models,["fixture","fixture-tr"])
    assert.equal(probes.length,1)
    const center=await send({type:"model.center.get"})
    const action={kind:"set_translation",mode:"local",base_url:base,model_name:"fixture-tr",temperature:null,
      reasoning_effort:null,reasoning_wire:null,layout_receiver:"vision",layout_timeout_ms:null}
    const saved=await send({type:"model.center.save",config_revision:center.config_revision,action})
    assert.equal(saved.model_center.translation.local.model_name,"fixture-tr")
    assert.equal(saved.model_center.main_model?.model_name,center.model_center.main_model?.model_name)
    assert((await command("approve-meeting-text")).granted)
    const {meeting}=await rpc("meeting.create",{title:"Synthetic text"})
    await command("approve-assistant")
    const free={text:"Synthetic message",language:"English"}
    const ticket=await rpc("meeting.translation.prepare",free)
    assert.equal(ticket.model,"fixture-tr")
    assert.equal(ticket.endpoint,base)
    const result=await rpc("meeting.translation.run",{...free,token:ticket.token})
    assert.equal(result.text,"Translated.")
    const stale=await rpc("meeting.translation.prepare",free)
    await send({type:"model.center.save",config_revision:saved.config_revision,
      action:{kind:"set_translation",mode:"inherit",inherit_target:"chat",layout_receiver:"vision",layout_timeout_ms:null}})
    assert.notEqual((await rpc("meeting.translation.run",{...free,token:stale.token})).type,"meeting.translation.result")
    assert.equal(calls.length,1)
    assert.equal(opened,0)
    assert(meeting.id)
    console.log("PASS configured loopback model list, independent credential-free translation, changed receiver revokes pending approval")
  }
  if(process.env.CMSPARK_TEST_TRANSLATION==="1"){
    await testTranslationModel()
  }else if(["1","live"].includes(process.env.CMSPARK_TEST_EXTERNAL_ASR)){
    await testExternalFile()
  }else if(["1","classic"].includes(process.env.CMSPARK_TEST_DICTATION)){
    await testVoiceInput()
  }else if(process.env.CMSPARK_TEST_FILES==="only"){
    assert.equal(files().length,0)
    await testFileImport()
    assert.equal(files().length,process.env.CMSPARK_TEST_GROUP_FILE === "1"?2:1)
    assert.equal(opened,0)
  }else{
  const { meeting, model } = await approve()
  const inMeeting=(type,fields={})=>rpc("meeting."+type,{meeting_id:meeting,...fields})
  const initialMeeting = (await inMeeting("get")).meeting
  assert.equal(initialMeeting.desktop_video_supported, true)
  assert.equal(initialMeeting.desktop_video_allowed, false)
  assert.equal(initialMeeting.desktop_wave_allowed, false)
  if (movie) {
    await command("approve-video")
    assert.equal((await inMeeting("get")).meeting.desktop_video_allowed,true)
  }
  assert.equal((await inMeeting("live",{action:"prepare"})).code,"assistant_not_approved")
  await command("approve-assistant")
  await command("grant-meeting-disclosure")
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
  let recordingId, replay, finishMovie
  async function beginMovie() {
    let polls=0
    recordingId=(await wait("id",()=>state.status?.capture_id))
    const req=async frame=>{
      assert(client.send({v:1,...frame}))
      const reply=await take(queue,frame.type,m=>m.id===frame.id)
      if(reply.type==="meeting.video.verifying") polls++
      return reply
    }
    const store=meetingDirectoryStore(req,meeting,recordingId)
    const row={state:"open",chunks:0}
    await assert.rejects(meetingDirectoryStore(req,meeting,randomUUID()).save(row))
    await store.save(row)
    await assert.rejects(store.save(row))
    const failed=await req({id:meeting,capture_id:recordingId,type:"meeting.video.append",offset:42,data:"AAAA"})
    assert.equal(failed.type,"meeting.error")
    const mid=Math.min(1024*1024,Math.floor(movie.length/2))
    await store.append(row,new Blob([movie.subarray(0,mid)]),1000)
    return async ()=>{
      await store.append(row,new Blob([movie.subarray(mid)]),2000)
      await store.save({state:"complete",elapsedMs:2000})
      const [file]=(await inMeeting("recordings.list")).recordings
      assert.equal(file.name,recordingId+".webm")
      assert.equal(file.bytes,movie.length)
      const reader=createRecordingReader(frame=>client.send(frame))
      listeners.add(m=>reader.receive(m))
      replay=(name=file.name,range)=>recordingResponse(new Request("https://localhost/recording?"+
          new URLSearchParams({meeting,file:name,size:String(file.bytes)}),{headers:range?{Range:range}:{}}),reader.open())
      assert.equal((await replay("../"+file.name)).status,404)
      const range=await replay(file.name,"bytes=32-123")
      assert.equal(range.status,206)
      assert.deepEqual(Buffer.from(await range.arrayBuffer()),movie.subarray(32,124))
      if (movie.length<8*1024*1024) {
        assert.deepEqual(Buffer.from(await (await replay()).arrayBuffer()),movie)
      } else {
        const tail=await replay(file.name,"bytes=-8192")
        assert.deepEqual(Buffer.from(await tail.arrayBuffer()),movie.subarray(-8192))
        const archive=readdirSync(dir,{recursive:true}).find(name=>name.includes("Meetings"+sep) && name.endsWith(".webm"))
        assert(movie.equals(readFileSync(join(dir,archive))))
      }
      assert(polls>0)
      console.log("PASS TS video writer, scoped byte-exact archive and replay,",movie.length,"bytes,",polls,"verification polls")
    }
  }
  const accept = async (from, to, position = from) => {
    processor.onaudioprocess({ currentFrame: position, inputBuffer: { getChannelData: () => samples.subarray(from, to) } })
    if (to - from === 640) await wait("accepted", () => state.status.server_received_end >= to)
  }
  for (let i = 0; i < samples.length; i += 640) {
    await accept(i, Math.min(i+640, samples.length))
  }
  let received = samples.length
  if (process.env.CMSPARK_TEST_CONTINUOUS_PCM === "1") {
    // Preserve the same final partial block. Every 40 ms
    // supply a real PCM block and require an acknowledgment of its full
    // credits. Never exceed the live protocol's 60-second queue capacity.
    const silence = new Float32Array(640)
    while (state.status.saved_text_segments < 1 && received + silence.length <= 16000 * 60) {
      await delay(40)
      assert(!state.end && !state.error, state.error ?? state.end?.completion?.outcome)
      processor.onaudioprocess({ currentFrame: received, inputBuffer: { getChannelData: () => silence } })
      received += silence.length
      const credited = received - received % silence.length
      await wait("continuous PCM credit", () => state.status.server_received_end >= credited)
    }
    assert(state.status.saved_text_segments >= 1, "CPU decoder exceeded capture queue")
    console.log("PASS continuous microphone input during decoding,", received, "samples")
  }
  await wait("durable segment", () => state.status.saved_text_segments >= 1)
  assert.equal(files().length, 1)
  assert(files()[0].endsWith(".txt"))
  const original = join(dir,files()[0])
  const first = readFileSync(original, "utf8")
  assert(first.length > 20)
  const liveRun=randomUUID()
  const onDraft=inMeeting("live",{action:"run",token:live.token,run:liveRun})
  const preview=await take(queue,"verified pending live item",m=>m.type==="meeting.live.delta")
  assert.equal(preview.meeting_id,meeting)
  assert.equal(preview.run,liveRun)
  assert(preview.text.includes("Synthetic decision") && !preview.text.includes("SYNTHETIC GLOSSARY"))
  assert(!preview.text.includes('{"items":'))
  assert.equal(readFileSync(original,"utf8"),first)
  finishDraft()
  const draft=await onDraft
  assert.equal(preview.text,draft.draft)
  assert.equal(draft.type,"meeting.live.result",draft.message)
  assert(draft.draft.includes("Synthetic decision") && draft.corrected)
  assert.equal((await inMeeting("live",{action:"run",token:live.token,run:randomUUID()})).code,"stale")
  assert.equal(calls.length,1)
  console.log("PASS explicit desktop grant, immutable glossary and live summary bound to committed transcript")
  if (movie) finishMovie=await beginMovie()
  await actor.stop()
  if (finishMovie) await finishMovie()
  const status = await wait("drained", () => state.end)
  assert.equal(status.completion.outcome, "complete")
  assert.equal(status.server_received_end, received)
  assert.equal(status.committed_end, received)
  const saved = (await rpc("meeting.get", { meeting_id: meeting })).meeting
  assert(saved.original_transcript[0].text && first.includes(saved.original_transcript[0].text.slice(0, 4)))
  assert.equal(saved.privacy.audio_retained, !!movie)
  assert.equal((await rpc("meeting.end", { meeting_id: meeting })).type, "meeting.ended")
  assert.equal(closed, 1)
  console.log("PASS real TS credit flow, committed Whisper text and final partial block")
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
  const fields={text,reference_notes:"SYNTHETIC NOTE",reference_name:"notes.md",expected_revision:null,include_visual:true}
  const current=await saveMeetingMaterials({id:meeting,text,referenceNotes:fields.reference_notes,referenceName:fields.reference_name,
      persistence:persist,expectedRevision:null})
  assert.equal(current.reference_notes,fields.reference_notes)
  const visual=(action,reply,fields={})=>visualRequest(meeting,action,reply,fields)
  let frame
  if (movie) {
    const image=Buffer.concat([Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=","base64"),Buffer.from("SHOULD_BE_STRIPPED")])
    frame={frameId:randomUUID(),recordingId,meetingId:meeting,timeMs:350,width:1,height:1,mime:"image/png",
      sha256:createHash("sha256").update(image).digest("hex"),blob:new Blob([image])}
    const prepare=(rows=[frame])=>visual("prepare","prepared",{frames:rows.map(frameMetadata)})
    const execute=async (p,rows=[frame])=>visual("execute","finished",{consent_token:p.consent_token,frames:await Promise.all(rows.map(encodeMeetingFrame))})
    await assert.rejects(prepare(),e=>e.code==="vision_not_approved")
    await command("approve-vision")
    await assert.rejects(prepare([{...frame,recordingId:randomUUID()}]))
    const second={...frame,frameId:randomUUID()}
    const batch=await prepare([frame,second])
    assert(batch.frames[0].nearbyTranscript)
    const owner=visualSender.documentId
    visualSender.documentId=randomUUID()
    await assert.rejects(execute(batch,[frame,second]),e=>e.code==="consent_changed")
    visualSender.documentId=owner
    await assert.rejects(execute(batch,[frame,{...second,blob:new Blob([Buffer.alloc(image.length)])}]),e=>e.code==="consent_changed")
    const {retry}=await visual("list","listed")
    assert.deepEqual(retry.frames.map(f=>f.frameId),[frame.frameId,second.frameId])
    const recover=(rows)=>visual("recover","prepared",{retry_id:retry.retry_id,acknowledge:true,frames:rows.map(frameMetadata)})
    await assert.rejects(recover([frame]),e=>e.code==="consent_changed")
    const fresh=await recover([frame,second])
    assert.notEqual(fresh.consent_token,batch.consent_token)
    await assert.rejects(recover([frame,second]),e=>e.code==="consent_changed")
    await visual("cancel","cancelled",{consent_token:fresh.consent_token})
    assert.equal(imageCalls.length,0)
    const cancelled=await prepare()
    await visual("cancel","cancelled",{consent_token:cancelled.consent_token})
    await assert.rejects(execute(cancelled))
    assert.equal(imageCalls.length,0)
    const ready=await prepare()
    assert.deepEqual((await execute(ready)).completed,[frame.frameId])
    assert.equal((await visual("list","listed")).retry,null)
    await assert.rejects(execute(ready))
    assert.equal(imageCalls.length,1)
    assert.equal((await visual("list","listed")).evidence[0].description,"Synthetic frame")
    console.log("PASS TS visual relay, separate desktop approval, owner, cancellation, whole-batch digest checks and stripped metadata")
  }
  const reviewed=await persist.prepareMinutes(meeting,fields)
  assert.equal(reviewed.material.selected.length,1)
  const confirmed={...fields,consent_token:reviewed.consent_token,selected_confirmed:1}
  if (movie) {
    assert.equal(reviewed.material.visual_sources[0].frameId,frame.frameId)
    assert.equal((await inMeeting("generate_minutes",confirmed)).code,"minutes_consent_changed")
    confirmed.visual_frames_confirmed=1
  }
  assert.equal((await inMeeting("generate_minutes",{...confirmed,template_md:"changed"})).code,"minutes_consent_changed")
  assert.equal(calls.length,2)
  const generated=await inMeeting("generate_minutes",confirmed)
  assert.equal(generated.type,"meeting.minutes_result",generated.message)
  assert.equal(calls[2].reference,fields.reference_notes)
  if (movie) {
    assert.equal(calls[2].visual[0].recognizedText,"Test")
    assert.equal(generated.minutes.visual_sources[0].frameId,frame.frameId)
  }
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
  assert.equal((await inMeeting("recordings.list")).recordings.length,movie?1:0)
  assert.equal(files().filter(name=>name.endsWith(".md")).length,3)
  assert.equal(readFileSync(original,"utf8"),first)
  if (movie) {
    await visual("remove","removed",{frameId:frame.frameId})
    assert.deepEqual((await visual("list","listed")).evidence,[])
    assert((await inMeeting("get")).meeting.minutes.stale)
  }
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
  const beforeEdit=calls.length
  assert.equal((await inMeeting("bulk_speaker",{speaker:"reviewer"})).code,"assistant_not_approved")
  assert.equal((await command("approve-meeting-edits")).allowed,true)
  const relabelled=await persist.request(meeting,"meeting.bulk_speaker","meeting.updated",{speaker:"reviewer"})
  assert.equal(relabelled.transcript[0].speaker,"reviewer")
  assert.deepEqual(relabelled.original_transcript,saved.original_transcript)
  assert.equal((await inMeeting("translation.prepare",lang)).code,"assistant_not_approved")
  assert.equal(readFileSync(original,"utf8"),first)
  assert.equal(calls.length,beforeEdit)
  let completed=files().length
  console.log("PASS revoked assistant closes in-flight model stream without revoking access to the current meeting")
  await command("revoke-meeting")
  if (movie) assert.equal((await replay()).status,404)
  assert.equal((await rpc("meeting.get", { meeting_id: meeting })).type, "meeting.error")
  await wait("previous grant retired",async ()=>(await command("meeting-status")).available)
  for (const answer of ["share-reject","share-confirm"]) {
    await command("share-last-minutes")
    await wait("scoped GPUI prompt",async ()=>(await command("share-question")).pending)
    assert.deepEqual((await rpc("meeting.list")).meetings,[])
    await command(answer)
  }
  await wait("approved desktop share",async ()=>(await command("meeting-status")).sharing)
  const recent=(await rpc("meeting.list")).meetings
  assert.equal(recent.length,1)
  assert(recent[0].desktop_read_only && !recent[0].transcript && !recent[0].minutes)
  const alias=recent[0].id
  assert.notEqual(alias,meeting)
  assert.equal((await rpc("meeting.get",{meeting_id:meeting})).type,"meeting.error")
  assert.equal((await rpc("meeting.recordings.list",{meeting_id:alias})).type,"meeting.error")
  assert.equal((await rpc("meeting.delete",{meeting_id:alias})).type,"meeting.error")
  // Legacy deleteWorkbenchMeeting places the meeting ID in the actual
  // request ID field. The read-only alias cannot authorize removal either.
  assert(client.send({type:"meeting.delete",v:1,id:alias}))
  assert.equal((await take(queue,"legacy delete refused",m=>m.id===alias)).type,"meeting.error")
  assert.equal((await rpc("meeting.set_transcript",{meeting_id:alias,text:"forbidden",source:"user_edit"})).type,"meeting.error")
  let viewed
  const dismiss=readDesktopMeeting(alias,body=>{viewed=body})
  await wait("shared meeting opened",()=>!!viewed)
  assert.equal(viewed.minutes,edited.minutes.raw_md)
  assert(viewed.transcript.length>0 && !viewed.transcript.includes("SYNTHETIC GLOSSARY"))
  await command("revoke-meeting")
  await wait("visible body cleared",()=>viewed===null)
  dismiss()
  assert.equal((await rpc("meeting.get",{meeting_id:alias})).type,"meeting.error")
  assert.equal(files().length,completed)
  console.log("PASS explicit saved meeting share, unique alias, read-only version and revocation cleared TS preview")
  const prevCalls=calls.length
  assert.equal((await command("approve-meeting-text")).granted,true)
  const owner=(await persist.create({title:"Synthetic notes"})).id
  const editText=(type,fields={})=>rpc("meeting."+type,{meeting_id:owner,...fields})
  assert.equal((await editText("asr.get")).state.ready,false)
  assert.equal((await editText("translation.prepare",lang)).code,"assistant_not_approved")
  assert.equal((await editText("prepare_minutes",{text:"forbidden"})).code,"assistant_not_approved")
  assert.equal((await editText("get")).meeting.desktop_wave_allowed,false)
  assert.equal((await editText("get")).meeting.desktop_video_allowed,false)
  const input="甲：合成材料\n\n备注: 请核对\n\n12:30 离开"
  assert.equal((await editText("import_text",{text:input})).type,"meeting.error")
  assert.equal((await editText("import_text",{text:input,meeting_id:alias,privacy_ack_v1:true})).type,"meeting.error")
  assert.equal(files().length,completed)
  const loaded=await persist.request(owner,"meeting.import_text","meeting.imported",{text:input,privacy_ack_v1:true})
  assert.deepEqual(loaded.transcript.map(r=>r.speaker),["甲",undefined,undefined])
  assert.equal(loaded.transcript[1].text,"备注: 请核对")
  assert(await persist.write(owner,"meeting.append_transcript",{source:"stt",text:"最后一段",speaker:"乙"}))
  const [raw]=(await editText("get")).meeting.original_transcript
  assert.equal(raw.text,"最后一段")
  const count=files().length
  assert.equal(count,completed+2)
  assert.equal((await editText("append_transcript",raw)).meeting.transcript.length,4)
  assert.equal((await editText("append_transcript",{...raw,text:"changed"})).type,"meeting.error")
  assert.equal(files().length,count)
  const editedRows=await persist.request(owner,"meeting.bulk_speaker","meeting.updated",{speaker:"新署名"})
  assert(editedRows.transcript.every(r=>r.speaker==="新署名"))
  assert.deepEqual(editedRows.original_transcript,[raw])
  const cutRows=await persist.request(owner,"meeting.apply_silence_cut","meeting.updated",{text:"丙: 复核\n丁: 接收"})
  assert.equal(cutRows.transcript[1].speaker,"丁")
  const assigned=await persist.request(owner,"meeting.set_speakers","meeting.updated",{assignments:[{index:1,speaker:null}]})
  assert(!assigned.transcript[1].speaker)
  assert.equal((await editText("end")).type,"meeting.ended")
  assert.equal(calls.length,prevCalls)
  assert.equal(opened,1)
  assert.equal(files().length,completed+5)
  assert(files().some(f=>f.endsWith(".txt")&&readFileSync(join(dir,f),"utf8").includes("[原文第 1 行] 甲：合成材料")))
  await command("revoke-meeting")
  assert.equal((await editText("get")).type,"meeting.error")
  assert.equal((await editText("bulk_speaker",{speaker:"late"})).type,"meeting.error")
  assert.equal(files().length,completed+5)
  console.log("PASS text-only desktop grant, real TS import, idempotent segment, labels and cut, no model or audio")
  if(process.env.CMSPARK_TEST_FILES!=="separate") await testFileImport()
  const voice=await approve()
  const denied=await capture(voice.meeting,voice.model,true)
  assert.equal(denied.state.error,"recording_not_approved")
  denied.actor.destroy()
  assert.equal(opened,1)
  await command("approve-wave")
  const mic=await capture(voice.meeting,voice.model,true)
  assert(mic.state.started)
  const synthetic=new Float32Array(737)
  synthetic[155]=-.25
  synthetic[736]=.125
  processor.onaudioprocess({currentFrame:0,inputBuffer:{getChannelData:()=>synthetic}})
  await wait("microphone checkpoint",()=>mic.state.status.server_received_end===640)
  await mic.actor.stop()
  assert.equal((await wait("saved playback",()=>mic.state.end)).completion.outcome,"complete")
  const [audio]=(await rpc("meeting.recordings.list",{meeting_id:voice.meeting})).recordings
  assert.equal(audio.name,mic.state.end.capture_id+".wav")
  assert.equal(audio.bytes,44+737*2)
  const reader=createRecordingReader(frame=>client.send(frame))
  listeners.add(m=>reader.receive(m))
  const playback=()=>recordingResponse(new Request("https://localhost/wav?"+
    new URLSearchParams({meeting:voice.meeting,file:audio.name,size:String(audio.bytes)})),reader.open())
  const wav=Buffer.from(await (await playback()).arrayBuffer())
  assert.equal(wav.toString("ascii",0,4),"RIFF")
  assert.equal(wav.readUInt32LE(40),737*2)
  assert.equal(wav.readInt16LE(44+155*2),-8192)
  assert.equal(wav.readInt16LE(44+736*2),4096)
  assert.deepEqual(wav,readFileSync(join(dir,files().find(n=>n.endsWith(".wav")))))
  assert.equal((await rpc("meeting.end",{meeting_id:voice.meeting})).audio_deleted,false)
  await command("revoke-meeting")
  assert.equal((await playback()).status,404)
  completed=files().length
  console.log("PASS microphone recording requires independent approval and returns exact retained PCM through the TS recording reader")
  const analyze=process.env.CMSPARK_GROUP_SMOKE==="1"
  if(analyze){
    // Non-alternating groups from the synthetic spoken fixture only.
    const neural=process.env.CMSPARK_GROUP_NEURAL==="1"
    if(neural){
      await command("register-speaker")
      await take(queue,"speaker",m=>m.type==="voice.model.state"&&m.diarizeModel?.status==="ready")
    }
    const task=await approve()
    const groupFields={mode:neural?"embedding":"audio_cluster",preserve_manual:true,privacy_ack_v1:true,k:2}
    const group=(fields={})=>rpc("meeting.auto_diarize",{meeting_id:task.meeting,...groupFields,...fields})
    assert.equal((await group()).code,"acoustic_not_approved")
    assert.equal((await command(neural?"approve-embedding":"approve-meeting-grouping")).allowed,true)
    const session=await capture(task.meeting,task.model,false,null)
    assert(session.state.started)
    const source=new Float32Array(128000*4)
    for(let i=0;i<4;i++)for(let f=0;f<128000;f++)source[i*128000+f]=i>=2 && otherVoice ? otherVoice[f]||0 : samples[Math.floor(f*(i<2?1:1.35))]||0
    for(let at=0;at<source.length;at+=640) {
      processor.onaudioprocess({currentFrame:at,inputBuffer:{getChannelData:()=>source.subarray(at,at+640)}})
      await wait("speech window credit",()=>session.state.status.server_received_end>=at+640)
    }
    await session.actor.stop()
    assert.equal((await wait("grouping stopped",()=>session.state.end)).completion.outcome,"complete")
    const read=()=>persist.request(task.meeting,"meeting.get","meeting.get_result")
    const prior=await read()
    assert.equal(prior.desktop_acoustic.usable,4)
    assert.equal((await group({desktop_acoustic_token:"wrong"})).type,"meeting.error")
    const chosenAutomatically=process.env.CMSPARK_GROUP_AUTO==="1"
    const args={...groupFields,k:chosenAutomatically?0:2,desktop_acoustic_token:prior.desktop_acoustic.token}
    const grouped=await persist.request(task.meeting,"meeting.auto_diarize","meeting.diarized",args)
    assert(grouped.diarize.experimental && grouped.diarize.k===2)
    const {desktopGroupCount}=load("chrome-extension/src/sidepanel/voice/meeting-diarize-upload.ts")
    assert.equal(desktopGroupCount(grouped.diarize,args.k,prior.desktop_acoustic.usable,groupFields.mode),2)
    assert.equal(grouped.diarize.auto,chosenAutomatically)
    const values=grouped.transcript.map(row=>row.speaker)
    assert.deepEqual(values,["发言人1","发言人1","发言人2","发言人2"])
    assert.deepEqual(grouped.original_transcript,prior.original_transcript)
    assert(!(await read()).desktop_acoustic)
    assert.equal((await group(args)).type,"meeting.error")
    assert.equal(calls.length,prevCalls)
    await command("revoke-meeting")
    completed=files().length
    console.log("PASS scoped per-turn acoustic features, real synthetic speech grouping and replay rejection")
  }
  const other = await approve()
  const active = await capture(other.meeting, other.model)
  assert(active.state.started)
  await command("revoke-meeting")
  assert.equal((await wait("revoked", () => active.state.end)).completion.outcome, "cancelled")
  assert.equal(closed, analyze?4:3)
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
  assert.equal(closed, analyze?5:4)
  assert.equal(files().length,completed)
  console.log("PASS desktop close requested a normal seal and drained the final 97 silent frames")
  }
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
