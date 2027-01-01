//! Downloads to a file, from a server on this machine. (A file of its own: the offline switch in
//! the crate's other tests is for the whole process.)

use std::io::{Read, Write};
use std::net::TcpListener;

use vinile_online::http::Http;

const SIZE: usize = 40 << 20;

/// A server that sends `SIZE` bytes to everyone who asks; its address.
fn server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let _ = s.read(&mut [0; 4096]);
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {SIZE}\r\nConnection: close\r\n\r\n");
            let block = vec![7u8; 1 << 16];
            // (Fails once the other side hangs up.)
            while s.write_all(&block).is_ok() {}
        }
    });
    url
}

#[test]
fn a_download_stops_when_told_to() {
    let (http, url, dir) = (Http::new(), server(), tempfile::tempdir().unwrap());
    let to = dir.path().join("part");
    let mut last = 0;
    let r = http.download(&url, &to, SIZE as u64, &mut |got| {
        last = got;
        got < 1 << 20
    });
    assert_eq!(r.unwrap_err().to_string(), "stopped");
    assert!((1 << 20..2 << 20).contains(&last), "stopped at once, not after {last} bytes");

    http.download(&url, &to, SIZE as u64, &mut |_| true).unwrap();
    assert_eq!(std::fs::metadata(&to).unwrap().len(), SIZE as u64);
}
