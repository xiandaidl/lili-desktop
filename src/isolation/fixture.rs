use super::*;
use crate::workbench::Site;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};
pub fn server(
    replies: Vec<(u64, String, String)>,
) -> (Login, thread::JoinHandle<Vec<(String, V)>>) {
    let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    socket.set_nonblocking(true).unwrap();
    let port = socket.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let mut logs = Vec::new();
        for (status, extra, body) in replies {
            let until = Instant::now() + Duration::from_secs(7);
            let mut stream = loop {
                if let Ok((s, _)) = socket.accept() {
                    break s;
                }
                assert!(Instant::now() < until, "missing request {}", logs.len() + 1);
                thread::sleep(Duration::from_millis(2));
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut input = BufReader::new(&stream);
            let mut h = String::new();
            while !h.ends_with("\r\n\r\n") {
                assert!(h.len() < 32768 && input.read_line(&mut h).unwrap() > 0);
            }
            let lower = h.to_ascii_lowercase();
            if lower.starts_with("get /api/v1/health ") {
                assert!(!lower.contains("authorization:"));
            } else {
                assert!(lower.contains("\r\nauthorization: bearer fake-sandbox-token\r\n"));
            }
            let n = lower
                .lines()
                .find_map(|s| s.strip_prefix("content-length: "))
                .unwrap_or("0")
                .parse::<usize>()
                .unwrap();
            let b = if n > 0 {
                assert!(lower.contains("content-type: application/json"));
                let mut bytes = vec![0; n];
                input.read_exact(&mut bytes).unwrap();
                serde_json::from_slice(&bytes).unwrap()
            } else {
                V::Null
            };
            logs.push((h, b));
            if status == 0 {
                continue;
            }
            write!(stream,"HTTP/1.1 {status} fixture\r\nConnection: close\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        }
        logs
    });
    let auth = Login {
        site: Site {
            host: "127.0.0.1".to_owned(),
            port,
        },
        headers: "Accept: application/json\r\nAuthorization: Bearer fake-sandbox-token\r\n"
            .encode_utf16()
            .collect(),
    };
    (auth, handle)
}
