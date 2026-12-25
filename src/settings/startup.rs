//! Only the current user's named shortcut is managed, never another startup entry.
use super::*;
use std::os::windows::fs::OpenOptionsExt;
use windows::Win32::UI::Shell::*;

const LABEL: &str = "狸狸通讯社 · 登录后自动启动";

pub(super) fn instance(root: &Path) -> Result<Option<fs::File>> {
    fs::create_dir_all(root)?;
    match fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(root.join("office-instance.lock"))
    {
        Ok(handle) => Ok(Some(handle)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) struct Shortcut {
    pub(super) path: PathBuf,
    pub(super) exe: PathBuf,
}

impl Shortcut {
    pub(super) unsafe fn current() -> Result<Self> {
        let folder = SHGetKnownFolderPath(&FOLDERID_Startup, KF_FLAG_DEFAULT, None)?;
        let name = folder.to_string();
        CoTaskMemFree(Some(folder.0.cast()));
        Ok(Self {
            path: PathBuf::from(name?).join("狸狸通讯社.lnk"),
            exe: std::env::current_exe()?,
        })
    }

    // Never resolve or execute the target to inspect it.
    pub(super) unsafe fn enabled(&self) -> anyhow::Result<bool> {
        match fs::symlink_metadata(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
            Ok(m) => anyhow::ensure!(m.is_file(), "启动项不是普通快捷方式"),
        }
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file: IPersistFile = link.cast()?;
        file.Load(&HSTRING::from(self.path.as_path()), STGM_READ)?;
        let mut desc = [0; 128];
        let mut target = [0; 1024];
        let mut arguments = [0; 512];
        link.GetDescription(&mut desc)?;
        link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        link.GetArguments(&mut arguments)?;
        let text = |s: &[u16]| {
            String::from_utf16_lossy(&s[..s.iter().position(|v| *v == 0).unwrap_or(s.len())])
        };
        anyhow::ensure!(
            text(&desc) == LABEL && arguments[0] == 0 && Path::new(&text(&target)) == self.exe,
            "启动目录已有其他同名快捷方式，未改动"
        );
        Ok(true)
    }

    pub(super) unsafe fn set(&self, on: bool) -> anyhow::Result<()> {
        if self.enabled()? == on {
            return Ok(());
        }
        if on {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(self.exe.as_path()))?;
            link.SetWorkingDirectory(&HSTRING::from(
                self.exe
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("程序目录无效"))?,
            ))?;
            link.SetDescription(&HSTRING::from(LABEL))?;
            let file: IPersistFile = link.cast()?;
            file.Save(&HSTRING::from(self.path.as_path()), true)?;
        } else {
            fs::remove_file(&self.path)?;
        }
        anyhow::ensure!(self.enabled()? == on, "启动项验证失败");
        Ok(())
    }
}
