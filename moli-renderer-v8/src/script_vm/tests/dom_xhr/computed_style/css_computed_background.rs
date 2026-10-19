use super::*;

#[test]
fn computed_webkit_gradient_resolves_numeric_offsets_with_the_element_font() {
    let mut vm = new_parsed_test_vm(
        "https://background-gradient-stop.test/",
        "<!doctype html><body>",
    );
    let result = vm.eval(r#"
(() => {
  const el = document.body.appendChild(document.createElement('div'));
  el.style.backgroundImage =
      '-webkit-gradient(linear, left top, left bottom, color-stop(calc(0.5 + 0.25 * sign(1em - 10px)), blue))';
  const style = getComputedStyle(el);
  el.style.fontSize = '8px';
  const first = style.backgroundImage;
  el.style.fontSize = '20px';
  return first + "|" + style.backgroundImage;
})()
"#).expect("resolve the offset after a font size change");
    let (first, second) = result.split_once('|').unwrap();
    assert!(first.contains("25%"), "{result}");
    assert!(second.contains("75%"), "{result}");
}

#[test]
fn computed_background_repeats_position_and_drops_excess_sizes_when_images_shrink() {
    let mut vm = new_parsed_test_vm(
        "https://background-layer-count-refresh.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement('div'));
  el.style.backgroundImage = 'linear-gradient(red, blue), linear-gradient(lime, green)';
  el.style.backgroundPosition = '10px 20px';
  el.style.backgroundSize = '4px 6px, 7px 8px';
  const style = getComputedStyle(el);
  function layers() {
    const text = style.background;
    return [
      text.includes('10px 20px / 4px 6px'),
      text.includes('10px 20px / 7px 8px'),
      text.split('10px 20px').length - 1,
    ].join();
  }
  const before = layers();
  el.style.backgroundImage = 'none';
  return before + '|' + layers();
})()
"#,
        )
        .expect("refresh background layer coordination after removing images");
    assert_eq!(result, "true,true,2|true,false,1");
}

#[test]
fn css_computed_background_preserves_coordinated_layers() {
    let mut vm = new_parsed_test_vm("https://computed-background.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(include_str!("css_computed_background.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_computed_shorthands_retain_property_identity_and_native_realms() {
    let mut vm = new_parsed_test_vm(
        "https://computed-shorthand-values.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_computed_shorthands.js")).unwrap(),
        "true"
    );
}
