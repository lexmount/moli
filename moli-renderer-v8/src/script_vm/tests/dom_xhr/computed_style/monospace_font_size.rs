use super::*;

fn assert_font_sizes(markup: &str, script: &str, expected: serde_json::Value) {
    let mut vm = new_parsed_test_vm("https://monospace-font-size.test/", markup);
    vm.eval("globalThis.size = element => parseFloat(getComputedStyle(element).fontSize)")
        .unwrap();
    let actual = vm.eval(script).unwrap();
    let actual = serde_json::from_str::<serde_json::Value>(&actual).unwrap();

    assert_eq!(actual, expected, "{script}");
}

#[test]
fn only_the_generic_family_alone_has_the_fixed_default_size() {
    assert_font_sizes(
        "<!doctype html><body></body>",
        r#"JSON.stringify([
            'monospace', '"monospace"', 'monospace, monospace', 'monospace, serif',
            'Missing, monospace', 'serif'
        ].map(fontFamily => ['', 'medium', '1em', '16px', '20px'].map(fontSize => {
            const element = document.createElement('span');
            Object.assign(element.style, {fontFamily, fontSize});
            document.body.append(element);
            return size(element);
        })))"#,
        serde_json::json!([
            [13, 13, 13, 16, 20],
            [16, 16, 16, 16, 20],
            [16, 16, 16, 16, 20],
            [16, 16, 16, 16, 20],
            [16, 16, 16, 16, 20],
            [16, 16, 16, 16, 20],
        ]),
    );
}

#[test]
fn keywords_have_their_own_fixed_sizes() {
    assert_font_sizes(
        "<!doctype html><body></body>",
        r#"JSON.stringify([
            'xx-small', 'x-small', 'small', 'medium', 'large', 'x-large', 'xx-large', 'xxx-large'
        ].map(fontSize => {
            const element = document.createElement('span');
            Object.assign(element.style, {fontFamily: 'monospace', fontSize});
            document.body.append(element);
            return size(element);
        }))"#,
        serde_json::json!([9, 10, 12, 13, 16, 20, 26, 39]),
    );
}

#[test]
fn elements_with_a_fixed_font_scale_the_default_size_of_their_parent() {
    assert_font_sizes(
        r#"<!doctype html>
        <code></code><pre></pre><kbd></kbd><samp></samp><tt></tt>
        <pre><code></code></pre>
        <h1><code></code></h1>
        <p style="font-size: 20px"><code></code></p>
        <code style="font-family: monospace, monospace; font-size: 1em"></code>"#,
        "JSON.stringify([...document.querySelectorAll('code, pre, kbd, samp, tt')].map(size))",
        serde_json::json!([13, 13, 13, 13, 13, 13, 13, 26, 20, 16]),
    );
}

/// An inherited keyword gets the size of the new family. An absolute size does
/// not, also if it reaches the element through a percentage.
#[test]
fn a_new_family_changes_inherited_keywords_but_no_absolute_sizes() {
    assert_font_sizes(
        "<!doctype html><body></body>",
        r#"JSON.stringify(['', '125%', '16px', '20px'].map(parentSize =>
            ['', 'inherit', 'medium', '100%', '1em', '1rem'].map(fontSize => {
                const parent = document.createElement('div');
                parent.style.fontSize = parentSize;
                const child = document.createElement('span');
                Object.assign(child.style, {fontFamily: 'monospace', fontSize});
                parent.append(child);
                document.body.append(parent);
                return size(child);
            })))"#,
        serde_json::json!([
            [13, 13, 13, 13, 13, 16],
            [16.25, 16.25, 13, 16.25, 16.25, 16],
            [16, 16, 13, 16, 16, 16],
            [20, 20, 13, 20, 20, 16],
        ]),
    );
}

#[test]
fn the_default_size_returns_with_a_proportional_family() {
    assert_font_sizes(
        "<!doctype html><body></body>",
        r#"JSON.stringify(['', '125%'].map(fontSize => {
            const parent = document.createElement('div');
            Object.assign(parent.style, {fontFamily: 'monospace', fontSize});
            const child = document.createElement('span');
            child.style.fontFamily = 'serif';
            const descendant = document.createElement('span');
            descendant.style.fontFamily = 'monospace';
            child.append(descendant);
            parent.append(child);
            document.body.append(parent);
            return [parent, child, descendant].map(size);
        }))"#,
        serde_json::json!([[13, 16, 13], [16.25, 20, 16.25]]),
    );
}

#[test]
fn lengths_follow_a_family_that_script_changes() {
    assert_font_sizes(
        r#"<!doctype html>
        <div id="box" style="width: 2em"><p id="child" style="width: 2rem"></p></div>"#,
        r#"(() => {
            const [box, child] = ['box', 'child'].map(id => document.getElementById(id));
            const widths = () => [box, child].map(
                element => parseFloat(getComputedStyle(element).width));
            const seen = [widths()];
            box.style.fontFamily = 'monospace';
            seen.push(widths());
            document.documentElement.style.fontFamily = 'monospace';
            box.style.fontFamily = '';
            seen.push(widths());
            return JSON.stringify(seen);
        })()"#,
        serde_json::json!([[32, 32], [26, 32], [26, 26]]),
    );
}
