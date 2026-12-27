//! One HTTP GET from the Hub's Node-facing listener (port 8091, ADR-031):
//! the firmware manifest and image of an update (M13-028).
//!
//! Plain HTTP on the trusted bench network, as the ESP image (M14-011 adds
//! TLS). The bearer token is bound to this Node, release and command and is
//! never logged. Nothing here is trusted: the manifest's signatures and the
//! image's SHA-256 are checked by `rhizo-firmware` before anything runs.

use alloc::format;
use alloc::vec::Vec;
use core::net::Ipv4Addr;

use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, with_timeout};

/// No byte for this long ends the download.
const READ_TIMEOUT: Duration = Duration::from_secs(15);
/// The longest response head.
const MAX_HEAD: usize = 2048;

/// An open response, read in chunks.
pub struct Response<'s> {
    socket: TcpSocket<'s>,
    /// Bytes of the body already read with the head.
    pending: Vec<u8>,
    /// The body length from `Content-Length`, when given.
    pub length: Option<u32>,
    read: u32,
}

/// Opens `GET path` with the token and reads the head.
///
/// # Errors
/// A code for the update report: `connect_failed`, `http_status`, ...
pub async fn get<'s>(
    stack: Stack<'static>,
    host: Ipv4Addr,
    port: u16,
    path: &str,
    token: &str,
    rx: &'s mut [u8],
    tx: &'s mut [u8],
) -> Result<Response<'s>, &'static str> {
    let mut socket = TcpSocket::new(stack, rx, tx);
    socket.set_timeout(Some(READ_TIMEOUT));
    socket
        .connect((host, port))
        .await
        .map_err(|_| "connect_failed")?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    write_all(&mut socket, request.as_bytes()).await?;

    let mut head = Vec::new();
    let body_at = loop {
        let mut buf = [0u8; 512];
        let n = read(&mut socket, &mut buf).await?;
        if n == 0 {
            return Err("connection_lost");
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(at) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        if head.len() > MAX_HEAD {
            return Err("http_head_too_long");
        }
    };
    let text = core::str::from_utf8(&head[..body_at]).map_err(|_| "http_head")?;
    let status = text
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("http_head")?;
    if status != 200 {
        log::warn!("download refused: HTTP {status}");
        return Err(match status {
            401 | 403 => "download_refused",
            404 => "download_not_found",
            _ => "http_status",
        });
    }
    let length = text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<u32>().ok())
            .flatten()
    });
    Ok(Response {
        socket,
        pending: head[body_at..].to_vec(),
        length,
        read: 0,
    })
}

impl Response<'_> {
    /// The next part of the body; 0 at its end.
    ///
    /// # Errors
    /// `connection_lost` or `download_timeout`.
    pub async fn next(&mut self, buf: &mut [u8]) -> Result<usize, &'static str> {
        if self.length.is_some_and(|l| self.read >= l) {
            return Ok(0);
        }
        let n = if self.pending.is_empty() {
            read(&mut self.socket, buf).await?
        } else {
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            n
        };
        if n == 0 && self.length.is_some_and(|l| self.read < l) {
            return Err("connection_lost");
        }
        self.read = self
            .read
            .saturating_add(u32::try_from(n).unwrap_or(u32::MAX));
        Ok(n)
    }

    /// The whole body, at most `limit` bytes.
    ///
    /// # Errors
    /// As [`Self::next`], or `manifest_too_large`.
    pub async fn all(&mut self, limit: usize) -> Result<Vec<u8>, &'static str> {
        let mut out = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let n = self.next(&mut buf).await?;
            if n == 0 {
                return Ok(out);
            }
            if out.len() + n > limit {
                return Err("manifest_too_large");
            }
            out.extend_from_slice(&buf[..n]);
        }
    }
}

async fn read(socket: &mut TcpSocket<'_>, buf: &mut [u8]) -> Result<usize, &'static str> {
    match with_timeout(READ_TIMEOUT, socket.read(buf)).await {
        Ok(Ok(n)) => Ok(n),
        Ok(Err(_)) => Err("connection_lost"),
        Err(_) => Err("download_timeout"),
    }
}

async fn write_all(socket: &mut TcpSocket<'_>, mut bytes: &[u8]) -> Result<(), &'static str> {
    while !bytes.is_empty() {
        let n = socket.write(bytes).await.map_err(|_| "connection_lost")?;
        if n == 0 {
            return Err("connection_lost");
        }
        bytes = &bytes[n..];
    }
    socket.flush().await.map_err(|_| "connection_lost")
}
