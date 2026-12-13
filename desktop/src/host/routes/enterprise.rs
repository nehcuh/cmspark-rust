//! The old process held *only* in-memory trust grants for two legacy tools.
//! Neither is available here. Never import grants, mutate browser approvals
//! or promote app-launch permissions in response to a status/revoke frame.
use super::{Result, Store, Value, json};

pub(super) fn request(db: &Store, m: &Value) -> Result<Value> {
    let revoke = match m["type"].as_str() {
        Some("enterprise.session_trust.status") => false,
        Some("enterprise.session_trust.revoke") => true,
        _ => return Err("invalid_enterprise_request".into()),
    };
    if m.as_object().is_none_or(|obj| {
        obj.keys().any(|key| {
            !matches!(key.as_str(), "type" | "id" | "thread_id") && !(revoke && key == "family")
        })
    }) || m.get("id").is_some_and(|id| {
        !id.as_str().is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:".contains(&b))
        })
    }) {
        return Err("invalid_enterprise_request".into());
    }
    let key = match m.get("thread_id") {
        Some(Value::String(public)) if !public.is_empty() => {
            db.host_id(public, false)?;
            Some(format!("thread:{public}"))
        }
        None | Some(Value::Null) if !revoke => None,
        _ => return Err("invalid_thread_id".into()),
    };
    let mut reply = json!({
        "type": "enterprise.session_trust.status", "trust_key":key, "grant":null,
        "available":false, "mode":"manual", "reason":"NO_ENTERPRISE_POLICY",
    });
    if revoke {
        let family = match m.get("family") {
            None => "all",
            Some(Value::String(f)) if matches!(f.as_str(), "all" | "shell" | "netsec") => f,
            _ => return Err("invalid_enterprise_family".into()),
        };
        reply["type"] = json!("enterprise.session_trust.revoked");
        reply["family"] = json!(family);
        reply["revoked"] = json!(false);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_and_revoke_are_manual_only_and_never_change_permissions() {
        let db = Store::memory();
        db.host_create(&json!({"id":"alpha","alias":"Fixture"}))
            .unwrap();
        let before = db.host_config(&json!({"type":"config.get"})).response;
        let status = json!({"type":"enterprise.session_trust.status","thread_id":"alpha"});
        let result = request(&db, &status).unwrap();
        assert_eq!(result["trust_key"], "thread:alpha");
        assert_eq!(result["available"], false);
        assert_eq!(result["mode"], "manual");
        assert_eq!(result.get("grant"), Some(&Value::Null));
        for family in ["shell", "netsec", "all"] {
            let receipt = request(&db, &json!({"type":"enterprise.session_trust.revoke","thread_id":"alpha","family":family})).unwrap();
            assert_eq!(receipt["family"], family);
            assert_eq!(receipt["revoked"], false);
            assert_eq!(receipt["trust_key"], result["trust_key"]);
            assert_eq!(request(&db, &status).unwrap(), result);
        }
        assert_eq!(
            before,
            db.host_config(&json!({"type":"config.get"})).response
        );
    }

    #[test]
    fn forged_grants_invalid_thread_and_unknown_revoke_scope_are_rejected() {
        let db = Store::memory();
        db.host_create(&json!({"id":"alpha","alias":"Fixture"}))
            .unwrap();
        let status = "enterprise.session_trust.status";
        let revoke = "enterprise.session_trust.revoke";
        assert_eq!(
            request(&db, &json!({"type":status}))
                .unwrap()
                .get("trust_key"),
            Some(&Value::Null)
        );
        for request_body in [
            json!({"type":status,"thread_id":"missing"}),
            json!({"type":status,"thread_id":"alpha","family":"shell"}),
            json!({"type":status,"thread_id":"alpha","grant":true}),
            json!({"type":"enterprise.session_trust.grant","thread_id":"alpha"}),
            json!({"type":revoke}),
            json!({"type":revoke,"thread_id":"alpha","family":"browser"}),
            json!({"type":revoke,"thread_id":"alpha","id":"bad\nid"}),
            json!({"type":revoke,"thread_id":"alpha","family":null}),
            json!({"type":revoke,"thread_id":"alpha","trust_key":"thread:beta"}),
        ] {
            assert!(request(&db, &request_body).is_err());
        }
    }
}
