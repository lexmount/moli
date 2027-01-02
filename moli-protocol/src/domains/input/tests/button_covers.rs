use super::*;

async fn click(ctx: &mut TestContext, id: u64, (x, y): (i32, i32)) -> String {
    for (offset, kind) in ["mousePressed", "mouseReleased"].into_iter().enumerate() {
        let id = id + offset as u64;
        ctx.process_async(json!({
            "id": id,
            "method": "Input.dispatchMouseEvent",
            "params": { "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 }
        }))
        .await;
        ctx.expect_result(id, json!({}), None);
    }

    evaluate_string(ctx, "clicked.splice(0).join()").await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_button_over_the_page_takes_the_clicks() {
    let mut ctx = TestContext::new();
    with_loaded_document(
        &mut ctx,
        r#"<style>
            body { margin: 0 }
            #target { position: absolute; left: 100px; top: 100px; width: 100px; height: 40px }
            #cover { position: fixed; inset: 0; z-index: 39; border: 0; background: transparent }
        </style>
        <button id=target>go</button>
        <button id=cover></button>
        <script>
            window.clicked = [];
            document.addEventListener('click', event => clicked.push(event.target.id));
            window.cover = document.getElementById('cover');
        </script>"#,
    )
    .await;

    ctx.capture_fixture_layout(None).await;

    // Away from the center, where a button of zero size could still be hit.
    for (id, point) in [(80, (150, 10)), (90, (20, 100))] {
        assert_eq!(click(&mut ctx, id, point).await, "cover", "at {point:?}");
    }

    for (id, change, expected) in [
        (100, "''", "cover"),
        (110, "cover.style.pointerEvents = 'none'", "target"),
        (120, "cover.style.pointerEvents = ''", "cover"),
        (130, "cover.style.inset = '0 auto auto 0'", "target"),
        (140, "cover.style.inset = ''", "cover"),
        (150, "cover.remove(); ''", "target"),
    ] {
        evaluate_string(&mut ctx, change).await;
        ctx.capture_fixture_layout(None).await;

        assert_eq!(
            click(&mut ctx, id, (150, 120)).await,
            expected,
            "after {change}"
        );
    }
}
