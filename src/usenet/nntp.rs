//! A small NNTP client: the commands the header scanner needs.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use flate2::{Decompress, FlushDecompress, Status};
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

/// How long to wait for more bytes where a reply may or may not have an end marker.
const TRAILER_WAIT: Duration = Duration::from_millis(300);

pub struct Nntp {
    stream: BufStream<Box<dyn Stream>>,
    /// The group the connection is in.
    selected: Option<String>,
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
            selected: None,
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

    /// Ask for compressed overviews. Servers without it just say no.
    pub async fn compress(&mut self) -> std::io::Result<bool> {
        Ok(self.command("XFEATURE COMPRESS GZIP").await?.0 == 290)
    }

    /// Enter a group unless the connection is already in it.
    pub async fn select(&mut self, name: &str) -> std::io::Result<()> {
        if self.selected.as_deref() != Some(name) {
            self.group(name).await?;
        }
        Ok(())
    }

    /// (first, last) article number of a group.
    pub async fn group(&mut self, name: &str) -> std::io::Result<(u64, u64)> {
        self.selected = None;
        let (code, message) = self.command(&format!("GROUP {name}")).await?;
        let mut numbers = message.split_whitespace().skip(1).map(str::parse);
        match (code, numbers.next(), numbers.next()) {
            (211, Some(Ok(first)), Some(Ok(last))) => {
                self.selected = Some(name.to_string());
                Ok((first, last))
            }
            _ => Err(fail(format!("GROUP {name}: {code} {message}"))),
        }
    }

    /// (name, first, last, status) of every group matching a wildcard pattern.
    pub async fn list_active(
        &mut self,
        pattern: &str,
    ) -> std::io::Result<Vec<(String, u64, u64, String)>> {
        let (code, message) = self.command(&format!("LIST ACTIVE {pattern}")).await?;
        if code != 215 {
            return Err(fail(format!("LIST ACTIVE: {code} {message}")));
        }
        let mut groups = Vec::new();
        let mut size = 0;
        loop {
            let line = self.line(MAX_REPLY - size).await?;
            if line.trim_ascii_end() == b"." {
                return Ok(groups);
            }
            size += line.len();
            let line = String::from_utf8_lossy(&line);
            let mut fields = line.split_whitespace();
            if let (Some(name), Some(Ok(high)), Some(Ok(low)), Some(status)) = (
                fields.next(),
                fields.next().map(str::parse),
                fields.next().map(str::parse),
                fields.next(),
            ) {
                groups.push((name.to_string(), low, high, status.to_string()));
            }
        }
    }

    /// The overview lines of an article range, plain or compressed. An empty range gives no lines.
    pub async fn xover(&mut self, from: u64, to: u64) -> std::io::Result<Vec<String>> {
        let (code, message) = self.command(&format!("XOVER {from}-{to}")).await?;
        if code == 420 || code == 423 {
            return Ok(Vec::new());
        }
        if code != 224 {
            return Err(fail(format!("XOVER: {code} {message}")));
        }
        // Overview lines start with a number; zlib (0x78) or gzip (0x1f) means compressed.
        let first = timeout(TIMEOUT, self.stream.fill_buf())
            .await??
            .first()
            .copied();
        if matches!(first, Some(0x78 | 0x1f)) {
            let data = self.inflate(first == Some(0x1f)).await?;
            return Ok(lines_of(&data));
        }
        let mut data = Vec::new();
        loop {
            let line = self.line(MAX_REPLY - data.len()).await?;
            if line.trim_ascii_end() == b"." {
                return Ok(lines_of(&data));
            }
            data.extend(line);
        }
    }

    /// Unpacks a compressed reply. Providers end it in different ways: a closed stream plus ".\r\n",
    /// a closed stream only, or a flushed but open stream whose text already ends the listing.
    async fn inflate(&mut self, gzip: bool) -> std::io::Result<Vec<u8>> {
        let mut unpacker = if gzip {
            Decompress::new_gzip(15)
        } else {
            Decompress::new(true)
        };
        let mut out = Vec::with_capacity(1 << 16);
        loop {
            let listed = out.ends_with(b"\r\n.\r\n") || out == b".\r\n";
            let wait = if listed { TRAILER_WAIT } else { TIMEOUT };
            let input = match timeout(wait, self.stream.fill_buf()).await {
                Ok(input) => input?,
                Err(_) if listed => break,
                Err(elapsed) => return Err(elapsed.into()),
            };
            if input.is_empty() {
                return Err(fail("connection closed inside compressed XOVER"));
            }
            out.reserve(1 << 16);
            let before = unpacker.total_in();
            let status = unpacker
                .decompress_vec(input, &mut out, FlushDecompress::None)
                .map_err(|e| fail(e.to_string()))?;
            let used = (unpacker.total_in() - before) as usize;
            self.stream.consume(used);
            if out.len() > MAX_REPLY {
                return Err(fail("reply is too large"));
            }
            if status == Status::StreamEnd {
                break;
            }
        }
        // The usual ".\r\n" after the stream: take it if it is there, never wait long for it.
        for expected in *b".\r\n" {
            match timeout(TRAILER_WAIT, self.stream.fill_buf()).await {
                Ok(Ok(next)) if next.first() == Some(&expected) => self.stream.consume(1),
                _ => break,
            }
        }
        Ok(out)
    }

    pub async fn quit(mut self) {
        let _ = self.command("QUIT").await;
    }
}

/// The lines of a dot-terminated listing, without the terminator and the dot stuffing.
fn lines_of(data: &[u8]) -> Vec<String> {
    let mut lines: Vec<String> = data
        .split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .map(|line| {
            let line = if line.starts_with(b"..") {
                &line[1..]
            } else {
                line
            };
            String::from_utf8_lossy(line).into_owned()
        })
        .collect();
    while lines.last().is_some_and(|l| l.is_empty() || l == ".") {
        lines.pop();
    }
    lines
}

/// Opens one connection that is ready to use (logged in).
pub type Connector =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = std::io::Result<Nntp>> + Send>> + Send + Sync>;

/// Tries per request, each on a working connection.
const TRIES: u32 = 4;

/// The connections of one pass. Overview ranges are fetched side by side, one per connection.
pub struct Pool {
    connector: Connector,
    idle: Vec<Nntp>,
    size: usize,
}

async fn fetch(
    connector: Connector,
    mut client: Option<Nntp>,
    group: String,
    (from, to): (u64, u64),
) -> (Option<Nntp>, std::io::Result<Vec<String>>) {
    let mut tries = 0;
    loop {
        tries += 1;
        let result = async {
            let mut connection = match client.take() {
                Some(connection) => connection,
                None => connector().await?,
            };
            connection.select(&group).await?;
            let lines = connection.xover(from, to).await?;
            Ok::<_, std::io::Error>((connection, lines))
        }
        .await;
        match result {
            Ok((connection, lines)) => return (Some(connection), Ok(lines)),
            // The failed connection was dropped with the error: the next try opens a new one.
            Err(error) if tries >= TRIES => return (None, Err(error)),
            Err(error) => {
                tracing::info!("retrying {group} {from}-{to}: {error}");
                tokio::time::sleep(Duration::from_millis(500 * u64::from(tries))).await;
            }
        }
    }
}

impl Pool {
    /// Opens up to `size` connections. When the provider refuses more (its limit, or the downloader
    /// uses them) the pool carries on with the ones it has.
    pub async fn open(connector: Connector, size: usize) -> std::io::Result<Self> {
        let mut idle = vec![connector().await?];
        while idle.len() < size {
            match connector().await {
                Ok(connection) => idle.push(connection),
                Err(error) => {
                    tracing::warn!("continuing with {} connections: {error}", idle.len());
                    break;
                }
            }
        }
        let size = idle.len();
        Ok(Self {
            connector,
            idle,
            size,
        })
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// A connection for a single request; hand it back with `put`.
    pub async fn take(&mut self) -> std::io::Result<Nntp> {
        match self.idle.pop() {
            Some(connection) => Ok(connection),
            None => (self.connector)().await,
        }
    }

    pub fn put(&mut self, connection: Nntp) {
        self.idle.push(connection);
    }

    /// The first and last article of a group, on a new connection when an idle one was dropped.
    pub async fn group(&mut self, name: &str) -> std::io::Result<(u64, u64)> {
        let mut connection = self.take().await?;
        let range = match connection.group(name).await {
            Ok(range) => range,
            Err(_) => {
                connection = (self.connector)().await?;
                connection.group(name).await?
            }
        };
        self.put(connection);
        Ok(range)
    }

    /// The overview of at most `size()` ranges, fetched at the same time, in the order asked.
    pub async fn overviews(
        &mut self,
        group: &str,
        ranges: &[(u64, u64)],
    ) -> Vec<std::io::Result<Vec<String>>> {
        let tasks: Vec<_> = ranges
            .iter()
            .map(|&range| {
                let client = self.idle.pop();
                tokio::spawn(fetch(
                    self.connector.clone(),
                    client,
                    group.to_string(),
                    range,
                ))
            })
            .collect();
        let mut results = Vec::with_capacity(tasks.len());
        for task in tasks {
            match task.await {
                Ok((client, result)) => {
                    self.idle.extend(client);
                    results.push(result);
                }
                Err(error) => results.push(Err(fail(error.to_string()))),
            }
        }
        results
    }

    pub async fn close(self) {
        for connection in self.idle {
            connection.quit().await;
        }
    }
}
