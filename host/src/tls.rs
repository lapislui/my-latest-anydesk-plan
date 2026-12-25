//! TLS 1.3 over a TCP socket, owned by one thread.
//!
//! The stream loop needs to send video continuously and, between frames, pick up the phone's
//! small ping messages without blocking. `TlsChannel` does both: `send` writes blocking,
//! `poll_read` reads whatever has arrived without waiting.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection};

use crate::identity::HostIdentity;

// ring's provider lacks post-quantum key exchange; that is acceptable here and avoids the
// CMake/NASM build requirements of aws-lc-rs on Windows.
#[allow(deprecated)]
pub fn server_config(id: &HostIdentity) -> Result<Arc<ServerConfig>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("TLS setup: {e}"))?
        .with_no_client_auth() // phones prove themselves with their pairing token instead
        .with_single_cert(
            vec![CertificateDer::from(id.cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_der.clone())),
        )
        .map_err(|e| format!("TLS certificate: {e}"))?;
    Ok(Arc::new(cfg))
}

/// The phone's side of a session, as the stream loop sees it: directly over TLS, or handed
/// through the Windows service (see `service`).
pub trait Channel {
    /// Sends one whole message, blocking until it is on its way.
    fn send(&mut self, message: &[u8]) -> io::Result<()>;
    /// Appends whatever has arrived to `out` without waiting. `Ok(false)` = the phone left.
    fn poll_read(&mut self, out: &mut Vec<u8>) -> io::Result<bool>;
    fn close(&mut self);
}

impl Channel for TlsChannel {
    fn send(&mut self, message: &[u8]) -> io::Result<()> {
        TlsChannel::send(self, message)
    }
    fn poll_read(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        TlsChannel::poll_read(self, out)
    }
    fn close(&mut self) {
        TlsChannel::close(self)
    }
}

pub struct TlsChannel {
    sock: TcpStream,
    conn: ServerConnection,
}

impl TlsChannel {
    /// Performs the TLS handshake. The socket's read timeout bounds how long a silent client
    /// can hold the host.
    pub fn accept(sock: TcpStream, cfg: Arc<ServerConfig>) -> io::Result<TlsChannel> {
        let conn = ServerConnection::new(cfg).map_err(io::Error::other)?;
        let mut ch = TlsChannel { sock, conn };
        while ch.conn.is_handshaking() {
            ch.conn.complete_io(&mut ch.sock)?;
        }
        Ok(ch)
    }

    pub fn socket(&self) -> &TcpStream {
        &self.sock
    }

    /// Blocking read of exactly `buf.len()` decrypted bytes.
    pub fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        rustls::Stream::new(&mut self.conn, &mut self.sock).read_exact(buf)
    }

    /// Encrypts and sends `data`, blocking until it is written to the socket.
    ///
    /// rustls only buffers 64 KB of unsent data, and a video keyframe is often bigger, so the
    /// data is fed in pieces with the socket drained in between.
    pub fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let mut rest = data;
        while !rest.is_empty() {
            let n = self.conn.writer().write(rest)?;
            rest = &rest[n..];
            self.flush()?;
            if n == 0 && !rest.is_empty() && !self.conn.wants_write() {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "TLS connection refused more data"));
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        while self.conn.wants_write() {
            self.conn.write_tls(&mut self.sock)?;
        }
        Ok(())
    }

    /// Appends any decrypted bytes that have already arrived to `out`, without waiting.
    /// Returns `Ok(false)` if the phone closed the connection.
    ///
    /// Plaintext is taken out after every TLS read: rustls holds only a limited amount of
    /// decrypted data, and a phone sending a file fills that quickly.
    pub fn poll_read(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        /// Stop after this much per call so the stream loop keeps sending video.
        const MAX_PER_POLL: usize = 512 * 1024;
        self.sock.set_nonblocking(true)?;
        let start = out.len();
        let mut open = true;
        let result = loop {
            match self.conn.read_tls(&mut self.sock) {
                Ok(0) => {
                    open = false;
                    break Ok(());
                }
                Ok(_) => {
                    if let Err(e) = self.conn.process_new_packets() {
                        break Err(io::Error::new(io::ErrorKind::InvalidData, e));
                    }
                    match self.take_plaintext(out) {
                        Ok(true) => {}
                        Ok(false) => {
                            open = false;
                            break Ok(());
                        }
                        Err(e) => break Err(e),
                    }
                    if out.len() - start >= MAX_PER_POLL {
                        break Ok(());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => break Err(e),
            }
        };
        self.sock.set_nonblocking(false)?;
        result?;
        if !self.take_plaintext(out)? {
            open = false;
        }
        self.flush()?; // e.g. key updates the phone asked for
        Ok(open)
    }

    /// Moves decrypted bytes into `out`. Returns false on a clean TLS close_notify.
    fn take_plaintext(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let mut chunk = [0u8; 16384];
        loop {
            match self.conn.reader().read(&mut chunk) {
                Ok(0) => return Ok(false),
                Ok(n) => out.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
                Err(e) => return Err(e),
            }
        }
    }

    pub fn close(&mut self) {
        self.conn.send_close_notify();
        let _ = self.flush();
    }
}
