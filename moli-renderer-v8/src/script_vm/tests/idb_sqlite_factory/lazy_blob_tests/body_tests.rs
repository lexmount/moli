use super::*;

#[tokio::test]
async fn lazy_blob_popup_continuation_preserves_referrer_policy() {
    check_popup_blob_continuation_policy(false).await;
}

#[tokio::test]
async fn memory_blob_popup_continuation_preserves_referrer_policy() {
    check_popup_blob_continuation_policy(true).await;
}

async fn check_popup_blob_continuation_policy(in_memory: bool) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let root_url = format!("http://{address}/opener.html");
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                assert_eq!(socket.read(&mut byte).await.unwrap(), 1);
                head.push(byte[0]);
                assert!(head.len() < 8192);
            }
            let head = String::from_utf8(head).unwrap();
            let referer = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("referer")
                    .then(|| value.trim().to_owned())
            });
            requests.push((head.lines().next().unwrap().to_owned(), referer));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        }
        requests
    });
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = crate::runtime::PageVmTaskExecutorTestHarness::new(
        url::Url::parse(&root_url).unwrap(),
        &loader,
    );
    let source = ControlledSource::install(&mut page);
    let read_expression = if in_memory {
        "new Blob(['memory'])"
    } else {
        "controlledBlob.slice(0, 7)"
    };
    page.eval(&format!(
        r#"
        const topPolicy = document.createElement('meta');
        topPolicy.name = 'referrer'; topPolicy.content = 'unsafe-url';
        document.head.appendChild(topPolicy);
        globalThis.popupBlobReadStarted = false;
        globalThis.popupBlobPolicyResult = 'pending';
        globalThis.blobPolicyPopup = window.open('about:blank');
        const popupPolicy = blobPolicyPopup.document.createElement('meta');
        popupPolicy.name = 'referrer'; popupPolicy.content = 'no-referrer';
        blobPolicyPopup.document.head.appendChild(popupPolicy);
        blobPolicyPopup.onmessage = async () => {{
            popupBlobReadStarted = true;
            await ({read_expression}).text();
            const xhr = new XMLHttpRequest();
            xhr.open('GET', 'http://{address}/popup-probe');
            xhr.onload = () => {{ popupBlobPolicyResult = xhr.responseText; }};
            xhr.onerror = () => {{ popupBlobPolicyResult = 'error'; }};
            xhr.send();
        }};
        blobPolicyPopup.postMessage('read', '*');
        'queued';
    "#
    ))
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut page,
        &loader,
        "String(popupBlobReadStarted)",
        "true",
        "popup starts its Blob read",
    )
    .await;
    if !in_memory {
        source.finish(0..7);
    }
    advance_page_task_executor_until_eval_equals(
        &mut page,
        &loader,
        "popupBlobPolicyResult",
        "ok",
        "popup XHR after Blob completion",
    )
    .await;
    page.eval(&format!(
        r#"
        globalThis.openerBlobPolicyResult = 'pending';
        const openerXhr = new XMLHttpRequest();
        openerXhr.open('GET', 'http://{address}/opener-probe');
        openerXhr.onload = () => {{ openerBlobPolicyResult = openerXhr.responseText; }};
        openerXhr.send();
        'queued';
    "#
    ))
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut page,
        &loader,
        "openerBlobPolicyResult",
        "ok",
        "opener keeps its own policy after the popup checkpoint",
    )
    .await;
    let requests = server.await.unwrap();
    assert!(requests[0].0.contains("/popup-probe"));
    assert_eq!(
        requests[0].1, None,
        "popup continuation must keep no-referrer"
    );
    assert!(requests[1].0.contains("/opener-probe"));
    assert_eq!(requests[1].1.as_deref(), Some(root_url.as_str()));
}

#[derive(Debug)]
struct ImmediateSource {
    fail: bool,
}

impl BlobSource for ImmediateSource {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        complete(if self.fail {
            Err(io::Error::other("injected Blob source failure"))
        } else {
            Ok(b"payload"[range].to_vec())
        });
    }
}

fn install_body_blob(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    name: &'static str,
    fail: bool,
) {
    page.with_default_context_scope(|scope, _| {
        let data = BlobData::from_source(Arc::new(ImmediateSource { fail }), 7);
        let object =
            crate::blob::build_blob_object_from_data(scope, data, "text/x-test".into()).unwrap();
        let name = crate::util::v8str(scope, name);
        assert_eq!(
            scope
                .get_current_context()
                .global(scope)
                .set(scope, name.into(), object.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn unreadable_blob_and_multipart_bodies_fail_without_string_coercion() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    install_body_blob(&mut page, "unreadableBlob", true);
    let result = run(&mut page, &loader, r#"
        let coercions = 0;
        const coerce = () => { ++coercions; throw new RangeError('must not stringify unreadable Blob'); };
        Blob.prototype.toString = coerce;
        File.prototype.toString = coerce;
        FormData.prototype.toString = coerce;
        const file = new File([unreadableBlob], 'bad.bin');
        const form = new FormData();
        form.append('good', 'prefix');
        form.append('bad', file);
        const errors = [];
        const checkBodyRead = async operation => {
            let object;
            try { object = operation(); }
            catch (error) { errors.push(['construction', error.name]); return; }
            try { await object.text(); errors.push(['read', 'success']); }
            catch (error) { errors.push(['read', error.name]); }
        };
        for (const body of [unreadableBlob, file, form]) {
            await checkBodyRead(() => new Request('/unused', {method:'POST', body}));
            await checkBodyRead(() => new Response(body));
            try { await fetch('/unused', {method:'POST', body}); errors.push('success'); }
            catch (error) { errors.push(error.name); }
            const xhr = new XMLHttpRequest();
            xhr.open('POST', '/unused');
            errors.push(await new Promise(resolve => {
                xhr.onerror = xhr.onload = e => resolve([e.type, xhr.status]);
                try { xhr.send(body); }
                catch (error) { resolve(['send', error.name]); }
            }));
            xhr.abort();
        }
        return [errors, coercions];
    "#).await;
    assert_eq!(
        result,
        r#"[[["read","NotReadableError"],["read","NotReadableError"],"TypeError",["error",0],["read","NotReadableError"],["read","NotReadableError"],"TypeError",["error",0],["read","NotReadableError"],["read","NotReadableError"],"TypeError",["error",0]],0]"#
    );
}

#[tokio::test]
async fn readable_source_bodies_preserve_bytes_mime_and_multipart_file_fields() {
    let manager = manager(None);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = page(&manager, &loader);
    install_body_blob(&mut page, "readableBlob", false);
    let result = run(
        &mut page,
        &loader,
        r#"
        const request = new Request('/unused', {method:'POST', body:readableBlob});
        const response = new Response(readableBlob);
        const form = new FormData();
        form.append('greeting', 'hello');
        form.append('upload', readableBlob, 'kept.bin');
        const multipart = new Response(form);
        const text = await multipart.text();
        return [await request.text(), request.headers.get('content-type'),
            await response.text(), response.headers.get('content-type'),
            multipart.headers.get('content-type').startsWith('multipart/form-data; boundary='),
            text.includes('name="greeting"\r\n\r\nhello'),
            text.includes('name="upload"; filename="kept.bin"'),
            text.includes('Content-Type: text/x-test'), text.includes('\r\n\r\npayload\r\n')];
    "#,
    )
    .await;
    assert_eq!(
        result,
        r#"["payload","text/x-test","payload","text/x-test",true,true,true,true,true]"#
    );
    page.with_default_context_scope(|scope, _| {
        let name = crate::util::v8str(scope, "readableBlob");
        let blob = scope
            .get_current_context()
            .global(scope)
            .get(scope, name.into())
            .unwrap();
        let prepared = crate::network_host::prepare_xhr_send_body(scope, blob).unwrap();
        let Some(moli_fetch::UploadBody::Blob(data)) = prepared.body else {
            panic!("XHR must retain the Blob source")
        };
        assert_eq!(data.len(), 7);
        assert_eq!(
            prepared.default_content_type.as_deref(),
            Some("text/x-test")
        );
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn unreadable_blob_uploads_reject_before_transport_and_allow_body_override() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                assert_eq!(socket.read(&mut byte).await.unwrap(), 1);
                head.push(byte[0]);
                assert!(head.len() < 8192);
            }
            let head = String::from_utf8(head).unwrap();
            let mut first = head.lines().next().unwrap().split_whitespace();
            let method = first.next().unwrap().to_owned();
            let path = first.next().unwrap().to_owned();
            let length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await.unwrap();
            let done = path == "/control";
            requests.push((method, path, body));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            if done {
                return requests;
            }
        }
    });
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = crate::runtime::PageVmTaskExecutorTestHarness::new(
        url::Url::parse(&format!("http://{address}/page")).unwrap(),
        &loader,
    );
    install_body_blob(&mut page, "unreadableBlob", true);
    page.eval(&format!(r#"
        globalThis.blobUploadResult = null;
        (async () => {{
            let coercions = 0;
            const coerce = () => {{ coercions++; throw Error('must not coerce unreadable body'); }};
            Blob.prototype.toString = coerce;
            File.prototype.toString = coerce;
            FormData.prototype.toString = coerce;
            const file = new File([unreadableBlob], 'bad.bin');
            const form = new FormData(); form.append('bad', file);
            const outcomes = [];
            for (const [kind, body] of [['blob', unreadableBlob], ['file', file], ['form', form]]) {{
                for (const inherited of [false, true]) {{
                    const label = kind + (inherited ? '/request' : '/direct');
                    try {{
                        const input = inherited
                            ? new Request('http://{address}/' + label, {{method:'POST', body}})
                            : 'http://{address}/' + label;
                        await fetch(input, inherited ? undefined : {{method:'POST', body}});
                        outcomes.push([label, 'fulfilled']);
                    }} catch (error) {{ outcomes.push([label, error.name]); }}
                }}
            }}
            const original = new Request('http://{address}/replacement', {{method:'POST', body:unreadableBlob}});
            let replacement;
            try {{ replacement = await (await fetch(original, {{body:'replacement'}})).text(); }}
            catch (error) {{ replacement = error.name; }}
            const control = await (await fetch('http://{address}/control')).text();
            return [outcomes, replacement, original.bodyUsed, control, coercions];
        }})().then(value => blobUploadResult = value,
            error => blobUploadResult = ['unexpected', String(error.stack || error)]);
    "#)).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut page,
        &loader,
        "String(blobUploadResult !== null)",
        "true",
        "unreadable Blob upload with a responding HTTP endpoint",
    )
    .await;
    let facts: serde_json::Value =
        serde_json::from_str(&page.eval("JSON.stringify(blobUploadResult)").unwrap()).unwrap();
    let requests = server.await.unwrap();
    assert_eq!(
        facts[0],
        serde_json::json!([
            ["blob/direct", "TypeError"],
            ["blob/request", "TypeError"],
            ["file/direct", "TypeError"],
            ["file/request", "TypeError"],
            ["form/direct", "TypeError"],
            ["form/request", "TypeError"],
        ])
    );
    assert_eq!(
        facts[1], "ok",
        "explicit body replacement must skip the old Blob read"
    );
    assert_eq!(
        facts[2], false,
        "body replacement must leave its input unused"
    );
    assert_eq!(facts[3], "ok", "the HTTP endpoint must actually respond");
    assert_eq!(facts[4], 0);
    assert_eq!(
        requests,
        vec![
            (
                "POST".into(),
                "/replacement".into(),
                b"replacement".to_vec()
            ),
            ("GET".into(), "/control".into(), Vec::new()),
        ],
        "unreadable bodies must never reach transport"
    );
}

#[tokio::test]
async fn constructed_lazy_blob_bodies_wait_for_consumption_and_deliver_io_results() {
    for fail in [false, true] {
        let manager = manager(None);
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut page = page(&manager, &loader);
        let source = ControlledSource::install(&mut page);
        assert_eq!(
            page.eval(
                r#"(() => {
                const blob = controlledBlob.slice(100,108,'text/x-control');
                globalThis.constructedBodies = [
                    new Request('/unused', {method:'POST', body:blob}), new Response(blob)
                ];
                return constructedBodies.map(body =>
                    body.headers.get('content-type') + ':' + body.bodyUsed).join('|');
            })()"#
            )
            .unwrap(),
            "text/x-control:false|text/x-control:false",
        );
        assert!(
            source.pending.lock().is_empty(),
            "constructing a Blob body must not start or block on source I/O"
        );
        page.eval(r#"
            globalThis.bodyReads = ['pending','pending'];
            constructedBodies.forEach((body,index) => body.text().then(
                text => bodyReads[index] = 'text:' + text,
                error => bodyReads[index] = error instanceof DOMException ? error.name : 'wrong error brand'
            ));
        "#).unwrap();
        let pending = std::mem::take(&mut *source.pending.lock());
        assert_eq!(
            pending.len(),
            2,
            "both bodies must read their native Blob source"
        );
        for (range, complete) in pending {
            assert_eq!(range, 100..108);
            complete(if fail {
                Err(io::Error::other("controlled body source failure"))
            } else {
                Ok(source.bytes[range].to_vec())
            });
        }
        assert_eq!(
            page.eval("bodyReads.join('|')").unwrap(),
            "pending|pending",
            "source completion cannot settle public Body promises inline"
        );
        advance_page_task_executor_until_eval_equals(
            &mut page,
            &loader,
            "bodyReads.join('|')",
            if fail {
                "NotReadableError|NotReadableError"
            } else {
                "text:defghijk|text:defghijk"
            },
            "controlled native Blob body consumption",
        )
        .await;
        drop(page);
        manager.lock().shutdown_sqlite().unwrap();
    }
}
