use super::*;
use remote::{RequestAdapterOptions, encoders::TexelCopyTextureInfo};
use types::{Extent3d, PowerPreference, TexelCopyBufferLayout, TextureUsages};

#[test]
fn queued_removal_keeps_its_slot_reserved() {
    // Hold the receiver ourselves to model a busy backend. No adapter needed.
    let (tx, pending) = mpsc::channel();
    let client = Arc::new(Client {
        tx,
        ids: Mutex::new(IdentityHub::new()),
    });
    let old = client.allocate(|ids| ids.devices.process());
    drop(client.lease(Resource::Device(old)));
    let _removal = pending.try_recv().unwrap();
    let new = client.allocate(|ids| ids.devices.process());
    assert_ne!(old.unzip().0, new.unzip().0);
}

/// Exercise the actual service without requiring V8 or a window. Some OS
/// runners lack a graphics adapter. Linux CI separately requires Vulkan.
#[test]
fn round_trip_on_available_backend() {
    let client = Client::start().unwrap();
    let (tx, rx) = mpsc::channel();
    let (adapter, device, queue, texture) = client.allocate(|ids| {
        (
            ids.adapters.process(),
            ids.devices.process(),
            ids.queues.process(),
            ids.textures.process(),
        )
    });
    client.send(move |gpu| {
        let options = RequestAdapterOptions {
            power_preference: PowerPreference::None,
            force_fallback_adapter: false,
        };
        if gpu
            .request_adapter(&options, true, BACKENDS, adapter)
            .is_err()
        {
            tx.send(None).unwrap();
            return;
        }
        let info = gpu.adapter_get_info(adapter);
        gpu.adapter_request_device(
            adapter,
            &Default::default(),
            types::Trace::Off,
            types::Features::empty(),
            device,
            queue,
        )
        .unwrap();
        let size = Extent3d {
            width: 3,
            height: 2,
            depth_or_array_layers: 1,
        };
        gpu.device_create_texture(
            device,
            &remote::TextureDescriptor {
                label: None,
                size,
                dimension: types::TextureDimension::D2,
                mip_level_count: 1,
                sample_count: 1,
                format: types::TextureFormat::Rgba8Unorm,
                usage: TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
                view_formats: vec![],
                texture_binding_view_dimension: None,
            },
            texture,
        );
        gpu.queue_write_texture(
            queue,
            &TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: Default::default(),
                aspect: types::TextureAspect::All,
            },
            &std::array::from_fn::<_, 24, _>(|i| i as u8),
            &TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(12),
                rows_per_image: None,
            },
            &size,
        );
        tx.send(Some(info.backend)).unwrap();
    });
    let Some(backend) = rx.recv_timeout(Duration::from_secs(30)).unwrap() else {
        eprintln!("No native adapter on this runner");
        return;
    };
    eprintln!("Using {backend:?}");
    let frame = client
        .read_texture(device, queue, texture, 3, 2, false, true)
        .unwrap();
    // The queued read owns the resources until map completion.
    drop(client.lease(Resource::Texture(texture)));
    drop(client.lease(Resource::Adapter(adapter)));
    let pixels = frame.wait().unwrap();
    let expected = (0..24)
        .map(|i| if i % 4 == 3 { 255 } else { i })
        .collect::<Vec<_>>();
    assert_eq!(pixels, expected);
    drop(client.lease(Resource::Queue(queue)));
    drop(client.lease(Resource::Device(device)));
}
