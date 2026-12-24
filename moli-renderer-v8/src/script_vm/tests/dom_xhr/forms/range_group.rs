use super::*;

#[test]
fn range_group_is_listed_without_submitting_or_owning_child_inputs() {
    let mut vm = new_storage_html_test_vm("https://range-group.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const controls = document.createElement("form");
  const owner = document.createElement("form");
  owner.id = "owner";
  controls.innerHTML = '<rangegroup form="owner"><legend></legend>' +
      '<input name="price" type="range" value="37"></rangegroup>';
  document.body.append(owner, controls);
  const group = controls.firstElementChild;
  const {firstElementChild: legend, lastElementChild: input} = group;
  group.name = "limits";
  group.min = "1";
  group.max = "99";
  group.stepBetween = "3";
  const listed = group.form === owner && legend.form === owner &&
      owner.elements.namedItem("limits") === group && input.form === controls;
  const wrapper = document.createElement("div");
  group.append(wrapper);
  wrapper.append(legend);
  return [group instanceof HTMLRangeGroupElement, group.type, group.willValidate,
      group.getAttribute("min"), group.getAttribute("max"), group.getAttribute("stepbetween"),
      listed, legend.form === null, Array.from(new FormData(owner)).length,
      new FormData(controls).get("price")].join("|");
})()
"#,
        )
        .expect("range group form association");
    assert_eq!(result, "true|rangegroup|false|1|99|3|true|true|0|37");
}

#[test]
fn range_group_distinguishes_aggregate_and_inherited_disabledness() {
    let mut vm = new_storage_html_test_vm("https://range-group-disabled.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const group = document.createElement("rangegroup");
  group.innerHTML = '<legend><input type="range" disabled></legend>' +
      '<button></button><rangegroup><input type="range"></rangegroup>';
  const [first, button, inner] = group.children;
  const range = first.firstElementChild;
  const nested = inner.firstElementChild;
  const aggregate = !group.disabled && group.matches(":disabled") &&
      button.matches(":enabled") && nested.matches(":enabled");
  range.type = "text";
  const empty = group.matches(":enabled");
  range.type = "RANGE";
  range.disabled = false;
  group.disabled = true;
  const inherited = range.matches(":enabled") && button.matches(":disabled") &&
      inner.matches(":disabled") && nested.matches(":disabled");
  group.prepend(document.createElement("legend"));
  const moved = range.matches(":disabled") && !range.disabled;
  group.disabled = false;
  return [aggregate, empty, inherited, moved, group.matches(":enabled")].join("|");
})()
"#,
        )
        .expect("range group disabled state");
    assert_eq!(result, "true|true|true|true|true");
}

#[test]
fn range_group_styles_track_participation_and_inherited_disabledness() {
    let mut vm = new_parsed_test_vm(
        "https://range-group-style.test/",
        r#"<!doctype html><style>
        rangegroup:enabled { --state: enabled }
        rangegroup:disabled { --state: disabled }
        rangegroup:disabled + span { --sibling: disabled }
        body:has(rangegroup:disabled) { --owner: disabled }
        </style><rangegroup><fieldset><input type=range></fieldset></rangegroup><span></span>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const group = document.querySelector('rangegroup');
  const field = group.firstElementChild;
  const input = field.firstElementChild;
  const groupStyle = getComputedStyle(group);
  const sibling = getComputedStyle(group.nextElementSibling);
  const body = getComputedStyle(document.body);
  const states = [];
  function record() {
    const state = groupStyle.getPropertyValue('--state').trim();
    const disabled = state === 'disabled';
    if (disabled !== group.matches(':disabled') ||
        disabled !== (sibling.getPropertyValue('--sibling').trim() === 'disabled') ||
        disabled !== (body.getPropertyValue('--owner').trim() === 'disabled')) {
      throw new Error('stale rangegroup style at step ' + states.length);
    }
    states.push(state);
  }
  record();
  input.disabled = true;
  record();
  input.type = 'text';
  record();
  input.type = 'range';
  record();
  input.disabled = false;
  record();
  field.disabled = true;
  record();
  field.remove();
  record();
  group.append(field);
  record();
  return states.join('|');
})()
"#,
        )
        .expect("live group, sibling and ancestor styles should match disabled state");
    assert_eq!(
        result,
        "enabled|disabled|enabled|disabled|enabled|disabled|enabled|disabled"
    );
}

#[test]
fn changing_the_first_legend_refreshes_styles_in_the_other_legend() {
    let mut vm = new_parsed_test_vm(
        "https://legend-style.test/",
        r#"<!doctype html><style>
        input:enabled + span { --state: enabled }
        input:disabled + span { --state: disabled }
        </style><body>"#,
    );
    for tag in ["fieldset", "rangegroup"] {
        let result = vm
            .eval(&format!(
                r#"
(() => {{
  const group = document.createElement('{tag}');
  group.disabled = true;
  group.innerHTML = '<legend><input><span></span></legend>'.repeat(2);
  document.body.append(group);
  const [first, second] = group.children;
  const states = [];
  function record() {{
    for (const legend of [first, second])
      states.push(getComputedStyle(legend.lastElementChild).getPropertyValue('--state').trim());
  }}
  record();
  const empty = document.createElement('legend');
  group.prepend(empty);
  record();
  empty.remove();
  record();
  group.moveBefore(second, first);
  record();
  group.remove();
  return states.join('|');
}})()
"#
            ))
            .expect("both legends should reflect the updated exemption");
        assert_eq!(
            result, "enabled|disabled|disabled|disabled|enabled|disabled|disabled|enabled",
            "{tag}"
        );
    }
}
