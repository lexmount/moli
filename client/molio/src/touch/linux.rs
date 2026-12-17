use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum,
    protocol::{wl_registry, wl_seat},
};
use x11rb::protocol::xinput::{ConnectionExt as _, Device, DeviceClassData, TouchMode};

pub(crate) fn max_touch_points() -> u32 {
    match gpui::guess_compositor() {
        "Wayland" => wayland_touch_points().unwrap_or_default(),
        "X11" => x11_touch_points().unwrap_or_default(),
        _ => 0,
    }
}

fn x11_touch_points() -> Option<u32> {
    let (connection, _) = x11rb::connect(None).ok()?;
    let version = connection
        .xinput_xi_query_version(2, 2)
        .ok()?
        .reply()
        .ok()?;
    if (version.major_version, version.minor_version) < (2, 2) {
        return None;
    }
    let devices = connection
        .xinput_xi_query_device(Device::ALL)
        .ok()?
        .reply()
        .ok()?;
    devices
        .infos
        .iter()
        .filter(|device| device.enabled)
        .flat_map(|device| &device.classes)
        .filter_map(|class| direct_touch_points(&class.data))
        .max()
}

fn direct_touch_points(class: &DeviceClassData) -> Option<u32> {
    match class {
        // XI 2.2 uses zero for an unknown limit on a touch-capable device.
        DeviceClassData::Touch(touch) if touch.mode == TouchMode::DIRECT => {
            Some(u32::from(touch.num_touches.max(1)))
        }
        _ => None,
    }
}

#[derive(Default)]
struct Seats {
    touch: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Seats {
    fn event(
        _: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
            && interface == "wl_seat"
        {
            registry.bind::<wl_seat::WlSeat, _, _>(name, 1, queue, ());
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Seats {
    fn event(
        seats: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            seats.touch |= capabilities.contains(wl_seat::Capability::Touch);
        }
    }
}

fn wayland_touch_points() -> Option<u32> {
    // An inherited connection is single-use and belongs to GPUI.
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return None;
    }
    let connection = Connection::connect_to_env().ok()?;
    let mut queue = connection.new_event_queue();
    let mut seats = Seats::default();
    connection.display().get_registry(&queue.handle(), ());
    queue.roundtrip(&mut seats).ok()?; // Discover seats.
    queue.roundtrip(&mut seats).ok()?; // Receive their initial capabilities.
    // wl_seat reports presence only. Match Chromium's Wayland default.
    seats.touch.then_some(10)
}

#[test]
fn x11_touch_points_exclude_indirect_devices() {
    use x11rb::protocol::xinput::DeviceClassDataTouch;
    let points = |mode, num_touches| {
        direct_touch_points(&DeviceClassData::Touch(DeviceClassDataTouch {
            mode,
            num_touches,
        }))
    };
    assert_eq!(points(TouchMode::DEPENDENT, 10), None);
    assert_eq!(points(TouchMode::DIRECT, 5), Some(5));
    assert_eq!(points(TouchMode::DIRECT, 0), Some(1));
}
