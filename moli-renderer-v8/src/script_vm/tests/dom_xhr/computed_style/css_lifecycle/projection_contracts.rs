use super::*;

#[test]
fn reading_a_retargeted_effect_synchronizes_its_css_owner() {
    let markup = r#"
        <!doctype html>
        <style>@keyframes fade { from { opacity: 0 } to { opacity: 1 } }</style>
        <div id="owner"></div><div id="target"></div>
    "#;
    assert_eq!(
        sample(
            markup,
            r#"
            JSON.stringify((() => {
                owner.style.animation = 'fade 1s linear both paused';
                const motion = owner.getAnimations()[0];
                motion.currentTime = 500;
                motion.effect.target = target;
                owner.style.animationDuration = '2s';
                const sampled = getComputedStyle(target).opacity;
                owner.style.animation = 'none';
                const removed = target.getAnimations().length;
                return [sampled, removed, getComputedStyle(target).opacity];
            })())
            "#
        ),
        r#"["0.25",0,"1"]"#
    );
}

#[test]
fn animation_container_units_agree_for_cssom_geometry_and_commit_styles() {
    const MARKUP: &str = r#"
        <!doctype html>
        <style>
            #container { container-type: inline-size; width: 200px; }
            #target::before { content: ''; font-size: inherit; }
        </style>
        <div id="container"><div id="target"></div></div>
        "#;
    let mut vm = new_parsed_test_vm(
        "https://animation-projection.test/container-lengths",
        MARKUP,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    let value = vm
        .eval(
            r#"
            JSON.stringify((() => {
                const motion = target.animate({
                    width: ['0cqw', '100cqw'], outlineOffset: ['0cqw', '20cqw'],
                }, 1000);
                motion.pause();
                motion.currentTime = 500;
                const read = () => [
                    getComputedStyle(target).outlineOffset,
                    getComputedStyle(target).width, target.getBoundingClientRect().width,
                ];
                const first = read();
                container.style.width = '320px';
                const resized = read();
                motion.commitStyles();
                return [first, resized, target.style.width, target.style.outlineOffset];
            })())
            "#,
        )
        .unwrap();
    assert_eq!(
        value,
        r#"[["20px","100px",100],["32px","160px",160],"160px","32px"]"#
    );

    for (first_read, expected) in [
        ("getComputedStyle(target).outlineOffset", "20px"),
        ("motion.commitStyles(); target.style.outlineOffset", "20px"),
        (
            "const pseudo = getComputedStyle(target, '::before');
             JSON.stringify([pseudo.fontSize, getComputedStyle(target).fontSize, pseudo.fontSize])",
            r#"["20px","20px","20px"]"#,
        ),
    ] {
        let mut vm = new_parsed_test_vm("https://animation-projection.test/cold-container", MARKUP);
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
        let script = format!(
            r#"
            const motion = target.animate({{
                outlineOffset: ['0cqw', '20cqw'], fontSize: ['0cqw', '20cqw'],
            }}, 1000);
            motion.pause();
            motion.currentTime = 500;
            {first_read}
            "#
        );
        assert_eq!(vm.eval(&script).unwrap(), expected, "{first_read}");
    }
}

#[test]
fn computed_style_map_measures_animated_container_units_on_first_read_and_resize() {
    use moli_page_types::LayoutPolicy;
    for first_read in ["map.get('width')", "new Map(map.entries()).get('width')[0]"] {
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut vm = new_parsed_test_vm(
                "https://animation-projection.test/typed-container",
                r#"<!doctype html>
            <div id="container" style="container-type: inline-size; width: 200px">
                <div id="target"></div>
            </div>"#,
            );
            vm.set_layout_policy(policy);
            vm.eval(
                &r#"
            const map = target.computedStyleMap();
            const motion = target.animate({width: ['0cqw', '100cqw']}, 1000);
            motion.pause();
            motion.currentTime = 500;
            const first = FIRST_READ;
            const initial = getComputedStyle(target).width;
            container.style.width = '320px';
            const read = () => {
                const current = new Map(map.entries()).get('width')[0];
                if (map.getAll('width')[0].value !== current.value) return 'inconsistent sample';
                return JSON.stringify([first.value, first.unit, initial,
                    current.value, current.unit, getComputedStyle(target).width]);
            };
            "#
                .replace("FIRST_READ", first_read),
            )
            .unwrap();
            if policy == LayoutPolicy::Lazy {
                // Lazy keeps the original container measurements until publication.
                assert_eq!(
                    vm.eval("read()").unwrap(),
                    r#"[100,"px","100px",100,"px","100px"]"#
                );
                vm.publish_layout().unwrap();
            }
            assert_eq!(
                vm.eval("read()").unwrap(),
                r#"[100,"px","100px",160,"px","160px"]"#,
                "{policy:?}"
            );
        }
    }
}

#[test]
fn lazy_pseudo_resolves_container_units_from_an_animated_custom_property() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
                #container { container-type: inline-size; width: 200px; }
                #target::before { content: ''; font-size: var(--s, 16px); }
            </style><div id="container"><div id="target"></div></div>"#,
            r#"
            const motion = target.animate({ '--s': ['0cqw', '20cqw'] }, 1000);
            motion.pause();
            motion.currentTime = 750;
            const pseudo = getComputedStyle(target, '::before');
            const cold = pseudo.fontSize;
            target.getBoundingClientRect();
            JSON.stringify([cold, pseudo.fontSize])
            "#
        ),
        r#"["40px","40px"]"#
    );
}

#[test]
fn cssom_serializes_sampled_text_decoration_and_lists_live_custom_properties() {
    assert_eq!(
        sample(
            r#"<!doctype html><div id="target" style="text-decoration-line: underline"></div>"#,
            r#"
            JSON.stringify((() => {
                const motion = target.animate({
                    textDecorationLine: ['underline', 'overline'],
                    '--pulse': ['one', 'two'],
                }, 1000);
                motion.pause();
                motion.currentTime = 750;
                const cs = getComputedStyle(target);
                const sampled = [
                    cs.textDecorationLine, cs.textDecoration, cs.getPropertyValue('--pulse').trim(),
                    Array.from(cs).includes('--pulse'), cs.item(cs.length - 1),
                ];
                motion.cancel();
                return [sampled, cs.textDecorationLine, cs.getPropertyValue('--pulse'),
                        Array.from(cs).includes('--pulse')];
            })())
            "#
        ),
        r#"[["overline","overline","two",true,"--pulse"],"underline","",false]"#
    );
}

#[tokio::test]
async fn adopted_css_animation_wrappers_expose_the_native_document_timeline() {
    for into_child in [false, true] {
        for paused in [false, true] {
            super::playback_contracts::assert_async_sample(
                "<!doctype html><html><head></head><body></body></html>",
                &format!(r#"
                    globalThis.result=null;
                    (async()=>{{
                        await document.body.animate([],{{duration:40}}).finished;
                        const frame=document.createElement('iframe');
                        await new Promise(resolve=>{{frame.onload=resolve;frame.srcdoc='<!doctype html><html><head></head><body></body></html>';document.body.append(frame)}});
                        const source={into_child}?document:frame.contentDocument;
                        const target={into_child}?frame.contentDocument:document;
                        const el=target.adoptNode(source.createElement('div'));target.body.append(el);
                        target.head.appendChild(target.createElement('style')).textContent='@keyframes fade{{from{{opacity:0}}to{{opacity:1}}}}';
                        el.style.animation='fade 100s linear both'+({paused}?' paused':'');
                        const a=el.getAnimations()[0];a.currentTime=500;
                        const before=a.currentTime;a.timeline=a.timeline;
                        return[a.timeline===target.timeline,a.timeline===source.timeline,Math.abs(a.currentTime-before)<.01,a.effect.target===el];
                    }})().then(value=>result=JSON.stringify(value),error=>result=String(error));
                "#),
                "[true,false,true,true]",
            ).await;
        }
    }
}

fn sample(html: &str, script: &str) -> String {
    let mut vm = new_parsed_test_vm("https://animation-projection.test/", html);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(script).unwrap()
}

#[test]
fn logical_keyframes_resolve_neutral_endpoints_in_the_current_writing_mode() {
    assert_eq!(
        sample(
            "<!doctype html><div id=box></div>",
            r#"
            box.style.cssText = 'margin-left:10px; margin-top:40px';
            const animation = box.animate([{offset:1, marginInlineStart:'30px'}], {
                duration:1000, fill:'both',
            });
            animation.pause();
            animation.currentTime = 500;
            const margins = () => [getComputedStyle(box).marginLeft, getComputedStyle(box).marginTop];
            const horizontal = margins();
            box.style.writingMode = 'vertical-rl';
            const vertical = margins();
            box.style.setProperty('margin-top', '50px', 'important');
            JSON.stringify([horizontal, vertical, margins()]);
            "#,
        ),
        r#"[["20px","40px"],["10px","35px"],["10px","50px"]]"#,
    );
}

#[test]
fn commit_styles_uses_physical_longhands_and_only_publishes_changes() {
    assert_eq!(
        sample(
            r#"<!doctype html><div id=box style="direction:ltr;opacity:0.4"></div>"#,
            r#"
            const unchanged = box.animate({opacity:[.4,.4]}, 1000);
            unchanged.pause(); unchanged.currentTime = 500;
            const observer = new MutationObserver(() => {});
            observer.observe(box, {attributes:true, attributeOldValue:true});
            unchanged.commitStyles();
            const before = observer.takeRecords().length;
            const a = box.animate({marginInlineStart:['10px','30px']},1000);
            a.pause(); a.currentTime = 500;
            a.commitStyles();
            const changed = observer.takeRecords().length;
            a.cancel();
            const committed = [box.style.marginLeft, box.style.marginInlineStart];
            box.style.direction = 'rtl';
            const style = getComputedStyle(box);
            JSON.stringify([before,changed,committed,style.marginLeft,style.marginRight]);
            "#,
        ),
        r#"[0,1,["20px",""],"20px","0px"]"#,
    );
}

#[test]
fn commit_styles_preserves_transform_units_and_custom_property_tokens() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
                @property --Distance { syntax: "<length>"; inherits: false; initial-value: 0px; }
            </style><div id=box style="width:200px"></div>"#,
            r#"
            const map = box.attributeStyleMap;
            map.set('opacity', CSS.percent(50));
            const animation = box.animate({
                opacity: [0, 1],
                transform: ['translateX(25%)', 'translateX(75%)'],
                '--Distance': ['10px', '30px'],
                '--Token': ['alpha', 'beta']
            }, 1000);
            animation.pause();
            animation.currentTime = 500;
            animation.commitStyles();
            animation.cancel();
            const translation = map.get('transform')[0].x;
            JSON.stringify([
                map.get('opacity').unit, map.get('opacity').value,
                translation.unit, translation.value,
                map.get('--Distance') instanceof CSSUnparsedValue,
                box.style.getPropertyValue('--Distance'),
                getComputedStyle(box).getPropertyValue('--Distance'),
                map.get('--Token') instanceof CSSUnparsedValue,
                box.style.getPropertyValue('--Token').trim()
            ]);
            "#,
        ),
        r#"["number",0.5,"percent",50,true,"20px","20px",true,"beta"]"#,
    );
}

#[test]
fn commit_styles_removes_effective_zoom_without_resolving_percentages_or_line_height() {
    assert_eq!(
        sample(
            r#"<!doctype html><div id=box style="zoom:2"></div>"#,
            r#"
            const animation = box.animate({
                width: ['10px', '30px'],
                height: ['10%', '30%'],
                lineHeight: ['1', '2'],
                transform: ['translateX(10px)', 'translateX(30px)']
            }, 1000);
            animation.pause();
            animation.currentTime = 500;
            const sampled = getComputedStyle(box).transform;
            animation.commitStyles();
            animation.cancel();
            JSON.stringify([
                sampled, box.style.width, box.style.height, box.style.lineHeight,
                box.style.transform, getComputedStyle(box).transform
            ]);
            "#,
        ),
        r#"["matrix(1, 0, 0, 1, 20, 0)","20px","20%","1.5","translateX(20px)","matrix(1, 0, 0, 1, 20, 0)"]"#,
    );
}

#[test]
fn commit_styles_resolves_matrix_interpolation_against_the_used_box() {
    assert_eq!(
        sample(
            r#"<!doctype html><div style="width:400px"><div id=box style="width:50%;height:200px"></div></div>"#,
            r#"
            const a = box.animate({transform:['translate(100%, 0%)','scale(3)']},1000);
            a.pause(); a.currentTime = 500;
            const sampled = getComputedStyle(box).transform;
            a.commitStyles();
            a.cancel();
            box.style.width = '100px';
            JSON.stringify([sampled,box.style.transform,getComputedStyle(box).transform]);
            "#,
        ),
        r#"["matrix(2, 0, 0, 2, 100, 0)","matrix(2, 0, 0, 2, 100, 0)","matrix(2, 0, 0, 2, 100, 0)"]"#,
    );
}

#[test]
fn commit_styles_resolves_keyframes_against_the_sampled_root_font() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>html { font-size: 10px }</style><div id=box></div>"#,
            r#"
            const root = document.documentElement.animate({fontSize: ['10px', '30px']}, 1000);
            root.pause();
            root.currentTime = 500;
            const effect = box.animate({marginLeft: ['1rem', '3rem']}, 1000);
            effect.pause();
            effect.currentTime = 500;
            effect.commitStyles();
            effect.cancel();
            root.cancel();
            JSON.stringify([box.style.marginLeft, getComputedStyle(box).marginLeft]);
            "#,
        ),
        r#"["40px","40px"]"#,
    );
}

#[test]
fn commit_styles_requires_a_rendered_target_that_can_have_inline_style() {
    assert_eq!(
        sample(
            r#"<!doctype html><div id=box></div><div id=parent><div id=child></div></div>"#,
            r#"
            const result = [];
            const attempt = (target, change) => {
                const a = target.animate({opacity:[.2,.6]}, 1000);
                a.pause(); a.currentTime = 500;
                change();
                let outcome = 'returned';
                try { a.commitStyles(); } catch (e) { outcome = e.name; }
                result.push([outcome,target.style.opacity]);
            };
            const element = document.getElementById('box');
            attempt(element, () => element.style.display = 'none');
            attempt(element, () => { element.style.display = ''; element.remove(); });
            attempt(child, () => child.parentNode.style.display = 'none');
            attempt(child, () => child.parentNode.style.display = 'contents');
            const foreign = document.createElementNS('https://example.test/ns', 'test');
            document.body.append(foreign);
            const a = child.animate({opacity:[.2,.6]}, 1000);
            a.effect.target = foreign;
            try { a.commitStyles(); } catch (e) { result.push([e.name,foreign.getAttribute('style')]); }
            JSON.stringify(result);
            "#,
        ),
        r#"[["InvalidStateError",""],["InvalidStateError",""],["InvalidStateError",""],["returned","0.4"],["NoModificationAllowedError",null]]"#,
    );
}

#[test]
fn commit_styles_requires_flat_tree_membership() {
    assert_eq!(
        sample(
            "<!doctype html><div id=host><span id=light>light</span></div>",
            r#"
            const shadow = host.attachShadow({mode: 'open'});
            const attempt = target => {
                const a = target.animate({opacity: [0, 1]}, 1000);
                a.pause();
                a.currentTime = 500;
                try { a.commitStyles(); } catch (error) { return error.name; }
                return target.style.opacity;
            };
            const unslotted = attempt(light);
            shadow.innerHTML = '<slot><span id=fallback>fallback</span></slot>';
            const fallback = shadow.getElementById('fallback');
            const slotted = attempt(light);
            const replacedFallback = attempt(fallback);
            light.remove();
            JSON.stringify([unslotted, slotted, replacedFallback, attempt(fallback)]);
            "#,
        ),
        r#"["InvalidStateError","0.5","InvalidStateError","0.5"]"#,
    );
}

#[test]
fn retargeted_css_animations_keep_owner_order_and_commit_the_exact_stack_prefix() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
            @keyframes light { from, to { opacity: .2 } }
            @keyframes dark { from, to { opacity: .8 } }
            #first { animation: light 10s both paused }
            #second { animation: dark 10s both paused }
            </style><div id=first></div><div id=second></div><div id=box></div><div id=other></div>"#,
            r#"
            const a = first.getAnimations()[0], b = second.getAnimations()[0];
            a.currentTime = b.currentTime = 500;
            const values = [];
            for (const [target, order] of [[box, [a,b]], [other, [b,a]]]) {
                for (const animation of order) animation.effect.target = target;
                const presented = getComputedStyle(target).opacity;
                a.commitStyles();
                values.push([presented, target.style.opacity, target.getAnimations()[0] === a]);
            }
            JSON.stringify(values);
            "#,
        ),
        r#"[["0.8","0.2",true],["0.8","0.2",true]]"#,
    );
}

#[tokio::test]
async fn completed_child_transition_does_not_restart_towards_the_same_inherited_value() {
    super::playback_contracts::assert_async_sample(
        r#"<!doctype html><style>
            #parent { font-size: 10px; transition: font-size 4s linear }
            #child { transition: font-size 1s linear }
            </style><div id=parent><span id=child>text</span></div>"#,
        r#"
        globalThis.result = null;
        (async () => {
            const parent = document.getElementById('parent');
            const child = document.getElementById('child');
            const start = getComputedStyle(child).fontSize;
            const ended = new Promise(resolve =>
                child.addEventListener('transitionend', resolve, {once: true}));
            parent.style.fontSize = '30px';
            const outer = parent.getAnimations().find(a => a.transitionProperty === 'font-size');
            const inner = child.getAnimations().find(a => a.transitionProperty === 'font-size');
            outer.pause();
            outer.currentTime = 2000;
            inner.finish();
            await ended;

            const inherited = getComputedStyle(child).fontSize;
            child.style.paddingLeft = '1px';
            const restarted = child.getAnimations().some(a => a.transitionProperty === 'font-size');

            parent.style.fontSize = '42px';
            const changed = child.getAnimations().some(a => a.transitionProperty === 'font-size');
            return [start, inherited, restarted, changed];
        })().then(value => result = JSON.stringify(value), error => result = String(error));
        "#,
        r#"["10px","20px",false,true]"#,
    )
    .await;
}

#[test]
fn registered_custom_keyframes_interpolate_substituted_variables() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --distance { syntax: "<length>"; inherits: false; initial-value: 0px; }
            </style><div id=box style="--target:40px"></div>"#,
            r#"
            const animation = box.animate({'--distance':['0px', 'var(--target)']}, {
                duration:1000, fill:'both',
            });
            animation.pause();
            const distance = () => getComputedStyle(box).getPropertyValue('--distance');
            animation.currentTime = 250;
            const first = distance();
            animation.currentTime = 750;
            const second = distance();
            box.style.setProperty('--target', '80px');
            JSON.stringify([first, second, distance()]);
            "#,
        ),
        r#"["10px","30px","60px"]"#,
    );
}

#[test]
fn registered_keyframes_resolve_substituted_keywords_and_invalid_values_before_interpolation() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --inherited { syntax: "<number>"; inherits: true; initial-value: 6; }
              @property --local { syntax: "<number>"; inherits: false; initial-value: 4; }
              body { --inherited: 12; --local: 8; }
              #box { --inherited: 90; --local: 90; --bad: 4px; }
            </style><div id=box data-value=16></div>"#,
            r#"
            const results = [];
            for (const start of [
                'var(--missing)', 'var(--bad)', 'var(--missing, initial)',
                'var(--missing, inherit)', 'var(--missing, unset)',
                'var(--missing, inherit 4)', 'var(--missing, calc(4 + 4))',
                'attr(data-value number, 40)'
            ]) {
                const animation = box.animate({
                    '--inherited': [start, '20'], '--local': [start, '20']
                }, 1000);
                animation.pause();
                animation.currentTime = 500;
                const style = getComputedStyle(box);
                results.push([style.getPropertyValue('--inherited'), style.getPropertyValue('--local')]);
                animation.cancel();
            }
            JSON.stringify(results);
            "#,
        ),
        r#"[["16","12"],["16","12"],["13","12"],["16","14"],["16","12"],["16","12"],["14","14"],["18","18"]]"#,
    );
}

#[test]
fn registered_keyframes_keep_attr_taint_when_referenced_by_an_image() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --label { syntax: "<string>"; inherits: false; initial-value: "clean.png"; }
              #box { background-image: image-set(var(--label) 1x); }
            </style><div id=box data-label="label.png"></div>"#,
            r#"
            // Only the origin changes when the animation is committed and
            // when the same string is written back as a literal.
            box.style.setProperty('--label', '"label.png"');
            const animation = box.animate({'--label': ['"clean.png"', 'attr(data-label)']}, 1000);
            animation.pause();
            const read = () => {
                const style = getComputedStyle(box);
                return [style.getPropertyValue('--label'), style.backgroundImage === 'none'];
            };
            const samples = [250, 750, 250, 750].map(time => {
                animation.currentTime = time;
                return read();
            });
            animation.commitStyles();
            animation.cancel();
            samples.push(read());
            box.style.setProperty('--label', '"label.png"');
            samples.push(read());
            box.style.setProperty('--label', '"clean.png"');
            samples.push(read());
            JSON.stringify(samples);
            "#,
        ),
        r#"[["\"clean.png\"",false],["\"label.png\"",true],["\"clean.png\"",false],["\"label.png\"",true],["\"label.png\"",true],["\"label.png\"",false],["\"clean.png\"",false]]"#,
    );
}

#[test]
fn registered_custom_keyframes_use_the_composited_value_of_an_animated_variable() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --test { syntax: "<number>"; inherits: false; initial-value: 0; }
              @property --static { syntax: "<number>"; inherits: false; initial-value: 0; }
              @property --animated { syntax: "<number>"; inherits: false; initial-value: 0; }
            </style><div id=box style="--static:100"></div>"#,
            r#"
            const values = [];
            for (const sourceFirst of [false, true]) {
                const startDependent = () => box.animate({'--test': ['var(--static)', 'var(--animated)']}, 100);
                const startSource = () => box.animate({'--animated': ['200', '300']}, 100);
                let dependent, source;
                if (sourceFirst) {
                    source = startSource();
                    dependent = startDependent();
                } else {
                    dependent = startDependent();
                    source = startSource();
                }
                dependent.pause();
                source.pause();
                for (const [dependentTime, sourceTime] of [[25, 25], [75, 25], [25, 75], [75, 75]]) {
                    dependent.currentTime = dependentTime;
                    source.currentTime = sourceTime;
                    values.push(getComputedStyle(box).getPropertyValue('--test'));
                }
                dependent.cancel();
                source.cancel();
            }
            JSON.stringify(values);
            "#,
        ),
        r#"["131.25","193.75","143.75","231.25","131.25","193.75","143.75","231.25"]"#,
    );
}

#[test]
fn registered_custom_keyframes_resolve_cascaded_aliases_against_animated_values() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --test { syntax: "<number>"; inherits: false; initial-value: 0; }
              @property --animated { syntax: "<number>"; inherits: false; initial-value: 0; }
              @property --typed-alias { syntax: "<number>"; inherits: false; initial-value: 0; }
              #box {
                  --alias: 40 !important;
                  --alias: var(--missing, var(--animated)) !important;
                  --alias: 50;
                  --typed-alias: var(--alias);
              }
            </style><div id=box></div>"#,
            r#"
            const values = [];
            for (const sourceFirst of [false, true]) {
                const runSource = () => box.animate({'--animated': ['200', '300']}, 100);
                const runDependent = () => box.animate({'--test': ['100', 'var(--typed-alias)']}, 100);
                const animations = sourceFirst ? [runSource(), runDependent()] : [runDependent(), runSource()];
                for (const animation of animations) {
                    animation.pause();
                    animation.currentTime = 25;
                }
                const style = getComputedStyle(box);
                values.push(['--animated', '--alias', '--typed-alias', '--test']
                    .map(name => style.getPropertyValue(name).trim()));
                for (const animation of animations) animation.cancel();
            }
            JSON.stringify(values);
            "#,
        ),
        r#"[["225","225","225","131.25"],["225","225","225","131.25"]]"#,
    );
}

#[test]
fn animated_variable_fallbacks_and_cycles_resolve_before_dependents() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --a { syntax: "<number>"; inherits: false; initial-value: 3; }
              @property --b { syntax: "<number>"; inherits: false; initial-value: 4; }
              @property --c { syntax: "<number>"; inherits: false; initial-value: 5; }
            </style><div id=box style="--a:10;--b:20;--present:20"></div>"#,
            r#"
            const results = [];
            for (const [aEnd, bEnd] of [
                ['var(--b,70)', 'var(--a,80)'],
                ['var(--present,var(--b))', 'var(--a)'],
                ['var(--missing,var(--b))', 'var(--a)'],
            ]) {
                const animations = [
                    box.animate({'--c': ['100', 'var(--b)']}, 100),
                    box.animate({'--a': ['100', aEnd]}, 100),
                    box.animate({'--b': ['200', bEnd]}, 100),
                ];
                for (const animation of animations) {
                    animation.pause();
                    animation.currentTime = 25;
                }
                const style = getComputedStyle(box);
                results.push(['--a', '--b', '--c'].map(name => style.getPropertyValue(name)));
                for (const animation of animations) animation.cancel();
            }
            JSON.stringify(results);
            "#,
        ),
        r#"[["3","4","76"],["80","170","117.5"],["3","4","76"]]"#,
    );
}

#[test]
fn an_animated_dependency_samples_neutral_endpoints_in_composite_order() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --source { syntax: "<number>"; inherits: false; initial-value: 0; }
              @property --dependent { syntax: "<number>"; inherits: false; initial-value: 0; }
            </style><div id=box></div>"#,
            r#"
            const animations = [
                box.animate({'--dependent': ['100', 'var(--source)']}, 100),
                box.animate({'--source': ['100', '300']}, 100),
                box.animate([{offset: 1, '--source': '450'}], 100),
            ];
            for (const animation of animations) {
                animation.pause();
                animation.currentTime = 25;
            }
            const style = getComputedStyle(box);
            JSON.stringify(['--source', '--dependent'].map(name => style.getPropertyValue(name)));
            "#,
        ),
        r#"["225","131.25"]"#,
    );
}

#[test]
fn registered_lengths_and_standard_lengths_share_the_animated_font_size() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --length { syntax: "<length>"; inherits: false; initial-value: 0px; }
              #box { font-size: 10px; }
            </style><div id=box></div>"#,
            r#"
            const result = [];
            for (const fontFirst of [false, true]) {
                const lengths = () => box.animate({width:['1em','3em'], '--length':['1em','3em']}, 1000);
                const font = () => box.animate({fontSize:['20px','40px']}, 1000);
                const animations = fontFirst ? [font(), lengths()] : [lengths(), font()];
                for (const animation of animations) {
                    animation.pause();
                    animation.currentTime = 500;
                }
                const style = getComputedStyle(box);
                result.push([style.fontSize, style.width, style.getPropertyValue('--length'),
                    box.getBoundingClientRect().width]);
                for (const animation of animations) animation.cancel();
            }
            JSON.stringify(result);
            "#,
        ),
        r#"[["30px","60px","60px",60],["30px","60px","60px",60]]"#,
    );
}

#[test]
fn animated_variables_feed_font_size_before_substituted_relative_lengths() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --size { syntax: "<length>"; inherits: false; initial-value: 10px; }
              @property --length { syntax: "<length>"; inherits: false; initial-value: 0px; }
              #box { --relative: 1em; }
            </style><div id=box></div>"#,
            r#"
            const result = [];
            for (const cascadeFont of [false, true]) {
                const relative = ['var(--relative)', 'var(--missing, 3em)'];
                const animations = [box.animate({width:relative, '--length':relative}, 1000)];
                if (cascadeFont) {
                    box.style.fontSize = 'var(--size)';
                } else {
                    animations.push(box.animate({fontSize:['var(--size)','var(--size)']}, 1000));
                }
                animations.push(box.animate({'--size':['20px','40px']}, 1000));
                for (const animation of animations) {
                    animation.pause();
                    animation.currentTime = 500;
                }
                const style = getComputedStyle(box);
                result.push([style.fontSize, style.width, style.getPropertyValue('--length')]);
                for (const animation of animations) animation.cancel();
            }
            JSON.stringify(result);
            "#,
        ),
        r#"[["30px","60px","60px"],["30px","60px","60px"]]"#,
    );
}

#[test]
fn a_complete_priority_replacement_excludes_overridden_dependencies() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --length { syntax: "<length>"; inherits: false; initial-value: 5px; }
              @property --fixed { syntax: "<length>"; inherits: false; initial-value: 30px; }
              body { font-size: 12px; }
              #box { font-size: 10px; }
            </style><div id=box></div>"#,
            r#"
            const options = {duration: 1000, fill: 'both', composite: 'replace'};
            const lower = box.animate({fontSize: ['var(--length)', 'var(--length)']}, options);
            const length = box.animate({'--length': ['1em', '1em']}, options);
            const upper = box.animate({fontSize: ['30px', '30px']}, options);
            for (const animation of [lower, length, upper]) {
                animation.pause();
                animation.currentTime = 500;
            }
            const read = () => {
                const style = getComputedStyle(box);
                return [style.fontSize, style.getPropertyValue('--length')];
            };
            const covered = [read()];
            for (const value of ['var(--fixed)', 'var(--missing, 30px)']) {
                upper.effect.setKeyframes({fontSize: [value, value]});
                covered.push(read());
            }
            upper.effect.setKeyframes({fontSize: ['var(--fixed)', 'var(--fixed)']});
            const fixed = box.animate({'--fixed': ['24px', '48px']}, options);
            fixed.pause();
            fixed.currentTime = 500;
            covered.push(read());
            fixed.cancel();
            lower.effect.setKeyframes({fontSize: ['14px', '18px']});
            upper.effect.setKeyframes([{offset: 1, fontSize: 'var(--fixed)'}]);
            covered.push(read());
            JSON.stringify(covered);
            "#,
        ),
        r#"[["30px","30px"],["30px","30px"],["30px","30px"],["36px","36px"],["23px","23px"]]"#,
    );
}

#[test]
fn animated_length_and_font_size_cycles_use_their_unset_values() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @property --length { syntax: "<length>"; inherits: false; initial-value: 5px; }
              body { font-size: 20px; }
            </style><div id=box></div>"#,
            r#"
            const results = [];
            for (const cascadeFont of [false, true]) {
                const length = box.animate({'--length':['1em','3em']}, 1000);
                const animations = [length];
                if (cascadeFont) {
                    box.style.setProperty('font-size', 'var(--length)', 'important');
                } else {
                    animations.push(box.animate({fontSize:['var(--length)','var(--length)']}, 1000));
                }
                for (const animation of animations) {
                    animation.pause();
                    animation.currentTime = 500;
                }
                const style = getComputedStyle(box);
                results.push([style.fontSize, style.getPropertyValue('--length')]);
                for (const animation of animations) animation.cancel();
            }
            JSON.stringify(results);
            "#,
        ),
        r#"[["20px","5px"],["20px","5px"]]"#,
    );
}

#[test]
fn child_transitions_compare_inherited_animations_and_parent_after_change_style() {
    assert_eq!(
        sample(
            r#"<!doctype html><style>
              @keyframes hold {from,to {font-size:20px}}
              #animated {font-size:10px;animation:hold 1s linear both paused}
              #inherited {transition:font-size 1s linear}
              #changing {font-size:10px;transition:font-size 1s linear}
              #explicit {font-size:40px;transition:font-size 1s linear}
            </style><div id=animated><div id=inherited>x</div></div>
            <div id=changing><div id=explicit>x</div></div>"#,
            r#"
            const font = element => getComputedStyle(element).fontSize;
            const holdHalfway = element => {
                const effect = element.getAnimations().find(a => a.transitionProperty === 'font-size');
                effect.pause();
                effect.currentTime = 500;
                return font(element);
            };
            const inheritedStart = font(inherited);
            inherited.style.fontSize = '40px';
            const inheritedMiddle = holdHalfway(inherited);

            font(changing);
            font(explicit);
            changing.style.fontSize = '30px';
            const parentMiddle = holdHalfway(changing);
            explicit.style.fontSize = 'inherit';
            const childMiddle = holdHalfway(explicit);
            JSON.stringify([inheritedStart, inheritedMiddle, parentMiddle, childMiddle]);
            "#,
        ),
        r#"["20px","30px","20px","35px"]"#,
    );
}

#[tokio::test]
async fn child_transition_uses_the_ancestor_animation_from_before_cancellation() {
    for observe_parent in [true, false] {
        super::playback_contracts::assert_async_sample(
            r#"<!doctype html><style>
                @keyframes hold { from,to {font-size:20px} }
                #outer { font-size:10px;animation:hold 1s linear both paused }
                #inner, #unchanged { transition:font-size 1s linear }
            </style><div id=outer><div id=inner>x</div><div id=unchanged>y</div></div>"#,
            &format!(
                r#"
                globalThis.result = null;
                (async () => {{
                    outer.getAnimations();
                    const before = getComputedStyle(inner).fontSize;
                    getComputedStyle(unchanged).fontSize;
                    const running = new Promise(resolve =>
                        inner.addEventListener('transitionrun', resolve, {{once:true}}));
                    outer.style.animation = 'none';
                    inner.style.fontSize = '40px';
                    {}
                    const transition = inner.getAnimations().find(a => a.transitionProperty === 'font-size');
                    transition.pause();
                    transition.currentTime = 500;
                    return [before, getComputedStyle(inner).fontSize, unchanged.getAnimations().length];
                }})().then(value => result = JSON.stringify(value), error => result = String(error));
                "#,
                if observe_parent { "outer.getAnimations();" } else { "await running;" },
            ),
            r#"["20px","30px",0]"#,
        )
        .await;
    }
}

#[tokio::test]
async fn child_transition_keeps_unanimated_ancestor_style_during_recascade() {
    for observe_parent in [true, false] {
        super::playback_contracts::assert_async_sample(
            r#"<!doctype html><style>
                @keyframes paint { from, to { background-color: red } }
                #outer { font-size: 10px }
                #inner {
                    width: 2em;
                    animation: paint 1s linear both paused;
                    transition: width 1s linear;
                }
            </style><div id=outer><div id=inner>x</div></div>"#,
            &format!(
                r#"
                globalThis.result = null;
                (async () => {{
                    outer.getAnimations();
                    inner.getAnimations();
                    const before = getComputedStyle(inner).width;
                    const running = new Promise(resolve =>
                        inner.addEventListener('transitionrun', resolve, {{once:true}}));
                    outer.style.fontSize = '30px';
                    {}
                    const transition = inner.getAnimations().find(a => a.transitionProperty === 'width');
                    if (transition) {{
                        transition.pause();
                        transition.currentTime = 500;
                    }}
                    return [before, !!transition, getComputedStyle(inner).width];
                }})().then(value => result = JSON.stringify(value), error => result = String(error));
                "#,
                if observe_parent { "outer.getAnimations();" } else { "await running;" },
            ),
            r#"["20px",true,"40px"]"#,
        )
        .await;
    }
}

#[tokio::test]
async fn child_transition_recascade_uses_the_previous_root_font_basis() {
    for observe in ["root.getAnimations();", "", "await running;"] {
        super::playback_contracts::assert_async_sample(
            r#"<!doctype html><style>
                html { font-size: 10px }
                @keyframes paint { from, to { background-color: red } }
                #inner {
                    width: 2rem;
                    animation: paint 1s linear both paused;
                    transition: width 1s linear;
                }
            </style><div id=inner>x</div>"#,
            &format!(
                r#"
                globalThis.result = null;
                (async () => {{
                    const root = document.documentElement;
                    root.getAnimations();
                    inner.getAnimations();
                    const width = () => getComputedStyle(inner).width;
                    const before = width();
                    const running = new Promise(resolve =>
                        inner.addEventListener('transitionrun', resolve, {{once:true}}));
                    root.style.fontSize = '30px';
                    {observe}
                    const transition = inner.getAnimations().find(a => a.transitionProperty === 'width');
                    if (transition) {{
                        transition.pause();
                        transition.currentTime = 500;
                    }}
                    const middle = width();
                    transition?.cancel();
                    return [before, !!transition, middle, width()];
                }})().then(value => result = JSON.stringify(value), error => result = String(error));
                "#,
            ),
            r#"["20px",true,"40px","60px"]"#,
        )
        .await;
    }
}

#[test]
fn sampled_root_font_supplies_cssom_layout_and_pseudo_lengths() {
    let mut vm = new_parsed_test_vm(
        "https://animation-projection.test/root-font",
        r#"<!doctype html><style>
            html { font-size: 10px; line-height: 12px }
            #box { width: 2rem; height: 2rlh; font-size: 6px; line-height: 6px }
            #box::before { content: ''; display: block; width: 3rem; height: 3rlh }
        </style><div id=box></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(
        r#"
        const animation = document.documentElement.animate({
            fontSize: ['10px', '30px'], lineHeight: ['12px', '32px']
        }, 1000);
        animation.pause();
        animation.currentTime = 500;
        const sizes = () => {
            const style = getComputedStyle(box);
            const pseudo = getComputedStyle(box, '::before');
            const rect = box.getBoundingClientRect();
            return JSON.stringify([style.width, style.height, pseudo.width, pseudo.height, rect.width, rect.height]);
        };
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("sizes()").unwrap(),
        r#"["40px","44px","60px","66px",40,44]"#,
    );
    // The pseudo's computed lengths update immediately. Used box sizes
    // still refer to the last Lazy publication.
    assert_eq!(
        vm.eval("animation.cancel(); sizes()").unwrap(),
        r#"["40px","44px","30px","36px",40,44]"#,
    );
    vm.publish_layout().unwrap();
    assert_eq!(
        vm.eval("sizes()").unwrap(),
        r#"["20px","24px","30px","36px",20,24]"#,
    );
}

#[tokio::test]
async fn child_transition_resolves_both_endpoints_against_the_sampled_root_font() {
    for observe in ["", "await running;"] {
        super::playback_contracts::assert_async_sample(
            r#"<!doctype html><style>
                @keyframes size { from, to { font-size: 20px } }
                html { font-size: 10px; animation: size 1s linear both paused }
                #inner { width: 1rem; transition: width 1s linear }
            </style><div id=inner>x</div>"#,
            &format!(
                r#"
                globalThis.result = null;
                (async () => {{
                    document.documentElement.getAnimations();
                    const width = () => getComputedStyle(inner).width;
                    const before = width();
                    const running = new Promise(resolve =>
                        inner.addEventListener('transitionrun', resolve, {{once:true}}));
                    inner.style.width = '3rem';
                    {observe}
                    const transition = inner.getAnimations().find(a => a.transitionProperty === 'width');
                    transition.pause();
                    transition.currentTime = 500;
                    const middle = width();
                    transition.cancel();
                    return [before, middle, width()];
                }})().then(value => result = JSON.stringify(value), error => result = String(error));
                "#,
            ),
            r#"["20px","40px","60px"]"#,
        )
        .await;
    }
}

#[test]
fn sampled_position_is_adjusted_from_the_authored_display() {
    assert_eq!(
        sample(
            r#"<!doctype html><span id=flow>x</span><span id=positioned style="position:absolute">y</span>"#,
            r#"
            const result = [];
            for (const [element, position] of [[flow, 'absolute'], [positioned, 'static']]) {
                const before = getComputedStyle(element).display;
                const a = element.animate({ position: [position, position] }, {duration: 1000, fill: 'both'});
                a.pause();
                a.currentTime = 500;
                const style = getComputedStyle(element);
                result.push([before, style.position, style.display]);
            }
            JSON.stringify(result);
            "#,
        ),
        r#"[["inline","absolute","block"],["block","static","inline"]]"#,
    );
}

#[test]
fn sampled_color_scheme_resolves_color_endpoints_before_interpolation() {
    assert_eq!(
        sample(
            "<!doctype html><div id=box style='color-scheme:light'></div>",
            r#"
            const a = box.animate({
                colorScheme: ['dark', 'dark'],
                backgroundColor: ['light-dark(red, blue)', 'light-dark(red, blue)'],
            }, {duration: 1000, fill: 'both'});
            a.pause();
            a.currentTime = 500;
            const style = getComputedStyle(box);
            JSON.stringify([style.colorScheme, style.backgroundColor]);
            "#,
        ),
        r#"["dark","rgb(0, 0, 255)"]"#,
    );
}

#[test]
fn property_order_true() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box style="font-size:10px;width:2em;height:10px"></div>"###,
            r###"JSON.stringify((()=>{const a=box.animate({width:['1em','3em'],fontSize:['10px','30px']},{duration:1000,fill:'both'});a.pause();a.currentTime=500;return [getComputedStyle(box).fontSize,getComputedStyle(box).width,box.getBoundingClientRect().width]})())"###
        ),
        r###"["20px","40px",40]"###
    );
}

#[test]
fn effect_order_true() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box style="font-size:10px;width:2em;height:10px"></div>"###,
            r###"JSON.stringify((()=>{const a=box.animate({width:['1em','3em']},{duration:1000,fill:'both'}),b=box.animate({fontSize:['10px','30px']},{duration:1000,fill:'both'});for(const effect of [a,b]){effect.pause();effect.currentTime=500}return [getComputedStyle(box).fontSize,getComputedStyle(box).width]})())"###
        ),
        r###"["20px","40px"]"###
    );
}

#[test]
fn css_order_true() {
    assert_eq!(
        sample(
            r###"<!doctype html><style>@keyframes width{from{width:1em}to{width:3em}}@keyframes font{from{font-size:10px}to{font-size:30px}}#box{animation:width,font;animation-duration:1s;animation-fill-mode:both;animation-timing-function:linear;animation-play-state:paused}</style><div id=box style="font-size:10px;width:2em;height:10px"></div>"###,
            r###"JSON.stringify((()=>{for(const a of box.getAnimations())a.currentTime=500;return [getComputedStyle(box).fontSize,getComputedStyle(box).width]})())"###
        ),
        r###"["20px","40px"]"###
    );
}

#[test]
fn property_order_false() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box style="font-size:10px;width:2em;height:10px"></div>"###,
            r###"JSON.stringify((()=>{const a=box.animate({fontSize:['10px','30px'],width:['1em','3em']},{duration:1000,fill:'both'});a.pause();a.currentTime=500;return [getComputedStyle(box).fontSize,getComputedStyle(box).width,box.getBoundingClientRect().width]})())"###
        ),
        r###"["20px","40px",40]"###
    );
}

#[test]
fn effect_order_false() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box style="font-size:10px;width:2em;height:10px"></div>"###,
            r###"JSON.stringify((()=>{const a=box.animate({fontSize:['10px','30px']},{duration:1000,fill:'both'}),b=box.animate({width:['1em','3em']},{duration:1000,fill:'both'});for(const effect of [a,b]){effect.pause();effect.currentTime=500}return [getComputedStyle(box).fontSize,getComputedStyle(box).width]})())"###
        ),
        r###"["20px","40px"]"###
    );
}

#[test]
fn css_order_false() {
    assert_eq!(
        sample(
            r###"<!doctype html><style>@keyframes width{from{width:1em}to{width:3em}}@keyframes font{from{font-size:10px}to{font-size:30px}}#box{animation:font,width;animation-duration:1s;animation-fill-mode:both;animation-timing-function:linear;animation-play-state:paused}</style><div id=box style="font-size:10px;width:2em;height:10px"></div>"###,
            r###"JSON.stringify((()=>{for(const a of box.getAnimations())a.currentTime=500;return [getComputedStyle(box).fontSize,getComputedStyle(box).width]})())"###
        ),
        r###"["20px","40px"]"###
    );
}

#[test]
fn commit_full_context_false() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box style="font-size:10px;width:2em;height:10px"></div>"###,
            r###"JSON.stringify((()=>{const a=box.animate({fontSize:['10px','30px'],width:['1em','3em']},{duration:1000,fill:'both'});a.pause();a.currentTime=500;const before=getComputedStyle(box).width;a.commitStyles();const inline=[box.style.fontSize,box.style.width];a.cancel();return [before,inline,getComputedStyle(box).width]})())"###
        ),
        r###"["40px",["20px","40px"],"40px"]"###
    );
}

#[test]
fn commit_full_context_true() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box style="font-size:10px;width:2em;height:10px"></div>"###,
            r###"JSON.stringify((()=>{const a=box.animate({fontSize:['10px','30px'],width:['1em','3em']},{duration:1000,fill:'both'});a.pause();a.currentTime=500;const b=box.animate({fontSize:['100px','100px'],width:['700px','700px']},{duration:1000,fill:'both'});b.pause();b.currentTime=500;const before=getComputedStyle(box).width;a.commitStyles();const inline=[box.style.fontSize,box.style.width];a.cancel();b.cancel();return [before,inline,getComputedStyle(box).width]})())"###
        ),
        r###"["700px",["20px","40px"],"40px"]"###
    );
}

#[test]
fn sampled_axis_shorthand_background() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box style="background-position:0px 0px;transition:background-position 1s linear"></div>"###,
            r###"JSON.stringify((()=>{getComputedStyle(box).getPropertyValue('background-position');box.style.setProperty('background-position','100px 200px');for(const a of box.getAnimations()){a.pause();a.currentTime=500}const cs=getComputedStyle(box);return ['-position','-position-x','-position-y'].map(p=>cs.getPropertyValue('background'+p))})())"###
        ),
        r###"["50px 100px","50px","100px"]"###
    );
}

#[test]
fn sampled_axis_shorthand_mask() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box style="mask-position:0px 0px;transition:mask-position 1s linear"></div>"###,
            r###"JSON.stringify((()=>{getComputedStyle(box).getPropertyValue('mask-position');box.style.setProperty('mask-position','100px 200px');for(const a of box.getAnimations()){a.pause();a.currentTime=500}const cs=getComputedStyle(box);return ['-position'].map(p=>cs.getPropertyValue('mask'+p))})())"###
        ),
        r###"["50px 100px"]"###
    );
}

#[test]
fn css_animation_covered_value_does_not_create_a_transition() {
    assert_eq!(
        sample(
            r###"<!doctype html><style>@keyframes hold{from{opacity:1}to{opacity:1}}#box{opacity:1;animation:hold 10s linear both paused;transition:opacity 1s linear}</style><div id=box></div>"###,
            r###"JSON.stringify((()=>{const first=getComputedStyle(box).opacity;box.style.opacity='0';getComputedStyle(box).opacity;for(const a of box.getAnimations())if(a instanceof CSSTransition){a.pause();a.currentTime=500}return [first,getComputedStyle(box).opacity,box.getAnimations().filter(a=>a instanceof CSSTransition).length]})())"###
        ),
        r###"["1","1",0]"###
    );
}

#[tokio::test]
async fn clear_start_keeps_completed_time() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-projection.test/clear_start_keeps_completed_time",
        r###"<!doctype html><div id=box></div>"###,
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r###"globalThis.result='pending';(async()=>{const a=box.animate({opacity:[0,1]},1000);a.finish();await box.animate([],{duration:100}).finished;const first=a.currentTime;a.startTime=null;return [first,a.currentTime,a.startTime,a.playState]})().then(value=>result=JSON.stringify(value));"###).unwrap();
    wait_for_css_events(&mut vm, &loader, "(result!=='pending').toString()", "true").await;
    assert_eq!(
        vm.eval("result").unwrap(),
        r###"[1000,1000,null,"paused"]"###
    );
}

#[test]
fn clear_start_keeps_unresolved_time() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box></div>"###,
            r###"JSON.stringify((()=>{const a=new Animation(new KeyframeEffect(box,{opacity:[0,1]},1000),null);a.startTime=0;const first=a.currentTime;a.startTime=null;return [first,a.currentTime,a.startTime,a.playState]})())"###
        ),
        r###"[null,null,null,"idle"]"###
    );
}

#[tokio::test]
async fn detach_explicit_finished_hold_false() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-projection.test/detach_explicit_finished_hold_false",
        r###"<!doctype html><div id=box></div>"###,
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r###"globalThis.result='pending';(async()=>{const a=box.animate({opacity:[0,1]},{duration:1000,fill:'both'});await a.ready;a.currentTime=2000;const first=[a.currentTime,a.playState];a.timeline=null;const second=[a.currentTime,a.playState];a.timeline=document.timeline;return [first,second,[a.currentTime,a.playState]]})().then(value=>result=JSON.stringify(value));"###).unwrap();
    wait_for_css_events(&mut vm, &loader, "(result!=='pending').toString()", "true").await;
    assert_eq!(
        vm.eval("result").unwrap(),
        r###"[[2000,"finished"],[null,"running"],[1000,"finished"]]"###
    );
}

#[tokio::test]
async fn detach_explicit_finished_hold_true() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-projection.test/detach_explicit_finished_hold_true",
        r###"<!doctype html><div id=box></div>"###,
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r###"globalThis.result='pending';(async()=>{const a=box.animate({opacity:[0,1]},{duration:1000,fill:'both'});await a.ready;a.pause();await a.ready;a.currentTime=2000;const first=[a.currentTime,a.playState];a.timeline=null;const second=[a.currentTime,a.playState];a.timeline=document.timeline;return [first,second,[a.currentTime,a.playState]]})().then(value=>result=JSON.stringify(value));"###).unwrap();
    wait_for_css_events(&mut vm, &loader, "(result!=='pending').toString()", "true").await;
    assert_eq!(
        vm.eval("result").unwrap(),
        r###"[[2000,"paused"],[2000,"paused"],[2000,"paused"]]"###
    );
}

#[tokio::test]
async fn transient_seek_does_not_publish_css_phases() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-projection.test/transient_seek_does_not_publish_css_phases",
        r###"<!doctype html><style>@keyframes fade{from{opacity:0}to{opacity:1}}#box{animation:fade 1s linear both paused}</style><div id=box></div>"###,
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r###"globalThis.result='pending';(async()=>{const a=box.getAnimations()[0];a.currentTime=500;await box.animate([],{duration:20}).finished;const events=[];box.onanimationstart=e=>events.push([e.type,e.elapsedTime]);box.onanimationend=e=>events.push([e.type,e.elapsedTime]);a.currentTime=1000;a.currentTime=500;await box.animate([],{duration:20}).finished;return events})().then(value=>result=JSON.stringify(value));"###).unwrap();
    wait_for_css_events(&mut vm, &loader, "(result!=='pending').toString()", "true").await;
    assert_eq!(vm.eval("result").unwrap(), r###"[]"###);
}

#[test]
fn detached_document_timeline_is_inactive() {
    assert_eq!(
        sample(
            r###"<!doctype html><div id=box></div>"###,
            r###"JSON.stringify((()=>{const d=document.implementation.createHTMLDocument('detached');return [d.timeline.currentTime,document.timeline.currentTime!==null]})())"###
        ),
        r###"[null,true]"###
    );
}

#[tokio::test]
async fn iframe_timeline_uses_document_origin() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-projection.test/iframe_timeline_uses_document_origin",
        r###"<!doctype html><div id=box></div>"###,
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r###"globalThis.result='pending';(async()=>{await box.animate([],{duration:80}).finished;const frame=document.createElement('iframe');const loaded=new Promise(r=>frame.onload=r);frame.srcdoc='<!doctype html><body></body>';document.body.append(frame);await loaded;const parent=document.timeline.currentTime,child=frame.contentDocument.timeline.currentTime;return [typeof child==='number',parent-child>40]})().then(value=>result=JSON.stringify(value));"###).unwrap();
    wait_for_css_events(&mut vm, &loader, "(result!=='pending').toString()", "true").await;
    assert_eq!(vm.eval("result").unwrap(), r###"[true,true]"###);
}

#[test]
fn removed_iframe_timeline_becomes_inactive() {
    assert_eq!(
        sample(
            r###"<!doctype html><iframe id=frame></iframe>"###,
            r###"JSON.stringify((()=>{const t=frame.contentDocument.timeline;const first=t.currentTime!==null;frame.remove();return [first,t.currentTime]})())"###
        ),
        r###"[true,null]"###
    );
}

#[tokio::test]
async fn clipped_css_phase_elapsed_false() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-projection.test/clipped_css_phase_elapsed_false",
        r###"<!doctype html><style>@keyframes fade{from{opacity:0}to{opacity:1}}#box{animation:fade 1s linear both paused}</style><div id=box></div>"###,
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r###"globalThis.result='pending';(async()=>{const a=box.getAnimations()[0];a.effect.updateTiming({endDelay:-500});a.currentTime=100;await box.animate([],{duration:20}).finished;const events=[];box.onanimationstart=e=>events.push([e.type,e.elapsedTime]);box.onanimationend=e=>events.push([e.type,e.elapsedTime]);a.currentTime=500;await box.animate([],{duration:20}).finished;return events})().then(value=>result=JSON.stringify(value));"###).unwrap();
    wait_for_css_events(&mut vm, &loader, "(result!=='pending').toString()", "true").await;
    assert_eq!(vm.eval("result").unwrap(), r###"[["animationend",0.5]]"###);
}

#[tokio::test]
async fn clipped_css_phase_elapsed_true() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-projection.test/clipped_css_phase_elapsed_true",
        r###"<!doctype html><style>@keyframes fade{from{opacity:0}to{opacity:1}}#box{animation:fade 1s linear both paused}</style><div id=box></div>"###,
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(r###"globalThis.result='pending';(async()=>{const a=box.getAnimations()[0];a.effect.updateTiming({endDelay:-500});a.currentTime=500;await box.animate([],{duration:20}).finished;const events=[];box.onanimationstart=e=>events.push([e.type,e.elapsedTime]);box.onanimationend=e=>events.push([e.type,e.elapsedTime]);a.currentTime=250;await box.animate([],{duration:20}).finished;return events})().then(value=>result=JSON.stringify(value));"###).unwrap();
    wait_for_css_events(&mut vm, &loader, "(result!=='pending').toString()", "true").await;
    assert_eq!(
        vm.eval("result").unwrap(),
        r###"[["animationstart",0.5]]"###
    );
}
