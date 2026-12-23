use super::*;

fn query(markup: &str, expression: &str) -> String {
    let mut vm = new_parsed_test_vm("https://animation-query.test/", markup);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(expression).unwrap()
}

#[test]
fn animation_query_resolves_dirty_descendants_in_one_context() {
    use crate::style_engine::take_style_resolution_context_count_for_test;

    let mut vm = new_parsed_test_vm(
        "https://animation-query.test/batch",
        r#"<!doctype html><style>
          @keyframes fade { to { opacity:.5 } }
          .active i:last-child { animation:fade 60s paused }
        </style><main id=group></main>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval("group.innerHTML = '<i></i>'.repeat(128); group.className = 'active'")
        .unwrap();
    let query = "group.getAnimations({subtree:true}).length";
    take_style_resolution_context_count_for_test();
    assert_eq!(vm.eval(query).unwrap(), "1");
    assert_eq!(take_style_resolution_context_count_for_test(), 1);
    assert_eq!(vm.eval(query).unwrap(), "1");
    assert_eq!(take_style_resolution_context_count_for_test(), 0);
    vm.eval("group.className = ''").unwrap();
    assert_eq!(vm.eval(query).unwrap(), "0");
}

#[test]
fn repeated_animation_queries_only_settle_pending_styles_in_the_requested_tree() {
    let mut vm = new_parsed_test_vm(
        "https://animation-query.test/",
        r#"<!doctype html><style>
            @keyframes fade { to { opacity:.5 } }
            .active i { animation:fade 60s paused }
           </style>
           <main id=group><i id=item></i></main><aside id=other><i></i></aside>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let visits = || {
        host.borrow()
            .animation_service()
            .query_restyle_elements
            .replace(0)
    };

    // The first observation has no incremental restyle history. Even then the
    // sibling tree is outside this query. The second and nested queries hit
    // the same settled subtree, while script effects remain live.
    assert_eq!(
        vm.eval(
            r#"JSON.stringify((() => {
            document.body.className = 'active';
            const query = node => node.getAnimations({subtree:true});
            const [css] = query(group);
            const script = item.animate([], 60000);
            const both = query(group);
            script.cancel();
            return [css.animationName, both.length, both[1] === script,
                    query(item).length, query(group)[0] === css];
        })())"#
        )
        .unwrap(),
        r#"["fade",2,true,1,true]"#
    );
    assert_eq!(visits(), 2);

    assert_eq!(
        vm.eval(
            r#"JSON.stringify([document.getAnimations().length, document.getAnimations().length,
            other.getAnimations({subtree:true}).length])"#
        )
        .unwrap(),
        "[2,2,1]"
    );
    assert_eq!(visits(), 8); // html, head, style, body and both pairs

    assert_eq!(
        vm.eval(
            r#"JSON.stringify(['', 'active', ''].map(name => {
            document.body.className = name;
            return group.getAnimations({subtree:true}).length;
        }))"#
        )
        .unwrap(),
        "[0,1,0]"
    );
    assert_eq!(visits(), 6);
}

#[test]
fn animation_queries_do_not_share_coverage_across_shadow_boundaries() {
    assert_eq!(
        query(
            "<!doctype html><div id=host><span></span></div>",
            r#"JSON.stringify((() => {
                const root = host.attachShadow({mode:'open'});
                root.innerHTML = '<style>@keyframes inside { to {opacity:0} } div { animation:inside 60s paused }</style><div><slot></slot></div>';
                const css = document.head.appendChild(document.createElement('style'));
                css.textContent = '@keyframes outside { to {opacity:0} } span { animation:outside 60s paused }';
                const names = node => node.getAnimations({subtree:true}).map(a => a.animationName);
                const result = [names(document), names(root), names(host)];
                css.sheet.deleteRule(1);
                result.push(names(host));
                css.sheet.insertRule('span { animation:outside 60s paused }', 1);
                return [...result, names(host), names(root)];
            })())"#,
        ),
        r#"[["outside"],["inside"],["outside"],[],["outside"],["inside"]]"#
    );
}

#[test]
fn animation_queries_cancel_and_restart_effects_hidden_by_flat_tree_ancestors() {
    assert_eq!(
        query(
            r#"<!doctype html><style>
                @keyframes fade { to { opacity:.5 } }
                span { animation:fade 60s paused }
               </style><main id=host><span id=item></span></main>"#,
            r#"JSON.stringify((() => {
                const root = host.attachShadow({mode:'open'});
                root.innerHTML = '<div><slot></slot></div>';
                const query = () => host.getAnimations({subtree:true});
                return [host, root.firstChild].map(ancestor => {
                    const [previous] = query();
                    ancestor.hidden = true;
                    const hidden = query().length;
                    const state = previous.playState;
                    ancestor.hidden = false;
                    const [current] = query();
                    return [hidden, state, current !== previous, current.effect.target === item];
                });
            })())"#,
        ),
        r#"[[0,"idle",true,true],[0,"idle",true,true]]"#
    );
}

#[test]
fn animation_queries_respect_tree_scopes_and_composite_order() {
    assert_eq!(
        query(
            r#"<!doctype html><style>
                @keyframes fade { to { opacity:.5 } }
                .active { animation:fade 2s paused }
               </style>
               <main id=host><span id=child></span><i id=item></i></main><div id=sibling></div>"#,
            r#"JSON.stringify((() => {
                const root = host.attachShadow({mode:'closed'});
                root.innerHTML = '<div id="a"><slot></slot></div><b id="b"></b>';
                const run = element => {
                    const a = element.animate([{opacity:1},{opacity:0}], 5000);
                    a.pause();
                    a.id = element.id;
                    return a;
                };
                const [b, light] = [root.lastChild, child, host, sibling, root.firstChild, item].map(run);
                const list = (target, options) => target.getAnimations(options)
                    .map(a => a.id || a.animationName + '-' + a.effect.target.id).join(',');
                item.className = sibling.className = host.className = 'active';
                const result = [list(document), list(root), list(host), list(host, {subtree:true}),
                    list(root.firstChild, {subtree:true}), document.getAnimations()[3] === light,
                    root.getAnimations()[0] === b];
                light.cancel();
                item.className = '';
                sibling.append(item);
                return [...result, list(host, {subtree:true}), list(document)];
            })())"#,
        ),
        r#"["fade-host,fade-item,fade-sibling,child,host,sibling,item","b,a","fade-host,host","fade-host,fade-item,child,host,item","a",true,true,"fade-host,host","fade-host,fade-sibling,host,sibling,item"]"#
    );
}

#[test]
fn animation_query_dictionary_conversion_precedes_observation() {
    assert_eq!(
        query(
            "<!doctype html><div id=box></div>",
            r#"JSON.stringify((() => {
                const child = document.createElement('span');
                const a = child.animate([{opacity:0},{opacity:1}], 10000);
                a.pause();
                const detached = child.getAnimations().length;
                const errors = [];
                for (const options of [42, false, {get subtree(){ throw Error('boom') }}]) {
                    try { box.getAnimations(options) } catch (e) { errors.push(e.name) }
                }
                const found = box.getAnimations({ get subtree() { box.append(child); return 1 } });
                child.getAnimations = () => { throw Error('must not dispatch via JS') };
                return [detached, errors, found[0] === a, box.getAnimations(null).length,
                        document.getAnimations({ get subtree(){ throw Error('no options') } })[0] === a];
            })())"#,
        ),
        r#"[0,["TypeError","TypeError","Error"],true,0,true]"#
    );
}

#[test]
fn document_queries_include_transitions_and_track_retargeted_effects() {
    assert_eq!(
        query(
            r#"<!doctype html><style>
                @keyframes fade { to { color:green } }
                #item { opacity:0; transition:opacity 60s }
               </style>
               <div id=owner class=ready></div><div id=group><div id=item></div></div>"#,
            r#"JSON.stringify((() => {
                owner.style.animation = 'fade 2s linear both paused';
                const css = document.getAnimations()[0];
                css.effect.target = item;
                getComputedStyle(item).opacity;
                item.style.opacity = 1;
                const [transition, animation] = group.getAnimations({subtree:true});
                const same = document.getAnimations()[0] === transition;
                owner.style.animation = 'none';
                return [transition.transitionProperty, animation === css, same,
                    group.getAnimations({subtree:true}).length, document.getAnimations().length];
            })())"#,
        ),
        r#"["opacity",true,true,1,1]"#
    );
}
