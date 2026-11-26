use super::*;

#[test]
fn css_computed_typed_values_preserve_math_types_and_native_realms() {
    let mut vm = new_parsed_test_vm(
        "https://computed-typed-values.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_computed_typed_values.js"))
            .unwrap(),
        "true"
    );
}

#[test]
fn registered_custom_transforms_follow_the_active_stylesheet_registration() {
    let mut vm = new_parsed_test_vm(
        "https://computed-custom-transforms.test/",
        r#"<!doctype html><div id="target"
             style="--function: translateX(2px); --list: translateX(3px) rotate(180deg);
                    --repeated: translateX(4px) rotate(90deg)"></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const map = target.computedStyleMap();
  const before = map.get('--function') instanceof CSSUnparsedValue;
  const sheet = document.createElement('style');
  sheet.textContent = `
    @property --function {
      syntax: "<transform-function>"; inherits: false; initial-value: translateX(0px);
    }
    @property --list {
      syntax: "<transform-list>"; inherits: false; initial-value: translateX(0px);
    }
    @property --repeated {
      syntax: "<transform-function>+"; inherits: false; initial-value: translateX(0px);
    }`;
  document.head.append(sheet);
  const single = map.get('--function');
  const list = map.get('--list');
  const repeated = map.getAll('--repeated');
  target.style.setProperty('--function', 'translateX(2px) rotate(180deg)');
  const fallback = map.get('--function');
  sheet.remove();
  return JSON.stringify([
    before, single instanceof CSSTranslate, single.x?.toString(),
    list instanceof CSSTransformValue, list.length, list[0]?.x?.toString(),
    list[1] instanceof CSSRotate, list[1]?.angle?.toString(),
    repeated.length, repeated[0] instanceof CSSTranslate, repeated[0]?.x?.toString(),
    repeated[1] instanceof CSSRotate, repeated[1]?.angle?.toString(),
    fallback instanceof CSSTranslate, fallback.x?.toString(),
    map.get('--function') instanceof CSSUnparsedValue
  ]);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"[true,true,"2px",true,2,"3px",true,"180deg",2,true,"4px",true,"90deg",true,"0px",true]"#
    );
}
