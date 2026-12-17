use libloading::Library;

pub(crate) fn max_touch_points() -> u32 {
    // OH_Input_QueryMaxTouchPoints was added in API 20. Resolve it at runtime
    // so the same app can still start on earlier releases.
    type Query = unsafe extern "C" fn(*mut i32) -> i32;
    let mut count = -1;
    // SAFETY: libohinput is the system input library. The signature matches
    // oh_input_manager.h and the output pointer is valid for this call.
    unsafe {
        let Ok(input) = Library::new("libohinput.so") else {
            return 0;
        };
        let Ok(query) = input.get::<Query>(b"OH_Input_QueryMaxTouchPoints\0") else {
            return 0;
        };
        if query(&mut count) != 0 {
            return 0;
        }
    }
    // The platform uses -1 when the number of contacts is unknown.
    count.try_into().unwrap_or_default()
}
