//! Explicit, local suggestions. Rank passive metadata with the same scorer as
//! Mini search. Do not load bodies or call a model just to offer candidates.
use super::{Result, Store, Value, db_error, passages};
use ring::digest::{SHA256, digest};

#[derive(PartialEq, Debug)]
pub(crate) struct Candidate {
    pub skill: bool,
    pub id: String,
    pub title: String,
    pub site: bool,
    revision: Vec<u8>,
}

impl Store {
    pub(crate) fn match_context(&self, input: &str, host: Option<&str>) -> Result<Vec<Candidate>> {
        let query = passages::query(input)?;
        let mut stmt = self
            .db
            .prepare("SELECT skill,id,metadata,fingerprint FROM panel_documents ORDER BY skill,id")
            .map_err(db_error)?;
        let mut rows = stmt.query([]).map_err(db_error)?;
        let mut hits = vec![];
        while let Some(row) = rows.next().map_err(db_error)? {
            let raw: String = row.get(2).map_err(db_error)?;
            let meta: Value = serde_json::from_str(&raw).map_err(|_| "无法读取资料索引。")?;
            let skill: bool = row.get(0).map_err(db_error)?;
            let id: String = row.get(1).map_err(db_error)?;
            let site = match meta["site"].as_str() {
                Some(site) if host.is_some_and(|name| name.eq_ignore_ascii_case(site)) => true,
                Some(_) => continue,
                None if meta["type"] == "site_knowledge" => continue,
                None => false,
            };
            let title = meta["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_owned();
            let tags: Vec<_> = meta["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let fields = [
                title.clone(),
                meta["description"].as_str().unwrap_or_default().to_owned(),
                format!(
                    "{} {}",
                    if skill { id.as_str() } else { "" },
                    tags.join(" ")
                ),
            ];
            let mut score = passages::relevance(&fields, &query);
            // A Chinese title/tag may be embedded in a longer unsegmented question.
            if std::iter::once(title.as_str())
                .chain(tags)
                .any(|s| s.chars().count() >= 2 && query.contains(s))
            {
                score += 1.;
            }
            if site {
                score += 1.;
            }
            if score <= 0. {
                continue;
            }
            let mut revision: Vec<u8> = row.get(3).map_err(db_error)?;
            revision.extend_from_slice(digest(&SHA256, raw.as_bytes()).as_ref());
            hits.push((
                score,
                Candidate {
                    skill,
                    id,
                    title,
                    site,
                    revision,
                },
            ));
        }
        hits.sort_by(|(a, _), (b, _)| b.total_cmp(a));
        Ok(hits.into_iter().take(8).map(|(_, v)| v).collect())
    }
}
