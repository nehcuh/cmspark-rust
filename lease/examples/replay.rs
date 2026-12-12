//! Test-only adapter. Accepts trusted differential fixtures, never WebSocket input.
use cmspark_lease::{Change, Error, Holder, Registry, State};
use serde_json::{Value, json};
use std::io;

fn state(s: State) -> Value {
    let holder = match s.holder {
        Holder::Panel => "panel",
        Holder::Overlay => "overlay",
    };
    json!({"thread_id":s.thread_id,"holder":holder,"rev":s.rev})
}

fn change(result: Result<Change, Error>) -> Value {
    match result {
        Ok(c) => json!({
            "ok":true, "state":state(c.state),
            "released_siblings":c.released.into_iter().map(state).collect::<Vec<_>>()
        }),
        Err(Error::RevisionMismatch(s)) => {
            json!({"ok":false,"state":state(s),"error_code":"LEASE_REV_MISMATCH"})
        }
        Err(e) => panic!("out-of-domain fixture: {e:?}"),
    }
}

fn main() {
    let input: Value = serde_json::from_reader(io::stdin().lock()).unwrap();
    let ids = input["ids"].as_array().unwrap();
    let mut registry = Registry::default();
    let mut out = io::BufWriter::new(io::stdout().lock());
    for op in input["ops"].as_array().unwrap() {
        let id = || op["thread_id"].as_str().unwrap();
        let rev = || op["rev"].as_u64().unwrap();
        let result = match op["kind"].as_str().unwrap() {
            "get" => state(registry.get(id()).unwrap()),
            "claim" => {
                let holder = match op["holder"].as_str().unwrap() {
                    "overlay" => Holder::Overlay,
                    "panel" => Holder::Panel,
                    _ => panic!("bad fixture holder"),
                };
                change(registry.claim(id(), holder, rev()))
            }
            "release" => change(registry.release(id(), rev())),
            "clear" => Value::Array(
                registry
                    .release_all_overlay(op["except"].as_str())
                    .unwrap()
                    .into_iter()
                    .map(state)
                    .collect(),
            ),
            _ => panic!("bad fixture operation"),
        };
        let snapshot: Vec<_> = ids
            .iter()
            .map(|id| state(registry.get(id.as_str().unwrap()).unwrap()))
            .collect();
        serde_json::to_writer(&mut out, &json!([result, snapshot])).unwrap();
        std::io::Write::write_all(&mut out, b"\n").unwrap();
    }
    std::io::Write::flush(&mut out).unwrap();
}
