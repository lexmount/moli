use super::*;

fn query(markup: &str, expression: &str) -> String {
    let mut vm = new_parsed_test_vm("https://animation-query.test/", markup);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(expression).unwrap()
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
