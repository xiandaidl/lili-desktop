use super::*;
use crate::isolation::{Area, Profile};
use shanhe_archive::{notes::Notebook, tasks::Store, Archive};

struct Fixture {
    root: PathBuf,
    base: PathBuf,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn fixture() -> Result<Fixture> {
    let root = std::env::temp_dir().join(format!(
        "shanhe-synthetic-{}-{}",
        std::process::id(),
        stamp()?
    ));
    fs::create_dir(&root)?;
    let f = Fixture {
        base: root.join("自定义备份"),
        root,
    };
    let j = Profile::readonly(&f.root, Area::Archive)?;
    drop(Archive::open(&j.path)?);
    let t = Profile::tasks_rw(&f.root)?;
    drop(Store::open(&t.path)?);
    drop(Notebook::open(f.root.join(PATHS[0]))?);
    fs::write(
        f.root.join(PATHS[3]),
        br#"{"weather":"auto","center":true,"follow":false,"token":"do-not-copy"}"#,
    )?;
    fs::write(f.root.join("unrelated"), "exclude")?;
    Ok(f)
}
fn pending(p: &Path) -> Result<()> {
    Connection::open(p)?.execute_batch("INSERT INTO catalog(list,title,position) VALUES('fixture','A',1);
    INSERT INTO identity_map(k,list) VALUES(1,'fixture');
    INSERT INTO pending(k,op,title,notes,due,done,deleted,base,state) VALUES(1,'synthetic','test','','',0,0,'','unknown')")?;
    Ok(())
}

const RUN: &str = "day-2026-12-23-2026-12-24-r000001-0123456789abcdef";
fn report_fixture(f: &Fixture) -> Result<PathBuf> {
    let dir = f.root.join("summary/archive");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{RUN}.md"));
    fs::write(&path,format!("<!-- shanhe-summary/v1 {RUN} {} -->\n# 2026-12-23 工作日报\n## 今日工作概述\n- 确认测试。 [E00001]\n","a".repeat(64)))?;
    Ok(path)
}

#[test]
fn drive_opt_in_roundtrip_and_idempotence() -> Result<()> {
    let f = fixture()?;
    let disk = fixture()?;
    let sync = disk.root.join("模拟同步目录");
    fs::create_dir(&sync)?;
    let disabled = create(&f.root, &f.base, false)?;
    assert!(drive::mirror(&f.root, &disabled)?.is_none());
    assert!(drive::folder(&f.root)?.is_none());
    assert_eq!(fs::read_dir(&sync)?.count(), 0);
    drive::configure(&f.root, &f.base, Some(&sync))?;
    let report = report_fixture(&f)?;
    // More than one encrypted chunk. No actual account or production paths.
    let note = f.root.join(PATHS[0]);
    let marker = "SYNTHETIC PRIVATE MATERIAL";
    Connection::open(&note)?.execute(
        "INSERT INTO notes VALUES(1,1,?1,0,0,0,1,NULL)",
        [marker.repeat(45000)],
    )?;
    let local = create(&f.root, &f.base, false)?;
    let mut files = drive::list(&f.root)?;
    assert_eq!(files.len(), 1, "{}", drive::status(&f.root));
    let file = files.pop().unwrap();
    let cipher = fs::read(&file)?;
    assert!(!cipher.windows(marker.len()).any(|w| w == marker.as_bytes()));
    assert!(!cipher.windows(RUN.len()).any(|w| w == RUN.as_bytes()));
    assert_eq!(drive::mirror(&f.root, &local)?, Some(file.clone()));
    assert_eq!(fs::read(&file)?, cipher);
    let alt = f.root.join("导入的恢复点");
    Connection::open(&note)?.execute_batch("UPDATE notes SET text='changed'")?;
    let live = fingerprint(&note)?;
    let copy = drive::import(&f.root, &alt, &file)?;
    assert_eq!(unseal(&copy)?, unseal(&local)?);
    assert_eq!(
        fs::read(copy.join("reports").join(report.file_name().unwrap()))?,
        fs::read(&report)?
    );
    assert_eq!(drive::import(&f.root, &alt, &file)?, copy);
    assert_eq!(fingerprint(&note)?, live);
    fs::write(copy.join(NAMES[0]), "manual")?;
    assert!(drive::import(&f.root, &alt, &file).is_err());
    assert_eq!(fs::read(copy.join(NAMES[0]))?, b"manual");
    drive::configure(&f.root, &f.base, None)?;
    assert!(drive::import(&f.root, &alt, &file).is_err());
    create(&f.root, &f.base, false)?;
    assert_eq!(fs::read_dir(file.parent().unwrap())?.count(), 1);
    Ok(())
}

#[test]
fn drive_unavailable_keeps_local_and_daily_retry() -> Result<()> {
    let f = fixture()?;
    let disk = fixture()?;
    let sync = disk.root.join("模拟同步目录");
    fs::create_dir(&sync)?;
    drive::configure(&f.root, &f.base, Some(&sync))?;
    let offline = disk.root.join("暂不可用");
    fs::rename(&sync, &offline)?;
    let (point, warning) = create_detailed(&f.root, &f.base, true)?;
    assert!(warning.unwrap().contains("镜像未完成"));
    assert!(drive::status(&f.root).contains("失败"));
    assert!(!sync.exists());
    point_info(&point, true)?;
    let queue = || -> Result<Value> {
        Ok(serde_json::from_slice(&fs::read(
            f.root.join("drive-backup-v1.json"),
        )?)?)
    };
    let key = point.file_name().unwrap().to_str().unwrap();
    let first = queue()?["pending"][key][1].as_u64().unwrap();
    assert!(!drive::retry_due(&f.root));
    assert!(drive::retry_one(&f.root, &f.base)?.is_none());
    assert!(drive::retry_at(&f.root, &f.base, first).is_err());
    let second = queue()?["pending"][key][1].as_u64().unwrap();
    assert_eq!(second - first, 120);
    fs::rename(&offline, &sync)?;
    assert!(drive::retry_at(&f.root, &f.base, second - 1)?.is_none());
    assert!(drive::retry_at(&f.root, &f.base, second)?.is_some());
    assert!(!drive::retry_due(&f.root));
    assert_eq!(list(&f.base)?, vec![point.clone()]);
    assert_eq!(queue()?["pending"], json!({}));
    let files = drive::list(&f.root)?;
    assert_eq!(files.len(), 1, "{}", drive::status(&f.root));
    assert!(drive::status(&f.root).contains("核验"));
    let alt = f.root.join("副本");
    assert_eq!(
        unseal(&drive::import(&f.root, &alt, &files[0])?)?,
        unseal(&point)?
    );
    Ok(())
}

#[test]
fn retry_is_bound_to_content_and_authorized_folder() -> Result<()> {
    let f = fixture()?;
    let disk = fixture()?;
    let sync = disk.root.join("同步盘");
    fs::create_dir(&sync)?;
    drive::configure(&f.root, &f.base, Some(&sync))?;
    let offline = disk.root.join("暂不可用");
    fs::rename(&sync, &offline)?;
    let (point, warning) = create_detailed(&f.root, &f.base, false)?;
    assert!(warning.is_some());
    fs::rename(&offline, &sync)?;
    // The substitute is internally valid. Only the original digest can catch it.
    let mut manifest = unseal(&point)?;
    let prefs = point.join(NAMES[SETTINGS]);
    fs::write(
        &prefs,
        br#"{"weather":"manual","center":true,"follow":false}"#,
    )?;
    manifest["files"][NAMES[SETTINGS]] = fingerprint(&prefs)?;
    reseal(&point, manifest)?;
    point_info(&point, true)?;
    assert!(drive::retry_at(&f.root, &f.base, u64::MAX - 4000)
        .unwrap_err()
        .to_string()
        .contains("已改变"));
    assert!(drive::list(&f.root)?.is_empty());
    let other = disk.root.join("另一个同步盘");
    fs::create_dir(&other)?;
    drive::configure(&f.root, &f.base, Some(&other))?;
    assert!(drive::retry_at(&f.root, &f.base, u64::MAX)?.is_none());
    assert!(drive::list(&f.root)?.is_empty());
    Ok(())
}

#[test]
fn drive_rejects_tampering_unsafe_paths_and_unverified_sources() -> Result<()> {
    let f = fixture()?;
    let disk = fixture()?;
    let sync = disk.root.join("模拟同步目录");
    fs::create_dir(&sync)?;
    assert!(drive::configure(&f.root, &f.base, Some(&f.root)).is_err());
    assert!(drive::configure(&f.root, &f.base, Some(&sync.join(".."))).is_err());
    assert!(drive::configure(&f.root, &f.base, Some(Path::new("relative"))).is_err());
    let bad = create(&f.root, &f.base, false)?;
    fs::write(bad.join(NAMES[0]), "bad")?;
    drive::configure(&f.root, &f.base, Some(&sync))?;
    assert!(drive::mirror(&f.root, &bad).is_err());
    assert!(drive::list(&f.root)?.is_empty());
    let point = create(&f.root, &f.base, false)?;
    let file = drive::mirror(&f.root, &point)?.unwrap();
    let alt = f.root.join("导入的恢复点");
    assert!(drive::import(&f.root, &sync, &file).is_err());
    let other = disk.root.join(file.file_name().unwrap());
    fs::copy(&file, &other)?;
    assert!(drive::import(&f.root, &alt, &other).is_err());
    let data = fs::read(&file)?;
    let mut flip = data.clone();
    flip[data.len() / 2] ^= 1;
    let mut append = data.clone();
    append.push(1);
    for damaged in [flip, append, data[..data.len() - 1].to_owned()] {
        fs::write(&file, &damaged)?;
        assert!(drive::import(&f.root, &alt, &file).is_err());
        assert!(list(&alt)?.is_empty());
        assert!(drive::mirror(&f.root, &point).is_err());
        assert_eq!(fs::read(&file)?, damaged);
        point_info(&point, true)?;
    }
    Ok(())
}

#[test]
fn only_valid_editions_and_idempotent_manual_conflicts() -> Result<()> {
    let f = fixture()?;
    let old = create(&f.root, &f.base, false)?;
    let file = report_fixture(&f)?;
    let text = fs::read(&file)?;
    let dir = file.parent().unwrap();
    for name in ["input", "output", "private"] {
        let path = f.root.join("summary").join(name);
        fs::create_dir(&path)?;
        fs::write(path.join(file.file_name().unwrap()), "private")?;
    }
    fs::write(f.root.join("summary/index.sqlite"), "private")?;
    fs::write(dir.join("draft.md"), "draft")?;
    fs::write(dir.join(format!("{RUN}.tmp")), "private")?;
    let point = create(&f.root, &f.base, false)?;
    assert_eq!(unseal(&point)?["format"], "shanhe-local-v2");
    assert_eq!(fs::read_dir(point.join("reports"))?.count(), 1);
    fs::write(&file, "人工修改")?;
    restore(&f.root, &old)?;
    assert_eq!(fs::read_to_string(&file)?, "人工修改");
    restore(&f.root, &point)?;
    restore(&f.root, &point)?;
    let alt = dir.join(format!(
        "{RUN}-recovered-{}.md",
        &digest::sha(text.as_slice())?[..16]
    ));
    assert_eq!(fs::read(&alt)?, text);
    assert_eq!(fs::read_dir(dir)?.count(), 4);
    assert_eq!(fs::read_to_string(&file)?, "人工修改");
    assert_eq!(fs::read_to_string(dir.join("draft.md"))?, "draft");
    assert_eq!(
        fs::read_to_string(f.root.join("summary/index.sqlite"))?,
        "private"
    );
    fs::remove_file(&file)?;
    let again = create(&f.root, &f.base, false)?;
    fs::remove_file(&alt)?;
    restore(&f.root, &again)?;
    assert_eq!(fs::read(&alt)?, text);
    Ok(())
}

#[test]
fn recovered_reports_protected_across_interrupted_installs() -> Result<()> {
    let f = fixture()?;
    let file = report_fixture(&f)?;
    let point = create(&f.root, &f.base, false)?;
    fs::remove_file(&file)?;
    let active = f.root.join(ACTIVE);
    for edit in [false, true] {
        fs::create_dir(&active)?;
        recovery::prepare(&f.root, &point, &active)?;
        assert!(recovery::install(&f.root, &active, Some(1)).is_err());
        assert!(file.is_file());
        if edit {
            fs::write(&file, "崩溃后的人工稿")?;
        }
        recover(&f.root)?;
        if edit {
            assert_eq!(fs::read_to_string(&file)?, "崩溃后的人工稿");
        } else {
            assert!(!file.exists());
        }
    }
    fs::remove_file(&file)?;
    fs::create_dir(&active)?;
    recovery::prepare(&f.root, &point, &active)?;
    fs::write(&file, "恢复期间的新稿")?;
    assert!(recovery::install(&f.root, &active, None).is_err());
    recover(&f.root)?;
    assert_eq!(fs::read_to_string(&file)?, "恢复期间的新稿");
    Ok(())
}

#[test]
fn rollback_reports_stage_code_and_preserves_barrier_until_unlock() -> Result<()> {
    let f = fixture()?;
    let point = create(&f.root, &f.base, false)?;
    let note = f.root.join(PATHS[0]);
    Connection::open(&note)?.execute_batch("INSERT INTO notes VALUES(1,1,'keep',0,0,0,1,NULL)")?;
    let before = fingerprint(&note)?;
    let active = f.root.join(ACTIVE);
    fs::create_dir(&active)?;
    recovery::prepare(&f.root, &point, &active)?;
    assert!(recovery::install(&f.root, &active, Some(1)).is_err());
    let held = OpenOptions::new().read(true).share_mode(0).open(&note)?;
    let error = recover(&f.root).unwrap_err();
    let detail = format!("{error:#}");
    assert!(
        detail.contains("回滚")
            && detail.contains("notes.sqlite")
            && detail.contains("Windows 错误"),
        "{detail}"
    );
    let log = fs::read_to_string(f.root.join(".shanhe-last-rollback-error.txt"))?;
    assert!(
        log.contains("notes.sqlite") && log.contains("尝试 4 次"),
        "{log}"
    );
    assert!(active.exists());
    assert!(create(&f.root, &f.base, false).is_err());
    drop(held);
    recover(&f.root)?;
    assert_eq!(fingerprint(&note)?, before);
    assert!(!active.exists());
    Ok(())
}

#[test]
fn transient_access_denied_retries_but_integrity_failures_do_not() -> Result<()> {
    let mut n = 0;
    recovery::step("测试", Path::new("notes.sqlite"), || {
        n += 1;
        if n == 1 {
            return Err(std::io::Error::from_raw_os_error(5).into());
        }
        Ok(())
    })?;
    assert_eq!(n, 2);
    let mut checks = 0;
    let bad: Result<()> = recovery::step("核验", Path::new("notes.sqlite"), || {
        checks += 1;
        anyhow::bail!("摘要不符")
    });
    assert_eq!(checks, 1);
    assert!(bad.is_err());
    Ok(())
}

fn reseal(point: &Path, manifest: Value) -> Result<()> {
    fs::remove_file(point.join("manifest.json"))?;
    fs::remove_file(point.join("manifest.sha256"))?;
    seal(point, manifest)
}

#[test]
fn reject_tampered_report_paths_and_unsafe_text() -> Result<()> {
    let f = fixture()?;
    let file = report_fixture(&f)?;
    let point = create(&f.root, &f.base, false)?;
    let name = format!("{RUN}.md");
    let report = point.join("reports").join(&name);
    let m = unseal(&point)?;
    for key in [
        format!("../{name}"),
        format!("C:\\{name}"),
        format!("{RUN}-recovered-../x.md"),
        format!("{name}:raw"),
    ] {
        let mut forged = m.clone();
        forged["reports"] = json!({(key):m["reports"][&name]});
        reseal(&point, forged)?;
        assert!(check_restore(&f.root, &point).is_err());
    }
    reseal(&point, m.clone())?;
    let unsafe_text = fs::read_to_string(&file)?.replace("确认测试。", "<script>");
    fs::write(&report, &unsafe_text)?;
    assert!(restore(&f.root, &point).is_err());
    let mut forged = m;
    forged["reports"][&name] = fingerprint(&report)?;
    reseal(&point, forged)?;
    assert!(restore(&f.root, &point).is_err());
    fs::write(&file, &unsafe_text)?;
    let (partial, warning) = create_detailed(&f.root, &f.base, false)?;
    assert!(warning.unwrap().contains("部分成功"));
    let mut listed = unseal(&partial)?;
    assert_eq!(listed["omitted_reports"], json!([name]));
    assert!(listed.get("reports").is_none());
    assert!(!partial.join("reports").exists());
    assert_eq!(fs::read_to_string(&file)?, unsafe_text);
    point_info(&partial, true)?;
    listed["omitted_reports"] = json!(["../unsafe.md"]);
    reseal(&partial, listed)?;
    assert!(check_restore(&f.root, &partial).is_err());
    Ok(())
}

#[test]
fn partial_snapshot_retains_databases_and_valid_reports_through_mirror() -> Result<()> {
    let f = fixture()?;
    let disk = fixture()?;
    let sync = disk.root.join("离线测试目录");
    fs::create_dir(&sync)?;
    drive::configure(&f.root, &f.base, Some(&sync))?;
    let good = report_fixture(&f)?;
    let bad_name = format!("{}.md", RUN.replace("r000001", "r000002"));
    let bad = good.with_file_name(&bad_name);
    fs::write(&bad, "未经验证的手改内容")?;
    let (point, warning) = create_detailed(&f.root, &f.base, true)?;
    assert!(warning.unwrap().contains("部分成功"));
    let (_, _, ids, manifest) = point_info(&point, true)?;
    assert_eq!(ids, vec![0, 1, 2, 3]);
    assert_eq!(manifest["omitted_reports"], json!([bad_name]));
    assert_eq!(manifest["reports"].as_object().unwrap().len(), 1);
    assert!(!manifest.to_string().contains("手改内容"));
    let files = drive::list(&f.root)?;
    assert_eq!(files.len(), 1, "{}", drive::status(&f.root));
    let copy = drive::import(&f.root, &f.root.join("新恢复点"), &files[0])?;
    assert_eq!(unseal(&copy)?, manifest);
    assert!(partial_warning(&copy)?.unwrap().contains("部分成功"));
    fs::remove_file(&good)?;
    restore(&f.root, &copy)?;
    assert!(good.exists());
    assert_eq!(fs::read_to_string(&bad)?, "未经验证的手改内容");
    assert!(!copy.join("reports").join(&bad_name).exists());
    Ok(())
}

#[test]
fn legacy_task_schema_and_rotating_report_points() -> Result<()> {
    let f = fixture()?;
    let tasks = f.root.join(PATHS[2]);
    Connection::open(&tasks)?.execute_batch("DROP TABLE IF EXISTS task_events")?;
    let legacy = create(&f.root, &f.base, false)?;
    assert_eq!(unseal(&legacy)?["format"], "shanhe-local-v1");
    drop(Store::open(&tasks)?);
    Connection::open(&tasks)?.execute_batch("INSERT INTO task_events VALUES(1,'list','id','rev','kind','title','detail',NULL,'observed','at')")?;
    let file = report_fixture(&f)?;
    for day in 1..=8 {
        create_day(&f.root, &f.base, true, &format!("202612{day:02}"))?;
    }
    let points = list(&f.base)?;
    assert_eq!(points.len(), 8);
    restore(&f.root, &legacy)?;
    assert!(file.exists());
    drop(Store::open(&tasks)?);
    restore(&f.root, &points[0])?;
    assert_eq!(
        ro(&tasks)?.query_row("SELECT count(*) FROM task_events", [], |r| r
            .get::<_, usize>(0))?,
        1
    );
    Ok(())
}
#[test]
fn wal_roundtrip_and_allowlist() -> Result<()> {
    let f = fixture()?;
    assert_eq!(
        digest::sha(&b"abc"[..])?,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let note = f.root.join(PATHS[0]);
    let db = Connection::open(&note)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; INSERT INTO notes VALUES(1,1,'saved',0,0,0,1,NULL)")?;
    assert!(f.root.join("notes.sqlite-wal").exists());
    let point = create(&f.root, &f.base, false)?;
    assert_eq!(fs::read_dir(&point)?.count(), 6);
    assert!(!fs::read_to_string(point.join(NAMES[3]))?.contains("token"));
    db.execute_batch("UPDATE notes SET text='newer'")?;
    drop(db);
    check_restore(&f.root, &point)?;
    let session = Profile::tasks_rw(&f.root)?;
    assert!(restore(&f.root, &point).is_err());
    drop(session);
    restore(&f.root, &point)?;
    assert_eq!(
        ro(&note)?.query_row("SELECT text FROM notes", [], |r| r.get::<_, String>(0))?,
        "saved"
    );
    assert_eq!(fs::read_to_string(f.root.join("unrelated"))?, "exclude");
    assert!(!f.root.join(ACTIVE).exists());
    Ok(())
}
#[test]
fn rotation_and_optional_notes() -> Result<()> {
    let f = fixture()?;
    fs::remove_file(f.root.join(PATHS[0]))?;
    let manual = create(&f.root, &f.base, false)?;
    let another = create(&f.root, &f.base, false)?;
    for n in 1..=9 {
        let day = format!("202612{n:02}");
        let p = create_day(&f.root, &f.base, true, &day)?;
        assert_eq!(create_day(&f.root, &f.base, true, &day)?, p);
        assert_eq!(list(&f.base)?[0], p);
    }
    let points = list(&f.base)?;
    assert_eq!(points.len(), 9);
    assert!(points.contains(&manual) && points.contains(&another));
    drop(Notebook::open(f.root.join(PATHS[0]))?);
    restore(&f.root, &manual)?;
    assert!(f.root.join(PATHS[0]).is_file());
    Ok(())
}
#[test]
fn task_review_blocks_partial_backup_until_manual_close() -> Result<()> {
    let f = fixture()?;
    let old = create(&f.root, &f.base, false)?;
    let report = report_fixture(&f)?;
    fs::write(&report, "手改原件")?;
    let path = f.root.join(PATHS[2]);
    pending(&path)?;
    Connection::open(&path)?.execute_batch("UPDATE pending SET state='queued'")?;
    let mut store = Store::open(&path)?;
    let initial = store.claim(0)?.unwrap();
    assert!(!initial.lookup);
    assert!(create_detailed(&f.root, &f.base, false).is_err());
    let lookup = store.claim(16)?.unwrap();
    assert!(lookup.lookup);
    store.receive(
        &lookup,
        404,
        &json!({"api_version":"1","error":{"code":"OPERATION_NOT_FOUND"}}),
        16,
    )?;
    let item = store.pending()?.remove(0);
    assert_eq!(item.state, "review");
    assert!(create_detailed(&f.root, &f.base, false).is_err());
    assert!(check_restore(&f.root, &old).is_err());
    store.settle_missing(&item, None)?;
    drop(store);
    let (point, warning) = create_detailed(&f.root, &f.base, false)?;
    assert!(warning.unwrap().contains("部分成功"));
    check_restore(&f.root, &point)?;
    let review = ro(&point.join(NAMES[2]))?.query_row(
        "SELECT manual_reviews FROM identity_map WHERE k=1",
        [],
        |r| r.get::<_, String>(0),
    )?;
    assert_eq!(
        serde_json::from_str::<Value>(&review)?[0]["operation_id"],
        initial.operation_id
    );
    Ok(())
}

#[test]
fn refuse_pending_on_both_sides_and_corruption() -> Result<()> {
    let f = fixture()?;
    let point = create(&f.root, &f.base, false)?;
    let task = point.join(NAMES[2]);
    pending(&task)?;
    let mut meta = unseal(&point)?;
    meta["files"][NAMES[2]] = fingerprint(&task)?;
    fs::remove_file(point.join("manifest.json"))?;
    fs::remove_file(point.join("manifest.sha256"))?;
    seal(&point, meta)?;
    assert!(restore(&f.root, &point)
        .unwrap_err()
        .to_string()
        .contains("未完成写入"));
    let ok = create(&f.root, &f.base, false)?;
    let corrupt = create(&f.root, &f.base, false)?;
    fs::write(corrupt.join("manifest.json"), "{}")?;
    assert!(restore(&f.root, &corrupt).is_err());
    assert!(!list(&f.base)?.contains(&corrupt));
    let bad = create(&f.root, &f.base, false)?;
    let file = bad.join(NAMES[0]);
    let mut bytes = fs::read(&file)?;
    bytes[0] ^= 1;
    fs::write(file, bytes)?;
    assert!(check_restore(&f.root, &bad).is_err());
    pending(&f.root.join(PATHS[2]))?;
    assert!(create(&f.root, &f.base, false).is_err());
    assert!(restore(&f.root, &ok)
        .unwrap_err()
        .to_string()
        .contains("未完成写入"));
    assert_eq!(
        ro(&f.root.join(PATHS[2]))?
            .query_row("SELECT count(*) FROM pending", [], |r| r.get::<_, usize>(0))?,
        1
    );
    Ok(())
}
#[test]
fn rollback_and_recover_interrupted_install() -> Result<()> {
    let f = fixture()?;
    let point = create(&f.root, &f.base, false)?;
    let note = f.root.join(PATHS[0]);
    Connection::open(&note)?
        .execute_batch("INSERT INTO notes VALUES(1,1,'protect',0,0,0,1,NULL)")?;
    let before = fingerprint(&note)?;
    assert!(recovery::restore_inner(&f.root, &point, Some(2))
        .unwrap_err()
        .to_string()
        .contains("已回滚"));
    assert_eq!(fingerprint(&note)?, before);
    let active = f.root.join(ACTIVE);
    fs::create_dir(&active)?;
    recovery::prepare(&f.root, &point, &active)?;
    assert!(recovery::install(&f.root, &active, Some(1)).is_err());
    assert_ne!(fingerprint(&note)?, before);
    assert!(create(&f.root, &f.base, false).is_err());
    recover(&f.root)?;
    recover(&f.root)?;
    assert_eq!(fingerprint(&note)?, before);
    Ok(())
}

#[test]
fn preserve_uncheckpointed_wal_through_interruption() -> Result<()> {
    let f = fixture()?;
    let point = create(&f.root, &f.base, false)?;
    let note = f.root.join(PATHS[0]);
    let wal = f.root.join("notes.sqlite-wal");
    // Model a closed process whose last commit exists only in the WAL.
    let db = Connection::open(&note)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; INSERT INTO notes VALUES(1,1,'wal-only',0,0,0,1,NULL)")?;
    let pair = (fs::read(&note)?, fs::read(&wal)?);
    drop(db);
    fs::write(&note, &pair.0)?;
    fs::write(&wal, &pair.1)?;
    let active = f.root.join(ACTIVE);
    fs::create_dir(&active)?;
    recovery::prepare(&f.root, &point, &active)?;
    assert!(recovery::install(&f.root, &active, Some(1)).is_err());
    assert!(!wal.exists());
    recover(&f.root)?;
    assert_eq!(fs::read(&wal)?, pair.1);
    assert_eq!(fs::read(&note)?, pair.0);
    assert_eq!(
        ro(&note)?.query_row("SELECT text FROM notes", [], |r| r.get::<_, String>(0))?,
        "wal-only"
    );
    restore(&f.root, &point)?;
    assert!(!wal.exists());
    assert_eq!(
        ro(&note)?.query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, usize>(0))?,
        0
    );
    Ok(())
}
