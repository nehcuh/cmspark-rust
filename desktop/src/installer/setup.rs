//! One verified executable, two entry points. Only the release asset's
//! exact basename (including an optional browser copy counter) opts into
//! the wizard on a bare launch. The installed and portable names never do.
use super::Action;
use std::path::Path;

pub(super) fn is_setup(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    let Some(extra) = name.strip_suffix(".exe").and_then(|s| {
        s.strip_prefix(concat!(
            "cmspark-native-v",
            env!("CARGO_PKG_VERSION"),
            "-windows-x64-setup"
        ))
    }) else {
        return false;
    };
    extra.is_empty()
        || extra
            .strip_prefix(" (")
            .and_then(|s| s.strip_suffix(')'))
            .is_some_and(|n| {
                !n.starts_with('0')
                    && (1..=6).contains(&n.len())
                    && n.bytes().all(|b| b.is_ascii_digit())
            })
}

pub(super) const PRIMARY: i32 = 1;
pub(super) const CLOSE: i32 = 2;
pub(super) const REMOVE: i32 = 1003;
pub(super) const CONFIRM_REMOVE: i32 = 1004;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Fresh,
    Existing,
    ConfirmRemoval,
    Busy,
    Installed,
    Removed,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Stay,
    Show(Page),
    Apply(Action),
    Launch,
    Exit(i32),
}

impl Page {
    pub(super) fn decide(self, button: i32) -> Decision {
        use Decision::*;
        use Page::*;
        match (self, button) {
            (Busy, _) => Stay,
            (Failed, CLOSE) => Exit(1),
            (Installed | Removed, CLOSE) => Exit(0),
            (_, CLOSE) => Exit(2),
            (Fresh | Existing, PRIMARY) => Apply(Action::Install),
            (Existing, REMOVE) => Show(ConfirmRemoval),
            (ConfirmRemoval, PRIMARY) => Show(Existing),
            (ConfirmRemoval, CONFIRM_REMOVE) => Apply(Action::Uninstall),
            (Installed, PRIMARY) => Launch,
            _ => Stay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_and_installed_files_never_select_the_wizard() {
        let stem = format!(
            "CMspark-Native-v{}-windows-x64-Setup",
            env!("CARGO_PKG_VERSION")
        );
        for ending in [".exe", " (1).exe", " (10).EXE"] {
            assert!(is_setup(Path::new(&format!("{stem}{ending}"))));
        }
        for file in [
            "CMsparkNative.exe",
            "cmspark-native.exe",
            "Setup.exe",
            "CMsparkSetup.exe",
            "CMspark-Native-v0.0.0-windows-x64-Setup.exe",
            &format!("{stem}.exe.bak"),
            &format!("{stem} ().exe"),
            &format!("{stem} (0).exe"),
            &format!("{stem} (+2).exe"),
            &format!("{stem}.exe/CMsparkNative.exe"),
        ] {
            assert!(!is_setup(Path::new(file)), "{file}");
        }
    }

    #[test]
    fn installation_requires_confirmation_and_launch_requires_a_second_choice() {
        use Decision::*;
        use Page::*;
        for state in [Fresh, Existing] {
            assert_eq!(state.decide(PRIMARY), Apply(Action::Install));
            assert_eq!(state.decide(CONFIRM_REMOVE), Stay);
            assert_eq!(state.decide(CLOSE), Exit(2));
        }
        assert_eq!(Fresh.decide(REMOVE), Stay);
        assert_eq!(Existing.decide(REMOVE), Show(ConfirmRemoval));
        assert_eq!(ConfirmRemoval.decide(PRIMARY), Show(Existing));
        assert_eq!(
            ConfirmRemoval.decide(CONFIRM_REMOVE),
            Apply(Action::Uninstall)
        );
        assert_eq!(ConfirmRemoval.decide(CLOSE), Exit(2));
        for id in [PRIMARY, CLOSE, REMOVE, CONFIRM_REMOVE] {
            assert_eq!(Busy.decide(id), Stay);
        }
        assert_eq!(Installed.decide(PRIMARY), Launch);
        assert_eq!(Installed.decide(CLOSE), Exit(0));
        assert_eq!(Removed.decide(CLOSE), Exit(0));
        assert_eq!(Removed.decide(PRIMARY), Stay);
        assert_eq!(Failed.decide(CLOSE), Exit(1));
        assert_eq!(Failed.decide(PRIMARY), Stay);
    }
}
