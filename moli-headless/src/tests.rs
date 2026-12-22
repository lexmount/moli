use super::*;
use std::{
    ffi::CString,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    time::Instant,
};

fn serve(listener: &TcpListener, path: &str) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let start = Instant::now();
    let stream = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "no request for {path}"
                );
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("{e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.starts_with(&format!("GET {path} ")), "{line}");
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            return stream;
        }
    }
}

const REQUEST_SIZE: usize = size_of::<MoliHeadlessRequest>();

fn request(url: &CStr) -> MoliHeadlessRequest {
    MoliHeadlessRequest {
        url: url.as_ptr(),
        timeout_ms: 10_000,
        ..Default::default()
    }
}

fn copy(bytes: MoliHeadlessBytes) -> Vec<u8> {
    if bytes.len == 0 {
        return vec![];
    }
    // SAFETY: tests copy the bytes before dropping the job.
    unsafe { std::slice::from_raw_parts(bytes.data, bytes.len).to_vec() }
}

#[test]
fn renders_after_redirect_and_selector_with_repeated_error_response_headers() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        serve(&listener, "/").write_all(b"HTTP/1.1 302 Found\r\nLocation: /final\r\nX-Redirect: omit\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        serve(&listener, "/final").write_all(b"HTTP/1.1 418 Teapot\r\nContent-Type: text/html; charset=utf-8\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\nX-Raw: \xff\r\nConnection: close\r\n\r\n<!doctype html><body><script>setTimeout(()=>{let p=document.createElement('p');p.id='done';p.textContent=6*7;document.body.append(p)},30)</script>").unwrap();
    });
    let directory = tempfile::tempdir().unwrap();
    let root = CString::new(directory.path().to_str().unwrap()).unwrap();
    let url = CString::new(origin.as_str()).unwrap();
    let req = MoliHeadlessRequest {
        wait_selector: c"#done".as_ptr(),
        javascript: c"const p = document.querySelector('#done'); new Promise(resolve => setTimeout(() => { p.textContent += ' ✓'; resolve(p); }, 10))".as_ptr(),
        temporary_root: root.as_ptr(),
        ..request(&url)
    };
    let job = &MoliHeadless::default();
    let code = unsafe { moli_headless_render(Some(job), &req, REQUEST_SIZE) };
    server.join().unwrap();
    let response = moli_headless_response(Some(job));
    assert_eq!(
        code,
        OK,
        "{}",
        String::from_utf8_lossy(&copy(response.error))
    );
    assert_eq!(response.http_status, 418);
    assert_eq!(
        copy(response.final_url),
        format!("{origin}/final").as_bytes()
    );
    assert!(
        String::from_utf8(copy(response.html))
            .unwrap()
            .contains(r#"<p id="done">42 ✓</p>"#)
    );
    let headers: Vec<_> = (0..response.header_count)
        .map(|i| {
            let header = moli_headless_header(Some(job), i);
            (copy(header.name).to_ascii_lowercase(), copy(header.value))
        })
        .collect();
    let values = |name| {
        headers
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(values(b"set-cookie".as_slice()), [b"a=1", b"b=2"]);
    assert_eq!(values(b"x-raw".as_slice()), [b"\xff"]);
    assert!(values(b"x-redirect".as_slice()).is_empty());
    assert_eq!(
        moli_headless_header(Some(job), response.header_count)
            .name
            .len,
        0
    );
    assert_eq!(directory.path().read_dir().unwrap().count(), 0);
}

#[test]
fn script_failures_and_pending_promises_do_not_return_partial_html() {
    for (script, expected) in [
        (c"throw new Error('test failure')", SCRIPT_ERROR),
        (c"Promise.reject(new Error('test failure'))", SCRIPT_ERROR),
        (c"new Promise(() => {})", TIMEOUT),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = CString::new(format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = thread::spawn(move || {
            serve(&listener, "/").write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<body>initial").unwrap();
        });
        let req = MoliHeadlessRequest {
            javascript: script.as_ptr(),
            timeout_ms: if expected == TIMEOUT { 1500 } else { 10000 },
            ..request(&url)
        };
        let job = &MoliHeadless::default();
        let code = unsafe { moli_headless_render(Some(job), &req, REQUEST_SIZE) };
        server.join().unwrap();
        let response = moli_headless_response(Some(job));
        let error = String::from_utf8(copy(response.error)).unwrap();
        assert_eq!(code, expected, "{script:?}: {error}");
        assert_eq!(response.html.len, 0);
        if expected == SCRIPT_ERROR {
            assert!(error.contains("test failure"), "{error}");
        }
    }
}

#[test]
fn cancelling_while_awaiting_a_script_drops_the_job() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = CString::new(format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let job = &MoliHeadless::default();
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let req = MoliHeadlessRequest {
                javascript: c"new Promise(() => { fetch('/started'); })".as_ptr(),
                ..request(&url)
            };
            unsafe { moli_headless_render(Some(job), &req, REQUEST_SIZE) }
        });
        serve(&listener, "/").write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<body>initial").unwrap();
        let _held = serve(&listener, "/started");
        moli_headless_cancel(Some(job));
        assert_eq!(worker.join().unwrap(), CANCELLED);
    });
}

#[test]
fn no_document_statuses_fail_before_waiting_but_empty_and_error_pages_render() {
    for (status, selector, expected) in [
        (204, None, NAVIGATION_ERROR),
        (204, Some(c"#never"), NAVIGATION_ERROR),
        (205, None, NAVIGATION_ERROR),
        (205, Some(c"#never"), NAVIGATION_ERROR),
        (200, None, OK),
        (500, Some(c"#ready"), OK),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = CString::new(format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = thread::spawn(move || {
            let body = if status == 500 {
                "<body><script>document.body.id='ready'</script>"
            } else {
                ""
            };
            write!(serve(&listener, "/"), "HTTP/1.1 {status} Test\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let req = MoliHeadlessRequest {
            wait_selector: selector.map_or(ptr::null(), CStr::as_ptr),
            ..request(&url)
        };
        let job = &MoliHeadless::default();
        let code = unsafe { moli_headless_render(Some(job), &req, REQUEST_SIZE) };
        server.join().unwrap();
        let response = moli_headless_response(Some(job));
        assert_eq!(code, expected, "HTTP {status}, selector {selector:?}");
        if expected == OK {
            assert_eq!(response.http_status, status);
            assert_ne!(response.html.len, 0);
        } else {
            assert_eq!(response.html.len, 0);
            assert_ne!(response.error.len, 0);
        }
    }
}

#[test]
fn invalid_temporary_root_reports_engine_error_before_navigation() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let root = CString::new(file.path().to_str().unwrap()).unwrap();
    let req = MoliHeadlessRequest {
        temporary_root: root.as_ptr(),
        ..request(c"https://example.invalid/")
    };
    let job = &MoliHeadless::default();
    assert_eq!(
        unsafe { moli_headless_render(Some(job), &req, REQUEST_SIZE) },
        ENGINE_ERROR
    );
    assert_ne!(moli_headless_response(Some(job)).error.len, 0);
}

#[test]
fn jobs_sharing_an_app_cache_own_distinct_profiles() {
    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path();
    let sentinel = cache.join("unrelated");
    std::fs::write(&sentinel, b"keep").unwrap();
    let root = CString::new(cache.to_str().unwrap()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = CString::new(format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let render = |job: &MoliHeadless| {
        let req = MoliHeadlessRequest {
            temporary_root: root.as_ptr(),
            ..request(&url)
        };
        unsafe { moli_headless_render(Some(job), &req, REQUEST_SIZE) }
    };
    let profiles = || {
        cache
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.join("moli-profile.lock").is_file())
            .collect::<Vec<_>>()
    };
    let first = MoliHeadless::default();
    let second = MoliHeadless::default();
    thread::scope(|scope| {
        let pending = scope.spawn(|| render(&first));
        let _held = serve(&listener, "/");
        let first_profile = profiles();
        assert_eq!(first_profile.len(), 1);
        let another = scope.spawn(|| render(&second));
        let mut response = serve(&listener, "/");
        assert_eq!(profiles().len(), 2);
        response.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<body>done").unwrap();
        drop(response);
        assert_eq!(another.join().unwrap(), OK);
        assert_eq!(profiles(), first_profile);
        moli_headless_cancel(Some(&first));
        assert_eq!(pending.join().unwrap(), CANCELLED);
    });
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    assert_eq!(cache.read_dir().unwrap().count(), 1);
}

#[test]
fn cancel_wakes_in_flight_navigation_without_waiting_for_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = CString::new(format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let job = &MoliHeadless::default();
    thread::scope(|scope| {
        let worker = scope
            .spawn(|| unsafe { moli_headless_render(Some(job), &request(&url), REQUEST_SIZE) });
        let _held_open = serve(&listener, "/");
        moli_headless_cancel(Some(job));
        assert_eq!(worker.join().unwrap(), CANCELLED);
    });
    assert_eq!(
        unsafe { moli_headless_render(Some(job), &request(&url), REQUEST_SIZE) },
        ALREADY_STARTED
    );
    assert_eq!(
        copy(moli_headless_response(Some(job)).error),
        b"render cancelled"
    );
}

#[test]
fn cancellation_before_start_and_bad_inputs_have_distinct_codes() {
    assert_eq!(moli_headless_abi_version(), 2);
    let job = &MoliHeadless::default();
    moli_headless_cancel(Some(job));
    moli_headless_cancel(Some(job));
    assert_eq!(
        unsafe {
            moli_headless_render(
                Some(job),
                &request(c"https://unused.invalid/"),
                REQUEST_SIZE,
            )
        },
        CANCELLED
    );
    for url in [c"file:///tmp/test", c"invalid", c"\xff"] {
        let job = &MoliHeadless::default();
        assert_eq!(
            unsafe { moli_headless_render(Some(job), &request(url), REQUEST_SIZE) },
            INVALID_ARGUMENT
        );
        assert!(moli_headless_response(Some(job)).error.len > 0);
    }
    assert_eq!(
        unsafe { moli_headless_render(None, ptr::null(), REQUEST_SIZE) },
        INVALID_ARGUMENT
    );
}

#[test]
fn absent_selector_consumes_the_render_budget() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = CString::new(format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let server = thread::spawn(move || {
        serve(&listener, "/").write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<body>loading").unwrap();
    });
    let req = MoliHeadlessRequest {
        timeout_ms: 1500,
        wait_selector: c"#never".as_ptr(),
        ..request(&url)
    };
    let job = &MoliHeadless::default();
    assert_eq!(
        unsafe { moli_headless_render(Some(job), &req, REQUEST_SIZE) },
        TIMEOUT
    );
    server.join().unwrap();
}

#[test]
fn original_request_size_includes_timeout_but_omits_script() {
    #[repr(C)]
    struct Original {
        url: *const c_char,
        wait_selector: *const c_char,
        temporary_root: *const c_char,
        ca_bundle: *const c_char,
        timeout_ms: u32,
    }
    let req = MoliHeadlessRequest {
        javascript: c"\xff".as_ptr(),
        ..request(c"https://unused.invalid/")
    };
    assert_eq!(
        size_of::<Original>(),
        offset_of!(MoliHeadlessRequest, javascript)
    );
    let prefix = unsafe { MoliHeadlessRequest::read_prefix(&req, size_of::<Original>()) }.unwrap();
    let options = unsafe { Options::parse(&prefix) }.unwrap();
    assert_eq!(options.timeout, Duration::from_secs(10));
    assert!(options.javascript.is_none());
    assert!(matches!(
        unsafe { Options::parse(&req) },
        Err(Failure(INVALID_ARGUMENT, _))
    ));
}

#[test]
fn short_request_reads_only_the_supplied_fields_and_defaults_the_rest() {
    // This allocation really ends after wait_selector.
    let prefix = [c"https://unused.invalid/".as_ptr(), c"#ready".as_ptr()];
    let raw =
        unsafe { MoliHeadlessRequest::read_prefix(prefix.as_ptr().cast(), size_of_val(&prefix)) }
            .unwrap();
    let options = unsafe { Options::parse(&raw) }.unwrap();
    assert_eq!(options.selector.as_deref(), Some("#ready"));
    assert_eq!(options.timeout, Duration::from_secs(30));
    assert!(options.ca_bundle.is_none() && options.profile_parent.is_none());

    // A caller can also deliberately omit populated trailing fields.
    let req = MoliHeadlessRequest {
        wait_selector: c"\xff".as_ptr(),
        ..request(c"https://unused.invalid/")
    };
    let job = &MoliHeadless::default();
    moli_headless_cancel(Some(job));
    let size = offset_of!(MoliHeadlessRequest, wait_selector);
    assert_eq!(
        unsafe { moli_headless_render(Some(job), &req, size) },
        CANCELLED
    );
}

#[test]
fn rejects_truncated_and_newer_requests_without_starting_navigation() {
    #[repr(C)]
    struct FutureRequest {
        current: MoliHeadlessRequest,
        extra: usize,
    }
    let req = FutureRequest {
        current: request(c"https://unused.invalid/"),
        extra: 1,
    };
    for (input, len, expected) in [
        (ptr::null(), REQUEST_SIZE, INVALID_ARGUMENT),
        (ptr::from_ref(&req.current), 0, INVALID_ARGUMENT),
        (
            ptr::from_ref(&req.current),
            offset_of!(MoliHeadlessRequest, wait_selector) + 1,
            INVALID_ARGUMENT,
        ),
        (
            ptr::from_ref(&req.current),
            REQUEST_SIZE - 1,
            INVALID_ARGUMENT,
        ),
        (
            ptr::from_ref(&req).cast(),
            size_of_val(&req),
            UNSUPPORTED_REQUEST_SIZE,
        ),
    ] {
        let job = &MoliHeadless::default();
        assert_eq!(
            unsafe { moli_headless_render(Some(job), input, len) },
            expected
        );
        assert!(moli_headless_response(Some(job)).error.len > 0);
        assert_eq!(
            unsafe { moli_headless_render(Some(job), &req.current, REQUEST_SIZE) },
            ALREADY_STARTED
        );
    }
}
