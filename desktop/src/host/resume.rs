//! Explicit opt-in. Restore exactly the previously approved extension and
//! loopback port. Never fall back to an arbitrary listener or restore tools.
use super::*;
const KEY: &str = "restore_paired_extension";
impl Workspace {
    pub(crate) fn set_host_resume(&mut self, enabled: bool) -> Result<()> {
        let db = self.local.as_ref().ok_or("请使用独立版")?;
        let value = if enabled {
            let service = self.host.server.as_ref().ok_or("请先开启连接")?;
            let extension = db.get("paired_extension")?.ok_or("请重新配对")?;
            if service.extension_id() != Some(extension.as_str()) {
                return Err("请先完成配对".into());
            }
            if !wire::PAIRING_PORTS.contains(&service.port()) {
                return Err("请选择常规连接端口".into());
            }
            format!("{}:{}", extension, service.port())
        } else {
            String::new()
        };
        db.set(KEY, &value)?;
        self.host.resume = enabled;
        self.host.status = if enabled {
            "下次启动将自动连接这个扩展。"
        } else {
            "已取消启动时连接。"
        }
        .into();
        Ok(())
    }
    #[cfg(not(feature = "snapshot"))]
    pub(crate) fn restore_host(&mut self, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        let Ok(Some(value)) = db.get(KEY) else { return };
        if value.is_empty() {
            return;
        }
        // Keep the opt-out visible even if startup is blocked (for example
        // because the previous Companion is already listening on that port).
        self.host.resume = true;
        let port = resume_port(&value, &self.host.extension);
        let Some(port) = port else {
            self.host.status = "连接设置已变化，请手动配对。".into();
            return;
        };
        match self.open_host(port, true, cx) {
            Ok(()) => {
                self.host.status = "已恢复本机连接，等待配对的扩展。".into();
            }
            Err(e) => {
                self.host.status = e.clone();
                self.notice = e;
            }
        }
    }
}
#[cfg(any(not(feature = "snapshot"), test))]
fn resume_port(value: &str, extension: &str) -> Option<u16> {
    let (stored, digits) = value.split_once(':')?;
    let port = digits.parse::<u16>().ok()?;
    (stored == extension
        && port.to_string() == digits
        && stored.len() == 32
        && stored.bytes().all(|b| matches!(b, b'a'..=b'p'))
        && wire::PAIRING_PORTS.contains(&port))
    .then_some(port)
}
#[cfg(test)]
mod tests {
    use super::{resume_port, wire};
    #[test]
    fn changed_extension_ephemeral_port_and_partial_preferences_do_not_reopen() {
        let id = "a".repeat(32);
        for &port in wire::PAIRING_PORTS {
            let value = format!("{id}:{port}");
            assert_eq!(resume_port(&value, &id), Some(port));
            assert_eq!(resume_port(&value, &"b".repeat(32)), None);
        }
        for bad in [
            "",
            &id,
            &format!("{id}:0"),
            &format!("{id}:+{}", wire::PORT),
            &format!("{id}:0{}", wire::PORT),
            &format!("{id}:5555"),
            &format!("{id}:23404"),
            &format!("{}:{}", "z".repeat(32), wire::PORT),
        ] {
            assert!(resume_port(bad, &id).is_none());
        }
    }
}
