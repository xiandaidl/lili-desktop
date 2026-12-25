use super::*;
use windows::Win32::UI::Shell::*;
pub(crate) struct Tray(NOTIFYICONDATAW, Option<Instant>);
impl Tray {
    pub unsafe fn new(h: HWND) -> Result<Self> {
        let icon = CreateIconFromResourceEx(
            include_bytes!("../../美术资源/小狸/灵动岛-v02/交付/PNG-48/idle.png"),
            true,
            0x30000,
            32,
            32,
            LR_DEFAULTCOLOR,
        )?;
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: h,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: icon,
            ..Default::default()
        };
        for (a, b) in data
            .szTip
            .iter_mut()
            .zip("狸狸通讯社 · 设置中心".encode_utf16())
        {
            *a = b;
        }
        let mut t = Self(data, None);
        t.install();
        Ok(t)
    }
    unsafe fn install(&mut self) {
        // Explorer may still be starting at sign-in. Reuse one icon and the existing timer.
        let ready = Shell_NotifyIconW(NIM_ADD, &self.0).as_bool()
            || Shell_NotifyIconW(NIM_MODIFY, &self.0).as_bool();
        self.1 = if ready {
            None
        } else {
            Some(Instant::now() + Duration::from_secs(5))
        };
        let _ = SetPropW(
            self.0.hWnd,
            w!("Shanhe.Office.Tray"),
            HANDLE(usize::from(ready) as _),
        );
    }
    pub unsafe fn retry(&mut self) {
        if self.1.is_some_and(|at| Instant::now() >= at) {
            self.install();
        }
    }
    pub unsafe fn handle(&mut self, h: HWND, reload: bool, button: usize) {
        if reload {
            self.install();
            return;
        }
        let msg = match button as u32 {
            WM_LBUTTONUP => OPEN_SETTINGS,
            WM_RBUTTONUP => {
                let mut pos = POINT::default();
                if GetCursorPos(&mut pos).is_err() {
                    return;
                }
                let Ok(menu) = CreatePopupMenu() else {
                    return;
                };
                let _ = AppendMenuW(menu, MF_STRING, 1, w!("狸狸通讯社 · 设置中心"));
                let _ = AppendMenuW(menu, MF_STRING, 6, w!("工作总结…"));
                let _ = AppendMenuW(menu, MF_STRING, 5, w!("微信私聊记录"));
                let _ = AppendMenuW(menu, MF_STRING, 2, w!("性能诊断"));
                let startup = startup::Shortcut::current()
                    .ok()
                    .and_then(|s| s.enabled().ok().map(|v| (s, v)));
                let flags = match &startup {
                    Some((_, true)) => MF_CHECKED,
                    Some((_, false)) => MF_UNCHECKED,
                    None => MF_GRAYED,
                };
                let _ = AppendMenuW(menu, MF_STRING | flags, 4, w!("开机自动启动"));
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(menu, MF_STRING, 3, w!("退出狸狸通讯社"));
                let _ = SetForegroundWindow(h);
                let choice = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    pos.x,
                    pos.y,
                    0,
                    h,
                    None,
                )
                .0;
                let _ = DestroyMenu(menu);
                let _ = PostMessageW(h, WM_NULL, WPARAM(0), LPARAM(0));
                match choice {
                    1 => OPEN_SETTINGS,
                    5 => OPEN_CHATS,
                    6 => crate::OPEN_SUMMARY,
                    2 => OPEN_DIAG,
                    3 => EXIT_APP,
                    4 => {
                        if let Some((shortcut, enabled)) = startup {
                            if let Err(e) = shortcut.set(!enabled) {
                                warn(h, &format!("未能更改开机启动设置。\n{e}"));
                            }
                        }
                        return;
                    }
                    _ => return,
                }
            }
            _ => return,
        };
        let _ = PostMessageW(h, msg, WPARAM(0), LPARAM(0));
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = RemovePropW(self.0.hWnd, w!("Shanhe.Office.Tray"));
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.0);
            let _ = DestroyIcon(self.0.hIcon);
        }
    }
}
