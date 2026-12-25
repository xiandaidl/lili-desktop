//! Windows user-scope DPAPI. No machine-wide flag, prompt, stored password or
//! application key. Recovery is supported with the original user and machine.
use super::*;
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows::Win32::Foundation::{LocalFree, HLOCAL};

#[repr(C)]
struct Blob {
    len: u32,
    data: *mut u8,
}
impl Blob {
    fn from(data: &mut [u8]) -> Result<Self> {
        Ok(Self {
            len: data.len().try_into()?,
            data: data.as_mut_ptr(),
        })
    }
}

#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(
        input: *const Blob,
        description: *const u16,
        entropy: *const Blob,
        reserved: *mut c_void,
        prompt: *const c_void,
        flags: u32,
        output: *mut Blob,
    ) -> i32;
    fn CryptUnprotectData(
        input: *const Blob,
        description: *mut *mut u16,
        entropy: *const Blob,
        reserved: *mut c_void,
        prompt: *const c_void,
        flags: u32,
        output: *mut Blob,
    ) -> i32;
}

pub(super) fn erase(data: &mut [u8]) {
    for b in data {
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
}

pub(super) fn transform(data: &mut [u8], encrypt: bool) -> Result<Vec<u8>> {
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 1;
    let input = Blob::from(data)?;
    let mut context = *b"Shanhe-Encrypted/1";
    let entropy = Blob::from(&mut context)?;
    let mut out = Blob {
        len: 0,
        data: null_mut(),
    };
    // Both calls allocate the output with LocalAlloc on success. The input
    // and domain separator stay alive until the synchronous call returns.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error()).context(if encrypt {
                "当前 Windows 用户无法使用 DPAPI 加密"
            } else {
                "无法解密，请使用原 Windows 账号及设备并检查镜像完整性"
            });
        }
        ensure!(!out.data.is_null(), "DPAPI 返回空数据");
        let bytes = std::slice::from_raw_parts_mut(out.data, out.len as usize);
        let result = bytes.to_vec();
        if !encrypt {
            erase(bytes);
        }
        let _ = LocalFree(HLOCAL(out.data.cast()));
        Ok(result)
    }
}
