//! A single user-selected window, no display enumeration, audio or backing file.
use super::*;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSDictionary;
use objc2_screen_capture_kit::SCScreenshotManager;
use zeroize::Zeroizing;

const FAILED: &str = "未取得清晰的窗口截图，请重新选择一个可见窗口。";
const PROTECTED: &str = "该窗口不支持截图，请选择其他应用的普通窗口。";

pub(crate) struct Shot {
    pub app_id: String,
    pub name: String,
    pub png: Zeroizing<Vec<u8>>,
    pub width: usize,
    pub height: usize,
}

pub(crate) fn supported() -> bool {
    objc2::available!(macos = 15.2)
}

fn permitted(id: &str, name: &str) -> bool {
    if !(3..=200).contains(&id.len())
        || !id.as_bytes()[0].is_ascii_alphanumeric()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        || name.trim().is_empty()
        || name.encode_utf16().count() > 200
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let combined = format!("{id}/{name}")
        .to_ascii_lowercase()
        .replace([' ', '-', '.'], "");
    ![
        "keychainaccess",
        "1password",
        "onepassword",
        "bitwarden",
        "lastpass",
        "keepass",
        "dashlane",
        "authy",
        "authenticator",
        "systempreferences",
        "systemsettings",
        "loginwindow",
        "screenlock",
        "securityagent",
        "authorizationhost",
        "passwords",
        "wallet",
        "metamask",
        "ledger",
        "exodus",
        "secretive",
        "logonui",
        "credentialuibroker",
        "lockapp",
        "winlogon",
        "consentexe",
        "screensaver",
        "kscreenlocker",
        "gnomeshell",
        "gdm",
        "lightdm",
        "sddm",
        "钥匙串访问",
        "密码",
        "密碼",
        "钱包",
        "錢包",
    ]
    .iter()
    .any(|p| combined.contains(p))
}

type Pixels = (usize, usize, Zeroizing<Vec<u8>>);
fn encode(image: &CGImage) -> Option<Pixels> {
    encode_limited(image, 1920, 1920 * 1920, 6 * 1024 * 1024)
}

pub(crate) fn encode_limited(
    image: &CGImage,
    max_edge: usize,
    max_area: usize,
    max_bytes: usize,
) -> Option<Pixels> {
    let (w, h) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    if !(2..=max_edge).contains(&w) || !(2..=max_edge).contains(&h) || w.checked_mul(h)? > max_area
    {
        return None;
    }
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
    // SAFETY: the empty dictionary contains no format-specific keys.
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())?
    };
    if png.length() > max_bytes {
        return None;
    }
    Some((w, h, Zeroizing::new(png.to_vec())))
}

pub(crate) struct Bound {
    selected: Selection,
    pub app_id: String,
    pub name: String,
    pub identity: (i32, u32),
}

fn selected_window(stop: &AtomicBool) -> Result<Selection, String> {
    let _permit = super::super::Permit::acquire(stop)?;
    if !supported() {
        return Err(FAILED.into());
    }
    let selected = {
        let (tx, rx) = mpsc::channel();
        let _picker = Picker::present(Observer::new(tx), true);
        selection(&rx, stop).map_err(|_| "未选择窗口，已取消截图。")?
    };
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    Ok(selected)
}

pub(crate) fn bind(stop: &AtomicBool) -> Result<Bound, String> {
    let selected = selected_window(stop)?;
    // SAFETY: the availability check and the window-only picker run above.
    let (app_id, name, identity) = unsafe {
        if selected.0.style() != SCShareableContentStyle::Window {
            return Err(PROTECTED.into());
        }
        let windows = selected.0.includedWindows();
        if windows.count() != 1 {
            return Err(PROTECTED.into());
        }
        let w = windows.objectAtIndex(0);
        let app = w.owningApplication().ok_or(PROTECTED)?;
        let id = app.bundleIdentifier().to_string();
        let name = app.applicationName().to_string();
        if !permitted(&id, &name)
            || !w.isOnScreen()
            || w.windowLayer() != 0
            || app.processID() <= 0
            || w.windowID() == 0
        {
            return Err(PROTECTED.into());
        }
        (id, name, (app.processID(), w.windowID()))
    };
    Ok(Bound {
        selected,
        app_id,
        name,
        identity,
    })
}
impl Bound {
    fn foreground(&self) -> bool {
        objc2_app_kit::NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .is_some_and(|app| {
                app.processIdentifier() == self.identity.0
                    && app
                        .bundleIdentifier()
                        .is_some_and(|id| id.to_string() == self.app_id)
            })
    }
    pub(crate) fn sample(&self, stop: &AtomicBool) -> Result<Shot, String> {
        if !self.foreground() {
            return Err("所选应用不在前台。".into());
        }
        let shot = frame(self, stop)?;
        if !self.foreground() || stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        Ok(shot)
    }
}
pub(crate) fn pick(stop: &AtomicBool) -> Result<Shot, String> {
    frame(&bind(stop)?, stop)
}
fn frame(bound: &Bound, stop: &AtomicBool) -> Result<Shot, String> {
    let _permit = super::super::Permit::acquire(stop)?;
    let filter = &bound.selected.0;
    let (tx, rx) = mpsc::sync_channel(1);
    // Keep all Core Graphics access inside the completion callback, on its
    // own autorelease pool. Only the encoded bytes cross the channel.
    let callback = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let result = if !error.is_null() || image.is_null() {
            None
        } else {
            // SAFETY: ScreenCaptureKit retains the image through this callback.
            objc2::rc::autoreleasepool(|_| encode(unsafe { &*image }))
        };
        let _ = tx.try_send(result);
    });
    // SAFETY: gated for macOS 15.2. Only the retained picker filter is used.
    let (app_id, name) = unsafe {
        if filter.style() != SCShareableContentStyle::Window {
            return Err(PROTECTED.into());
        }
        let windows = filter.includedWindows();
        if windows.count() != 1 {
            return Err(PROTECTED.into());
        }
        let window = windows.objectAtIndex(0);
        if !window.isOnScreen() || window.windowLayer() != 0 {
            return Err(PROTECTED.into());
        }
        let app = window.owningApplication().ok_or(PROTECTED)?;
        let id = app.bundleIdentifier().to_string();
        let name = app.applicationName().to_string();
        if !permitted(&id, &name)
            || (app.processID(), window.windowID()) != bound.identity
            || id != bound.app_id
        {
            return Err(PROTECTED.into());
        }
        let size = filter.contentRect().size;
        let (w, h) = dimensions(size.width, size.height, filter.pointPixelScale() as f64)?;
        let config = SCStreamConfiguration::new();
        config.setWidth(w);
        config.setHeight(h);
        config.setIgnoreShadowsSingleWindow(true);
        config.setShowsCursor(false);
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            filter,
            &config,
            Some(&callback),
        );
        (id, name)
    };
    let started = Instant::now();
    while !stop.load(Ordering::Acquire) && started.elapsed() < Duration::from_secs(10) {
        match rx.recv_timeout(POLL) {
            Ok(Some((width, height, png))) if !stop.load(Ordering::Acquire) => {
                return Ok(Shot {
                    app_id,
                    name,
                    png,
                    width,
                    height,
                });
            }
            Err(RecvTimeoutError::Timeout) => continue,
            _ => return Err(FAILED.into()),
        }
    }
    Err(FAILED.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protected_names_or_invalid_owner_are_rejected_before_capture() {
        for (id, name) in [
            ("com.apple.Passwords", "Test"),
            ("com.test.app", "1 Password"),
            ("com.test.app", "Keychain Access"),
            ("com.test.app", "钱包"),
            ("x/test", "Window"),
            ("", "Window"),
        ] {
            assert!(!permitted(id, name));
        }
        assert!(permitted("com.apple.TextEdit", "文本编辑"));
    }
    #[test]
    fn cancelled_job_never_opens_the_picker() {
        assert!(pick(&AtomicBool::new(true)).is_err());
    }
}
