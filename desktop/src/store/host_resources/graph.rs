//! The graph is a projection of the panel catalog. Edges, groups and locks
//! share this catalog's transaction. No paths, bodies or tool bindings cross
//! the graph protocol.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
mod organize;
mod similarity;
pub(crate) use organize::GraphReview;
pub(super) use similarity::related;
#[cfg(test)]
mod tests;
const UNGROUPED: &str = "u:ungrouped";
const CHANGED: &str = "知识库已变化，请刷新后重新整理。";
const CAP: usize = 200;
const TF: usize = 20;
fn id(d: &Value) -> &str {
    d["id"].as_str().unwrap_or_default()
}
fn hash(v: &impl Serialize) -> String {
    hex::encode(fingerprint(&serde_json::to_string(v).unwrap_or_default()))
}
pub(super) fn valid_label(s: &str, max: usize) -> bool {
    !s.trim().is_empty()
        && document::label(s, max).is_ok()
        && ![
            "sk-", "api_key", "api-key", "apikey", "password", "bearer ", "secret", "token",
        ]
        .iter()
        .any(|p| s.to_ascii_lowercase().contains(p))
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Group {
    ids: Vec<String>,
    name: String,
    summary: Option<String>,
}
impl Group {
    fn key(&self) -> String {
        format!("l:{}", &hash(&self.ids)[..12])
    }
    fn label(&self, ai: bool, locked: bool) -> Value {
        json!({"name":self.name,"summary":self.summary,"ai":ai,"locked":locked})
    }
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    topology: String,
    edges: Vec<Value>,
    clusters: Vec<Group>,
    organized: Option<String>,
    groups: Vec<Group>,
    relations: Vec<Value>,
    locks: Vec<Group>,
    acked: bool,
    labels: BTreeMap<String, Group>,
}

struct Catalog {
    state: State,
    docs: Vec<Value>,
    over: bool,
    dissolved: bool,
    before: String,
}
impl Catalog {
    fn load(db: &Store) -> Result<Self> {
        let source: Option<String> = db
            .db
            .query_row("SELECT data FROM panel_graph WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_error)?;
        let mut state = match source.as_deref() {
            None => State::default(),
            Some(s) => serde_json::from_str::<State>(s).map_err(|_| INVALID)?,
        };
        let mut docs = db.panel_list(false)?["docs"]
            .take()
            .as_array()
            .ok_or(INVALID)?
            .clone();
        let over = docs.len() > CAP;
        if over {
            docs.sort_by(|x, y| {
                x["title"]
                    .as_str()
                    .cmp(&y["title"].as_str())
                    .then(id(x).cmp(id(y)))
            });
            docs.truncate(CAP);
        }
        docs.sort_by(|a, b| id(a).cmp(id(b)));
        let mut query = db
            .db
            .prepare("SELECT id,hex(fingerprint) FROM panel_documents WHERE skill=0 ORDER BY id")
            .map_err(db_error)?;
        let bodies = query
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(db_error)?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()
            .map_err(db_error)?;
        let signature = hash(&(
            &docs,
            docs.iter().map(|d| bodies.get(id(d))).collect::<Vec<_>>(),
        ));
        if state.topology != signature {
            state.edges = similarity::edges(&docs);
            state.clusters = if docs.len() >= TF {
                similarity::clusters(db, &docs)?
            } else {
                vec![]
            };
            state.labels.clear();
            state.topology = signature;
        }
        let live = docs.iter().map(id).collect::<BTreeSet<_>>();
        let count = state.locks.len();
        for g in &mut state.locks {
            g.ids.retain(|s| live.contains(s.as_str()));
        }
        state.locks.retain(|g| g.ids.len() >= 2);
        let dissolved = count > state.locks.len();
        Ok(Self {
            docs,
            state,
            over,
            dissolved,
            before: source.unwrap_or_default(),
        })
    }
    fn save(&self, db: &Store) -> Result<()> {
        let data = serde_json::to_string(&self.state).map_err(|_| INVALID)?;
        if data != self.before {
            db.db.execute("INSERT INTO panel_graph(singleton,data) VALUES(1,?) ON CONFLICT(singleton) DO UPDATE SET data=excluded.data",[data]).map_err(db_error)?;
        }
        Ok(())
    }
    fn small(&self) -> bool {
        self.docs.len() < TF
    }
    fn action(&mut self, m: &Value) -> Result<()> {
        let lock = m.get("lock_group");
        let unlock = m.get("unlock_group");
        let ack = m["ack_tf_switch"] == true;
        let count = [
            lock.is_some(),
            unlock.is_some(),
            ack,
            m["organize"] == true,
            m["regen_labels"] == true,
        ]
        .into_iter()
        .filter(|x| *x)
        .count();
        if count == 0 {
            return Ok(());
        }
        gesture(m)?;
        if count != 1 {
            return Err(INVALID.into());
        }
        if ack {
            if !self.small() && self.state.organized.is_some() {
                self.state.acked = true;
            }
        } else if let Some(key) = unlock {
            let i = self
                .state
                .locks
                .iter()
                .position(|g| key.as_str() == Some(&g.key()))
                .ok_or(CHANGED)?;
            self.state.locks.remove(i);
        } else if let Some(key) = lock {
            if !self.small() || self.state.organized.as_ref() != Some(&self.state.topology) {
                return Err(CHANGED.into());
            }
            let group = self
                .state
                .groups
                .iter()
                .find(|g| key.as_str() == Some(&g.key()))
                .ok_or(CHANGED)?;
            if self
                .state
                .locks
                .iter()
                .any(|g| g.ids.iter().any(|d| group.ids.contains(d)))
            {
                return Err(CHANGED.into());
            }
            self.state.locks.push(group.clone());
        }
        Ok(())
    }
    fn render(&self, m: &Value, ready: bool) -> Value {
        let s = &self.state;
        let mut labels = BTreeMap::new();
        let mut colors = BTreeMap::new();
        let mut paint = |key: String, g: &Group, ai, locked| {
            for id in &g.ids {
                colors.insert(id.clone(), key.clone());
            }
            labels.insert(key, g.label(ai, locked));
        };
        if self.small() {
            for g in &s.groups {
                paint(g.key(), g, true, false);
            }
        } else {
            for g in &s.clusters {
                let key = format!("c:{}", g.ids[0]);
                let ai = s
                    .labels
                    .get(&key)
                    .filter(|v| m["llm_labels"] == true && v.ids == g.ids);
                paint(key, ai.unwrap_or(g), ai.is_some(), false);
            }
        }
        for g in &s.locks {
            paint(g.key(), g, true, true);
        }
        let mut live = BTreeSet::new();
        let nodes = self
            .docs
            .iter()
            .map(|d| {
                live.insert(id(d));
                let key = colors.get(id(d)).map_or(UNGROUPED, String::as_str);
                json!({"id":d["id"],"title":d["title"],"folder":d["folder"],"group_key":key})
            })
            .collect::<Vec<_>>();
        labels.insert(UNGROUPED.to_owned(), json!({"name":"未分组","ai":false}));
        labels.retain(|key, _| nodes.iter().any(|n| n["group_key"] == *key));
        let status = if self.docs.is_empty() {
            "too_few"
        } else if self.over {
            "over_cap"
        } else {
            "ok"
        };
        let mut frame = json!({"type":"knowledge.graph","status":status,"nodes":nodes,"edges":s.edges,
            "labels":labels,"truncated":self.over,"llm_ready":ready,"organizing":false,"lock_dissolved":self.dissolved});
        if self.small() {
            if let Some(key) = &s.organized {
                frame["organized"] = json!(true);
                frame["stale"] = json!(key != &s.topology);
                frame["relations"] = json!(
                    s.relations
                        .iter()
                        .filter(|r| ["a", "b"]
                            .iter()
                            .all(|k| r[k].as_str().is_some_and(|id| live.contains(id))))
                        .collect::<Vec<_>>()
                );
            }
        } else {
            frame["tf_switch_notice"] = json!(s.organized.is_some() && !s.acked);
        }
        frame
    }
}

impl Store {
    pub(crate) fn knowledge_graph(
        &self,
        m: &Value,
        ready: bool,
    ) -> Result<(Value, Option<GraphReview>)> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let mut graph = Catalog::load(self)?;
        let action = graph.action(m);
        let mut frame = graph.render(m, ready);
        let review = match action.and_then(|_| graph.review(m, ready)) {
            Ok(Some(job)) => {
                frame["organizing"] = json!(true);
                Some(job)
            }
            Ok(None) => None,
            Err(e) => {
                frame["organize_error"] = json!(e);
                None
            }
        };
        graph.save(self)?;
        tx.commit().map_err(db_error)?;
        Ok((frame, review))
    }
}
