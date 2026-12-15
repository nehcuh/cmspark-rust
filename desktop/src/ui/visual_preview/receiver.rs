//! Only an endpoint reference is persisted. A local visual service never inherits
//! chat credentials, and an incomplete/broken reference must not reroute images.
use super::*;
use crate::{inference::Endpoint, runtime::Model};

const SLOT: &str = "desktop_grounding_v1";
const FIX: &str = "请重新配置视觉服务，或明确选择「使用主模型」。";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    base: String,
    model: String,
    needs_key: bool,
}

fn model_id(name: &str) -> bool {
    crate::store::host_config::valid_model(name)
        && !name
            .chars()
            .any(|c| matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

fn load(db: Option<&Store>) -> Result<Option<Binding>> {
    let Some(raw) = db.ok_or(FIX)?.get(SLOT)? else {
        return Ok(None);
    };
    if raw.len() > 4096 {
        return Err(FIX.into());
    }
    let value: Option<Binding> = serde_json::from_str(&raw).map_err(|_| FIX)?;
    if let Some(v) = &value
        && (inference::validate_base(&v.base).is_err() || !model_id(&v.model))
    {
        return Err(FIX.into());
    }
    Ok(value)
}

pub(super) struct Receiver {
    saved: Result<Option<Binding>>,
    active: Option<Endpoint>,
    base: Entity<InputState>,
    address: String,
    key: Entity<InputState>,
    model: Entity<InputState>,
    editing: bool,
    probe: Option<Arc<AtomicBool>>,
    models: Vec<String>,
    _subs: Vec<Subscription>,
}
impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop();
        if let Some(endpoint) = self.active.take() {
            endpoint.revoke()
        }
    }
}

impl Receiver {
    pub(super) fn is_main(&self) -> bool {
        matches!(self.saved, Ok(None))
    }
    pub(super) fn new(db: Option<&Store>, w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let saved = load(db);
        let known = saved.as_ref().ok().and_then(Option::as_ref);
        let active = known
            .filter(|b| !b.needs_key)
            .and_then(|b| Endpoint::local(&b.base, "").ok());
        let address = known.map_or(DEFAULT_BASE, |b| &b.base).to_owned();
        let base = cx.new(|cx| InputState::new(w, cx).default_value(address.clone()));
        let key = cx.new(|cx| {
            InputState::new(w, cx)
                .masked(true)
                .placeholder("仅本次使用，不继承对话密钥")
        });
        let model = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder("选择服务中的模型，或填写模型 ID")
                .default_value(known.map(|b| b.model.clone()).unwrap_or_default())
        });
        let owner = cx.weak_entity();
        let subs = vec![
            w.observe(&base, cx, move |_, w, cx| {
                let _ = owner.update(cx, |s, cx| {
                    let receiver = &mut s.visual_preview.receiver;
                    let new = receiver.base.read(cx).value().trim().to_string();
                    if new != receiver.address {
                        receiver.address = new;
                        receiver.stop();
                        receiver.models.clear();
                        receiver.key.update(cx, |i, cx| i.set_value("", w, cx));
                        receiver.model.update(cx, |i, cx| i.set_value("", w, cx));
                        s.visual_preview.invalidate();
                        cx.notify();
                    }
                });
            }),
            cx.subscribe(&key, |s, _, e, cx| {
                if matches!(e, InputEvent::Change) {
                    s.visual_preview.receiver.stop();
                    s.visual_preview.receiver.models.clear();
                    s.visual_preview.invalidate();
                    cx.notify()
                }
            }),
        ];
        Self {
            saved,
            active,
            base,
            address,
            key,
            model,
            editing: false,
            probe: None,
            models: Vec::new(),
            _subs: subs,
        }
    }
    pub(super) fn stop(&mut self) {
        if let Some(flag) = self.probe.take() {
            flag.store(true, Ordering::Release)
        }
    }
    pub(super) fn close(&mut self) {
        self.stop();
        self.editing = false;
        self.models.clear();
    }
    pub(super) fn reset_editor(&mut self, w: &mut Window, cx: &mut Context<Workspace>) {
        self.close();
        let saved = self.saved.as_ref().ok().and_then(Option::as_ref);
        self.address = saved.map_or(DEFAULT_BASE, |b| &b.base).to_owned();
        self.base
            .update(cx, |i, cx| i.set_value(self.address.clone(), w, cx));
        self.key.update(cx, |i, cx| i.set_value("", w, cx));
        self.model.update(cx, |i, cx| {
            i.set_value(saved.map(|b| b.model.clone()).unwrap_or_default(), w, cx)
        });
    }
    fn endpoint(&self, cx: &App) -> Result<Endpoint> {
        let base = self.base.read(cx).value();
        if base.trim() != self.address || self.address.len() > 256 {
            return Err(FIX.into());
        }
        let key = Zeroizing::new(self.key.read(cx).value().to_string());
        let endpoint = Endpoint::local(&self.address, &key)?;
        if endpoint.mentions_credential(&self.address) {
            return Err(FIX.into());
        }
        Ok(endpoint)
    }
    fn commit(
        &mut self,
        db: &Store,
        main: bool,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Result<()> {
        let (binding, active) = if main {
            (None, None)
        } else {
            let ep = self.endpoint(cx)?;
            let name = self.model.read(cx).value().trim().to_owned();
            if !model_id(&name) || ep.mentions_credential(&name) {
                return Err("请填写有效的模型 ID。".into());
            }
            let needs_key = !self.key.read(cx).value().is_empty();
            if !needs_key
                && self.saved.as_ref().is_ok_and(|old| {
                    old.as_ref()
                        .is_some_and(|b| b.base == self.address && b.model == name && b.needs_key)
                })
            {
                return Err("这个连接需要本次运行的 API 密钥。".into());
            }
            (
                Some(Binding {
                    base: self.address.clone(),
                    model: name,
                    needs_key,
                }),
                Some(ep),
            )
        };
        db.set(SLOT, &serde_json::to_string(&binding).map_err(|_| FIX)?)?;
        if let Some(old) = self.active.take() {
            old.revoke()
        }
        self.saved = Ok(binding);
        self.active = active;
        self.close();
        self.key.update(cx, |i, cx| i.set_value("", w, cx));
        if main {
            self.model.update(cx, |i, cx| i.set_value("", w, cx))
        }
        Ok(())
    }
}

impl Workspace {
    pub(super) fn visual_target(&self, cx: &App) -> Result<Model> {
        let r = &self.visual_preview.receiver;
        if r.editing {
            return Err("请先保存服务或取消编辑。".into());
        }
        match r.saved.as_ref().map_err(|_| FIX)? {
            Some(binding) => {
                let endpoint = r
                    .active
                    .as_ref()
                    .filter(|ep| ep.base() == binding.base)
                    .ok_or("已选择专用服务，请点「配置服务」重新填写本次运行的密钥。")?;
                Ok(Model {
                    endpoint: endpoint.clone(),
                    name: binding.model.clone(),
                    usage: false,
                })
            }
            None => {
                if !model_id(&self.chosen) {
                    return Err("请先连接支持图片的主模型，或配置本机视觉服务。".into());
                }
                let endpoint = self.active_endpoint()?;
                if endpoint.mentions_credential(&self.chosen)
                    || (endpoint.provider() != inference::Provider::Local && !self.approved(cx))
                {
                    return Err("请重新确认主模型授权。".into());
                }
                Ok(Model {
                    endpoint,
                    name: self.chosen.clone(),
                    usage: false,
                })
            }
        }
    }

    fn configure_visual(&mut self, main: bool, w: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.visual_preview;
        if self.page != Page::Settings
            || !state.open
            || self.studio.quitting
            || self.studio.migration.busy()
            || (!main && !state.receiver.editing)
        {
            return;
        }
        let Some(db) = self.local.as_ref() else {
            return;
        };
        state.invalidate();
        state.picker = None;
        state.source = None;
        if let Err(e) = state.receiver.commit(db, main, w, cx) {
            state.notice = e
        }
        cx.notify()
    }

    fn list_visual_models(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.visual_preview;
        let r = &mut state.receiver;
        if !state.open
            || !r.editing
            || self.page != Page::Settings
            || self.studio.quitting
            || r.probe.is_some()
        {
            return;
        }
        let ep = match r.endpoint(cx) {
            Ok(v) => v,
            Err(e) => {
                state.notice = e;
                cx.notify();
                return;
            }
        };
        let flag = Arc::new(AtomicBool::new(false));
        r.probe = Some(flag.clone());
        r.models.clear();
        state.notice.clear();
        let stop = flag.clone();
        let target = ep.clone();
        let work = cx.background_spawn(async move { target.models(stop) });
        cx.spawn(async move |this, cx| {
            let reply = work.await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.visual_preview;
                let r = &mut state.receiver;
                if !r.probe.as_ref().is_some_and(|old| Arc::ptr_eq(old, &flag)) {
                    return;
                }
                r.probe = None;
                cx.notify();
                if !state.open
                    || !r.editing
                    || !r
                        .endpoint(cx)
                        .is_ok_and(|current| current.same_connection(&ep))
                {
                    return;
                }
                match reply {
                    Ok(list) => {
                        r.models = list.into_iter().filter(|v| model_id(v)).collect();
                        state.notice = format!(
                            "找到 {} 个模型。请确认所选服务支持图片输入与定位输出。",
                            r.models.len()
                        );
                    }
                    Err(e) => state.notice = e,
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn visual_receiver(&self, cx: &Context<Self>) -> Div {
        let r = &self.visual_preview.receiver;
        let main = matches!(r.saved, Ok(None));
        let mut view = v_flex().gap_2().child(
            h_flex()
                .flex_wrap()
                .gap_2()
                .child(
                    Button::new("visual-configure")
                        .small()
                        .label(if r.editing {
                            "取消编辑"
                        } else {
                            "配置服务"
                        })
                        .on_click(cx.listener(|s, _, w, cx| {
                            let p = &mut s.visual_preview;
                            p.invalidate();
                            p.picker = None;
                            p.source = None;
                            let editing = p.receiver.editing;
                            p.receiver.reset_editor(w, cx);
                            p.receiver.editing = !editing;
                            cx.notify()
                        })),
                )
                .when(!main, |row| {
                    row.child(
                        Button::new("visual-main")
                            .small()
                            .ghost()
                            .label("使用主模型")
                            .on_click(cx.listener(|s, _, w, cx| s.configure_visual(true, w, cx))),
                    )
                }),
        );
        if !r.editing {
            return view;
        }
        view=view.child(muted("接入已部署的本机视觉服务。支持 OpenAI 兼容的图文流式接口。只保存地址和模型 ID，密钥仅本次运行有效。",cx))
            .child(muted("服务地址 · 仅限 127.0.0.1 或 [::1]",cx))
            .child(Input::new(&r.base))
            .child(muted("API 密钥 · 按服务要求填写",cx))
            .child(Input::new(&r.key))
            .child(h_flex().gap_2()
                .child(div().min_w_0().flex_1().child(Input::new(&r.model)))
                .child(Button::new("visual-fetch").small().label(if r.probe.is_some(){"读取中…"}else{"获取模型"})
                    .disabled(r.probe.is_some())
                    .on_click(cx.listener(|s,_,_,cx|s.list_visual_models(cx)))));
        if !r.models.is_empty() {
            view = view.child(
                div()
                    .w_full()
                    .h(px(34. * r.models.len().min(4) as f32))
                    .child(
                        uniform_list(
                            "visual-list",
                            r.models.len(),
                            cx.processor(|s, range: std::ops::Range<usize>, _, cx| {
                                let r = &s.visual_preview.receiver;
                                range
                                    .filter_map(|i| {
                                        let name = r.models.get(i)?.clone();
                                        Some(
                                            div().h(px(34.)).child(
                                                Button::new(("visual-model", i))
                                                    .small()
                                                    .ghost()
                                                    .w_full()
                                                    .justify_start()
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .child(name.clone()),
                                                    )
                                                    .on_click(cx.listener(move |s, _, w, cx| {
                                                        let r = &s.visual_preview.receiver;
                                                        if r.editing
                                                            && r.models.get(i) == Some(&name)
                                                        {
                                                            r.model.update(cx, |v, cx| {
                                                                v.set_value(name.clone(), w, cx)
                                                            });
                                                            cx.notify()
                                                        }
                                                    })),
                                            ),
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .size_full(),
                    ),
            );
        }
        view.child(
            Button::new("visual-save")
                .primary()
                .small()
                .label("使用此服务")
                .disabled(r.probe.is_some())
                .on_click(cx.listener(|s, _, w, cx| s.configure_visual(false, w, cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Receiver, SLOT};
    use crate::{Page, inference::Provider, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[gpui_kit::test]
    fn explicit_visual_service_never_fails_over_to_chat_or_stores_a_key(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                assert!(s.visual_target(cx).is_err());
                s.model
                    .update(cx, |i, cx| i.set_value("chat-vision", w, cx));
                s.settings(true, w, cx);
                assert_eq!(s.visual_target(cx).unwrap().name, "chat-vision");
                s.page(Page::Settings, w, cx);
                s.visual_preview.open = true;
                let r = &mut s.visual_preview.receiver;
                r.editing = true;
                r.model
                    .update(cx, |i, cx| i.set_value("dexter-test", w, cx));
                r.key
                    .update(cx, |i, cx| i.set_value("fixture-visual-secret", w, cx));
                s.configure_visual(false, w, cx);
                let dedicated = s.visual_target(cx).unwrap();
                assert_eq!(dedicated.name, "dexter-test");
                assert!(
                    dedicated
                        .endpoint
                        .mentions_credential("fixture-visual-secret")
                );
                assert_eq!(s.chosen, "chat-vision");
                assert!(
                    !s.active_endpoint()
                        .unwrap()
                        .mentions_credential("fixture-visual-secret")
                );
                let db = s.local.as_ref().unwrap();
                assert!(
                    !db.get(SLOT)
                        .unwrap()
                        .unwrap()
                        .contains("fixture-visual-secret")
                );
                s.visual_preview.receiver = Receiver::new(Some(db), w, cx);
                assert!(
                    s.visual_target(cx).is_err(),
                    "missing key must not fall back"
                );
                db.set(SLOT, "not valid").unwrap();
                s.visual_preview.receiver = Receiver::new(Some(db), w, cx);
                assert!(
                    s.visual_target(cx).is_err(),
                    "broken profile must not fall back"
                );
                s.configure_visual(true, w, cx);
                assert_eq!(s.visual_target(cx).unwrap().name, "chat-vision");
            })
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn changed_service_clears_visual_credentials_and_cancels_catalog(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, true);
        let stop = Arc::new(AtomicBool::new(false));
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.visual_preview.open = true;
                let r = &mut s.visual_preview.receiver;
                r.editing = true;
                r.models.push("old-model".to_owned());
                r.probe = Some(stop.clone());
                r.key.update(cx, |i, cx| i.set_value("old-secret", w, cx));
                r.base
                    .update(cx, |i, cx| i.set_value("http://127.0.0.1:18083/v1", w, cx));
                assert!(
                    r.endpoint(cx).is_err(),
                    "a pending observer cannot leak the key"
                );
            })
        })
        .unwrap();
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let r = &mut s.visual_preview.receiver;
                assert!(stop.load(Ordering::Acquire));
                assert!(r.key.read(cx).value().is_empty() && r.models.is_empty());
                r.model
                    .update(cx, |i, cx| i.set_value("visual-only", w, cx));
                s.configure_visual(false, w, cx);
                let db = s.local.as_ref().unwrap();
                s.visual_preview.receiver = Receiver::new(Some(db), w, cx);
                let target = s.visual_target(cx).unwrap();
                assert_eq!(target.endpoint.base(), "http://127.0.0.1:18083/v1");
                assert_eq!(target.name, "visual-only");
                assert!(s.chosen.is_empty());
            })
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn remote_chat_fallback_requires_current_approval_and_revocation_stops_preview(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.select_provider(Provider::Gemini, w, cx);
                s.key
                    .update(cx, |i, cx| i.set_value("remote-credential", w, cx));
                s.model
                    .update(cx, |i, cx| i.set_value("remote-vision", w, cx));
                assert!(s.visual_target(cx).is_err());
                s.toggle_approval(w, cx);
                s.settings(true, w, cx);
                s.page(Page::Settings, w, cx);
                let shown = s.visual_target(cx).unwrap();
                assert_eq!(shown.endpoint.provider(), Provider::Gemini);
                let stop = Arc::new(AtomicBool::new(false));
                s.visual_preview.open = true;
                s.visual_preview.cancel = Some(stop.clone());
                s.toggle_approval(w, cx);
                assert!(s.visual_target(cx).is_err());
                assert!(stop.load(Ordering::Acquire));
                assert!(!s.visual_preview.open);
                s.run_visual_preview(&shown, cx);
                assert!(s.visual_preview.notice.contains("变更"));
            })
        })
        .unwrap();
    }
}
