use super::*;

#[test]
fn cssom_only_reconciles_matching_styles_and_samples_affected_paths() {
    let mut vm = new_parsed_test_vm(
        "https://css-lifecycle.test/observations",
        &format!(
            r#"<!doctype html><style>
          @keyframes fade {{ from,to {{ opacity: .25 }} }}
          button {{ transition: color 60s }}
          .active {{ animation: fade 10s both paused }}
        </style><button id=target></button>{}"#,
            "<div></div>".repeat(128)
        ),
    );
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let work = || {
        let host = host.borrow();
        let state = host.animation_service();
        (
            state.css_style_changes.replace(0),
            state.sampled_styles.replace(0),
        )
    };
    work();
    vm.eval("getComputedStyle(target).color").unwrap();
    assert_eq!(work(), (1, 0), "idle transition needs no sample");
    let read_siblings = "Array.from(document.querySelectorAll('div')).filter(el => getComputedStyle(el).opacity === '1').length";
    assert_eq!(vm.eval(read_siblings).unwrap(), "128");
    assert_eq!(work(), (0, 0));

    assert_eq!(
        vm.eval("target.className = 'active'; getComputedStyle(target).opacity")
            .unwrap(),
        "0.25"
    );
    let (changes, samples) = work();
    assert_eq!(changes, 1);
    assert!(samples > 0);
    assert_eq!(vm.eval(read_siblings).unwrap(), "128");
    assert_eq!(
        work(),
        (0, 0),
        "a sibling effect must not project this path"
    );
}

#[test]
fn cssom_updates_inherited_values_after_sheet_edits_and_shadow_adoption() {
    let mut vm = new_parsed_test_vm(
        "https://css-lifecycle.test/style-edits",
        r#"<!doctype html><style>
          @keyframes grow { from,to { font-size: 30px } }
          main { font-size: 10px }
        </style><main id=target><div id=child></div></main>"#,
    );
    let result = vm
        .eval(
            r#"
        const sheet = document.styleSheets[0];
        const live = getComputedStyle(child);
        const sizes = [live.fontSize];
        sheet.insertRule('main {animation: grow 10s both paused}', 2);
        sizes.push(live.fontSize);
        const [effect] = target.getAnimations();
        sheet.deleteRule(2);
        sizes.push(live.fontSize, effect.playState);
        JSON.stringify(sizes)
    "#,
        )
        .unwrap();
    assert_eq!(result, r#"["10px","30px","10px","idle"]"#);

    let result = vm.eval(r#"
        const root = target.attachShadow({mode:'open'});
        root.innerHTML = '<section><slot></slot></section>';
        const adopted = new CSSStyleSheet();
        adopted.replaceSync('@keyframes grow {from,to {font-size:40px}} section {animation:grow 10s both paused}');
        root.adoptedStyleSheets = [adopted];
        const size = live.fontSize;
        root.adoptedStyleSheets = [];
        JSON.stringify([size, live.fontSize])
    "#).unwrap();
    assert_eq!(result, r#"["40px","10px"]"#);
}

#[test]
fn newly_matching_transition_starts_at_the_last_observed_static_value() {
    let mut vm = new_parsed_test_vm(
        "https://css-lifecycle.test/transition-baseline",
        "<!doctype html><style>div { opacity:0 } .go {opacity:1;transition:opacity 1s linear}</style><div id=box></div>",
    );
    let result = vm
        .eval(
            r#"
        const style = getComputedStyle(box);
        const values = [style.opacity];
        box.style.opacity = '.4';
        values.push(style.opacity);
        box.style.opacity = '';
        box.className = 'go';
        const [effect] = box.getAnimations();
        effect.pause();
        effect.currentTime = 500;
        values.push(style.opacity);
        JSON.stringify(values)
    "#,
        )
        .unwrap();
    assert_eq!(result, r#"["0","0.4","0.7"]"#);
}

#[tokio::test]
async fn observed_style_seeds_transition_without_listener_or_lifecycle_prescan() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://css-lifecycle.test/first-observation",
        r#"<html><head><style>
          #box { opacity: 0; }
          #box.active { opacity: 1; transition: opacity 0.04s; }
        </style></head><body><div id="box"></div></body></html>"#,
        &loader,
    );
    assert_eq!(
        vm.eval(
            r#"
          globalThis.events = [];
          globalThis.box = document.getElementById('box');
          box.ontransitionrun = e => events.push(e.type);
          box.ontransitionstart = e => events.push(e.type);
          box.ontransitionend = e => events.push(e.type);
          globalThis.observed = getComputedStyle(box);
          observed.opacity;
        "#
        )
        .unwrap(),
        "0"
    );
    // No rendering turn, class mutation, or addEventListener seeded a baseline.
    // A live read reconciles the new style against that old baseline.
    // The resulting running effect is sampled, rather than exposing the target immediately.
    let initial: f64 = vm
        .eval("box.className = 'active'; observed.opacity")
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        (0.0..=1.0).contains(&initial),
        "the same before-style now starts a sampled transition: {initial}"
    );
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("events.slice(0, 2).join('|')").unwrap(),
        "transitionrun|transitionstart"
    );
    wait_for_css_events(&mut vm, &loader, "events.length.toString()", "3").await;
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "transitionrun|transitionstart|transitionend"
    );
}
