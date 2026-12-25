"""Offline contract checks for the December 23 sample report. No network or persistent DB."""
import json
import re
import sqlite3
import sys
from collections import Counter
from datetime import datetime
from pathlib import Path


def check(value, reason):
    if not value:
        raise ValueError(reason)


def samples(path):
    text = path.read_text(encoding="utf-8-sig").split("## 三、可解析", 1)[1]
    blocks = re.findall(r"^```json\s*\n(.*?)^```", text, re.M | re.S)
    data = [json.loads(block) for block in blocks]
    check(len(data) == 8 and all(row["api_version"] == "1" for row in data),
          "expected the eight v1 examples from sections 3.1 to 3.6")
    return data


db = sqlite3.connect(":memory:")
db.executescript("""
CREATE TABLE records(kind TEXT, id TEXT, body TEXT, PRIMARY KEY(kind,id));
CREATE TABLE progress(id INTEGER PRIMARY KEY, cursor TEXT);
CREATE TABLE hidden(message_id TEXT PRIMARY KEY);
""")
keys = {"messages": "message_id", "distinct_attachments": "attachment_id"}


def put(kind, record):
    key = record[keys.get(kind, "id")]
    if kind == "messages" and db.execute("SELECT 1 FROM hidden WHERE message_id=?", (key,)).fetchone():
        return
    db.execute("INSERT OR REPLACE INTO records VALUES(?,?,?)",
               (kind, str(key), json.dumps(record, ensure_ascii=False)))


def rows(kind):
    return {key: json.loads(data) for key, data in db.execute(
        "SELECT id,body FROM records WHERE kind=?", (kind,))}


def counts():
    return dict(db.execute("SELECT kind,count(*) FROM records GROUP BY kind"))


def bundle(item):
    put("cards", item["card"])
    for kind in ("messages", "reply_logs", "todos", "category_corrections", "attachments"):
        for record in item.get(kind, []):
            put("distinct_attachments" if kind == "attachments" else kind, record)


def cursor():
    return db.execute("SELECT cursor FROM progress WHERE id=1").fetchone()


def save(token):
    db.execute("INSERT OR REPLACE INTO progress VALUES(1,?)", (token,))


def snapshot(first, last):
    # For this tiny test the complete snapshot can be staged in one transaction.
    check(first["has_more"] and first["next_cursor"] and not last["has_more"], "pagination")
    check(first["snapshot_seq"] == last["snapshot_seq"], "mixed snapshot boundaries")
    with db:
        for item in first["items"] + last["items"]:
            check(item["card"]["change_seq"] <= first["snapshot_seq"], "future card")
            bundle(item)
        expected = last["snapshot_counts"]
        actual = counts()
        statuses = Counter(c["status"] for c in rows("cards").values())
        check(statuses == Counter(expected["cards_by_status"]), "mixed card status counts")
        for k in ("cards", "messages", "reply_logs", "todos", "category_corrections",
                  "distinct_attachments"):
            check(actual.get(k, 0) == expected[k], "snapshot mismatch: " + k)
        save(last["resume_delta_cursor"])


def delta(page):
    # Only the four event shapes actually present in this report are exercised.
    check(cursor() == (page["after_cursor"],), "stale cursor")
    with db:
        previous = -1
        for event in page["events"]:
            check(event["seq"] > previous, "out-of-order events")
            previous = event["seq"]
            payload = event["payload"]
            kind = event["event_type"]
            if kind == "reply_log.created":
                put("reply_logs", payload)
            elif kind == "message.created":
                put("messages", payload["message"])
                for a in payload["attachments"]:
                    put("distinct_attachments", a)
            elif kind == "category_correction.created":
                put("category_corrections", payload["correction"])
            elif kind == "card.upserted":
                bundle(payload)
            else:
                raise ValueError("unsupported event")
            if "card_patch" in payload:
                patch = payload["card_patch"]
                put("cards", {**rows("cards")[str(patch["id"])], **patch})
        save(page["next_cursor"])


def reject(call, reason):
    try:
        call()
    except ValueError as error:
        check(str(error) == reason, f"unexpected check failure: {error}")
    else:
        raise ValueError("accepted " + reason)


def main(path):
    first, last, change, expired, ack, tasks, token_error, oauth_error = samples(path)
    newer = json.loads(json.dumps(last))
    newer["items"][-1]["card"]["status"] = "replied"
    reject(lambda: snapshot(first, newer), "mixed card status counts")
    check(not counts() and cursor() is None, "partial snapshot committed")
    snapshot(first, last)
    print("Snapshot:", counts(), cursor()[0])
    before = counts()
    broken = dict(change, events=change["events"][:2] + [
        {"event_type": "unknown", "payload": {}, "seq": 13}])
    reject(lambda: delta(broken), "unsupported event")
    check(counts() == before and cursor() == (change["after_cursor"],), "partial delta committed")
    delta(change)
    expected = dict(cards=5, messages=7, reply_logs=2, todos=1, category_corrections=1,
                    distinct_attachments=4)
    check(counts() == expected and cursor() == ("seq:14",), "delta totals")
    print("Delta:", counts(), cursor()[0])
    reject(lambda: delta(change), "stale cursor")
    with db:
        save(change["after_cursor"])  # simulate re-fetch after restoring a previous checkpoint
    delta(change)
    check(counts() == expected, "replay duplicates")
    cards, msgs = rows("cards"), rows("messages")
    check(Counter(c["status"] for c in cards.values()) ==
          Counter(pending=1, ignored=3, replied=1), "status distribution")
    check(rows("todos")["501"]["card_id"] == rows("reply_logs")["301"]["card_id"] == 1001
          and "302" in rows("reply_logs"), "replies or todo lost")
    check(msgs["msg_ex_004"]["origin_kind"] == "self_direct" and
          msgs["msg_ex_007"]["origin_kind"] == "self_refetched_card_unlinked"
          and msgs["msg_ex_007"]["linked_reply_log_id"] is None, "origin lost")
    check(cards["1004"]["category_code"] == "schedule_notice", "missing correction")
    for key, card in cards.items():
        related = [m for m in msgs.values() if m["card_id"] == card["id"]]
        actual = len(related)
        if card["message_count"] != actual:
            print("REVIEW: card", key, "message_count", card["message_count"], "actual", actual)
        last_at = max(datetime.fromisoformat(m["create_time"]) for m in related)
        if datetime.fromisoformat(card["last_message_at"]) != last_at:
            print("REVIEW: card", key, "last_message_at", card["last_message_at"], "actual", last_at)
        latest = max((e["seq"] for e in change["events"] if e["card_id"] == card["id"]), default=0)
        if latest > card["change_seq"]:
            print("REVIEW: card", key, "change_seq", card["change_seq"], "last related event", latest)
    if not all(page.get("epoch_id") for page in (first, last, change)):
        print("REVIEW: no explicit epoch_id in sample pages, delta tokens are sequence-only")
    files = rows("distinct_attachments")
    refs = {m["message_id"] for m in msgs.values() if ack["attachment_id"] in m["attachment_ids"]}
    check(len(refs) == 2 and refs == set(ack["ref_message_ids"]) and ack["idempotent_replay"]
          and ack["remaining_unacked_refs"] == 0, "shared attachment")
    check(files[expired["attachment"]["attachment_id"]]["relay_status"] == "expired"
          and files["att_ex_003"]["skip_reason"] == "audio_video_excluded"
          and files["att_ex_004"]["size_bytes"] == 20 * 1024**2, "attachment examples")
    opened = {(t["tasklist_id"], t["google_task_id"]) for t in tasks["items"]
              if not t["is_deleted"] and t["task_status"] == "needsAction"
              and t["tasklist_id"] in tasks["selected_tasklist_ids"]}
    check(not tasks["has_more"] and tasks["open_count_known"]
          and len(opened) == tasks["open_count_total"] == 3, "open count")
    check(token_error["error"]["code"] == "TOKEN_EXPIRED" and not oauth_error["open_count_known"]
          and oauth_error["open_count_total"] is None and not oauth_error["error"]["retryable"],
          "authorization failures")
    with db:
        db.execute("INSERT INTO hidden VALUES('msg_ex_007')")
        db.execute("DELETE FROM records WHERE kind='messages' AND id='msg_ex_007'")
        save(change["after_cursor"])
    delta(change)
    check("msg_ex_007" not in rows("messages"), "local deletion undone by replay")
    print("PASS: 8 sample blocks; totals, rollback, replay, local exclusion, attachments and Tasks")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
