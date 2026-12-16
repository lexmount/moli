use super::*;

async fn assert_import_meta_owner_fixture(script: &str) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://import-meta-owner.test/index.html",
        &loader,
    );
    vm.exec(
        &format!(
            r#"globalThis.__importMetaOwner = null;
({script})().then(
    result => {{ __importMetaOwner = result; }},
    error => {{ __importMetaOwner = {{error: String(error)}}; }}
);"#
        ),
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__importMetaOwner !== null)",
        "true",
        "import.meta.resolve owner regression should finish",
    )
    .await;
    let result: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(__importMetaOwner)").unwrap()).unwrap();
    assert_eq!(result["completed"], true, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[tokio::test(flavor = "current_thread")]
async fn declarative_css_module_freezes_its_first_mapping_and_shares_the_imported_sheet() {
    assert_import_meta_owner_fixture(
        r#"async function() {
  const failures = [];
  const resolve = (await import('data:text/javascript,export default import.meta.resolve')).default;
  const style = document.createElement('style');
  style.type = 'MoDuLe';
  style.setAttribute('specifier', 'theme');
  style.textContent = 'span { color: blue }';
  document.head.append(style);
  const url = resolve('theme');
  if (!url.startsWith('blob:')) failures.push('module URL');
  style.remove();
  style.setAttribute('specifier', 'renamed');
  style.textContent = 'span { color: red }';
  style.removeAttribute('type');
  document.head.append(style);
  if (style.sheet !== null || document.styleSheets.length) failures.push('classic sheet');
  const duplicate = style.cloneNode(true);
  duplicate.type = 'module';
  duplicate.setAttribute('specifier', 'theme');
  document.head.append(duplicate);
  if (resolve('theme') !== url) failures.push('duplicate mapping');

  const classic = document.createElement('style');
  document.head.append(classic);
  classic.type = 'module';
  classic.setAttribute('specifier', 'late');
  classic.remove();
  document.head.append(classic);
  for (const key of ['renamed', 'late']) {
    try { resolve(key); failures.push(key); } catch (e) { if (e.name !== 'TypeError') throw e; }
  }
  const wrapper = document.createElement('section');
  wrapper.setHTMLUnsafe('<div><template shadowrootmode=open shadowrootadoptedstylesheets=theme></template></div>');
  document.body.append(wrapper);
  const adopted = wrapper.firstChild.shadowRoot.adoptedStyleSheets[0];
  if (adopted?.cssRules[0]?.cssText !== 'span { color: blue; }') failures.push('initial CSS');
  const {default: sheet} = await import('theme', {with: {type: 'css'}});
  if (sheet !== adopted) failures.push('sheet identity');
  return {completed: true, failures};
}"#,
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn declarative_css_module_parser_registers_in_the_child_document() {
    assert_import_meta_owner_fixture(
        r#"async function() {
  const failures = [];
  const frame = document.createElement('iframe');
  const ready = new Promise(resolve => frame.onload = resolve);
  frame.srcdoc = '<style type=module specifier=theme>span { color: green }</style>' +
    '<script type=module>import sheet from "theme" with {type:"css"}; window.sheet = sheet;</script>';
  document.body.append(frame);
  await ready;
  if (frame.contentWindow.sheet?.cssRules[0]?.cssText !== 'span { color: green; }')
    failures.push('child import');
  const resolve = (await import('data:text/javascript,export default import.meta.resolve')).default;
  try { resolve('theme'); failures.push('parent mapping'); } catch (e) { if (e.name !== 'TypeError') throw e; }
  return {completed: true, failures};
}"#,
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn declarative_shadow_adopted_stylesheets_resolve_before_a_child_runs_script() {
    assert_import_meta_owner_fixture(
        r#"async function() {
  const failures = [];
  const frame = document.createElement('iframe');
  const ready = new Promise(resolve => frame.onload = resolve);
  document.body.append(frame);
  await ready;
  const doc = frame.contentDocument;
  doc.body.setHTMLUnsafe(
    '<div><template shadowrootmode=open shadowrootadoptedstylesheets="data:text/css,span%7Bcolor:green%7D"></template></div>');
  const sheet = doc.body.firstChild.shadowRoot.adoptedStyleSheets[0];
  if (sheet?.cssRules[0]?.cssText !== 'span { color: green; }') failures.push('child sheet');
  return {completed: true, failures};
}"#,
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn import_meta_resolve_uses_child_window_settings_for_retained_functions() {
    assert_import_meta_owner_fixture(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/import-meta-window-owner.js"
    )))
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn import_meta_resolve_preserves_child_map_across_document_open() {
    assert_import_meta_owner_fixture(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/import-meta-document-open.js"
    )))
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn import_meta_resolve_dynamic_child_maps_obey_owner_csp_and_single_preparation() {
    assert_import_meta_owner_fixture(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/import-meta-dynamic-map-csp.js"
    )))
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn import_meta_resolve_preserves_conversion_exceptions_across_window_realms() {
    let script = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/import-meta-conversion.js"
    ));
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://import-meta-conversion.test/index.html",
        &loader,
    );
    vm.exec(
        &format!(
            r#"globalThis.__importMetaConversion = null;
({script})().then(
    result => {{ __importMetaConversion = result; }},
    error => {{ __importMetaConversion = {{error: String(error)}}; }}
);"#
        ),
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__importMetaConversion !== null)",
        "true",
        "import.meta.resolve conversion regression should finish",
    )
    .await;
    let result: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(__importMetaConversion)").unwrap()).unwrap();
    assert_eq!(result["completed"], true, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}
