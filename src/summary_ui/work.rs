//! A manual report may omit an authorized source. This marker never grants
//! access and is deliberately separate from scheduled reports and consent.
use anyhow::{Context, Result};
use std::{fs, io::ErrorKind, path::PathBuf};

#[cfg(not(test))]
use super::engine::work_enabled as authorized;
#[cfg(test)]
use super::tests::{authorized, preference_root};

#[cfg(not(test))]
fn preference_root() -> Result<PathBuf> {
    anyhow::ensure!(crate::PRODUCTION, "仅正式版支持保存手动总结选项。");
    Ok(crate::settings::root()?)
}

fn marker() -> Result<PathBuf> {
    Ok(preference_root()?.join("manual-summary-exclude-work-wechat-v1.flag"))
}

pub(super) fn selected() -> bool {
    // If the preference cannot be read, do not include this source implicitly.
    authorized() && marker().is_ok_and(|p| matches!(p.try_exists(), Ok(false)))
}

pub(super) fn choose(on: bool) -> Result<()> {
    anyhow::ensure!(
        authorized(),
        "工作微信未授权。请先在「工作微信授权设置」中开启。"
    );
    let path = marker()?;
    let result = if on {
        fs::remove_file(path).or_else(|e| {
            if e.kind() == ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        })
    } else {
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .map(|_| ())
            .or_else(|e| {
                if e.kind() == ErrorKind::AlreadyExists {
                    Ok(())
                } else {
                    Err(e)
                }
            })
    };
    result.context("未能保存手动总结的工作微信选项，请重试。")
}
