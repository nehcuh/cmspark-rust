//! Workspace requests are already authenticated by the paired panel transport.
//! Imported PNGs and local OCR stay on one bounded background job. Reminders
//! belong to the local desktop, independent of a selected extension session.
use super::*;
use store::host_activity::{self, Delivery};

#[derive(Default)]
pub(super) struct State {
    #[cfg(target_os = "macos")]
    pub(in crate::host) windows: windows::Session,
    importing: bool,
    preview: Option<preview::Pending>,
    pub(super) approval_nonce: HashMap<u64, uuid::Uuid>,
    revoked: bool,
    watch: Option<Task<()>>,
}

impl State {
    pub(super) fn stop(&mut self) {
        // Keep the one-slot limit until an outstanding Vision call exits.
        #[cfg(target_os = "macos")]
        {
            self.windows = Default::default();
        }
        self.revoked = true;
        if let Some(job) = &self.preview {
            job.stop();
        }
        self.approval_nonce.clear();
    }
}

mod extract;
mod preview;
#[cfg(target_os = "macos")]
mod windows;
impl Workspace {
    pub(super) fn handle_activity(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.host.active(peer) || !self.host.peers.contains(&peer) || self.studio.quitting {
            return;
        }
        #[cfg(target_os = "macos")]
        if self.window_action(peer, m, w, cx) {
            return;
        }
        let Some(db) = self.local.as_ref() else {
            return;
        };
        if matches!(
            m["type"].as_str(),
            Some("activity.preview" | "activity.preview.cancel" | "activity.preview_ocr")
        ) {
            self.activity_preview(peer, m, w, cx);
            return;
        }
        if m["type"] == "activity.analyze" {
            self.analyze_screenshot(peer, m, cx);
            return;
        }
        if m["type"] != "activity.import" {
            let mut answer = db.host_activity(m, || self.host.active(peer));
            self.describe_activity_model(peer, &mut answer);
            if self.host.active(peer) {
                self.host.send(peer, answer);
            }
            return;
        }
        if self.host.activity.importing || self.host.activity.preview.is_some() {
            self.host.send(peer, host_activity::busy(m));
            return;
        }
        let once = m["once"] == true;
        let approved = if once {
            let Some(target) = self
                .extraction_target(peer)
                .filter(|t| m["expected_model_target"] == t.0)
            else {
                self.host.send(peer, host_activity::extract::unavailable(m));
                return;
            };
            Some(target.0)
        } else {
            None
        };
        let input = match if once {
            db.import_for_review(m, true)
        } else {
            db.activity_import(m)
        } {
            Ok(value) => value,
            Err(response) => {
                self.host.send(peer, response);
                return;
            }
        };
        self.host.activity.importing = true;
        self.host.activity.revoked = false;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { input.prepare() })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.host.activity.importing = false;
                if s.studio.quitting
                    || s.host.activity.revoked
                    || !s.host.peers.contains(&peer)
                    || !s.host.active(peer)
                {
                    return;
                }
                if let Some(db) = &s.local {
                    let mut answer = db.finish_activity_import(result, || s.host.active(peer));
                    if s.host.active(peer) {
                        if let Some(target)=approved && answer["ok"]==true{
                            let m=json!({"type":"activity.analyze","id":answer["id"],"source_id":answer["source_id"],
                                "queue_only":true,"expected_model_target":target,"once":true});
                            s.analyze_screenshot(peer,&m,cx);
                        }else{
                            s.describe_activity_model(peer,&mut answer);
                            s.host.send(peer, answer);
                        }
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn start_activity_watch(&mut self, cx: &mut Context<Self>) {
        if self.local.is_none() || self.host.activity.watch.is_some() {
            return;
        }
        self.host.activity.watch = Some(cx.spawn(async move |this, cx| {
            let mut checks = 0;
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let result = this.update(cx, |s, cx| {
                    if s.studio.quitting {
                        return None;
                    }
                    s.expire_outbound(cx);
                    let db = s.local.as_ref()?;
                    let due = db
                        .claim_activity_reminder(checks == 0)
                        .unwrap_or_else(|error| {
                            s.notice = error;
                            cx.notify();
                            None
                        });
                    Some(due)
                });
                let Ok(Some(due)) = result else {
                    break;
                };
                checks = (checks + 1) % 12;
                let Some(claim) = due else {
                    continue;
                };
                let receipt = cx
                    .background_executor()
                    .spawn(async { std::panic::catch_unwind(notify).unwrap_or(Delivery::Unknown) })
                    .await;
                let _ = this.update(cx, |s, cx| {
                    if let Some(db) = &s.local
                        && let Err(error) = db.finish_activity_reminder(claim, receipt)
                    {
                        s.notice = error;
                        cx.notify();
                    }
                });
            }
        }));
    }
}

#[cfg(test)]
fn notify() -> Delivery {
    Delivery::Failed
}

#[cfg(not(all(test, target_os = "macos")))]
const TITLE: &str = "CMspark 待办提醒";
#[cfg(not(all(test, target_os = "macos")))]
const BODY: &str = "有待办需要处理或反馈，请打开 CMspark 待办查看。";

#[cfg(not(target_os = "macos"))]
fn notification() -> notify_rust::Notification {
    let mut message = notify_rust::Notification::new();
    message.appname("CMspark").summary(TITLE).body(BODY);
    #[cfg(target_os = "windows")]
    message.app_id("io.cmspark.native");
    message
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    #[test]
    fn reminder_payload_has_no_task_details_or_actions() {
        let message = super::notification();
        assert_eq!(message.appname, "CMspark");
        assert_eq!(message.summary, super::TITLE);
        assert_eq!(message.body, super::BODY);
        assert!(message.actions.is_empty());
        assert!(message.icon.is_empty());
    }
}

#[cfg(all(not(test), not(target_os = "macos")))]
fn notify() -> Delivery {
    if notification().show().is_ok() {
        Delivery::Submitted
    } else {
        Delivery::Failed
    }
}

#[cfg(all(not(test), target_os = "macos"))]
fn notify() -> Delivery {
    use block2::RcBlock;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationStatus, UNMutableNotificationContent, UNNotificationRequest,
        UNNotificationSettings, UNUserNotificationCenter,
    };
    use std::{ptr::NonNull, sync::mpsc};

    // Do not request permission or use another app's identity. A denied,
    // unsigned, or unbundled installation cannot claim successful delivery.
    objc2::rc::autoreleasepool(|_| {
        if NSBundle::mainBundle()
            .bundleIdentifier()
            .is_none_or(|b| b.to_string() != "io.cmspark.native")
        {
            return Delivery::Failed;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let (tx, rx) = mpsc::channel();
        let settings = RcBlock::new(move |p: NonNull<UNNotificationSettings>| {
            // SAFETY: the framework supplies a nonnull settings instance for
            // the lifetime of this callback, and no object escapes the block.
            let status = unsafe { p.as_ref() }.authorizationStatus();
            let _ = tx.send(matches!(
                status,
                UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Provisional
            ));
        });
        center.getNotificationSettingsWithCompletionHandler(&settings);
        if rx.recv_timeout(Duration::from_secs(4)) != Ok(true) {
            return Delivery::Failed;
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(TITLE));
        content.setBody(&NSString::from_str(BODY));
        let id = NSString::from_str(&uuid::Uuid::new_v4().to_string());
        let request =
            UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
        let (tx, rx) = mpsc::channel();
        let done = RcBlock::new(move |error: *mut NSError| {
            let _ = tx.send(error.is_null());
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
        match rx.recv_timeout(Duration::from_secs(6)) {
            Ok(true) => Delivery::Submitted,
            Ok(false) => Delivery::Failed,
            Err(_) => Delivery::Unknown,
        }
    })
}
