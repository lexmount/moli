use super::*;
use serde_json::{Value, json};
use std::ffi::CString;

fn send(session: &MoliCdp, value: Value) {
    let text = value.to_string();
    assert_eq!(
        unsafe { moli_cdp_send(Some(session), text.as_ptr(), text.len(), 5000) },
        OK
    );
}

fn reply(session: &MoliCdp, id: u64, events: &mut Vec<String>) -> Value {
    for _ in 0..100 {
        let mut bytes = MoliHeadlessBytes::default();
        assert_eq!(
            unsafe { moli_cdp_receive(Some(session), &mut bytes, 5000) },
            OK
        );
        let frame = unsafe { std::slice::from_raw_parts(bytes.data, bytes.len) };
        let message: Value = serde_json::from_slice(frame).unwrap();
        if let Some(method) = message["method"].as_str() {
            events.push(method.to_owned());
            continue;
        }
        assert_eq!(message["id"], id, "{message}");
        assert!(message["error"].is_null(), "{message}");
        return message["result"].clone();
    }
    panic!("missing reply {id}");
}

#[test]
fn commands_events_and_promises_share_one_page_without_a_listener() {
    let dir = tempfile::tempdir().unwrap();
    let parent = CString::new(dir.path().to_str().unwrap()).unwrap();
    let raw = unsafe { moli_cdp_create(parent.as_ptr(), ptr::null()) };
    let session = unsafe { raw.as_ref() }.unwrap();
    let mut events = Vec::new();
    send(
        session,
        json!({"id":1,"method":"Target.setDiscoverTargets","params":{"discover":true}}),
    );
    reply(session, 1, &mut events);
    send(
        session,
        json!({"id":2,"method":"Target.createTarget","params":{"url":"about:blank"}}),
    );
    let created = reply(session, 2, &mut events);
    send(
        session,
        json!({"id":3,"method":"Target.attachToTarget","params":{"targetId":created["targetId"],"flatten":true}}),
    );
    let sid = reply(session, 3, &mut events)["sessionId"].clone();
    assert!(sid.is_string());
    assert!(events.iter().any(|e| e == "Target.targetCreated"));
    for (id, expression) in [
        (
            4,
            "new Promise(resolve => setTimeout(() => {document.body.textContent='done'; resolve(42)}, 10))",
        ),
        (5, "document.body.textContent"),
    ] {
        send(
            session,
            json!({"id":id,"sessionId":sid,"method":"Runtime.evaluate","params":{"expression":expression,"awaitPromise":true,"returnByValue":true}}),
        );
        let result = reply(session, id, &mut events);
        assert_eq!(
            result["result"]["value"],
            if id == 4 { json!(42) } else { json!("done") }
        );
    }
    send(session, json!({"id":6,"method":"Browser.close"}));
    reply(session, 6, &mut events);
    assert_eq!(unsafe { moli_cdp_destroy(raw) }, OK);
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn close_wakes_a_reader_and_leaves_another_session_running() {
    let first = MoliCdp::start(None, None).unwrap();
    let other = MoliCdp::start(None, None).unwrap();
    let mut bytes = MoliHeadlessBytes::default();
    assert_eq!(
        unsafe { moli_cdp_receive(Some(&first), &mut bytes, 0) },
        TIMEOUT
    );
    assert!(bytes.data.is_null());
    thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut out = MoliHeadlessBytes::default();
            unsafe { moli_cdp_receive(Some(&first), &mut out, 30000) }
        });
        send(&other, json!({"id":1,"method":"Browser.getVersion"}));
        assert!(reply(&other, 1, &mut vec![])["product"].is_string());
        moli_cdp_close(Some(&first));
        moli_cdp_close(Some(&first));
        assert_eq!(reader.join().unwrap(), CLOSED);
    });
    assert_eq!(
        unsafe { moli_cdp_send(Some(&first), b"{}".as_ptr(), 2, 0) },
        CLOSED
    );
    first.worker.join().unwrap().unwrap();
    send(&other, json!({"id":2,"method":"Target.getTargets"}));
    assert!(reply(&other, 2, &mut vec![])["targetInfos"].is_array());
    other.close();
    other.worker.join().unwrap().unwrap();
}

#[test]
fn invalid_inputs_and_startup_failure_are_recoverable() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = CString::new(file.path().to_str().unwrap()).unwrap();
    assert!(unsafe { moli_cdp_create(path.as_ptr(), ptr::null()) }.is_null());
    assert!(unsafe { moli_cdp_create(c"\xff".as_ptr(), ptr::null()) }.is_null());
    assert_eq!(unsafe { moli_cdp_destroy(ptr::null_mut()) }, OK);
    let session = MoliCdp::start(None, None).unwrap();
    for input in [&b""[..], &[0xff][..]] {
        assert_eq!(
            unsafe { moli_cdp_send(Some(&session), input.as_ptr(), input.len(), 0) },
            INVALID_ARGUMENT
        );
    }
    assert_eq!(
        unsafe { moli_cdp_send(Some(&session), ptr::null(), 3, 0) },
        INVALID_ARGUMENT
    );
    session.close();
    session.worker.join().unwrap().unwrap();
}
