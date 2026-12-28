use super::*;

#[tokio::test]
async fn websocket_bidi_serializes_trusted_collection_members_without_a_count_cap() {
    let (address, server) = spawn_test_protocol_server().await;
    let (mut socket, context) = bidi_session_with_context(address).await;
    let result = send_bidi_command(&mut socket, 101, "script.evaluate", json!({
        "target": {"context": context}, "awaitPromise": false,
        "serializationOptions": {"maxObjectDepth": 2, "maxDomDepth": 0},
        "expression": r#"(() => {
            document.body.innerHTML = '<img id="first">';
            const staticList = document.querySelectorAll('img');
            const liveCollection = document.images;
            const trap = () => { throw Error('public collection access'); };
            // Indexed NodeList properties reject redefinition in Chromium.
            // Poison public iteration and accessors that script can replace.
            let rejected = false;
            try {
                Object.defineProperty(staticList, 0, {enumerable: true, get: trap});
            } catch (error) {
                if (!(error instanceof TypeError)) throw error;
                rejected = true;
            }
            if (!rejected) throw Error('static NodeList index was overwritten');
            for (const key of ['length', 'item', Symbol.iterator]) {
                Object.defineProperty(staticList, key, {get: trap});
            }
            const observer = new MutationObserver(() => {});
            observer.observe(document.body, {childList: true});
            document.body.insertAdjacentHTML('beforeend', '<img id="second">');
            const [record] = observer.takeRecords();
            observer.disconnect();
            return [staticList, liveCollection, new Proxy(staticList, {}), record.addedNodes, record.removedNodes];
        })()"#,
    })).await;
    assert_eq!(result["type"], "success", "{result}");
    let values = &result["result"]["result"]["value"];
    assert_eq!(values[0]["type"], "nodelist");
    assert_eq!(values[0]["value"].as_array().unwrap().len(), 1);
    assert_eq!(values[0]["value"][0]["value"]["attributes"]["id"], "first");
    assert_eq!(values[1]["type"], "htmlcollection");
    assert_eq!(values[1]["value"].as_array().unwrap().len(), 2);
    assert_eq!(
        values[1]["value"][0]["sharedId"],
        values[0]["value"][0]["sharedId"]
    );
    assert_eq!(values[1]["value"][1]["value"]["attributes"]["id"], "second");
    assert_eq!(values[2], json!({"type": "proxy"}));
    assert_eq!(values[3]["type"], "nodelist");
    assert_eq!(values[3]["value"].as_array().unwrap().len(), 1);
    assert_eq!(values[3]["value"][0]["value"]["attributes"]["id"], "second");
    assert_eq!(
        values[3]["value"][0]["sharedId"],
        values[1]["value"][1]["sharedId"]
    );
    assert_eq!(values[4]["type"], "nodelist");
    assert_eq!(values[4]["value"], json!([]));

    let shallow = send_bidi_command(
        &mut socket,
        102,
        "script.evaluate",
        json!({
            "target": {"context": context}, "awaitPromise": false,
            "serializationOptions": {"maxObjectDepth": 0}, "expression": "document.images",
        }),
    )
    .await;
    assert_eq!(
        shallow["result"]["result"],
        json!({"type": "htmlcollection"})
    );

    let families = send_bidi_command(&mut socket, 103, "script.evaluate", json!({
        "target": {"context": context}, "awaitPromise": false,
        "serializationOptions": {"maxObjectDepth": 2, "maxDomDepth": 0},
        "expression": r#"(() => {
            document.body.innerHTML = '<form><input name="key"><input name="key"><select><option></option></select></form>';
            const form = document.querySelector('form');
            const detached = new DOMParser().parseFromString('<root><item/></root>', 'text/xml');
            return [form.elements, form.elements.namedItem('key'), form.querySelector('select').options, detached.querySelectorAll('item')];
        })()"#,
    })).await;
    assert_eq!(families["type"], "success", "{families}");
    let collections = families["result"]["result"]["value"]
        .as_array()
        .expect("native collection graph");
    let kinds_and_sizes: Vec<_> = collections
        .iter()
        .map(|collection| {
            (
                collection["type"].as_str().unwrap(),
                collection["value"].as_array().unwrap().len(),
            )
        })
        .collect();
    assert_eq!(
        kinds_and_sizes,
        [
            ("htmlcollection", 3),
            ("nodelist", 2),
            ("htmlcollection", 1),
            ("nodelist", 1)
        ]
    );

    let result = send_bidi_command(&mut socket, 104, "script.evaluate", json!({
        "target": {"context": context}, "awaitPromise": false,
        "serializationOptions": {"maxObjectDepth": 1, "maxDomDepth": 0},
        "expression": "document.body.innerHTML = '<i></i>'.repeat(4100); document.querySelectorAll('i')",
    })).await;
    let nodes = &result["result"]["result"];
    assert_eq!(nodes["type"], "nodelist", "{result}");
    assert_eq!(nodes["value"].as_array().unwrap().len(), 4100);
    assert_eq!(nodes["value"][4099]["value"]["localName"], "i");

    let removed = send_bidi_command(
        &mut socket,
        105,
        "script.evaluate",
        json!({
            "target": {"context": context}, "awaitPromise": false,
            "expression": r#"
            const frame = document.body.appendChild(document.createElement('iframe'));
            const child = frame.contentDocument;
            child.body.innerHTML = '<img id="retained">';
            globalThis.retainedCollections = [child.querySelectorAll('img'), child.images];
            frame.remove();
            true
        "#,
        }),
    )
    .await;
    assert_eq!(removed["result"]["result"]["value"], true, "{removed}");
    let retained = send_bidi_command(
        &mut socket,
        106,
        "script.evaluate",
        json!({
            "target": {"context": context}, "awaitPromise": false,
            "serializationOptions": {"maxObjectDepth": 2, "maxDomDepth": 0},
            "expression": "retainedCollections",
        }),
    )
    .await;
    let values = &retained["result"]["result"]["value"];
    for (index, kind) in ["nodelist", "htmlcollection"].into_iter().enumerate() {
        assert_eq!(values[index]["type"], kind, "{retained}");
        let node = &values[index]["value"][0];
        assert_eq!(node["type"], "node", "{retained}");
        assert_eq!(node["value"]["attributes"]["id"], "retained", "{retained}");
        assert!(node.get("sharedId").is_none(), "{retained}");
    }
    let _ = socket.close(None).await;
    server.abort();
}
