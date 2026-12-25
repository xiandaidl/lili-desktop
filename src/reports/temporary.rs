//! Only model-bound attempts enter this ledger. Offline packages and user
//! drafts have no cleanup lease. Completed reports release theirs on commit.
use super::*;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use windows::Win32::{
    Foundation::{BOOLEAN, HANDLE},
    Storage::FileSystem::{FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO},
};

/// The writer supplies the bytes it actually produced, never a later reread of
/// a user-editable output file. This is called outside the publication transaction.
pub(crate) fn record_generated(target: &Path, text: &str) -> Result<()> {
    let output = target.parent().context("缺少报告目录")?;
    let id = output
        .file_name()
        .and_then(|v| v.to_str())
        .context("缺少报告编号")?;
    let base = output
        .parent()
        .and_then(Path::parent)
        .context("缺少总结目录")?;
    ensure!(
        is_valid_id(id) && target == base.join("output").join(id).join("report.md"),
        "无效的总结输出路径"
    );
    normal(base, true)?;
    let db = Connection::open_with_flags(
        index_path(base)?,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF;")?;
    db.execute(
        "UPDATE online_pending SET output_sha=?1 WHERE id=?2 AND output_sha IS NULL",
        params![sha(text)?, id],
    )?;
    Ok(())
}

// Pin identity and prohibit concurrent edits from the digest check through
// removal. A renamed replacement cannot be unlinked via a stale pathname.
fn withdraw(path: &Path, expected: &str) -> Result<()> {
    const READ_DELETE: u32 = 0x8000_0000 | 0x0001_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let file = match OpenOptions::new()
        .access_mode(READ_DELETE)
        .share_mode(0)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    if meta.file_attributes() & 0x400 != 0
        || !meta.is_file()
        || meta.len() > MAX_INPUT as u64
        || digest::sha(&file)? != expected
    {
        return Ok(());
    }
    let info = FILE_DISPOSITION_INFO {
        DeleteFile: BOOLEAN(1),
    };
    // SAFETY: file owns a live exclusive handle, info has the documented
    // structure and remains alive until this synchronous call returns.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of_val(&info) as u32,
        )?;
    }
    Ok(())
}

fn discard(db: &Connection, base: &Path, id: &str) -> Result<()> {
    ensure!(is_valid_id(id), "临时报告编号无效");
    let item = db
        .query_row(
            "SELECT r.digest,r.manifest,r.task,p.output_sha FROM online_pending p
            JOIN runs r ON r.id=p.id WHERE p.id=?1 AND r.report IS NULL",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((digest, manifest, task, output)) = item else {
        return Ok(());
    };
    for (folder, files) in [
        (
            "input",
            vec![
                ("materials.md", digest),
                ("manifest.json", manifest),
                ("task.md", task),
            ],
        ),
        (
            "output",
            output.into_iter().map(|hash| ("report.md", hash)).collect(),
        ),
    ] {
        let parent = base.join(folder);
        let dir = parent.join(id);
        if !parent.try_exists()? {
            continue;
        }
        normal(&parent, true)?;
        if !dir.try_exists()? {
            continue;
        }
        normal(&dir, true)?;
        for (name, expected) in files {
            withdraw(&dir.join(name), &expected)?;
        }
        // Never recursively remove files. Unregistered or edited content stays.
        let _ = fs::remove_dir(&dir);
    }
    db.execute("DELETE FROM online_pending WHERE id=?1", [id])?;
    Ok(())
}

pub(super) fn attempt<T>(
    db: &mut Connection,
    base: &Path,
    id: &str,
    job: impl FnOnce(&mut Connection) -> Result<T>,
) -> Result<T> {
    let result = job(db);
    if result.is_err() && discard(db, base, id).is_err() {
        return result.context("本轮未完成，临时文件仍在使用，下次整理时重试清理");
    }
    result
}

/// All writing entry points hold the desktop's serial report lock. A lease
/// left here belongs to an interrupted attempt, not an active generator.
pub(super) fn recover(db: &Connection, base: &Path) -> Result<()> {
    let mut stmt = db.prepare("SELECT id FROM online_pending")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for id in ids {
        // A locked or redirected item remains pending for a later pass.
        let _ = discard(db, base, &id);
    }
    Ok(())
}
