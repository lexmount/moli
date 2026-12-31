use super::*;

#[tokio::test(flavor = "current_thread")]
async fn grid_box_edges_share_used_values_without_changing_typed_om() {
    run_page_vm_async_test(async move {
        let mut page = page_with_size_fixture(
            r#"<div id=grid style="display:grid;width:300px;grid-template-columns:200px">
                 <div id=item style="padding:10% 5%;margin:4% 8%"></div>
               </div>"#,
        )?;
        page.vm_mut()
            .set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        let before = page.vm().layout_pass_observability_for_test().1;
        let values: serde_json::Value = serde_json::from_str(&page.vm_mut().eval(
            r#"
            const el = document.getElementById('item');
            const s = getComputedStyle(el);
            const map = el.computedStyleMap();
            JSON.stringify([
                [s.padding, s.paddingTop, s.paddingRight, s.paddingBlockStart, s.paddingInlineStart,
                 s.paddingBlock, s.getPropertyValue('padding-inline')],
                [s.margin, s.marginTop, s.marginRight, s.marginBlockStart, s.marginInlineStart,
                 s.getPropertyValue('margin-block'), s.marginInline],
                ['padding-top', 'padding-inline-start', 'margin-block-start', 'margin-right']
                    .map(name => [map.get(name).unit, map.get(name).value]),
                [String(map.get('padding')), String(map.get('margin-inline'))],
            ])"#,
        )?)?;
        assert_eq!(
            values,
            json!([
                ["20px 10px", "20px", "10px", "20px", "10px", "20px", "10px"],
                ["8px 16px", "8px", "16px", "8px", "16px", "8px", "16px"],
                [
                    ["percent", 10],
                    ["percent", 5],
                    ["percent", 4],
                    ["percent", 8]
                ],
                ["10% 5%", "8%"],
            ])
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, before + 1);
        assert_eq!(
            page.vm_mut().eval(
                r#"
            document.getElementById('grid').style.gridTemplateColumns = '100px';
            [s.paddingInlineStart, s.marginBlock, s.padding, s.margin].join('|')
        "#
            )?,
            "5px|4px|10px 5px|4px 8px"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, before + 2);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("Grid box edges should resolve against their grid area");
}

#[tokio::test(flavor = "current_thread")]
async fn grid_box_edges_follow_vertical_rtl_and_compress_after_resolution() {
    run_page_vm_async_test(async move {
        let mut page = page_with_size_fixture(
            r#"<div style="display:grid;writing-mode:vertical-rl;direction:rtl;
                           height:300px;grid-template-columns:200px;zoom:2">
                 <div id=item style="padding:2% 6px 8% 4%;margin:-5% 6px 8% 4%"></div>
                 <div id=equal style="grid-column:1;padding:10% 20px;margin:5% 10px 2%"></div>
               </div>"#,
        )?;
        let read = r#"(() => {
            const s = getComputedStyle(document.getElementById('item'));
            const e = getComputedStyle(document.getElementById('equal'));
            return [
                [s.padding, s.paddingBlock, s.paddingInline, s.paddingBlockEnd, s.paddingInlineStart],
                [s.margin, s.marginBlock, s.marginInline, s.marginBlockEnd, s.marginInlineEnd],
                [e.padding, e.margin],
            ];
        })()"#;
        assert_eq!(read_without_layout(&mut page, read)?, json!([
            ["2% 6px 8% 4%", "6px 4%", "8% 2%", "4%", "8%"],
            ["-5% 6px 8% 4%", "6px 4%", "8% -5%", "4%", "-5%"],
            ["10% 20px", "5% 10px 2%"],
        ]));
        publish_size_layout(&mut page)?;
        assert_eq!(read_without_layout(&mut page, read)?, json!([
            ["4px 6px 16px 8px", "6px 8px", "16px 4px", "8px", "16px"],
            ["-10px 6px 16px 8px", "6px 8px", "16px -10px", "8px", "-10px"],
            ["20px", "10px 10px 4px"],
        ]));
        Ok::<_, anyhow::Error>(())
    }).await.expect("Logical shorthands should follow the sampled writing mode");
}
