use super::*;

#[test]
fn block_step_shorthand_parses_unordered_components_and_resets_omitted_values() {
    let mut vm = new_parsed_test_vm("https://example.test/steps", "<!doctype html><div></div>");
    let value = vm
        .eval(
            r#"(() => {
        const style = document.querySelector("div").style;
        const names = ["block-step", "block-step-size", "block-step-insert",
                       "block-step-align", "block-step-round"];
        const read = () => names.map(name => style.getPropertyValue(name)).join("|");
        style.setProperty("block-step", "nearest end 2em padding-box");
        const explicit = read();
        for (const invalid of ["start end", "auto center", "up down", "none 1px",
                               "margin-box padding-box", "-1px", "10%", "20", "0 auto extra"]) {
            if (CSS.supports("block-step", invalid)) return "accepted " + invalid;
            style.setProperty("block-step", invalid);
            if (read() !== explicit) return "partial write " + invalid;
        }
        style.setProperty("block-step", "start");
        const partial = read();
        style.setProperty("block-step", "up auto none margin-box");
        return [explicit, partial, read()].join(";");
    })()"#,
        )
        .unwrap();
    assert_eq!(
        value,
        concat!(
            "2em padding-box end nearest|2em|padding-box|end|nearest;",
            "start|none|margin-box|start|up;",
            "none|none|margin-box|auto|up"
        )
    );
}

#[test]
fn block_step_computed_values_follow_the_cascade_and_font_changes() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/step-cascade",
        r#"<!doctype html>
        <style>
          #parent { font-size: 20px; block-step: nearest var(--step, 1em) content-box center }
          #parent > span { font-size: 8px; }
        </style>
        <div id=parent><span></span></div>"#,
    );
    let value = vm.eval(r#"(() => {
        const parent = document.getElementById("parent");
        const child = parent.firstElementChild;
        const style = getComputedStyle(parent);
        const childStyle = getComputedStyle(child);
        const values = [style.getPropertyValue("block-step"), childStyle.getPropertyValue("block-step")];
        child.style.setProperty("block-step", "inherit");
        parent.style.setProperty("--step", "calc(2em + 5px)");
        values.push(childStyle.getPropertyValue("block-step"));
        parent.style.fontSize = "30px";
        values.push(style.getPropertyValue("block-step-size"));
        parent.style.setProperty("block-step-size", "calc(10px - 1em)");
        values.push(style.getPropertyValue("block-step"));
        child.style.setProperty("block-step", "unset");
        values.push(childStyle.getPropertyValue("block-step"));
        return values.join("|");
    })()"#).unwrap();
    assert_eq!(
        value,
        concat!(
            "20px content-box center nearest|none|45px content-box center nearest|65px|",
            "0px content-box center nearest|none"
        )
    );
}

#[test]
fn block_step_longhands_round_trip_through_css_rules_and_inline_style() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/step-rules",
        "<!doctype html><style>div { block-step: 0  end }</style><div></div>",
    );
    let value = vm.eval(r#"(() => {
        const rule = document.styleSheets[0].cssRules[0].style;
        const element = document.querySelector("div");
        const names = ["block-step-size", "block-step-insert", "block-step-align", "block-step-round"];
        if (!CSS.supports("block-step", "0 end")) return "unsupported";
        const results = [rule.getPropertyValue("block-step")];
        rule.setProperty("block-step-round", "down");
        results.push(getComputedStyle(element).getPropertyValue("block-step"));
        element.style.cssText = rule.cssText;
        results.push(element.style.getPropertyValue("block-step"));
        element.style.removeProperty("block-step-align");
        results.push(element.style.getPropertyValue("block-step"));
        element.style.removeProperty("block-step");
        results.push(names.every(name => !element.style.getPropertyValue(name)));
        return results.join("|");
    })()"#).unwrap();
    assert_eq!(value, "0px end|0px end down|0px end down||true");
}
