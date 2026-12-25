//! Small synchronous HTTPS transport for background workers. No auto redirects or retries in application code.
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
    time::Instant,
};
use windows::{
    core::{w, Error, Result, HSTRING, PCWSTR},
    Win32::Networking::WinHttp::*,
};
struct Http(*mut c_void);
impl Http {
    fn new(raw: *mut c_void) -> Result<Self> {
        if raw.is_null() {
            Err(Error::from_win32())
        } else {
            Ok(Self(raw))
        }
    }
}
impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}
pub struct Request {
    request: Http,
    _connection: Http,
    _session: Http,
}
impl Request {
    pub fn new(host: &str, port: u16, path: &str, local_proxy: Option<u16>) -> Result<Self> {
        Self::open(host, port, path, local_proxy, "GET", false)
    }
    pub(crate) fn open(
        host: &str,
        port: u16,
        path: &str,
        local_proxy: Option<u16>,
        method: &str,
        test_http: bool,
    ) -> Result<Self> {
        let loopback = cfg!(test) && test_http && host == "127.0.0.1";
        let proxy = local_proxy.map(|p| HSTRING::from(format!("127.0.0.1:{p}")));
        unsafe {
            let session = Http::new(match proxy.as_ref() {
                Some(p) => WinHttpOpen(
                    w!("Shanhe/0.37.1"),
                    WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                    p,
                    PCWSTR::null(),
                    0,
                ),
                None => WinHttpOpen(
                    w!("Shanhe/0.37.1"),
                    if loopback {
                        WINHTTP_ACCESS_TYPE_NO_PROXY
                    } else {
                        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY
                    },
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                ),
            })?;
            WinHttpSetTimeouts(session.0, 1500, 2000, 2000, 4500)?;
            let connection = Http::new(WinHttpConnect(session.0, &HSTRING::from(host), port, 0))?;
            let request = Http::new(WinHttpOpenRequest(
                connection.0,
                &HSTRING::from(method),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                null(),
                if loopback {
                    WINHTTP_OPEN_REQUEST_FLAGS(0)
                } else {
                    WINHTTP_FLAG_SECURE
                },
            ))?;
            let disable = WINHTTP_DISABLE_REDIRECTS
                | WINHTTP_DISABLE_COOKIES
                | WINHTTP_DISABLE_AUTHENTICATION;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&disable.to_ne_bytes()),
            )?;
            Ok(Self {
                request,
                _connection: connection,
                _session: session,
            })
        }
    }
    pub fn gzip(&self) -> Result<()> {
        unsafe {
            WinHttpSetOption(
                Some(self.request.0),
                WINHTTP_OPTION_DECOMPRESSION,
                Some(&WINHTTP_DECOMPRESSION_FLAG_GZIP.to_ne_bytes()),
            )
        }
    }
    pub(crate) fn decision_timeout(&self) -> Result<()> {
        unsafe { WinHttpSetTimeouts(self.request.0, 2000, 3000, 4000, 20000) }
    }
    pub fn send(&self, headers: Option<&[u16]>) -> Result<u32> {
        self.send_bytes(headers, &[])
    }
    pub(crate) fn retry_seconds(&self) -> Option<u32> {
        let mut value = [0u16; 32];
        let mut size = std::mem::size_of_val(&value) as u32;
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_CUSTOM,
                w!("Retry-After"),
                Some(value.as_mut_ptr().cast()),
                &mut size,
                null_mut(),
            )
            .ok()?;
        }
        String::from_utf16(&value[..size as usize / 2])
            .ok()?
            .trim_end_matches('\0')
            .trim()
            .parse()
            .ok()
    }
    pub(crate) fn send_bytes(&self, headers: Option<&[u16]>, body: &[u8]) -> Result<u32> {
        let r = self.request.0;
        let size = body.len() as u32;
        unsafe {
            WinHttpSendRequest(
                r,
                headers,
                (!body.is_empty()).then_some(body.as_ptr().cast()),
                size,
                size,
                0,
            )?;
            WinHttpReceiveResponse(r, null_mut())?;
            let mut code = 0u32;
            let mut size = 4;
            WinHttpQueryHeaders(
                r,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut code as *mut u32).cast()),
                &mut size,
                null_mut(),
            )?;
            Ok(code)
        }
    }
    /// Paged callers can reduce the item count on overflow. Never parse a truncated prefix.
    pub(crate) fn page_body(
        &self,
        limit: usize,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> std::result::Result<Vec<u8>, std::io::ErrorKind> {
        use std::io::ErrorKind;
        let mut bytes = Vec::new();
        let mut buf = [0u8; 8192];
        let start = Instant::now();
        while start.elapsed().as_secs() < 10 {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                return Err(ErrorKind::Interrupted);
            }
            let mut n = 0;
            unsafe {
                WinHttpReadData(
                    self.request.0,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut n,
                )
                .map_err(|_| ErrorKind::ConnectionAborted)?;
            }
            if n == 0 {
                return Ok(bytes);
            }
            if n as usize > limit - bytes.len() {
                return Err(ErrorKind::FileTooLarge);
            }
            bytes.extend_from_slice(&buf[..n as usize]);
        }
        Err(ErrorKind::TimedOut)
    }
    pub fn body(&self, limit: usize, cancel: &std::sync::atomic::AtomicBool) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut buf = [0u8; 8192];
        let start = Instant::now();
        while start.elapsed().as_secs() < 10 && !cancel.load(std::sync::atomic::Ordering::Acquire) {
            let mut n = 0;
            unsafe {
                WinHttpReadData(
                    self.request.0,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut n,
                )
                .ok()?;
            }
            if n == 0 {
                return Some(bytes);
            }
            if bytes.len() + n as usize > limit {
                return None;
            }
            bytes.extend_from_slice(&buf[..n as usize]);
        }
        None
    }
}
