//! Session-only coexistence check. No HTTP, settings, subprocesses or service control.
use std::collections::HashSet;
use windows::Win32::{
    Foundation::{CloseHandle, ERROR_NO_MORE_FILES, HANDLE},
    System::{
        Diagnostics::ToolHelp::*,
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

#[link(name = "iphlpapi")]
extern "system" {
    fn GetExtendedTcpTable(
        table: *mut std::ffi::c_void,
        size: *mut u32,
        ordered: i32,
        family: u32,
        class: i32,
        reserved: u32,
    ) -> u32;
}

// TCP_TABLE_OWNER_PID_LISTENER only. MIB_TCP[6]ROW_OWNER_PID, network-order port.
fn collect(rows: &[u32], family: u32, owners: &mut HashSet<u32>) -> Option<()> {
    let (stride, port) = match family {
        2 => (6, 2),
        23 => (14, 5),
        _ => return None,
    };
    let (&count, body) = rows.split_first()?;
    let body = body.get(..(count as usize).checked_mul(stride)?)?;
    for row in body.chunks_exact(stride) {
        if u16::from_be(row[port] as u16) == 17921 {
            return None;
        }
        owners.insert(row[stride - 1]);
    }
    Some(())
}

fn listeners() -> Option<HashSet<u32>> {
    let mut owners = HashSet::new();
    let mut buf = vec![0u32; 2048];
    for family in [2, 23] {
        for attempt in 0..3 {
            let mut size = (buf.len() * 4) as u32;
            match unsafe {
                GetExtendedTcpTable(buf.as_mut_ptr().cast(), &mut size, 0, family, 3, 0)
            } {
                0 => {
                    collect(buf.get(..size as usize / 4)?, family, &mut owners)?;
                    break;
                }
                122 if attempt < 2 && size <= 2_000_000 => {
                    buf.resize((size as usize).div_ceil(4), 0)
                }
                _ => return None,
            }
        }
    }
    Some(owners)
}

// Match only static script markers in the transient UTF-16 buffer. Never
// convert, retain or log a command line. Bare relative bridge launchers are
// treated conservatively when the working directory cannot be established.
fn bridge_script(line: &[u16]) -> bool {
    [
        "daozai-bridge",
        "daozai_bridge",
        "daozai.bridge",
        "bridge.js",
        "bridge.mjs",
        "bridge.cjs",
    ]
    .iter()
    .any(|needle| {
        line.windows(needle.len()).any(|part| {
            part.iter()
                .zip(needle.bytes())
                .all(|(&c, b)| c <= 127 && (c as u8).eq_ignore_ascii_case(&b))
        })
    })
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(
        process: HANDLE,
        class: u32,
        info: *mut std::ffi::c_void,
        size: u32,
        used: *mut u32,
    ) -> i32;
}

// Only for Node listeners. ProcessCommandLineInformation (Windows 10+)
// returns a UNICODE_STRING followed by its payload in the caller's buffer.
fn node_clear(pid: u32) -> bool {
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let mut data = vec![0usize; 65568 / size_of::<usize>()];
    let mut used = 0;
    let base = data.as_mut_ptr();
    let capacity = std::mem::size_of_val(&data[..]);
    let status =
        unsafe { NtQueryInformationProcess(handle, 60, base.cast(), capacity as u32, &mut used) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    let header = 2 * size_of::<usize>();
    let len = data[0] & 0xffff;
    let offset = data[1].wrapping_sub(base as usize);
    let valid = status == 0
        && used as usize <= capacity
        && offset >= header
        && offset % 2 == 0
        && len > 0
        && len % 2 == 0
        && offset.saturating_add(len) <= used as usize;
    let clear = valid
        && !bridge_script(unsafe {
            std::slice::from_raw_parts(base.cast::<u16>().add(offset / 2), len / 2)
        });
    data.fill(0);
    clear
}

fn compatible(name: &str, listener: bool, node: impl FnOnce() -> bool) -> bool {
    if ["daozai-bridge.exe", "daozai_bridge.exe", "daozaibridge.exe"]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
    {
        return false;
    }
    !listener
        || !["node.exe", "nodejs.exe", "node64.exe"]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n))
        || node()
}

pub(super) fn free() -> bool {
    if !crate::PRODUCTION || cfg!(test) {
        return false;
    }
    let Some(owners) = listeners() else {
        return false;
    };
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() {
            let pid = entry.th32ProcessID;
            let name = &entry.szExeFile;
            let len = name.iter().position(|&v| v == 0).unwrap_or(name.len());
            if !compatible(
                &String::from_utf16_lossy(&name[..len]),
                owners.contains(&pid),
                || node_clear(pid),
            ) {
                break;
            }
            next = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
        next.is_err_and(|e| e.code() == ERROR_NO_MORE_FILES.to_hresult())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_and_default_ports_both_families() {
        for (family, stride, index) in [(2, 6, 2), (23, 14, 5)] {
            let mut table = vec![0; stride + 1];
            table[0] = 1;
            table[stride] = 42;
            let mut owners = HashSet::new();
            assert!(collect(&table[..stride], family, &mut owners).is_none());
            table[index + 1] = 17921u16.to_be() as u32;
            assert!(collect(&table, family, &mut owners).is_none());
            table[index + 1] = 31234u16.to_be() as u32;
            assert!(collect(&table, family, &mut owners).is_some());
            assert!(!compatible("Node.EXE", owners.contains(&42), || {
                !bridge_script(
                    &r#"node "C:\Apps\DAOZAI-Bridge\server.js""#
                        .encode_utf16()
                        .collect::<Vec<_>>(),
                )
            }));
        }
    }
    #[test]
    fn unrelated_processes_and_unverifiable_listener() {
        assert!(compatible("node.exe", false, || panic!()));
        assert!(compatible("other.exe", true, || panic!()));
        assert!(!compatible("daozai-bridge.exe", false, || panic!()));
        assert!(!compatible("node.exe", true, || false));
        assert!(compatible("node.exe", true, || !bridge_script(
            &"node vite.js".encode_utf16().collect::<Vec<_>>()
        )));
    }
}
