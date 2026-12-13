//! Logical paths in the panel catalog, never filesystem paths.
use super::{
    INVALID, LIMIT, Result, Store, Value, db_error, document::label, json, params, required,
};
use std::collections::{HashMap, HashSet};

pub(super) fn path(value: &str) -> Result<()> {
    label(value, 240)?;
    if value.split('/').count() > 3
        || value.split('/').any(|part| {
            part.trim() != part
                || part.is_empty()
                || part.starts_with('.')
                || part.ends_with('.')
                || part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                || part.chars().count() > 80
        })
    {
        return Err("文件夹名称无效，最多支持 3 级。".into());
    }
    Ok(())
}

pub(super) fn bucket(meta: &Value) -> &'static str {
    if meta["type"] == "site_knowledge" {
        "sites"
    } else {
        "global"
    }
}

impl Store {
    pub(super) fn panel_folders(&self) -> Result<Vec<Value>> {
        let mut query = self
            .db
            .prepare("SELECT bucket,path,description FROM panel_folders ORDER BY bucket,path")
            .map_err(db_error)?;
        query.query_map([],|r|{
            let path:String=r.get(1)?;
            Ok(json!({"bucket":r.get::<_,String>(0)?,"path":path,"title":path.rsplit('/').next(),
                "description":r.get::<_,String>(2)?,"stale":false}))
        }).map_err(db_error)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db_error)
    }

    pub(super) fn panel_folder(&self, kind: &str, m: &Value) -> Result<()> {
        if kind == "knowledge.move" {
            let id = required(m, "id")?;
            let folder = m["folder"].as_str().ok_or(INVALID)?;
            if !folder.is_empty() {
                path(folder)?;
            }
            let mut doc = self.document(false, id)?;
            doc.meta["folder"] = json!(folder);
            self.write_document(false, &doc, true)?;
            return self.check_tree();
        }
        let source = required(m, "path")?;
        path(source)?;
        let group = required(m, "bucket")?;
        if !matches!(group, "sites" | "global") {
            return Err(INVALID.into());
        }
        let description = m
            .get("description")
            .map(|s| s.as_str().ok_or(INVALID))
            .transpose()?;
        if let Some(text) = description {
            label(text, 500)?;
        }
        let changed=match kind{
            "knowledge.folder_create"=>self.db.execute(
                "INSERT OR IGNORE INTO panel_folders VALUES(?,?,?)",params![group,source,description.unwrap_or("")]),
            "knowledge.folder_update"=>self.db.execute(
                "UPDATE panel_folders SET description=? WHERE bucket=? AND path=?",params![description.ok_or(INVALID)?,group,source]),
            _=>{
                let deleting=kind=="knowledge.folder_delete";
                let target=if deleting{
                    source.rsplit_once('/').map_or("",|v|v.0)
                }else{
                    let dest=required(m,"new_path")?;
                    path(dest)?;
                    if dest==source || dest.starts_with(&format!("{source}/")){return Err(INVALID.into());}
                    dest
                };
                if !deleting || m["mode"]=="move_to_parent" {
                    self.db.execute("UPDATE panel_documents SET metadata=json_set(metadata,'$.folder',
                        ?1 || substr(json_extract(metadata,'$.folder'),length(?2)+1))
                        WHERE skill=0 AND (json_extract(metadata,'$.type')='site_knowledge')=?3
                        AND (json_extract(metadata,'$.folder')=?2 OR substr(json_extract(metadata,'$.folder'),1,length(?2)+1)=?2||'/')",
                        params![target,source,group=="sites"]).map_err(db_error)?;
                }
                if deleting {
                    self.db.execute("DELETE FROM panel_folders WHERE bucket=? AND path=?",params![group,source])
                } else {
                    self.db.execute("UPDATE panel_folders SET path=?1 || substr(path,length(?2)+1)
                        WHERE bucket=?3 AND (path=?2 OR substr(path,1,length(?2)+1)=?2||'/')",
                        params![target,source,group])
                }
            }
        }.map_err(|_|"文件夹变更失败，请检查同名目录。")?;
        if changed == 0 {
            return Err("文件夹不存在或名称重复。".into());
        }
        self.check_tree()
    }

    // Validate the resulting catalog inside the same transaction. A failed
    // move, a non-empty deletion or a too-deep rename rolls back the whole tree.
    pub(super) fn check_tree(&self) -> Result<()> {
        let list = self.panel_list(false)?;
        let folders = list["folders"].as_array().ok_or(INVALID)?;
        if folders.len() > LIMIT {
            return Err("文件夹过多。".into());
        }
        let mut paths = HashSet::new();
        let mut counts = HashMap::new();
        for item in folders {
            let name = item["path"].as_str().ok_or(INVALID)?;
            path(name)?;
            let group = item["bucket"].as_str().ok_or(INVALID)?;
            paths.insert((group, name));
            if let Some((parent, _)) = name.rsplit_once('/') {
                *counts.entry((group, parent)).or_insert(0) += 1;
            }
        }
        for doc in list["docs"].as_array().ok_or(INVALID)? {
            let folder = doc["folder"].as_str().ok_or(INVALID)?;
            if !folder.is_empty() {
                *counts.entry((bucket(doc), folder)).or_insert(0) += 1;
            }
        }
        for (key, n) in counts {
            if !paths.contains(&key) {
                return Err("目标文件夹不存在，或待删除文件夹仍有内容。".into());
            }
            if n > 50 {
                return Err("单层文件夹最多 50 项。".into());
            }
        }
        Ok(())
    }
}
