use super::*;

#[test]
fn opaque_range_uses_control_realm_and_validates_before_reading_the_value() {
    let mut vm = new_parsed_test_vm(
        "https://value-range.test/",
        "<!doctype html><iframe></iframe>",
    );
    let result = vm.eval(r#"
        (() => {
            const child = document.querySelector("iframe").contentWindow;
            const input = child.document.createElement("input");
            const create = HTMLInputElement.prototype.createValueRange;
            const start = Object.getOwnPropertyDescriptor(AbstractRange.prototype, "startOffset").get;
            const error = fn => { try { fn(); } catch (e) { return e.name; } };
            const log = [];
            const offset = {valueOf() { log.push("convert"); input.value = "a😀"; return 3; }};
            log.push(error(() => create.call(document.createElement("textarea"), offset, 0)));
            log.push(error(() => create.call(input, 0)));
            log.push(error(() => new OpaqueRange()));
            const range = create.call(input, offset, 1);
            log.push(range instanceof child.OpaqueRange, range instanceof child.AbstractRange,
                     range instanceof child.Range, start.call(range), range.endOffset,
                     range.collapsed, range.startContainer === null, range.endContainer === null);
            log.push(error(() => input.createValueRange(4, 0)));
            input.type = "number";
            log.push(error(() => input.createValueRange(0, 0)));
            return log.join("|");
        })()
    "#).unwrap();
    assert_eq!(
        result,
        "TypeError|TypeError|TypeError|convert|true|true|false|3|3|true|true|true|IndexSizeError|NotSupportedError"
    );
}

#[test]
fn opaque_range_updates_independent_utf16_endpoints_across_edits() {
    let mut vm = new_parsed_test_vm(
        "https://value-range.test/",
        "<!doctype html><input><textarea></textarea>",
    );
    let result = vm
        .eval(
            r#"
        [...document.querySelectorAll("input,textarea")].map(control => {
            control.value = "ab😀cd";
            const a = control.createValueRange(2, 4);
            const b = control.createValueRange(4, 6);
            const log = [];
            const capture = () => log.push(a.startOffset, a.endOffset, b.startOffset, b.endOffset);
            control.value = control.value;
            capture();
            control.setRangeText("😀", 2, 2);
            capture();
            control.setRangeText("x", 3, 7);
            capture();
            a.disconnect();
            a.disconnect();
            control.setRangeText("!", 0, 0);
            capture();
            control.value = "rewritten";
            capture();
            return log.join(",");
        }).join("|")
    "#,
        )
        .unwrap();
    let expected = "2,4,4,6,2,6,6,8,2,3,3,5,0,0,4,6,0,0,0,0";
    assert_eq!(result, format!("{expected}|{expected}"));
}

#[test]
fn opaque_range_disconnects_on_removal_adoption_and_input_type_changes() {
    let mut vm = new_parsed_test_vm(
        "https://value-range.test/",
        "<!doctype html><div><input value=abc></div>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const host = document.querySelector("div");
            const input = host.firstChild;
            const before = input.createValueRange(1, 2);
            host.remove();
            const detached = input.createValueRange(1, 3);
            document.body.append(host);
            const preserved = detached.endOffset;
            input.type = "search";
            const search = input.createValueRange(0, 2);
            const other = document.implementation.createHTMLDocument();
            other.adoptNode(input);
            const fresh = input.createValueRange(0, 3);
            return [preserved, before.endOffset, detached.endOffset, search.endOffset,
                    fresh.endOffset, before.collapsed, search.collapsed].join(",");
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "3,0,0,0,3,true,true");
}

#[test]
fn opaque_range_removal_disconnects_only_controls_in_the_shadow_including_subtree() {
    let mut vm = new_parsed_test_vm(
        "https://value-range.test/",
        "<!doctype html><div><input value=abc></div><input value=def>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const host = document.querySelector("div");
            const outside = host.nextSibling;
            const root = host.attachShadow({mode: "closed"});
            root.innerHTML = "<textarea>abc</textarea><slot></slot>";
            const ranges = [host.firstChild, root.firstChild, outside]
                .map(control => control.createValueRange(1, 3));
            document.body.moveBefore(host, null);
            const offsets = () => ranges.map(range => range.endOffset).join(",");
            const moved = offsets();
            host.remove();
            return moved + "|" + offsets();
        })()
        "#,
        )
        .unwrap();
    assert_eq!(result, "3,3,3|0,0,3");
}

#[test]
fn opaque_range_is_current_during_input_and_independent_of_control_selection() {
    let mut vm = new_parsed_test_vm(
        "https://value-range.test/",
        "<!doctype html><input value=abcd>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const input = document.querySelector("input");
            input.focus();
            const range = input.createValueRange(2, 4);
            const log = [];
            input.addEventListener("input", () => log.push(range.startOffset, range.endOffset));
            input.setSelectionRange(1, 1);
            document.execCommand("insertText", false, "XY");
            input.setSelectionRange(0, 3);
            document.execCommand("delete");
            return [input.value, ...log].join(",");
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "bcd,4,6,1,3");
}
