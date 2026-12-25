//! Streaming SHA-256 via the system CNG provider. Detects damage, not provenance.
use super::*;
use std::ffi::c_void;
use std::io::Read;

type Handle = *mut c_void;
#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        out: *mut Handle,
        name: *const u16,
        provider: *const u16,
        flags: u32,
    ) -> i32;
    fn BCryptCreateHash(
        alg: Handle,
        out: *mut Handle,
        buf: *mut u8,
        n: u32,
        key: *const u8,
        len: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(hash: Handle, buf: *const u8, n: u32, flags: u32) -> i32;
    fn BCryptFinishHash(hash: Handle, buf: *mut u8, n: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(hash: Handle) -> i32;
    fn BCryptCloseAlgorithmProvider(alg: Handle, flags: u32) -> i32;
}
struct Hash(Handle, Handle);
impl Drop for Hash {
    fn drop(&mut self) {
        unsafe {
            if !self.1.is_null() {
                BCryptDestroyHash(self.1);
            }
            if !self.0.is_null() {
                BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}
pub(super) fn sha(mut reader: impl Read) -> Result<String> {
    use std::ptr::{null, null_mut};
    let mut h = Hash(null_mut(), null_mut());
    let mut bytes = vec![0; 65536];
    let mut result = [0u8; 32];
    // CNG owns the hash buffer when pbHashObject is NULL (Windows 7+).
    unsafe {
        ensure!(
            BCryptOpenAlgorithmProvider(&mut h.0, windows::core::w!("SHA256").as_ptr(), null(), 0)
                >= 0,
            "无法初始化 SHA-256"
        );
        ensure!(
            BCryptCreateHash(h.0, &mut h.1, null_mut(), 0, null(), 0, 0) >= 0,
            "无法创建校验器"
        );
        loop {
            let n = reader.read(&mut bytes)?;
            if n == 0 {
                break;
            }
            ensure!(
                BCryptHashData(h.1, bytes.as_ptr(), n as u32, 0) >= 0,
                "校验失败"
            );
        }
        ensure!(
            BCryptFinishHash(h.1, result.as_mut_ptr(), 32, 0) >= 0,
            "校验未完成"
        );
    }
    Ok(result.iter().map(|v| format!("{v:02x}")).collect())
}
