//! Local, saved selections only. Do not load config.yaml, subscription links,
//! controller credentials or the list of remote servers.
use rusqlite::{Connection, OpenFlags};
use serde_core::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::Value;
use std::{
    collections::HashSet,
    fmt,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

mod probes;
pub use probes::measure;

#[derive(Clone, PartialEq, Eq)]
pub struct Selection {
    pub id: i64,
    pub profile: String,
    pub group: String,
    pub node: String,
    pub port: Option<u16>,
}
const LIMIT: u64 = 1024 * 1024;

// The Flutter preferences contain nested JSON strings. Only lift the requested
// fields out of each object. Skip unrelated fields while deserializing.
struct Fields(&'static [&'static str]);
impl<'de> Visitor<'de> for Fields {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("settings object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if self.0.contains(&key.as_str()) {
                let value = if key == "patchClashConfig" {
                    map.next_value_seed(Fields(&["mixed-port"]))?
                } else {
                    map.next_value()?
                };
                out.insert(key, value);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(Value::Object(out))
    }
}
impl<'de> serde_core::de::DeserializeSeed<'de> for Fields {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_map(self)
    }
}
fn fields(input: &[u8], keys: &'static [&'static str]) -> Option<Value> {
    let mut de =
        serde_json::Deserializer::from_slice(input.strip_prefix(&[239, 187, 191]).unwrap_or(input));
    let v = de.deserialize_map(Fields(keys)).ok()?;
    de.end().ok()?;
    Some(v)
}
fn preferences(raw: &[u8]) -> Option<(i64, Option<u16>, Value)> {
    let outer = fields(raw, &["flutter.config"])?;
    let cfg = fields(
        outer["flutter.config"].as_str()?.as_bytes(),
        &["currentProfileId", "selectedMap", "patchClashConfig"],
    )?;
    let id = &cfg["currentProfileId"];
    let id = id.as_i64().or_else(|| id.as_str()?.parse().ok())?;
    let port = cfg["patchClashConfig"]["mixed-port"]
        .as_u64()
        .and_then(|v| u16::try_from(v).ok())
        .filter(|p| *p > 0);
    Some((id, port, cfg["selectedMap"].clone()))
}
fn safe(s: &str) -> Option<&str> {
    let s = s.trim();
    (!s.is_empty()
        && s.len() <= 512
        && !s.contains("://")
        && !s.contains('@')
        && !s.chars().any(char::is_control))
    .then_some(s)
}
fn resolve(group: &str, saved: &Value, current: &Value) -> Option<String> {
    let mut seen = HashSet::new();
    let mut name = group;
    for _ in 0..16 {
        if !seen.insert(name) {
            return None;
        }
        match current.get(name).or_else(|| saved.get(name)) {
            Some(v) => name = safe(v.as_str()?)?,
            None => return (name != group).then(|| name.to_string()),
        }
    }
    None
}
fn load(root: &Path) -> Option<Selection> {
    let prefs = root.join("shared_preferences.json");
    let mut raw = Vec::new();
    std::fs::File::open(prefs)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > LIMIT {
        return None;
    }
    let (id, port, current) = preferences(&raw)?;
    let path = root.join("database.sqlite");
    // A live WAL database needs both existing sidecars. Never make missing ones.
    if root.join("database.sqlite-wal").exists() && !root.join("database.sqlite-shm").exists() {
        return None;
    }
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    db.busy_timeout(Duration::from_millis(80)).ok()?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .ok()?;
    let (label, group, map): (Option<String>, Option<String>, Option<String>) = db.query_row(
        "SELECT substr(label,1,1024), substr(current_group_name,1,1024), CASE WHEN length(selected_map)<=1048576 THEN selected_map END
         FROM profiles WHERE id=?1", [id], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).ok()?;
    let saved: Value = map
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let group = group.as_deref().and_then(safe).or_else(|| {
        let mut keys = saved
            .as_object()
            .into_iter()
            .chain(current.as_object())
            .flat_map(|m| m.keys());
        let first = keys.next()?;
        keys.all(|k| k == first).then(|| safe(first)).flatten()
    });
    Some(Selection {
        id,
        port,
        profile: label
            .as_deref()
            .and_then(safe)
            .unwrap_or("未命名订阅")
            .into(),
        group: group.unwrap_or("分组未知").into(),
        node: group
            .and_then(|name| resolve(name, &saved, &current))
            .unwrap_or_else(|| "节点未知".into()),
    })
}
pub fn selection() -> Option<Selection> {
    let dir = std::env::var_os("FLCLASH_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("com.follow/clash"))
        })?;
    if !dir.is_absolute() || dir.to_string_lossy().starts_with(r"\\") {
        return None;
    }
    load(&dir)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn prefs(id: Value, port: u32) -> Vec<u8> {
        serde_json::to_vec(&json!({"flutter.config":json!({"currentProfileId":id,"patchClashConfig":{"mixed-port":port,"ignored":"unused"},"selectedMap":{"出口":"自动"}}).to_string()})).unwrap()
    }
    #[test]
    fn handles_big_ids_and_invalid_ports() {
        let id = 9007199254740993i64;
        let (found, port, _) = preferences(&prefs(json!(id), 65536)).unwrap();
        assert_eq!(found, id);
        assert_eq!(port, None);
        assert!(preferences(b"{}").is_none());
        assert_eq!(preferences(&prefs(json!("134"), 0)).unwrap().1, None);
    }
    #[test]
    fn no_unsafe_or_ambiguous_guess() {
        let m = json!({"出口":"直连","自动":"出口"});
        assert_eq!(resolve("出口", &m, &json!({"出口":"自动"})), None);
        assert!(resolve("出口", &m, &json!({"出口":"https://example.invalid"})).is_none());
        assert!(resolve("未知", &m, &Value::Null).is_none());
        assert_eq!(resolve("自动", &m, &Value::Null).as_deref(), Some("直连"));
    }
    #[test]
    fn only_selected_profile_and_no_writes() {
        let root = std::env::temp_dir().join(format!(
            "shanhe-selection-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let p = root.join("shared_preferences.json");
        let path = root.join("database.sqlite");
        std::fs::write(&p, prefs(json!(2), 7890)).unwrap();
        assert!(load(&root).is_none() && !path.exists());
        let db = Connection::open(&path).unwrap();
        db.execute_batch(r#"CREATE TABLE profiles(id INTEGER PRIMARY KEY,label TEXT,current_group_name TEXT,selected_map TEXT);
        INSERT INTO profiles VALUES(1,'错误','其他','{}'),(2,'虚构订阅','出口','{"出口":"错误","自动":"示例节点"}');"#).unwrap();
        drop(db);
        let before = std::fs::read(&path).unwrap();
        let s = load(&root).unwrap();
        assert_eq!(
            (
                s.id,
                s.profile.as_str(),
                s.group.as_str(),
                s.node.as_str(),
                s.port
            ),
            (2, "虚构订阅", "出口", "示例节点", Some(7890))
        );
        std::fs::write(&p, prefs(json!(3), 7890)).unwrap();
        assert!(load(&root).is_none());
        assert_eq!(before, std::fs::read(&path).unwrap());
        for f in [p, path] {
            std::fs::remove_file(f).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    #[ignore = "manual metadata check without printing profile details or making requests"]
    fn local_selection() {
        let s = selection().expect("selection unavailable");
        assert!(s.profile != "未命名订阅", "subscription label missing");
        assert!(s.port.is_some(), "mixed port missing");
        assert!(s.group != "分组未知", "saved group missing");
        assert!(s.node != "节点未知", "saved selection missing");
    }
}
