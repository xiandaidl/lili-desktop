use super::*;
use crate::isolation::{Area, Profile};
use shanhe_archive::{notes::Notebook, tasks::Store, Archive};
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn sandbox() -> Temp {
    let dir = std::env::temp_dir().join(format!(
        "shanhe-center-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    Temp(dir)
}
#[test]
fn startup_single_instance_releases_on_exit() -> anyhow::Result<()> {
    let dir = sandbox();
    let first = startup::instance(&dir.0)?.unwrap();
    assert!(startup::instance(&dir.0)?.is_none());
    drop(first);
    assert!(startup::instance(&dir.0)?.is_some());
    Ok(())
}

#[test]
fn startup_shortcut_roundtrip_and_foreign_link_protection() -> anyhow::Result<()> {
    let dir = sandbox();
    let path = dir.0.join("狸狸通讯社.lnk");
    let mut link = startup::Shortcut { path: path.clone(), exe: std::env::current_exe()? };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        struct Com;
        impl Drop for Com {
            fn drop(&mut self) { unsafe { CoUninitialize() }; }
        }
        let _guard = Com;
        assert!(!link.enabled()?);
        link.set(true)?;
        link.set(true)?;
        assert!(link.enabled()?);
        let saved = fs::read(&path)?;
        link.exe = dir.0.join("other.exe");
        assert!(link.set(false).is_err());
        assert_eq!(fs::read(&path)?, saved);
        link.exe = std::env::current_exe()?;
        link.set(false)?;
        assert!(!path.exists());
        fs::write(&path, b"foreign")?;
        assert!(link.set(true).is_err());
        assert_eq!(fs::read(&path)?, b"foreign");
    }
    Ok(())
}
#[test]
fn private_prefs_roundtrip() -> anyhow::Result<()> {
    let dir = sandbox();
    let r = &dir.0;
    let mut pref = Preferences::default();
    assert_eq!(Preferences::read(r), pref);
    pref.center = false;
    pref.weather = Mode::Cache;
    pref.write(r)?;
    assert_eq!(Preferences::read(r), pref);
    pref.follow = false;
    pref.weather = Mode::Manual;
    pref.write(r)?;
    assert_eq!(Preferences::read(r), pref);
    assert_eq!(destination(r), r.join("backups"));
    replace(r, DEST, "../other")?;
    assert_eq!(destination(r), r.join("backups"));
    assert!(!requested());
    Ok(())
}
#[test]
fn diary_scope_and_incomplete_sources() -> anyhow::Result<()> {
    let dir = sandbox();
    let r = &dir.0;
    let mut s = crate::codex_diary::Scope::read(r).unwrap();
    assert!(!s.paused && s.excluded.is_empty());
    s.excluded.insert(r"d:\work".into());
    s.save(r).unwrap();
    assert_eq!(s, crate::codex_diary::Scope::read(r).unwrap());
    assert!(data::scope_label(r).contains("1 个目录"));
    s.paused = true;
    s.save(r).unwrap();
    assert!(data::scope_label(r).contains("暂停"));
    fs::write(r.join("codex-diary-projects.json"), "bad")?;
    assert!(crate::codex_diary::Scope::read(r).is_err());
    assert!(data::summary(r, None).contains("消息 —"));
    assert!(!r.join("notes.sqlite").exists());
    Ok(())
}
#[test]
fn daily_and_manual_from_settings() -> anyhow::Result<()> {
    let dir = sandbox();
    let root = &dir.0;
    let mut c = Center::at(root.clone());
    let mut live = diagnostics::Live::default();
    let feed = bridge::Feed::default();
    drop(Archive::open(
        &Profile::readonly(root, Area::Archive)?.path,
    )?);
    drop(Store::open(&Profile::tasks_rw(root)?.path)?);
    drop(Notebook::open(root.join("notes.sqlite"))?);
    c.prefs.write(root)?;
    live.scene.conditions.locked = true;
    unsafe {
        c.tick(true, live, &feed, true);
    }
    assert!(c.job.is_none());
    live.scene.conditions.locked = false;
    let wait = |c: &mut Center| {
        for _ in 0..500 {
            unsafe {
                c.tick(true, live, &feed, true);
            }
            if c.job.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("backup timed out")
    };
    wait(&mut c);
    assert_eq!(c.points.len(), 1, "{}", c.status);
    assert!(c.summary.contains("随笔 0"));
    assert!(c.summary.contains("任务 —"));
    assert_eq!(c.daily, local_day());
    c.next = Instant::now();
    wait(&mut c);
    assert_eq!(c.points.len(), 1);
    c.run_job(Some(false));
    wait(&mut c);
    assert_eq!(c.points.len(), 2);
    assert!(page::point_label(&c.points[0]).contains("手动"));
    assert!(page::point_label(&c.points[1]).contains("自动"));
    Ok(())
}
#[test]
fn wechat_settings_and_tray_routes() -> anyhow::Result<()> {
    use crate::wechat::{self,ui::test_window};
    let dir=sandbox();
    let path=dir.0.join("fixture.sqlite");
    let mut db=wechat::Store::open(&path)?;
    wechat::seed(&mut db)?;
    db.follow(&db.contacts()?[0].id,false)?;
    wechat::FIXTURE.with(|cell|*cell.borrow_mut()=Some(path));
    let mut c=Center::at(dir.0.clone());
    let live=diagnostics::Live::default();
    let mut feed=bridge::Feed::default();
    let mut tools=panels::Panels::default();
    let mut dock=None;
    unsafe {
        c.page=Some(Page::new()?);
        c.draw(live,&feed,true);
        let h=c.page.as_ref().unwrap().h;
        let mut rc=RECT::default();
        GetClientRect(h,&mut rc)?;
        let owner=HWND::default();
        let mut send=|hwnd,message,xy|c.event(&MSG{hwnd,message,lParam:LPARAM(xy),..Default::default()},owner,live,&mut feed,&mut dock,&mut tools);
        for (x,blocked,n) in [(380,false,2),(496,true,1)] {
            let xy=((25*rc.bottom/554)<<16)|(x*rc.right/686);
            for event in [WM_LBUTTONDOWN,WM_LBUTTONUP]{assert!(send(h,event,xy as isize));}
            let (panel,b,count)=test_window().unwrap();
            assert_eq!((b,count),(blocked,n));
            assert!(!IsWindowVisible(panel).as_bool());
        }
        assert!(send(owner,OPEN_CHATS,0));
        let (panel,blocked,n)=test_window().unwrap();
        assert!(!blocked && n==2);
        DestroyWindow(panel)?;
        assert!(test_window().is_none());
        assert!(!db.enabled()?);
    }
    wechat::FIXTURE.with(|cell|cell.borrow_mut().take());
    Ok(())
}
#[test]
fn offline_settings_window() -> anyhow::Result<()> {
    let dir = sandbox();
    let mut c = Center::at(dir.0.clone());
    let mut live = diagnostics::Live::default();
    live.follow = true;
    let mut feed = bridge::Feed::default();
    feed.weather.select(Mode::Cache);
    c.points = vec![
        "SHYJ-manual-20261224-01798005600000000000".into(),
        "SHYJ-daily-20261223-01797919200000000000".into(),
    ];
    c.status = format!("已校验 · {}", page::point_label(&c.points[0]));
    c.summary="消息 312    随笔 16    任务 52      /      数据库 6.4 MB    备份 28.2 MB".into();
    c.base = PathBuf::from(r"C:\Users\Demo\AppData\Local\LiliDesktop\backups");
    unsafe {
        c.page = Some(Page::new()?);
        c.draw(live, &feed, true);
        let h = c.page.as_ref().unwrap().h;
        if std::env::var_os("SHANHE_SETTINGS_PROOF").is_some() {
            fs::create_dir_all("out")?;
            panels::capture(h, Path::new("out/settings-028.bmp"), true)?;
        }
        let mut dock = None;
        let mut tools = panels::Panels::default();
        for key in [9, 13, 27] {
            assert!(c.event(
                &MSG {
                    hwnd: h,
                    message: WM_KEYDOWN,
                    wParam: WPARAM(key),
                    ..Default::default()
                },
                HWND::default(),
                live,
                &mut feed,
                &mut dock,
                &mut tools
            ));
        }
        assert!(!c.prefs.center);
        assert!(!Preferences::read(&dir.0).center);
        assert!(c.page.is_none());
    }
    Ok(())
}
