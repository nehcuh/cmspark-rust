import { isDesktopBroadcast } from "../shared/desktop-broadcast"
import type { AgentAction } from "../sidepanel/store/agentStore"

/** Subscribe before loading. The worker owns both the pending queue and
 * private reviews. An older response must never resurrect a resolved ticket. */
export function observeCockpit(dispatch: (action: AgentAction) => void, surface: "cockpit" | "workspace" = "cockpit") {
  let revision = 0
  let taskObserved = false
  const read = () => {
    const request = ++revision
    chrome.runtime.sendMessage({ type:surface === "workspace" ? "browser.reviews.hydrate" : "cockpit.hydrate" }, snapshot => {
      if (chrome.runtime.lastError || request !== revision || snapshot?.ok !== true) return
      if (surface === "cockpit" && !taskObserved && snapshot.computerTask !== undefined) {
        taskObserved = true
        dispatch({ type:"HYDRATE_COMPUTER_TASK", task:snapshot.computerTask })
      }
      if (Array.isArray(snapshot.pendingConfirmations)) {
        dispatch({ type:"HYDRATE_SECURITY_CONFIRMATIONS", requests:snapshot.pendingConfirmations })
      }
    })
  }
  const notice = (message:any, sender:chrome.runtime.MessageSender) => {
    if (!isDesktopBroadcast(sender)) return
    if (message?.type === "computer.task.event") taskObserved = true
    if (message?.type === "thread.mutation.connection" && message.state !== "connected") {
      revision++
      taskObserved = false
      dispatch({type:"HYDRATE_SECURITY_CONFIRMATIONS",requests:[]})
    } else if (["cockpit.review.changed","security.confirmation.request","security.confirmation.resolved","security.confirmation.expired",
      "connected"].includes(message?.type)) read()
  }
  chrome.runtime.onMessage.addListener(notice)
  read()
  return () => {
    revision++
    chrome.runtime.onMessage.removeListener(notice)
  }
}
