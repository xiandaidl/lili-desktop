//! Keep the live archive intact for the upcoming epoch switch.
use super::*;

#[test]
#[ignore = "unified mock after restart: query receipts and replay only the two saved creates"]
fn phase_b_restart() -> Result<()> {
    let root = root()?;
    let auth = phase_a::login()?;
    let baseline = Archive::reader(root.join("journal-baseline-12.sqlite"))?;
    let old = Archive::reader(root.join("journal-baseline-4.sqlite"))?;
    phase_a::check_after(&baseline, &old)?;
    let session = Session::start(&root, ARCH)?;
    let mut live = Archive::open(session.path())?;
    phase_a::check_after(&live, &old)?;
    let idle = |db: &mut Archive| -> Result<()> {
        ensure!(
            pull(db, &auth, 10, 1)? == (Status::Updated, vec![0], 0),
            "expected idle seq12"
        );
        ensure!(
            db.committed()? == baseline.committed()?,
            "archive position moved"
        );
        Ok(())
    };
    idle(&mut live)?;
    let mut fresh = Archive::open(":memory:")?;
    ensure!(
        pull(&mut fresh, &auth, 3, 3)? == (Status::Updated, vec![0], 2),
        "restart snapshot"
    );
    phase_a::check_after(&fresh, &old)?;
    for db in [&live, &fresh] {
        for kind in KINDS {
            ensure!(
                db.all(kind)? == baseline.all(kind)?,
                "baseline mismatch {kind}"
            );
        }
        ensure!(
            db.p1_attachment_refs()? == baseline.p1_attachment_refs()?,
            "references changed"
        );
    }
    println!("PASS seq12 retained, six record groups, references and timeline verified from a clean snapshot");
    let task = Login::isolated(TASK).map_err(|_| anyhow::anyhow!("missing unified credential"))?;
    let _profile = Profile::create(&root, TASK, ROOT.to_owned(), Area::Tasks)?;
    crate::task_sync::unified_restart(&root, task)?;
    idle(&mut live)?;
    println!("PASS no new archive events after replay");
    Ok(())
}
