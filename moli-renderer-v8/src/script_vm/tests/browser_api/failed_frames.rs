use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

struct FrameServer {
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl FrameServer {
    async fn spawn() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut chunk = [0; 1024];
                    let count = stream.read(&mut chunk).await.unwrap();
                    assert_ne!(count, 0, "a frame request ended before its headers");
                    request.extend_from_slice(&chunk[..count]);
                }
                let request = String::from_utf8(request).unwrap();
                let target = request.split(' ').nth(1).unwrap().to_owned();

                let head = match target.as_str() {
                    "/document" => "200 OK",
                    "/refuses-parent" => {
                        "200 OK\r\nContent-Security-Policy: frame-ancestors 'none'"
                    }
                    _ => "404 Not Found",
                };
                let response = format!(
                    "HTTP/1.1 {head}\r\nContent-Type: text/html\r\nContent-Length: 5\r\nConnection: close\r\n\r\nframe"
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        Self { port, task }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

impl Drop for FrameServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Shows the addresses one after the other in the same frame, and collects
/// what the parent reads from it in each `load` event.
const VISIT_ADDRESSES: &str = r#"
globalThis.outcomes = [];
(async () => {
    const frame = document.createElement("iframe");
    for (const address of
        ["/document", "/refuses-parent", "/document", "http://127.0.0.1:1/", "/document"]) {
        await new Promise(resolve => {
            frame.onload = resolve;
            frame.src = address;
            if (!frame.isConnected) {
                (document.body || document.documentElement).appendChild(frame);
            }
        });
        outcomes.push(frame.contentDocument
            ? frame.contentDocument.body.textContent : "no access");
    }
})();
"#;

#[tokio::test]
async fn a_frame_that_fails_shows_an_error_page_and_loads() {
    let server = FrameServer::spawn().await;
    let loader = static_http_loader([]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&server.url("/page"), &loader);
    vm.eval(VISIT_ADDRESSES).unwrap();

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "outcomes.join()",
        "frame,no access,frame,no access,frame",
        "every address must end in a load event",
    )
    .await;
}
