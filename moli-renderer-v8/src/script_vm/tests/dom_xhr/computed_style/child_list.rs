use super::*;

#[test]
fn deferred_removals_restore_last_child_and_relative_selector_matches() {
    let mut vm = new_parsed_test_vm(
        "https://deferred-child-positions.test/",
        r#"<!doctype html><style>
          .marked:last-child { color: red; }
          #parent:has(> .marked:last-child) + div { color: green; }
        </style><div id="parent"><span class="marked"></span></div><div id="outside"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const parent = document.getElementById('parent');
              const last = parent.lastChild;
              const outside = document.getElementById('outside');
              const read = () => [getComputedStyle(last).color, getComputedStyle(outside).color];
              const initial = read();
              parent.insertAdjacentHTML('beforeend', '\n<span></span><span></span>');
              const inserted = read();
              while (parent.lastChild !== last) parent.lastChild.remove();
              return JSON.stringify([initial, inserted, read()]);
            })()"#,
        )
        .expect("deferred child-list invalidation should preserve edge matches");
    assert_eq!(
        result,
        r#"[["rgb(255, 0, 0)","rgb(0, 128, 0)"],["rgb(0, 0, 0)","rgb(0, 0, 0)"],["rgb(255, 0, 0)","rgb(0, 128, 0)"]]"#,
    );
}

#[test]
fn relative_selectors_track_type_and_negation_before_a_class_sibling() {
    let mut vm = new_parsed_test_vm(
        "https://relative-sibling-compounds.test/",
        r#"<!doctype html><style>
          section:has(> div + .next) { opacity: 0.5 }
          article:has(:not(.skip) ~ .next) { opacity: 0.25 }
          aside:has(.left + .next) { opacity: 0.75 }
        </style><section><i class="next"></i></section><article><i class="next"></i></article><aside><i class="left next"></i></aside>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              // In article and aside the last node matches both sides.
              // It cannot serve as its own preceding sibling.
              const probe = selector => {
                const parent = document.querySelector(selector);
                const read = () => getComputedStyle(parent).opacity;
                const before = read();
                const sibling = document.createElement("div");
                if (selector === "aside") sibling.className = "left";
                parent.insertBefore(sibling, parent.firstChild);
                const inserted = read();
                sibling.remove();
                return [before, inserted, read()].join(",");
              };
              return [probe("section"), probe("article"), probe("aside")].join("|");
            })()"#,
        )
        .unwrap();
    assert_eq!(result, "1,0.5,1|1,0.25,1|1,0.75,1");
}

#[test]
fn relative_selector_reaches_an_ancestor_sibling_after_inserting_a_branch() {
    let mut vm = new_parsed_test_vm(
        "https://relative-sibling-subtree.test/",
        r#"<!doctype html><style>
          #anchor:has(~ #following .active) + #subject { color: red; }
        </style><div id="anchor"></div><div id="subject"></div>
        <div id="following"><div><span></span></div></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const following = document.getElementById('following');
              const subject = document.getElementById('subject');
              const read = () => getComputedStyle(subject).color;
              const colors = [read()];
              const branch = document.createElement('div');
              const leaf = branch.appendChild(document.createElement('span'));
              leaf.className = 'active';
              following.appendChild(branch);
              colors.push(read());
              leaf.className = '';
              colors.push(read());
              leaf.className = 'active';
              colors.push(read());
              return colors.join('|');
            })()"#,
        )
        .expect(
            "a relative selector should be invalidated across the ancestor's preceding siblings",
        );
    assert_eq!(
        result,
        "rgb(0, 0, 0)|rgb(255, 0, 0)|rgb(0, 0, 0)|rgb(255, 0, 0)"
    );
}

#[test]
fn relative_selector_reaches_an_ancestor_sibling_past_a_separate_anchor() {
    let mut vm = new_parsed_test_vm(
        "https://relative-sibling-subtree.test/",
        r#"<!doctype html><style>
          body { color: black; }
          #anchor:has(~ #following .active) + #subject { color: red; }
          #mask:has(.anything) { outline: 1px solid; }
        </style>
        <div id="anchor"></div><div id="subject"></div>
        <div id="following">
          <div></div><div id="mask"></div><div><span id="leaf" class="active"></span></div>
        </div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              getComputedStyle(document.getElementById('mask')).color;
              const subject = document.getElementById('subject');
              const read = () => getComputedStyle(subject).color;
              const before = read();
              document.getElementById('leaf').className = '';
              return [before, read()].join('|');
            })()"#,
        )
        .expect("the lower sibling scan should leave higher ancestors reachable");
    assert_eq!(result, "rgb(255, 0, 0)|rgb(0, 0, 0)");
}

#[test]
fn removed_source_with_moved_old_neighbor_invalidates_remaining_target() {
    let mut vm = new_rendered_test_vm(
        "https://moved-old-neighbor.test/",
        r#"<!doctype html><style>
          .target { color: blue; }
          .source ~ .target { color: red; }
        </style><div id="old"><span id="source" class="source">A</span><span id="neighbor">B</span><span id="target" class="target">C</span></div><div id="new"></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const oldParent = document.getElementById('old');
              const newParent = document.getElementById('new');
              const held = getComputedStyle(document.getElementById('target'));
              const values = [held.color];
              document.getElementById('source').remove();
              newParent.appendChild(document.getElementById('neighbor'));
              values.push(oldParent.innerText, newParent.innerText, held.color);
              return values.join('|');
            })()"#,
        )
        .expect("moving an old neighbor must not hide the remaining affected siblings");
    assert_eq!(result, "rgb(255, 0, 0)|C|B|rgb(0, 0, 255)");
}

#[test]
fn sibling_move_between_shadow_roots_invalidates_both_style_scopes() {
    let mut vm = new_rendered_test_vm(
        "https://cross-shadow-sibling-move.test/",
        "<!doctype html><div id=old></div><div id=new></div>",
    );
    let result = eval_with_layout_publications(&mut vm,
            r#"(function* () {
              const oldRoot = document.getElementById('old').attachShadow({mode:'open'});
              const newRoot = document.getElementById('new').attachShadow({mode:'open'});
              const css = '<style>.target { color: blue; } .source ~ .target { color: red; }</style>';
              oldRoot.innerHTML = css + '<span class=source>A</span><span class=target>B</span>';
              newRoot.innerHTML = css + '<span class=target>C</span>';
yield; // Publish this scene before reading its geometry.
              const oldTarget = oldRoot.querySelector('.target');
              const newTarget = newRoot.querySelector('.target');
              const oldStyle = getComputedStyle(oldTarget);
              const newStyle = getComputedStyle(newTarget);
              const values = [oldStyle.color, newStyle.color];
              newRoot.insertBefore(oldRoot.querySelector('.source'), newTarget);
              values.push(oldTarget.innerText, newTarget.innerText, oldStyle.color, newStyle.color);
              return values.join('|');
            })()"#,
        )
        .expect("source-scope fallback must include the old and new shadow trees");
    assert_eq!(
        result,
        "rgb(255, 0, 0)|rgb(0, 0, 255)|B|C|rgb(0, 0, 255)|rgb(255, 0, 0)"
    );
}

#[test]
fn detached_then_reinserted_sibling_does_not_reuse_queued_old_links() {
    let mut vm = new_rendered_test_vm(
        "https://two-step-sibling-move.test/",
        r#"<!doctype html><style>
          .target { color: blue; }
          .source ~ .target { color: red; }
        </style><div id="container"><span id="source" class="source">A</span><span id="target" class="target">B</span></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const container = document.getElementById('container');
              const source = document.getElementById('source');
              const held = getComputedStyle(document.getElementById('target'));
              const values = [held.color];
              source.remove();
              container.appendChild(source);
              values.push(container.innerText, held.color);
              return values.join('|');
            })()"#,
        )
        .expect("separate remove and insert calls must validate topology together at drain time");
    assert_eq!(result, "rgb(255, 0, 0)|BA|rgb(0, 0, 255)");
}

#[test]
fn inner_text_and_held_style_update_after_sibling_reorder() {
    let mut vm = new_rendered_test_vm(
        "https://sibling-reorder.test/",
        r#"<!doctype html><style>
          .target { color: blue; }
          .source ~ .target { color: red; }
        </style><div id="container"><span id="source" class="source">A</span><span id="target" class="target">B</span></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const container = document.getElementById('container');
              const source = document.getElementById('source');
              const held = getComputedStyle(document.getElementById('target'));
              const values = [held.color];
              container.appendChild(source);
              values.push(container.innerText, held.color);
              container.prepend(source);
              values.push(container.innerText, held.color);
              return values.join('|');
            })()"#,
        )
        .expect("innerText must finish after a sibling move and preserve held style liveness");
    assert_eq!(result, "rgb(255, 0, 0)|BA|rgb(0, 0, 255)|AB|rgb(255, 0, 0)");
}

#[test]
fn relative_selector_updates_after_backward_sibling_reorder() {
    let mut vm = new_rendered_test_vm(
        "https://backward-sibling-reorder.test/",
        r#"<!doctype html><style>
          .source { color: blue; }
          .source:has(~ .target) { color: red; }
        </style><div id="container"><span id="source" class="source">A</span><span id="target" class="target">B</span></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const container = document.getElementById('container');
              const target = document.getElementById('target');
              const held = getComputedStyle(document.getElementById('source'));
              const values = [held.color];
              container.prepend(target);
              values.push(container.innerText, held.color);
              container.appendChild(target);
              values.push(container.innerText, held.color);
              return values.join('|');
            })()"#,
        )
        .expect("relative invalidation must finish after reversing a sibling relation");
    assert_eq!(result, "rgb(255, 0, 0)|BA|rgb(0, 0, 255)|AB|rgb(255, 0, 0)");
}

#[test]
fn sibling_move_between_parents_invalidates_old_and_new_targets() {
    let mut vm = new_rendered_test_vm(
        "https://cross-parent-sibling-move.test/",
        r#"<!doctype html><style>
          .target { color: blue; }
          .source ~ .target { color: red; }
        </style>
        <div id="old"><span id="source" class="source">A</span><span id="old-target" class="target">B</span></div>
        <div id="new"><span id="new-target" class="target">C</span></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const oldParent = document.getElementById('old');
              const newParent = document.getElementById('new');
              const source = document.getElementById('source');
              const oldStyle = getComputedStyle(document.getElementById('old-target'));
              const newStyle = getComputedStyle(document.getElementById('new-target'));
              const values = [oldStyle.color, newStyle.color];
              newParent.prepend(source);
              values.push(oldParent.innerText, newParent.innerText, oldStyle.color, newStyle.color);
              return values.join('|');
            })()"#,
        )
        .expect("moving a source must invalidate both sibling regions");
    assert_eq!(
        result,
        "rgb(255, 0, 0)|rgb(0, 0, 255)|B|AC|rgb(0, 0, 255)|rgb(255, 0, 0)"
    );
}

#[test]
fn batched_sibling_reorders_update_adjacent_and_general_sibling_styles() {
    let mut vm = new_rendered_test_vm(
        "https://batched-sibling-reorder.test/",
        r#"<!doctype html><style>
          .target { color: blue; background-color: white; }
          .source ~ .target { color: red; }
          .source + .target { background-color: black; }
        </style><div id="container"><span id="source" class="source">A</span><span id="target" class="target">B</span><span id="other">C</span></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
              const container = document.getElementById('container');
              const source = document.getElementById('source');
              const other = document.getElementById('other');
              const held = getComputedStyle(document.getElementById('target'));
              const values = [held.color, held.backgroundColor];
              container.appendChild(source);
              container.prepend(other);
              values.push(container.innerText, held.color, held.backgroundColor);
              container.prepend(source);
              values.push(container.innerText, held.color, held.backgroundColor);
              return values.join('|');
            })()"#,
        )
        .expect("batched moves must not retain obsolete sibling edges or computed styles");
    assert_eq!(
        result,
        "rgb(255, 0, 0)|rgb(0, 0, 0)|CBA|rgb(0, 0, 255)|rgb(255, 255, 255)|ACB|rgb(255, 0, 0)|rgb(255, 255, 255)"
    );
}
