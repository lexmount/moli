//! The Chrome network profile through an HTTP CONNECT proxy: the CONNECT
//! request matches Chromium 158's (local capture), and the tunneled
//! ClientHello and HTTP/2 preface are the ones sent without a proxy.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::net_profile::{DEADLINE, chrome_config, insecure_config, navigation, record_one};
use super::wire_recorder::WireRecorder;
use super::*;

/// One-connection CONNECT proxy to loopback; returns the CONNECT header lines.
async fn connect_proxy() -> Result<(String, tokio::task::JoinHandle<Result<Vec<String>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move {
        let (mut downstream, _) = listener.accept().await?;
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            downstream.read_exact(&mut byte).await?;
            head.push(byte[0]);
        }
        let head = String::from_utf8(head)?;
        let mut lines = head.split("\r\n").filter(|line| !line.is_empty());
        let request_line = lines.next().context("empty CONNECT head")?;
        let authority = request_line
            .strip_prefix("CONNECT ")
            .and_then(|rest| rest.split(' ').next())
            .context("not a CONNECT request")?;
        let port: u16 = authority.rsplit(':').next().context("port")?.parse()?;
        let mut upstream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        downstream
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await?;
        let fields = lines.map(str::to_owned).collect();
        // The client closes the tunnel when its connection is dropped.
        let _ = tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await;
        Ok(fields)
    });
    Ok((url, task))
}

async fn record_through_proxy(
    mut config: FetchConfig,
) -> Result<(Vec<String>, super::wire_recorder::ConnectionRecord)> {
    let recorder = WireRecorder::start(&[b"h2", b"http/1.1"]).await?;
    let (proxy, task) = connect_proxy().await?;
    config.set_http_proxy(Some(proxy));
    let record = {
        let client = FetchClient::new(&config, new_shared_browser_cookie_store());
        let response =
            tokio::time::timeout(DEADLINE, client.fetch(navigation(&recorder.url("/wire"))?))
                .await??;
        assert_eq!(response.status, 200);
        recorder.only_record()?
    };
    let fields = tokio::time::timeout(DEADLINE, task).await???;
    Ok((fields, record))
}

fn names(fields: &[String]) -> Vec<&str> {
    fields
        .iter()
        .filter_map(|line| line.split_once(':').map(|(name, _)| name))
        .collect()
}

#[tokio::test]
async fn chrome_profile_connect_request_matches_chrome() -> Result<()> {
    let (fields, _) = record_through_proxy(chrome_config()).await?;
    assert_eq!(names(&fields), ["Host", "Proxy-Connection", "User-Agent"]);
    assert_eq!(fields[1], "Proxy-Connection: keep-alive");
    Ok(())
}

#[tokio::test]
async fn default_profile_connect_request_is_unchanged() -> Result<()> {
    let (fields, _) = record_through_proxy(insecure_config()).await?;
    assert_eq!(names(&fields), ["Host", "User-Agent", "Proxy-Connection"]);
    assert_eq!(fields[2], "Proxy-Connection: Keep-Alive");
    Ok(())
}

#[tokio::test]
async fn chrome_profile_tunnel_keeps_the_direct_fingerprint() -> Result<()> {
    let direct = record_one(chrome_config(), navigation, &[b"h2", b"http/1.1"]).await?;
    let (_, tunneled) = record_through_proxy(chrome_config()).await?;
    assert_eq!(tunneled.client_hello.ja4_r(), direct.client_hello.ja4_r());
    assert_eq!(tunneled.client_hello.alps, direct.client_hello.alps);
    let (direct, tunneled) = (
        direct.h2.context("direct h2")?,
        tunneled.h2.context("tunneled h2")?,
    );
    assert_eq!(tunneled.akamai(), direct.akamai());
    assert_eq!(tunneled.header_names(), direct.header_names());
    assert_eq!(tunneled.headers_priority, direct.headers_priority);
    Ok(())
}
