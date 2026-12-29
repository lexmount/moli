//! Original miniature DOCX packages. The numbering precedence, merged-cell
//! and revision cases follow the scenarios in Mammoth's body reader tests:
//! https://github.com/mwilliamson/mammoth.js/blob/master/test/docx/body-reader.tests.js
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

const NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

fn package(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (part, xml) in parts {
        zip.start_file(format!("word/{part}"), SimpleFileOptions::default())
            .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn convert(body: &str, parts: &[(&str, &str)]) -> String {
    let xml = format!(
        r#"<w:document xmlns:w="{NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{body}</w:body></w:document>"#
    );
    let mut entries = vec![("document.xml", xml.as_str())];
    entries.extend_from_slice(parts);
    let md = moli_document::markdown(&package(&entries)).unwrap();
    String::from_utf8(md).unwrap()
}

#[test]
fn heading_style_and_explicit_outline_survive_split_runs() {
    let styles = format!(
        r#"<w:styles xmlns:w="{NS}">
        <w:style w:styleId="Local"><w:basedOn w:val="Heading2"/></w:style>
    </w:styles>"#
    );
    let md = convert(
        r#"
        <w:p><w:pPr><w:pStyle w:val="Local"/></w:pPr>
        <w:r><w:t>Conver</w:t></w:r><w:r><w:t>sion</w:t></w:r></w:p>
        <w:p><w:pPr><w:pStyle w:val="Local"/><w:outlineLvl w:val="0"/></w:pPr>
        <w:r><w:t>Overview</w:t></w:r></w:p>
        <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>One</w:t></w:r>
        <w:del><w:r><w:delText>old</w:delText></w:r></w:del>
        <w:ins><w:r><w:t> and </w:t></w:r></w:ins>
        <w:r><w:rPr><w:i/><w:b w:val="off"/></w:rPr><w:t>two</w:t></w:r>
        <w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r></w:p>"#,
        &[("styles.xml", &styles)],
    );
    assert_eq!(md, "## Conversion\n\n# Overview\n\n**One** and *two*");
}

#[test]
fn direct_numbering_overrides_style_and_nested_lists_resume() {
    let styles = format!(
        r#"<w:styles xmlns:w="{NS}"><w:style w:styleId="Bullet">
        <w:pPr><w:numPr><w:numId w:val="3"/></w:numPr></w:pPr></w:style></w:styles>"#
    );
    let nums = format!(
        r#"<w:numbering xmlns:w="{NS}">
        <w:abstractNum w:abstractNumId="8">
          <w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:start w:val="3"/></w:lvl>
          <w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/></w:lvl>
        </w:abstractNum>
        <w:num w:numId="9"><w:abstractNumId w:val="8"/></w:num></w:numbering>"#
    );
    let mut body = String::new();
    for (depth, text) in [(0, "Red"), (1, "Rose"), (0, "Blue")] {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:pStyle w:val="Bullet"/><w:numPr>
            <w:ilvl w:val="{depth}"/><w:numId w:val="9"/></w:numPr></w:pPr>
            <w:r><w:t>{text}</w:t></w:r></w:p>"#
        ));
    }
    let md = convert(&body, &[("styles.xml", &styles), ("numbering.xml", &nums)]);
    assert_eq!(md, "3. Red\n   - Rose\n4. Blue");
}

#[test]
fn table_headers_escaping_breaks_and_deleted_rows_use_browser_formatting() {
    let md = convert(
        r#"<w:tbl>
       <w:tr><w:trPr><w:tblHeader/></w:trPr><w:tc><w:p><w:r><w:t>Label</w:t></w:r></w:p></w:tc></w:tr>
       <w:tr><w:trPr><w:del/></w:trPr><w:tc><w:p><w:r><w:t>omitted</w:t></w:r></w:p></w:tc></w:tr>
       <w:tr><w:tc><w:p><w:r><w:t>A|B</w:t><w:br/><w:t>C</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>"#,
        &[],
    );
    assert_eq!(md, "| Label |\n| --- |\n| A\\|B<br>C |");
}

#[test]
fn vertical_merges_require_matching_grid_spans() {
    for (span, merged) in [(2, true), (1, false)] {
        let md = convert(
            &format!(
                r#"<w:tbl>
          <w:tr><w:tc><w:tcPr><w:vMerge w:val="restart"/><w:gridSpan w:val="2"/></w:tcPr>
          <w:p><w:r><w:t>Merged</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>One</w:t></w:r></w:p></w:tc></w:tr>
          <w:tr><w:tc><w:tcPr><w:vMerge/><w:gridSpan w:val="{span}"/></w:tcPr><w:p/></w:tc>
          <w:tc><w:p><w:r><w:t>Two</w:t></w:r></w:p></w:tc></w:tr>
        </w:tbl>"#
            ),
            &[],
        );
        assert!(md.contains("colspan=\"2\""), "{md}");
        assert_eq!(md.contains("rowspan=\"2\""), merged, "{md}");
        assert!(md.contains("One") && md.contains("Two"), "{md}");
    }
}

#[test]
fn hyperlink_targets_are_metadata_and_unsafe_or_missing_relationships_keep_labels() {
    let md = convert(
        r#"<w:p>
        <w:hyperlink r:id="web"><w:r><w:t>Read</w:t></w:r></w:hyperlink>
        <w:r><w:t> or </w:t></w:r>
        <w:hyperlink r:id="file"><w:r><w:t>save</w:t></w:r></w:hyperlink>
        <w:hyperlink r:id="absent"><w:r><w:t> it</w:t></w:r></w:hyperlink>
        </w:p>"#,
        &[(
            "_rels/document.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="web" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.test/guide"/>
        <Relationship Id="file" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="file:///ignored.txt"/>
        </Relationships>"#,
        )],
    );
    assert_eq!(md, "[Read](https://example.test/guide) or save it");
}

#[test]
fn strict_namespace_and_arbitrary_prefix_are_supported() {
    let bytes = package(&[(
        "document.xml",
        r#"<a:document xmlns:a="http://purl.oclc.org/ooxml/wordprocessingml/main">
        <a:body><a:p><a:r><a:t>世界</a:t><a:br/><a:t>你好</a:t></a:r></a:p></a:body></a:document>"#,
    )]);
    let text = String::from_utf8(moli_document::markdown(&bytes).unwrap()).unwrap();
    assert!(
        text.starts_with("世界") && text.ends_with("\n你好"),
        "{text}"
    );
}

#[test]
fn malformed_parts_empty_documents_and_excess_depth_are_errors() {
    let deep = format!(
        r#"<w:document xmlns:w="{NS}">{}<w:p><w:r><w:t>body</w:t></w:r></w:p>{}</w:document>"#,
        "<w:sdt>".repeat(128),
        "</w:sdt>".repeat(128)
    );
    for input in [
        "<document/>",
        "<broken",
        &deep,
        &format!(r#"<w:document xmlns:w="{NS}"><w:p/></w:document>"#),
    ] {
        assert!(moli_document::markdown(&package(&[("document.xml", input)])).is_err());
    }
}

#[test]
fn skipped_list_levels_keep_siblings_and_respect_instance_start_and_disabled_numbering() {
    let nums = format!(
        r#"<w:numbering xmlns:w="{NS}">
        <w:abstractNum w:abstractNumId="8">
          <w:lvl w:ilvl="2"><w:numFmt w:val="decimal"/></w:lvl>
          <w:lvl w:ilvl="0"><w:numFmt w:val="none"/></w:lvl>
        </w:abstractNum>
        <w:num w:numId="9"><w:abstractNumId w:val="8"/>
          <w:lvlOverride w:ilvl="2"><w:startOverride w:val="7"/></w:lvlOverride>
        </w:num></w:numbering>"#
    );
    let mut body = String::new();
    for (level, text) in [(2, "Alpha"), (2, "Beta"), (0, "Plain")] {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:numPr>
          <w:ilvl w:val="{level}"/><w:numId w:val="9"/></w:numPr></w:pPr>
          <w:r><w:t>{text}</w:t></w:r></w:p>"#
        ));
    }
    assert_eq!(
        convert(&body, &[("numbering.xml", &nums)]),
        "7. Alpha\n8. Beta\n\nPlain"
    );
}

#[test]
fn anchors_are_local_to_the_document_and_note_separators_are_omitted() {
    let notes = format!(
        r#"<w:footnotes xmlns:w="{NS}">
        <w:footnote w:type="separator"><w:p><w:r><w:t>omit</w:t></w:r></w:p></w:footnote>
        <w:footnote><w:p><w:r><w:t>Note</w:t></w:r></w:p></w:footnote>
    </w:footnotes>"#
    );
    let md = convert(
        r#"<w:p><w:hyperlink w:anchor="ch1"><w:r><w:t>Go</w:t></w:r></w:hyperlink></w:p>
        <w:p><w:bookmarkStart w:name="ch1"/><w:r><w:t>Chapter</w:t></w:r></w:p>"#,
        &[("footnotes.xml", &notes)],
    );
    assert!(
        md.starts_with("[Go](#ch1)")
            && md.contains("id=\"ch1\"")
            && md.ends_with("Note")
            && !md.contains("omit"),
        "{md}"
    );
}

#[test]
fn adjacent_runs_share_emphasis_and_literal_markup_stays_text() {
    let md = convert(
        r#"<w:p>
        <w:r><w:rPr><w:b/></w:rPr><w:t>Con</w:t></w:r>
        <w:r><w:rPr><w:b/></w:rPr><w:t>tents</w:t></w:r>
        <w:r><w:t> &lt;b&gt;tag&lt;/b&gt;</w:t></w:r>
    </w:p>"#,
        &[],
    );
    assert!(
        md.starts_with("**Contents** ") && !md.contains("<b>"),
        "{md}"
    );
}

#[test]
fn notes_resolve_their_own_hyperlinks() {
    let notes = format!(
        r#"<w:footnotes xmlns:w="{NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
        <w:footnote><w:p><w:hyperlink r:id="ref"><w:r><w:t>Note</w:t></w:r></w:hyperlink></w:p></w:footnote>
    </w:footnotes>"#
    );
    let links = |path: &str| {
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="ref" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org/{path}"/>
        </Relationships>"#
        )
    };
    let md = convert(
        r#"<w:p><w:hyperlink r:id="ref"><w:r><w:t>Main</w:t></w:r></w:hyperlink></w:p>"#,
        &[
            ("footnotes.xml", &notes),
            ("_rels/document.xml.rels", &links("main")),
            ("_rels/footnotes.xml.rels", &links("note")),
        ],
    );
    assert_eq!(
        md,
        "[Main](https://example.org/main)\n\n[Note](https://example.org/note)"
    );
}

fn numbered(body: &str) -> String {
    let nums = format!(
        r#"<w:numbering xmlns:w="{NS}">
        <w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0">
            <w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/>
        </w:lvl></w:abstractNum>
        <w:num w:numId="22"><w:abstractNumId w:val="1"/></w:num>
        <w:num w:numId="23"><w:abstractNumId w:val="1"/></w:num></w:numbering>"#
    );
    convert(body, &[("numbering.xml", &nums)])
}

fn numbered_paragraph(id: u32, level: usize, name: &str, extra: &str) -> String {
    format!(
        r#"<w:p><w:pPr>{extra}<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{id}"/></w:numPr></w:pPr>
        <w:r><w:t>{name}</w:t></w:r></w:p>"#
    )
}

#[test]
fn numbering_resumes_by_instance_after_prose_and_other_lists() {
    let body = numbered_paragraph(22, 0, "One", "")
        + "<w:p><w:r><w:t>Details</w:t></w:r></w:p>"
        + &numbered_paragraph(22, 0, "Two", "")
        + &numbered_paragraph(23, 0, "New", "")
        + &numbered_paragraph(22, 0, "Three", "");
    assert_eq!(
        numbered(&body),
        "1. One\n\nDetails\n\n2. Two\n\n1. New\n\n3. Three"
    );
}

#[test]
fn block_wrappers_preserve_list_order_and_nesting() {
    let a = numbered_paragraph(22, 0, "A", "");
    let c = numbered_paragraph(22, 0, "C", "");
    for (open, close) in [
        ("<w:sdt><w:sdtContent>", "</w:sdtContent></w:sdt>"),
        ("<w:customXml>", "</w:customXml>"),
        ("<w:ins>", "</w:ins>"),
    ] {
        for (b, expected) in [
            (
                "<w:p><w:r><w:t>B</w:t></w:r></w:p>".to_owned(),
                "1. A\n\nB\n\n2. C",
            ),
            (numbered_paragraph(22, 0, "B", ""), "1. A\n2. B\n3. C"),
            (numbered_paragraph(22, 1, "B", ""), "1. A\n   - B\n2. C"),
        ] {
            let body = format!("{a}{open}{b}{close}{c}");
            assert_eq!(numbered(&body), expected, "{body}");
        }
    }
}

#[test]
fn wrapped_table_interrupts_the_list_and_keeps_cell_lists_separate() {
    let a = numbered_paragraph(22, 0, "A", "");
    let b = numbered_paragraph(22, 0, "B", "");
    let c = numbered_paragraph(22, 0, "C", "");
    let d = numbered_paragraph(22, 0, "D", "");
    let body = format!(
        "{a}<w:customXml><w:tbl><w:tr><w:tc>{b}</w:tc><w:tc>{c}</w:tc></w:tr></w:tbl></w:customXml>{d}"
    );
    assert_eq!(numbered(&body), "1. A\n\n2. B\n\n3. C\n\n4. D");
}

#[test]
fn numbering_does_not_turn_a_heading_into_a_list_item() {
    let heading = r#"<w:pStyle w:val="Heading1"/>"#;
    let body = numbered_paragraph(22, 0, "Results", heading)
        + &numbered_paragraph(22, 0, "Discussion", heading);
    assert_eq!(numbered(&body), "# 1\\. Results\n\n# 2\\. Discussion");
}

#[test]
fn textboxes_are_read_once_in_place_including_legacy_and_alternate_content() {
    let legacy = r#"<w:pict xmlns:v="urn:schemas-microsoft-com:vml"><v:shape><v:textbox><w:txbxContent>
       <w:p><w:r><w:t>Important</w:t></w:r></w:p>
       </w:txbxContent></v:textbox></v:shape></w:pict>"#;
    let alternate = format!(
        r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
        <mc:Choice Requires="wps"><w:drawing><wps:txbx><w:txbxContent>
        <w:p><w:r><w:t>Important</w:t></w:r></w:p></w:txbxContent></wps:txbx></w:drawing></mc:Choice>
        <mc:Fallback>{legacy}</mc:Fallback></mc:AlternateContent>"#
    );
    for drawing in [legacy, &alternate] {
        let body = format!(
            "<w:p><w:r><w:t>Before</w:t></w:r></w:p><w:p><w:r>{drawing}</w:r></w:p><w:p><w:r><w:t>After</w:t></w:r></w:p>"
        );
        assert_eq!(convert(&body, &[]), "Before\n\nImportant\n\nAfter");
    }
}

#[test]
fn nested_numbering_honors_level_restart_and_instance_starts() {
    for (restart, last) in [("", 3), (r#"<w:lvlRestart w:val="0"/>"#, 4)] {
        let nums = format!(
            r#"<w:numbering xmlns:w="{NS}">
            <w:abstractNum w:abstractNumId="1">
            <w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
            <w:lvl w:ilvl="1"><w:numFmt w:val="decimal"/>{restart}<w:lvlText w:val="%1.%2"/></w:lvl>
            </w:abstractNum><w:num w:numId="22"><w:abstractNumId w:val="1"/>
              <w:lvlOverride w:ilvl="1"><w:startOverride w:val="3"/></w:lvlOverride>
            </w:num></w:numbering>"#
        );
        let mut body = String::new();
        for (level, title) in [(0, "Intro"), (1, "First"), (0, "Results"), (1, "Next")] {
            let style = format!(r#"<w:pStyle w:val="Heading{}"/>"#, level + 1);
            body += &numbered_paragraph(22, level, title, &style);
        }
        assert_eq!(
            convert(&body, &[("numbering.xml", &nums)]),
            format!("# 1\\. Intro\n\n## 1\\.3 First\n\n# 2\\. Results\n\n## 2\\.{last} Next")
        );
    }
}
