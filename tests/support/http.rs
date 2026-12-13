// SPDX-License-Identifier: MIT OR Apache-2.0

//! A raw HTTP client for the local file server tests (17.7): one request per connection, read
//! to the end.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    /// The status line and headers.
    pub head: String,
    pub body: Vec<u8>,
}

impl Reply {
    /// A header's value; the name in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head
            .lines()
            .skip(1)
            .filter_map(|l| l.split_once(':'))
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
    }
}

/// Sends `request` as it is to `addr` and reads the reply to the end; `None` when the
/// connection is refused.
pub async fn raw(addr: &str, request: &str) -> Option<Reply> {
    let mut tcp = TcpStream::connect(addr).await.ok()?;
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    tcp.read_to_end(&mut buf).await.unwrap();
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(buf[..end].to_vec()).unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let body = buf[end + 4..].to_vec();
    Some(Reply { status, head, body })
}

/// `METHOD` of `url` (`http://host:port/path`) with extra header lines (each ending `\r\n`).
pub async fn request(method: &str, url: &str, headers: &str) -> Option<Reply> {
    let (addr, path) = split(url);
    raw(
        addr,
        &format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{headers}\r\n"),
    )
    .await
}

/// `http://host:port/path` as (`host:port`, `/path`).
pub fn split(url: &str) -> (&str, &str) {
    let rest = url.strip_prefix("http://").unwrap();
    let i = rest.find('/').unwrap_or(rest.len());
    (&rest[..i], &rest[i..])
}
