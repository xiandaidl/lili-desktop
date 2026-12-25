//! Read-only, on-demand excerpts over the already selected contact and day.
//! No store, model, task or diary access in this module.
use super::{compact, Conversation, Message};

fn minute(time: &str) -> Option<u16> {
    let (h, m) = time.split_once(':')?;
    let h: u16 = h.parse().ok()?;
    let m: u16 = m.parse().ok()?;
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

// Match entire greetings only. In particular, preserve "好的，下午见",
// corrections, negative responses and short replies to actual questions.
fn noise(text: &str) -> bool {
    let text =
        text.trim_matches(|c: char| c.is_whitespace() || "，。？！、～…,.!?~👍🙏😊".contains(c));
    matches!(
        text,
        "" | "你好"
            | "您好"
            | "在吗"
            | "早"
            | "早安"
            | "早上好"
            | "晚上好"
            | "晚安"
            | "再见"
            | "谢谢"
            | "谢谢你"
            | "多谢"
            | "不客气"
            | "辛苦了"
            | "哈哈"
            | "哈哈哈"
            | "嗨"
            | "嗯嗯"
            | "[微笑]"
            | "[握手]"
            | "[表情]"
    ) || text.eq_ignore_ascii_case("hi")
        || text.eq_ignore_ascii_case("hello")
}

#[derive(Clone, Copy, PartialEq)]
enum Hint {
    None,
    Check,
    Change,
}

fn hint(text: &str) -> Hint {
    if [
        "取消",
        "不用",
        "不必",
        "别去",
        "不去了",
        "改到",
        "改成",
        "改期",
        "推迟",
        "延期",
        "已完成",
        "已处理",
        "已解决",
        "算了",
        "暂缓",
        "来不了",
    ]
    .iter()
    .any(|k| text.contains(k))
    {
        Hint::Change
    } else if [
        "请",
        "记得",
        "别忘",
        "提醒",
        "麻烦",
        "帮我",
        "需要",
        "安排",
        "约好",
        "见面",
        "一起",
        "我来",
        "我会",
        "到时",
        "等我",
        "稍后",
        "确认",
        "回复",
        "跟进",
        "截止",
        "之前",
        "明天",
        "后天",
        "今晚",
        "周末",
        "下周",
        "下午见",
        "上午见",
        "晚上见",
        "点见",
        "约在",
        "预订",
        "定在",
        "发给",
        "答复",
        "？",
        "?",
    ]
    .iter()
    .any(|k| text.contains(k))
    {
        Hint::Check
    } else {
        Hint::None
    }
}

struct Line<'a> {
    msg: &'a Message,
    at: Option<u16>,
    hint: Hint,
}

fn section(out: &mut String, rows: &[Line<'_>]) {
    let first = rows[0].msg;
    let last = rows.last().unwrap().msg;
    out.push_str("\r\n  ");
    out.push_str(&first.time);
    if first.time != last.time {
        out.push_str(" – ");
        out.push_str(&last.time);
    }
    // The topic itself is a quote, not a generated claim. Keep both sides'
    // latest responses, including a refusal or a changed plan after a request.
    let topic = rows
        .iter()
        .position(|r| r.msg.text.trim().chars().take(5).count() >= 5)
        .unwrap_or(0);
    let mut keep = vec![0, topic];
    for mine in [true, false] {
        if let Some(i) = rows.iter().rposition(|r| r.msg.mine == mine) {
            keep.push(i);
        }
    }
    for kind in [Hint::Change, Hint::Check] {
        keep.extend(
            rows.iter()
                .enumerate()
                .rev()
                .filter(|(_, r)| r.hint == kind)
                .take(2)
                .map(|(i, _)| i),
        );
    }
    if rows.len() <= 5 {
        keep.extend(0..rows.len());
    }
    keep.sort_unstable();
    keep.dedup();
    out.push_str(&format!("    ·    关键原话 {} 条\r\n", keep.len()));
    let mut prev: Option<usize> = None;
    for i in keep {
        if prev.is_some_and(|p| i > p + 1) {
            out.push_str("      …\r\n");
        }
        prev = Some(i);
        let row = &rows[i];
        let who = if row.msg.mine { "我方" } else { "对方" };
        let tag = match (i == topic, row.hint) {
            (true, Hint::Check) => "主题 · 待核实",
            (true, Hint::Change) => "主题 · 进展",
            (true, Hint::None) => "主题",
            (_, Hint::Check) => "跟进线索",
            (_, Hint::Change) => "进展原话",
            (_, Hint::None) => "",
        };
        out.push_str(&format!("  {}    {}    ", row.msg.time, who));
        if !tag.is_empty() {
            out.push_str(&format!("【{tag}】"));
        }
        out.push_str(&format!("「{}」\r\n", compact(row.msg.text.trim(), 96)));
    }
}

pub(super) fn render(chat: &Conversation) -> String {
    if chat.visible.is_empty() {
        return "  暂无可回顾的私聊记录。".into();
    }
    // Store returns descending (timestamp, sequence). Reverse once, retaining
    // the original order of messages even when the displayed minute is equal.
    let rows: Vec<_> = chat
        .visible
        .iter()
        .rev()
        .map(|&i| &chat.messages[i])
        .filter(|m| !noise(&m.text))
        .map(|msg| Line {
            msg,
            at: minute(&msg.time),
            hint: hint(&msg.text),
        })
        .collect();
    if rows.is_empty() {
        return "  过滤寒暄后暂无可摘录内容，可切回「原文」查看全部消息。".into();
    }
    let mut out = String::new();
    let mut start = 0;
    for i in 1..=rows.len() {
        // Separate conversations after an hour of silence. Also bound a long
        // continuous exchange so earlier topics do not disappear in a busy day.
        if i == rows.len()
            || !matches!((rows[start].at, rows[i-1].at, rows[i].at),
            (Some(a), Some(b), Some(c)) if c >= b && c - b < 60 && c - a < 180)
        {
            section(&mut out, &rows[start..i]);
            start = i;
        }
    }
    out
}
