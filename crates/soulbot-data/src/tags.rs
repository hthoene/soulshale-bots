//! Tags of one registry, resolved to entry ids (nested tags expanded).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

/// The tags of one registry: tag name (with namespace, without `#`) → sorted entry ids.
#[derive(Debug, Default)]
pub struct TagSet {
    tags: HashMap<String, Vec<u16>>,
}

impl TagSet {
    /// Resolves the tag files of a registry; `id` maps an entry name to its id. Unknown entries
    /// and cycles are skipped.
    pub fn parse(files: &Map<String, Value>, id: impl Fn(&str) -> Option<u16>) -> Self {
        let mut tags = HashMap::new();
        for name in files.keys() {
            let mut out = HashSet::new();
            let mut seen = HashSet::new();
            resolve(files, name, &id, &mut out, &mut seen);
            let mut ids: Vec<u16> = out.into_iter().collect();
            ids.sort_unstable();
            tags.insert(name.clone(), ids);
        }
        Self { tags }
    }

    /// The ids of `tag` (with or without `#`); empty for unknown tags.
    pub fn get(&self, tag: &str) -> &[u16] {
        let tag = crate::qualify(tag);
        self.tags.get(&tag).map_or(&[], Vec::as_slice)
    }

    /// Whether `tag` contains `id`.
    pub fn contains(&self, tag: &str, id: u16) -> bool {
        self.get(tag).binary_search(&id).is_ok()
    }

    /// Tag names.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.tags.keys().map(String::as_str)
    }
}

fn resolve(
    files: &Map<String, Value>,
    name: &str,
    id: &impl Fn(&str) -> Option<u16>,
    out: &mut HashSet<u16>,
    seen: &mut HashSet<String>,
) {
    if !seen.insert(name.to_owned()) {
        return;
    }
    let Some(values) = files
        .get(name)
        .and_then(|t| t.get("values"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for v in values {
        // An entry is a string or `{"id": ..., "required": false}`.
        let Some(entry) = v.as_str().or_else(|| v.get("id").and_then(Value::as_str)) else {
            continue;
        };
        if let Some(tag) = entry.strip_prefix('#') {
            resolve(files, tag, id, out, seen);
        } else if let Some(i) = id(entry) {
            out.insert(i);
        }
    }
}
