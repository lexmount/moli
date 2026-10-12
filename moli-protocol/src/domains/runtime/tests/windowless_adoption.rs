use super::page_fixture::assert_page_fixture;
use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn windowless_documents_adopt_native_nodes_across_real_pages() {
    let mut ctx = TestContext::new();
    with_loaded_document_async(&mut ctx, "<!doctype html><body></body>").await;
    ctx.process_async(json!({
        "id": 210_263,
        "method": "Runtime.evaluate",
        "params": {
            "returnByValue": true,
            "userGesture": true,
            "expression": r#"
(() => {
  const popup = open();
  const popupDocument = popup.document;
  const popupBody = popupDocument.body || popupDocument.documentElement.appendChild(popupDocument.createElement('body'));
  const failures = [];
  const check = (condition, name) => { if (!condition) failures.push(name); };
  try {
    const factories = {
      html: () => document.implementation.createHTMLDocument(''),
      xml: () => document.implementation.createDocument(null, 'root'),
      parsedHtml: () => new DOMParser().parseFromString('<body>', 'text/html'),
      parsedXml: () => new DOMParser().parseFromString('<root/>', 'text/xml'),
    };
    for (const [kind, create] of Object.entries(factories)) {
      const target = create();
      const node = popupBody.appendChild(popupDocument.createElement('section'));
      const text = node.appendChild(popupDocument.createTextNode('retained'));
      node.setAttribute('data-adopted', 'before');
      check(target.adoptNode(node) === node, kind + ': adopted wrapper');
      check(node.ownerDocument === target && text.ownerDocument === target, kind + ': native document ownership');
      check(!node.isConnected && node.parentNode === null, kind + ': native removal');
      check(target.defaultView === null, kind + ': windowless');
      check(node instanceof popup.HTMLElement && node.firstChild === text, kind + ': retained realm and child identity');
      node.setAttribute('data-adopted', 'after');
      check(popupDocument.adoptNode(node) === node, kind + ': readoption wrapper');
      check(node.ownerDocument === popupDocument && text.ownerDocument === popupDocument, kind + ': readoption owner');
      check(node.getAttribute('data-adopted') === 'after', kind + ': attribute retained');
      check(node.textContent === 'retained', kind + ': text retained');
    }
  } finally {
    popup.close();
  }
  return JSON.stringify(failures);
})()
"#,
        }
    })).await;
    let response = wait_for_response_by_id_async(&mut ctx, None, 210_263).await;
    assert!(response["error"].is_null(), "{response}");
    assert!(
        response["result"]["exceptionDetails"].is_null(),
        "{response}"
    );
    assert_eq!(response["result"]["result"]["value"], "[]", "{response}");
}

#[tokio::test(flavor = "multi_thread")]
async fn windowless_documents_adopt_body_and_frameset_across_real_pages() {
    assert_page_fixture(
        include_str!(
            "../../../../../moli-renderer-v8/tests/fixtures/windowless-cross-page-adoption.js"
        ),
        96,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn windowless_handlers_preserve_native_state_across_real_pages() {
    assert_page_fixture(
        include_str!(
            "../../../../../moli-renderer-v8/tests/fixtures/windowless-cross-page-handlers.js"
        ),
        208,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn windowless_attributes_follow_the_native_owner_across_real_pages() {
    assert_page_fixture(
        include_str!(
            "../../../../../moli-renderer-v8/tests/fixtures/windowless-cross-page-attributes.js"
        ),
        80,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn windowless_handler_policy_survives_real_popup_retirement() {
    let fixture = include_str!(
        "../../../../../moli-renderer-v8/tests/fixtures/windowless-handler-csp-retirement.js"
    );
    assert_page_fixture(
        &format!(
            "const passed = {fixture}; globalThis.__uiEventResults = \
             {{total:1, passed:passed ? 1 : 0, checks:[{{name:'retained global policy',passed}}]}};"
        ),
        1,
    )
    .await;
}
