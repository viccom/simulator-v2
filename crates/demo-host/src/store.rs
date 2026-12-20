use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub(crate) struct VersionDoc {
    pub seq: u64,
    pub ts: i64,
    pub author: String,
    pub doc: Value,
}

#[derive(Debug, Clone)]
pub(crate) struct Resource {
    pub doc: Value,
    pub version: u64,
    pub versions: Vec<VersionDoc>,
}

#[derive(Debug, Default)]
pub(crate) struct ResourceFamily {
    items: BTreeMap<String, Resource>,
}

#[derive(Debug, Default)]
pub(crate) struct DemoStore {
    pub screens: ResourceFamily,
    pub scenes: ResourceFamily,
    pub symbols: ResourceFamily,
}

#[derive(Debug)]
pub(crate) enum StoreError {
    NotFound,
    Conflict { current: u64, message: String },
}

impl ResourceFamily {
    pub fn ids(&self) -> Vec<String> {
        self.items.keys().cloned().collect()
    }

    pub fn get(&self, id: &str) -> Option<&Resource> {
        self.items.get(id)
    }

    pub fn put(
        &mut self,
        id: &str,
        doc: Value,
        if_version: Option<u64>,
    ) -> Result<u64, StoreError> {
        let existing = self.items.get(id);
        if let Some(expected) = if_version {
            let current = existing.map(|resource| resource.version).unwrap_or(0);
            if current != expected {
                return Err(StoreError::Conflict {
                    current,
                    message: format!("version conflict (current {current})"),
                });
            }
        }
        if let Some(resource) = existing {
            if resource.doc == doc {
                return Ok(resource.version);
            }
        }
        let seq = existing.map(|resource| resource.version + 1).unwrap_or(1);
        let version = VersionDoc {
            seq,
            ts: now_sec(),
            author: "demo-user".to_string(),
            doc: doc.clone(),
        };
        let resource = match self.items.get_mut(id) {
            Some(resource) => {
                resource.doc = doc;
                resource.version = seq;
                resource.versions.push(version);
                resource
            }
            None => self
                .items
                .entry(id.to_string())
                .or_insert_with(|| Resource {
                    doc,
                    version: seq,
                    versions: vec![version],
                }),
        };
        Ok(resource.version)
    }

    pub fn delete(&mut self, id: &str) -> Result<(), StoreError> {
        if self.items.remove(id).is_some() {
            Ok(())
        } else {
            Err(StoreError::NotFound)
        }
    }

    pub fn versions(&self, id: &str) -> Result<Vec<Value>, StoreError> {
        let resource = self.get(id).ok_or(StoreError::NotFound)?;
        let mut rows = resource
            .versions
            .iter()
            .map(|version| version_meta(&version.doc, version))
            .collect::<Vec<_>>();
        rows.sort_by(|a, b| {
            b["seq"]
                .as_u64()
                .unwrap_or(0)
                .cmp(&a["seq"].as_u64().unwrap_or(0))
        });
        Ok(rows)
    }

    pub fn version_doc(&self, id: &str, seq: u64) -> Result<Value, StoreError> {
        let resource = self.get(id).ok_or(StoreError::NotFound)?;
        let version = resource
            .versions
            .iter()
            .find(|version| version.seq == seq)
            .ok_or(StoreError::NotFound)?;
        Ok(json!({
            "id": id,
            "seq": version.seq,
            "ts": version.ts,
            "author": version.author,
            "doc": version.doc,
        }))
    }

    pub fn rollback(
        &mut self,
        id: &str,
        to_version: u64,
        if_version: Option<u64>,
    ) -> Result<u64, StoreError> {
        let target = self
            .get(id)
            .ok_or(StoreError::NotFound)?
            .versions
            .iter()
            .find(|version| version.seq == to_version)
            .map(|version| version.doc.clone())
            .ok_or(StoreError::NotFound)?;
        let current = self.get(id).map(|resource| resource.version).unwrap_or(0);
        if let Some(expected) = if_version {
            if expected != current {
                return Err(StoreError::Conflict {
                    current,
                    message: format!("version conflict (current {current})"),
                });
            }
        }
        self.put(id, target, Some(current))
    }

    pub fn seed(&mut self, id: String, doc: Value, version: u64) {
        let version = version.max(1);
        self.items.insert(
            id,
            Resource {
                doc: doc.clone(),
                version,
                versions: vec![VersionDoc {
                    seq: version,
                    ts: now_sec(),
                    author: "seed".to_string(),
                    doc,
                }],
            },
        );
    }
}

impl DemoStore {
    pub fn load(seed_dir: &Path) -> anyhow::Result<Self> {
        let mut store = Self::default();
        for (family, dir_name) in [
            (&mut store.screens, "screens"),
            (&mut store.scenes, "scenes"),
            (&mut store.symbols, "symbols"),
        ] {
            let dir = seed_dir.join(dir_name);
            if !dir.is_dir() {
                continue;
            }
            let mut paths = std::fs::read_dir(&dir)?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                .collect::<Vec<_>>();
            paths.sort();
            for path in paths {
                let raw = std::fs::read_to_string(&path)?;
                let parsed: Value = serde_json::from_str(&raw)
                    .map_err(|error| anyhow::anyhow!("parse {}: {error}", path.display()))?;
                let fallback_id = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("resource")
                    .to_string();
                let (id, doc, version) = if parsed.get("doc").is_some() {
                    (
                        parsed
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or(&fallback_id)
                            .to_string(),
                        parsed.get("doc").cloned().unwrap_or(Value::Null),
                        parsed.get("version").and_then(Value::as_u64).unwrap_or(1),
                    )
                } else {
                    (fallback_id, parsed, 1)
                };
                family.seed(id, doc, version);
            }
        }
        Ok(store)
    }

    pub fn family(&self, plural: &str) -> Option<&ResourceFamily> {
        match plural {
            "screens" => Some(&self.screens),
            "scenes" => Some(&self.scenes),
            "symbols" => Some(&self.symbols),
            _ => None,
        }
    }

    pub fn family_mut(&mut self, plural: &str) -> Option<&mut ResourceFamily> {
        match plural {
            "screens" => Some(&mut self.screens),
            "scenes" => Some(&mut self.scenes),
            "symbols" => Some(&mut self.symbols),
            _ => None,
        }
    }
}

fn now_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn version_meta(doc: &Value, version: &VersionDoc) -> Value {
    let text = serde_json::to_string(doc).unwrap_or_default();
    json!({
        "seq": version.seq,
        "ts": version.ts,
        "author": version.author,
        "size": text.len(),
        "sha": fnv1a(&text),
        "expired": false,
    })
}

fn fnv1a(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_versions_and_rollback_keep_immutable_history() {
        let mut family = ResourceFamily::default();
        assert_eq!(family.put("s", json!({"v": 1}), None).unwrap(), 1);
        assert_eq!(family.put("s", json!({"v": 2}), Some(1)).unwrap(), 2);
        assert_eq!(family.put("s", json!({"v": 2}), Some(2)).unwrap(), 2);
        assert!(matches!(
            family.put("s", json!({"v": 3}), Some(1)),
            Err(StoreError::Conflict { current: 2, .. })
        ));
        assert_eq!(family.rollback("s", 1, Some(2)).unwrap(), 3);
        assert_eq!(family.get("s").unwrap().doc, json!({"v": 1}));
        assert_eq!(family.versions("s").unwrap().len(), 3);
        assert_eq!(family.version_doc("s", 2).unwrap()["doc"], json!({"v": 2}));
    }

    #[test]
    fn seed_loader_accepts_wrapper_and_raw_documents() {
        let dir = std::env::temp_dir().join(format!("demo-host-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("screens")).unwrap();
        std::fs::write(
            dir.join("screens/wrapped.json"),
            r#"{"id":"wrapped","version":1,"doc":{"name":"W"}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("screens/raw.json"), r#"{"name":"R"}"#).unwrap();
        let store = DemoStore::load(&dir).unwrap();
        assert_eq!(store.screens.ids(), vec!["raw", "wrapped"]);
        assert_eq!(store.screens.get("wrapped").unwrap().doc["name"], "W");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
