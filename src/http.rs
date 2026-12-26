// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! A small HTTP client whose connections belong to one line.
use crate::{
    core::{Conn, Core, Line},
    dns, net,
};
use anyhow::{bail, Context as _, Result};
use bytes::Bytes;
use http_body_util::Empty;
use hyper::{body::Incoming, client::conn::http1, header, Request, Response};
use hyper_util::rt::TokioIo;
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};
use tokio_rustls::{rustls, TlsConnector};
use url::Url;

pub const AGENT: &str = concat!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Rawafed/", env!("CARGO_PKG_VERSION"));

#[allow(deprecated)] // ring builds everywhere without extra tools
fn tls() -> TlsConnector {
    static C: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    C.get_or_init(|| {
        let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        // Also what this PC trusts: some antivirus programs and offices put their own certificate in between.
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    })
    .clone()
    .into()
}

/// Counts what passes, for the speeds on screen.
struct Counted<S>(S, Arc<Conn>);
impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let was = b.filled().len();
        let r = Pin::new(&mut self.0).poll_read(cx, b);
        self.1.add_rx(b.filled().len() - was);
        r
    }
}
impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.0).poll_write(cx, b);
        if let Poll::Ready(Ok(n)) = r {
            self.1.add_tx(n);
        }
        r
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// An open connection to one server. Reused for request after request.
pub struct Client {
    send: http1::SendRequest<Empty<Bytes>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Client {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Client {
    pub async fn open(core: &Arc<Core>, line: &Arc<Line>, url: &Url, label: &str) -> Result<Self> {
        let host = url.host_str().context("the link has no server name")?.to_string();
        let port = url.port_or_known_default().context("unknown port")?;
        let secure = match url.scheme() {
            "https" => true,
            "http" => false,
            _ => bail!("only http and https links work"),
        };
        let ips = dns::resolve(core, &host).await?;
        // Streams of one download spread over the server's addresses.
        let first = rand::random_range(0..ips.len());
        let mut last = None;
        for i in 0..ips.len().min(3) {
            let to = SocketAddr::from((ips[(first + i) % ips.len()], port));
            match net::tcp(line, to, Duration::from_secs(8)).await {
                Ok(s) => return Self::hello(s, core.open_on(line, label, to), &host, secure).await,
                Err(e) => last = Some(e),
            }
        }
        Err(last.map(Into::into).unwrap_or_else(|| anyhow::anyhow!("no address")))
    }

    async fn hello(s: TcpStream, conn: Arc<Conn>, host: &str, secure: bool) -> Result<Self> {
        let s = Counted(s, conn);
        let limit = Duration::from_secs(12);
        let (send, task) = if secure {
            let name = rustls::pki_types::ServerName::try_from(host.to_string())?;
            let s = tokio::time::timeout(limit, tls().connect(name, s)).await.context("the server didn't answer")??;
            let (send, c) = http1::handshake(TokioIo::new(s)).await?;
            (send, tokio::spawn(async move { drop(c.await) }))
        } else {
            let (send, c) = http1::handshake(TokioIo::new(s)).await?;
            (send, tokio::spawn(async move { drop(c.await) }))
        };
        Ok(Self { send, task })
    }

    pub async fn get(&mut self, url: &Url, range: Option<(u64, u64)>) -> Result<Response<Incoming>> {
        let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
        let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
        let mut r = Request::get(path)
            .header(header::HOST, host)
            .header(header::USER_AGENT, AGENT)
            .header(header::ACCEPT, "*/*")
            .header(header::ACCEPT_ENCODING, "identity");
        if let Some((a, b)) = range {
            r = r.header(header::RANGE, format!("bytes={a}-{b}"));
        }
        let req = r.body(Empty::new())?;
        tokio::time::timeout(Duration::from_secs(20), async {
            self.send.ready().await?;
            self.send.send_request(req).await
        })
        .await
        .context("the server didn't answer")?
        .map_err(Into::into)
    }
}

/// Reads a short page whole.
pub async fn text(core: &Arc<Core>, line: &Arc<Line>, url: &str) -> Result<String> {
    use http_body_util::{BodyExt, Limited};
    let url = Url::parse(url)?;
    let mut c = Client::open(core, line, &url, crate::SELF).await?;
    let r = c.get(&url, None).await?;
    anyhow::ensure!(r.status().is_success(), "HTTP {}", r.status());
    let b = Limited::new(r.into_body(), 64 * 1024).collect().await.map_err(|e| anyhow::anyhow!(e))?.to_bytes();
    Ok(String::from_utf8_lossy(&b).into_owned())
}
