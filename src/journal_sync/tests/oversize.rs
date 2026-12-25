use super::*;

fn page(n: usize) -> Reply {
    Reply {
        code: 200,
        body: serde_json::from_str(&wire(n).2).unwrap(),
        retry: 0,
        oversized: false,
    }
}

fn overflow() -> Reply {
    Reply {
        code: 200,
        body: V::Null,
        retry: 0,
        oversized: true,
    }
}

#[test]
fn smaller_pages_retry_same_snapshot_and_delta_cursor() -> Result<()> {
    let mut db = fresh();
    let pause = AtomicBool::new(false);
    let mut replies = [page(1), overflow(), page(2), overflow(), page(3)].into_iter();
    let mut urls = Vec::new();
    let status = sync(&mut db, &pause, 8, 3, |url| {
        urls.push(url.to_owned());
        Ok(replies.next().unwrap())
    })?;
    assert_eq!(status, Status::More);
    assert!(replies.next().is_none());
    assert!(urls[1].contains("/snapshot?limit=8&cursor="));
    assert_eq!(urls[2], urls[1].replace("limit=8", "limit=4"));
    assert!(urls[3].contains("/changes?limit=4&cursor="));
    assert_eq!(urls[4], urls[3].replace("limit=4", "limit=2"));
    assert!(db.pending()?.is_none());
    assert_eq!(db.committed()?.unwrap().cursor, page(3).body["next_cursor"].as_str().unwrap());
    Ok(())
}

#[test]
fn oversized_one_stops_without_losing_stage_or_live_cursor() -> Result<()> {
    let mut db = fresh();
    let pause = AtomicBool::new(false);
    for n in [1, 2] {
        let after = db.pending()?.map(|(_, p)| p.cursor);
        db.p1_snapshot(after.as_deref(), &page(n).body)?;
        let live = db.committed()?;
        let staged = db.pending()?;
        let mut urls = Vec::new();
        let status = sync(&mut db, &pause, 50, 1, |url| {
            urls.push(url.to_owned());
            Ok(overflow())
        })?;
        assert_eq!(status, Status::Oversized);
        assert_eq!(status.delay(), None);
        assert!(status.display(true).contains("8 MiB"));
        assert_eq!(urls.len(), 6);
        for (url, limit) in urls.iter().zip([50, 25, 12, 6, 3, 1]) {
            assert_eq!(*url, urls[0].replace("limit=50", &format!("limit={limit}")));
        }
        assert_eq!(db.committed()?, live);
        assert_eq!(db.pending()?, staged);
    }
    Ok(())
}

#[test]
fn network_errors_and_backoff_do_not_shrink_pages() -> Result<()> {
    let mut db = fresh();
    let pause = AtomicBool::new(false);
    let mut calls = 0;
    let status = sync(&mut db, &pause, 50, 12, |_| {
        calls += 1;
        anyhow::bail!("test offline")
    })?;
    assert_eq!(status, Status::Unavailable);
    assert_eq!(calls, 1);
    let mut replies = [
        overflow(),
        Reply { code: 429, retry: 300, body: V::Null, oversized: false },
    ].into_iter();
    let status = sync(&mut db, &pause, 50, 12, |_| Ok(replies.next().unwrap()))?;
    assert_eq!(status, Status::Backoff(300));
    assert!(db.committed()?.is_none() && db.pending()?.is_none());
    Ok(())
}

#[test]
fn winhttp_exact_cap_and_one_byte_over() -> Result<()> {
    for (limit, oversized) in [(4, false), (3, true)] {
        let (login, handle) = server(vec![(200, String::new(), "null".to_owned())]);
        let req = Request::open(&login.site.host, login.site.port, "/api/v1/sync/snapshot", None, "GET", true)?;
        assert_eq!(req.send(Some(&login.headers))?, 200);
        let result = req.page_body(limit, &AtomicBool::new(false));
        if oversized {
            assert_eq!(result.unwrap_err(), std::io::ErrorKind::FileTooLarge);
        } else {
            assert_eq!(result.unwrap().as_slice(), b"null");
        }
        handle.join().unwrap();
    }
    Ok(())
}
