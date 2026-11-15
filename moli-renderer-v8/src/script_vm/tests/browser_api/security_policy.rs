use super::*;

mod embedded_content;
mod iframe_navigation;
mod inline_tasks;
mod parser_positions;

#[test]
fn document_open_keeps_policy_and_processes_meta_in_the_new_stream() {
    for owner in ["window", "frame.contentWindow", "popup"] {
        let mut vm = new_storage_test_vm("https://document-open-policy.test/");
        vm.document_runtime
            .dom_host_mut()
            .reset_html_document_shell();
        assert_eq!(
            vm.eval(&format!(
                r#"(() => {{
                    const frame = document.createElement('iframe');
                    document.body.appendChild(frame);
                    const popup = open();
                    const owner = {owner};
                    const doc = owner.document;
                    const RealmEvalError = owner.eval('EvalError');
                    const meta = doc.createElement('meta');
                    meta.setAttribute('http-equiv', 'Content-Security-Policy');
                    meta.setAttribute('content', "script-src 'self' 'unsafe-inline' 'unsafe-eval'");
                    doc.head.appendChild(meta);
                    const evaluate = () => {{
                        try {{ return owner.eval('40 + 2'); }}
                        catch (error) {{ return error.name + ':' + (error instanceof RealmEvalError); }}
                    }};
                    const before = evaluate();
                    doc.open(); doc.close();
                    const after = evaluate();
                    meta.setAttribute('content', "script-src 'self' 'unsafe-inline'");
                    doc.head.appendChild(meta);
                    const tightened = evaluate();
                    doc.open(); doc.close();
                    const retained = evaluate();
                    const sameDocument = doc === owner.document;
                    popup.close(); frame.remove();
                    return JSON.stringify([before, after, tightened, retained, sameDocument]);
                }})()"#
            ))
            .unwrap(),
            r#"[42,42,"EvalError:true","EvalError:true",true]"#,
            "{owner}: document.open must retain installed CSP while processing reinserted meta in the new stream",
        );
    }
}

#[tokio::test]
async fn document_open_keeps_policy_for_lightweight_popup_javascript_execution() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://document-open-popup-policy.test/",
        &loader,
    );
    vm.eval(
        r#"globalThis.__popupOpenCspResult = 'pending';
        (async () => {
            const popup = open();
            const doc = popup.document;
            const meta = doc.createElement('meta');
            meta.httpEquiv = 'Content-Security-Policy';
            meta.content = "script-src 'self' 'unsafe-inline' 'unsafe-eval'";
            doc.head.appendChild(meta);
            const evaluate = () => new Promise(resolve => {
                window.addEventListener('message', event => {
                    if (event.source === popup) resolve(event.data);
                }, {once: true});
                popup.location.href = `javascript:
                    try { opener.postMessage(eval('40 + 2'), '*'); }
                    catch (error) {
                        opener.postMessage(error.name + ':' + (error instanceof EvalError), '*');
                    }
                    void 0;
                `;
            });
            try {
                const before = await evaluate();
                // main's lightweight popup stream retains its head. Remove the
                // meta explicitly to isolate installed-policy lifetime from
                // the separate full popup input-stream replacement work.
                meta.remove();
                doc.open(); doc.close();
                const after = await evaluate();
                meta.content = "script-src 'self' 'unsafe-inline'";
                doc.head.appendChild(meta);
                const tightened = await evaluate();
                meta.remove();
                doc.open(); doc.close();
                const retained = await evaluate();
                return [before, after, tightened, retained, doc === popup.document];
            } finally { popup.close(); }
        })().then(
            value => __popupOpenCspResult = JSON.stringify(value),
            error => __popupOpenCspResult = String(error)
        );"#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__popupOpenCspResult !== 'pending')",
        "true",
        "popup document.open CSP retention through native Javascript URL tasks",
    )
    .await;
    assert_eq!(
        vm.eval("__popupOpenCspResult").unwrap(),
        r#"[42,42,"EvalError:true","EvalError:true",true]"#,
    );
}

#[test]
fn fetch_csp_violations_preserve_each_call_location_and_report_identity() {
    for enforce in [false, true] {
        let mut vm =
            new_storage_page_task_executor_test_vm("https://fetch-source-location.test/page.html");
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::CspReport,
            ),
        );
        let policies = ["connect-src 'none'; report-uri /report".to_owned()];
        if enforce {
            vm.set_response_content_security_policies(&policies);
        } else {
            vm.set_response_content_security_report_only_policies(&policies);
        }
        vm.eval(
            r#"
globalThis.fetchCspLocations = [];
document.addEventListener('securitypolicyviolation', e => {
  fetchCspLocations.push([e.sourceFile, e.lineNumber, e.columnNumber]);
});
for (let i = 0; i < 5; i++) { fetch('data:text/plain,blocked').catch(() => {}); }
fetch('data:text/plain,blocked').catch(() => {});
//# sourceURL=https://fetch-source-location.test/caller.js?secret#fragment
"#,
        )
        .expect("fetch call locations should be captured synchronously");
        assert_eq!(
            vm._context_host
                .borrow()
                .pending_window_csp_report_execution_contexts_for_test()
                .len(),
            2,
            "different call locations must produce distinct reports, enforce={enforce}"
        );
        let locations: Vec<(String, i32, i32)> = serde_json::from_str(
            &vm.eval_after_selected_page_tasks("JSON.stringify(fetchCspLocations)")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(locations.len(), 6);
        assert!(locations.iter().all(|(url, line, column)| url
            == "https://fetch-source-location.test/caller.js"
            && *line > 0
            && *column > 0));
        assert!(
            locations[..5]
                .iter()
                .all(|location| location == &locations[0])
        );
        assert_ne!(locations[0].1, locations[5].1);
    }
}

#[test]
fn fetch_csp_queues_owner_events_after_rejection_in_enforcement_order() {
    for owner in ["window", "frame.contentWindow", "popup"] {
        for report_only in [false, true] {
            let mut vm = new_storage_page_task_executor_test_vm("https://fetch-csp-tasks.test/");
            vm.set_response_content_security_policies(&["connect-src 'none'".to_owned()]);
            if report_only {
                vm.set_response_content_security_report_only_policies(&[
                    "connect-src 'none'".to_owned()
                ]);
            }
            let immediate = vm
                .eval(&format!(
                    r#"
const frame = document.createElement('iframe'); document.body.appendChild(frame);
const popup = open(); const owner = {owner};
const events = []; const topEvents = [];
let duringCall = true; let rejection = null;
if (owner !== window) {{
  document.addEventListener('securitypolicyviolation', event => topEvents.push(event.type));
}}
owner.document.addEventListener('securitypolicyviolation', event => {{
  events.push({{
    disposition: event.disposition,
    directive: event.effectiveDirective,
    blockedURI: event.blockedURI,
    owner: event.target === owner.document,
    native: event instanceof owner.SecurityPolicyViolationEvent,
    trusted: event.isTrusted,
    duringCall,
  }});
}});
owner.fetch('data:text/plain,blocked').then(
  () => {{ rejection = 'unexpected fulfillment'; }},
  error => {{ rejection = {{
    name: error.name,
    native: error instanceof owner.TypeError,
    events: events.length,
  }}; }}
);
duringCall = false;
events.length;
"#,
                ))
                .unwrap();
            assert_eq!(immediate, "0", "{owner}, report_only={report_only}");
            let observed: serde_json::Value = serde_json::from_str(
                &vm.eval_after_selected_page_tasks(
                    "JSON.stringify({rejection, events, topEvents})",
                )
                .unwrap(),
            )
            .unwrap();
            let event = |disposition| {
                serde_json::json!({
                    "disposition": disposition,
                    "directive": "connect-src",
                    "blockedURI": "data",
                    "owner": true,
                    "native": true,
                    "trusted": true,
                    "duringCall": false,
                })
            };
            let mut events = vec![event("enforce")];
            if report_only {
                events.push(event("report"));
            }
            assert_eq!(
                observed,
                serde_json::json!({
                    "rejection": {"name": "TypeError", "native": true, "events": 0},
                    "events": events,
                    "topEvents": [],
                }),
                "{owner}, report_only={report_only}",
            );
            vm.eval("popup.close(); frame.remove()").unwrap();
        }
    }
}

#[test]
fn retired_fetch_csp_tasks_cannot_dispatch_after_window_discard() {
    for (owner, discard) in [
        ("frame.contentWindow", "frame.remove()"),
        ("popup", "popup.close()"),
    ] {
        let mut vm = new_storage_page_task_executor_test_vm("https://fetch-csp-retirement.test/");
        vm.eval(&format!(
            r#"
const frame = document.createElement('iframe'); document.body.appendChild(frame);
const popup = open(); const owner = {owner}; const events = [];
const meta = owner.document.createElement('meta');
meta.httpEquiv = 'Content-Security-Policy'; meta.content = "connect-src 'none'";
owner.document.head.appendChild(meta);
owner.document.addEventListener('securitypolicyviolation', event => events.push('old'));
owner.fetch('data:text/plain,blocked').catch(() => {{}});
{discard};
const replacement = document.createElement('iframe'); document.body.appendChild(replacement);
replacement.contentDocument.addEventListener('securitypolicyviolation', event => events.push('new'));
document.addEventListener('securitypolicyviolation', event => events.push('top'));
"#,
        ))
        .unwrap();
        assert_eq!(
            vm.eval_after_selected_page_tasks("JSON.stringify(events)")
                .unwrap(),
            "[]",
            "{owner}",
        );
        vm.eval("popup.close(); frame.remove()").unwrap();
    }
}

#[tokio::test]
async fn inline_script_reports_every_policy_and_only_enforced_policies_block() {
    let policies = [
        "script-src 'nonce-allowed' 'report-sample'".to_owned(),
        "script-src 'nonce-allowed'".to_owned(),
    ];
    for enforce in [false, true] {
        let mut vm =
            new_empty_page_task_executor_test_vm("https://multiple-inline-csp.test/page.html");
        if enforce {
            vm.set_response_content_security_policies(&policies);
        }
        vm.set_response_content_security_report_only_policies(&policies);
        vm.eval(
            r#"
globalThis.multipleCspEvents = [];
document.addEventListener('securitypolicyviolation', event => {
  multipleCspEvents.push({
    policy: event.originalPolicy,
    disposition: event.disposition,
    directive: event.effectiveDirective,
    blockedURI: event.blockedURI,
    sample: event.sample,
    target: event.target.id,
  });
});
const root = document.documentElement || document.appendChild(document.createElement('html'));
const blocked = document.createElement('script');
blocked.id = 'reported';
blocked.text = 'globalThis.untrustedRan = true';
root.appendChild(blocked);
const allowed = document.createElement('script');
allowed.nonce = 'allowed';
allowed.text = 'globalThis.trustedRan = true';
root.appendChild(allowed);
"#,
        )
        .expect("inline script probe");
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await;
        assert_eq!(
            vm.eval("globalThis.untrustedRan === true").unwrap(),
            (!enforce).to_string(),
        );
        assert_eq!(vm.eval("globalThis.trustedRan === true").unwrap(), "true");
        let events: serde_json::Value =
            serde_json::from_str(&vm.eval("JSON.stringify(multipleCspEvents)").unwrap()).unwrap();
        let mut expected = Vec::new();
        for disposition in if enforce {
            vec!["report", "enforce"]
        } else {
            vec!["report"]
        } {
            for (index, policy) in policies.iter().enumerate() {
                expected.push(serde_json::json!({
                    "policy": policy,
                    "disposition": disposition,
                    "directive": "script-src-elem",
                    "blockedURI": "inline",
                    "sample": if index == 0 { "globalThis.untrustedRan = true" } else { "" },
                    "target": "reported",
                }));
            }
        }
        assert_eq!(events, serde_json::json!(expected));
    }
}

#[tokio::test]
async fn inline_handlers_and_javascript_urls_report_each_policy() {
    let policies = [
        "script-src 'unsafe-inline'".to_owned(),
        "script-src 'nonce-allowed' 'report-sample'".to_owned(),
        "script-src 'none'".to_owned(),
    ];
    for enforce in [false, true] {
        let mut vm = new_empty_page_task_executor_test_vm(
            "https://multiple-inline-source-csp.test/page.html",
        );
        if enforce {
            vm.set_response_content_security_policies(&policies);
        }
        vm.set_response_content_security_report_only_policies(&policies);
        vm.eval(
            r#"
globalThis.inlineSourceViolations = [];
document.addEventListener('securitypolicyviolation', event => {
  inlineSourceViolations.push([
    event.originalPolicy, event.disposition, event.effectiveDirective, event.blockedURI,
  ]);
});
const root = document.body || document.documentElement ||
    document.appendChild(document.createElement('html'));
const button = document.createElement('button');
button.setAttribute('onclick', 'globalThis.inlineHandlerRan = true');
root.appendChild(button);
button.click();
location.assign('javascript:void 0');
"#,
        )
        .unwrap();

        assert_eq!(
            vm.eval("globalThis.inlineHandlerRan === true").unwrap(),
            (!enforce).to_string(),
        );
        assert_eq!(
            vm.take_pending_location_navigation_with_seed().is_some(),
            !enforce,
            "only enforcing policies can prevent javascript URL navigation admission",
        );

        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await;
        let events: Vec<serde_json::Value> =
            serde_json::from_str(&vm.eval("JSON.stringify(inlineSourceViolations)").unwrap())
                .unwrap();
        let dispositions: &[&str] = if enforce {
            &["report", "enforce"]
        } else {
            &["report"]
        };
        let mut expected = Vec::new();
        for directive in ["script-src-attr", "script-src-elem"] {
            for disposition in dispositions {
                for policy in &policies[1..] {
                    expected.push(serde_json::json!([
                        policy,
                        disposition,
                        directive,
                        "inline"
                    ]));
                }
            }
        }
        assert_eq!(events, expected);
    }
}

#[test]
fn module_fetch_csp_uses_captured_parser_metadata_and_nonce() {
    let mut vm = new_storage_test_vm("https://module-csp-provenance.test/page.html");
    vm.set_response_content_security_policies(&[
        "script-src 'nonce-allowed' 'strict-dynamic'".to_owned()
    ]);
    let key = crate::module_runtime::ModuleMapKey::java_script(
        Url::parse("blob:https://module-csp-provenance.test/child").unwrap(),
    );

    let dynamic_metadata = crate::module_runtime::ModuleFetchMetadata::default();
    assert!(
        vm.document_runtime
            .module_fetch_csp_context(key.url(), key.kind(), &dynamic_metadata)
            .check_initial_request(key.url())
            .is_ok(),
        "strict-dynamic must allow a non-parser-inserted module request"
    );

    let parser_metadata =
        crate::module_runtime::ModuleFetchMetadata::from_top_level_script_fetch_metadata(
            &crate::planning::ScriptFetchMetadata {
                parser_inserted: true,
                ..crate::planning::ScriptFetchMetadata::default()
            },
        );
    assert!(
        vm.document_runtime
            .module_fetch_csp_context(key.url(), key.kind(), &parser_metadata)
            .check_initial_request(key.url())
            .is_err(),
        "the same URL must remain blocked when parser metadata says parser-inserted"
    );

    let trusted_parser_metadata =
        crate::module_runtime::ModuleFetchMetadata::from_top_level_script_fetch_metadata(
            &crate::planning::ScriptFetchMetadata {
                nonce: Some("allowed".to_owned()),
                parser_inserted: true,
                ..crate::planning::ScriptFetchMetadata::default()
            },
        );
    assert!(
        vm.document_runtime
            .module_fetch_csp_context(key.url(), key.kind(), &trusted_parser_metadata)
            .check_initial_request(key.url())
            .is_ok(),
        "a matching inherited nonce must authorize a parser-inserted module descendant"
    );
}

#[tokio::test]
async fn dynamic_inline_script_csp_blocks_untrusted_source_and_accepts_matching_nonce() {
    let mut vm = new_empty_page_task_executor_test_vm("https://inline-script-csp.test/page.html");
    vm.set_response_content_security_policies(&["script-src 'nonce-allowed'".to_owned()]);

    let result = vm
        .eval(
            r#"
(() => {
  const violations = [];
  const root = document.documentElement || document.appendChild(document.createElement("html"));
  document.addEventListener("securitypolicyviolation", event => {
    violations.push({
      blockedURI: event.blockedURI,
      effectiveDirective: event.effectiveDirective,
      disposition: event.disposition,
    });
  });
  globalThis.__dynamicInlineCspViolations = violations;

  const blocked = document.createElement("script");
  blocked.text = "globalThis.__blockedInlineScriptRan = true";
  root.appendChild(blocked);

  const allowed = document.createElement("script");
  allowed.setAttribute("nonce", "allowed");
  allowed.text = "globalThis.__allowedInlineScriptRan = true";
  root.appendChild(allowed);

  globalThis.__dynamicInlineCspResult = {
    blockedRan: globalThis.__blockedInlineScriptRan === true,
    allowedRan: globalThis.__allowedInlineScriptRan === true,
    violations,
  };
  return "queued";
})()
"#,
        )
        .expect("dynamic inline-script CSP probe should evaluate");

    assert_eq!(result, "queued");
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__dynamicInlineCspResult)")
            .expect("queued dynamic inline CSP violation should be observable"),
        r#"{"blockedRan":false,"allowedRan":true,"violations":[{"blockedURI":"inline","effectiveDirective":"script-src-elem","disposition":"enforce"}]}"#
    );
}

#[tokio::test]
async fn inline_script_csp_reports_to_document_if_script_is_removed_before_dispatch() {
    let mut vm = new_empty_page_task_executor_test_vm("https://inline-csp.test/");
    vm.document_runtime
        .dom_host_mut()
        .reset_html_document_shell();
    vm.set_response_content_security_policies(&["script-src 'none'".to_owned()]);
    vm.eval(
        r#"
        globalThis.violations = [];
        window.addEventListener("securitypolicyviolation", event => {
            violations.push({
                directive: event.effectiveDirective,
                target: event.effectiveDirective === "script-src-elem" ? event.target.nodeName : null
            });
        });
        globalThis.triggerInlineViolations = removeScript => {
            const script = document.createElement("script");
            script.text = "globalThis.inlineScriptRan = true";
            document.body.appendChild(script);
            if (removeScript) script.remove();

            const button = document.createElement("button");
            button.setAttribute("onclick", "globalThis.inlineHandlerRan = true");
            document.body.appendChild(button);
            button.click();
        };
        "#,
    )
    .unwrap();

    for (remove_script, script_target) in [(false, "SCRIPT"), (true, "#document")] {
        vm.eval(&format!("triggerInlineViolations({remove_script})"))
            .unwrap();
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await;
        let result = vm
            .eval(
                r#"JSON.stringify({
                    violations: violations.splice(0),
                    inlineScriptRan: !!globalThis.inlineScriptRan,
                    inlineHandlerRan: !!globalThis.inlineHandlerRan
                })"#,
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result).unwrap(),
            serde_json::json!({
                "violations": [
                    {"directive": "script-src-elem", "target": script_target},
                    {"directive": "script-src-attr", "target": null}
                ],
                "inlineScriptRan": false,
                "inlineHandlerRan": false
            })
        );
    }
}

#[tokio::test]
async fn report_only_inline_script_csp_reports_without_blocking_execution() {
    let mut vm =
        new_empty_page_task_executor_test_vm("https://inline-script-report-only.test/page.html");
    vm.set_response_content_security_report_only_policies(&["script-src 'none'".to_owned()]);

    let result = vm
        .eval(
            r#"
(() => {
  const violations = [];
  const root = document.documentElement || document.appendChild(document.createElement("html"));
  document.addEventListener("securitypolicyviolation", event => {
    violations.push(`${event.disposition}:${event.effectiveDirective}:${event.blockedURI}`);
  });
  globalThis.__reportOnlyInlineCspViolations = violations;
  const script = document.createElement("script");
  script.text = "globalThis.__reportOnlyInlineScriptRan = true";
  root.appendChild(script);
  return globalThis.__reportOnlyInlineScriptRan === true;
})()
"#,
        )
        .expect("report-only inline-script CSP probe should evaluate");

    assert_eq!(result, "true");
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );
    assert_eq!(
        vm.eval("globalThis.__reportOnlyInlineCspViolations.join(',')")
            .expect("queued report-only inline CSP violation should be observable"),
        "report:script-src-elem:inline"
    );
}

#[tokio::test]
async fn hyperlink_javascript_url_csp_checks_the_source_document_before_target_selection() {
    for (target, expected_kind) in [("", "top"), ("_blank", "popup")] {
        let mut vm = new_empty_page_task_executor_test_vm(&format!(
            "https://hyperlink-javascript-csp-{expected_kind}.test/page.html"
        ));
        vm.set_response_content_security_policies(&["script-src 'none'".to_owned()]);

        vm.eval(&format!(
            r#"
(() => {{
  const violations = [];
  document.addEventListener("securitypolicyviolation", event => {{
    violations.push(`${{event.disposition}}:${{event.effectiveDirective}}:${{event.blockedURI}}`);
  }});
  globalThis.__hyperlinkJavascriptCspViolations = violations;
  const root = document.body || document.documentElement ||
      document.appendChild(document.createElement("html"));
  const anchor = document.createElement("a");
  anchor.href = "javascript:globalThis.__blockedHyperlinkJavascriptRan = true";
  anchor.target = "{target}";
  anchor.rel = "opener";
  root.appendChild(anchor);
  anchor.click();
}})()
"#
        ))
        .expect("blocked hyperlink javascript URL activation should evaluate");

        assert!(
            vm.take_pending_location_navigation_with_seed().is_none(),
            "blocked {expected_kind} hyperlink must not queue a top-level navigation"
        );
        assert!(
            vm.take_pending_popup_activations().is_empty(),
            "blocked {expected_kind} hyperlink must not create a popup"
        );
        assert_eq!(
            inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
            1
        );
        assert_eq!(
            vm.eval(
                "JSON.stringify({ ran: globalThis.__blockedHyperlinkJavascriptRan === true, violations: globalThis.__hyperlinkJavascriptCspViolations })"
            )
            .expect("blocked hyperlink javascript URL result should be observable"),
            r#"{"ran":false,"violations":["enforce:script-src-elem:inline"]}"#,
            "case {expected_kind}"
        );
    }
}

#[tokio::test]
async fn inline_style_csp_checks_inert_documents_before_cssom_mutation() {
    let mut vm = new_empty_page_task_executor_test_vm("https://inert-style-csp.test/");
    vm.set_response_content_security_policies(&["style-src 'none'".to_owned()]);
    vm.document_runtime
        .dom_host_mut()
        .reset_html_document_shell();
    let result = vm.eval(r#"
        (() => {
          globalThis.violations = [];
          document.addEventListener("securitypolicyviolation", e => violations.push(e.effectiveDirective));
          const doc = document.implementation.createHTMLDocument("");
          const target = doc.createElement("div");
          target.setAttribute("style", "margin-left: 7px");
          const before = target.style.marginLeft;
          target.style.color = "green";
          document.body.append(target);
          const style = getComputedStyle(target);
          return [before, style.marginLeft, style.color].join("|");
        })()
    "#).unwrap();
    assert_eq!(result, "|0px|rgb(0, 128, 0)");
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );
    assert_eq!(vm.eval("violations.join(',')").unwrap(), "style-src-attr");
}

#[tokio::test]
async fn inline_style_csp_blocks_cascade_preserves_text_and_targets_source_elements() {
    let mut vm = new_empty_page_task_executor_test_vm("https://inline-style-csp.test/page.html");
    let policies = [
        "style-src 'nonce-allowed' 'report-sample'".to_owned(),
        "style-src 'nonce-allowed'".to_owned(),
    ];
    vm.set_response_content_security_policies(&policies);

    let result = vm
        .eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const body = document.body || html.appendChild(document.createElement("body"));
  const violations = [];

  const blockedElement = document.createElement("style");
  blockedElement.textContent = "#blocked-target { margin-left: 11px; }";
  blockedElement.addEventListener("securitypolicyviolation", event => {
    violations.push({
      kind: "element",
      target: event.target === blockedElement,
      directive: event.effectiveDirective,
      sample: event.sample,
      disposition: event.disposition,
      policy: event.originalPolicy,
    });
  });
  head.appendChild(blockedElement);

  const blockedTarget = document.createElement("div");
  blockedTarget.id = "blocked-target";
  blockedTarget.setAttribute("style", "margin-right: 13px;");
  blockedTarget.addEventListener("securitypolicyviolation", event => {
    violations.push({
      kind: "attribute",
      target: event.target === blockedTarget,
      directive: event.effectiveDirective,
      sample: event.sample,
      disposition: event.disposition,
      policy: event.originalPolicy,
    });
  });
  body.appendChild(blockedTarget);

  const nonceStyle = document.createElement("style");
  nonceStyle.setAttribute("nonce", "allowed");
  nonceStyle.textContent = "#nonce-target { margin-left: 17px; }";
  head.appendChild(nonceStyle);
  const nonceTarget = document.createElement("div");
  nonceTarget.id = "nonce-target";
  body.appendChild(nonceTarget);

  const cssomTarget = document.createElement("div");
  body.appendChild(cssomTarget);
  cssomTarget.style.cssText = "margin-left: 19px;";

  globalThis.__inlineStyleCsp = {
    violations,
    blockedSheet: blockedElement.sheet === null,
    blockedText: blockedElement.textContent,
    blockedAttribute: blockedTarget.getAttribute("style"),
    blockedStyleLength: blockedTarget.style.length,
    blockedElementMargin: getComputedStyle(blockedTarget).marginLeft,
    blockedAttributeMargin: getComputedStyle(blockedTarget).marginRight,
    nonceMargin: getComputedStyle(nonceTarget).marginLeft,
    cssomMargin: getComputedStyle(cssomTarget).marginLeft,
  };
  return "queued";
})()
"##,
        )
        .expect("dynamic inline style CSP probe should evaluate");

    assert_eq!(result, "queued");
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        4
    );
    let result: serde_json::Value = serde_json::from_str(
        &vm.eval("JSON.stringify(globalThis.__inlineStyleCsp)")
            .expect("queued inline style CSP violations should be observable"),
    )
    .unwrap();
    let mut violations = Vec::new();
    for (kind, directive, source) in [
        (
            "element",
            "style-src-elem",
            "#blocked-target { margin-left: 11px; }",
        ),
        ("attribute", "style-src-attr", "margin-right: 13px;"),
    ] {
        for (index, policy) in policies.iter().enumerate() {
            violations.push(serde_json::json!({
                "kind": kind,
                "target": true,
                "directive": directive,
                "sample": if index == 0 { source } else { "" },
                "disposition": "enforce",
                "policy": policy,
            }));
        }
    }
    assert_eq!(
        result,
        serde_json::json!({
            "violations": violations,
            "blockedSheet": true,
            "blockedText": "#blocked-target { margin-left: 11px; }",
            "blockedAttribute": "margin-right: 13px;",
            "blockedStyleLength": 0,
            "blockedElementMargin": "0px",
            "blockedAttributeMargin": "0px",
            "nonceMargin": "17px",
            "cssomMargin": "19px",
        })
    );
}

#[tokio::test]
async fn blocked_inline_style_csp_dispatches_asynchronous_error_for_each_processing() {
    let mut vm =
        new_empty_page_task_executor_test_vm("https://inline-style-csp-error.test/page.html");
    vm.set_response_content_security_policies(&["style-src 'nonce-allowed'".to_owned()]);

    assert_eq!(
        vm.eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const style = document.createElement("style");
  const events = [];
  style.textContent = "#target { margin-left: 37px; }";
  style.addEventListener("error", event => {
    events.push({
      type: event.type,
      target: event.target === style,
      bubbles: event.bubbles,
      cancelable: event.cancelable,
    });
  });
  style.addEventListener("load", () => events.push({type: "load"}));
  head.appendChild(style);
  globalThis.__blockedInlineStyle = {style, events};
  return JSON.stringify(events);
})()
"##,
        )
        .expect("blocked inline-style error probe should evaluate"),
        "[]",
        "stylesheet processing events must be asynchronous"
    );
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__blockedInlineStyle.events)")
            .expect("CSP violation dispatch must not consume the style event task"),
        "[]"
    );

    assert!(inline_tasks::drain_inline_style_page_tasks_for_test(&mut vm).await);
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__blockedInlineStyle.events)")
            .expect("blocked style error should be observable"),
        r#"[{"type":"error","target":true,"bubbles":false,"cancelable":false}]"#
    );

    assert_eq!(
        vm.eval(
            r##"
globalThis.__blockedInlineStyle.style.textContent =
  "#target { margin-left: 41px; }";
globalThis.__blockedInlineStyle.events.length
"##,
        )
        .expect("blocked style contents should reprocess"),
        "1",
        "content mutation must not synchronously dispatch error"
    );
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        2,
        "text replacement processes removal of the old text and insertion of the new text"
    );
    assert!(inline_tasks::drain_inline_style_page_tasks_for_test(&mut vm).await);
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__blockedInlineStyle.events)")
            .expect("second blocked processing error should be observable"),
        r#"[{"type":"error","target":true,"bubbles":false,"cancelable":false},{"type":"error","target":true,"bubbles":false,"cancelable":false},{"type":"error","target":true,"bubbles":false,"cancelable":false}]"#
    );
}

#[tokio::test]
async fn csp_blocked_declarative_css_module_dispatches_asynchronous_error() {
    let mut vm =
        new_empty_page_task_executor_test_vm("https://declarative-css-module-csp.test/page.html");
    vm.set_response_content_security_policies(&["style-src 'none'".to_owned()]);

    assert_eq!(
        vm.eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const style = document.createElement("style");
  const events = [];
  style.type = "module";
  style.setAttribute("specifier", "theme");
  style.textContent = "#target { margin-left: 37px; }";
  style.addEventListener("error", event => {
    events.push({
      type: event.type,
      target: event.target === style,
      bubbles: event.bubbles,
      cancelable: event.cancelable,
    });
  });
  style.addEventListener("load", () => events.push({type: "load"}));
  head.appendChild(style);
  globalThis.__blockedDeclarativeCssModule = {style, events};
  return JSON.stringify(events);
})()
"##,
        )
        .expect("blocked declarative CSS module probe should evaluate"),
        "[]",
        "declarative CSS module processing events must be asynchronous"
    );
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );

    assert!(inline_tasks::drain_inline_style_page_tasks_for_test(&mut vm).await);
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__blockedDeclarativeCssModule.events)")
            .expect("blocked declarative CSS module error should be observable"),
        r#"[{"type":"error","target":true,"bubbles":false,"cancelable":false}]"#
    );
    assert_eq!(
        vm.eval("globalThis.__blockedDeclarativeCssModule.style.sheet === null")
            .expect("declarative CSS module must not install a classic stylesheet"),
        "true"
    );
}

#[tokio::test]
async fn allowed_declarative_css_module_skips_classic_stylesheet_lifecycle() {
    let mut vm = new_storage_test_vm("https://allowed-declarative-css-module.test/page.html");
    vm.set_response_content_security_policies(&["style-src 'unsafe-inline'".to_owned()]);

    assert_eq!(
        vm.eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const body = document.body || html.appendChild(document.createElement("body"));
  const target = document.createElement("div");
  target.id = "target";
  body.appendChild(target);
  const style = document.createElement("style");
  const events = [];
  style.type = "module";
  style.setAttribute("specifier", "theme");
  style.textContent = "#target { margin-left: 37px; }";
  style.addEventListener("error", () => events.push("error"));
  style.addEventListener("load", () => events.push("load"));
  head.appendChild(style);
  globalThis.__allowedDeclarativeCssModule = {style, target, events};
  return "ready";
})()
"##,
        )
        .expect("allowed declarative CSS module probe should evaluate"),
        "ready"
    );

    assert!(
        !vm.apply_connected_style_lifecycle_bodies_for_test(),
        "an allowed declarative CSS module must not enter the classic stylesheet lifecycle"
    );
    assert_eq!(
        vm.eval(
            r##"
JSON.stringify({
  events: globalThis.__allowedDeclarativeCssModule.events,
  sheetIsNull: globalThis.__allowedDeclarativeCssModule.style.sheet === null,
  margin: getComputedStyle(globalThis.__allowedDeclarativeCssModule.target).marginLeft,
})
"##,
        )
        .expect("allowed declarative CSS module state should be observable"),
        r#"{"events":[],"sheetIsNull":true,"margin":"0px"}"#
    );

    let owner = vm
        .current_main_document_task_owner()
        .expect("allowed declarative CSS module document owner");
    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser completion should prepare interactive");
    vm.apply_main_document_interactive_lifecycle_action(interactive)
        .expect("interactive transition should apply");
    vm.dispatch_main_document_domcontentloaded_lifecycle(owner);
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(true),
        "an allowed declarative CSS module must not acquire an unowned style load-delay binding"
    );
}

#[tokio::test]
async fn declarative_css_module_requires_both_style_and_script_csp_to_allow_inline() {
    let mut vm = new_empty_page_task_executor_test_vm(
        "https://declarative-css-module-script-csp.test/page.html",
    );
    vm.set_response_content_security_policies(&[
        "script-src 'nonce-allowed'; style-src 'unsafe-inline'".to_owned(),
    ]);

    assert_eq!(
        vm.eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const violations = [];
  document.addEventListener("securitypolicyviolation", event => {
    violations.push({
      directive: event.effectiveDirective,
      target: event.target && event.target.id,
    });
  });
  const createModule = (id, nonce) => {
    const style = document.createElement("style");
    style.id = id;
    style.type = "module";
    style.setAttribute("specifier", id);
    style.textContent = `#${id} { margin-left: 37px; }`;
    if (nonce) style.setAttribute("nonce", nonce);
    const events = [];
    style.addEventListener("error", () => events.push("error"));
    style.addEventListener("load", () => events.push("load"));
    head.appendChild(style);
    return {style, events};
  };
  globalThis.__declarativeModuleScriptCsp = {
    blocked: createModule("blocked", null),
    allowed: createModule("allowed", "allowed"),
    violations,
  };
  return "queued";
})()
"##,
        )
        .expect("declarative CSS module script CSP probe should evaluate"),
        "queued"
    );
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );

    assert!(inline_tasks::drain_inline_style_page_tasks_for_test(&mut vm).await);
    assert_eq!(
        vm.eval(
            r##"
JSON.stringify({
  violations: globalThis.__declarativeModuleScriptCsp.violations,
  blockedEvents: globalThis.__declarativeModuleScriptCsp.blocked.events,
  allowedEvents: globalThis.__declarativeModuleScriptCsp.allowed.events,
  blockedSheetIsNull: globalThis.__declarativeModuleScriptCsp.blocked.style.sheet === null,
  allowedSheetIsNull: globalThis.__declarativeModuleScriptCsp.allowed.style.sheet === null,
})
"##,
        )
        .expect("declarative CSS module script CSP result should be observable"),
        r#"{"violations":[{"directive":"script-src-elem","target":"blocked"}],"blockedEvents":["error"],"allowedEvents":[],"blockedSheetIsNull":true,"allowedSheetIsNull":true}"#
    );
}

#[tokio::test]
async fn report_only_script_csp_reports_declarative_css_module_without_blocking() {
    let mut vm = new_empty_page_task_executor_test_vm(
        "https://declarative-css-module-report-only.test/page.html",
    );
    vm.set_response_content_security_policies(&["style-src 'unsafe-inline'".to_owned()]);
    vm.set_response_content_security_report_only_policies(&["script-src 'none'".to_owned()]);

    assert_eq!(
        vm.eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const violations = [];
  document.addEventListener("securitypolicyviolation", event => {
    violations.push({
      directive: event.effectiveDirective,
      disposition: event.disposition,
      target: event.target && event.target.id,
    });
  });
  const style = document.createElement("style");
  const events = [];
  style.id = "reported-module";
  style.type = "module";
  style.setAttribute("specifier", "reported-module");
  style.textContent = "#target { margin-left: 37px; }";
  style.addEventListener("error", () => events.push("error"));
  style.addEventListener("load", () => events.push("load"));
  head.appendChild(style);
  globalThis.__reportedDeclarativeCssModule = {style, events, violations};
  return "queued";
})()
"##,
        )
        .expect("report-only declarative CSS module probe should evaluate"),
        "queued"
    );
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );

    assert!(
        !inline_tasks::drain_inline_style_page_tasks_for_test(&mut vm).await,
        "report-only script CSP must not fail declarative module processing"
    );
    assert_eq!(
        vm.eval(
            r##"
JSON.stringify({
  violations: globalThis.__reportedDeclarativeCssModule.violations,
  events: globalThis.__reportedDeclarativeCssModule.events,
  sheetIsNull: globalThis.__reportedDeclarativeCssModule.style.sheet === null,
})
"##,
        )
        .expect("report-only declarative CSS module result should be observable"),
        r#"{"violations":[{"directive":"script-src-elem","disposition":"report","target":"reported-module"}],"events":[],"sheetIsNull":true}"#
    );
}

#[tokio::test]
async fn external_stylesheet_csp_blocks_before_fetch_and_dispatches_async_error() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://external-style-csp.test/page.html",
        &loader,
    );
    vm.set_response_content_security_policies(&["style-src 'none'".to_owned()]);

    assert_eq!(
        vm.eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const link = document.createElement("link");
  const events = [];
  link.id = "blocked-external-style";
  link.rel = "stylesheet";
  link.href = "https://styles.invalid/blocked.css";
  link.addEventListener("error", event => events.push({
    type: event.type,
    target: event.target === link,
    bubbles: event.bubbles,
    cancelable: event.cancelable,
  }));
  link.addEventListener("load", () => events.push({type: "load"}));
  head.appendChild(link);
  globalThis.__blockedExternalStyle = {link, events, violations: []};
  document.addEventListener("securitypolicyviolation", event => {
    globalThis.__blockedExternalStyle.violations.push({
      target: event.target === link,
      directive: event.effectiveDirective,
      blockedURI: event.blockedURI,
    });
  });
  return JSON.stringify(events);
})()
"##,
        )
        .expect("blocked external stylesheet probe should evaluate"),
        "[]",
        "CSP failure must not synchronously dispatch the link error"
    );

    vm.document_runtime
        .note_discovered_live_blocking_stylesheets();
    let owner = vm
        .document_runtime
        .get_element_by_id("blocked-external-style")
        .expect("blocked link owner");
    let request_url = Url::parse("https://styles.invalid/blocked.css").expect("request URL");
    let signature = crate::stylesheet_blocking::DocumentBlockingStylesheetSignature::Link {
        url: request_url,
        options: crate::stylesheet_blocking::StylesheetFetchOptions::default(),
    };
    assert!(
        !vm.document_runtime
            .has_blocking_stylesheet_fetch_for_test(owner, &signature),
        "an enforced CSP rejection must not enter the shared stylesheet fetch state"
    );
    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
  count: document.styleSheets.length,
  sheetPresent: globalThis.__blockedExternalStyle.link.sheet !== null,
  ruleCount: globalThis.__blockedExternalStyle.link.sheet.cssRules.length,
  href: globalThis.__blockedExternalStyle.link.sheet.href,
})"#,
        )
        .expect("blocked external stylesheet surface should evaluate"),
        r#"{"count":1,"sheetPresent":true,"ruleCount":0,"href":"https://styles.invalid/blocked.css"}"#,
        "a CSP-blocked external sheet remains an empty CSSStyleSheet in the document list"
    );

    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__blockedExternalStyle.violations)")
            .expect("stylesheet CSP violation should be observable"),
        r#"[{"target":true,"directive":"style-src-elem","blockedURI":"https://styles.invalid/blocked.css"}]"#
    );
    assert!(
        vm.run_one_exact_selected_page_task_executor_turn(
            crate::runtime::PageSelectedTaskTestSelector::DomManipulation(
                crate::runtime::PageDomManipulationTestFamily::ConnectedStyleEvent,
            ),
            &loader,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__blockedExternalStyle.events)")
            .expect("blocked external stylesheet error should be observable"),
        r#"[{"type":"error","target":true,"bubbles":false,"cancelable":false}]"#
    );
}

#[tokio::test]
async fn hidden_link_nonce_authorizes_stylesheet_csp_before_resource_admission() {
    let mut vm = new_storage_test_vm("https://external-style-nonce.test/page.html");
    vm.set_response_content_security_policies(&[
        "style-src-elem 'nonce-allowed'; style-src 'none'".to_owned(),
    ]);

    assert_eq!(
        vm.eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const link = document.createElement("link");
  link.id = "nonce-authorized-external-style";
  link.rel = "stylesheet";
  link.href = "data:text/css,body%7Bcolor%3Agreen%7D";
  link.nonce = "allowed";
  head.appendChild(link);
  return JSON.stringify({
    nonce: link.nonce,
    contentAttribute: link.getAttribute("nonce"),
  });
})()
"##,
        )
        .expect("nonce-authorized stylesheet probe should evaluate"),
        r#"{"nonce":"allowed","contentAttribute":null}"#,
        "insertion must preserve the cryptographic nonce while hiding the content attribute"
    );

    let owner = vm
        .document_runtime
        .get_element_by_id("nonce-authorized-external-style")
        .expect("nonce-authorized link owner");
    vm.document_runtime.queue_connected_style_loads(owner);
    vm.document_runtime.prime_document_lifecycle_processing();
    let request_url =
        Url::parse("data:text/css,body%7Bcolor%3Agreen%7D").expect("stylesheet data URL");
    let expected_options =
        crate::stylesheet_blocking::StylesheetFetchOptions::from_link_attributes(
            None,
            None,
            None,
            Some("allowed"),
            None,
            None,
        )
        .with_environment_encoding(Some("UTF-8".to_owned()));

    assert!(
        !vm.document_runtime.stylesheet_owner_is_csp_blocked(owner),
        "the live cryptographic nonce must authorize the link request"
    );
    let load = vm
        .document_runtime
        .active_stylesheet_link_client_for_test(owner)
        .expect("the authorized dynamic link must enter the typed load-client state");
    assert_eq!(
        load.request_url(),
        &request_url,
        "the typed load client must preserve the admitted request URL"
    );
    assert_eq!(
        load.fetch().options(),
        &expected_options,
        "the typed load client must preserve the hidden nonce used for CSP admission"
    );
}

#[tokio::test]
async fn style_preload_csp_blocks_before_typed_resource_and_dispatches_async_error() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("style preload CSP server");
    let addr = listener
        .local_addr()
        .expect("style preload CSP server address");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://style-preload-csp.test/page.html",
        &loader,
    );
    vm.set_response_content_security_policies(&["style-src 'none'".to_owned()]);

    assert_eq!(
        vm.eval(&format!(
            r##"
(() => {{
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const link = document.createElement("link");
  const events = [];
  link.rel = "preload";
  link.as = "style";
  link.href = "http://{addr}/blocked.css";
  link.addEventListener("load", () => events.push("load"));
  link.addEventListener("error", () => events.push("error"));
  head.appendChild(link);
  globalThis.__blockedStylePreload = {{link, events, violations: []}};
  document.addEventListener("securitypolicyviolation", event => {{
    globalThis.__blockedStylePreload.violations.push({{
      target: event.target === link,
      directive: event.effectiveDirective,
      blockedURI: event.blockedURI,
    }});
  }});
  return events.join(",");
}})()
"##
        ))
        .expect("blocked style preload probe should evaluate"),
        "",
        "CSP failure must not synchronously dispatch the preload error"
    );
    let owner = vm.current_main_document_task_owner().unwrap();
    assert_eq!(
        vm.current_main_document_has_style_load_event_delay(owner),
        Some(false),
        "the queued CSP error must not delay Window load for a preload"
    );

    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );
    assert!(
        vm.run_one_exact_selected_page_task_executor_turn(
            crate::runtime::PageSelectedTaskTestSelector::DomManipulation(
                crate::runtime::PageDomManipulationTestFamily::ConnectedStyleEvent,
            ),
            &loader,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        vm.eval("globalThis.__blockedStylePreload.events.join(',')")
            .expect("style preload error should be observable"),
        "error"
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__blockedStylePreload.violations)")
            .expect("style preload CSP violation should be observable"),
        format!(
            r#"[{{"target":true,"directive":"style-src-elem","blockedURI":"http://{addr}/blocked.css"}}]"#
        )
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "CSP-blocked style preload must not create a physical request"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn linked_stylesheet_import_csp_violation_targets_the_document() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://style-import-csp.test/page.html",
        &loader,
    );
    vm.set_response_content_security_policies(&["style-src 'self'".to_owned()]);

    assert_eq!(
        vm.eval(
            r#"
globalThis.__styleImportViolations = [];
document.addEventListener("securitypolicyviolation", event => {
  globalThis.__styleImportViolations.push({
    target: event.target === document,
    directive: event.effectiveDirective,
    blockedURI: event.blockedURI,
  });
});
JSON.stringify(globalThis.__styleImportViolations)
"#,
        )
        .expect("stylesheet import CSP listener should install"),
        "[]"
    );

    vm.queue_linked_stylesheet_import_csp_violations([Url::parse(
        "https://cross-origin.test/imported.css",
    )
    .expect("import URL")]);
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__styleImportViolations)")
            .expect("CSP violation must remain asynchronous"),
        "[]"
    );
    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__styleImportViolations)")
            .expect("stylesheet import CSP violation should be observable"),
        r#"[{"target":true,"directive":"style-src-elem","blockedURI":"https://cross-origin.test/imported.css"}]"#
    );
}

#[tokio::test]
async fn report_only_inline_style_csp_reports_without_blocking_style_application() {
    let mut vm =
        new_empty_page_task_executor_test_vm("https://inline-style-report-only.test/page.html");
    let policies = [
        "style-src 'none' 'report-sample'".to_owned(),
        "style-src 'none'".to_owned(),
    ];
    vm.set_response_content_security_report_only_policies(&policies);

    let result = vm
        .eval(
            r##"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const head = document.head || html.appendChild(document.createElement("head"));
  const body = document.body || html.appendChild(document.createElement("body"));
  const violations = [];
  document.addEventListener("securitypolicyviolation", event => {
    violations.push([event.originalPolicy, event.disposition, event.effectiveDirective, event.sample]);
  });
  globalThis.__inlineStyleReportOnlyErrors = 0;
  const style = document.createElement("style");
  style.addEventListener("error", () => globalThis.__inlineStyleReportOnlyErrors++);
  style.textContent = "#report-target { margin-left: 23px; }";
  head.appendChild(style);
  const target = document.createElement("div");
  target.id = "report-target";
  target.setAttribute("style", "margin-right: 29px;");
  body.appendChild(target);
  globalThis.__inlineStyleReportOnly = {
    violations,
    sheetPresent: style.sheet !== null,
    styleLength: target.style.length,
    left: getComputedStyle(target).marginLeft,
    right: getComputedStyle(target).marginRight,
  };
  return "queued";
})()
"##,
        )
        .expect("report-only inline style CSP probe should evaluate");

    assert_eq!(result, "queued");
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        4
    );
    let result: serde_json::Value = serde_json::from_str(
        &vm.eval("JSON.stringify(globalThis.__inlineStyleReportOnly)")
            .expect("queued report-only inline style CSP violations should be observable"),
    )
    .unwrap();
    assert_eq!(
        result,
        serde_json::json!({
            "violations": [
                [policies[0], "report", "style-src-elem", "#report-target { margin-left: 23px; }"],
                [policies[1], "report", "style-src-elem", ""],
                [policies[0], "report", "style-src-attr", "margin-right: 29px;"],
                [policies[1], "report", "style-src-attr", ""],
            ],
            "sheetPresent": true,
            "styleLength": 1,
            "left": "23px",
            "right": "29px",
        })
    );
    assert!(inline_tasks::drain_inline_style_page_tasks_for_test(&mut vm).await);
    assert_eq!(
        vm.eval("globalThis.__inlineStyleReportOnlyErrors")
            .expect("report-only style event result should be observable"),
        "0",
        "report-only CSP must not turn successful processing into an error"
    );
}

#[tokio::test]
async fn cssom_same_text_write_replaces_a_blocked_style_attribute_declaration() {
    let mut vm = new_empty_page_task_executor_test_vm("https://inline-style-cssom.test/page.html");
    vm.set_response_content_security_policies(&["style-src 'none'".to_owned()]);

    assert_eq!(
        vm.eval(
            r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const body = document.body || html.appendChild(document.createElement("body"));
  const target = document.createElement("div");
  target.setAttribute("style", "margin-left: 31px;");
  body.appendChild(target);
  const beforeLength = target.style.length;
  target.style.cssText = "margin-left: 31px;";
  globalThis.__sameTextCssom = {
    beforeLength,
    afterLength: target.style.length,
    margin: getComputedStyle(target).marginLeft,
    attribute: target.getAttribute("style"),
  };
  return "queued";
})()
"#,
        )
        .expect("same-text CSSOM write should evaluate"),
        "queued"
    );
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__sameTextCssom)")
            .expect("same-text CSSOM result should remain observable"),
        r#"{"beforeLength":0,"afterLength":1,"margin":"31px","attribute":"margin-left: 31px;"}"#
    );
}

#[tokio::test]
async fn prepared_parser_inline_script_csp_blocks_before_v8_execution_and_reports_start_position() {
    let mut vm = new_empty_page_task_executor_test_vm("https://parser-inline-csp.test/page.html");
    vm.set_response_content_security_policies(&["script-src 'none'".to_owned()]);
    vm.eval(
        r#"
        globalThis.__parserInlineScriptRan = false;
        globalThis.__parserInlineViolations = [];
        document.addEventListener("securitypolicyviolation", event => {
          globalThis.__parserInlineViolations.push({
            blockedURI: event.blockedURI,
            effectiveDirective: event.effectiveDirective,
            lineNumber: event.lineNumber,
            columnNumber: event.columnNumber,
          });
        });
        "installed";
        "#,
    )
    .expect("parser inline-script CSP observer should install");

    let document = vm.document_runtime.document_handle();
    let html = vm.document_runtime.dom_host_mut().create_element("html");
    assert!(
        vm.document_runtime
            .dom_host_mut()
            .append_child(document, html)
    );
    let script_node = vm
        .document_runtime
        .dom_host_mut()
        .create_parser_element_without_attributes(
            "script".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
    let source = "globalThis.__parserInlineScriptRan = true;";
    assert!(
        vm.document_runtime
            .dom_host_mut()
            .set_script_text_internal_slot(script_node, source)
    );
    assert!(
        vm.document_runtime
            .dom_host_mut()
            .append_child(html, script_node)
    );
    let host_script_handle = vm
        .document_runtime
        .bind_parser_owned_script_handle_for_node(script_node);
    vm.document_runtime
        .note_parser_script_start_position(script_node, 17, 23);

    let document_url = Url::parse("https://parser-inline-csp.test/page.html").unwrap();
    let script = PreparedScript {
        source_fetch_timing: None,
        resource_timing_initiator_url: None,
        document_referrer_policy: None,
        position: 0,
        node_id: script_node,
        kind: ScriptKind::Classic,
        mode: ScriptMode::Normal,
        source_kind: ScriptSourceKind::Inline,
        fetch_metadata: crate::planning::ScriptFetchMetadata::default(),
        source: ScriptSource::Inline(source.to_owned()),
        url: document_url.clone(),
        base_url: document_url.clone(),
        initiator_url: document_url,
        host_script_handle: Some(host_script_handle),
    };
    vm.execute_loaded_prepared_script_source(&script, source, None)
        .await
        .expect("blocked inline script should complete without entering V8");
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );

    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
              ran: globalThis.__parserInlineScriptRan,
              violations: globalThis.__parserInlineViolations,
            })"#
        )
        .expect("parser inline-script CSP result should remain observable"),
        r#"{"ran":false,"violations":[{"blockedURI":"inline","effectiveDirective":"script-src-elem","lineNumber":17,"columnNumber":23}]}"#
    );

    vm.eval("globalThis.__parserInlineViolations.length = 0")
        .expect("parser CSP violations should reset");
    vm.document_runtime
        .note_parser_script_start_position(script_node, 0, 0);
    vm.execute_loaded_prepared_script_source(&script, source, None)
        .await
        .expect("blocked inline script with unknown position should complete");
    assert_eq!(
        inline_tasks::drain_inline_csp_page_tasks_for_test(&mut vm).await,
        1
    );

    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__parserInlineViolations)")
            .expect("unknown parser source position should remain observable"),
        r#"[{"blockedURI":"inline","effectiveDirective":"script-src-elem","lineNumber":0,"columnNumber":0}]"#
    );
}

#[test]
fn document_csp_eval_keywords_preserve_source_token_boundaries() {
    for from_meta in [false, true] {
        for keyword in ["unsafe-eval", "wasm-unsafe-eval"] {
            for (prefix, suffix, valid) in [
                ("", "", true),
                ("\t\n", " \r\u{000c}", true),
                ("\u{000b}", "", false),
                ("", "\u{000b}", false),
            ] {
                let policy = format!("default-src 'none'; script-src {prefix}'{keyword}'{suffix}");
                let mut vm = new_storage_test_vm("https://csp-source-tokens.test/");
                if from_meta {
                    vm.document_runtime
                        .dom_host_mut()
                        .reset_html_document_shell();
                    vm.eval(&format!(
                    "const meta = document.createElement('meta'); meta.httpEquiv = 'Content-Security-Policy'; meta.content = {}; document.head.appendChild(meta);",
                    serde_json::to_string(&policy).unwrap(),
                )).expect("install meta CSP without changing source token boundaries");
                } else {
                    vm.set_response_content_security_policies(std::slice::from_ref(&policy));
                }
                let result = vm
                    .eval(&format!(
                        "JSON.stringify({})",
                        include_str!("../../../../tests/fixtures/csp-eval-source-tokens.js"),
                    ))
                    .expect("CSP execution probe");
                let expected = serde_json::json!([
                    if valid && keyword == "unsafe-eval" {
                        "allowed"
                    } else {
                        "EvalError"
                    },
                    if valid && keyword == "unsafe-eval" {
                        "allowed"
                    } else {
                        "EvalError"
                    },
                    if valid { "allowed" } else { "CompileError" },
                ]);
                assert_eq!(result, expected.to_string(), "meta={from_meta}: {policy:?}");
            }
        }
    }
}

#[tokio::test]
async fn eval_csp_violation_reports_external_script_scheme_and_call_location() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let source = r#"
globalThis.__evalCspErrorName = "";
try {
  eval("globalThis.__blockedEvalRan = true");
} catch (error) {
  globalThis.__evalCspErrorName = error.name;
}
"#;

    for (index, (script_url, expected_source_file)) in [
        ("data:text/javascript,eval-source", "data"),
        (
            "blob:https://eval-source-location.test/00000000-0000-0000-0000-000000000000",
            "blob",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://eval-source-location.test/page.html",
            &loader,
        );
        vm.set_response_content_security_policies(&["script-src data: blob:".to_owned()]);
        vm.eval(
            r#"
globalThis.__evalCspViolations = [];
document.addEventListener("securitypolicyviolation", event => {
  globalThis.__evalCspViolations.push({
    blockedURI: event.blockedURI,
    sourceFile: event.sourceFile,
    linePositive: event.lineNumber > 0,
    columnPositive: event.columnNumber > 0,
  });
});
"#,
        )
        .expect("eval CSP observer should install");

        let script_url = Url::parse(script_url).expect("external script URL");
        let script = PreparedScript {
            source_fetch_timing: None,
            resource_timing_initiator_url: None,
            document_referrer_policy: None,
            position: index,
            node_id: NodeId::new(index + 1),
            kind: ScriptKind::Classic,
            mode: ScriptMode::Async,
            source_kind: ScriptSourceKind::External,
            fetch_metadata: crate::planning::ScriptFetchMetadata::default(),
            source: ScriptSource::External,
            url: script_url.clone(),
            base_url: script_url,
            initiator_url: Url::parse("https://eval-source-location.test/page.html")
                .expect("initiator URL"),
            host_script_handle: None,
        };

        vm.execute_loaded_prepared_script_source(&script, source, None)
            .await
            .expect("external script with blocked eval should complete");
        assert_eq!(
            drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
            1
        );
        assert_eq!(
            vm.eval(
                r#"JSON.stringify({
                  errorName: globalThis.__evalCspErrorName,
                  ran: globalThis.__blockedEvalRan === true,
                  violations: globalThis.__evalCspViolations,
                })"#
            )
            .expect("eval CSP result should remain observable"),
            format!(
                r#"{{"errorName":"EvalError","ran":false,"violations":[{{"blockedURI":"eval","sourceFile":"{expected_source_file}","linePositive":true,"columnPositive":true}}]}}"#
            )
        );
    }
}

#[tokio::test]
async fn local_dedicated_workers_inherit_csp_for_nested_worker_creation() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for (policy, parent, child, outcome) in [
        ("worker-src blob:", "blob", "data", "error"),
        ("worker-src data:", "data", "blob", "error"),
        ("worker-src blob: data:", "blob", "data", "ran"),
    ] {
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader("https://worker-csp.test/", &loader);
        vm.set_response_content_security_policies(&[policy.to_owned()]);
        vm.eval(&format!(r#"
            globalThis.result = '';
            globalThis.documentViolations = 0;
            document.addEventListener('securitypolicyviolation', () => ++documentViolations);
            const source = `
                const violations = [];
                addEventListener('securitypolicyviolation', e => violations.push(e.effectiveDirective));
                const url = '{child}' === 'data' ? 'data:text/javascript,postMessage(1)'
                    : URL.createObjectURL(new Blob(['postMessage(1)'], {{type:'text/javascript'}}));
                const nested = new Worker(url);
                nested.onmessage = () => postMessage('ran');
                nested.onerror = () => postMessage('error:' + violations.join());
            `;
            const url = '{parent}' === 'data' ? 'data:text/javascript,' + encodeURIComponent(source)
                : URL.createObjectURL(new Blob([source], {{type:'text/javascript'}}));
            const worker = new Worker(url);
            worker.onmessage = e => {{ result = e.data; worker.terminate(); }};
            worker.onerror = () => result = 'parent failed';
        "#)).unwrap();
        let expected = if outcome == "error" {
            "error:worker-src"
        } else {
            "ran"
        };
        advance_page_task_executor_until_eval_equals(&mut vm, &loader, "result", expected, policy)
            .await;
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
        assert_eq!(vm.eval("documentViolations").unwrap(), "0");
    }
}

#[tokio::test]
async fn document_csp_decides_whether_a_dedicated_worker_starts() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for (policy, is_report_only, outcomes, violations) in [
        (
            "default-src 'none'; script-src 'unsafe-inline'",
            false,
            "blob error,data error,http error",
            "worker-src blob enforce,worker-src data enforce,worker-src https enforce",
        ),
        (
            "script-src 'none'; worker-src blob: data:",
            false,
            "blob ran,data ran,http error",
            "worker-src https enforce",
        ),
        (
            "worker-src https:",
            true,
            "blob ran,data ran",
            "worker-src blob report,worker-src data report",
        ),
    ] {
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader("https://worker-csp.test/", &loader);
        let policies = [policy.to_owned()];
        if is_report_only {
            vm.set_response_content_security_report_only_policies(&policies);
        } else {
            vm.set_response_content_security_policies(&policies);
        }
        // An HTTP worker is only created where the policy refuses it before a request.
        vm.eval(&format!("globalThis.asksHttp = {}", !is_report_only))
            .unwrap();
        vm.eval(
            r#"
            globalThis.violations = [];
            document.addEventListener("securitypolicyviolation", event => violations.push(
                `${event.effectiveDirective} ${event.blockedURI.split(":")[0]} ${event.disposition}`));

            const source = "postMessage(1)";
            const urls = {
                blob: URL.createObjectURL(new Blob([source])),
                data: `data:text/javascript,${source}`,
                ...(asksHttp && { http: "https://worker-csp.test/worker.js" }),
            };
            const run = url => new Promise(resolve => {
                const worker = new Worker(url);
                worker.onmessage = () => resolve("ran");
                worker.onerror = event => resolve(event.type);
            });
            globalThis.outcomes = "";
            Promise.all(Object.entries(urls).map(async ([name, url]) => `${name} ${await run(url)}`))
                .then(results => outcomes = results.join());
            "#,
        )
        .unwrap();

        advance_page_task_executor_until_eval_equals(
            &mut vm, &loader, "outcomes", outcomes, policy,
        )
        .await;
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
        assert_eq!(
            vm.eval("violations.sort().join()").unwrap(),
            violations,
            "{policy}"
        );
    }
}

#[tokio::test]
async fn sandboxed_blob_workers_use_the_document_origin_and_still_obey_worker_src() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for (policy, origin, outcome, violations) in [
        ("sandbox allow-scripts", "null", "msg", ""),
        ("sandbox allow-scripts; worker-src blob:", "null", "msg", ""),
        (
            "sandbox allow-scripts; worker-src 'none'",
            "null",
            "werr",
            "worker-src",
        ),
        (
            "sandbox allow-scripts allow-same-origin",
            "https://worker-csp.test",
            "msg",
            "",
        ),
    ] {
        let mut vm =
            new_storage_page_task_executor_test_vm_with_loader("https://worker-csp.test/", &loader);
        vm.set_main_navigation_policy_container(crate::document_runtime::DocumentPolicyContainer {
            response_content_security_policies: vec![policy.into()],
            ..Default::default()
        });
        let result = vm.eval(r#"
            globalThis.violations = [];
            document.addEventListener("securitypolicyviolation", e => violations.push(e.effectiveDirective));
            const url = URL.createObjectURL(new Blob(['postMessage("msg")'], {type:"text/javascript"}));
            globalThis.outcome = "pending";
            const worker = new Worker(url);
            worker.onmessage = e => outcome = e.data;
            worker.onerror = e => { e.preventDefault(); outcome = "werr"; };
            [self.origin, url.startsWith("blob:" + self.origin + "/"), outcome].join()
        "#).unwrap();
        assert_eq!(result, format!("{origin},true,pending"), "{policy}");
        advance_page_task_executor_until_eval_equals(&mut vm, &loader, "outcome", outcome, policy)
            .await;
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
        assert_eq!(
            vm.eval("violations.join()").unwrap(),
            violations,
            "{policy}"
        );
    }
}

#[tokio::test]
async fn opaque_worker_urls_need_a_live_registration_in_the_creating_sandbox() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://worker-csp.test/", &loader);
    vm.set_main_navigation_policy_container(crate::document_runtime::DocumentPolicyContainer {
        response_content_security_policies: vec!["sandbox allow-scripts; worker-src 'none'".into()],
        ..Default::default()
    });
    vm.eval(r#"
        globalThis.violations = [];
        document.addEventListener("securitypolicyviolation", e => violations.push(e.effectiveDirective));
        const attempt = url => {
            if (!url.startsWith("blob:null/")) return "unexpected origin";
            try { new Worker(url); return "started"; } catch (e) { return e.name; }
        };
        const makeURL = () => URL.createObjectURL(new Blob(["postMessage(1)"]));
        const revoked = makeURL();
        URL.revokeObjectURL(revoked);
        globalThis.result = attempt(revoked);
        addEventListener("message", e => result += "," + attempt(e.data));
        const frame = document.createElement("iframe");
        frame.sandbox = "allow-scripts";
        frame.srcdoc = "<script>parent.postMessage((" + makeURL + ")(), '*')</script>";
        document.body.appendChild(frame);
    "#).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "result",
        "SecurityError,SecurityError",
        "revoked and foreign blob URLs",
    )
    .await;
    drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
    assert_eq!(vm.eval("violations.join()").unwrap(), "");
    assert!(vm.dedicated_worker_execution_contexts_for_test().is_empty());
}

#[tokio::test]
async fn dedicated_worker_checks_the_creator_origin_before_csp() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for report_only in [false, true] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://worker-csp.test/page",
            &loader,
        );
        let policies = ["worker-src 'none'".to_owned()];
        if report_only {
            vm.set_response_content_security_report_only_policies(&policies);
        } else {
            vm.set_response_content_security_policies(&policies);
        }
        let result = vm.eval(r#"
            globalThis.violations = [];
            document.addEventListener('securitypolicyviolation', e => violations.push(e.effectiveDirective));
            const base = document.createElement('base');
            base.href = 'https://other.test/';
            document.head.appendChild(base);
            const attempt = (url, type) => {
                try {
                    new Worker(url, {type});
                    return 'started';
                } catch (e) {
                    return [e instanceof DOMException, e.name, e.code].join('/');
                }
            };
            [attempt('child.js', 'classic'), attempt('https://worker-csp.test:444/w.js', 'module'),
             attempt('blob:https://other.test/id', 'classic'), attempt('https://[', 'classic')].join()
        "#).unwrap();
        assert_eq!(
            result,
            "true/SecurityError/18,true/SecurityError/18,true/SecurityError/18,true/SyntaxError/12"
        );
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
        assert_eq!(vm.eval("violations.join()").unwrap(), "");
        assert!(vm.dedicated_worker_execution_contexts_for_test().is_empty());
    }
}

#[tokio::test]
async fn dedicated_worker_csp_error_is_asynchronous_and_cancelable() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let page = format!("http://{}/page", listener.local_addr().unwrap());
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&page, &loader);
    vm.set_response_content_security_policies(&[
        "worker-src 'none'".to_owned(),
        "child-src 'none'".to_owned(),
    ]);
    vm.set_response_content_security_report_only_policies(&["worker-src data:".to_owned()]);
    vm.eval(
        r#"
        globalThis.result = '';
        const violations = [];
        document.addEventListener('securitypolicyviolation', e =>
            violations.push([e.effectiveDirective, e.disposition, e.originalPolicy]));
        let constructing = true;
        const base = document.createElement('base');
        base.href = 'https://other.test/';
        document.head.appendChild(base);
        const worker = new Worker(location.origin + '/blocked.js', {type:'module'});
        worker.onerror = e => {
            const before = e.defaultPrevented;
            e.preventDefault();
            result = [constructing, e.target === worker, e.constructor.name, e.isTrusted,
                      e.bubbles, e.cancelable, before, e.defaultPrevented].join();
        };
        constructing = false;
    "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "result",
        "false,true,Event,true,false,true,false,true",
        "CSP worker error",
    )
    .await;
    drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("JSON.stringify(violations)").unwrap(),
        r#"[["worker-src","enforce","worker-src 'none'"],["worker-src","enforce","child-src 'none'"],["worker-src","report","worker-src data:"]]"#
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "current_thread")]
async fn repeated_eval_violations_report_once_per_location_but_dispatch_every_event() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://eval-report-dedup.test/page.html",
        &loader,
    );
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::CspReport,
        ),
    );
    vm.set_response_content_security_policies(
        &["script-src 'self'; report-uri /report".to_owned()],
    );
    assert_eq!(vm.eval(r#"
        globalThis.violations = 0;
        document.addEventListener('securitypolicyviolation', () => violations++);
        let errors = 0;
        for (let i = 0; i < 5; i++) {
            try { eval('throw new Error("must not execute")'); } catch (e) { if (e.name === 'EvalError') errors++; }
        }
        try { eval('throw new Error("different call")'); } catch (e) { if (e.name === 'EvalError') errors++; }
        errors;
    "#).unwrap(), "6");
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_window_csp_report_execution_contexts_for_test()
            .len(),
        2
    );
    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        6
    );
    assert_eq!(vm.eval("violations").unwrap(), "6");
}

#[test]
fn inline_script_and_handler_csp_accept_base64url_hashes() {
    for hash in [
        "sha256-1u5siURgPyHwZ-QAD8UUU8_PSFeCLQfQgff1wmWe30c=",
        "sha384-dfgfWBTXEJmr8n1u3heMCmQspfZzXztxsa6b_uRqupCtR1-hV5y1NIRIuk1GgyfX",
        "sha512-yuIija81LFQ7iw1A1DtvkYIsDvqIgpOAzeloywzVVvfCZdYs43Z-Dh0lhILbiEstq4O56dtDfie_iALMCVjEMA==",
    ] {
        for unsafe_hashes in [false, true] {
            let mut vm = new_storage_test_vm("https://inline-hash-csp.test/");
            vm.document_runtime
                .dom_host_mut()
                .reset_html_document_shell();
            let policy = format!(
                "script-src '{hash}' {}",
                if unsafe_hashes { "'unsafe-hashes'" } else { "" }
            );
            vm.set_response_content_security_policies(&[policy]);
            let result = vm
                .eval(&format!(
                    "JSON.stringify({})",
                    include_str!("../../../../tests/fixtures/csp-inline-hash.js")
                ))
                .unwrap();
            assert_eq!(
                result,
                if unsafe_hashes {
                    "[1,2,2,2]"
                } else {
                    "[1,1,1,1]"
                },
                "{hash}"
            );
        }
    }
}
