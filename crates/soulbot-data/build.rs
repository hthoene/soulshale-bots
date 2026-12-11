//! Reads recipes, tags, loot tables and dimension types from the Vanilla server jar that
//! `soulshale-data` is pinned to, and writes them as one minified JSON document into `OUT_DIR`.
//!
//! The jar is taken from `SOULBOT_SERVER_JAR`, else from the cache
//! (`$SOULBOT_CACHE_DIR`, else `$XDG_CACHE_HOME/soulshale-bots`, else `~/.cache/soulshale-bots`),
//! else downloaded from Mojang (with `curl`) and checked against the pinned SHA-1. Nothing of
//! Mojang's data is committed to the repository.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Map, Value};
use sha1::{Digest, Sha1};

/// Folders of `data/minecraft/` that are kept, with the key they get in the document.
/// The English language table: chat and titles arrive as translation keys.
const LANG: &str = "assets/minecraft/lang/en_us.json";

const KEEP: &[(&str, &str)] = &[
    ("recipe/", "recipe"),
    ("tags/block/", "block_tags"),
    ("tags/item/", "item_tags"),
    ("tags/entity_type/", "entity_tags"),
    ("loot_table/blocks/", "block_loot"),
    ("loot_table/entities/", "entity_loot"),
    ("dimension_type/", "dimension_type"),
];

type Result<T> = std::result::Result<T, String>;

fn main() {
    if let Err(e) = run() {
        println!("cargo::error=soulbot-data: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    println!("cargo::rerun-if-env-changed=SOULBOT_SERVER_JAR");
    println!("cargo::rerun-if-env-changed=SOULBOT_CACHE_DIR");
    let data_dir = std::env::var("DEP_SOULSHALE_DATA_DIR")
        .map_err(|_| "DEP_SOULSHALE_DATA_DIR is not set (soulshale-data)".to_owned())?;
    let version = std::fs::read_to_string(Path::new(&data_dir).join("version.toml"))
        .map_err(|e| format!("version.toml: {e}"))?;
    let url = toml_str(&version, "server_jar_url")?;
    let sha1 = toml_str(&version, "server_jar_sha1")?;
    let jar = locate_jar(&url, &sha1)?;
    let bytes = std::fs::read(&jar).map_err(|e| format!("{}: {e}", jar.display()))?;
    if hex_sha1(&bytes) != sha1 {
        return Err(format!(
            "{}: SHA-1 differs from the pin {sha1}",
            jar.display()
        ));
    }
    let inner = bundled_server(&bytes)?;
    let doc = collect(&inner)?;
    let out = PathBuf::from(std::env::var("OUT_DIR").map_err(|_| "OUT_DIR is not set")?);
    let text = serde_json::to_string(&doc).map_err(|e| e.to_string())?;
    std::fs::write(out.join("vanilla.json"), text).map_err(|e| format!("vanilla.json: {e}"))?;
    Ok(())
}

/// `key = "value"` of a flat TOML file.
fn toml_str(text: &str, key: &str) -> Result<String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == key)
        .map(|(_, v)| v.trim().trim_matches('"').to_owned())
        .ok_or_else(|| format!("version.toml: `{key}` is missing"))
}

fn hex_sha1(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha1::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        })
}

fn cache_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("SOULBOT_CACHE_DIR") {
        return Some(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME") {
        return Some(PathBuf::from(dir).join("soulshale-bots"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/soulshale-bots"))
}

fn locate_jar(url: &str, sha1: &str) -> Result<PathBuf> {
    if let Some(jar) = std::env::var_os("SOULBOT_SERVER_JAR") {
        return Ok(PathBuf::from(jar));
    }
    let dir = cache_dir().ok_or("no cache directory (set SOULBOT_CACHE_DIR)")?;
    let jar = dir.join(format!("server-{sha1}.jar"));
    if jar.exists() {
        return Ok(jar);
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let part = dir.join(format!("server-{sha1}.jar.part"));
    let status = Command::new("curl")
        .args(["-fsSL", "--retry", "3", "-o"])
        .arg(&part)
        .arg(url)
        .status()
        .map_err(|e| format!("curl (to download {url}): {e}"))?;
    if !status.success() {
        return Err(format!("downloading {url} failed"));
    }
    std::fs::rename(&part, &jar).map_err(|e| format!("{}: {e}", jar.display()))?;
    Ok(jar)
}

/// The server jar inside the bundler jar (`META-INF/versions/<id>/server-<id>.jar`), or the jar
/// itself when it is not a bundler.
fn bundled_server(outer: &[u8]) -> Result<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(outer)).map_err(|e| e.to_string())?;
    let name = zip
        .file_names()
        .filter_map(std::result::Result::ok)
        .find(|n| n.starts_with("META-INF/versions/") && n.ends_with(".jar"))
        .map(std::borrow::Cow::into_owned);
    let Some(name) = name else {
        return Ok(outer.to_vec());
    };
    let mut entry = zip.by_name(&name).map_err(|e| e.to_string())?;
    let mut inner = Vec::new();
    entry.read_to_end(&mut inner).map_err(|e| e.to_string())?;
    Ok(inner)
}

fn collect(jar: &[u8]) -> Result<Value> {
    let mut zip = zip::ZipArchive::new(Cursor::new(jar)).map_err(|e| e.to_string())?;
    let mut doc = Map::new();
    for (_, key) in KEEP {
        doc.insert((*key).to_owned(), Value::Object(Map::new()));
    }
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        if name == LANG {
            let mut text = String::new();
            entry
                .read_to_string(&mut text)
                .map_err(|e| format!("{name}: {e}"))?;
            let value: Value = serde_json::from_str(&text).map_err(|e| format!("{name}: {e}"))?;
            doc.insert("lang".to_owned(), value);
            continue;
        }
        let Some(rest) = name.strip_prefix("data/minecraft/") else {
            continue;
        };
        let Some(stem) = rest.strip_suffix(".json") else {
            continue;
        };
        let Some((prefix, key)) = KEEP.iter().find(|(p, _)| stem.starts_with(p)) else {
            continue;
        };
        let mut text = String::new();
        entry
            .read_to_string(&mut text)
            .map_err(|e| format!("{name}: {e}"))?;
        let value: Value = serde_json::from_str(&text).map_err(|e| format!("{name}: {e}"))?;
        let id = format!("minecraft:{}", &stem[prefix.len()..]);
        if let Some(Value::Object(map)) = doc.get_mut(*key) {
            map.insert(id, value);
        }
    }
    Ok(Value::Object(doc))
}
