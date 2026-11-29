use super::{clean_output, run_moli, unique_temp_dir};
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use url::Url;

// A 1x1 PNG, so an image that loaded reports a natural width of 1.
const PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

const PAGE: &str = r#"<!doctype html>
<link rel="stylesheet" href="style/page.css">
<h1 id="title">Report</h1>
<img id="pixel" src="images/pixel.png">
<p id="script">script did not run</p>
<script src="scripts/page.js"></script>
<script type="module" src="scripts/module.js"></script>
"#;

const PAGE_PROBE: &str = "[document.getElementById('script').textContent, \
    getComputedStyle(document.getElementById('title')).color, \
    document.getElementById('pixel').naturalWidth].join('|')";

fn write_local_page() -> Result<Url> {
    let dir = unique_temp_dir("file-urls")?;
    for subdirectory in ["style", "images", "scripts"] {
        std::fs::create_dir_all(dir.join(subdirectory))?;
    }
    std::fs::write(dir.join("page.html"), PAGE)?;
    std::fs::write(
        dir.join("style/page.css"),
        "#title { color: rgb(1, 2, 3); }",
    )?;
    std::fs::write(dir.join("images/pixel.png"), PIXEL_PNG)?;
    std::fs::write(
        dir.join("scripts/page.js"),
        "document.getElementById('script').textContent = 'script ran';",
    )?;
    std::fs::write(
        dir.join("scripts/module.js"),
        "window.localModuleRan = true;",
    )?;
    Ok(Url::from_file_path(dir.join("page.html")).expect("temporary path is absolute"))
}

fn run_fetch_eval(url: &str, expression: &str, extra_args: &[&str]) -> Result<super::Output> {
    let mut args = vec![
        "moli",
        "fetch",
        "--log-level",
        "error",
        "--wait-until",
        "load",
        "--image",
        "--eval",
        expression,
    ];
    args.extend_from_slice(extra_args);
    args.push(url);
    run_moli(args)
}

#[test]
fn fetch_cli_file_policy_blocks_browser_navigation_with_web_security_disabled() -> Result<()> {
    let page = write_local_page()?;
    for option in ["--block-file-urls", "--block-host-file-access"] {
        let output = run_fetch_eval(
            page.as_str(),
            PAGE_PROBE,
            &[option, "--disable-web-security"],
        )?;
        assert!(!output.status.success());
        assert!(
            clean_output(&output.stderr).contains(
                "Navigation to a local file URL requires an explicitly granted browser capability."
            ),
            "{}",
            clean_output(&output.stderr)
        );
    }
    Ok(())
}

#[test]
fn fetch_cli_loads_a_file_document_with_relative_subresources() -> Result<()> {
    let page = write_local_page()?;
    let output = run_fetch_eval(page.as_str(), PAGE_PROBE, &[])?;

    assert!(output.status.success(), "{}", clean_output(&output.stderr));
    assert_eq!(clean_output(&output.stdout), "script ran|rgb(1, 2, 3)|1\n");
    Ok(())
}

#[test]
fn fetch_cli_file_font_from_data_stylesheet_uses_document_authority() -> Result<()> {
    let dir = unique_temp_dir("file-font")?;
    let font_path = dir.join("fixture.woff2");
    std::fs::write(
        &font_path,
        include_bytes!("../../../moli-layout/tests/fixtures/moli-ahem.woff2"),
    )?;
    let font = Url::from_file_path(font_path).expect("temporary path is absolute");
    let css = format!(
        r#"@font-face {{ font-family: FileFixture; src: url("{font}") format("woff2"); }}
        #probe {{ display: inline-block; font: 20px FileFixture; }}"#,
    );
    let stylesheet = BASE64_STANDARD.encode(css);
    let markup = format!(
        r#"<!doctype html><link rel="stylesheet" href="data:text/css;base64,{stylesheet}"><p id="probe">AAAA</p>"#,
    );
    let local_path = dir.join("page.html");
    std::fs::write(&local_path, &markup)?;
    let local_document = Url::from_file_path(local_path).expect("temporary path is absolute");
    let data_document = format!("data:text/html;base64,{}", BASE64_STANDARD.encode(markup));
    let probe = r#"(async () => {
        const text = document.getElementById('probe');
        void text.offsetWidth;
        await document.fonts.ready;
        const face = [...document.fonts].find(face => face.family === 'FileFixture');
        const width = face?.status === 'loaded' ? text.getBoundingClientRect().width : '';
        return [face?.status, width].join('|');
    })()"#;

    for (url, args, expected) in [
        (
            local_document.as_str(),
            &["--lazy", "--font"][..],
            "loaded|48\n",
        ),
        (
            data_document.as_str(),
            &["--lazy", "--font", "--disable-web-security"][..],
            "error|\n",
        ),
    ] {
        let output = run_fetch_eval(url, probe, args)?;
        assert!(output.status.success(), "{}", clean_output(&output.stderr));
        assert_eq!(clean_output(&output.stdout), expected);
    }
    Ok(())
}

#[test]
fn fetch_cli_local_links_and_location_keep_file_subresource_authority() -> Result<()> {
    let target = write_local_page()?;
    let initial = target.join("initial.html")?;
    std::fs::write(
        initial.to_file_path().expect("fixture is a file URL"),
        "<!doctype html><a href='page.html'>Open fixture</a>",
    )?;

    for expression in [
        "location.assign('page.html'); undefined",
        "document.querySelector('a').click(); undefined",
    ] {
        let output = run_fetch_eval(initial.as_str(), expression, &["--dump", "html"])?;
        assert!(output.status.success(), "{}", clean_output(&output.stderr));
        assert!(clean_output(&output.stdout).contains("script ran"));
    }
    Ok(())
}

#[test]
fn fetch_cli_local_get_form_keeps_file_subresource_authority() -> Result<()> {
    let target = write_local_page()?;
    let initial = target.join("form.html")?;
    std::fs::write(
        initial.to_file_path().expect("fixture is a file URL"),
        r#"<!doctype html><form action="page.html" method="get">
            <input name="source" value="form"><button>Submit</button></form>"#,
    )?;
    let script = target.join("scripts/page.js")?;
    std::fs::write(
        script.to_file_path().expect("fixture is a file URL"),
        "document.getElementById('script').textContent = 'submitted ' + location.search;",
    )?;
    let output = run_fetch_eval(
        initial.as_str(),
        "document.querySelector('button').click(); undefined",
        &["--dump", "html"],
    )?;

    assert!(output.status.success(), "{}", clean_output(&output.stderr));
    let markup = clean_output(&output.stdout);
    assert!(
        markup.contains(r#"<p id="script">submitted ?source=form</p>"#),
        "{markup}"
    );
    Ok(())
}

#[test]
fn fetch_cli_named_iframe_get_form_uses_document_file_authority() -> Result<()> {
    let dir = unique_temp_dir("file-form-target")?;
    let target_path = dir.join("next.html");
    std::fs::write(
        &target_path,
        r#"<!doctype html><p id="target-page">Loaded</p><script src="marker.js"></script>"#,
    )?;
    std::fs::write(
        dir.join("marker.js"),
        "parent.postMessage('submitted ' + location.search, '*');",
    )?;
    let target = Url::from_file_path(target_path).expect("temporary path is absolute");
    let markup = format!(
        r#"<!doctype html><iframe name="out"></iframe>
        <form action="{target}" target="out" method="get">
            <input name="source" value="form"><button>Submit</button></form>
        <script>
            addEventListener('message', event => {{ window.result = event.data; }});
            document.querySelector('form').addEventListener('formdata', () => {{ window.submitted = true; }});
            document.querySelector('button').click();
        </script>"#,
    );
    let page_path = dir.join("form.html");
    std::fs::write(&page_path, &markup)?;
    let local_page = Url::from_file_path(page_path).expect("temporary path is absolute");
    let data_page = format!("data:text/html;base64,{}", BASE64_STANDARD.encode(markup));
    let probe = r#"(() => {
        const target = document.querySelector('iframe').contentDocument?.getElementById('target-page');
        return [window.submitted, window.result ?? (target ? 'document loaded' : 'blocked')].join('|');
    })()"#;

    for (url, extra_args, expected) in [
        (
            local_page.as_str(),
            &[][..],
            "true|submitted ?source=form\n",
        ),
        (
            data_page.as_str(),
            &["--disable-web-security"][..],
            "true|blocked\n",
        ),
    ] {
        let mut args = vec![
            "moli",
            "fetch",
            "--log-level",
            "error",
            "--wait-until",
            "idle",
            "--eval",
            probe,
        ];
        args.extend_from_slice(extra_args);
        args.push(url);
        let output = run_moli(args)?;
        assert!(output.status.success(), "{}", clean_output(&output.stderr));
        assert_eq!(clean_output(&output.stdout), expected);
    }
    Ok(())
}

#[test]
fn fetch_cli_web_document_has_no_file_authority_with_web_security_disabled() -> Result<()> {
    let page = write_local_page()?;
    let pixel = page.join("images/pixel.png")?;
    let pixel_data_url = format!(
        "data:image/png;base64,{}",
        BASE64_STANDARD.encode(PIXEL_PNG)
    );
    // The data: image proves this document loads images at all, so a zero
    // width for the file image means it was refused rather than skipped.
    let web_document = format!(
        "data:text/html,<img id=\"control\" src=\"{pixel_data_url}\">\
         <img id=\"pixel\" src=\"{pixel}\"><script>\
         window.popup = window.open('{page}', 'local');\
         window.fetched = fetch('{pixel}').then(() => 'read', () => 'refused');\
         </script>"
    );
    // `--wait-until load` has settled both images; the popup needs a moment.
    let probe = "Promise.all([window.fetched, new Promise(resolve => setTimeout(resolve, 200))])\
        .then(([fetched]) => [\
            document.getElementById('control').naturalWidth,\
            document.getElementById('pixel').naturalWidth,\
            fetched,\
            (() => {\
                try {\
                    return window.popup.document.getElementById('title') ? 'popup read' : 'popup empty';\
                } catch (error) {\
                    return 'popup refused';\
                }\
            })(),\
        ].join('|'))";
    let output = run_fetch_eval(&web_document, probe, &["--disable-web-security"])?;

    assert!(output.status.success(), "{}", clean_output(&output.stderr));
    let result = clean_output(&output.stdout);
    assert!(result.starts_with("1|0|refused|popup "), "{result}");
    assert!(!result.contains("popup read"), "{result}");
    Ok(())
}

#[test]
fn fetch_cli_file_origin_filters_script_reads_and_accepts_the_developer_switch() -> Result<()> {
    let page = write_local_page()?;
    let probe = r#"(async () => {
        const outcomes = [];
        const read = async (operation) => {
            try { await operation(); outcomes.push('read'); }
            catch (error) { outcomes.push(error.name); }
        };
        await read(() => document.querySelector('link').sheet.cssRules);
        const canvas = document.createElement('canvas');
        const context = canvas.getContext('2d');
        context.drawImage(document.getElementById('pixel'), 0, 0);
        await read(() => context.getImageData(0, 0, 1, 1));
        await read(() => canvas.toDataURL());
        await read(async () => {
            const blob = await new Promise(resolve => canvas.toBlob(resolve));
            if (blob?.type !== 'image/png' || !blob.size) throw new Error('invalid PNG');
        });
        const copy = document.createElement('canvas');
        const copyContext = copy.getContext('2d');
        copyContext.drawImage(canvas, 0, 0);
        await read(() => copyContext.getImageData(0, 0, 1, 1));
        copy.width = copy.width;
        await read(() => copyContext.getImageData(0, 0, 1, 1));
        await read(async () => (await fetch('style/page.css')).text());
        await read(() => new Promise((resolve, reject) => {
            const request = new XMLHttpRequest();
            request.open('GET', 'style/page.css');
            request.onload = () => resolve(request.responseText);
            request.onerror = () => reject(new DOMException('Fixture read rejected', 'NetworkError'));
            request.send();
        }));
        outcomes.push(window.localModuleRan ? 'module' : 'no module');
        return outcomes.join('|');
    })()"#;
    for (args, expected) in [
        (
            &["--lazy"][..],
            "SecurityError|SecurityError|SecurityError|SecurityError|SecurityError|read|TypeError|NetworkError|no module\n",
        ),
        (
            &["--lazy", "--disable-web-security"][..],
            "read|read|read|read|read|read|read|read|module\n",
        ),
    ] {
        let output = run_fetch_eval(page.as_str(), probe, args)?;
        assert!(output.status.success(), "{}", clean_output(&output.stderr));
        assert_eq!(clean_output(&output.stdout), expected);
    }
    Ok(())
}

#[test]
fn fetch_cli_validates_file_policy_environment_even_with_flags() -> Result<()> {
    let page = write_local_page()?;
    let run = |name, value, flags: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_moli"))
            .args(["fetch", "--disable-web-security"])
            .args(flags)
            .arg(page.as_str())
            .env_remove("MOLI_BLOCK_FILE_URLS")
            .env_remove("MOLI_BLOCK_HOST_FILE_ACCESS")
            .env(name, value)
            .output()
    };
    for variable in ["MOLI_BLOCK_FILE_URLS", "MOLI_BLOCK_HOST_FILE_ACCESS"] {
        let blocked = run(variable, "1", &[])?;
        assert!(!blocked.status.success());
        assert!(clean_output(&blocked.stderr).contains("Navigation to a local file URL"));
        let invalid = run(variable, "not-a-boolean", &["--block-host-file-access"])?;
        assert!(!invalid.status.success());
        assert!(clean_output(&invalid.stderr).contains(variable));
    }
    Ok(())
}
