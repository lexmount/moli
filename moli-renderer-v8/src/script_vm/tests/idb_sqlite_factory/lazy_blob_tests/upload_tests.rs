use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const CHUNK: usize = 64 * 1024;
const OK: &str = "200 OK";

enum Payload {
    Empty,
    Pattern,
    Zeroes(usize),
    Multipart,
    MultipartZeroes(usize),
}

async fn read_upload(listener: &TcpListener, path: &str, body: Payload) -> tokio::net::TcpStream {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(socket.read_u8().await.unwrap());
        assert!(head.len() < 8192);
    }
    let head = String::from_utf8(head).unwrap();
    assert!(
        head.to_ascii_lowercase()
            .starts_with(&format!("{path} http/")),
        "{head}"
    );
    let header = |key: &str| {
        head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case(key).then(|| value.trim())
        })
    };
    let len = header("Content-Length").map_or(0, |value| value.parse::<usize>().unwrap());
    if header("Expect") == Some("100-continue") {
        socket
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .await
            .unwrap();
    }
    match body {
        Payload::Empty => {
            assert_eq!(len, 0);
            assert_eq!(header("Content-Type"), None);
        }
        Payload::Multipart | Payload::MultipartZeroes(_) => {
            let size = if let Payload::MultipartZeroes(size) = body {
                size
            } else {
                200_000
            };
            let boundary = header("Content-Type")
                .unwrap()
                .strip_prefix("multipart/form-data; boundary=")
                .unwrap();
            assert!((size..size + 1000).contains(&len));
            let mut bytes = vec![0; len];
            socket.read_exact(&mut bytes).await.unwrap();
            let parts = moli_multipart::parse_multipart_form_data(&bytes, boundary).unwrap();
            assert_eq!(parts.len(), 2);
            assert_eq!(parts[0].body, b"before");
            assert_eq!(parts[1].filename.as_deref(), Some("file.bin"));
            assert_eq!(parts[1].body.len(), size);
            assert!(parts[1].body.iter().enumerate().all(|(i, b)| *b
                == if matches!(body, Payload::Multipart) {
                    (i % 251) as u8
                } else {
                    0
                }));
        }
        Payload::Pattern | Payload::Zeroes(_) => {
            assert_eq!(
                len,
                if let Payload::Zeroes(size) = body {
                    size
                } else {
                    200_000
                }
            );
            assert_eq!(header("Content-Type"), Some("application/octet-stream"));
            let mut buf = vec![0; CHUNK];
            for start in (0..len).step_by(CHUNK) {
                let count = CHUNK.min(len - start);
                socket.read_exact(&mut buf[..count]).await.unwrap();
                if matches!(body, Payload::Pattern) {
                    assert!(
                        buf[..count]
                            .iter()
                            .enumerate()
                            .all(|(i, b)| *b == ((start + i) % 251) as u8)
                    );
                } else {
                    assert!(buf[..count].iter().all(|b| *b == 0));
                }
            }
        }
    }
    socket
}

async fn receive(listener: &TcpListener, path: &str, body: Payload, status: &str) {
    let mut socket = read_upload(listener, path, body).await;
    socket
        .write_all(
            format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .as_bytes(),
        )
        .await
        .unwrap();
}

fn lock_large_blob(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let data = page
        .with_default_context_scope(|scope, _| {
            let key = crate::util::v8str(scope, "large");
            let value = scope
                .get_current_context()
                .global(scope)
                .get(scope, key.into())
                .unwrap();
            let blob = v8::Local::<v8::Object>::try_from(value).unwrap();
            Ok(crate::blob::blob_data_from_object(scope, blob).unwrap())
        })
        .unwrap();
    let (ready, locked) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let guard = std::thread::spawn(move || {
        data.hold_overflow_for_test(|| {
            ready.send(()).unwrap();
            // A synchronous read must fail the test instead of hanging the isolate.
            wait.recv_timeout(std::time::Duration::from_secs(15))
                .unwrap();
        });
    });
    locked.recv().unwrap();
    (release, guard)
}

#[tokio::test]
async fn native_multipart_form_submission_keeps_files_lazy_during_iframe_navigation() {
    const SIZE: usize = 32 * 1024 * 1024;
    for submit in ["submit", "requestSubmit"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            receive(&listener, "get /ping", Payload::Empty, OK).await;
            receive(&listener, "post /form", Payload::MultipartZeroes(SIZE), OK).await;
        });
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut page = crate::runtime::PageVmTaskExecutorTestHarness::new(
            url::Url::parse(&format!("http://{address}/page")).unwrap(),
            &loader,
        );
        page.eval(
            r#"
            globalThis.large = new File([new Uint8Array(32 * 1024 * 1024)], 'file.bin');
            globalThis.ping = '';
            globalThis.added = false;
            const frame = document.createElement('iframe');
            frame.name = 'target';
            const form = document.createElement('form');
            form.method = 'POST';
            form.action = '/form';
            form.target = 'target';
            form.enctype = 'multipart/form-data';
            form.addEventListener('formdata', e => {
                e.formData.append('field', 'before');
                e.formData.append('file', large);
                added = true;
            });
            const root = document.body || document.documentElement || document;
            root.appendChild(frame);
            root.appendChild(form);
        "#,
        )
        .unwrap();
        let (release, guard) = lock_large_blob(&mut page);
        assert_eq!(
            page.eval(&format!("form.{submit}(); String(added)"))
                .unwrap(),
            "true"
        );
        page.eval("fetch('/ping').then(r => r.text()).then(s => ping=s)")
            .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut page,
            &loader,
            "ping",
            "ok",
            "independent fetch while form file is locked",
        )
        .await;
        assert!(!server.is_finished());
        release.send(()).unwrap();
        guard.join().unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut page,
            &loader,
            "frame.contentDocument?.URL",
            &format!("http://{address}/form"),
            "iframe multipart navigation",
        )
        .await;
        server.await.unwrap();
    }
}

#[tokio::test]
async fn large_js_blob_fetch_returns_and_runs_other_tasks_while_disk_read_is_blocked() {
    const SIZE: usize = 32 * 1024 * 1024;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        receive(&listener, "get /ping", Payload::Empty, OK).await;
        receive(&listener, "post /upload", Payload::Zeroes(SIZE), OK).await;
    });
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = crate::runtime::PageVmTaskExecutorTestHarness::new(
        url::Url::parse(&format!("http://{address}/page")).unwrap(),
        &loader,
    );
    page.eval("globalThis.large = new Blob([new Uint8Array(32 * 1024 * 1024)], {type:'application/octet-stream'})").unwrap();
    let (release, guard) = lock_large_blob(&mut page);
    assert_eq!(
        page.eval(
            r#"
        globalThis.done = '';
        globalThis.ping = '';
        const result = fetch('/upload', {method:'POST', body:large});
        result.then(r => r.text()).then(s => done=s, e => done=String(e));
        fetch('/ping').then(r => r.text()).then(s => ping=s);
        String(result instanceof Promise)
    "#
        )
        .unwrap(),
        "true"
    );
    advance_page_task_executor_until_eval_equals(
        &mut page,
        &loader,
        "ping",
        "ok",
        "independent fetch while Blob is locked",
    )
    .await;
    assert_eq!(page.eval("done").unwrap(), "");
    release.send(()).unwrap();
    guard.join().unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut page,
        &loader,
        "done",
        "ok",
        "large Blob upload",
    )
    .await;
    server.await.unwrap();
}

#[tokio::test]
async fn lazy_blob_request_and_xhr_pull_one_range_and_replay_only_preserving_redirects() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        receive(
            &listener,
            "post /upload",
            Payload::Pattern,
            "307 Temporary Redirect\r\nLocation: /replay",
        )
        .await;
        receive(
            &listener,
            "post /replay",
            Payload::Pattern,
            "303 See Other\r\nLocation: /result",
        )
        .await;
        receive(&listener, "get /result", Payload::Empty, OK).await;
        receive(&listener, "post /xhr", Payload::Pattern, OK).await;
        receive(&listener, "post /form", Payload::Multipart, OK).await;
    });
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = crate::runtime::PageVmTaskExecutorTestHarness::new(
        url::Url::parse(&format!("http://{address}/page")).unwrap(),
        &loader,
    );
    let source = ControlledSource::install(&mut page);
    page.eval(
        r#"
        globalThis.done = '';
        globalThis.uploadEvents = [];
        const input = new Request('/upload', {method:'POST', body:controlledBlob});
        fetch(input.clone()).then(r => r.text()).then(text => {
            const xhr = new XMLHttpRequest();
            xhr.open('POST', '/xhr');
            for (const type of ['loadstart','progress','load','loadend']) {
                xhr.upload.addEventListener(type, e => uploadEvents.push([type, e.loaded, e.total]));
            }
            xhr.onload = async () => {
                const form = new FormData();
                form.append('field', 'before');
                form.append('file', controlledBlob, 'file.bin');
                const response = await fetch('/form', {method:'POST', body:form});
                done = text + xhr.responseText + await response.text();
            };
            xhr.onerror = () => done = 'xhr error';
            xhr.send(controlledBlob);
        }, e => done = String(e));
    "#,
    )
    .unwrap();
    for upload in 0..4 {
        let mut start = 0;
        while start < source.bytes.len() {
            wait_for_read(&source, &mut page, &loader).await;
            assert_eq!(page.eval("done").unwrap(), "");
            if upload == 2 {
                assert_eq!(
                    page.eval("uploadEvents.every(([type, loaded]) => (type === 'loadstart' || type === 'progress') && loaded < 200000)").unwrap(),
                    "true"
                );
            }
            let range = source.pending.lock()[0].0.clone();
            assert_eq!(range.start, start);
            assert!((1..=CHUNK).contains(&range.len()));
            if upload < 3 {
                assert_eq!(range.end, (start + CHUNK).min(source.bytes.len()));
            }
            start = range.end;
            source.finish(range);
        }
    }
    advance_page_task_executor_until_eval_equals(
        &mut page,
        &loader,
        "done",
        "okokok",
        "replayed Request, XHR and multipart",
    )
    .await;
    server.await.unwrap();
    assert_eq!(
        page.eval("JSON.stringify(uploadEvents.filter(([type, loaded]) => type !== 'progress' || loaded === 200000))").unwrap(),
        r#"[["loadstart",0,200000],["progress",200000,200000],["load",200000,200000],["loadend",200000,200000]]"#
    );
}

async fn wait_for_read(
    source: &ControlledSource,
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) {
    while source.pending.lock().is_empty() {
        tokio::select! {
            _ = source.requested.notified() => (),
            turn = wait_for_one_selected_page_task_executor_test_turn(page, loader) => {
                turn.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn xhr_pending_blob_read_reports_only_the_terminal_upload_event() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = crate::runtime::PageVmTaskExecutorTestHarness::new(
        url::Url::parse(&format!("http://{address}/page")).unwrap(),
        &loader,
    );
    let source = ControlledSource::install(&mut page);
    for outcome in ["error", "abort", "timeout"] {
        page.eval(
            r#"
            globalThis.events = [];
            globalThis.xhr = new XMLHttpRequest();
            xhr.open('POST', '/blocked');
            for (const type of ['loadstart','load','error','timeout','abort','loadend']) {
                xhr.upload.addEventListener(type, () => events.push(type));
            }
            xhr.onloadend = () => events.push('done');
            xhr.send(controlledBlob);
        "#,
        )
        .unwrap();
        wait_for_read(&source, &mut page, &loader).await;
        assert_eq!(page.eval("events.join(',')").unwrap(), "loadstart");
        match outcome {
            "abort" => {
                page.eval("xhr.abort()").unwrap();
            }
            "timeout" => {
                page.eval("xhr.timeout = 1").unwrap();
            }
            _ => {
                let (_, complete) = source.pending.lock().pop().unwrap();
                complete(Err(io::Error::other("upload failed")));
            }
        }
        advance_page_task_executor_until_eval_equals(
            &mut page,
            &loader,
            "events.join(',')",
            &format!("loadstart,{outcome},loadend,done"),
            "XHR failure with an outstanding Blob read",
        )
        .await;
        if outcome != "error" {
            source.finish(0..CHUNK);
        }
    }
}

#[tokio::test]
async fn xhr_upload_finishes_before_response_and_does_not_time_out_with_the_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = crate::runtime::PageVmTaskExecutorTestHarness::new(
        url::Url::parse(&format!("http://{address}/page")).unwrap(),
        &loader,
    );
    let source = ControlledSource::install(&mut page);
    for (input, payload, len) in [
        ("controlledBlob", Payload::Pattern, 200_000),
        ("new Uint8Array(1024)", Payload::Zeroes(1024), 1024),
        ("new Uint8Array(0)", Payload::Zeroes(0), 0),
    ] {
        page.eval(r#"
            globalThis.events = [];
            globalThis.xhr = new XMLHttpRequest();
            xhr.open('POST', '/wait');
            xhr.setRequestHeader('Content-Type', 'application/octet-stream');
            for (const type of ['loadstart','progress','load','loadend','error','timeout','abort']) {
                xhr.upload.addEventListener(type, e => events.push([type, e.loaded, e.total, xhr.readyState]));
            }
            xhr.ontimeout = () => events.push(['request-timeout']);
            xhr.onloadend = () => events.push(['done']);
        "#).unwrap();
        assert_eq!(
            page.eval(&format!("xhr.send({input}); events.map(e => e[0]).join()"))
                .unwrap(),
            "loadstart"
        );
        if input == "controlledBlob" {
            let mut start = 0;
            while start < len {
                wait_for_read(&source, &mut page, &loader).await;
                let range = source.pending.lock()[0].0.clone();
                assert_eq!(range.start, start);
                assert!((1..=CHUNK).contains(&range.len()));
                start = range.end;
                source.finish(range);
            }
        }
        let socket = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            read_upload(&listener, "post /wait", payload),
        )
        .await
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut page,
            &loader,
            "events.at(-1)[0]",
            "loadend",
            "upload while the server withholds its response",
        )
        .await;
        assert_eq!(
            page.eval("JSON.stringify(events.slice(-3))").unwrap(),
            format!(
                r#"[["progress",{len},{len},1],["load",{len},{len},1],["loadend",{len},{len},1]]"#
            )
        );
        page.eval("xhr.timeout = 1").unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut page,
            &loader,
            "events.at(-1)[0]",
            "done",
            "timeout awaiting response",
        )
        .await;
        assert_eq!(
            page.eval("events.map(e => e[0]).filter(t => t !== 'progress').join()")
                .unwrap(),
            "loadstart,load,loadend,request-timeout,done"
        );
        drop(socket);
    }
}
