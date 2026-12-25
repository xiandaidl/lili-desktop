//! Opt-in GET-only recovery on the unified mock service.
use super::*;

const OLD: &str = "ep_88428e3d0cdb4315";
const NEW: &str = "ep_ecf1a23d99d9408a";
const NEXT: &str = "ep_ecf1a23d99d9408a:13";

fn keys(db: &Archive) -> Result<Vec<String>> {
    Ok(db
        .timeline("", "", 100, 0)?
        .into_iter()
        .map(|r| r.key)
        .collect())
}
fn verify(db: &Archive, baseline: &Archive, published: bool) -> Result<()> {
    let epoch = if published { NEW } else { OLD };
    if published {
        ensure!(
            db.pending()?.is_none() && db.committed()?.context("missing boundary")?.cursor == NEXT,
            "new epoch incomplete"
        );
    } else {
        ensure!(db.committed()? == baseline.committed()?, "premature switch");
    }
    for kind in KINDS {
        let mut rows = baseline.all(kind)?;
        if published && kind == "cards" {
            for c in &mut rows {
                c["change_seq"] = json!(13);
            }
        }
        ensure!(db.all(kind)? == rows, "changed records: {kind}");
        if matches!(kind, "messages" | "reply_logs" | "todos") {
            let visible = db.history(kind)?;
            ensure!(
                visible.len() == rows.len() && visible.iter().all(|(e, _)| e == epoch),
                "duplicate or stale {kind}"
            );
        }
    }
    ensure!(
        keys(db)? == keys(baseline)?
            && db.p1_attachment_refs()? == baseline.p1_attachment_refs()?,
        "timeline or references changed"
    );
    Ok(())
}

#[test]
#[ignore = "unified mock HTTPS only, phase C after seq12 -> seq13 rotation"]
fn phase_c_recovery() -> Result<()> {
    let root = root()?;
    let auth = phase_a::login()?;
    let pause = AtomicBool::new(false);
    let previous = Archive::reader(root.join("journal-baseline-12.sqlite"))?;
    let initial = Archive::reader(root.join("journal-baseline-4.sqlite"))?;
    phase_a::check_after(&previous, &initial)?;
    let session = Session::start(&root, ARCH)?;
    // A repeat uses a copy of the immutable baseline; never reset the live profile.
    let live = Archive::reader(session.path())?;
    let path = if live.committed()? == previous.committed()? && live.pending()?.is_none() {
        session.path().to_owned()
    } else {
        verify(&live, &previous, true)?;
        let copy = root.join(format!("repeat-phase-c-{}.sqlite", std::process::id()));
        ensure!(!copy.exists(), "repeat path occupied");
        std::fs::copy(root.join("journal-baseline-12.sqlite"), &copy)?;
        copy
    };
    let reader = Archive::reader(&path)?;
    verify(&reader, &previous, false)?;
    let mut snapshot = None;
    let mut token = None;
    let mut requests = 0;
    for (page, size) in [2, 2, 1].into_iter().enumerate() {
        let mut db = Archive::open(&path)?;
        let expected = uri(true, token.as_deref(), 2)?;
        let state = sync(&mut db, &pause, 2, if page == 0 { 2 } else { 1 }, |url| {
            requests += 1;
            if requests == 1 {
                ensure!(
                    url == uri(false, Some(&format!("{OLD}:12")), 2)?,
                    "wrong old cursor"
                );
                let r = get(&auth, url, &pause)?;
                ensure!(
                    r.code == 410
                        && r.body["error"]["code"] == "EPOCH_CHANGED"
                        && r.body["cursor_epoch_id"] == OLD
                        && r.body["current_epoch_id"] == NEW
                        && r.body["rebuild_required"] == true,
                    "expected explicit epoch change"
                );
                println!("PASS old cursor -> HTTP 410 EPOCH_CHANGED, old and new epochs match");
                return Ok(r);
            }
            ensure!(url == expected, "wrong page token");
            let r = get(&auth, url, &pause)?;
            let b = &r.body;
            ensure!(
                r.code == 200
                    && b["epoch_id"] == NEW
                    && b["snapshot_seq"] == 13
                    && b["has_more"] == (page < 2)
                    && b["items"].as_array().is_some_and(|a| a.len() == size),
                "bad snapshot page"
            );
            let id = b["snapshot_id"].as_str().context("no snapshot id")?;
            ensure!(
                snapshot.get_or_insert_with(|| id.to_owned()) == id,
                "mixed snapshots"
            );
            token = b["next_cursor"].as_str().map(str::to_owned);
            Ok(r)
        })?;
        ensure!(
            state == Status::More && requests == page + 2,
            "unexpected transition {state:?}"
        );
        drop(db);
        if page < 2 {
            let (id, p) = reader.pending()?.context("missing staging progress")?;
            ensure!(
                snapshot.as_ref() == Some(&id)
                    && p.epoch == NEW
                    && p.seq == 13
                    && token.as_ref() == Some(&p.cursor),
                "staging mismatch"
            );
            verify(&reader, &previous, false)?;
            println!(
                "PASS page {} staged; previous seq12, 12 entries and six record groups intact",
                page + 1
            );
        } else {
            verify(&reader, &previous, true)?;
            println!("PASS last page committed seq13; 12 timeline keys, 6 attempts, 3 deliveries and 3 references retained");
        }
    }
    let mut reopened = Archive::open(&path)?;
    ensure!(
        pull(&mut reopened, &auth, 10, 1)? == (Status::Updated, vec![0], 0),
        "new epoch not idle"
    );
    verify(&reopened, &previous, true)?;
    let mut fresh = Archive::open(":memory:")?;
    ensure!(
        pull(&mut fresh, &auth, 3, 3)? == (Status::Updated, vec![0], 2),
        "full verification"
    );
    verify(&fresh, &previous, true)?;
    println!("PASS independent clean snapshot and reopened archive agree");
    let task = Login::isolated(TASK).map_err(|_| anyhow::anyhow!("missing task credential"))?;
    let _profile = Profile::create(&root, TASK, ROOT.to_owned(), Area::Tasks)?;
    crate::task_sync::unified_after_epoch(&root, task)?;
    ensure!(
        pull(&mut reopened, &auth, 10, 1)? == (Status::Updated, vec![0], 0),
        "unexpected events"
    );
    verify(&reopened, &previous, true)?;
    println!("PASS final archive cursor {NEXT} after task checks");
    Ok(())
}
