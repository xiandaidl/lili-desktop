use super::*;
use std::{
    fs,
    io::{BufRead, BufReader, Seek, SeekFrom},
    sync::Mutex,
};
const PREF: &str = "codex-activity-v1.txt";
const ERR: &str = "工作记录不完整，请稍后重试或使用索引。";
pub(crate) fn enabled(root: &Path) -> bool {
    matches!(fs::read_to_string(root.join(PREF)).as_deref(), Ok("on"))
}
pub(crate) fn set_enabled(root: &Path, on: bool) -> Result<()> {
    crate::settings::replace(root, PREF, if on { "on" } else { "off" })
        .map_err(|_| "无法保存工作识别设置")?;
    clear();
    Ok(())
}
pub(super) fn clear() {
    if let Ok(mut cache) = CACHE.lock() {
        cache.clear();
    }
}
#[derive(Default)]
struct Log {
    pos: u64,
    turn: String,
    modified: Option<std::time::SystemTime>,
    items: BTreeMap<(i64, String, &'static str), (i64, String)>,
}
static CACHE: Mutex<BTreeMap<String, Log>> = Mutex::new(BTreeMap::new());
fn clean(s: &str) -> String {
    if s.len() > 1500
        || s.contains(['<', '>', '/', '\\', '@', '=', '{', '}', '\u{60}'])
        || s.chars().filter(|c| c.is_numeric()).count() >= 7
        || s.split_whitespace()
            .any(|p| p.chars().filter(|c| c.is_ascii_alphanumeric()).count() > 20)
        || [
            "认证",
            "凭据",
            "微信",
            "登录",
            "口令",
            "身份证",
            "验证码",
            "地址",
            "手机号",
            "key",
            "auth",
            "api",
            "cookie",
            "pass",
            "pin",
            "account",
            "private",
        ]
        .iter()
        .any(|k| s.to_lowercase().contains(k))
    {
        return "内容已省略".into();
    }
    let s = clean_name(s);
    if s == "Codex 会话" {
        "内容已省略".into()
    } else {
        s.chars().take(58).collect()
    }
}
impl Log {
    fn event(&mut self, line: &[u8]) {
        // Only named user-facing events. No command results, hidden reasoning or attachments.
        let head = String::from_utf8_lossy(&line[..line.len().min(190)]);
        let Some((_, tail)) = head.split_once(r#""type":"event_msg","payload":{"type":""#) else {
            return;
        };
        let Some((event, _)) = tail.split_once('"') else {
            return;
        };
        if !matches!(
            event,
            "task_started" | "task_complete" | "turn_aborted" | "user_message" | "patch_apply_end"
        ) {
            return;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
            return;
        };
        let p = &value["payload"];
        if value["type"] != "event_msg" || p["type"] != event {
            return;
        }
        let Some(ts) = value["timestamp"]
            .as_str()
            .and_then(crate::passive::utc_seconds)
        else {
            return;
        };
        let turn = p["turn_id"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 80);
        if event == "task_started" {
            self.turn = turn
                .map(str::to_owned)
                .unwrap_or_else(|| self.pos.to_string());
            return;
        }
        let mut id = turn.unwrap_or(&self.turn).to_owned();
        if id.is_empty() {
            id = self.pos.to_string()
        }
        let (kind, text) = match event {
            "user_message" => {
                let Some(s) = p["message"].as_str().map(str::trim) else {
                    return;
                };
                if s.is_empty() || s.starts_with('<') || s.starts_with("# Files") {
                    return;
                }
                id.push_str(&format!(":{}", self.pos));
                if [
                    "同意",
                    "同意了",
                    "确认",
                    "确认了",
                    "全部同意",
                    "可以执行",
                    "按这个方案执行",
                    "就这么定",
                ]
                .contains(&s.trim_matches(['。', '！', '!']))
                {
                    ("确认决定", format!("用户确认 · {}", clean(s)))
                } else {
                    ("提出需求", clean(s))
                }
            }
            "patch_apply_end" if p["success"] == true => {
                ("已执行", "本轮文件修改已应用，完成情况待核".into())
            }
            "turn_aborted" => {
                self.turn.clear();
                ("结果待核", "本轮已中断".into())
            }
            "task_complete" => {
                self.turn.clear();
                let Some(s) = p["last_agent_message"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return;
                };
                let first = s.lines().next().unwrap_or_default();
                let positive = ["测试通过", "验证通过", "验收通过", "回归通过"]
                    .iter()
                    .any(|p| first.contains(p));
                let mixed = [
                    "失败", "待", "不", "未", "尚", "无法", "没有", "如果", "预计", "需要", "计划",
                    "将", "？", "?", "部分", "跳过", "希望",
                ]
                .iter()
                .any(|p| s.contains(p));
                let safe = clean(first);
                if positive && !mixed && safe != "内容已省略" {
                    ("验证通过", format!("Codex 自报 · {safe}"))
                } else {
                    ("结果待核", format!("Codex 回报 · {safe}"))
                }
            }
            _ => return,
        };
        self.items
            .insert(((ts + 28800).div_euclid(86400), id, kind), (ts, text));
    }
    fn refresh(&mut self, path: &Path) -> std::io::Result<()> {
        let f = fs::File::open(path)?;
        let meta = f.metadata()?;
        let modified = meta.modified().ok();
        if self.pos > meta.len() || (self.pos == meta.len() && modified != self.modified) {
            *self = Self::default();
        }
        if self.pos == meta.len() {
            return Ok(());
        }
        let mut file = BufReader::with_capacity(65536, f);
        file.seek(SeekFrom::Start(self.pos))?;
        let mut line = Vec::new();
        let mut pos = self.pos;
        while pos < meta.len() {
            let buf = file.fill_buf()?;
            if buf.is_empty() {
                break;
            }
            let n = buf
                .iter()
                .position(|b| *b == b'\n')
                .map_or(buf.len(), |i| i + 1);
            let end = buf[n - 1] == b'\n';
            if line.len() <= 65536 {
                line.extend_from_slice(&buf[..n]);
            }
            file.consume(n);
            pos += n as u64;
            if end {
                if line.len() <= 65536 {
                    self.event(&line);
                }
                self.pos = pos;
                line.clear();
            }
        }
        self.modified = modified;
        Ok(())
    }
}

pub(super) fn read(
    db: &Connection,
    scope: &Scope,
    range: Option<(&str, &str)>,
    limit: usize,
) -> Result<Vec<Entry>> {
    let base = crate::activity::Watch::root()
        .map_err(|_| ERR)?
        .canonicalize()
        .map_err(|_| ERR)?;
    let mut st=db.prepare(&format!("SELECT id,cwd,coalesce(name,''),rollout_path,datetime(updated_at,'unixepoch','+8 hours') FROM threads WHERE {ELIGIBLE} AND updated_at>=unixepoch(?1,'-8 hours') AND created_at<unixepoch(?2,'+1 day','-8 hours') ORDER BY updated_at DESC,id DESC")).map_err(|_|ERR)?;
    let bounds = range.unwrap_or(("1970-01-01", "9998-12-31"));
    let mut list = Vec::new();
    let mut rows = st.query([bounds.0, bounds.1]).map_err(|_| ERR)?;
    while let Some(r) = rows.next().map_err(|_| ERR)? {
        let get = |i: usize| r.get::<_, String>(i).map_err(|_| ERR);
        let cwd = get(1)?;
        if scope.excludes(&cwd) {
            continue;
        }
        list.push((
            get(0)?,
            project(&cwd).replace('·', " "),
            clean_name(&get(2)?),
            get(3)?,
            get(4)?,
        ));
        if list.len() >= limit {
            break;
        }
        if list.len() > 2000 {
            return Err("请缩短工作记录日期".into());
        }
    }
    drop(rows);
    let mut cache = CACHE.lock().map_err(|_| ERR)?;
    let mut out = vec![];
    let mut clock = db
        .prepare("SELECT datetime(?1,'unixepoch','+8 hours')")
        .map_err(|_| ERR)?;
    for (id, project, title, file, at) in list {
        let path = PathBuf::from(file).canonicalize().map_err(|_| ERR)?;
        if !path.strip_prefix(&base).is_ok_and(crate::activity::allowed)
            || !path
                .file_name()
                .is_some_and(|s| s.to_string_lossy().ends_with(&format!("-{id}.jsonl")))
        {
            return Err(ERR.into());
        }
        let log = cache.entry(id.clone()).or_default();
        log.refresh(&path).map_err(|_| ERR)?;
        if log.items.is_empty() {
            if in_range(&at, bounds) {
                out.push(Entry {
                    id: format!("codex:{id}"),
                    project,
                    title,
                    at,
                    kind: "会话活动".into(),
                    text: "无可用工作事件，未判定完成".into(),
                });
            }
            continue;
        }
        for ((day, turn, kind), (ts, text)) in &log.items {
            let at: String = clock.query_row([ts], |r| r.get(0)).map_err(|_| ERR)?;
            if !in_range(&at, bounds) {
                continue;
            }
            out.push(Entry {
                id: format!("codex:{id}:{day}:{turn}:{kind}"),
                project: project.clone(),
                title: title.clone(),
                at,
                kind: kind.to_string(),
                text: text.clone(),
            });
        }
        if out.len() >= limit && limit > 0 && range.is_none() {
            out.sort_by(|a, b| b.at.cmp(&a.at));
            if out[limit - 1].at >= at {
                break;
            }
        }
    }
    if cache.len() > 600 {
        cache.clear()
    }
    out.sort_by(|a, b| b.at.cmp(&a.at).then(a.id.cmp(&b.id)));
    out.truncate(limit);
    Ok(out)
}
fn in_range(at: &str, (a, b): (&str, &str)) -> bool {
    at.get(..10).is_some_and(|s| s >= a && s <= b)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn push(l: &mut Log, raw: &str) {
        l.event(format!(r#"{{"timestamp":"2026-12-24T16:07:01.000Z","ordinal":1,"type":"event_msg","payload":{raw}}}"#).as_bytes());
        l.pos += 100;
    }
    #[test]
    fn evidence_is_not_completion() {
        let mut l = Log::default();
        for s in [
            r#"{"type":"task_started","turn_id":"t"}"#,
            r#"{"type":"user_message","message":"请整理工作计划"}"#,
            r#"{"type":"user_message","message":"同意"}"#,
            r#"{"type":"agent_reasoning","text":"隐私"}"#,
            r#"{"type":"exec_command_end","stdout":"隐私"}"#,
            r#"{"type":"patch_apply_end","success":false}"#,
            r#"{"type":"patch_apply_end","success":true}"#,
            r#"{"type":"patch_apply_end","success":true}"#,
            r#"{"type":"task_complete","turn_id":"t","last_agent_message":"部分测试通过，尚未上线"}"#,
        ] {
            push(&mut l, s);
        }
        assert_eq!(l.items.len(), 4);
        assert!(!l.items.values().any(|(_, s)| s.contains("隐私")));
        assert_eq!(l.items.keys().filter(|k| k.2 == "已执行").count(), 1);
        assert!(l.items.keys().any(|k| k.2 == "确认决定"));
        assert!(!l.items.keys().any(|k| k.2 == "验证通过"));
        push(
            &mut l,
            r#"{"type":"task_complete","turn_id":"x","last_agent_message":"课表测试通过"}"#,
        );
        assert!(l.items.keys().any(|k| k.2 == "验证通过"));
        assert_eq!(clean("验证码 3789"), "内容已省略");
        assert_eq!(clean("Token value"), "内容已省略");
    }
    #[test]
    fn append_only_complete_rows() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!(
            "shy-events-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .unwrap();
        write!(f,"{}",r#"{"timestamp":"2026-12-24T16:07:01Z","type":"event_msg","payload":{"type":"user_message","message":"确认"}}"#).unwrap();
        let mut l = Log::default();
        l.refresh(&path).unwrap();
        assert!(l.items.is_empty());
        writeln!(f).unwrap();
        l.refresh(&path).unwrap();
        l.refresh(&path).unwrap();
        assert_eq!(l.items.len(), 1);
        drop(f);
        fs::remove_file(path).unwrap();
    }
}
