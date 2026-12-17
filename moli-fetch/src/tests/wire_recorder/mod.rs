//! Offline wire recorder: a local TLS server that captures the raw ClientHello
//! (before rustls sees it) and, for HTTP/2, the connection preface and first
//! request header block (before the `h2` server sees them). Tests compare the
//! records against fingerprints captured from real Chrome.

pub(crate) mod h2;
pub(crate) mod streams;
pub(crate) mod tls;

use std::{
    pin::Pin,
    sync::Arc,
    task::{Context as TaskContext, Poll},
};

use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};

pub(crate) use self::{h2::H2Preface, tls::ClientHello};

#[derive(Clone, Debug)]
pub(crate) struct ConnectionRecord {
    pub(crate) client_hello: ClientHello,
    pub(crate) alpn: Option<Vec<u8>>,
    pub(crate) h2: Option<H2Preface>,
    /// HTTP/1.1 request header lines (name, value) in wire order.
    pub(crate) http1_fields: Option<Vec<(String, String)>>,
}

/// Replays already-consumed bytes before reading from the inner stream.
struct Replay<S> {
    prefix: Vec<u8>,
    position: usize,
    inner: S,
}

impl<S> Replay<S> {
    fn new(prefix: Vec<u8>, inner: S) -> Self {
        Self {
            prefix,
            position: 0,
            inner,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Replay<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.position < self.prefix.len() {
            let count = buf.remaining().min(self.prefix.len() - self.position);
            let start = self.position;
            buf.put_slice(&self.prefix[start..start + count]);
            self.position += count;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Replay<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub(crate) struct WireRecorder {
    port: u16,
    records: Arc<Mutex<Vec<ConnectionRecord>>>,
    errors: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl WireRecorder {
    /// Starts a recorder offering `alpn` (server preference order).
    pub(crate) async fn start(alpn: &[&[u8]]) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let acceptor = recorder_tls_acceptor(alpn)?;
        let records = Arc::new(Mutex::new(Vec::new()));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn({
            let records = Arc::clone(&records);
            let errors = Arc::clone(&errors);
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let acceptor = acceptor.clone();
                    let records = Arc::clone(&records);
                    let errors = Arc::clone(&errors);
                    tokio::spawn(async move {
                        if let Err(error) = serve_connection(stream, acceptor, &records).await {
                            errors.lock().push(format!("{error:#}"));
                        }
                    });
                }
            }
        });
        Ok(Self {
            port,
            records,
            errors,
            task,
        })
    }

    /// A URL with a DNS name so the client sends SNI, as browsers do.
    pub(crate) fn url(&self, path: &str) -> String {
        format!("https://localhost:{}{path}", self.port)
    }

    pub(crate) fn records(&self) -> Vec<ConnectionRecord> {
        self.records.lock().clone()
    }

    /// The single recorded connection; fails on recorder errors.
    pub(crate) fn only_record(&self) -> Result<ConnectionRecord> {
        let errors = self.errors.lock().clone();
        if !errors.is_empty() {
            bail!("wire recorder errors: {errors:?}");
        }
        let records = self.records();
        match records.as_slice() {
            [record] => Ok(record.clone()),
            other => bail!("expected one recorded connection, got {}", other.len()),
        }
    }
}

impl Drop for WireRecorder {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn recorder_tls_acceptor(alpn: &[&[u8]]) -> Result<TlsAcceptor> {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])?;
    let mut config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.cert.der().to_vec())],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der())),
        )?;
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
    Ok(TlsAcceptor::from(Arc::new(config)))
}

async fn serve_connection(
    mut stream: TcpStream,
    acceptor: TlsAcceptor,
    records: &Mutex<Vec<ConnectionRecord>>,
) -> Result<()> {
    let mut raw = Vec::new();
    let handshake = loop {
        let mut chunk = [0; 4096];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            bail!("connection closed before a complete ClientHello");
        }
        raw.extend_from_slice(&chunk[..read]);
        if let Some(handshake) = tls::client_hello_handshake(&raw)? {
            break handshake;
        }
    };
    let client_hello = ClientHello::parse(&handshake)?;
    let mut tls = acceptor
        .accept(Replay::new(raw, stream))
        .await
        .context("recorder TLS accept failed")?;
    let alpn = tls.get_ref().1.alpn_protocol().map(<[u8]>::to_vec);
    if alpn.as_deref() == Some(b"h2") {
        let (preface, consumed) = h2::read_h2_preface(&mut tls).await?;
        records.lock().push(ConnectionRecord {
            client_hello,
            alpn,
            h2: Some(preface),
            http1_fields: None,
        });
        let mut connection = ::h2::server::handshake(Replay::new(consumed, tls)).await?;
        while let Some(request) = connection.accept().await {
            let (_, mut respond) = request?;
            let response = http::Response::builder()
                .status(200)
                .header("content-type", "text/plain")
                .body(())?;
            let mut body = respond.send_response(response, false)?;
            body.send_data("ok".into(), true)?;
        }
        return Ok(());
    }
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0; 1];
        if tls.read(&mut byte).await? == 0 {
            bail!("connection closed inside the HTTP/1.1 request head");
        }
        head.push(byte[0]);
    }
    let fields = String::from_utf8_lossy(&head)
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
        .collect();
    records.lock().push(ConnectionRecord {
        client_hello,
        alpn,
        h2: None,
        http1_fields: Some(fields),
    });
    tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
        .await?;
    tls.shutdown().await?;
    Ok(())
}
