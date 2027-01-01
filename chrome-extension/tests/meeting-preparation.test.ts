import assert from "node:assert/strict"
import test from "node:test"
import { prepareMeeting, type MeetingSetup } from "../src/sidepanel/voice/meeting-preparation"
import { meetingAsrState, type MeetingAsrState } from "../src/sidepanel/voice/meeting-external-asr"

const local = (setup: MeetingSetup): MeetingAsrState => meetingAsrState({
  type: "meeting.asr.state",
  state: { mode: "local", style: "openai", model: "medium", baseUrl: "", normalizedUrl: "",
    keyConfigured: false, ready: ["live","file"].includes(setup.stage), segmentMs: 8000, requestTimeoutMs: 330000,
    configIdentity: "a".repeat(64), desktop_file: true, desktop_remote: true, desktop_setup: setup,
    desktop_file_nonce: setup.stage === "file" ? crypto.randomUUID() : null },
})!
const get = (setup: MeetingSetup, save = false, screen = false, id: string | null = null) =>
  prepareMeeting(local(setup), id, screen, save)!

test("meeting setup explains missing model, pending authorization and validation before capture", () => {
  assert.match(get({stage:"missing"}).liveBlocker, /下载 Whisper/)
  assert.match(get({stage:"missing",system:true}).liveBlocker, /macOS/)
  assert.match(get({stage:"authorize"}).liveBlocker, /允许一次 Whisper/)
  assert.match(get({stage:"loading"}).liveBlocker, /正在校验/)
  assert.match(get({stage:"busy"}).liveBlocker, /一个已配对连接/)
})

test("meeting setup does not require optional audio, grouping, video, or editing to transcribe", () => {
  const live: MeetingSetup = {stage:"live", media:"none", grouping:"off", edits:"after"}
  assert.equal(get(live).liveBlocker,"")
  assert.equal(get(live).canSave,false)
  assert.match(get(live).retention,/不保留音频/)
  assert.match(get(live,true).liveBlocker,/单独允许保存录音/)
  assert.match(get(live,false,true).liveBlocker,/单独允许保存录屏/)
  assert.equal(get({...live,media:"video"},false,true).liveBlocker,"")
  assert.equal(get({...live,media:"wave"}).canSave,false)
  const saved=get({...live,media:"wave"},true)
  assert.equal(saved.liveBlocker,"")
  assert.ok(saved.canSave && !saved.editReady && !saved.groupReady)
  assert.match(saved.fileBlocker,/音频文件/)
})

test("one file grant never starts a live recording, stale or mismatched materials cannot use a grant", () => {
  const file: MeetingSetup={stage:"file",media:"none"}
  assert.equal(get(file).fileBlocker,"")
  assert.match(prepareMeeting(local(file),null,false,false,true)!.fileBlocker,/先保存当前转写/)
  assert.ok(get(file).liveBlocker)
  assert.ok(!get(file,true).canSave)
  assert.ok(get(file,false,false,"previous").fileBlocker)
  assert.ok(get({...file,meeting_id:"other"}).fileBlocker)
  const expired = local(file)
  expired.desktop_file_nonce = null
  assert.ok(prepareMeeting(expired,null,false,false)?.fileBlocker)
})

test("local grouping is available independently of remote capability, recording and edit approval", () => {
  const done: MeetingSetup={stage:"done",meeting_id:"current",grouping:"ready",edits:"authorize",media:"none"}
  const read = (setup: MeetingSetup) => get(setup,false,false,"current")
  const result=read(done)
  assert.ok(result.groupReady && !result.editReady && !result.canSave)
  assert.match(result.editHint,/允许校订/)
  const edited=read({...done,grouping:"short",edits:"ready"})
  assert.ok(edited.editReady && !edited.groupReady)
  assert.match(edited.groupHint,/语音段不足/)
  assert.ok(!read({...done,meeting_id:"previous",edits:"ready"}).editReady)
  assert.ok(!read({...done,meeting_id:"previous"}).groupReady)
  assert.equal(prepareMeeting({...local(done), mode:"external"},"current",false,false),null)
  assert.equal(prepareMeeting({...local(done),desktop_setup:undefined},"current",false,false),null)
})
