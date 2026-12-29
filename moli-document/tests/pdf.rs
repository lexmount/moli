//! Build the bytes in memory to exercise the PDF decoder, tree and Markdown
//! writer together. Empty and partially tagged scenarios inspired by Chromium:
//! https://github.com/chromium/chromium/blob/main/components/pdf/renderer/pdf_accessibility_tree_builder_structure_unittest.cc
//! https://github.com/chromium/chromium/blob/main/components/pdf/renderer/pdf_accessibility_tree_browsertest.cc
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary, text_string};

fn fixture(
    pages: &[&str],
    structure: impl FnOnce(&mut Document, &[ObjectId]) -> Option<Dictionary>,
) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let root = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding"
    });
    let mut ids = Vec::new();
    for content in pages {
        let content = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        ids.push(doc.add_object(dictionary! {
            "Type"=>"Page", "Parent"=>root, "Contents"=>content, "StructParents"=>ids.len() as i64,
            "Resources"=>dictionary!{"Font" => dictionary!{"F" => font}}
        }));
    }
    doc.objects.insert(
        root,
        dictionary! {
            "Type"=>"Pages", "Count"=>ids.len() as i64,
            "MediaBox"=>vec![0.into(),0.into(),600.into(),800.into()],
            "Kids"=>ids.iter().copied().map(Object::Reference).collect::<Vec<_>>()
        }
        .into(),
    );
    let mut catalog = dictionary! {"Type"=>"Catalog", "Pages"=>root};
    if let Some(tree) = structure(&mut doc, &ids) {
        catalog.set("StructTreeRoot", doc.add_object(tree));
        catalog.set("MarkInfo", dictionary! {"Marked"=>true});
    }
    let catalog = doc.add_object(catalog);
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

fn extract(bytes: &[u8]) -> String {
    String::from_utf8(moli_document::markdown(bytes).unwrap()).unwrap()
}

fn fixture_font(doc: &mut Document) -> &mut Dictionary {
    doc.objects
        .values_mut()
        .filter_map(|object| object.as_dict_mut().ok())
        .find(|dict| dict.has_type(b"Font"))
        .unwrap()
}

fn tagged(content: &str, kids: Vec<Object>) -> String {
    extract(&fixture(&[content], |_, pages| {
        Some(dictionary! {
            "Type"=>"StructTreeRoot", "K"=>dictionary!{"S"=>"Document", "Pg"=>pages[0], "K"=>kids}
        })
    }))
}

fn element(role: &str, kid: impl Into<Object>) -> Object {
    dictionary! {"Type"=>"StructElem","S"=>role,"K"=>kid.into()}.into()
}

fn marked(id: i64, text: &str) -> String {
    format!(
        "/Span << /MCID {id} >> BDC BT /F 10 Tf 30 {} Td ({text}) Tj ET EMC\n",
        700 - id * 20
    )
}

#[test]
fn logical_order_beats_paint_order_and_role_map_supplies_heading() {
    let data = fixture(
        &[&(marked(4, "Body") + &marked(6, "Heading"))],
        |doc, ids| {
            let heading = doc.add_object(element("Chapter", 6));
            let kids = vec![heading.into(), element("P", 4), element("P", 4)];
            Some(dictionary! {
                "RoleMap"=>dictionary!{"Chapter"=>"H2"},
                "K"=>dictionary!{"Pg"=>ids[0],"S"=>"Document","K"=>kids}
            })
        },
    );
    assert_eq!(extract(&data), "## Heading\n\nBody");
}

#[test]
fn mcids_are_page_local_and_content_references_override_inherited_page() {
    let data = fixture(&[&marked(0, "First"), &marked(0, "Second")], |_, ids| {
        let other = dictionary! {"Type"=>"MCR","Pg"=>ids[1],"MCID"=>0};
        Some(dictionary! {"K"=>dictionary!{"Pg"=>ids[0],"S"=>"Document",
        "K"=>vec![element("H1",0),element("P",other)]}})
    });
    assert_eq!(extract(&data), "# First\n\nSecond");
}

#[test]
fn form_mcid_does_not_collide_with_page_mcid_and_form_uses_inherited_font() {
    let data = fixture(&[&(marked(0, "Body") + "q /Inset Do Q")], |doc, pages| {
        let form = doc.add_object(Stream::new(
            dictionary! {"Type"=>"XObject", "Subtype"=>"Form"},
            marked(0, "Inset").into_bytes(),
        ));
        let resources = doc
            .get_dictionary_mut(pages[0])
            .unwrap()
            .get_mut(b"Resources")
            .unwrap()
            .as_dict_mut()
            .unwrap();
        resources.set("XObject", dictionary! {"Inset"=>form});
        let mcr = dictionary! {"Type"=>"MCR","Pg"=>pages[0],"Stm"=>form,"MCID"=>0};
        Some(dictionary! {"K"=>vec![element("H1",mcr),element("P",0)]})
    });
    assert_eq!(extract(&data), "# Inset\n\nBody");
}

#[test]
fn partial_tags_keep_unassociated_text_once_and_ignore_artifacts() {
    let content = format!(
        "BT /F 11 Tf (Lead) Tj ET
        /Artifact BMC BT /F 11 Tf (Footer) Tj ET EMC
        {} BT /F 11 Tf (Gap) Tj ET {} BT /F 11 Tf (Tail) Tj ET",
        marked(0, "A"),
        marked(1, "B")
    );
    assert_eq!(
        tagged(&content, vec![element("H1", 0), element("P", 1)]),
        "Lead\n\n# A\n\nGap\n\nB\n\nTail"
    );
}

#[test]
fn marked_and_structure_actual_text_replace_descendants_once() {
    let replacement = dictionary! {"S"=>"P","ActualText"=>text_string("résumé"),"K"=>0};
    let content = format!(
        "{} /Span << /MCID 2 /ActualText (spoken) >> BDC
        BT /F 11 Tf (visible) Tj ET EMC",
        marked(0, "placeholder")
    );
    let figure = dictionary! {"S"=>"Figure","Alt"=>text_string("A pine tree")};
    assert_eq!(
        tagged(
            &content,
            vec![replacement.into(), element("P", 2), figure.into()]
        ),
        "résumé\n\nspoken\n\nA pine tree"
    );
}

#[test]
fn tagged_list_table_and_link_reuse_markdown_rules() {
    let texts = ["Bread", "Rice", "Name", "Count", "Apple", "4", "Info"];
    let content: String = texts
        .iter()
        .enumerate()
        .map(|(i, text)| marked(i as i64, text))
        .collect();
    let list = element(
        "L",
        vec![
            element("LI", element("LBody", 0)),
            element("LI", element("LBody", 1)),
        ],
    );
    let table = element(
        "Table",
        vec![
            element("TR", vec![element("TH", 2), element("TH", 3)]),
            element("TR", vec![element("TD", 4), element("TD", 5)]),
        ],
    );
    let link = dictionary! {"S"=>"Link","K"=>vec![6.into(),dictionary!{"Type"=>"OBJR",
    "Obj"=>dictionary!{"A"=>dictionary!{"S"=>"URI","URI"=>text_string("https://example.org/info")}}}.into()]};
    assert_eq!(
        tagged(&content, vec![list, table, element("P", link)]),
        "- Bread\n- Rice\n\n| Name | Count |\n| --- | --- |\n| Apple | 4 |\n\n[Info](https://example.org/info)"
    );
}

#[test]
fn untagged_or_empty_structure_uses_baselines_and_column_order() {
    let content = "BT /F 10 Tf 1 0 0 1 310 650 Tm (Right one) Tj
        1 0 0 1 30 638 Tm (left two) Tj
        1 0 0 1 30 650 Tm (Left one) Tj
        1 0 0 1 310 638 Tm (right two) Tj
        /F 20 Tf 1 0 0 1 30 720 Tm (Research) Tj ET";
    for structure in [None, Some(dictionary! {"K"=>Vec::<Object>::new()})] {
        assert_eq!(
            extract(&fixture(&[content], |_, _| structure)),
            "# Research\n\nLeft one left two\n\nRight one right two"
        );
    }
}

#[test]
fn transform_and_line_operators_preserve_paragraphs_and_word_spacing() {
    let data = fixture(
        &["q 2 0 0 2 0 0 cm BT /F 10 Tf 20 100 Td
        [(Snow) -220 (day)] TJ 12 TL (continued) ' -0 -30 Td (Next) Tj (.) Tj ET Q"],
        |_, _| None,
    );
    assert_eq!(extract(&data), "Snow day continued\n\nNext.");
}

#[test]
fn cyclic_structure_and_dangling_references_have_bounded_fallback() {
    let data = fixture(&[&marked(1, "Only once")], |doc, pages| {
        let node = doc.new_object_id();
        doc.objects.insert(
            node,
            dictionary! {"S"=>"Div","Pg"=>pages[0],"K"=>vec![node.into(), 15.into()]}.into(),
        );
        Some(dictionary! {"K"=>node})
    });
    assert_eq!(extract(&data), "Only once");
}

#[test]
fn brotli_compressed_page_content_extracts_as_text() {
    use std::io::Write;

    let data = fixture(&["BT /F 12 Tf (Shared Brotli) Tj ET"], |doc, pages| {
        let id = doc.get_page_contents(pages[0])[0];
        let stream = doc.get_object_mut(id).unwrap().as_stream_mut().unwrap();
        let mut encoder = brotlic::CompressorWriter::new(Vec::new());
        encoder.write_all(&stream.content).unwrap();
        stream.set_content(encoder.into_inner().unwrap());
        stream.dict.set("Filter", "BrotliDecode");
        None
    });
    assert_eq!(extract(&data), "Shared Brotli");
}

#[test]
fn textless_invalid_and_over_limit_inputs_are_errors() {
    for data in [
        fixture(&[""], |_, _| None),
        b"%PDF-broken".to_vec(),
        fixture(&vec![""; 1025], |_, _| None),
    ] {
        assert!(moli_document::markdown(&data).is_err());
    }
}

#[test]
fn painted_list_markers_and_numeric_rows_recover_structure_without_tags() {
    // Moli paints the marker after each item. The table is narrower than the
    // gutter between newspaper columns and has a repeating numeric column.
    let data = fixture(
        &[r"BT /F 12 Tf
        1 0 0 1 64 603 Tm (Ask Alice) Tj 1 0 0 1 54 603 Tm (\225) Tj
        1 0 0 1 64 589 Tm (Call Bob) Tj 1 0 0 1 54 589 Tm (\225) Tj
        1 0 0 1 36 562 Tm (Name) Tj 1 0 0 1 72 562 Tm (Score) Tj
        1 0 0 1 36 545 Tm (Ben) Tj 1 0 0 1 72 545 Tm (12) Tj
        1 0 0 1 36 528 Tm (Sam) Tj 1 0 0 1 72 528 Tm (8) Tj
        1 0 0 1 36 500 Tm (After the table) Tj ET"],
        |_, _| None,
    );
    assert_eq!(
        extract(&data),
        "- Ask Alice\n- Call Bob\n\n| Name | Score |\n| --- | --- |\n| Ben | 12 |\n| Sam | 8 |\n\nAfter the table"
    );
}

#[test]
fn unpositioned_text_objects_keep_their_boundaries_and_paint_order() {
    let data = fixture(
        &["BT /F 12 Tf (One) Tj ET BT /F 12 Tf (Two) Tj T* (Three) Tj ET"],
        |_, _| None,
    );
    assert_eq!(extract(&data), "One\n\nTwo\n\nThree");
}

#[test]
fn direct_page_tree_resources_are_inherited_and_child_entries_win() {
    let data = fixture(
        &["BT /F 10 Tf (Inherited) Tj ET", "BT /F 10 Tf (Own) Tj ET"],
        |doc, pages| {
            let first = doc.get_dictionary_mut(pages[0]).unwrap();
            let parent = first.get(b"Parent").unwrap().as_reference().unwrap();
            let resources = first.remove(b"Resources").unwrap();
            doc.get_dictionary_mut(parent)
                .unwrap()
                .set("Resources", resources);
            None
        },
    );
    assert_eq!(extract(&data), "Inherited\n\nOwn");
}

#[test]
fn gaps_in_a_partially_tagged_list_follow_the_preceding_item() {
    let content = format!(
        "BT /F 10 Tf (Intro) Tj ET {} BT /F 10 Tf (Between) Tj ET {}",
        marked(0, "Apples"),
        marked(1, "Oranges")
    );
    let list = element("L", vec![element("LI", 0), element("LI", 1)]);
    let text = tagged(&content, vec![list]);
    assert_eq!(text, "Intro\n\n- Apples\n\n  Between\n\n- Oranges");
}

#[test]
fn inline_tags_preserve_inter_word_spaces() {
    let content = "BT /F 10 Tf
        /Span << /MCID 0 >> BDC 1 0 0 1 10 120 Tm (Visit) Tj EMC
        /Span << /MCID 1 >> BDC 1 0 0 1 40 120 Tm (our) Tj EMC
        /Span << /MCID 2 >> BDC 1 0 0 1 60 120 Tm (site) Tj EMC ET";
    let kids = vec![0.into(), element("Strong", 1), 2.into()];
    assert_eq!(
        tagged(content, vec![element("P", kids)]),
        "Visit **our** site"
    );
}

// PDF.js issue 18090: the Layout and Table attributes are indirect entries
// in the same /A array. https://github.com/mozilla/pdf.js/blob/master/test/unit/struct_tree_spec.js
#[test]
fn table_spans_can_be_in_indirect_attribute_arrays() {
    let data = fixture(
        &[&(marked(0, "Quarter") + &marked(1, "Jan") + &marked(2, "Feb"))],
        |doc, pages| {
            let layout = doc.add_object(dictionary! {"O"=>"Layout","TextAlign"=>"Center"});
            let attrs = doc.add_object(dictionary! {"O"=>"Table","ColSpan"=>2});
            let cell = dictionary! {"S"=>"TH", "A"=>vec![layout.into(),attrs.into()], "K"=>0};
            let rows = vec![
                element("TR", cell),
                element("TR", vec![element("TD", 1), element("TD", 2)]),
            ];
            Some(dictionary! {"K"=>dictionary!{"Pg"=>pages[0],"S"=>"Table","K"=>rows}})
        },
    );
    let text = extract(&data);
    assert!(text.contains("colspan=\"2\""), "{text}");
    assert!(text.contains("Quarter") && text.contains("Jan") && text.contains("Feb"));
}

#[test]
fn ordered_list_uses_numbering_instead_of_printed_labels() {
    let content = marked(0, "1.") + &marked(1, "Pears") + &marked(2, "2.") + &marked(3, "Grapes");
    let items = vec![
        element("LI", vec![element("Lbl", 0), element("LBody", 1)]),
        element("LI", vec![element("Lbl", 2), element("LBody", 3)]),
    ];
    let list =
        dictionary! {"S"=>"L","K"=>items,"A"=>dictionary!{"O"=>"List","ListNumbering"=>"Decimal"}};
    assert_eq!(tagged(&content, vec![list.into()]), "1. Pears\n2. Grapes");
}

#[test]
fn actual_text_uses_the_first_glyph_position_and_keeps_the_original_advance() {
    for (content, expected) in [
        (
            "BT /F 10 Tf 30 700 Td /Span << /ActualText (fi) >> BDC (X) Tj EMC (eld) Tj ET",
            "field",
        ),
        (
            "/Span << /ActualText (Top) >> BDC BT /F 10 Tf 30 700 Td (ignored) Tj ET EMC
          BT /F 10 Tf 30 600 Td (Bottom) Tj ET",
            "Top\n\nBottom",
        ),
        (
            "BT /F 10 Tf 30 700 Td (pre) Tj /Span << /ActualText (fix) >> BDC
         (x) Tj (y) Tj EMC (ed) Tj ET",
            "prefixed",
        ),
    ] {
        assert_eq!(extract(&fixture(&[content], |_, _| None)), expected);
    }
}

#[test]
fn explicit_font_widths_keep_positioned_glyphs_together_in_both_paths() {
    let text = "/Span << /MCID 0 >> BDC BT /F 10 Tf
        1 0 0 1 30 700 Tm (W) Tj 1 0 0 1 39.44 700 Tm (W) Tj
        1 0 0 1 48.88 700 Tm (W) Tj 1 0 0 1 62 700 Tm (W) Tj ET EMC";
    for tagged in [true, false] {
        let data = fixture(&[text], |doc, pages| {
            let font = fixture_font(doc);
            font.set("FirstChar", 87);
            font.set("LastChar", 87);
            font.set("Widths", vec![944.into()]);
            tagged.then(|| dictionary! {"K"=>dictionary!{"S"=>"P","Pg"=>pages[0],"K"=>0}})
        });
        assert_eq!(extract(&data), "WWW W");
    }
}

#[test]
fn untagged_words_inside_a_paragraph_do_not_inherit_the_next_link() {
    let content = "BT /F 10 Tf 30 700 Td /Span << /MCID 0 >> BDC (Open ) Tj EMC
        (the ) Tj /Span << /MCID 1 >> BDC (guide) Tj EMC ET";
    let link = dictionary! {"S"=>"Link","K"=>vec![1.into(),dictionary!{"Type"=>"OBJR",
    "Obj"=>dictionary!{"A"=>dictionary!{"S"=>"URI","URI"=>text_string("https://example.org/guide")}}}.into()]};
    for (end, expected) in [
        (1.into(), "Open the guide"),
        (link.into(), "Open the [guide](https://example.org/guide)"),
    ] {
        assert_eq!(
            tagged(content, vec![element("P", vec![0.into(), end])]),
            expected
        );
    }
}

#[test]
fn a_chapter_label_is_part_of_the_heading() {
    let content = "BT /F 10 Tf 30 700 Td /Span << /MCID 0 >> BDC (Section 5. ) Tj EMC
        /Span << /MCID 1 >> BDC (Scope) Tj EMC ET";
    let heading = element("H2", vec![element("Lbl", 0), 1.into()]);
    assert_eq!(tagged(content, vec![heading]), "## Section 5. Scope");
}

#[test]
fn a_single_tagged_link_does_not_split_its_surrounding_sentence() {
    let content =
        "BT /F 10 Tf 30 700 Td (Read ) Tj /Span << /MCID 1 >> BDC (this) Tj EMC ( today.) Tj ET";
    let link = dictionary! {"S"=>"Link","K"=>1,"A"=>dictionary!{"S"=>"URI","URI"=>text_string("https://example.org/guide")}};
    assert_eq!(
        tagged(content, vec![element("P", link)]),
        "Read [this](https://example.org/guide) today."
    );
}

#[test]
fn actual_text_survives_nested_spans_without_duplicating_glyphs() {
    let content = "BT /F 10 Tf 30 700 Td /Span << /ActualText (field) >> BDC
        /Span << /ActualText (fi) >> BDC (f) Tj EMC (eld) Tj EMC (work) Tj ET";
    assert_eq!(extract(&fixture(&[content], |_, _| None)), "fieldwork");
}

#[test]
fn matching_baselines_on_separate_pages_do_not_join_a_paragraph() {
    let data = fixture(
        &[
            "BT /F 10 Tf 30 700 Td (End) Tj ET",
            "/P << /MCID 0 >> BDC BT /F 10 Tf 46 700 Td (Next) Tj ET EMC",
            "BT /F 10 Tf 67 700 Td (Last) Tj ET",
        ],
        |_, pages| Some(dictionary! {"K"=>dictionary!{"S"=>"P","Pg"=>pages[1],"K"=>0}}),
    );
    assert_eq!(extract(&data), "End\n\nNext\n\nLast");
}

#[test]
fn simple_font_uses_tounicode_before_encoding_with_per_code_fallback() {
    let data = fixture(&["BT /F 10 Tf <41744201> Tj ET"], |doc, _| {
        let map = doc.add_object(Stream::new(
            dictionary! {},
            b"begincmap
            1 begincodespacerange <00> <ff> endcodespacerange
            1 beginbfrange <70> <7f> <5e70> endbfrange
            1 beginbfchar <01> <00660069> endbfchar endcmap"
                .to_vec(),
        ));
        fixture_font(doc).set("ToUnicode", map);
        None
    });
    assert_eq!(extract(&data), "A年Bfi");
}

#[test]
fn identity_codes_use_the_declared_cid_collection_without_tounicode() {
    let data = fixture(&["BT /F 10 Tf <0cd40e8a07a0> Tj ET"], |doc, _| {
        let info = doc.add_object(dictionary! {
            "Registry"=>Object::string_literal("Adobe"),
            "Ordering"=>Object::string_literal("Japan1"),
            "Supplement"=>4
        });
        let cid = doc.add_object(
            dictionary! {"Type"=>"Font","Subtype"=>"CIDFontType2","CIDSystemInfo"=>info},
        );
        let font = fixture_font(doc);
        font.set("Subtype", "Type0");
        font.set("Encoding", "Identity-H");
        font.set("DescendantFonts", vec![cid.into()]);
        None
    });
    assert_eq!(extract(&data), "日本語");
}

#[test]
fn type1_assignments_restore_ligatures_but_do_not_override_an_explicit_encoding() {
    for explicit in [false, true] {
        let data = fixture(&["BT /F 10 Tf (oXce) Tj ET"], |doc, _| {
            let program = b"/Encoding 256 array
                0 1 255 { 1 index exch /.notdef put } for
                dup 88 /ffi put
                % dup 88 /B put
                readonly def
                dup 88 /Z put";
            let file = doc.add_object(Stream::new(
                dictionary! {"Length1"=>program.len() as i64},
                program.to_vec(),
            ));
            let font = fixture_font(doc);
            font.set("FontDescriptor", dictionary! {"FontFile"=>file});
            if !explicit {
                font.remove(b"Encoding");
            }
            None
        });
        assert_eq!(extract(&data), if explicit { "oXce" } else { "office" });
    }
}

#[test]
fn standard_font_metrics_keep_a_positioned_letter_after_the_previous_run() {
    let data = fixture(
        &["BT /F 1 Tf 10 0 0 10 20 50 Tm 0.029 Tc (at ) Tj
        0 Tc (c) Tj 1.508 0 Td (o) Tj ET"],
        |doc, _| {
            fixture_font(doc).set("BaseFont", "Times-Roman");
            None
        },
    );
    assert_eq!(extract(&data), "at co");
}

#[test]
fn nested_form_boxes_clip_hidden_runs_and_keep_visible_repetitions() {
    let data = fixture(
        &["q 0 1 -1 0 200 0 cm /Outer Do Q
        BT /F 10 Tf 20 300 Td (visible) Tj ET"],
        |doc, pages| {
            let inner = doc.add_object(Stream::new(
                dictionary! {
                    "Type"=>"XObject","Subtype"=>"Form",
                    "Matrix"=>vec![1.into(),0.into(),0.into(),1.into(),50.into(),0.into()],
                    "BBox"=>vec![0.into(),0.into(),200.into(),50.into()]
                },
                b"BT /F 10 Tf 10 20 Td (visible) Tj ET
            BT /F 10 Tf -5 30 Td (partial) Tj ET
            BT /F 10 Tf 100 20 Td (outside parent) Tj ET
            /Span << /ActualText (hidden) >> BDC
            BT /F 10 Tf 10 80 Td (outside child) Tj 0 -60 Td ET EMC"
                    .to_vec(),
            ));
            let outer = doc.add_object(Stream::new(
                dictionary! {
                    "Type"=>"XObject","Subtype"=>"Form",
                    "BBox"=>vec![0.into(),0.into(),100.into(),100.into()]
                },
                b"/Inner Do".to_vec(),
            ));
            doc.get_dictionary_mut(pages[0])
                .unwrap()
                .get_mut(b"Resources")
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("XObject", dictionary! {"Inner"=>inner,"Outer"=>outer});
            None
        },
    );
    let md = extract(&data);
    assert_eq!(md.matches("visible").count(), 2, "{md}");
    assert!(md.contains("partial"), "{md}");
    assert!(!md.contains("outside") && !md.contains("hidden"), "{md}");
}
