use super::*;
use crate::backup::drive;
use anyhow::{ensure, Result as AppResult};
use windows::Win32::UI::Shell::ShellExecuteW;

unsafe fn menu(h: HWND, hint: &str, items: &[&str]) -> AppResult<Option<usize>> {
    let m = CreatePopupMenu()?;
    let result = (|| -> AppResult<Option<usize>> {
        AppendMenuW(
            m,
            MF_STRING | MF_DISABLED,
            0,
            &HSTRING::from(hint.replace('&', "&&")),
        )?;
        AppendMenuW(m, MF_SEPARATOR, 0, None)?;
        for (i, label) in items.iter().enumerate() {
            AppendMenuW(
                m,
                MF_STRING,
                i + 1,
                &HSTRING::from(label.replace('&', "&&")),
            )?;
        }
        let mut r = RECT::default();
        GetWindowRect(h, &mut r)?;
        let n = TrackPopupMenu(
            m,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            (r.left + r.right) / 2,
            (r.top + r.bottom) / 2,
            0,
            h,
            None,
        )
        .0;
        Ok((n as usize).checked_sub(1).filter(|i| *i < items.len()))
    })();
    let _ = DestroyMenu(m);
    result
}
unsafe fn open(h: HWND, path: &Path) -> AppResult<()> {
    let ok = ShellExecuteW(
        h,
        w!("open"),
        &HSTRING::from(path.as_os_str()),
        None,
        None,
        SW_SHOWNORMAL,
    );
    ensure!(ok.0 as usize > 32, "无法打开，请检查本机文件关联。");
    Ok(())
}
unsafe fn confirm(h: HWND, title: &str, text: &str) -> bool {
    crate::confirm::ask(
        h,
        &HSTRING::from(text),
        &HSTRING::from(title),
        MB_ICONQUESTION | MB_YESNO | MB_DEFBUTTON2,
    ) == IDYES
}
impl Center {
    pub(super) unsafe fn edit_lines(&self, h: HWND) -> AppResult<()> {
        open(h, &crate::actor::prepare_lines(&self.root)?)
    }
    pub(super) unsafe fn report_menu(&mut self, h: HWND) -> AppResult<()> {
        let active = self.reports.active;
        let work = crate::wechat::summary_enabled(&self.root);
        let head = format!(
            "{} · GPT-6.3-Astra · {}",
            if active { "已开启" } else { "自动总结" },
            self.reports.status
        );
        let items = [
            if active {
                "关闭自动总结"
            } else {
                "开启自动总结…"
            },
            "核对并补跑到期报告",
            "周期与取材说明",
            "刷新历史目录",
            if work {
                "工作微信 · 已纳入，点此关闭"
            } else {
                "工作微信 · 未纳入，点此开启…"
            },
        ];
        match menu(h, &head, &items)? {
            Some(0) => {
                if !active && !confirm(h,"从今天开始自动总结？","日记摘录将经本机登录的 Codex 发送给 GPT-6.3-Astra，使用你的账号额度。材料包括钉钉（含已忽略）、待办、本机允许的 Codex 活动及勾选的随笔。若已单独开启工作微信，也会发送匿名工作沟通线索。自动脱敏可能遗漏姓名或业务信息。只选完整周期，等待同步后运行。可随时关闭，已发出的请求无法撤回。\n\n确认启用？"){return Ok(())}
                crate::automatic::enable(&self.root, !active)?;
                if active {
                    crate::automatic::cancel();
                }
                self.reports.active = !active;
                self.reports.retry = !active;
                self.reports.status = if active {
                    "已关闭".into()
                } else {
                    "等待同步后检查".into()
                };
            }
            Some(1) => {
                ensure!(active, "请先开启自动总结。");
                ensure!(self.reports.job.is_none(), "本轮还在进行。");
                self.reports.retry = true;
                self.reports.status = "等待同步后检查".into();
            }
            Some(2) => {
                let (start, terms) = crate::automatic::load(&self.root)?;
                let mut msg=format!("起始日  {}\n北京时间。Windows 计划任务和桌面共用同一检查，错过后在桌面运行时补跑。仅完整周期纳入。\n日报  次日 08:00    周报  周一 08:30    月报  1 日 09:00\n学期  结束次日 09:30    年报  次年 1 月 2 日 10:00\n\n请在工作日记填入学期起止日期，在「工作总结」登记或取消。",start.as_deref().unwrap_or("未启用"));
                for (a, b) in terms {
                    msg.push_str(&format!("\n{a} 至 {b}"))
                }
                crate::confirm::ask(h, &HSTRING::from(msg), w!("工作总结"), MB_OK);
            }
            Some(4) => {
                if !work && !confirm(h,"将工作微信纳入总结？","仅使用所选日期内、记录时已归为工作的私聊，排除日常和当前不关注的联系人。会用代号区分联系人，仅提取双方的话题、沟通意图和时间词，不附聊天原文。\n\n手动准备的材料保存在本机。若另行开启自动总结，这些线索会提交给在线 Codex。关闭后将停止后续取材，已生成的文件仍保留。\n\n确认纳入工作微信？"){return Ok(())}
                crate::wechat::set_summary_enabled(&self.root, !work)?;
                self.reports.retry = active;
                crate::confirm::ask(
                    h,
                    if work {
                        w!("已停止纳入工作微信。原有记录与已生成的报告保留。")
                    } else if active {
                        w!("工作微信已纳入手动和自动总结。")
                    } else {
                        w!("已纳入工作总结。自动总结仍关闭，可从工作日记手动准备材料。")
                    },
                    w!("工作微信"),
                    MB_OK,
                );
            }
            Some(3) => {
                let _guard = crate::automatic::SERIAL
                    .try_lock()
                    .map_err(|_| anyhow::anyhow!("正在汇总，请稍后重试。"))?;
                crate::reports::rebuild_history(&self.root).map_err(anyhow::Error::msg)?;
                open(h, &self.root.join("summary/history.md"))?;
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) unsafe fn drive_menu(&mut self, h: HWND) -> AppResult<()> {
        use windows::Win32::UI::Shell::*;
        let selected = menu(
            h,
            &drive::status(&self.root),
            &[
                "选择 Google Drive 同步文件夹…",
                "打开加密目录",
                "从加密文件导入恢复点…",
                "关闭同步盘备份",
            ],
        )?;
        match selected {
            Some(0) => {
                let dlg: IFileOpenDialog =
                    CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                dlg.SetOptions(
                    FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR,
                )?;
                dlg.SetTitle(w!("请选择私人同步目录，将在其中创建 Shanhe-Encrypted"))?;
                if dlg.Show(h).is_err() {
                    return Ok(());
                }
                let v = dlg.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let path = v.to_string();
                CoTaskMemFree(Some(v.0.cast()));
                let folder = PathBuf::from(path?);
                if confirm(h,"开启加密备份？",&format!("今后的本机备份将额外加密写入\n{}\n\n仅保证当前 Windows 设备和用户可解密。本机原备份仍未加密。远端同步由 Google Drive 客户端负责，旧加密文件不会自动清理。\n确认并立即备份？",folder.display())){
                    drive::configure(&self.root,&self.base,Some(&folder))?;
                    self.run_job(Some(false));
                }
            }
            Some(1) => open(
                h,
                &drive::folder(&self.root)?.ok_or_else(|| anyhow::anyhow!("请先选择同步目录"))?,
            )?,
            Some(2) => {
                let files = drive::list(&self.root)?;
                ensure!(!files.is_empty(), "未发现可用加密备份。");
                let names = files
                    .iter()
                    .map(|p| p.file_name().and_then(|s| s.to_str()).unwrap_or("—"))
                    .collect::<Vec<_>>();
                if let Some(i) = menu(h, "仅添加本机恢复点，不覆盖当前数据", &names)?
                {
                    let (root, base, file) =
                        (self.root.clone(), self.base.clone(), files[i].clone());
                    self.drive_job = Some(
                        std::thread::Builder::new()
                            .name("office-decrypt".into())
                            .spawn(move || drive::import(&root, &base, &file))?,
                    );
                    self.status = "校验并导入恢复点…".into();
                }
            }
            Some(3) => {
                drive::configure(&self.root, &self.base, None)?;
                self.status = "同步盘备份已关闭，历史文件保留".into();
            }
            _ => {}
        }
        Ok(())
    }
}
