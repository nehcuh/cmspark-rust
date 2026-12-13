//! A separate explicit desktop approval for a single q1 meeting. The
//! ordinary capture ledger supplies in-order samples. Revoke can interrupt
//! the current HTTPS request and forbids starting any subsequent request.
use super::*;
use std::sync::Mutex;

pub(in crate::host::meetings) struct Live {
    target: Arc<Target>,
    current: Mutex<Option<Arc<Gate>>>,
    revoked: AtomicBool,
}
impl Live {
    pub(super) fn new(target: Arc<Target>) -> Self {
        Self {
            target,
            current: Mutex::default(),
            revoked: AtomicBool::new(false),
        }
    }
    pub(super) fn cancel(&self) {
        self.revoked.store(true, Ordering::Release);
        if let Some(g) = self
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            g.cancel()
        }
    }
    pub(in crate::host::meetings) fn recognize(
        &self,
        samples: &[f32],
        lang: Option<&str>,
        stop: &AtomicBool,
    ) -> Api<String> {
        if samples.is_empty()
            || samples.len() > SEGMENT
            || samples.iter().any(|v| !v.is_finite() || v.abs() > 1.)
        {
            return Err(BAD);
        }
        let gate = Arc::<Gate>::default();
        {
            let mut current = self.current.lock().map_err(|_| UNAVAILABLE)?;
            if stop.load(Ordering::Acquire) || self.revoked.load(Ordering::Acquire) {
                return Err("aborted");
            }
            if current.is_some() {
                return Err(BUSY);
            }
            *current = Some(gate.clone());
        }
        let size = samples.len() * 2;
        let mut wav = Zeroizing::new(Vec::with_capacity(size + 44));
        wav.extend_from_slice(&crate::transcription::pcm_header_at(
            size as u32,
            capture::RATE as u32,
        ));
        for sample in samples {
            wav.extend_from_slice(&((*sample * 32768.).round() as i16).to_le_bytes());
        }
        let result = self.target.send(&wav, lang, &gate);
        self.current.lock().map_err(|_| UNAVAILABLE)?.take();
        if stop.load(Ordering::Acquire) || self.revoked.load(Ordering::Acquire) {
            return Err("aborted");
        }
        result
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        self.cancel()
    }
}
impl External {
    pub(in crate::host::meetings) fn cancel_live(&self) {
        if let Some(live) = self.offer.as_ref().and_then(|o| o.live.as_ref()) {
            live.cancel()
        }
    }
    pub(in crate::host::meetings) fn permits_stream(&self, peer: u64, m: &Value) -> bool {
        self.offer.as_ref().is_some_and(|o| {
            o.approved
                && o.live.is_some()
                && o.peer == peer
                && o.until > Instant::now()
                && m["live_asr"] == self.identity
        })
    }
}
impl Meetings {
    pub(crate) fn external_live(&self) -> bool {
        self.external
            .offer
            .as_ref()
            .is_some_and(|o| o.live.is_some())
    }
}
impl Workspace {
    pub(crate) fn approve_external_live(&mut self, identity: &str, cx: &mut Context<Self>) {
        let result = (|| -> crate::Result<()> {
            if !self.can_share_meeting()
                || self.host.meetings.external.identity != identity
                || !self.host.meetings.external.valid(self.meeting_peer())
            {
                return Err("配对连接或接收方已变化，请重新核对。".into());
            }
            let service = &mut self.host.meetings;
            let offer = service
                .external
                .offer
                .as_mut()
                .filter(|o| !o.approved && o.live.is_none())
                .ok_or("请先从扩展设置中指定接收方。")?;
            let session = Arc::new(Live::new(offer.target.clone()));
            let worker = Worker::external(
                session.clone(),
                self.local
                    .as_ref()
                    .ok_or("未打开本机会议资料库")?
                    .meeting_dir()?,
            )
            .map_err(|_| "未能启动本次外部转写。")?;
            offer.approved = true;
            // Initial start still expires at 60 s. Capture owns the normal
            // three-hour hard cap and at most one hour of finalization.
            offer.until = Instant::now() + Duration::from_secs(4 * 3600 + 60);
            offer.live = Some(session);
            service.grant = Some(Permit {
                peer: offer.peer,
                model: Some(ID.into()),
                local_edits: false,
                upload: None,
                grouping: None,
                dictation: None,
                ready: false,
                deadline: Instant::now() + Duration::from_secs(60),
                worker: Some(worker),
                meeting: None,
            });
            Ok(())
        })();
        self.notice = result.err().unwrap_or_default();
        cx.notify()
    }
}
