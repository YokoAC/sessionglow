//! Minimal blocking HTTP client for talking to the local daemon.
//! Loopback, one request per connection: not worth an HTTP client dependency.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);
/// A listening loopback port answers at once; Windows retries a closed one for
/// two seconds, which a hook should not wait for.
const CONNECT: Duration = Duration::from_millis(500);

/// Send one request to the daemon on `127.0.0.1:<port>`; returns status code and body.
// shortcut: assumes a Content-Length response (what the daemon sends), no chunked decoding.
pub fn request(port: u16, method: &str, path: &str, body: &str) -> io::Result<(u16, String)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "malformed HTTP response");
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(bad)?;
    let body = response.split_once("\r\n\r\n").ok_or_else(bad)?.1;
    Ok((status, body.to_owned()))
}
