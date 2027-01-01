use moli_webgl::{Call, Client, Config, Op, Value};

fn config(version: u8, width: u32, height: u32) -> Config {
    Config {
        version,
        width,
        height,
        alpha: true,
        antialias: false,
        depth: false,
        stencil: false,
        premultiplied_alpha: true,
        preserve_drawing_buffer: true,
        fail_if_major_performance_caveat: false,
    }
}

fn clear(client: &mut Client, rgba: [f64; 4]) {
    let mut color = Call::new(Op::ClearColor);
    color.args[..4].copy_from_slice(&rgba);
    client.call(color);
    let mut clear = Call::new(Op::Clear);
    clear.args[0] = f64::from(moli_angle::gl::COLOR_BUFFER_BIT);
    client.call(clear);
}

#[test]
#[ignore = "requires a working graphics driver"]
fn readback_respects_pack_bounds_and_resize() {
    for version in [1, 2] {
        let mut cfg = Config {
            antialias: true,
            depth: true,
            ..config(version, 16, 16)
        };
        let mut client = Client::open(&mut cfg).expect("ANGLE unavailable");
        clear(&mut client, [1., 0., 0., 1.]);
        assert!(
            client
                .snapshot()
                .unwrap()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [255, 0, 0, 255])
        );
        let mut data = Call::new(Op::ReadPixels);
        data.args[2..6].copy_from_slice(&[1., 1., 6408., 5121.]);
        data.source = moli_webgl::Source::Data;
        data.bytes = vec![7; 3];
        assert!(matches!(client.call(data), Value::Bytes(bytes) if bytes==[7;3]));
        assert!(matches!(
            client.call(Call::new(Op::GetError)),
            Value::Number(1282.)
        ));
        // Resizing or transferring a drawing buffer clears even the masked
        // samples and leaves the application's masking state intact.
        let mut mask = Call::new(Op::ColorMask);
        mask.args[1] = 1.;
        client.call(mask);
        client.resize(16, 16);
        assert_eq!(client.snapshot().unwrap(), vec![0; 16 * 16 * 4]);
        let mut query = Call::new(Op::GetParameter);
        query.args[0] = 3107.; // COLOR_WRITEMASK
        assert!(matches!(client.call(query), Value::Bools(v) if v == [false, true, false, false]));
        client.resize(8, 4);
        assert_eq!(client.snapshot().unwrap(), vec![0; 128]);
        let mut viewport = Call::new(Op::GetParameter);
        viewport.args[0] = 2978.;
        assert!(matches!(client.call(viewport),Value::Ints(v) if v==[0,0,16,16]));
        assert!(matches!(
            client.call(Call::new(Op::GetError)),
            Value::Number(0.)
        ));
        cfg.alpha = false;
        let mut opaque = Client::open(&mut cfg).unwrap();
        let mut clear = Call::new(Op::Clear);
        clear.args[0] = 16384.;
        opaque.call(clear);
        let mut read = Call::new(Op::ReadPixels);
        read.args[2..6].copy_from_slice(&[1., 1., 6408., 5121.]);
        read.source = moli_webgl::Source::Data;
        read.bytes = vec![0; 4];
        let destination = read.bytes.as_ptr();
        let Value::Bytes(bytes) = opaque.call(read) else {
            panic!("expected a pixel readback");
        };
        assert_eq!(bytes, [0, 0, 0, 255]);
        assert_eq!(
            bytes.as_ptr(),
            destination,
            "readback copied the destination"
        );
        let mut query = Call::new(Op::GetParameter);
        query.args[0] = 3107.;
        assert!(matches!(opaque.call(query), Value::Bools(v) if v == [true;4]));
    }
}

#[test]
#[ignore = "requires a working graphics driver"]
fn snapshot_preserves_webgl2_pack_state_and_pending_errors() {
    use moli_angle::gl;
    use moli_webgl::{Kind, Source};

    fn call(op: Op, args: &[u32]) -> Call {
        let mut call = Call::new(op);
        for (dst, src) in call.args.iter_mut().zip(args) {
            *dst = f64::from(*src);
        }
        call
    }

    let mut cfg = config(2, 3, 3);
    let mut client = Client::open(&mut cfg).expect("ANGLE unavailable");
    let mut color = Call::new(Op::ClearColor);
    color.args[..4].copy_from_slice(&[0., 0., 0.25, 0.5]);
    client.call(color);
    client.call(call(Op::Clear, &[gl::COLOR_BUFFER_BIT]));
    client.call(call(Op::Enable, &[gl::SCISSOR_TEST]));
    client.call(call(Op::Scissor, &[0, 0, 3, 1]));
    client.call(call(Op::ClearColor, &[1, 0, 0, 1]));
    client.call(call(Op::Clear, &[gl::COLOR_BUFFER_BIT]));

    let Value::Object(Kind::Buffer, buffer) = client.call(Call::new(Op::CreateBuffer)) else {
        panic!("expected a pack buffer");
    };
    client.call(call(Op::BindBuffer, &[gl::PIXEL_PACK_BUFFER, buffer]));
    let mut data = call(Op::BufferData, &[gl::PIXEL_PACK_BUFFER, 0, gl::STREAM_READ]);
    data.source = Source::Data;
    data.bytes = vec![42; 128];
    client.call(data);
    let pack = [
        (gl::PACK_ALIGNMENT, 8),
        (gl::PACK_ROW_LENGTH, 5),
        (gl::PACK_SKIP_ROWS, 1),
        (gl::PACK_SKIP_PIXELS, 1),
    ];
    for (key, value) in pack {
        client.call(call(Op::PixelStorei, &[key, value]));
    }
    client.call(call(Op::ReadBuffer, &[gl::NONE]));
    assert!(matches!(
        client.call(Call::new(Op::GetError)),
        Value::Number(0.)
    ));
    client.call(call(Op::Enable, &[0xdead]));

    let pixels = client.present().unwrap();
    // Presentation must preserve both the requested drawing buffer and the
    // application's pack state, including across repeated internal reads.
    assert_eq!(client.snapshot().unwrap(), pixels);
    assert_eq!(pixels[..24], [0, 0, 128, 128].repeat(6));
    assert_eq!(pixels[24..], [255, 0, 0, 255].repeat(3));
    assert!(
        matches!(client.call(Call::new(Op::GetError)), Value::Number(e) if e == f64::from(gl::INVALID_ENUM))
    );
    for (key, expected) in pack.into_iter().chain([(gl::READ_BUFFER, gl::NONE)]) {
        assert!(
            matches!(client.call(call(Op::GetParameter, &[key])), Value::Number(v) if v == f64::from(expected))
        );
    }
    assert!(
        matches!(client.call(call(Op::GetParameter, &[gl::PIXEL_PACK_BUFFER_BINDING])), Value::Object(Kind::Buffer, id) if id == buffer)
    );
    let mut read = call(Op::GetBufferSubData, &[gl::PIXEL_PACK_BUFFER, 0]);
    read.bytes = vec![0; 128];
    assert!(matches!(client.call(read), Value::Bytes(bytes) if bytes == [42; 128]));
    assert!(matches!(
        client.call(Call::new(Op::GetError)),
        Value::Number(0.)
    ));
}

#[test]
#[ignore = "requires a working graphics driver"]
fn contexts_share_the_display_but_keep_independent_lifetimes() {
    let mut cfg = config(2, 1, 1);
    cfg.preserve_drawing_buffer = false;
    let mut first = Client::open(&mut cfg).unwrap();
    clear(&mut first, [1., 0., 0., 1.]);
    assert_eq!(first.snapshot().unwrap(), [255, 0, 0, 255]);

    cfg.version = 1;
    let mut second = Client::open(&mut cfg).unwrap();
    clear(&mut second, [0., 0., 1., 1.]);
    // A query submits the blue clear without reading it back. Its idle
    // context must not block another context's Metal pixel pack buffer.
    assert!(matches!(
        second.call(Call::new(Op::GetError)),
        Value::Number(0.)
    ));
    clear(&mut first, [1., 1., 0., 1.]);
    assert_eq!(first.present().unwrap(), [255, 255, 0, 255]);
    assert_eq!(first.snapshot().unwrap(), [0; 4]);
    assert_eq!(second.snapshot().unwrap(), [0, 0, 255, 255]);

    second.lose();
    assert!(second.lost());
    assert!(second.snapshot().is_none());
    // Force a new EGL surface and make the surviving context current.
    first.resize(2, 1);
    clear(&mut first, [0., 1., 0., 1.]);
    assert_eq!(first.snapshot().unwrap(), [0, 255, 0, 255].repeat(2));

    let mut replacement = Client::open(&mut cfg).unwrap();
    drop(first);
    replacement.resize(1, 2);
    clear(&mut replacement, [1., 0., 1., 1.]);
    assert_eq!(replacement.present().unwrap(), [255, 0, 255, 255].repeat(2));
    assert_eq!(replacement.snapshot().unwrap(), [0; 8]);

    replacement.resize(u32::MAX, 1);
    assert!(replacement.lost());
    assert!(Client::open(&mut cfg).is_some());
}

#[test]
#[ignore = "requires a working graphics driver"]
fn concurrent_webgl2_snapshots_preserve_each_canvas() {
    let clients: [Client; 4] =
        std::array::from_fn(|_| Client::open(&mut config(2, 16, 16)).unwrap());
    let start = &std::sync::Barrier::new(clients.len());
    std::thread::scope(|scope| {
        for (i, mut client) in clients.into_iter().enumerate() {
            scope.spawn(move || {
                start.wait();
                for frame in 0..32 {
                    let color = [(i & 1) as f64, (i >> 1) as f64, (frame & 1) as f64, 1.];
                    clear(&mut client, color);
                    let expected = color.map(|v| (255. * v) as u8);
                    assert_eq!(client.snapshot().unwrap(), expected.repeat(16 * 16));
                }
            });
        }
    });
}
