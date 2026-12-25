//! Attach before resuming the new process. JOB_OBJECT_LIMIT_ACTIVE_PROCESS denies
//! subprocesses even if a future CLI changes a tool feature flag's behavior.
use std::{ffi::c_void, mem::size_of, os::windows::io::AsRawHandle, process::Child};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        Diagnostics::ToolHelp::*,
        Threading::{OpenThread, ResumeThread, IO_COUNTERS, THREAD_SUSPEND_RESUME},
    },
};

#[repr(C)]
#[derive(Default)]
struct BasicLimits {
    times: [i64; 2],
    flags: u32,
    working_set: [usize; 2],
    processes: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
}
#[repr(C)]
#[derive(Default)]
struct ExtendedLimits {
    basic: BasicLimits,
    io: IO_COUNTERS,
    memory: [usize; 4],
}
#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(attr: *const c_void, name: *const u16) -> HANDLE;
    fn SetInformationJobObject(
        job: HANDLE,
        class: i32,
        data: *const ExtendedLimits,
        bytes: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> i32;
}
pub(super) struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub(super) fn start(child: &Child) -> Option<Owned> {
    unsafe {
        let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if h.is_invalid() {
            return None;
        }
        let job = Owned(h);
        let mut limits = ExtendedLimits::default();
        limits.basic.flags = 0x2000 | 8; // kill on close + active process limit
        limits.basic.processes = 1;
        if SetInformationJobObject(job.0, 9, &limits, size_of::<ExtendedLimits>() as u32) == 0
            || AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())) == 0
        {
            return None;
        }
        // std::process::Child closes its primary thread handle after CreateProcess.
        // Only resume the suspended thread belonging to this new, still-live child.
        let snapshot = Owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).ok()?);
        let mut t = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        Thread32First(snapshot.0, &mut t).ok()?;
        loop {
            if t.th32OwnerProcessID == child.id() {
                let thread = Owned(OpenThread(THREAD_SUSPEND_RESUME, false, t.th32ThreadID).ok()?);
                if ResumeThread(thread.0) == 1 {
                    return Some(job);
                }
                return None;
            }
            Thread32Next(snapshot.0, &mut t).ok()?;
        }
    }
}
