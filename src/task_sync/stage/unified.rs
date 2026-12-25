//! Only edit rows created during this run in the unified mock's empty list.
use super::*;
use std::io::Write;
mod restart;
pub(crate) use restart::{unified_after_epoch, unified_restart};

fn record(
    db: &mut Store,
    c: &mut Client,
    log: &mut std::fs::File,
    endpoint: &str,
    verb: &str,
    replay: bool,
) -> Result<V> {
    let d = db.claim(epoch())?.context("missing write")?;
    ensure!(
        !d.lookup && d.request["path"] == endpoint && d.request["method"] == verb,
        "wrong dispatch"
    );
    if endpoint == ROOT {
        ensure!(
            d.request["body"]["tasklist_id"] == LIST,
            "unexpected target"
        );
    }
    // Save only the synthetic queue packet. WinHTTP adds authentication separately.
    writeln!(log, "{}", d.request)?;
    log.sync_all()?;
    let (status, b) = send(c, &d.request)?;
    ensure!(
        status == if endpoint == ROOT { 201 } else { 200 },
        "unexpected HTTP {status}"
    );
    db.receive(&d, status, &b, epoch())?;
    ensure!(db.queue_counts()? == (0, 0), "unresolved write");
    if replay {
        let (code, again) = send(c, &d.request)?;
        ensure!(
            code == status
                && again["idempotent_replay"] == true
                && again["task"]["google_task_id"] == b["task"]["google_task_id"],
            "create replay"
        );
    }
    Ok(b)
}
fn created(b: &V) -> Result<&str> {
    let t = &b["task"];
    let op = b["operation_id"].as_str().context("operation id")?;
    ensure!(
        t["tasklist_id"] == LIST
            && t["operation_id"] == op
            && t["origin"] == "desktop_standalone"
            && t["notes"]
                .as_str()
                .is_some_and(|n| n.contains(&format!("[op:{op}]"))),
        "unconfirmed new row"
    );
    t["google_task_id"]
        .as_str()
        .filter(|s| valid_id(s))
        .context("missing remote ID")
}
pub(crate) fn unified_writes(root: &Path, db: &mut Store, auth: Login) -> Result<()> {
    ensure!(
        auth.site.web() == "https://unified-stage.example.invalid/",
        "wrong host"
    );
    let pause = AtomicBool::new(false);
    let mut c = Client {
        auth,
        pause: &pause,
        loopback: false,
    };
    ensure!(c.check_stage()? == State::Ready, "mock only");
    ensure!(
        db.total()? == Some(5) && db.queue_counts()? == (0, 0),
        "wrong baseline"
    );
    let mut log = std::fs::File::create_new(root.join("before-restart.jsonl"))?;
    let tag = format!("狸狸通讯社-联合复验-{}", epoch());
    let keep = format!("{tag}-保留");
    let remove = format!("{tag}-删除");
    db.save(None, LIST, &keep, "重启前初稿", "2026-12-29")?;
    let first = record(db, &mut c, &mut log, ROOT, "POST", true)?;
    let id = created(&first)?;
    let path = format!("{ROOT}/{LIST}/{id}");
    let item = row(db, &keep, false)?;
    ensure!(item.remote.as_deref() == Some(id), "wrong selected task");
    db.save(Some(&item), LIST, &keep, "重启前修订", &item.due)?;
    let patch = record(db, &mut c, &mut log, &path, "PATCH", false)?;
    ensure!(
        patch["task"]["system_markers"] == first["task"]["system_markers"],
        "marker lost"
    );
    for (done, action, total) in [(false, "complete", 5), (true, "reopen", 6)] {
        let item = row(db, &keep, done)?;
        ensure!(item.remote.as_deref() == Some(id), "identity drift");
        db.change(&item, false)?;
        record(
            db,
            &mut c,
            &mut log,
            &format!("{path}/{action}"),
            "POST",
            false,
        )?;
        ensure!(db.total()? == Some(total), "completion totals");
    }
    db.save(None, LIST, &remove, "删除样本", "")?;
    let second = record(db, &mut c, &mut log, ROOT, "POST", false)?;
    let gone = created(&second)?;
    let del = row(db, &remove, false)?;
    ensure!(
        gone != id && del.remote.as_deref() == Some(gone) && db.total()? == Some(7),
        "wrong delete target"
    );
    db.change(&del, true)?;
    let receipt = record(
        db,
        &mut c,
        &mut log,
        &format!("{ROOT}/{LIST}/{gone}"),
        "DELETE",
        false,
    )?;
    ensure!(receipt["already_deleted"] == false, "expected new delete");
    one_list(db, &mut c, false)?;
    let mut fresh = Store::open(Path::new(":memory:"))?;
    fresh.pull_catalog(&mut |r| send(&mut c, r))?;
    fresh.pull_list(LIST, true, &mut |r| {
        let (code, b) = send(&mut c, r)?;
        let items = b["items"].as_array().context("full page")?;
        ensure!(
            code == 200
                && b["open_count"] == 1
                && items.len() == 2
                && items
                    .iter()
                    .any(|t| t["google_task_id"] == gone && t["is_deleted"] == true),
            "missing tombstone"
        );
        Ok((code, b))
    })?;
    for s in [&*db, &fresh] {
        let t = row(s, &keep, false)?;
        ensure!(
            t.remote.as_deref() == Some(id)
                && t.notes == "重启前修订"
                && t.due == "2026-12-29"
                && s.view(0, &remove, DAY)?.is_empty()
                && s.view(5, &remove, DAY)?.is_empty(),
            "readback mismatch"
        );
    }
    ensure!(
        db.total()? == Some(6) && db.queue_counts()? == (0, 0),
        "final totals"
    );
    println!(
        "PASS 6 operations, replay dedup, incremental and full readback, keep={id} deleted={gone}"
    );
    Ok(())
}
