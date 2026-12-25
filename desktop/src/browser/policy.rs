//! Layer 1 egress isolation: OS-level managed Chromium proxy policy precheck
//! (`docs/ROADMAP.md` §3.6 Plane 2 #1).
//!
//! Before starting isolated public headless CDP automation, inspect OS-managed
//! Chrome/Chromium policy stores. If a managed proxy policy (`ProxySettings`,
//! `ProxyMode`, `ProxyBypassList`, `ProxyPacUrl`, `ProxyServer`) is present—or
//! if an existing managed policy store cannot be inspected cleanly—fail closed
//! and refuse launch so enterprise proxy overrides can never bypass our
//! exclusive filtering proxy.

use std::fmt;

pub(crate) const MANAGED_PROXY_KEYS: &[&str] = &[
    "ProxySettings",
    "ProxyMode",
    "ProxyBypassList",
    "ProxyPacUrl",
    "ProxyServer",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyPrecheckError {
    /// A managed OS Chrome proxy policy was detected.
    ManagedProxyPolicy { source: String, key: String },
    /// Managed policy store exists or OS query failed unexpectedly (fail-closed).
    InspectionFailed { source: String, reason: String },
}

impl fmt::Display for PolicyPrecheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ManagedProxyPolicy { source, key } => write!(
                f,
                "检测到系统托管的 Chrome 代理策略（{source} · {key}），为防止出口隔离被绕过，已拒绝启动公开无头浏览器。"
            ),
            Self::InspectionFailed { source, reason } => write!(
                f,
                "无法完成系统托管 Chrome 代理策略预检（{source}：{reason}），按安全优先原则已拒绝启动公开无头浏览器。"
            ),
        }
    }
}

/// Optional test-only policy override so negative E2E tests can deterministically
/// verify fail-closed refusal without mutating host OS policies.
#[derive(Clone, Debug, Default)]
pub struct PolicyPrecheckOverride {
    pub forced_error: Option<PolicyPrecheckError>,
}

/// Run the live OS-level managed proxy policy precheck.
pub fn check_os_managed_proxy_policy(
    override_cfg: Option<&PolicyPrecheckOverride>,
) -> Result<(), PolicyPrecheckError> {
    if let Some(ov) = override_cfg
        && let Some(err) = &ov.forced_error
    {
        return Err(err.clone());
    }
    #[cfg(windows)]
    {
        windows_precheck()
    }
    #[cfg(target_os = "macos")]
    {
        macos_precheck()
    }
    #[cfg(target_os = "linux")]
    {
        linux_precheck()
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Err(PolicyPrecheckError::InspectionFailed {
            source: "unsupported-os".into(),
            reason: "未实现当前操作系统的托管策略预检".into(),
        })
    }
}

/// Pure parser for Linux `/etc/opt/chrome/policies/managed/*.json` policy files.
/// Fails closed on invalid JSON or non-object top-level documents.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn inspect_managed_json_policy(
    source: &str,
    raw: &str,
) -> Result<(), PolicyPrecheckError> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| PolicyPrecheckError::InspectionFailed {
            source: source.to_owned(),
            reason: "托管策略 JSON 解析失败".into(),
        })?;
    let Some(map) = val.as_object() else {
        return Err(PolicyPrecheckError::InspectionFailed {
            source: source.to_owned(),
            reason: "托管策略顶层结构不是对象".into(),
        });
    };
    for &key in MANAGED_PROXY_KEYS {
        if let Some(v) = map.get(key)
            && !is_effectively_empty_json(v)
        {
            return Err(PolicyPrecheckError::ManagedProxyPolicy {
                source: source.to_owned(),
                key: key.to_owned(),
            });
        }
    }
    Ok(())
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn is_effectively_empty_json(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Null => true,
        serde_json::Value::String(s) => s.trim().is_empty(),
        serde_json::Value::Object(m) => m.is_empty(),
        serde_json::Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// Pure inspector for macOS XML or binary plist managed preference bytes.
/// Fails closed if a managed Chrome plist exists and either declares any proxy
/// policy key or uses an uninspectable/corrupt format.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn inspect_managed_plist_bytes(
    source: &str,
    bytes: &[u8],
) -> Result<(), PolicyPrecheckError> {
    if bytes.is_empty() {
        return Ok(());
    }
    // XML plist (`<?xml` or `<plist`)
    if let Ok(text) = std::str::from_utf8(bytes)
        && (text.contains("<plist") || text.contains("<dict"))
    {
        for &key in MANAGED_PROXY_KEYS {
            let needle = format!("<key>{key}</key>");
            if text.contains(&needle) {
                return Err(PolicyPrecheckError::ManagedProxyPolicy {
                    source: source.to_owned(),
                    key: key.to_owned(),
                });
            }
        }
        return Ok(());
    }
    // Binary plist (`bplist00`): scan ASCII/UTF-16BE key strings conservatively,
    // and fail closed if the header is neither valid XML nor `bplist00`.
    if bytes.starts_with(b"bplist00") {
        for &key in MANAGED_PROXY_KEYS {
            let ascii = key.as_bytes();
            let utf16be: Vec<u8> = key.encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
            if bytes.windows(ascii.len()).any(|w| w == ascii)
                || bytes
                    .windows(utf16be.len())
                    .any(|w| w == utf16be.as_slice())
            {
                return Err(PolicyPrecheckError::ManagedProxyPolicy {
                    source: source.to_owned(),
                    key: key.to_owned(),
                });
            }
        }
        return Ok(());
    }
    Err(PolicyPrecheckError::InspectionFailed {
        source: source.to_owned(),
        reason: "无法识别的 Managed Preferences plist 格式".into(),
    })
}

/// Pure evaluator for Windows Registry policy key observations (allows
/// deterministic unit testing without modifying real HKLM/HKCU keys).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn evaluate_windows_registry_entries(
    source: &str,
    present_values: &[(&str, bool)],
    has_proxy_settings_subkey_values: bool,
) -> Result<(), PolicyPrecheckError> {
    for &(name, non_empty) in present_values {
        if non_empty
            && MANAGED_PROXY_KEYS
                .iter()
                .any(|k| k.eq_ignore_ascii_case(name))
        {
            return Err(PolicyPrecheckError::ManagedProxyPolicy {
                source: source.to_owned(),
                key: name.to_owned(),
            });
        }
    }
    if has_proxy_settings_subkey_values {
        return Err(PolicyPrecheckError::ManagedProxyPolicy {
            source: source.to_owned(),
            key: "ProxySettings".to_owned(),
        });
    }
    Ok(())
}

#[cfg(windows)]
fn windows_precheck() -> Result<(), PolicyPrecheckError> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        },
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY,
            KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
            RegQueryValueExW,
        },
    };

    fn wide_nul(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    struct RegKey(HKEY);
    impl Drop for RegKey {
        fn drop(&mut self) {
            // SAFETY: handle obtained from `RegOpenKeyExW` and owned exclusively here.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    let hives: [(&str, HKEY); 2] = [("HKLM", HKEY_LOCAL_MACHINE), ("HKCU", HKEY_CURRENT_USER)];
    let views: [(&str, u32); 2] = [
        ("64", KEY_READ | KEY_WOW64_64KEY),
        ("32", KEY_READ | KEY_WOW64_32KEY),
    ];

    for (hive_name, hive) in hives {
        for (view_label, sam) in views {
            let subkey_path = r"SOFTWARE\Policies\Google\Chrome";
            let source = format!(r"{hive_name}\{subkey_path} ({view_label}-bit)");
            let wide_sub = wide_nul(subkey_path);
            let mut hkey: HKEY = null_mut();
            // SAFETY: NUL-terminated UTF-16 subkey path and valid out-pointer.
            let rc = unsafe { RegOpenKeyExW(hive, wide_sub.as_ptr(), 0, sam, &mut hkey) };
            if rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
                continue;
            }
            if rc != ERROR_SUCCESS {
                return Err(PolicyPrecheckError::InspectionFailed {
                    source,
                    reason: format!("RegOpenKeyExW failed with code {rc}"),
                });
            }
            let key_guard = RegKey(hkey);

            for &val_name in MANAGED_PROXY_KEYS {
                let wide_val = wide_nul(val_name);
                let mut val_type: u32 = 0;
                let mut data_len: u32 = 0;
                // SAFETY: querying value existence and required byte length on open key.
                let qrc = unsafe {
                    RegQueryValueExW(
                        key_guard.0,
                        wide_val.as_ptr(),
                        null(),
                        &mut val_type,
                        null_mut(),
                        &mut data_len,
                    )
                };
                if qrc == ERROR_FILE_NOT_FOUND || qrc == ERROR_PATH_NOT_FOUND {
                    continue;
                }
                if qrc != ERROR_SUCCESS {
                    return Err(PolicyPrecheckError::InspectionFailed {
                        source,
                        reason: format!("RegQueryValueExW({val_name}) failed with code {qrc}"),
                    });
                }
                let non_empty = if data_len == 0 {
                    false
                } else if val_type == REG_SZ || val_type == REG_EXPAND_SZ {
                    let mut buf = vec![0u8; data_len as usize];
                    let mut out_len = data_len;
                    // SAFETY: `buf` holds `out_len` bytes for the registry string read.
                    let r2 = unsafe {
                        RegQueryValueExW(
                            key_guard.0,
                            wide_val.as_ptr(),
                            null(),
                            &mut val_type,
                            buf.as_mut_ptr(),
                            &mut out_len,
                        )
                    };
                    if r2 != ERROR_SUCCESS {
                        true
                    } else {
                        let units: Vec<u16> = buf[..(out_len as usize).min(buf.len())]
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .take_while(|&u| u != 0)
                            .collect();
                        !String::from_utf16_lossy(&units).trim().is_empty()
                    }
                } else {
                    true
                };
                evaluate_windows_registry_entries(&source, &[(val_name, non_empty)], false)?;
            }

            // Also inspect the `ProxySettings` subkey (Chrome allows dict policies as subkeys).
            let proxy_sub = wide_nul("ProxySettings");
            let mut sub_hkey: HKEY = null_mut();
            // SAFETY: NUL-terminated UTF-16 subkey name on open key.
            let sub_rc =
                unsafe { RegOpenKeyExW(key_guard.0, proxy_sub.as_ptr(), 0, sam, &mut sub_hkey) };
            if sub_rc == ERROR_SUCCESS {
                let sub_guard = RegKey(sub_hkey);
                let mut name_buf = [0u16; 256];
                let mut name_len = name_buf.len() as u32;
                // SAFETY: checking if at least one value is defined inside `ProxySettings`.
                let enum_rc = unsafe {
                    RegEnumValueW(
                        sub_guard.0,
                        0,
                        name_buf.as_mut_ptr(),
                        &mut name_len,
                        null(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                };
                if enum_rc != ERROR_NO_MORE_ITEMS {
                    evaluate_windows_registry_entries(&source, &[], true)?;
                }
            } else if sub_rc != ERROR_FILE_NOT_FOUND && sub_rc != ERROR_PATH_NOT_FOUND {
                return Err(PolicyPrecheckError::InspectionFailed {
                    source: format!(r"{source}\ProxySettings"),
                    reason: format!("RegOpenKeyExW(ProxySettings) failed with code {sub_rc}"),
                });
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_precheck() -> Result<(), PolicyPrecheckError> {
    use std::path::PathBuf;
    let mut paths = vec![
        PathBuf::from("/Library/Managed Preferences/com.google.Chrome.plist"),
        PathBuf::from("/Library/Preferences/com.google.Chrome.plist"),
    ];
    if let Ok(user) = std::env::var("USER")
        && !user.is_empty()
        && !user.contains('/')
        && !user.contains("..")
    {
        paths.push(PathBuf::from(format!(
            "/Library/Managed Preferences/{user}/com.google.Chrome.plist"
        )));
    }
    for path in paths {
        let source = path.display().to_string();
        match std::fs::read(&path) {
            Ok(bytes) => inspect_managed_plist_bytes(&source, &bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(PolicyPrecheckError::InspectionFailed {
                    source,
                    reason: e.kind().to_string(),
                });
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_precheck() -> Result<(), PolicyPrecheckError> {
    use std::path::Path;
    for dir in [
        Path::new("/etc/opt/chrome/policies/managed"),
        Path::new("/etc/chromium/policies/managed"),
    ] {
        let entries = match std::fs::read_dir(dir) {
            Ok(it) => it,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(PolicyPrecheckError::InspectionFailed {
                    source: dir.display().to_string(),
                    reason: e.kind().to_string(),
                });
            }
        };
        for entry in entries {
            let entry = entry.map_err(|e| PolicyPrecheckError::InspectionFailed {
                source: dir.display().to_string(),
                reason: e.kind().to_string(),
            })?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let source = path.display().to_string();
            let raw = std::fs::read_to_string(&path).map_err(|e| {
                PolicyPrecheckError::InspectionFailed {
                    source: source.clone(),
                    reason: e.kind().to_string(),
                }
            })?;
            inspect_managed_json_policy(&source, &raw)?;
        }
    }
    Ok(())
}
