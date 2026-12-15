//! Engine-internal state must not be reachable by page script under an
//! implementation-named key. Real browsers expose none; pages and
//! fingerprinting scripts enumerate `document`, `window` and prototypes.

use super::*;

const SCAN_JS: &str = r#"(() => {
  const hits = new Set();
  const scan = (label, object) => {
    if (object === null || (typeof object !== "object" && typeof object !== "function")) return;
    let keys;
    try { keys = Reflect.ownKeys(object); } catch (error) { return; }
    for (const key of keys) {
      const name = typeof key === "symbol" ? `Symbol(${key.description || ""})` : key;
      if (/moli/i.test(name)) hits.add(`${label}.${name}`);
    }
  };
  // Touch the lazily created state first so its storage exists.
  void document.fonts.size;
  void navigator.connection;
  scan("window", globalThis);
  for (const name of Object.getOwnPropertyNames(globalThis)) {
    let value;
    try { value = globalThis[name]; } catch (error) { continue; }
    if (typeof value === "function") {
      scan(name, value);
      if (value.prototype) scan(`${name}.prototype`, value.prototype);
    } else if (value && typeof value === "object") {
      scan(`window.${name}`, value);
    }
  }
  const div = document.createElement("div");
  for (const [label, object] of Object.entries({
    document, navigator, location, history, screen, div,
    body: document.body, image: new Image(), fonts: document.fonts,
  })) scan(label, object);
  for (const [label, object] of Object.entries({ document, window, navigator, div })) {
    for (const key in object) if (/moli/i.test(key)) hits.add(`for-in ${label}.${key}`);
  }
  return JSON.stringify({
    hits: [...hits],
    documentOwnNames: Object.getOwnPropertyNames(document),
    documentKeys: Object.keys(document),
  });
})()"#;

#[test]
fn page_script_sees_no_engine_named_keys() {
    let mut vm = new_parsed_test_vm(
        "https://internal-state-visibility.test/",
        "<!doctype html><body><iframe></iframe></body>",
    );
    // The test harness (not the product) installs this trusted-key hook on
    // every test VM; remove it so the walk sees only what pages see.
    vm.eval("delete globalThis.__moliDispatchTrustedKey")
        .expect("test harness hook should be removable");
    let result = vm.eval(SCAN_JS).expect("leak scan should evaluate");
    let value: serde_json::Value =
        serde_json::from_str(&result).unwrap_or_else(|error| panic!("{error}: {result}"));
    assert_eq!(value["hits"], serde_json::json!([]), "{result}");
    // Chrome: `location` is Document's only own property ([LegacyUnforgeable]).
    assert_eq!(value["documentOwnNames"], serde_json::json!(["location"]));
    assert_eq!(value["documentKeys"], serde_json::json!(["location"]));
}

#[test]
fn document_fonts_stays_identical_after_moving_its_cache_slot() {
    let mut vm = new_parsed_test_vm(
        "https://internal-state-fonts.test/",
        "<!doctype html><style>@font-face{font-family:Probe;src:url(probe.woff2)}</style>",
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
  const first = document.fonts;
  return JSON.stringify([first === document.fonts, first instanceof FontFaceSet,
    [...first].map(face => face.family)]);
})()"#
        )
        .expect("fonts identity probe should evaluate"),
        r#"[true,true,["Probe"]]"#
    );
}
