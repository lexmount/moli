use super::*;

async fn evaluate_child_markup_probe(body: &str) -> Result<serde_json::Value> {
    let server = FixtureServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser.fetch(&server.url("/static")).await?;
    let expression = r#"(async () => {
      const frames = [];
      async function loadFrame(type, markup) {
        markup ??= type === 'image/svg+xml'
          ? '<svg xmlns="http://www.w3.org/2000/svg"><g id="kept"/></svg>'
          : '<html xmlns="http://www.w3.org/1999/xhtml"><head/><body><p id="kept">original</p></body></html>';
        const url = '/compat/child-dynamic-markup-document?type=' + encodeURIComponent(type) +
          '&markup=' + encodeURIComponent(markup);
        return new Promise(resolve => {
          const frame = document.createElement('iframe');
          frames.push(frame);
          frame.onload = () => resolve(frame);
          frame.src = url;
          document.body.append(frame);
        });
      }
      try {
        return JSON.stringify(await (async () => { __PROBE_BODY__ })());
      } finally {
        for (const frame of frames) frame.remove();
      }
    })()"#
        .replace("__PROBE_BODY__", body);
    let result = page
        .evaluate_runtime_expression_with_await_async(&expression, true)
        .await?;
    server.shutdown().await;
    serde_json::from_str(result["value"].as_str().expect("child markup probe")).map_err(Into::into)
}

#[tokio::test(flavor = "multi_thread")]
async fn child_parser_runs_before_eof_and_decodes_a_split_character() -> Result<()> {
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
    };

    async fn request(listener: &TcpListener, path: &str) -> Result<TcpStream> {
        let (stream, _) = listener.accept().await?;
        let mut stream = BufReader::new(stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            anyhow::ensure!(stream.read_line(&mut headers).await? > 0);
        }
        anyhow::ensure!(headers.starts_with(&format!("GET {path} HTTP/")));
        Ok(stream.into_inner())
    }

    const PREFIX: &[u8] =
        b"<!doctype html><body><script>parent.postMessage('ready','*')</script><p>first\xf0\x9f";
    const TAIL: &[u8] = b"\xa6\x8a-last</p>";
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        request(&listener, "/").await?.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<!doctype html><body>",
        ).await?;
        let mut child = request(&listener, "/child").await?;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            PREFIX.len() + TAIL.len(),
        );
        child.write_all(head.as_bytes()).await?;
        child.write_all(PREFIX).await?;
        // Only the parent observing the first parsing task releases the tail.
        request(&listener, "/seen")
            .await?
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .await?;
        child.write_all(TAIL).await?;
        Ok::<_, anyhow::Error>(())
    });

    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser.fetch(&format!("http://{address}/")).await?;
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        page.evaluate_runtime_expression_with_await_async(
            r#"new Promise(resolve => {
                const frame = document.createElement('iframe');
                let first, node;
                window.addEventListener('message', e => {
                    if (e.source !== frame.contentWindow || e.data !== 'ready') return;
                    const doc = frame.contentDocument;
                    node = doc.querySelector('p').firstChild;
                    first = [doc.readyState, node.data, performance.getEntriesByName(frame.src).length];
                    fetch('/seen');
                });
                frame.onload = () => {
                    const doc = frame.contentDocument;
                    const timing = performance.getEntriesByName(frame.src)[0];
                    resolve(JSON.stringify([first, doc.readyState, node.data,
                        node === doc.querySelector('p').firstChild, timing?.decodedBodySize]));
                };
                frame.src = '/child';
                document.body.appendChild(frame);
            })"#,
            true,
        ),
    ).await??;
    server.await??;
    let actual: serde_json::Value = serde_json::from_str(result["value"].as_str().unwrap())?;
    assert_eq!(
        actual,
        serde_json::json!([
            ["loading", "first", 0],
            "complete",
            "first🦊-last",
            true,
            PREFIX.len() + TAIL.len()
        ])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_parser_allows_posted_messages_between_buffered_html_segments() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        const frame = document.createElement('iframe');
        frames.push(frame);
        const holder = document.implementation.createHTMLDocument('');
        const payload = 'a🦊'.repeat(20000);
        let before;
        let section;
        const ready = new Promise(resolve => {
          window.addEventListener('message', function onMessage(event) {
            if (event.source !== frame.contentWindow || event.data !== 'open') return;
            window.removeEventListener('message', onMessage);
            const doc = frame.contentDocument;
            section = doc.querySelector('section');
            before = [doc.readyState, !!section, !!doc.querySelector('#late')];
            if (section) holder.body.appendChild(section);
            resolve();
          });
        });
        const loaded = new Promise(resolve => { frame.onload = resolve; });
        frame.srcdoc = '<!doctype html><body><section><script>parent.postMessage("open","*")</script>' +
          '<span>' + payload + '</span><script id="late">window.ran = true</script></section>' +
          '<script>document.write("<b>after</b>")</script>';
        document.body.appendChild(frame);
        await Promise.all([ready, loaded]);
        const doc = frame.contentDocument;
        doc.body.appendChild(section);
        return [before, section.querySelector('span').textContent === payload,
          !!section.querySelector('#late'), !!frame.contentWindow.ran,
          doc.querySelector('b').textContent, doc.readyState];
        "#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!([
            ["loading", true, false],
            true,
            true,
            false,
            "after",
            "complete"
        ])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_script_error_writes_only_use_a_synchronous_parser_insertion_point() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        async function writeOnError(src) {
          const frame = document.createElement('iframe');
          frames.push(frame);
          const written = new Promise(resolve => window.report = resolve);
          // Keep the navigation parser alive across turns even without a network delay.
          frame.srcdoc = `Some <script src="${src}" onerror="
            const state = document.readyState;
            document.write('text');
            document.close();
            parent.report([state, document.documentElement.textContent]);
          "></script>` + '<!--' + 'padding'.repeat(10000) + '-->';
          document.body.append(frame);
          const result = await written;
          frame.remove();
          return result;
        }
        return [await writeOnError('http://['), await writeOnError('missing-script:absent')];
        "#,
    )
    .await?;
    // Preparation errors are queued. A failed parser-blocking fetch dispatches
    // error before the parser resumes its input.
    assert_eq!(
        result,
        serde_json::json!([["loading", "text"], ["loading", "Some text"]])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn decoded_feff_survives_dom_strings_and_child_parser_resumption() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        const mark = '\uFEFF';
        const parser = new DOMParser();
        const html = parser.parseFromString(mark, 'text/html');
        const div = html.createElement('div');
        div.innerHTML = mark + '<i>end</i>';
        const xml = parser.parseFromString(mark + '<r>' + mark + '</r>', 'application/xml');
        const invalid = parser.parseFromString(mark + mark + '<r/>', 'application/xml');

        const single = await loadFrame('text/html', mark);
        const double = await loadFrame('text/html', mark + mark);
        const scripted = await loadFrame('text/html', mark +
          '<body><script>document.write("\\uFEFFA")</script>' + mark + 'B');
        const xhtml = await loadFrame('application/xhtml+xml', mark + mark +
          '<html xmlns="http://www.w3.org/1999/xhtml"><body>' +
          '<script>window.ran = true;</script>' + mark + 'C</body></html>');
        return {
          html: html.body.textContent,
          fragment: div.textContent,
          xml: xml.documentElement.textContent,
          extraSignature: !!invalid.querySelector('parsererror'),
          single: single.contentDocument.body.textContent,
          double: double.contentDocument.body.textContent,
          afterScript: scripted.contentDocument.body.lastChild.data,
          afterXmlScript: xhtml.contentWindow.ran && xhtml.contentDocument.body.lastChild.data
        };
        "#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!({
            "html": "\u{feff}",
            "fragment": "\u{feff}end",
            "xml": "\u{feff}",
            "extraSignature": true,
            "single": "",
            "double": "\u{feff}",
            "afterScript": "\u{feff}A\u{feff}B",
            "afterXmlScript": "\u{feff}C"
        })
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_child_scripts_queue_one_error_and_cannot_restart() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        const frame = await loadFrame('text/html', '<main>original</main>');
        const doc = frame.contentDocument, events = [];
        const errors = [];
        for (const [type, src] of [
          ['text/javascript', ''], ['module', 'http://['], ['importmap', 'data:application/json,%7B%7D']
        ]) {
          const script = doc.createElement('script');
          script.type = type;
          script.src = src;
          errors.push(new Promise(resolve => {
            script.onerror = script.onload = event => {
              events.push([type, event.type, event.target === script]);
              resolve();
            };
          }));
          doc.head.append(script);
          script.src = 'data:text/javascript,window.unexpected%20%3D%20true';
          script.remove();
          doc.head.append(script);
        }
        events.push('appended');
        await Promise.all(errors);
        return [events, !!frame.contentWindow.unexpected, doc.readyState];
        "#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!([
            [
                "appended",
                ["text/javascript", "error", true],
                ["module", "error", true],
                ["importmap", "error", true]
            ],
            false,
            "complete"
        ])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_xml_document_stream_methods_throw_without_side_effects() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"const results = [];
        const operations = [['open'], ['open', 'text/html'], ['open', 'text/html', 'replace'],
          ['write'], ['write', '<p>replacement</p>'], ['writeln'],
          ['writeln', '<p>replacement</p>'], ['close']];
        for (const type of ['text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml']) {
          for (const [method, ...args] of operations) {
            const frame = await loadFrame(type);
            const doc = frame.contentDocument, win = frame.contentWindow;
            const root = doc.documentElement, html = root.outerHTML, url = doc.URL;
            const contentType = doc.contentType, readyState = doc.readyState;
            const events = [];
            doc.addEventListener('probe', () => events.push('document'));
            win.addEventListener('probe', () => events.push('window'));
            root.addEventListener('probe', () => events.push('root'));
            const observer = new MutationObserver(() => {});
            observer.observe(doc, {childList: true, subtree: true});
            Object.defineProperty(doc, 'contentType', {get() { throw new Error('must use native document type'); }});
            let error = null;
            try { doc[method](...args); }
            catch (e) { error = {name: e.name, code: e.code, relevantRealm: e instanceof win.DOMException}; }
            doc.dispatchEvent(new Event('probe'));
            win.dispatchEvent(new Event('probe'));
            root.dispatchEvent(new Event('probe'));
            results.push({type, method, argc: args.length, contentType, error, events,
              sameDocument: frame.contentDocument === doc,
              sameRoot: doc.documentElement === root, sameMarkup: doc.documentElement?.outerHTML === html,
              sameURL: doc.URL === url, sameReadiness: doc.readyState === readyState,
              mutations: observer.takeRecords().length});
            observer.disconnect();
          }
        }
        return results;"#,
    )
    .await?;
    let rows = result.as_array().expect("XML stream method matrix");
    assert_eq!(rows.len(), 32);
    for row in rows {
        assert_eq!(row["contentType"], row["type"], "{row}");
        assert_eq!(
            row["error"],
            serde_json::json!({"name": "InvalidStateError", "code": 11, "relevantRealm": true}),
            "{row}"
        );
        assert_eq!(
            row["events"],
            serde_json::json!(["document", "window", "root"]),
            "{row}"
        );
        for field in [
            "sameDocument",
            "sameRoot",
            "sameMarkup",
            "sameURL",
            "sameReadiness",
        ] {
            assert_eq!(row[field], true, "{field}: {row}");
        }
        assert_eq!(row["mutations"], 0, "{row}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_xml_document_write_converts_arguments_before_rejecting_xml() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"const results = [];
        for (const method of ['write', 'writeln']) {
          const frame = await loadFrame('application/xhtml+xml');
          const doc = frame.contentDocument, root = doc.documentElement;
          const conversions = [];
          const sentinel = {};
          let conversionError = false;
          try {
            doc[method]({toString() { conversions.push('throw'); throw sentinel; }});
          } catch (e) { conversionError = e === sentinel; }
          let error = null;
          try {
            doc[method]({toString() { conversions.push('first'); return '<p>'; }},
              {toString() { conversions.push('second'); return '</p>'; }});
          } catch (e) { error = {name: e.name, relevantRealm: e instanceof frame.contentWindow.DOMException}; }
          results.push({method, conversionError, conversions, error,
            sameRoot: doc.documentElement === root});
        }
        return results;"#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!(["write", "writeln"].map(|method| serde_json::json!({
            "method": method, "conversionError": true,
            "conversions": ["throw", "first", "second"], "sameRoot": true,
            "error": {"name": "InvalidStateError", "relevantRealm": true}
        })))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_parsers_place_a_customized_builtin_moved_by_its_constructor() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"const markup = `<html xmlns="http://www.w3.org/1999/xhtml"><head><script>
          window.calls = [];
          window.holder = document.createElementNS("http://www.w3.org/1999/xhtml", "div");
          customElements.define("x-moved", class extends HTMLButtonElement {
            constructor() {
              super();
              calls.push("constructor");
              window.created = this;
              holder.appendChild(this);
            }
            connectedCallback() { calls.push("connected"); }
          }, {extends: "button"});
        </script></head><body><div id="target"><button is="x-moved">text</button></div></body></html>`;
        const results = [];
        for (const type of ["text/html", "application/xhtml+xml"]) {
          const frame = await loadFrame(type, markup);
          const {calls, created, holder, document: doc} = frame.contentWindow;
          const target = doc.getElementById("target");
          results.push([calls, created.textContent, holder.childElementCount, target.childElementCount,
            created === (type === "text/html" ? holder : target).firstElementChild]);
        }
        return results;"#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!([
            [["constructor"], "text", 1, 0, true],
            [["constructor", "connected"], "text", 0, 1, true]
        ])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_xml_document_stream_methods_reject_during_parser_script() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"const frame = await loadFrame('application/xhtml+xml',
          '<html xmlns="http://www.w3.org/1999/xhtml"><head/><body><p id="before">before</p>' +
          '<script>' +
          'window.streamErrors = []; window.readyStates = [];' +
          'document.addEventListener("readystatechange", () => readyStates.push(document.readyState));' +
          'for (const method of ["open", "write", "writeln", "close"]) {' +
          ' const before = document.readyState;' +
          ' let error = null; try { document[method](); }' +
          ' catch (e) { error = {name: e.name, relevantRealm: e instanceof DOMException}; }' +
          ' streamErrors.push({method, error, sameReadiness: document.readyState === before});' +
          '}' +
          '<' + '/script><p id="tail">tail</p></body></html>');
        return {errors: frame.contentWindow.streamErrors, states: frame.contentWindow.readyStates,
          before: !!frame.contentDocument.getElementById('before'),
          tail: !!frame.contentDocument.getElementById('tail')};"#,
    )
    .await?;
    assert_eq!(
        result["errors"],
        serde_json::json!(
            ["open", "write", "writeln", "close"].map(|method| serde_json::json!({
                "method": method, "error": {"name": "InvalidStateError", "relevantRealm": true},
                "sameReadiness": true
            }))
        ),
        "{result}"
    );
    assert_eq!(
        result["states"],
        serde_json::json!(["interactive", "complete"])
    );
    assert_eq!(result["before"], true);
    assert_eq!(result["tail"], true);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_xml_document_stream_methods_reject_during_unload() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"const frame = await loadFrame('application/xhtml+xml');
        const doc = frame.contentDocument, win = frame.contentWindow;
        const root = doc.documentElement, errors = [];
        for (const event of ['beforeunload', 'pagehide', 'unload']) {
          win.addEventListener(event, () => {
            for (const method of ['open', 'write', 'writeln', 'close']) {
              let error = null;
              try { doc[method](); }
              catch (e) { error = {name: e.name, relevantRealm: e instanceof win.DOMException}; }
              errors.push({event, method, error, sameRoot: doc.documentElement === root});
            }
          });
        }
        await new Promise(resolve => { frame.onload = resolve; frame.src = '/static?after-xml'; });
        return errors;"#,
    )
    .await?;
    let rows = result.as_array().expect("XML unload markup calls");
    let expected = ["beforeunload", "pagehide"]
        .into_iter()
        .flat_map(|event| {
            ["open", "write", "writeln", "close"].map(|method| {
                serde_json::json!({
                    "event": event, "method": method, "sameRoot": true,
                    "error": {"name": "InvalidStateError", "relevantRealm": true}
                })
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(rows, &expected);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_document_write_converts_arguments_before_parser_constructor_guard() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"const frame = await loadFrame('text/html');
        const doc = frame.contentDocument, win = frame.contentWindow, results = [];
        class MarkupProbe extends win.HTMLElement {
          constructor() {
            super();
            for (const method of ['write', 'writeln']) {
              const conversions = [], sentinel = {};
              let conversionError = false, error = null;
              try { doc[method]({toString() { conversions.push('throw'); throw sentinel; }}); }
              catch (e) { conversionError = e === sentinel; }
              try { doc[method]({toString() { conversions.push('string'); return '<b>blocked</b>'; }}); }
              catch (e) { error = {name: e.name, relevantRealm: e instanceof win.DOMException}; }
              results.push({method, conversions, conversionError, error});
            }
          }
        }
        win.customElements.define('markup-probe', MarkupProbe);
        doc.open();
        doc.write('<!doctype html><body><markup-probe></markup-probe>');
        doc.close();
        return results;"#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!(["write", "writeln"].map(|method| serde_json::json!({
            "method": method, "conversions": ["throw", "string"], "conversionError": true,
            "error": {"name": "InvalidStateError", "relevantRealm": true}
        })))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn synthetic_unload_events_do_not_block_document_open() -> Result<()> {
    for event in ["beforeunload", "pagehide", "visibilitychange", "unload"] {
        let body = r#"
            const frame = await loadFrame('text/html', '<!doctype html><body>original');
            const doc = frame.contentDocument;
            const root = doc.documentElement;
            const type = '__EVENT__';
            const target = type === 'visibilitychange' ? doc : frame.contentWindow;
            let listenerCount = 0;
            doc.addEventListener('probe', () => listenerCount++);
            let result;
            target.addEventListener(type, () => {
                const returnedDocument = doc.open() === doc;
                doc.dispatchEvent(new Event('probe'));
                result = {returnedDocument, sameRoot: doc.documentElement === root, listenerCount};
                doc.write('<body>finished');
                doc.close();
            }, {once: true});
            target.dispatchEvent(new Event(type));
            return result;
        "#
        .replace("__EVENT__", event);
        let result = evaluate_child_markup_probe(&body).await?;
        assert_eq!(result["returnedDocument"], true, "{event}: {result}");
        assert_eq!(result["sameRoot"], false, "{event}: {result}");
        assert_eq!(result["listenerCount"], 0, "{event}: {result}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn dynamic_classic_and_module_scripts_share_append_order_in_each_document() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        const frame = await loadFrame('text/html', '<main>original</main>');
        async function run(doc, id) {
          const events = doc.defaultView.dynamicInOrderScriptOrder = [];
          function make(type, src) {
            const script = doc.createElement('script');
            script.type = type;
            script.async = false;
            script.src = src;
            return script;
          }
          // Create in reverse order, then append all four before any fetch finishes.
          const last = make('module', '/assets/dynamic_taxonomy_in_order_fast.js?' + id);
          const failed = make('text/javascript', 'data:text/javascript;base64,!');
          const middle = make('module', 'data:text/javascript,' +
            encodeURIComponent("window.dynamicInOrderScriptOrder.push('module')"));
          const first = make('text/javascript', '/assets/dynamic_taxonomy_in_order_slow.js?' + id);
          await Promise.all([first, middle, failed, last].map((script, i) =>
            new Promise(resolve => {
              script.onload = script.onerror = event => {
                events.push(i + ':' + event.type);
                resolve();
              };
              doc.head.append(script);
            })));
          return events;
        }
        return Promise.all([run(document, 'main'), run(frame.contentDocument, 'child')]);
        "#,
    )
    .await?;
    let expected = serde_json::json!([
        "in-order-slow",
        "0:load",
        "module",
        "1:load",
        "2:error",
        "in-order-fast",
        "3:load"
    ]);
    assert_eq!(result[0], expected, "main document");
    assert_eq!(result[1], expected, "child document");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_dynamic_modules_execute_in_order_after_load_without_reopening_the_document()
-> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        const frame = await loadFrame('text/html', '<main>original</main>');
        const doc = frame.contentDocument, original = doc.documentElement;
        const events = frame.contentWindow.events = [];
        const url = code => 'data:text/javascript,' + encodeURIComponent(code);
        const map = doc.createElement('script');
        map.type = 'importmap';
        map.textContent = JSON.stringify({imports: {answer: url('export default 42')}});
        doc.head.append(map);
        function append(name, source, inline = false) {
          const script = doc.createElement('script');
          script.type = 'module';
          script.async = false;
          if (inline) script.textContent = source;
          else script.src = source;
          const settled = new Promise(resolve => {
            script.onload = script.onerror = event => {
              events.push([name, event.type]);
              resolve();
            };
          });
          doc.head.append(script);
          script.remove();
          doc.head.append(script);
          return settled;
        }
        append('first', url(`
          window.events.push(['first', document.currentScript === null, document.readyState]);
          document.writeln('<p>ignored</p>');
        `));
        append('inline', `
          import answer from 'answer';
          window.events.push(['inline', answer, document.currentScript === null]);
          document.write('<p>ignored</p>');
        `, true);
        append('missing', 'data:text/javascript;base64,!');
        const last = append('last', url("window.events.push(['last', document.readyState])"));
        events.push('appended');
        await last;
        return [events, doc.documentElement === original, doc.readyState];
        "#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!([
            [
                "appended",
                ["first", true, "complete"],
                ["first", "load"],
                ["inline", 42, true],
                ["missing", "error"],
                ["last", "complete"],
                ["last", "load"]
            ],
            true,
            "complete"
        ])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_dynamic_classic_and_module_scripts_share_preparation_order() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        const results = [];
        for (const type of ['text/javascript', 'module']) {
          for (const outcome of ['load', 'error']) {
            const frame = await loadFrame('text/html', '<main>original</main>');
            const doc = frame.contentDocument;
            const events = frame.contentWindow.runtimeOwnedInOrderLoadOrder = [];
            // Allocate in reverse so node ids cannot stand in for insertion order.
            const nodes = Array.from({length: 4}, () => doc.createElement('script'));
            function append(kind, src, async = false) {
              const script = nodes.pop();
              script.type = kind;
              script.async = async;
              script.src = src;
              const done = new Promise(resolve => {
                script.onload = script.onerror = e => resolve(e.type);
              });
              doc.head.append(script);
              return done;
            }
            const url = name => 'data:text/javascript,' + encodeURIComponent(
              'window.runtimeOwnedInOrderLoadOrder.push("' + name + '")');
            const first = append(type, outcome === 'load'
              ? '/assets/runtime_owned_in_order_load_after_dcl_gated.js'
              : '/assets/missing_runtime_owned_in_order_error.js');
            first.then(event => { if (event === 'error') events.push('error'); });
            const classic = append('text/javascript', url('classic'));
            const module = append('module', url('module'));
            await append('text/javascript', url('async'), true);
            await fetch('/compat/runtime-owned-external-in-order-' + outcome + '-after-domcontentloaded-release');
            await Promise.all([first, classic, module]);
            results.push(events.join(','));
          }
        }
        return results;
        "#,
    )
    .await?;
    let success = "async,external-script,classic,module";
    let failure = "async,error,classic,module";
    assert_eq!(
        result,
        serde_json::json!([success, failure, success, failure])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_dynamic_module_started_while_parsing_delays_the_frame_load_event() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        const frame = await loadFrame('text/html', `<main>original</main><script>
          window.events = [];
          const script = document.createElement('script');
          script.type = 'module';
          script.src = 'data:text/javascript,' + encodeURIComponent(
            "window.events.push(['executed', document.currentScript === null]);");
          script.onload = script.onerror = event => window.events.push(event.type);
          document.head.append(script);
        </script>`);
        return [frame.contentWindow.events.slice(), frame.contentDocument.readyState];
        "#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!([[["executed", true], "load"], "complete"])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn late_external_and_module_scripts_cannot_implicitly_replace_their_document() -> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        const rows = [];
        for (const kind of ['ordered', 'module', 'child']) {
          const frame = kind === 'child' ? await loadFrame('text/html', '<main>child</main>') : null;
          const doc = frame ? frame.contentDocument : document;
          const original = doc.documentElement;
          const script = doc.createElement('script');
          if (kind === 'module') script.type = 'module';
          script.async = kind === 'child';
          const source = `
            window.ranWriter = document.currentScript !== null;
            if (document.currentScript) document.currentScript.removeAttribute('src');
            document.writeln('<p>late</p>');
          `;
          script.src = 'data:text/javascript,' + encodeURIComponent(source);
          await new Promise((resolve, reject) => {
            script.onload = resolve;
            script.onerror = () => reject(new Error('writer failed: ' + kind));
            doc.head.append(script);
          });
          rows.push([kind, doc.defaultView.ranWriter, doc.documentElement === original, doc.readyState]);
          if (frame) {
            // Once the external script returns, an ordinary implicit open still works.
            doc.write('<p>later</p>');
            doc.close();
            rows.push([doc.documentElement !== original, doc.body.textContent]);
          }
        }
        const inner = await loadFrame('text/html',
          '<main>original</main><script type="module">' +
          'window.ranWriter = document.currentScript !== null; document.write("<p>late</p>");</script>');
        rows.push(['child module', inner.contentWindow.ranWriter,
          !!inner.contentDocument.querySelector('main'), inner.contentDocument.readyState]);
        return rows;
        "#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!([
            ["ordered", true, true, "complete"],
            ["module", false, true, "complete"],
            ["child", true, true, "complete"],
            [true, "later"],
            ["child module", false, true, "complete"]
        ])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_external_classic_events_distinguish_script_exceptions_from_source_errors()
-> Result<()> {
    let result = evaluate_child_markup_probe(
        r#"
        const frame = await loadFrame('text/html', '<main>original</main>');
        const doc = frame.contentDocument, original = doc.documentElement;
        const events = [];
        frame.contentWindow.addEventListener('error', event => {
          events.push(['window', event.error.name]);
          event.preventDefault();
        });
        for (const [name, source] of [
          ['throw', 'document.write("<p>ignored</p>"); throw new Error("boom")'],
          ['syntax', 'let = ;'],
          ['missing', null],
          ['ok', 'void 0']
        ]) {
          const script = doc.createElement('script');
          script.async = false;
          script.src = source === null ? 'data:text/javascript;base64,!'
            : 'data:text/javascript,' + encodeURIComponent(source);
          await new Promise(resolve => {
            script.onload = script.onerror = event => {
              events.push([name, event.type, doc.documentElement === original, doc.currentScript === null]);
              resolve();
            };
            doc.head.append(script);
          });
        }
        doc.write('<p>later</p>');
        doc.close();
        return [events, doc.body.textContent];
        "#,
    )
    .await?;
    assert_eq!(
        result,
        serde_json::json!([
            [
                ["window", "Error"],
                ["throw", "load", true, true],
                ["window", "SyntaxError"],
                ["syntax", "load", true, true],
                ["missing", "error", true, true],
                ["ok", "load", true, true]
            ],
            "later"
        ])
    );
    Ok(())
}
