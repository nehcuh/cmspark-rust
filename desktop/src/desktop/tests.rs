//! All targets, identities, receipts and window changes are simulated.
use super::*;
use std::{
    cell::{Cell, RefCell},
    sync::mpsc,
};

struct Fake {
    pid: Cell<i32>,
    started: Cell<u64>,
    handle: Cell<u8>,
    hidden: Cell<bool>,
    front: Cell<bool>,
    owner: Cell<bool>,
    deny: Cell<bool>,
    calls: RefCell<Vec<Action>>,
    completion: RefCell<Option<mpsc::Sender<Option<Process<u8>>>>>,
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
            calls: RefCell::new(Vec::new()),
            completion: RefCell::new(None),
        }
    }
    fn plan(&self, intent: Intent) -> Ticket<u8> {
        let mut ticket = inspect(self, Target::Calculator, intent).unwrap();
        ticket.created -= REVIEW_DELAY;
        ticket
    }
    fn confirm(&self, ticket: Ticket<u8>) -> Result<Check<u8>> {
        let id = ticket.id;
        dispatch(self, &mut Some(ticket), id)
    }
    fn receipt(&self) {
        let app = self.probe(Target::Calculator).unwrap();
        self.completion
            .borrow_mut()
            .take()
            .unwrap()
            .send(app)
            .unwrap()
    }
}

impl Platform for Fake {
    type Handle = u8;
    fn foreground(&self) -> bool {
        self.owner.get()
    }
    fn probe(&self, target: Target) -> Result<Option<Process<u8>>> {
        assert_eq!(target, Target::Calculator);
        Ok((self.pid.get() != 0).then(|| Process {
            pid: self.pid.get(),
            started: self.started.get(),
            handle: self.handle.get(),
            hidden: self.hidden.get(),
            front: self.front.get(),
        }))
    }
    fn launch(&self, target: Target) -> Result<Launch<u8>> {
        assert_eq!(target, Target::Calculator);
        let (tx, rx) = mpsc::channel();
        self.calls.borrow_mut().push(Action::Launch);
        *self.completion.borrow_mut() = Some(tx);
        Ok(rx)
    }
    fn perform(&self, app: &u8, action: Action) -> bool {
        assert_eq!(*app, self.handle.get());
        self.calls.borrow_mut().push(action);
        !self.deny.get()
    }
}

#[test]
fn preview_needs_the_exact_single_use_confirmation() {
    let host = Fake::new(811);
    let ticket = host.plan(Intent::Open);
    assert!(ticket.details().contains("811") && ticket.details().contains("com.apple.calculator"));
    let id = ticket.id;
    let mut pending = Some(ticket);
    assert!(dispatch(&host, &mut pending, Uuid::new_v4()).is_err());
    assert!(host.calls.borrow().is_empty());
    let check = dispatch(&host, &mut pending, id).unwrap();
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
fn launch_receipt_must_match_the_live_process() {
    for mutation in 0..5 {
        let host = Fake::new(0);
        let check = host.confirm(host.plan(Intent::Open)).unwrap();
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
    let hide = host.confirm(host.plan(Intent::Visibility)).unwrap();
    assert_eq!(hide.verify(&host), Ok(None));
    host.hidden.set(true);
    assert!(hide.verify(&host).unwrap().unwrap().contains("已隐藏"));
    let show = host.confirm(host.plan(Intent::Visibility)).unwrap();
    assert_eq!(show.verify(&host), Ok(None));
    host.hidden.set(false);
    assert!(show.verify(&host).unwrap().unwrap().contains("已显示"));
    let front = host.confirm(host.plan(Intent::AllWindows)).unwrap();
    assert_eq!(front.verify(&host), Ok(None));
    host.front.set(true);
    assert!(front.verify(&host).unwrap().unwrap().contains("核对"));
    assert_eq!(
        *host.calls.borrow(),
        [Action::Hide, Action::Show, Action::AllWindows]
    );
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
            let app = cx.new(|cx| Workspace::new(Mode::Local(Store::memory()), w, cx));
            view = Some(app.clone());
            Root::new(app, w, cx)
        });
        cx.run_until_parked();
        let app = view.unwrap();
        cx.update_window(handle.into(), |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.studio.tools.show = true;
                s.studio.desktop.select(Target::Calculator);
                cx.notify()
            });
            w.render_frame(cx);
            let previous = Intent::ALL
                .into_iter()
                .enumerate()
                .map(|(i, _)| w.find(("desktop-intent", i)).bounds().right())
                .collect::<Vec<_>>();
            let id = Uuid::new_v4();
            app.update(cx, |s, cx| {
                s.studio.desktop.pending = Some(Ticket {
                    id,
                    app: Target::Calculator,
                    before: None,
                    action: Action::Launch,
                    created: Instant::now() - REVIEW_DELAY,
                    wall: SystemTime::now(),
                });
                cx.notify()
            });
            w.render_frame(cx);
            let approve = w.find("approve-desktop").bounds();
            assert!(
                approve.right() <= px(width)
                    && previous.iter().all(|right| *right < approve.left()),
                "{width}: {previous:?}, {approve:?}"
            );
            app.update(cx, |s, cx| s.page(Page::Chat, w, cx));
            assert!(app.read(cx).studio.desktop.review().is_none());
        })
        .unwrap();
    }
}
