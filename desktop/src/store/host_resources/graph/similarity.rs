//! Shared related-document and graph edge scorer. Only the cluster vector
//! includes the first body block. Its terms must never become public labels.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

fn terms(text: &str) -> BTreeMap<String, f64> {
    let mut counts = BTreeMap::new();
    let han = |c: char| ('\u{4e00}'..='\u{9fff}').contains(&c);
    let cjk = |c: char| han(c) || ('\u{3040}'..='\u{30ff}').contains(&c);
    for word in text
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && !cjk(c))
    {
        if word.is_empty() {
            continue;
        }
        if word.contains(cjk) {
            let mut chars = word.chars().peekable();
            while let Some(c) = chars.next() {
                let mut key = c.to_string();
                if han(c)
                    && let Some(next) = chars.peek().filter(|v| han(**v))
                {
                    key.push(*next);
                }
                *counts.entry(key).or_default() += 1.;
            }
        } else if !matches!(
            word,
            "a" | "an"
                | "and"
                | "are"
                | "as"
                | "at"
                | "be"
                | "by"
                | "for"
                | "from"
                | "has"
                | "he"
                | "in"
                | "is"
                | "it"
                | "its"
                | "of"
                | "on"
                | "that"
                | "the"
                | "to"
                | "was"
                | "will"
                | "with"
                | "this"
                | "but"
                | "they"
                | "have"
                | "use"
                | "can"
                | "get"
                | "make"
                | "go"
                | "do"
        ) {
            *counts.entry(word.to_owned()).or_default() += 1.;
        }
    }
    counts
}
struct Vector {
    tags: BTreeSet<String>,
    tf: BTreeMap<String, f64>,
    norm: f64,
}
impl Vector {
    fn from(doc: &Value, body: &str) -> Self {
        let tags = doc["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_lowercase)
            .collect::<BTreeSet<_>>();
        let tf = terms(&format!(
            "{} {} {} {}",
            doc["title"].as_str().unwrap_or(""),
            doc["description"].as_str().unwrap_or(""),
            tags.iter().cloned().collect::<Vec<_>>().join(" "),
            body
        ));
        let norm = tf.values().map(|x| x * x).sum::<f64>().sqrt();
        Self { tags, tf, norm }
    }
    fn cosine(&self, other: &Self) -> f64 {
        if other.tf.len() < self.tf.len() {
            return other.cosine(self);
        }
        if self.tf.is_empty() {
            return 0.;
        }
        let dot = self
            .tf
            .iter()
            .filter_map(|(k, v)| other.tf.get(k).map(|b| v * b))
            .sum::<f64>();
        (dot / (self.norm * other.norm)).min(1.)
    }
    fn score(&self, other: &Self) -> f64 {
        let shared = self.tags.intersection(&other.tags).count();
        let cos = self.cosine(other);
        3. * shared as f64 / (self.tags.len() + other.tags.len() - shared).max(1) as f64
            + if cos >= 0.08 { cos * 1.5 } else { 0. }
    }
}
pub(in crate::store::host_resources) fn related(seed: &Value, docs: &[Value]) -> Vec<Value> {
    let v = Vector::from(seed, "");
    let mut hits = docs
        .iter()
        .filter(|d| d["id"] != seed["id"])
        .filter_map(|d| {
            let other = Vector::from(d, "");
            let score = v.score(&other);
            if score <= 0. {
                return None;
            }
            let shared = v.tags.intersection(&other.tags).take(8).collect::<Vec<_>>();
            Some((
                score,
                json!({"id":d["id"],"title":d["title"],"score":score,"shared_tags":shared}),
            ))
        })
        .collect::<Vec<_>>();
    hits.sort_by(|(a, x), (b, y)| b.total_cmp(a).then_with(|| id(x).cmp(id(y))));
    hits.into_iter().take(3).map(|(_, d)| d).collect()
}
pub(super) fn edges(docs: &[Value]) -> Vec<Value> {
    let vecs = docs.iter().map(|d| Vector::from(d, "")).collect::<Vec<_>>();
    let mut neighbors = vec![Vec::new(); docs.len()];
    for (i, v) in vecs.iter().enumerate() {
        for (j, w) in vecs.iter().enumerate().skip(i + 1) {
            let score = v.score(w);
            if score > 0. {
                neighbors[i].push((j, score));
                neighbors[j].push((i, score));
            }
        }
    }
    let mut edges = BTreeMap::new();
    for (i, list) in neighbors.iter_mut().enumerate() {
        list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for &(j, score) in list.iter().take(5) {
            edges.insert((i.min(j), i.max(j)), score);
        }
    }
    edges
        .into_iter()
        .map(|((a, b), score)| json!({"a":docs[a]["id"],"b":docs[b]["id"],"score":score}))
        .collect()
}

fn cluster_label(group: &[usize], docs: &[Value]) -> String {
    let mut scores = BTreeMap::<String, f64>::new();
    for i in group {
        let d = &docs[*i];
        for (t, n) in terms(d["title"].as_str().unwrap_or_default()) {
            if t.chars().count() > 1 {
                *scores.entry(t).or_default() += n;
            }
        }
        for tag in d["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            *scores.entry(tag.to_lowercase()).or_default() += 1.;
        }
    }
    scores
        .into_iter()
        .filter(|(k, _)| valid_label(k, 20))
        .min_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)))
        .map_or_else(|| "相关资料".to_owned(), |e| e.0)
}

// Average-link. Store pair sums so merging two groups takes O(n). Iteration
// order is stable by the smallest document id in each surviving group.
pub(super) fn clusters(db: &Store, docs: &[Value]) -> Result<Vec<Group>> {
    let n = docs.len();
    let mut q = db
        .db
        .prepare("SELECT substr(body,1,512) FROM panel_documents WHERE skill=0 AND id=?")
        .map_err(db_error)?;
    let vectors = docs
        .iter()
        .map(|d| {
            let body: String = q.query_row([id(d)], |r| r.get(0)).map_err(db_error)?;
            Ok(Vector::from(d, &body))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut pairs = vec![vec![0.; n]; n];
    for (i, v) in vectors.iter().enumerate() {
        for (j, w) in vectors.iter().enumerate().skip(i + 1) {
            pairs[i][j] = v.cosine(w);
            pairs[j][i] = pairs[i][j];
        }
    }
    let mut groups = (0..n).map(|i| vec![i]).collect::<Vec<_>>();
    loop {
        let mut best = None;
        for (i, g) in groups.iter().enumerate().filter(|(_, g)| !g.is_empty()) {
            for (j, h) in groups
                .iter()
                .enumerate()
                .skip(i + 1)
                .filter(|(_, h)| !h.is_empty())
            {
                let s = pairs[i][j] / (g.len() * h.len()) as f64;
                if s >= 0.25 && best.is_none_or(|(_, _, prev)| s > prev) {
                    best = Some((i, j, s));
                }
            }
        }
        let Some((a, b, _)) = best else { break };
        let other = std::mem::take(&mut groups[b]);
        groups[a].extend(other);
        for i in 0..n {
            pairs[a][i] += pairs[b][i];
            pairs[i][a] = pairs[a][i];
        }
    }
    Ok(groups
        .into_iter()
        .filter(|g| g.len() >= 3)
        .map(|mut g| {
            g.sort_unstable();
            Group {
                ids: g.iter().map(|i| id(&docs[*i]).to_owned()).collect(),
                name: cluster_label(&g, docs),
                summary: None,
            }
        })
        .collect())
}
