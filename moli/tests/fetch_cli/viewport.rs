use super::{
    Output, fixture_runtime, run_fetch_cli_with_dump_and_args, run_fetch_cli_without_dump_with_args,
};
use anyhow::Result;
use axum::{Router, response::Html, routing::get};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Value, json};

// The parser-time script records what the Document saw before load.
const PAGE: &str = "<!doctype html><style>html,body{margin:0}main{height:1000px}</style>\
<script>window.atParse=[innerWidth,innerHeight,devicePixelRatio]</script><main></main>";

const WINDOW_METRICS: &str = "[atParse, innerWidth, innerHeight, outerWidth, outerHeight, \
devicePixelRatio, matchMedia('(max-width: 800px)').matches]";

fn page_url() -> String {
    format!("data:text/html;base64,{}", BASE64_STANDARD.encode(PAGE))
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "moli fetch failed: stdout_bytes={}\nstderr={}",
        output.stdout.len(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn window_metrics(url: &str, args: &[&str]) -> Result<Value> {
    let mut cli_args = args.to_vec();
    cli_args.extend(["--eval", WINDOW_METRICS]);
    let output = run_fetch_cli_without_dump_with_args(url, &cli_args)?;
    assert_success(&output);
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn png_size(output: &Output) -> (u32, u32) {
    assert_success(output);
    assert!(output.stdout.starts_with(b"\x89PNG\r\n\x1a\n"));
    let dimension =
        |offset: usize| u32::from_be_bytes(output.stdout[offset..offset + 4].try_into().unwrap());
    (dimension(16), dimension(20))
}

#[test]
fn viewport_flags_size_the_window_before_page_scripts_run() -> Result<()> {
    let url = page_url();
    assert_eq!(
        window_metrics(
            &url,
            &["--window-size=800,600", "--force-device-scale-factor=2"]
        )?,
        json!([[800, 600, 2], 800, 600, 800, 600, 2, true])
    );
    assert_eq!(
        window_metrics(&url, &[])?,
        json!([[1920, 1080, 1], 1920, 1080, 1920, 1080, 1, false])
    );
    Ok(())
}

#[test]
fn viewport_flags_survive_a_followed_navigation() -> Result<()> {
    let runtime = fixture_runtime()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let url = format!("http://{}/", listener.local_addr()?);
    let app = Router::new()
        .route(
            "/",
            get(|| async { Html("<script>location.replace('/next')</script>") }),
        )
        .route("/next", get(|| async { Html(PAGE) }));
    let server = runtime.spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("viewport fixture should serve");
    });
    let metrics = window_metrics(
        &url,
        &["--viewport", "800x600", "--force-device-scale-factor", "2"],
    );
    server.abort();
    assert_eq!(
        metrics?,
        json!([[800, 600, 2], 800, 600, 800, 600, 2, true])
    );
    Ok(())
}

#[test]
fn quirks_iframe_percentage_height_centers_the_inline_block_content() -> Result<()> {
    const CONTENT: &str = r#"<style>
      body { margin: 1px; overflow: hidden; }
      .row { padding: 3px; border: 2px solid transparent; }
      .box { display: inline-block; height: 100%; }
      .label { position: relative; top: 7px; height: 86px; }
    </style>
    <div class="row"><div class="box"><div class="label">Label</div></div></div>"#;
    let runtime = fixture_runtime()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let url = format!("http://{}/", listener.local_addr()?);
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html><iframe width="288" height="102" src="/quirks"></iframe>
                    <iframe width="288" height="102" src="/standards"></iframe>"#,
                )
            }),
        )
        .route("/quirks", get(|| async { Html(CONTENT) }))
        .route(
            "/standards",
            get(|| async { Html(format!("<!doctype html>{CONTENT}")) }),
        );
    let server = runtime.spawn(async move { axum::serve(listener, app).await });
    let output = run_fetch_cli_without_dump_with_args(
        &url,
        &[
            "--realtime",
            "--wait",
            "load",
            "--eval",
            r#"Array.from(document.querySelectorAll('iframe'), frame => {
                const doc = frame.contentDocument;
                const box = doc.querySelector('.box').getBoundingClientRect();
                const label = doc.querySelector('.label').getBoundingClientRect();
                return [doc.compatMode, box.height,
                    label.y + label.height / 2 - box.y - box.height / 2];
            })"#,
        ],
    );
    server.abort();
    let output = output?;
    assert_success(&output);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout)?,
        json!([["BackCompat", 100, 0], ["CSS1Compat", 86, 7]])
    );
    Ok(())
}

#[test]
fn quirks_percentage_heights_are_separate_from_inset_and_stretch_constraints() -> Result<()> {
    const CONTENT: &str = r#"<style>
      html, body { margin: 0; }
      #ancestor { width: 200px; height: 100px; }
      .wrapper { padding: 3px; border: 2px solid; font: 0/0 sans-serif; }
      .probe > div { height: 20px; }
      .inline { display: inline-block; vertical-align: top; }
    </style>
    <div id="ancestor">
      <div class="wrapper"><div class="probe" style="height: 50%"><div></div></div></div>
      <div class="wrapper"><div class="probe" style="height: calc(50% + 5px)"><div></div></div></div>
      <div class="wrapper"><div class="probe" style="min-height: 50%"><div></div></div></div>
      <div class="wrapper"><div class="probe" style="max-height: 10%"><div></div></div></div>
      <div class="wrapper"><div class="probe" style="height: stretch"><div></div></div></div>
      <div class="wrapper"><div class="probe" style="position: relative; top: 50%"><div></div></div></div>
      <div class="wrapper"><div class="probe inline" style="height: 50%"><div></div></div></div>
      <div class="wrapper"><div class="probe inline" style="position: relative; top: 50%"><div></div></div></div>
    </div>"#;
    const PROBE: &str = r#"(() => {
        function measure(ancestor) {
            return Array.from(ancestor.querySelectorAll('.probe'), child => {
                const rect = child.getBoundingClientRect();
                return [rect.top - child.parentElement.getBoundingClientRect().top, rect.height];
            });
        }
        const ancestor = document.getElementById('ancestor');
        const initial = measure(ancestor);
        ancestor.style.height = '160px';
        const updated = measure(ancestor);
        const fresh = ancestor.cloneNode(true);
        fresh.removeAttribute('id');
        fresh.style.width = '200px';
        document.body.append(fresh);
        return [document.compatMode, initial, updated, measure(fresh)];
    })()"#;
    for (doctype, mode, initial, updated) in [
        (
            "",
            "BackCompat",
            [50, 55, 50, 10, 20, 20, 50, 20],
            [80, 85, 80, 16, 20, 20, 80, 20],
        ),
        ("<!doctype html>", "CSS1Compat", [20; 8], [20; 8]),
    ] {
        let url = format!(
            "data:text/html;base64,{}",
            BASE64_STANDARD.encode(format!("{doctype}{CONTENT}")),
        );
        let output = run_fetch_cli_without_dump_with_args(
            &url,
            &["--realtime", "--wait", "load", "--eval", PROBE],
        )?;
        assert_success(&output);
        let expected = |heights: [i32; 8]| heights.map(|height| [5, height]);
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout)?,
            json!([
                mode,
                expected(initial),
                expected(updated),
                expected(updated)
            ]),
        );
    }
    Ok(())
}

#[test]
fn captioned_table_keeps_auto_inset_static_positions_in_flow_order() -> Result<()> {
    const CONTENT: &str = r#"<!doctype html><style>
      html, body { margin: 0; }
      #table { display: table; position: relative; width: 160px; border: 5px solid;
               padding: 4px; border-spacing: 3px; }
      #caption { display: table-caption; height: 14px; }
      #row { display: table-row; }
      #cell { display: table-cell; padding: 3px; font: 16px/24px monospace; }
      .absolute { position: absolute; width: 5px; height: 5px; }
    </style>
    <div id="table"><div id="before" class="absolute"></div><div id="caption"></div>
      <div id="row"><div id="cell"><span id="text">AB</span><span id="inline" class="absolute"></span></div></div>
      <div id="after" class="absolute"></div>
    </div>"#;
    let url = format!("data:text/html;base64,{}", BASE64_STANDARD.encode(CONTENT));
    let output = run_fetch_cli_without_dump_with_args(
        &url,
        &[
            "--realtime",
            "--wait",
            "load",
            "--eval",
            r#"(() => {
                const rect = id => document.getElementById(id).getBoundingClientRect();
                const row = rect('row'), cell = rect('cell'), text = rect('text');
                const before = rect('before'), after = rect('after'), inline = rect('inline');
                return [before.left - row.left, before.top - row.top,
                        after.left - row.left, after.top - row.bottom,
                        Math.abs(inline.left - text.right) < 0.1, inline.top - cell.top];
            })()"#,
        ],
    )?;
    assert_success(&output);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout)?,
        json!([0, -3, 0, 3, true, 3]),
    );
    Ok(())
}

#[test]
fn relative_inset_uses_a_definite_aspect_ratio_height() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><style>
          html, body { margin: 0; font: 0/0 sans-serif }
          #inline { display: inline-block; width: 200px; vertical-align: top }
          #inline, #caption { aspect-ratio: 2; min-height: 0 }
          .child { display: inline-block; width: 20px; height: 20px;
                   position: relative; top: 50%; vertical-align: top }
          table { width: 200px; border-spacing: 0 }
        </style>
        <div id="inline"><div class="child"></div></div>
        <table><caption id="caption"><span class="child"></span></caption><tr><td></td></tr></table>"#,
        r#"['inline', 'caption'].map(id => {
            const box = document.getElementById(id);
            const rect = box.getBoundingClientRect();
            return [rect.width, rect.height, box.firstElementChild.getBoundingClientRect().top - rect.top];
        })"#,
    )?;
    assert_eq!(geometry, json!([[200, 100, 50], [200, 100, 50]]));
    Ok(())
}

#[test]
fn quirks_table_cell_percentage_height_follows_the_child_layout_path() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<style>
          html, body { margin: 0; font: 0/0 sans-serif }
          table { border-spacing: 0 }
          td { height: 100px; padding: 0; vertical-align: top }
          .probe { height: 50% }
          .content { height: 20px }
          .atomic { display: inline-block; width: 40px; vertical-align: top }
          .float { float: left; width: 40px }
        </style><table><tr>
          <td><div><div class="probe"><div class="content"></div></div></div></td>
          <td><div style="height:60px"><div class="probe"><div class="content"></div></div></div></td>
          <td><div class="probe"><div class="content"></div></div></td>
          <td><div><span class="probe" style="display:inline-block;vertical-align:top"><div class="content"></div></span></div></td>
          <td><div class="atomic"><div class="probe"><div class="content"></div></div></div></td>
          <td><div class="float"><div class="probe"><div class="content"></div></div></div><div style="width:40px;height:10px"></div></td>
        </tr></table>"#,
        r#"[document.compatMode, ...Array.from(document.querySelectorAll('.probe'),
            probe => probe.getBoundingClientRect().height)]"#,
    )?;
    assert_eq!(geometry, json!(["BackCompat", 20, 30, 50, 20, 50, 50]));
    Ok(())
}

#[test]
fn table_positioned_auto_width_uses_block_inline_and_flex_static_positions() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><style>
          html, body { margin: 0 }
          .table { display: table; position: relative; width: 200px; border-spacing: 0 }
          .cell { display: table-cell; font: 0/10px sans-serif }
          #prefix, .absolute i { display: inline-block; height: 10px; vertical-align: top }
          #prefix { width: 80px }
          .absolute { position: absolute }
          .absolute i { width: 50px }
          #wrapper { display: flow-root; width: 120px; margin-left: 80px }
          #prior { height: 10px }
          .flex { display: flex; width: 120px; height: 10px; margin-left: 80px;
                  justify-content: flex-start; align-items: flex-start }
          .reverse { flex-direction: column; flex-wrap: wrap-reverse }
        </style>
        <div class="table"><div class="cell"><span id="prefix"></span><span id="inline" class="absolute"><i></i><i></i><i></i><i></i><i></i></span></div></div>
        <div class="table"><div class="cell"><div id="wrapper"><div id="prior"></div><div id="block" class="absolute"><i></i><i></i><i></i><i></i><i></i></div></div></div></div>
        <div class="table"><div class="cell"><div class="flex"><div id="flex" class="absolute"><i></i><i></i><i></i><i></i><i></i></div></div></div></div>
        <div class="table"><div class="cell"><div class="flex" style="justify-content:center;align-items:safe center"><div id="centered" class="absolute"><i></i><i></i><i></i><i></i><i></i></div></div></div></div>
        <div class="table"><div class="cell"><div class="flex reverse" style="align-items:start"><div id="logical-start" class="absolute"><i></i><i></i><i></i><i></i><i></i></div></div></div></div>
        <div class="table"><div class="cell"><div class="flex reverse"><div id="flex-start" class="absolute"><i></i><i></i><i></i><i></i><i></i></div></div></div></div>"#,
        r#"(() => {
            function measure() {
                return ['inline', 'block', 'flex', 'centered', 'logical-start', 'flex-start'].map(id => {
                    const box = document.getElementById(id), rect = box.getBoundingClientRect();
                    const table = box.closest('.table').getBoundingClientRect();
                    return [rect.left - table.left, rect.top - table.top, rect.width, rect.height,
                            Array.from(box.children, item => item.getBoundingClientRect().top - rect.top)];
                });
            }
            const initial = measure();
            document.getElementById('prefix').style.width = '40px';
            for (const wrapper of document.querySelectorAll('#wrapper, .flex')) {
                wrapper.style.marginLeft = '40px';
                wrapper.style.width = '160px';
            }
            return [initial, measure()];
        })()"#,
    )?;
    assert_eq!(
        geometry,
        json!([
            [
                [80, 0, 120, 30, [0, 0, 10, 10, 20]],
                [80, 10, 120, 30, [0, 0, 10, 10, 20]],
                [80, 0, 120, 30, [0, 0, 10, 10, 20]],
                [80, -10, 120, 30, [0, 0, 10, 10, 20]],
                [80, 0, 120, 30, [0, 0, 10, 10, 20]],
                [0, 0, 200, 20, [0, 0, 0, 0, 10]]
            ],
            [
                [40, 0, 160, 20, [0, 0, 0, 10, 10]],
                [40, 10, 160, 20, [0, 0, 0, 10, 10]],
                [40, 0, 160, 20, [0, 0, 0, 10, 10]],
                [40, -5, 160, 20, [0, 0, 0, 10, 10]],
                [40, 0, 160, 20, [0, 0, 0, 10, 10]],
                [0, 0, 200, 20, [0, 0, 0, 0, 10]]
            ]
        ]),
    );
    Ok(())
}

#[test]
fn positioned_flex_uses_explicit_safe_alignment_in_its_actual_containing_block() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><style>
          body { margin: 0 }
          .table { position: relative; display: table; width: 200px; border-spacing: 0; margin-bottom: 60px }
          .cell { display: table-cell; vertical-align: top }
          .flex { display: flex; width: 200px; height: 20px; align-items: start }
          .abs { position: absolute; width: 10px; height: 40px }
          .safe { align-self: safe center }
          .unsafe { align-self: unsafe center }
          .parent-safe { align-items: safe center }
          .taller .flex { margin: 40px 0 60px }
          .rtl { flex-direction: column; direction: rtl; width: 20px; height: 60px }
          .rtl .abs { width: 40px; height: 10px }
          .reverse { flex-wrap: wrap-reverse }
          .positioned { position: relative }
        </style>
        <div class="table"><div class="cell"><div class="flex"><div class="abs safe"></div></div></div></div>
        <div class="table"><div class="cell"><div class="flex"><div class="abs unsafe"></div></div></div></div>
        <div class="table"><div class="cell"><div class="flex parent-safe"><div class="abs"></div></div></div></div>
        <div class="table taller"><div class="cell"><div class="flex"><div class="abs safe"></div></div></div></div>
        <div class="table"><div class="cell"><div class="flex reverse"><div class="abs safe"></div></div></div></div>
        <div class="table"><div class="cell"><div class="flex rtl"><div class="abs safe"></div></div></div></div>
        <div class="flex positioned parent-safe"><div class="abs"></div></div>
        <div class="flex positioned rtl"><div class="abs safe"></div></div>"#,
        r#"Array.from(document.querySelectorAll('.abs'), box => {
            const rect = box.getBoundingClientRect(), flex = box.parentElement.getBoundingClientRect();
            return [rect.x - flex.x, rect.y - flex.y];
        })"#,
    )?;
    assert_eq!(
        geometry,
        json!([
            [0, 0],
            [0, -10],
            [0, -10],
            [0, -10],
            [0, 0],
            [0, 0],
            [0, -10],
            [-20, 0]
        ])
    );
    Ok(())
}

#[test]
fn positioned_vertical_block_children_follow_the_preceding_margin_box() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><style>
          body { margin: 0 }
          .owner { position: relative; display: flow-root; width: 200px; height: 160px }
          .flow { display: flow-root; width: 140px; height: 100px; padding: 5px 7px 11px 13px;
                  border: 3px solid; margin: 4px; writing-mode: vertical-rl }
          .prior { width: 40px; height: 40px; margin: 2px 6px 8px 10px }
          .abs { position: absolute; width: 30px; height: 20px; margin: 3px 4px 5px 6px }
          .direct { position: relative }
          .rtl { direction: rtl }
          .lr { writing-mode: vertical-lr }
        </style>
        <div class="owner"><div class="flow"><div class="prior" style="position:relative;left:8px;top:-3px"></div><div class="abs"></div></div></div>
        <div class="owner"><div class="flow direct"><div class="prior"></div><div class="abs"></div></div></div>
        <div class="owner"><div class="flow rtl"><div class="prior"></div><div class="abs"></div></div></div>
        <div class="owner"><div class="flow direct rtl"><div class="prior"></div><div class="abs"></div></div></div>
        <div class="owner"><div class="flow lr"><div class="prior"></div><div class="abs"></div></div></div>
        <div class="owner"><div class="flow direct lr"><div class="prior"></div><div class="abs"></div></div></div>"#,
        r#"Array.from(document.querySelectorAll('.flow'), flow => {
            const owner = flow.getBoundingClientRect();
            return Array.from(flow.children, box => {
                const r = box.getBoundingClientRect();
                return [r.x - owner.x, r.y - owner.y, r.width, r.height];
            });
        })"#,
    )?;
    assert_eq!(
        geometry,
        json!([
            [[118, 7, 40, 40], [66, 11, 30, 20]],
            [[110, 10, 40, 40], [66, 11, 30, 20]],
            [[110, 60, 40, 40], [66, 83, 30, 20]],
            [[110, 60, 40, 40], [66, 83, 30, 20]],
            [[26, 10, 40, 40], [78, 11, 30, 20]],
            [[26, 10, 40, 40], [78, 11, 30, 20]]
        ])
    );
    Ok(())
}

#[test]
fn positioned_inline_containing_block_uses_first_and_last_padding_edges() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><style>
          html, body { margin: 0; font: 0/16px sans-serif }
          #owner { width: 180px }
          i { display: inline-block; height: 16px; vertical-align: top }
          #cb { position: relative; margin: 0 10px; padding: 2px 6px; border: 3px solid }
          #fill { position: absolute; inset: 0; background: red }
        </style>
        <div id="owner"><i style="width:30px"></i><span id="cb"><i style="width:90px"></i><br><i style="width:100px"></i><span id="fill"></span></span></div>"#,
        r#"(() => {
            const fill = document.getElementById('fill'), cb = document.getElementById('cb');
            const read = element => Array.from(element.getClientRects(), r => [r.x, r.y, r.width, r.height]);
            const rect = fill.getBoundingClientRect();
            return [read(cb), read(fill), document.elementFromPoint(rect.x + 1, rect.y + 1) === fill,
                    document.getElementById('owner').scrollWidth];
        })()"#,
    )?;
    assert_eq!(
        geometry,
        json!([
            [[40, 3, 99, 10], [0, 19, 109, 10]],
            [[43, 6, 63, 20]],
            true,
            180
        ])
    );
    Ok(())
}

#[test]
fn positioned_fixed_descendant_reads_its_absolute_ancestor_after_placement() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><style>
          html, body { margin: 0; font: 0/10px sans-serif }
          .prefix { display: inline-block; width: 60px; height: 10px; vertical-align: top }
          .absolute { position: absolute; left: 30px; top: 40px; width: 160px; height: 30px; order: 2 }
          .fixed { position: fixed; width: 20px; height: 10px; order: -1; background: red }
          #transform { display: flex; transform: translate(0); margin-left: 200px; width: 200px; height: 120px }
        </style>
        <div class="absolute"><span class="prefix"></span><span class="fixed"></span></div>
        <div id="transform"><div class="absolute"><span class="prefix"></span><span class="fixed"></span></div></div>"#,
        r#"(() => {
            const read = () => Array.from(document.querySelectorAll('.fixed'), node => {
                const r = node.getBoundingClientRect();
                return [r.x, r.y, r.width, r.height, document.elementFromPoint(r.x + 1, r.y + 1) === node];
            });
            const initial = read();
            for (const prefix of document.querySelectorAll('.prefix')) prefix.style.width = '80px';
            return [initial, read()];
        })()"#,
    )?;
    assert_eq!(
        geometry,
        json!([
            [[90, 40, 20, 10, true], [290, 40, 20, 10, true]],
            [[110, 40, 20, 10, true], [310, 40, 20, 10, true]]
        ])
    );
    Ok(())
}

#[test]
fn positioned_fixed_descendant_uses_the_iframe_viewport() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><iframe id="frame" width="180" height="80" srcdoc="<!doctype html>
        <style>
          body { margin: 0; font: 0/10px sans-serif }
          #absolute { position: absolute; left: 30px; top: 20px; width: 140px }
          i { display: inline-block; width: 60px; height: 10px; vertical-align: top }
          #fixed { position: fixed; width: 20px; height: 10px }
        </style><div id='absolute'><i></i><span id='fixed'></span></div>"></iframe>"#,
        r#"(() => {
            const element = document.getElementById('frame').contentDocument.getElementById('fixed');
            const rect = element.getBoundingClientRect();
            return [rect.x, rect.y, rect.width, rect.height];
        })()"#,
    )?;
    assert_eq!(geometry, json!([90, 20, 20, 10]));
    Ok(())
}

#[test]
fn positioned_inline_anchor_survives_pdf_pagination_relayout() -> Result<()> {
    let markup = r#"<!doctype html><style>
      body { margin: 0; font: 0/16px sans-serif }
      aside { height: 60px }
      section { position: relative; break-before: page; margin-top: -8px; height: 60px }
      i { display: inline-block; width: 80px; height: 16px; vertical-align: top }
      span { position: absolute; background: red; width: 20px; height: 16px }
    </style><aside>first</aside><section><i></i><span></span></section>"#;
    let url = format!("data:text/html;base64,{}", BASE64_STANDARD.encode(markup));
    let output =
        run_fetch_cli_with_dump_and_args(&url, "pdf", &["--realtime", "--viewport", "320x240"])?;
    assert_success(&output);
    let pdf = lopdf::Document::load_mem(&output.stdout)?;
    let pages = pdf.get_pages();
    assert_eq!(pages.len(), 2);
    let paint = lopdf::content::Content::decode(&pdf.get_page_content(pages[&2]))?;
    let red = paint
        .operations
        .iter()
        .position(|op| {
            op.operator == "rg"
                && op.operands.len() == 3
                && op
                    .operands
                    .iter()
                    .zip([1.0, 0.0, 0.0])
                    .all(|(component, expected)| {
                        component.as_float().is_ok_and(|value| value == expected)
                    })
        })
        .expect("second page paints the positioned red box");
    let matrix = paint.operations[..red]
        .iter()
        .rev()
        .find(|op| op.operator == "cm")
        .expect("positioned fill has a page transform");
    let transform = matrix
        .operands
        .iter()
        .map(|operand| operand.as_float())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let [a, b, c, d, e, f] = transform[..] else {
        panic!("invalid PDF page transform {transform:?}");
    };
    let points = paint.operations[red + 1..]
        .iter()
        .take_while(|op| !matches!(op.operator.as_str(), "f" | "f*" | "rg"))
        .filter(|op| matches!(op.operator.as_str(), "m" | "l"))
        .map(|op| {
            let x = op.operands[0].as_float()?;
            let y = op.operands[1].as_float()?;
            Ok([a * x + c * y + e, b * x + d * y + f])
        })
        .collect::<std::result::Result<Vec<_>, lopdf::Error>>()?;
    // The paint is 15 × 12 pt at an 80 CSS px offset from the content's
    // left edge. Its top edge sits on the second page's top margin.
    let expected = [
        [88.346, 763.654],
        [103.346, 763.654],
        [103.346, 751.654],
        [88.346, 751.654],
    ];
    assert_eq!(points.len(), expected.len(), "{points:?}");
    for (actual, expected) in points.iter().zip(expected) {
        assert!(
            (actual[0] - expected[0]).abs() < 0.01 && (actual[1] - expected[1]).abs() < 0.01,
            "expected {expected:?}, got {actual:?}"
        );
    }
    Ok(())
}

#[test]
fn positioned_grid_children_use_tracks_only_when_grid_is_the_containing_block() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><style>
          body { margin: 0 }
          .grid { display: grid; width: 200px; height: 80px;
                  grid-template-columns: 80px 120px; grid-template-rows: 30px 50px }
          #native, #owner { position: relative }
          #owner { width: 240px; padding-left: 40px }
          .static { justify-items: end; align-items: end }
          #area, #hoisted { position: absolute; grid-column: 2; grid-row: 2 }
          #area { inset: 0 }
          #hoisted { width: 20px; height: 10px }
        </style>
        <div class="grid" id="native"><div id="area"></div></div>
        <div id="owner"><div class="grid static"><div id="hoisted"></div></div></div>"#,
        r#"['area', 'hoisted'].map(id => {
            const r = document.getElementById(id).getBoundingClientRect();
            return [r.x, r.y, r.width, r.height];
        })"#,
    )?;
    assert_eq!(geometry, json!([[80, 30, 120, 50], [220, 150, 20, 10]]));
    Ok(())
}

#[test]
fn positioned_inline_containing_block_respects_rtl_start_and_end() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><style>
          html, body { margin: 0; font: 0/16px sans-serif }
          #owner { width: 180px; direction: rtl }
          i { display: inline-block; height: 16px; vertical-align: top }
          #cb { position: relative }
          #fill { position: absolute; inset: 0; background: red }
        </style>
        <div id="owner"><i style="width:30px"></i><span id="cb"><i style="width:90px"></i><br><i style="width:100px"></i><span id="fill"></span></span></div>"#,
        r#"['cb', 'fill'].map(id => Array.from(
            document.getElementById(id).getClientRects(), r => [r.x, r.y, r.width, r.height]))"#,
    )?;
    assert_eq!(
        geometry,
        json!([[[60, 8, 90, 0], [80, 24, 100, 0]], [[80, 8, 70, 16]]])
    );
    Ok(())
}

#[test]
fn relative_inset_changes_when_retained_height_becomes_definite_without_resizing() -> Result<()> {
    let geometry = realtime_layout_geometry(
        r#"<!doctype html><style>
          html, body { margin: 0; font: 0/0 sans-serif }
          #owner { display: inline-block; width: 200px; vertical-align: top }
          #child { display: inline-block; width: 20px; height: 100px; vertical-align: top;
                   position: relative; top: 50% }
        </style><div id="owner"><span id="child"></span></div>"#,
        r#"(() => {
            const owner = document.getElementById('owner'), child = document.getElementById('child');
            return ['auto', '100px', 'auto'].map(height => {
                owner.style.height = height;
                const rect = owner.getBoundingClientRect();
                return [rect.height, child.getBoundingClientRect().top - rect.top];
            });
        })()"#,
    )?;
    assert_eq!(geometry, json!([[100, 0], [100, 50], [100, 0]]));
    Ok(())
}

fn realtime_layout_geometry(markup: &str, expression: &str) -> Result<Value> {
    let url = format!("data:text/html;base64,{}", BASE64_STANDARD.encode(markup));
    let output = run_fetch_cli_without_dump_with_args(
        &url,
        &["--realtime", "--wait", "load", "--eval", expression],
    )?;
    assert_success(&output);
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[test]
fn screenshots_use_the_viewport_size_in_device_pixels() -> Result<()> {
    let url = page_url();
    let args = [
        "--layout",
        "--viewport",
        "300x200",
        "--force-device-scale-factor",
        "2",
    ];
    assert_eq!(
        png_size(&run_fetch_cli_with_dump_and_args(
            &url,
            "screenshot",
            &args
        )?),
        (600, 400)
    );
    assert_eq!(
        png_size(&run_fetch_cli_with_dump_and_args(
            &url,
            "screenshot_full",
            &args
        )?),
        (600, 2000)
    );
    assert_eq!(
        png_size(&run_fetch_cli_with_dump_and_args(
            "about:blank",
            "screenshot",
            &args
        )?),
        (600, 400)
    );
    Ok(())
}
