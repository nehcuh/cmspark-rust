//! All targets, identities, receipts and window changes are simulated.
use super::*;
use std::{
    cell::{Cell, RefCell},
    sync::mpsc,
};

type FakeHandle = (u8, i32, u64);
struct Fake {
    pid: Cell<i32>,
    started: Cell<u64>,
    handle: Cell<u8>,
    hidden: Cell<bool>,
    front: Cell<bool>,
    owner: Cell<bool>,
    deny: Cell<bool>,
    replace_on_show: Cell<bool>,
    waiting_for_metadata: Cell<bool>,
    listed: Cell<bool>,
    calls: RefCell<Vec<Action>>,
    completion: RefCell<Option<mpsc::Sender<Option<FakeHandle>>>>,
}
impl Fake {
    fn new(pid: i32) -> Self {
        Self {
            pid: Cell::new(pid),
            started: Cell::new(5),
            handle: Cell::new(1),
            hidden: Cell::new(false),
            front: Cell::new(false),
            owner: Cell::new(true),
            deny: Cell::new(false),
            replace_on_show: Cell::new(false),
            waiting_for_metadata: Cell::new(false),
            listed: Cell::new(true),
            calls: RefCell::new(Vec::new()),
            completion: RefCell::new(None),
        }
    }
    fn plan(&self, intent: Intent) -> Ticket<FakeHandle> {
        let mut ticket = inspect(self, Target::Calculator, intent).unwrap();
        ticket.created -= REVIEW_DELAY;
        ticket
    }
    fn confirm(&self, ticket: Ticket<FakeHandle>) -> Result<Check<FakeHandle>> {
        let id = ticket.id;
        dispatch(self, &mut Some(ticket), id)
    }
    fn receipt(&self) {
        let app = Some((self.handle.get(), self.pid.get(), self.started.get()));
        self.completion
            .borrow_mut()
            .take()
            .unwrap()
            .send(app)
            .unwrap()
    }
}

impl Platform for Fake {
    type Handle = FakeHandle;
    fn foreground(&self) -> bool {
        self.owner.get()
    }
    fn probe(&self, target: Target) -> Result<Option<Process<FakeHandle>>> {
        assert_eq!(target, Target::Calculator);
        if !self.listed.get() {
            return Ok(None);
        }
        Ok((self.pid.get() != 0).then(|| Process {
            pid: self.pid.get(),
            started: self.started.get(),
            handle: (self.handle.get(), self.pid.get(), self.started.get()),
            hidden: self.hidden.get(),
            front: self.front.get(),
        }))
    }
    fn launch(&self, target: Target) -> Result<Launch<FakeHandle>> {
        assert_eq!(target, Target::Calculator);
        let (tx, rx) = mpsc::channel();
        self.calls.borrow_mut().push(Action::Launch);
        *self.completion.borrow_mut() = Some(tx);
        Ok(rx)
    }
    fn resolve(&self, app: &FakeHandle) -> Result<Option<Process<FakeHandle>>> {
        if self.pid.get() == 0 {
            return Err(STALE);
        }
        if self.waiting_for_metadata.get() {
            return Ok(None);
        }
        Ok(Some(Process {
            handle: *app,
            pid: app.1,
            started: app.2,
            hidden: false,
            front: false,
        }))
    }
    fn perform(&self, app: &FakeHandle, action: Action) -> bool {
        assert_eq!(app.0, self.handle.get());
        self.calls.borrow_mut().push(action);
        if action == Action::Show && self.replace_on_show.get() {
            self.started.set(6);
        }
        !self.deny.get()
    }
}

#[test]
fn preview_needs_the_exact_single_use_confirmation() {
    let host = Fake::new(811);
    let ticket = host.plan(Intent::Open);
    assert!(ticket.details().contains("811") && ticket.details().contains("com.apple.calculator"));
    assert!(ticket.details().contains("最小化") && !ticket.details().contains("显示主窗口"));
    let id = ticket.id;
    let mut pending = Some(ticket);
    assert!(dispatch(&host, &mut pending, Uuid::new_v4()).is_err());
    assert!(host.calls.borrow().is_empty());
    let mut check = dispatch(&host, &mut pending, id).unwrap();
    assert!(dispatch(&host, &mut pending, id).is_err());
    assert_eq!(check.verify(&host), Ok(None));
    host.front.set(true);
    assert!(check.verify(&host).unwrap().unwrap().contains("前台"));
    assert_eq!(*host.calls.borrow(), [Action::Switch]);
}

#[test]
fn changed_or_reused_pid_hidden_state_and_lost_focus_are_rejected() {
    for mutation in 0..6 {
        let host = Fake::new(811);
        let ticket = host.plan(Intent::Visibility);
        match mutation {
            0 => host.pid.set(0),
            1 => host.pid.set(812),
            2 => host.started.set(6),
            3 => host.handle.set(2),
            4 => host.hidden.set(true),
            _ => host.owner.set(false),
        }
        assert!(host.confirm(ticket).is_err());
        assert!(host.calls.borrow().is_empty());
    }
}

#[test]
fn timeout_or_clock_drift_revokes_before_execution() {
    let host = Fake::new(811);
    for change in 0..3 {
        let mut ticket = host.plan(Intent::AllWindows);
        match change {
            0 => ticket.created -= TTL,
            1 => ticket.wall -= TTL,
            _ => ticket.wall += Duration::from_secs(60),
        }
        assert_eq!(host.confirm(ticket).err(), Some(EXPIRED));
    }
    assert!(host.calls.borrow().is_empty());
}

#[test]
fn open_never_falls_back_to_a_different_instance() {
    let host = Fake::new(0);
    assert!(inspect(&host, Target::Calculator, Intent::Visibility).is_err());
    assert!(inspect(&host, Target::Calculator, Intent::AllWindows).is_err());
    let launch = host.plan(Intent::Open);
    host.pid.set(811);
    assert!(host.confirm(launch).is_err());
    assert!(host.calls.borrow().is_empty());
    let switch = host.plan(Intent::Open);
    host.pid.set(0);
    assert!(host.confirm(switch).is_err());
    assert!(host.calls.borrow().is_empty());
}

#[test]
fn cold_launch_retains_its_receipt_while_process_metadata_is_pending() {
    let host = Fake::new(0);
    let mut check = host.confirm(host.plan(Intent::Open)).unwrap();
    host.pid.set(811);
    host.receipt();
    host.waiting_for_metadata.set(true);
    for _ in 0..3 {
        assert_eq!(check.verify(&host), Ok(None));
    }
    host.waiting_for_metadata.set(false);
    host.listed.set(false);
    assert_eq!(check.verify(&host), Ok(None));
    host.listed.set(true);
    assert!(check.verify(&host).unwrap().unwrap().contains("811"));
    assert_eq!(*host.calls.borrow(), [Action::Launch]);
}

#[test]
fn cold_launch_timeout_and_callback_failure_do_not_retry() {
    for scenario in 0..3 {
        let host = Fake::new(0);
        let mut check = host.confirm(host.plan(Intent::Open)).unwrap();
        match scenario {
            0 => {
                host.pid.set(811);
                host.receipt();
                host.waiting_for_metadata.set(true);
                assert_eq!(check.verify(&host), Ok(None));
                check.issued -= VERIFY;
                host.waiting_for_metadata.set(false);
            }
            1 => host
                .completion
                .borrow_mut()
                .take()
                .unwrap()
                .send(None)
                .unwrap(),
            _ => drop(host.completion.borrow_mut().take()),
        }
        assert_eq!(check.verify(&host), Err(UNKNOWN));
        assert_eq!(*host.calls.borrow(), [Action::Launch]);
    }
}

#[test]
fn launch_receipt_must_match_the_live_process() {
    for mutation in 0..5 {
        let host = Fake::new(0);
        let mut check = host.confirm(host.plan(Intent::Open)).unwrap();
        assert_eq!(check.verify(&host), Ok(None));
        host.pid.set(811);
        host.receipt();
        match mutation {
            0 => {}
            1 => host.pid.set(812),
            2 => host.started.set(6),
            3 => host.handle.set(2),
            _ => host.pid.set(0),
        }
        if mutation == 0 {
            assert!(check.verify(&host).unwrap().unwrap().contains("811"));
        } else {
            assert_eq!(check.verify(&host), Err(UNKNOWN))
        }
        assert_eq!(*host.calls.borrow(), [Action::Launch]);
    }
}

#[test]
fn menu_commands_are_fixed_and_require_observed_state() {
    let host = Fake::new(811);
    let mut hide = host.confirm(host.plan(Intent::Visibility)).unwrap();
    assert_eq!(hide.verify(&host), Ok(None));
    host.hidden.set(true);
    assert!(hide.verify(&host).unwrap().unwrap().contains("已隐藏"));
    let mut show = host.confirm(host.plan(Intent::Visibility)).unwrap();
    assert_eq!(show.verify(&host), Ok(None));
    host.hidden.set(false);
    assert!(show.verify(&host).unwrap().unwrap().contains("已显示"));
    let mut front = host.confirm(host.plan(Intent::AllWindows)).unwrap();
    assert_eq!(front.verify(&host), Ok(None));
    host.front.set(true);
    assert!(front.verify(&host).unwrap().unwrap().contains("核对"));
    assert_eq!(
        *host.calls.borrow(),
        [Action::Hide, Action::Show, Action::AllWindows]
    );
}

#[test]
fn hidden_targets_disclose_unhide_then_require_the_same_live_process_for_activation() {
    for (intent, action) in [
        (Intent::Open, Action::Switch),
        (Intent::AllWindows, Action::AllWindows),
    ] {
        let host = Fake::new(811);
        host.hidden.set(true);
        let ticket = host.plan(intent);
        assert!(ticket.details().contains("先显示窗口"));
        let mut check = host.confirm(ticket).unwrap();
        assert_eq!(*host.calls.borrow(), [Action::Show, action]);
        host.front.set(true);
        assert_eq!(check.verify(&host), Ok(None));
        host.hidden.set(false);
        assert!(check.verify(&host).unwrap().is_some());
    }
    let host = Fake::new(811);
    host.hidden.set(true);
    host.replace_on_show.set(true);
    assert_eq!(host.confirm(host.plan(Intent::Open)).err(), Some(PARTIAL));
    assert_eq!(*host.calls.borrow(), [Action::Show]);
    host.deny.set(true);
    assert_eq!(
        host.confirm(host.plan(Intent::AllWindows)).err(),
        Some(DENIED)
    );
    assert_eq!(*host.calls.borrow(), [Action::Show, Action::Show]);
}

#[test]
fn refused_or_delayed_operations_do_not_retry() {
    let host = Fake::new(811);
    host.deny.set(true);
    let ticket = host.plan(Intent::Open);
    let id = ticket.id;
    let mut pending = Some(ticket);
    assert_eq!(dispatch(&host, &mut pending, id).err(), Some(DENIED));
    assert_eq!(dispatch(&host, &mut pending, id).err(), Some(STALE));
    host.deny.set(false);
    let mut check = host.confirm(host.plan(Intent::Visibility)).unwrap();
    check.issued -= VERIFY;
    assert_eq!(check.verify(&host), Err(UNKNOWN));
    assert_eq!(*host.calls.borrow(), [Action::Switch, Action::Hide]);
}

#[test]
fn only_fixed_system_bundles_are_selectable() {
    assert_eq!(
        Target::ALL.map(Target::bundle),
        [
            "com.apple.finder",
            "com.apple.TextEdit",
            "com.apple.Preview",
            "com.apple.calculator"
        ]
    );
    for target in Target::ALL {
        assert!(target.path().starts_with("/System/"));
        assert!(target.executable().starts_with(target.path()));
    }
}

#[test]
fn fast_second_click_cannot_execute() {
    let host = Fake::new(811);
    let ticket = inspect(&host, Target::Calculator, Intent::Open).unwrap();
    assert!(host.confirm(ticket).is_err());
    assert!(host.calls.borrow().is_empty());
}

#[gpui_kit::test]
fn preview_and_approval_have_separate_hit_areas(cx: &mut gpui_kit::TestAppContext) {
    use crate::{Mode, Page, Store, Workspace};
    use gpui_kit::{AppContext, base::Root, px, size, test::TestWindowExt};
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::ui::theme(false, cx)
    });
    for width in [440., 1110.] {
        let mut view = None;
        let handle = cx.open_window(size(px(width), px(760.)), |w, cx| {
            let app = cx.new(|cx| Workspace::new(Mode::Local(Box::new(Store::memory())), w, cx));
            view = Some(app.clone());
            Root::new(app, w, cx)
        });
        cx.run_until_parked();
        let app = view.unwrap();
        cx.update_window(handle.into(), |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.studio.tools.show = true;
                s.studio.mac.desktop.select(Target::Calculator);
                cx.notify()
            });
            w.render_frame(cx);
            let previous = Intent::ALL
                .into_iter()
                .enumerate()
                .map(|(i, _)| w.find(("desktop-intent", i)).bounds().right())
                .collect::<Vec<_>>();
            let stage = |s: &mut Workspace| {
                s.studio.mac.desktop.select(Target::Calculator);
                s.studio.mac.desktop.pending = Some(Ticket {
                    id: Uuid::new_v4(),
                    app: Target::Calculator,
                    before: None,
                    action: Action::Launch,
                    created: Instant::now() - REVIEW_DELAY,
                    wall: SystemTime::now(),
                });
            };
            app.update(cx, |s, cx| {
                stage(s);
                cx.notify()
            });
            w.render_frame(cx);
            let approve = w.find("approve-desktop").bounds();
            assert!(
                approve.right() <= px(width)
                    && previous.iter().all(|right| *right < approve.left()),
                "{width}: {previous:?}, {approve:?}"
            );
            // The only entry to tool execution already clears any desktop
            // review, including on failed program preparation.
            w.click("prepare-process", cx);
            assert!(app.read(cx).studio.mac.desktop.review().is_none());
            app.update(cx, |s, _| stage(s));
            w.render_frame(cx);
            w.click(("resource-section", 0usize), cx);
            assert!(app.read(cx).studio.mac.desktop.review().is_none());
            w.render_frame(cx);
            w.click(("resource-section", 1usize), cx);
            assert!(app.read(cx).studio.tools.show);
            assert!(app.read(cx).studio.mac.desktop.review().is_none());
            app.update(cx, |s, cx| {
                stage(s);
                s.page(Page::Chat, w, cx)
            });
            assert!(app.read(cx).studio.mac.desktop.review().is_none());
        })
        .unwrap();
    }
}

#[test]
fn scoped_start_never_activates_an_existing_instance_or_accepts_substitution() {
    let host = Fake::new(4422);
    let mut check = begin_launch(&host, Target::Calculator).unwrap();
    assert!(host.calls.borrow().is_empty());
    assert_eq!(
        check.verify(&host).unwrap().as_deref(),
        Some("计算器  ·  进程 4422  ·  应用已打开")
    );
    host.started.set(12);
    assert!(check.verify(&host).is_err());
    assert!(host.calls.borrow().is_empty());
}
