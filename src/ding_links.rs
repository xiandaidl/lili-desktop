//! Presentation only. Callers must establish that this is a DingTalk message.
use std::borrow::Cow;

const PLATFORM: &str = "dingtalk://dingtalkclient/action/open_platform_link";
const FLOW: &str = "aflow.dingtalk.com";

// Markdown / JSON escapes can appear on the delimiters as well as the URL.
// Match on the unescaped copy, but emit untouched spans from the original.
fn unescape(line: &str) -> (Cow<'_, str>, Vec<usize>) {
    if !line.contains('\\') {
        return (Cow::Borrowed(line), vec![]);
    }
    let mut view = String::new();
    let mut offsets = vec![];
    let mut chars = line.char_indices().peekable();
    while let Some((i, mut c)) = chars.next() {
        if c == '\\' {
            while chars.next_if(|&(_, ch)| ch == '\\').is_some() {}
            if let Some((_, ch)) = chars.next_if(|&(_, ch)| ch.is_ascii_punctuation()) {
                c = ch;
            } else if let Some(&(pos, 'u')) = chars.peek() {
                if let Some(ch) = line
                    .get(pos + 1..pos + 5)
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                    .filter(u8::is_ascii_punctuation)
                {
                    c = char::from(ch);
                    chars.nth(4);
                }
            }
        }
        offsets.extend(i..i + c.len_utf8());
        view.push(c);
    }
    offsets.push(line.len());
    (Cow::Owned(view), offsets)
}

fn url_len(s: &str) -> Option<usize> {
    let lower = |prefix: &str| {
        s.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    };
    let n = if lower(PLATFORM) {
        PLATFORM.len()
    } else {
        let scheme = if lower("https://") {
            8
        } else if lower("http://") {
            7
        } else {
            0
        };
        let host = s.get(scheme..scheme + FLOW.len())?;
        if !host.eq_ignore_ascii_case(FLOW) {
            return None;
        }
        scheme + FLOW.len()
    };
    let tail = &s[n..];
    if let Some(c) = tail.chars().next() {
        if !matches!(c, '/' | '?' | '#') {
            // Never strip a longer host, userinfo, or another action name.
            return (!c.is_ascii_alphanumeric() && !".-_@:".contains(c)).then_some(n);
        }
    }
    // Nested pcLink/mobileLink URLs normally use percent encoding. Stop before
    // adjacent Chinese prose or an unmatched Markdown closing delimiter.
    let mut depth = 0;
    let mut end = n;
    for b in tail.bytes() {
        match b {
            b'(' => depth += 1,
            b')' if depth > 0 => depth -= 1,
            b';' if s[..end].ends_with("&amp") => (),
            _ if b.is_ascii_alphanumeric() || b"-._~:/?#@$&*+=%!".contains(&b) => (),
            _ => break,
        }
        end += 1;
    }
    Some(s[..end].trim_end_matches(['.', '!']).len())
}

fn line_body(line: &str) -> Option<String> {
    let (view, offsets) = unescape(line);
    let raw = |i: usize| offsets.get(i).copied().unwrap_or(i);
    let mut out = String::new();
    let mut cursor = 0;
    for (start, _) in view.match_indices(['d', 'D', 'h', 'H', 'a', 'A']) {
        if start < cursor
            || view[..start].ends_with(|c: char| c.is_ascii_alphanumeric() || ".-_@/=".contains(c))
        {
            continue;
        }
        let Some(n) = url_len(&view[start..]) else {
            continue;
        };
        let mut left = start;
        let mut right = start + n;
        let mut label = None;
        loop {
            let before = view[cursor..left].trim_end();
            let after = view[right..].trim_start();
            let Some((open, close)) = [
                ('(', ')'),
                ('[', ']'),
                ('<', '>'),
                ('（', '）'),
                ('【', '】'),
                ('《', '》'),
            ]
            .into_iter()
            .find(|&(open, close)| before.ends_with(open) && after.starts_with(close)) else {
                break;
            };
            left = cursor + before.len() - open.len_utf8();
            right = view.len() - after.len() + close.len_utf8();
            // Consume [URL](URL) as one span so an outer pair such as （…）
            // is removed only when it really enclosed the entire link.
            if open == '[' {
                if let Some(target) = view[right..].trim_start().strip_prefix('(') {
                    let target = target.trim_start();
                    if let Some(len) = url_len(target) {
                        if let Some(rest) = target[len..].trim_start().strip_prefix(')') {
                            right = view.len() - rest.len();
                        }
                    }
                }
            }
            if open == '(' && view[cursor..left].ends_with(']') {
                let prefix = &view[cursor..left - 1];
                if let Some(i) = prefix.rfind('[').filter(|&i| !prefix[i..].contains(']')) {
                    left = cursor + i;
                    label = Some(&line[raw(left + 1)..raw(cursor + prefix.len())]);
                    break;
                }
            }
        }
        let before = &line[raw(cursor)..raw(left)];
        out.push_str(before);
        cursor = right;
        if let Some(title) = label {
            out.push_str(title);
        } else if out.is_empty() || out.ends_with(char::is_whitespace) {
            cursor = view.len() - view[cursor..].trim_start().len();
        }
    }
    if cursor == 0 {
        return None;
    }
    out.push_str(&line[raw(cursor)..]);
    out.truncate(out.trim_end().len());
    Some(out)
}

pub(crate) fn clean(text: &str) -> Cow<'_, str> {
    if !text
        .as_bytes()
        .windows(4)
        .any(|w| w.eq_ignore_ascii_case(b"ding"))
    {
        return Cow::Borrowed(text);
    }
    let mut result = String::new();
    let mut changed = false;
    let mut dropped = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        if let Some(s) = line_body(body) {
            changed = true;
            if s.is_empty() {
                dropped = true;
                continue;
            }
            result.push_str(&s);
            result.push_str(&line[body.len()..]);
        } else if !dropped || !body.trim().is_empty() {
            result.push_str(line);
        }
        dropped &= body.trim().is_empty();
    }
    if !changed {
        return Cow::Borrowed(text);
    }
    if result.trim().is_empty() {
        return Cow::Borrowed("〔审批链接已隐藏〕");
    }
    if dropped {
        result.truncate(result.trim_end_matches(['\r', '\n']).len());
    }
    Cow::Owned(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "https://aflow.dingtalk.com/dingtalk/web/query?id=abc%20def&org=test";
    const D: &str = "dingtalk://dingtalkclient/action/open_platform_link?pcLink=https%3A%2F%2Faflow.dingtalk.com%2Fx%3Fi%3D1&mobileLink=https%3A%2F%2Faflow.dingtalk.com";

    #[test]
    fn removes_only_approval_addresses_and_their_wrappers() {
        for span in [
            D.to_owned(),
            A.to_owned(),
            format!("[{D}]({D})"),
            format!("（[{A}]({D})）"),
            format!("【 <{A}> 】"),
            format!(r"\[{D}\]\({D}\)")
                .replace('_', r"\_")
                .replace('&', "&amp;"),
            format!(r"\\[{A}\\]\\({A}\\)")
                .replace('/', r"\/")
                .replace('.', r"\."),
            format!("[{D}]({D})")
                .replace('&', r"\u0026")
                .replace('=', r"\u003d"),
            "http://AFLOW.DINGTALK.COM/path?id=(7)".to_string(),
            "aflow.dingtalk.com/a/b?key=test".to_string(),
        ] {
            let text = format!("申请：借用设备{span}，数量 3 台。");
            let result = clean(&text);
            assert_eq!(result, "申请：借用设备，数量 3 台。", "{span}");
            assert_eq!(clean(&result), result);
            assert_eq!(
                clean(&format!("标题\r\n  {span}  \r\n申请人：甲")),
                "标题\r\n申请人：甲"
            );
        }
    }

    #[test]
    fn office_seal_multiline_application_keeps_all_fields() {
        let fields = "测试用印申请\n用印部门：示例处\n用印类型：公章\n日期：2026-12-24\n用印文件名称：示例函";
        let url = D.replace("aflow.", r"aflow\.");
        let raw = format!("{fields}\n[{url}]\\({url}\\)");
        assert_eq!(clean(&raw).trim_end(), fields);
    }

    #[test]
    fn business_labels_prose_and_escapes_survive() {
        assert_eq!(
            clean(&format!(
                r"路径 C:\示例\01 \[借用清单\]\({D}\) 请核实{A}明天归还"
            )),
            r"路径 C:\示例\01 借用清单 请核实明天归还"
        );
        assert_eq!(
            clean(&format!("提交 [事项 A]({A}) 和 [事项 B]({D})")),
            "提交 事项 A 和 事项 B"
        );
        assert_eq!(
            clean(&format!("说明\n{D}\n\n{A}\n附件名称\n\n备注")),
            "说明\n附件名称\n\n备注"
        );
        assert_eq!(clean(&format!("{D}\n{A}")), "〔审批链接已隐藏〕");
    }

    #[test]
    fn does_not_match_other_urls_or_lookalikes() {
        for text in [
            r"\[资料\](https://example.invalid/abc)（备注）",
            "https://aflow.dingtalk.com.invalid/1",
            "https://example.invalid/aflow.dingtalk.com/x",
            "https://example.invalid/?redirect=https://aflow.dingtalk.com/x",
            "https://aflow.dingtalk.com@else.invalid",
            "dingtalk://dingtalkclient/action/open_platform_link_other",
            "https://dingtalk.com/long-url",
            "a@aflow.dingtalk.com",
        ] {
            assert_eq!(clean(text), text);
        }
    }
}
