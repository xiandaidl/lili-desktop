//! Durable, non-overwriting marker. A damaged marker still blocks this card.
use super::{field, isolation, Value, LOCAL, UNKNOWN};
use std::{fs, io::Write, path::Path};
use windows::{
    core::HSTRING,
    Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH},
};

const DAMAGED: &str =
    "此卡的提交记录损坏，已禁止再次提交。请先在钉钉和工作台核对处理结果，再联系维护人员核查记录。";

// Same directory, no MOVEFILE_REPLACE_EXISTING and no copy fallback.
fn publish(from: &Path, to: &Path) -> windows::core::Result<()> {
    unsafe {
        MoveFileExW(
            &HSTRING::from(from.as_os_str()),
            &HSTRING::from(to.as_os_str()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
}

pub(super) fn read(path: &Path) -> Result<Option<Value>, String> {
    let quarantine = path.with_extension("damaged");
    if quarantine.try_exists().map_err(|_| LOCAL)? {
        return Err(DAMAGED.into());
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(UNKNOWN.into()),
    };
    let valid = serde_json::from_slice::<Value>(&bytes).ok().filter(|r| {
        field(r, "epoch").is_some()
            && field(r, "key").is_some_and(|s| s.len() >= 16 && isolation::valid_id(s))
            && match field(r, "action") {
                Some("category") => field(r, "category_code").is_some(),
                Some("reply" | "ignore" | "todo" | "ignore-low") => true,
                _ => false,
            }
    });
    if valid.is_none() {
        // If moving fails the original remains in place. Neither file permits a POST.
        let _ = publish(path, &quarantine);
        return Err(DAMAGED.into());
    }
    Ok(valid)
}

pub(super) fn save(path: &Path, record: &Value) -> Result<(), String> {
    let suffix = windows::core::GUID::new().map_err(|_| LOCAL)?.to_u128();
    let temp = path.with_extension(format!("{suffix:032x}.tmp"));
    let mut f = fs::File::create_new(&temp).map_err(|_| LOCAL)?;
    let flushed = f
        .write_all(record.to_string().as_bytes())
        .and_then(|_| f.sync_all());
    drop(f);
    let result = (|| {
        flushed.map_err(|_| LOCAL)?;
        if path
            .with_extension("damaged")
            .try_exists()
            .map_err(|_| LOCAL)?
        {
            return Err(DAMAGED);
        }
        publish(&temp, path).map_err(|_| LOCAL)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(str::to_owned)
}
