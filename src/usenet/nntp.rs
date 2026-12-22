//! A small NNTP client: the commands the header scanner needs.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufStream};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs};

/// The provider is a third party: one reply may not take more than this.
const MAX_REPLY: usize = 512 << 20;
const MAX_LINE: usize = 1 << 16;
const TIMEOUT: Duration = Duration::from_secs(60);

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub struct Nntp {
    stream: BufStream<Box<dyn Stream>>,
}

fn fail(message: impl Into<String>) -> std::io::Error {
    std::io::Error::other(message.into())
}

pub async fn connect(host: &str, port: u16, tls: bool) -> std::io::Result<Nntp> {
    let tcp = timeout(TIMEOUT, TcpStream::connect((host, port))).await??;
    let stream: Box<dyn Stream> = if tls {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| fail(e.to_string()))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = ServerName::try_from(host.to_string()).map_err(|e| fail(e.to_string()))?;
        let connector = TlsConnector::from(Arc::new(config));
        Box::new(timeout(TIMEOUT, connector.connect(name, tcp)).await??)
    } else {
        Box::new(tcp)
    };
    Nntp::greet(stream).await
}

impl Nntp {
    /// Reads the greeting of an already open connection.
    pub async fn greet(stream: Box<dyn Stream>) -> std::io::Result<Self> {
        let mut client = Self {
            stream: BufStream::new(stream),
        };
        let (code, message) = client.status().await?;
        if code != 200 && code != 201 {
            return Err(fail(format!("server refused connection: {code} {message}")));
        }
        Ok(client)
    }

    /// One line including its end, never longer than `limit`.
    async fn line(&mut self, limit: usize) -> std::io::Result<Vec<u8>> {
        let mut line = Vec::new();
        let mut reader = (&mut self.stream).take(limit as u64 + 1);
        timeout(TIMEOUT, reader.read_until(b'\n', &mut line)).await??;
        if line.len() > limit {
            return Err(fail("reply is too large"));
        }
        if !line.ends_with(b"\n") {
            return Err(fail("connection closed"));
        }
        Ok(line)
    }

    async fn status(&mut self) -> std::io::Result<(u16, String)> {
        let line = self.line(MAX_LINE).await?;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        let code = text.get(..3).and_then(|c| c.parse().ok());
        let code = code.ok_or_else(|| fail("unexpected reply"))?;
        Ok((code, text.get(4..).unwrap_or_default().to_string()))
    }

    pub async fn command(&mut self, command: &str) -> std::io::Result<(u16, String)> {
        // One command per line: a CR or LF in a group name would start a second command.
        if command.contains(['\r', '\n', '\0']) {
            return Err(fail("control character in NNTP command"));
        }
        let line = format!("{command}\r\n");
        timeout(TIMEOUT, self.stream.write_all(line.as_bytes())).await??;
        timeout(TIMEOUT, self.stream.flush()).await??;
        self.status().await
    }

    pub async fn login(&mut self, user: &str, password: &str) -> std::io::Result<()> {
        if user.is_empty() {
            return Ok(());
        }
        let (mut code, _) = self.command(&format!("AUTHINFO USER {user}")).await?;
        if code == 381 {
            (code, _) = self.command(&format!("AUTHINFO PASS {password}")).await?;
        }
        if code != 281 {
            return Err(fail("NNTP authentication failed"));
        }
        Ok(())
    }

    /// (first, last) article number of a group.
    pub async fn group(&mut self, name: &str) -> std::io::Result<(u64, u64)> {
        let (code, message) = self.command(&format!("GROUP {name}")).await?;
        let mut numbers = message.split_whitespace().skip(1).map(str::parse);
        match (code, numbers.next(), numbers.next()) {
            (211, Some(Ok(first)), Some(Ok(last))) => Ok((first, last)),
            _ => Err(fail(format!("GROUP {name}: {code} {message}"))),
        }
    }

    /// The overview lines of an article range, uncompressed.
    pub async fn xover(&mut self, from: u64, to: u64) -> std::io::Result<Vec<String>> {
        let (code, message) = self.command(&format!("XOVER {from}-{to}")).await?;
        if code != 224 {
            return Err(fail(format!("XOVER: {code} {message}")));
        }
        let mut lines = Vec::new();
        let mut size = 0;
        loop {
            let mut line = self.line(MAX_REPLY - size).await?;
            size += line.len();
            line.truncate(line.trim_ascii_end().len());
            if line == b"." {
                return Ok(lines);
            }
            if line.starts_with(b"..") {
                line.remove(0);
            }
            lines.push(String::from_utf8_lossy(&line).into_owned());
        }
    }

    pub async fn quit(mut self) {
        let _ = self.command("QUIT").await;
    }
}
