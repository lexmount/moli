use super::*;

async fn object_id(ctx: &mut TestContext, id: u64, expression: &str) -> String {
    ctx.process_async(json!({
        "id": id, "method": "Runtime.evaluate", "params": { "expression": expression }
    }))
    .await;
    let response = ctx.take_response_by_id(id);
    response["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_else(|| panic!("{expression} should return an object: {response}"))
        .to_owned()
}

async fn on_object(
    ctx: &mut TestContext,
    id: u64,
    method: &str,
    object_id: &str,
) -> serde_json::Value {
    ctx.process_async(json!({
        "id": id, "method": method, "params": { "objectId": object_id }
    }))
    .await;
    ctx.take_response_by_id(id)
}

fn numbers(quad: &serde_json::Value) -> Vec<f64> {
    quad.as_array()
        .unwrap_or_else(|| panic!("expected a quad: {quad}"))
        .iter()
        .map(|number| number.as_f64().expect("quad coordinate"))
        .collect()
}

async fn scroll_to_shape(ctx: &mut TestContext, first_id: u64, object_id: &str) -> Vec<f64> {
    let scrolled = on_object(ctx, first_id, "DOM.scrollIntoViewIfNeeded", object_id).await;
    assert_eq!(scrolled["result"], json!({}), "{scrolled}");

    let quads = on_object(ctx, first_id + 1, "DOM.getContentQuads", object_id).await;
    numbers(&quads["result"]["quads"][0])
}

async fn click_centre(ctx: &mut TestContext, first_id: u64, quad: &[f64]) {
    let x = (quad[0] + quad[4]) / 2.0;
    let y = (quad[1] + quad[5]) / 2.0;

    for (id, event, buttons) in [
        (first_id, "mouseMoved", 0),
        (first_id + 1, "mousePressed", 1),
        (first_id + 2, "mouseReleased", 0),
    ] {
        ctx.process_async(json!({
            "id": id, "method": "Input.dispatchMouseEvent",
            "params": {
                "type": event, "x": x, "y": y,
                "button": "left", "buttons": buttons, "clickCount": 1
            }
        }))
        .await;
        ctx.expect_result(id, json!({}), None);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn svg_shapes_can_be_scrolled_to_and_clicked() {
    let mut ctx = TestContext::new_with_layout_policy(LayoutPolicy::Realtime);
    with_loaded_document(
        &mut ctx,
        r#"<html><body style='margin:0'>
        <div id='scroller' style='position:absolute;left:20px;top:10px;width:200px;height:100px;overflow:auto'>
          <div style='height:500px'></div>
          <svg width='100' height='100' style='display:block'>
            <circle id='shape' cx='50' cy='50' r='40'></circle>
          </svg>
          <div style='height:500px'></div>
        </div>
        <iframe id='frame' style='position:absolute;left:20px;top:150px;width:120px;height:60px;border:8px solid'></iframe>
        <script>
          window.clicks = [];
          const inner = frame.contentDocument;
          inner.body.style.margin = 0;
          inner.body.innerHTML = `<svg width='100' height='400' style='display:block'>
            <circle id='inner' cx='50' cy='300' r='20'></circle></svg>`;
          document.addEventListener('click', event => clicks.push(event.target.id));
        </script></body></html>"#,
    )
    .await;

    let shape = object_id(&mut ctx, 700, "document.getElementById('shape')").await;
    let quad = scroll_to_shape(&mut ctx, 710, &shape).await;
    assert_eq!([quad[0], quad[4]], [30.0, 110.0], "{quad:?}");
    assert_eq!(quad[5] - quad[1], 80.0, "{quad:?}");
    assert!(
        quad[1] >= 10.0 && quad[5] <= 110.0,
        "the scroller should show the whole shape: {quad:?}"
    );

    click_centre(&mut ctx, 715, &quad).await;
    assert_eq!(evaluate_string(&mut ctx, "clicks.join()").await, "shape");

    let inner = object_id(
        &mut ctx,
        720,
        "frame.contentDocument.getElementById('inner')",
    )
    .await;
    let quad = scroll_to_shape(&mut ctx, 730, &inner).await;
    assert_eq!([quad[0], quad[4]], [58.0, 98.0], "{quad:?}");
    assert!(
        quad[1] >= 158.0 && quad[5] <= 218.0,
        "the frame should show the whole shape: {quad:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn svg_box_models_use_the_quad_with_the_stroke() {
    let mut ctx = TestContext::new();
    with_loaded_document(
        &mut ctx,
        r#"<html><body style='margin:0'>
        <svg width='200' height='100' viewBox='0 0 100 50' stroke-width='2'
             style='position:absolute;left:300px;top:20px'>
          <rect id='stroked' x='10' y='10' width='20' height='10' stroke='blue'></rect>
          <path id='line' d='M40 10H60' stroke='blue'></path>
          <path id='corner' d='M70 40H80V45' stroke='blue'></path>
          <rect id='transparent' x='65' y='5' width='5' height='5' stroke='transparent'></rect>
          <rect id='faded' x='85' y='35' width='5' height='5' stroke='blue' stroke-opacity='0'></rect>
          <path id='fixed' d='M40 20H60' stroke='blue' stroke-linejoin='round'
                vector-effect='non-scaling-stroke'></path>
          <rect id='turned' width='10' height='10' transform='translate(80 10) rotate(90)'></rect>
          <g id='group'>
            <rect x='5' y='30' width='10' height='10'></rect>
            <rect x='25' y='30' width='10' height='10' stroke='blue'></rect>
          </g>
          <use id='copy' href='&num;stroked' x='40' y='20'></use>
          <text id='text' x='75' y='45' font-size='10'>text</text>
          <text id='stroked-text' x='75' y='45' font-size='10' stroke='blue'>text</text>
          <rect id='hidden' width='10' height='10' style='display:none'></rect>
        </svg></body></html>"#,
    )
    .await;

    for (index, (name, expected, size)) in [
        ("stroked", [318, 38, 362, 38, 362, 62, 318, 62], [44, 24]),
        // A straight line has no joins. Other paths leave room for the miter
        // limit of 4.
        ("line", [378, 38, 422, 38, 422, 42, 378, 42], [44, 4]),
        ("corner", [432, 92, 468, 92, 468, 118, 432, 118], [36, 26]),
        // A stroke counts even if it cannot be seen.
        (
            "transparent",
            [428, 28, 442, 28, 442, 42, 428, 42],
            [14, 14],
        ),
        ("faded", [468, 88, 482, 88, 482, 102, 468, 102], [14, 14]),
        ("fixed", [379, 59, 421, 59, 421, 61, 379, 61], [42, 2]),
        // The quad turns with the shape.
        ("turned", [460, 40, 460, 60, 440, 60, 440, 40], [20, 20]),
        ("group", [310, 78, 372, 78, 372, 102, 310, 102], [62, 24]),
        ("copy", [398, 78, 442, 78, 442, 102, 398, 102], [44, 24]),
    ]
    .into_iter()
    .enumerate()
    {
        let id = 700 + 10 * index as u64;
        let object = object_id(&mut ctx, id, &format!("document.getElementById('{name}')")).await;
        let quads = on_object(&mut ctx, id + 1, "DOM.getContentQuads", &object).await;
        let response = on_object(&mut ctx, id + 2, "DOM.getBoxModel", &object).await;
        let model = &response["result"]["model"];

        for quad in [
            &quads["result"]["quads"][0],
            &model["content"],
            &model["padding"],
            &model["border"],
            &model["margin"],
        ] {
            assert!(
                numbers(quad)
                    .into_iter()
                    .zip(expected)
                    .all(|(actual, expected)| (actual - f64::from(expected)).abs() < 0.01),
                "{name}: {quad}"
            );
        }
        assert_eq!(model["width"], json!(size[0]), "{name}: {response}");
        assert_eq!(model["height"], json!(size[1]), "{name}: {response}");
    }

    let mut text_quads = Vec::new();
    for (id, name) in [(800, "text"), (802, "stroked-text")] {
        let text = object_id(&mut ctx, id, &format!("document.getElementById('{name}')")).await;
        let response = on_object(&mut ctx, id + 1, "DOM.getBoxModel", &text).await;
        text_quads.push(numbers(&response["result"]["model"]["content"]));
    }
    let [plain, stroked] = [&text_quads[0], &text_quads[1]];
    assert!(plain[2] > plain[0], "{plain:?}");
    // The whole width of the stroke is added on each side.
    for (index, outset) in [(0, -4.0), (1, -4.0), (4, 4.0), (5, 4.0)] {
        assert!(
            (stroked[index] - plain[index] - outset).abs() < 0.01,
            "{plain:?} {stroked:?}"
        );
    }

    let hidden = object_id(&mut ctx, 810, "document.getElementById('hidden')").await;
    for (id, method) in [
        (811, "DOM.getBoxModel"),
        (812, "DOM.scrollIntoViewIfNeeded"),
    ] {
        let response = on_object(&mut ctx, id, method, &hidden).await;
        assert!(response["error"].is_object(), "{method}: {response}");
    }

    // The CSSOM rectangle has no stroke.
    let expression =
        "(({ width, height }) => `${width}x${height}`)(stroked.getBoundingClientRect())";
    assert_eq!(evaluate_string(&mut ctx, expression).await, "40x20");
}
