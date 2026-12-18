use super::*;

pub(super) fn fixture_response(
    path: &str,
    query: &str,
    cross: &str,
) -> (&'static str, String, String) {
    let javascript = "Content-Type: text/javascript\r\nAccess-Control-Allow-Origin: *\r\n";
    match path {
        "/classic-base/page.html" => (
            "200 OK",
            "Content-Type: text/html\r\n".into(),
            r#"<!doctype html>
            <script>window.importers = {};</script>
            <script src="start.js?parser"></script>
            <script defer src="start.js?defer"></script>
            <script async src="start.js?async"></script>
            <script crossorigin src="start.js?cors"></script>
            <script src="start.js?opaque"></script>
            <script>
              document.write('<script src="start.js?written"><\/script>');
              const script = document.createElement('script');
              script.src = 'start.js?dynamic';
              document.head.append(script);
            </script>"#
                .into(),
        ),
        "/classic-base/start.js" => {
            let origin = if matches!(query, "cors" | "opaque") {
                cross
            } else {
                ""
            };
            (
                "302 Found",
                format!("Location: {origin}/final/classic.js?{query}\r\n"),
                String::new(),
            )
        }
        "/final/classic.js" => (
            "200 OK",
            javascript.into(),
            format!("importers['{query}'] = () => import('./target.js?{query}');"),
        ),
        "/classic-base/target.js" | "/final/target.js" => (
            "200 OK",
            javascript.into(),
            "export default import.meta.url;".into(),
        ),
        _ => unreachable!(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn redirected_classic_dynamic_import_uses_response_base_after_load() -> Result<()> {
    let servers = IntegrityServers::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = browser
        .fetch(&format!("{}/classic-base/page.html", servers.origin))
        .await?;
    let probe = r#"(async () => {
        const frame = document.createElement('iframe');
        frame.src = '/classic-base/page.html?frame';
        await new Promise(resolve => { frame.onload = resolve; document.body.append(frame); });
        const results = [];
        for (const win of [window, frame.contentWindow]) {
            for (const mode of ['parser', 'defer', 'async', 'written', 'dynamic', 'cors', 'opaque']) {
                const load = win.importers[mode];
                results.push(load ? await load().then(m => m.default, e => e.name) : 'missing');
            }
        }
        return JSON.stringify(results);
    })()"#;
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        page.evaluate_runtime_expression_with_await_async(probe, true),
    )
    .await??;
    let actual: Vec<String> =
        serde_json::from_str(result["value"].as_str().expect("import results"))?;
    let mut expected = Vec::new();
    for _ in 0..2 {
        for mode in ["parser", "defer", "async", "written", "dynamic"] {
            expected.push(format!("{}/final/target.js?{mode}", servers.origin));
        }
        expected.push(format!("{}/final/target.js?cors", servers.cross_origin));
        expected.push("TypeError".into());
    }
    assert_eq!(actual, expected);
    Ok(())
}
