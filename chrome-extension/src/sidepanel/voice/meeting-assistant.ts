// Shared by the meeting window and the workbench. All model/file text is rendered as text.
type Request = (type: "meeting.material" | "meeting.live", id: string, fields: Record<string, unknown>) => Promise<any>
type Item = { key: string; name: string; kind: "skill" | "knowledge"; chars: number }
type Setup = { token: string; scope: string; epoch: number; model: string; endpoint: string; reference_chars: number; selected: Item[] }

export function mountMeetingAssistant(root: HTMLElement, transport: Request, ensureMeeting: () => Promise<string>,
  markChanged: (stale: boolean) => void) {
  root.innerHTML = `<details><summary>会议技能与知识</summary><label>类型 <select data-kind><option value="skill">技能</option><option value="knowledge">知识</option></select></label>
    <button type="button" data-library>从本地库选择</button><select data-options aria-label="本地资料" hidden></select>
    <button type="button" data-add hidden>添加</button><button type="button" data-upload>上传文件</button>
    <input type="file" data-file accept=".md,.txt,.docx" hidden><ul data-selected></ul></details>
    <label><input type="checkbox" data-enable> 录制时实时纠错并生成纪要</label>
    <p data-status role="status"></p><details data-output hidden open><summary>会中纪要草稿</summary><pre data-draft></pre>
    <details><summary>按前文校正的转写</summary><pre data-corrected></pre></details></details>`
  const el = <T extends HTMLElement>(name: string) => root.querySelector<T>(`[data-${name}]`)!
  const enabled = el<HTMLInputElement>("enable"), kind = el<HTMLSelectElement>("kind"), options = el<HTMLSelectElement>("options")
  const file = el<HTMLInputElement>("file"), status = el("status"), draft = el("draft"), corrected = el("corrected")
  draft.style.whiteSpace = corrected.style.whiteSpace = "pre-wrap"
  draft.style.overflowWrap = corrected.style.overflowWrap = "anywhere"
  let owner = "", generation = 0, preparing = false, captured = false, disposed = false, recording = false
  let setup: Setup | null = null, finalScope = "", run = "", known = 0, cursor = 0, completed = "", nextTime = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  let handlesRefinement = false, choosing = false, committedCorrections = "", selectionRevision = 0
  let library: { name: string; kind: string; id: string }[] = []
  const request: Request = async (type, id, fields) => {
    const reply = await transport(type, id, fields)
    if (reply?.type !== type + ".result") throw new Error(reply?.message || "会议服务未返回结果")
    return reply
  }
  function cancel(keepFinal = false) {
    generation++
    clearTimeout(timer); timer = undefined
    if (setup) void transport("meeting.live", owner, { action: "cancel", token: setup.token }).catch(() => {})
    setup = null; enabled.checked = false; preparing = false; captured = false; run = ""
    if (recording) enabled.disabled = true
    if (!keepFinal) finalScope = ""
    draft.textContent = completed
    corrected.textContent = committedCorrections
  }
  function showItems(items: Item[]) {
    const list = el("selected")
    list.replaceChildren()
    for (const item of items) {
      const row = document.createElement("li"), button = document.createElement("button")
      row.textContent = (item.kind === "skill" ? "技能 · " : "知识 · ") + item.name + " "
      button.type = "button"; button.textContent = "移除"; button.disabled = recording
      button.onclick = () => void mutate({ action: "remove", key: item.key })
      row.append(button); list.append(row)
    }
  }
  function selectMeeting(id: string) {
    if (id === owner || disposed) return
    cancel(); owner = id; library = []; options.hidden = el("add").hidden = true
    known = cursor = 0; nextTime = 0; completed = committedCorrections = ""; draft.textContent = corrected.textContent = status.textContent = ""
    el("output").hidden = true; showItems([])
    const revision = ++selectionRevision
    if (id) void request("meeting.material", id, { action: "list" }).then(d => {
      if (!disposed && owner === id && selectionRevision === revision) showItems(d.selected)
    }).catch(() => {})
  }
  async function currentId() {
    const id = owner || await ensureMeeting()
    if (!id || disposed || (owner && owner !== id)) throw new Error("会议已变化")
    selectMeeting(id)
    return id
  }
  function fault(cause: unknown) { status.textContent = cause instanceof Error ? cause.message : "请求失败，请重试" }
  async function prepare() {
    // ensureMeeting can create a new record. Bind the opt-in to that record.
    const id = await currentId()
    if (recording || disposed || !enabled.checked) return
    cancel(); enabled.checked = true; preparing = true
    const revision = generation
    status.textContent = "正在读取本次接收模型…"
    try {
      const result = await request("meeting.live", id, { action: "prepare" }) as Setup
      if (revision !== generation || disposed) {
        void transport("meeting.live", id, { action: "cancel", token: result.token }).catch(() => {})
        return
      }
      setup = result
      status.textContent = "点击开始录制后，本次会议的已有和新增转写、校正稿、会中草稿" +
        (result.reference_chars ? "、已保存参考笔记（" + result.reference_chars + " 字）" : "") +
        (result.selected.length ? "及所选资料（" + result.selected.map(i => i.name).join("、") + "）" : "") +
        "将发给 " + result.model + " · " + result.endpoint + "，用于实时整理和结束后生成文字纪要。"
    } catch (cause) { if (revision === generation) { cancel(); fault(cause) } }
    finally { if (revision === generation) preparing = false }
  }
  let materialBusy = false
  async function mutate(fields: Record<string, unknown>) {
    if (materialBusy || recording) return
    materialBusy = true
    try {
      const id = await currentId(), d = await request("meeting.material", id, fields)
      if (owner !== id || disposed) return
      selectionRevision++; showItems(d.selected); markChanged(d.stale === true)
      if (enabled.checked) await prepare()
    } catch (cause) { fault(cause) } finally { materialBusy = false }
  }
  function fillOptions() {
    options.replaceChildren()
    for (const doc of library.filter(d => d.kind === kind.value)) options.add(new Option(doc.name, doc.id))
    options.hidden = el("add").hidden = options.length === 0
    if (!options.length) status.textContent = "本地库暂无此类资料，可上传文件。"
  }
  kind.onchange = fillOptions
  el("library").onclick = async () => {
    try {
      const id = await currentId(), result = await request("meeting.material", id, { action: "catalog" })
      if (id !== owner || disposed) return
      library = result.catalog; fillOptions()
    } catch (cause) { fault(cause) }
  }
  el("add").onclick = () => { if (options.value) void mutate({ action: "add", kind: kind.value, doc_id: options.value }) }
  el("upload").onclick = () => file.click()
  file.onchange = async () => {
    const source = file.files?.[0], selectedKind = kind.value, rev = generation, id = owner
    file.value = ""; if (!source) return
    try {
      if (source.size > 7 * 1024 * 1024) throw new Error("文件最大 7 MiB")
      const bytes = new Uint8Array(await source.arrayBuffer())
      let binary = ""
      for (let offset = 0; offset < bytes.length; offset += 8192) binary += String.fromCharCode(...bytes.subarray(offset, offset + 8192))
      if (disposed || owner !== id || rev !== generation) return
      await mutate({ action: "add", kind: selectedKind, file: { name: source.name, content: btoa(binary) } })
    } catch (cause) { fault(cause) }
  }
  enabled.onchange = async () => {
    if (!enabled.checked) { cancel(); status.textContent = recording ? "实时整理已停止，录音继续。" : ""; return }
    choosing = true; enabled.disabled = true
    try {
      if (!owner) { await currentId(); enabled.checked = true }
      await prepare()
    } catch (cause) { cancel(); fault(cause) }
    finally { choosing = false; enabled.disabled = recording && !setup }
  }
  function schedule() {
    if (!captured || !setup || run || timer || cursor >= known || disposed) return
    timer = setTimeout(async () => {
      timer = undefined
      if (!setup || !captured) return
      const key = crypto.randomUUID()
      run = key
      let partial = ""
      acceptToken = text => { partial += text; draft.textContent = partial }
      try {
        const result = await request("meeting.live", owner, { action: "run", token: setup.token, run: key })
        if (run !== key) return
        if (result.cursor <= cursor) throw new Error("原稿已变化，请重新核对录制")
        if (result.draft) {
          completed = result.draft; draft.textContent = completed
          committedCorrections += (committedCorrections ? "\n" : "") + result.corrected
          corrected.textContent = committedCorrections
          el("output").hidden = false
        }
        cursor = result.cursor; nextTime = Date.now() + 12_000
      } catch (cause) { if (run === key) { cancel(); fault(cause) } }
      finally { if (run === key) { run = ""; schedule() } }
    }, Math.max(0, nextTime - Date.now()))
  }
  let acceptToken = (_: string) => {}
  return {
    selectMeeting,
    handlesRefinement: () => handlesRefinement,
    beforeStart() {
      if (materialBusy || choosing || preparing || enabled.checked && !setup) throw new Error("请等待录制设置就绪")
      finalScope = ""; handlesRefinement = Boolean(setup)
    },
    started(id: string, epoch: number) {
      selectMeeting(id); recording = true
      root.querySelectorAll<HTMLButtonElement>("details:first-child button").forEach(b => { b.disabled = true })
      enabled.disabled = !setup
      if (!setup) return
      if (setup.epoch !== epoch) { cancel(); status.textContent = "录制已变化，继续仅转写。"; return }
      captured = true; finalScope = setup.scope; known = cursor = 0; completed = committedCorrections = ""; nextTime = 0
      draft.textContent = corrected.textContent = ""; el("output").hidden = false
      status.textContent = "实时整理已开启 · " + setup.model
    },
    update(count: number) { known = Math.max(known, count); schedule() },
    event(frame: any) {
      if (frame.type !== "meeting.live.delta" || !run || frame.run !== run || frame.meeting_id !== owner) return
      if (typeof frame.corrected === "string") corrected.textContent = committedCorrections + (committedCorrections ? "\n" : "") + frame.corrected
      if (typeof frame.text === "string") acceptToken(frame.text)
    },
    stopped() {
      if (!recording) return
      recording = false; cancel(true); enabled.disabled = false
      root.querySelectorAll<HTMLButtonElement>("details:first-child button").forEach(b => { b.disabled = false })
      status.textContent = completed ? "会中草稿已停止更新。" : ""
    },
    useRecordingScope(scope?: string) {
      if (!finalScope || finalScope !== scope) return false
      finalScope = ""; return true
    },
    destroy() { disposed = true; cancel() },
  }
}
