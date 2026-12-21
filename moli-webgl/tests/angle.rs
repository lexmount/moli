use moli_webgl::{Call, Client, Config, Op, Value};

// The graphics executable and ANGLE bundle are release artifacts, not
// dependencies of the default workspace test environment.
#[test]
#[ignore = "requires MOLI_WEBGL_EXECUTABLE and an ANGLE runtime"]
fn readback_respects_pack_bounds_and_resize() {
    assert!(moli_webgl::initialize_external_helper());
    for version in [1, 2] {
        let mut cfg = Config {
            version,
            width: 16,
            height: 16,
            alpha: true,
            antialias: true,
            depth: true,
            stencil: false,
            premultiplied_alpha: true,
            preserve_drawing_buffer: true,
            fail_if_major_performance_caveat: false,
        };
        let mut client = Client::open(&mut cfg).expect("ANGLE unavailable");
        let mut color = Call::new(Op::ClearColor);
        color.args[0] = 1.;
        color.args[3] = 1.;
        client.call(color);
        let mut clear = Call::new(Op::Clear);
        clear.args[0] = 16384.;
        client.call(clear);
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
        assert!(matches!(opaque.call(read), Value::Bytes(bytes) if bytes == [0,0,0,255]));
        let mut query = Call::new(Op::GetParameter);
        query.args[0] = 3107.;
        assert!(matches!(opaque.call(query), Value::Bools(v) if v == [true;4]));
    }
}
