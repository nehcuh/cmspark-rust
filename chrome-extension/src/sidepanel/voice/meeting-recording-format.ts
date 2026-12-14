/** Both the workbench and Mini open this chooser before invoking a save picker. */
export function chooseRecordingFormat(trigger: HTMLButtonElement, filename: string, choose: (mp4: boolean) => void,
  prepareMp4?: () => Promise<unknown>) {
  const doc = trigger.ownerDocument
  const dialog = doc.createElement("dialog")
  const title = doc.createElement("h3")
  title.textContent = "选择录屏下载格式"
  dialog.setAttribute("aria-label", title.textContent)
  dialog.style.cssText = "border:1px solid ButtonBorder;border-radius:14px;padding:18px;max-width:85vw;color:CanvasText;background:Canvas;font:inherit"
  title.style.cssText = "margin:0 0 12px;font-size:1.1em"
  dialog.append(title)
  function add(label: string, action?: () => void) {
    const button = doc.createElement("button")
    button.type = "button"
    button.textContent = label
    button.style.cssText = "display:block;inline-size:100%;min-height:36px;margin:6px 0 0;padding:5px 14px;border:1px solid ButtonBorder;border-radius:8px;background:ButtonFace;color:ButtonText;font:inherit;cursor:pointer"
    button.onclick = () => {
      dialog.close()
      action?.()
    }
    dialog.appendChild(button)
    return button
  }
  const alreadyMp4 = /\.mp4$/i.test(filename)
  add(alreadyMp4 ? "原格式（MP4）" : "原格式（WebM）", () => choose(false))
  if (!alreadyMp4) {
    const mp4 = add("MP4（H.264/AAC）", () => choose(true))
    if (prepareMp4) {
      const status = doc.createElement("p")
      status.setAttribute("role", "status")
      status.textContent = "正在准备 MP4 导出…"
      dialog.appendChild(status)
      mp4.disabled = true
      prepareMp4().then(() => { mp4.disabled = false; status.remove() }, () => {
        status.textContent = "无法加载 MP4 导出。可保存原格式，或关闭后重新打开重试。"
      })
    }
  }
  add("取消")
  dialog.addEventListener("close", () => dialog.remove(), { once: true })
  trigger.after(dialog)
  dialog.showModal()
  return dialog
}
