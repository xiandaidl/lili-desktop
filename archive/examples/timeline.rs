//! Print a Markdown preview using only the included fictional records.
#[path = "../tests/fixtures/mod.rs"]
mod fixtures;

fn main() -> anyhow::Result<()> {
    let [first, last, d] = fixtures::examples();
    let mut db = shanhe_archive::Archive::open(":memory:")?;
    db.snapshot(None, &first)?;
    db.snapshot(first["next_cursor"].as_str(), &last)?;
    db.delta(&d)?;
    let entries = db.timeline("2026-12-23", "", 50, 0)?;
    println!("# 工作手记 · 2026 年 12 月 23 日\n");
    println!("> 钉钉沟通时间线样张。以下均为虚构数据，按消息发生时间排列。\n");
    println!("| 时间 | 沟通双方 | 内容 |");
    println!("| --- | --- | --- |");
    for e in entries {
        let who = match e.origin.as_str() {
            "reply_sent" => format!("我 → {}（工作台已发送）", e.person),
            "self_direct" => format!("我 → {}（钉钉直发）", e.conversation),
            "self_refetched_card_unlinked" => format!("我 → {}（回抓，未关联）", e.conversation),
            _ if e.person == e.conversation => format!("{} → 我", e.person),
            _ => format!("{} · {}", e.conversation, e.person),
        };
        let body = e
            .content
            .lines()
            .map(|line| {
                if line.starts_with("[图片消息]") {
                    "〔图片〕"
                } else {
                    line.split(" fileId:").next().unwrap_or(line)
                }
            })
            .collect::<Vec<_>>()
            .join("<br>");
        println!("| {} | {} | {} |", &e.at[11..19], who, body);
    }
    println!("\n## 关联事项\n");
    let card = db.get("cards", "1001")?.unwrap();
    let todo = db.get("todos", "501")?.unwrap();
    println!(
        "- {} 于 {} 转为待办，{} 通过工作台回复陈晨。待办和回复各自保留。",
        card["title"].as_str().unwrap(),
        &todo["created_at"].as_str().unwrap()[11..16],
        &db.get("reply_logs", "301")?.unwrap()["created_at"]
            .as_str()
            .unwrap()[11..16]
    );
    println!("- 09:15 收到的私聊在工作台标记为已忽略，原文仍照常显示。");
    println!("- 10:03 两条记录内容相近。缺少可靠关联，暂时保留两条，不能据此认定发了两次。");
    println!("\n本页只演示沟通记录。图片和文件仅显示占位或文件名，未下载原件。");
    Ok(())
}
