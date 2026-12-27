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

#[test]
fn explicit_relative_sizes_use_the_numeric_parent_instead_of_its_keyword() {
    assert_font_sizes(
        r#"<!doctype html><body style="font-size: large">"#,
        r#"(() => {
            function measure(fontSize) {
                const child = document.createElement('code');
                child.style.fontSize = fontSize;
                document.body.append(child);
                return size(child);
            }
            return JSON.stringify({
                inherited: measure('inherit'),
                relative: ['1em', '100%', 'calc(100%)', 'calc(50% + 50%)'].map(measure),
                comparisons: ['min(100%, 125%)', 'max(50%, 100%)', 'clamp(50%, 100%, 125%)'].map(measure),
                lengths: ['calc(100% + 0px)', 'calc(0 * 1px + 100%)', 'calc(1em)', 'calc(.5em + 50%)'].map(measure),
                root: measure('1rem'),
                larger: measure('larger'),
                smaller: measure('smaller'),
            });
        })()"#,
        // The fixed keyword table maps large to 16px. Relative sizes start
        // at the parent's 18px and cross families at the 13/16 ratio.
        serde_json::json!({
            "inherited": 16,
            "relative": [14.625, 14.625, 14.625, 14.625],
            "comparisons": [14.625, 14.625, 14.625],
            "lengths": [18, 18, 18, 18],
            "root": 16,
            "larger": 17.55,
            "smaller": 12.1875,
        }),
    );
}

#[test]
fn random_lengths_keep_their_units_when_switching_font_families() {
    assert_font_sizes(
        r#"<!doctype html><body style="font-size: large">
        <code style="font-size: random(20px, 20px)"></code>
        <code style="font-size: random(fixed .5, 1em, 2em)"></code>
        <code style="font-size: calc(100% + random(0px, 0px))"></code>
        <code style="font-size: calc(100% * random(1, 1))"></code>"#,
        "JSON.stringify([...document.querySelectorAll('code')].map(size))",
        serde_json::json!([20, 27, 18, 14.625]),
    );
}

#[test]
fn random_percentage_ranges_use_the_inherited_size_and_keep_their_type() {
    assert_font_sizes(
        r#"<!doctype html><body style="font-size: large">
        <code style="font-size: random(fixed .5, 50%, 150%)"></code>
        <code style="font-size: random(50%, 50%)"></code>
        <code style="font-size: random(fixed .25, 80%, 20%)"></code>
        <code style="font-size: random(fixed .5, 10px, 50%)"></code>
        <code style="font-size: random(fixed .5, 25%, 1em)"></code>
        <code style="font-size: calc(50% + random(fixed .5, 25%, 75%))"></code>"#,
        "JSON.stringify([...document.querySelectorAll('code')].map(size))",
        serde_json::json!([14.625, 7.3125, 11.7, 10, 11.25, 14.625]),
    );
}

#[test]
fn relative_sizes_survive_family_round_trips_and_nested_zoom() {
    assert_font_sizes(
        r#"<!doctype html>
        <div style="font-size:large; zoom:1.25">
            <span style="font-size:100%; zoom:2">
                <code>
                    <i style="font-family:serif; zoom:.5"></i>
                    <i style="font-family:serif; zoom:.5; font-size:inherit"></i>
                </code>
            </span>
        </div>
        <code style="font-size:large"><i style="font-family:serif; font-size:1em"><code></code></i></code>"#,
        r#"JSON.stringify([...document.querySelectorAll('div, span, code, i')].map(
            node => Math.round(size(node) * 1000) / 1000
        ))"#,
        serde_json::json!([18, 18, 14.625, 18, 18, 16, 19.692, 16]),
    );
}

#[test]
fn changing_the_origin_of_an_equal_size_updates_descendants() {
    assert_font_sizes(
        r#"<!doctype html><div><code></code><code style="font-size:calc(100%)"></code></div>"#,
        r#"JSON.stringify(['large', '18px', 'large', 'small'].map(fontSize => {
            document.querySelector('div').style.fontSize = fontSize;
            return [...document.querySelectorAll('code')].map(size);
        }))"#,
        serde_json::json!([[16, 14.625], [18, 18], [16, 14.625], [12, 10.5625]]),
    );
}
