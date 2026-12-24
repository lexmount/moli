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
