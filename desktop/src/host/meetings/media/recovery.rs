//! Local recovery is available even with the extension server off. A
//! disconnected panel cannot ask to resume, read or publish this job.
use super::*;
#[cfg(target_os = "macos")]
use crate::store::jobs::extension::media::seal::Check;
#[cfg(target_os = "macos")]
use gpui_kit::AppContext;

pub(super) struct Recovery {
    #[cfg(target_os = "macos")]
    pub(super) id: u64,
    pub(super) stop: Arc<AtomicBool>,
}

impl Meetings {
    #[cfg(target_os = "macos")]
    pub(crate) fn checking_recording(&self, id: u64) -> bool {
        self.media.recovery.as_ref().is_some_and(|r| r.id == id)
    }
    pub(crate) fn verifying_recording(&self) -> bool {
        self.media
            .progress
            .as_ref()
            .is_some_and(|p| p.reply.is_none())
    }
}

#[cfg(target_os = "macos")]
impl Workspace {
    pub(crate) fn recheck_recording(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let state = &mut self.host.meetings;
        if let Some(r) = state.media.recovery.as_ref().filter(|r| r.id == id) {
            r.stop.store(true, Ordering::Release);
            self.notice = "正在停止校验，保留原文件。".into();
            cx.notify();
            return;
        }
        if state.granted()
            || state.busy()
            || state.exiting
            || self.studio.migration.busy()
            || self.studio.quitting
            || self.studio.runtime.busy(Service::Meeting)
        {
            self.notice = "请先结束其他会议操作和扩展授权。".into();
            cx.notify();
            return;
        }
        let Ok(check) = Check::load(db, id) else {
            self.notice = "未找到本次录屏的完整收件记录。".into();
            cx.notify();
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        state.media.recovery = Some(Recovery {
            id,
            stop: stop.clone(),
        });
        self.notice = "正在本机校验录屏和完整音轨…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let cancel = stop.clone();
            let result = cx
                .background_spawn(async move { check.verify(&cancel) })
                .await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.host.meetings;
                if state
                    .media
                    .recovery
                    .take_if(|r| r.id == id && Arc::ptr_eq(&r.stop, &stop))
                    .is_none()
                {
                    return;
                }
                if let Some(db) = s.local.as_ref() {
                    s.notice = if stop.load(Ordering::Acquire)
                        || state.exiting
                        || s.studio.quitting
                        || s.studio.migration.busy()
                        || s.studio.runtime.busy(Service::Meeting)
                    {
                        "已取消校验，原文件保留在本机。"
                    } else if result.and_then(|ready| ready.publish(db)).is_ok() {
                        "校验完成，可以在本机转写。"
                    } else {
                        "录屏已变更或无法完整解码。原文件仅作归档。"
                    }
                    .into();
                    let _ = s.studio.refresh(db);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
