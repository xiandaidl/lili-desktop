//! One-shot HTTPS response timings. Always use the configured loopback proxy.
//! No direct fallback, controller access, cookie jar or web content rendering.
use crate::http::Request;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
const SITES: [(&str, &str); 3] = [
    ("www.google.com", "/generate_204"),
    ("www.youtube.com", "/generate_204"),
    ("api.bilibili.com", "/x/web-interface/nav"),
];

fn timing(status: u32, elapsed: u64) -> Option<u64> {
    (200..300).contains(&status).then_some(elapsed.max(1))
}
fn probe(port: u16, site: (&str, &str)) -> Option<u64> {
    let request = Request::new(site.0, 443, site.1, Some(port)).ok()?;
    let start = Instant::now();
    let status = request.send(None).ok()?;
    timing(status, start.elapsed().as_millis() as u64)
}
pub fn measure(port: u16, cancel: &AtomicBool) -> [Option<u64>; 3] {
    std::thread::scope(|scope| {
        let jobs = SITES.map(|site| {
            std::thread::Builder::new()
                .name("site-timing".into())
                .spawn_scoped(scope, move || {
                    if cancel.load(Ordering::Acquire) {
                        return None;
                    }
                    probe(port, site)
                })
                .ok()
        });
        jobs.map(|j| j?.join().ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        time::Duration,
    };
    #[test]
    fn only_successful_https_response_counts() {
        assert_eq!(timing(204, 81), Some(81));
        assert_eq!(timing(200, 0), Some(1));
        for status in [100, 301, 403, 407, 502] {
            assert_eq!(timing(status, 45), None);
        }
    }
    #[test]
    fn cancelled_does_not_connect() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        server.set_nonblocking(true).unwrap();
        assert_eq!(
            measure(server.local_addr().unwrap().port(), &AtomicBool::new(true)),
            [None; 3]
        );
        assert!(server.accept().is_err());
    }
    #[test]
    fn isolated_proxy_error_is_not_a_latency() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        server.set_nonblocking(true).unwrap();
        let join = std::thread::spawn(move || {
            let mut hosts = Vec::new();
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(6) && hosts.len() < 3 {
                let Ok((mut stream, _)) = server.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                // Accepted Winsock connections can inherit the nonblocking listener mode.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut req = Vec::new();
                while req.len() < 8192 && !req.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    req.push(byte[0]);
                }
                let req = String::from_utf8(req).unwrap().to_ascii_lowercase();
                assert!(!req.contains("authorization:") && !req.contains("cookie:"));
                assert!(req.starts_with("connect "));
                hosts.push(req.split_whitespace().nth(1).unwrap().to_string());
                stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
            hosts
        });
        assert_eq!(measure(port, &AtomicBool::new(false)), [None; 3]);
        let hosts = join.join().unwrap();
        for (host, _) in SITES {
            assert!(hosts.contains(&format!("{host}:443")));
        }
    }
}
