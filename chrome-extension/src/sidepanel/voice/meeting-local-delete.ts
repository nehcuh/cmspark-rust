import { createMeetingRuntimeChannel } from "./meeting-runtime-channel"
import { removeMeetingRecordings } from "./workbench-recording-store"

/** User delete: existing meeting.delete, then drop only this meeting's local recordings. */
export async function deleteWorkbenchMeeting(meetingId: string): Promise<void> {
  const channel = createMeetingRuntimeChannel(() => {}, () => {})
  try {
    const reply = await channel.request({ type: "meeting.delete", id: meetingId })
    if (reply?.type !== "meeting.deleted" || reply.id !== meetingId) throw new Error("删除未确认")
    await removeMeetingRecordings(meetingId)
  } finally {
    channel.destroy()
  }
}
