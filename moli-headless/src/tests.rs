use super::*;
use std::{
    ffi::CString,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    ptr,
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

fn request(url: &CStr) -> MoliHeadlessRequest {
    MoliHeadlessRequest {
        url: url.as_ptr(),
        wait_selector: ptr::null(),
        temporary_root: ptr::null(),
        ca_bundle: ptr::null(),
        timeout_ms: 10_000,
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
        temporary_root: root.as_ptr(),
        ..request(&url)
    };
    let job = &MoliHeadless::default();
    let code = unsafe { moli_headless_render(Some(job), Some(&req)) };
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
            .contains(r#"<p id="done">42</p>"#)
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
fn cancel_wakes_in_flight_navigation_without_waiting_for_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = CString::new(format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let job = &MoliHeadless::default();
    thread::scope(|scope| {
        let worker =
            scope.spawn(|| unsafe { moli_headless_render(Some(job), Some(&request(&url))) });
        let _held_open = serve(&listener, "/");
        moli_headless_cancel(Some(job));
        assert_eq!(worker.join().unwrap(), CANCELLED);
    });
    assert_eq!(
        unsafe { moli_headless_render(Some(job), Some(&request(&url))) },
        ALREADY_STARTED
    );
    assert_eq!(
        copy(moli_headless_response(Some(job)).error),
        b"render cancelled"
    );
}

#[test]
fn cancellation_before_start_and_bad_inputs_have_distinct_codes() {
    assert_eq!(moli_headless_abi_version(), 1);
    let job = &MoliHeadless::default();
    moli_headless_cancel(Some(job));
    moli_headless_cancel(Some(job));
    assert_eq!(
        unsafe { moli_headless_render(Some(job), Some(&request(c"https://unused.invalid/"))) },
        CANCELLED
    );
    for url in [c"file:///tmp/test", c"invalid", c"\xff"] {
        let job = &MoliHeadless::default();
        assert_eq!(
            unsafe { moli_headless_render(Some(job), Some(&request(url))) },
            INVALID_ARGUMENT
        );
        assert!(moli_headless_response(Some(job)).error.len > 0);
    }
    assert_eq!(
        unsafe { moli_headless_render(None, None) },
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
        unsafe { moli_headless_render(Some(job), Some(&req)) },
        TIMEOUT
    );
    server.join().unwrap();
}
