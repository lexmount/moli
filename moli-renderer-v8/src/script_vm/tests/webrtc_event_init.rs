use super::*;

#[test]
fn webrtc_event_constructors_use_shared_dictionary_brands_and_deferred_prototypes() {
    for url in ["https://rtc-events.test/", "http://rtc-events.test/"] {
        let mut vm = new_storage_page_task_executor_test_vm(url);
        vm.eval(include_str!("../../../tests/fixtures/webrtc-event-init.js"))
            .unwrap();
        assert_eq!(
            vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
                .unwrap(),
            "[]"
        );
        assert_eq!(vm.eval("__uiEventResults.total >= 140").unwrap(), "true");
    }
}

#[test]
fn native_rtc_track_events_preserve_identity_frozen_snapshots_realms_and_proxies() {
    let mut vm = new_storage_page_task_executor_test_vm("https://native-rtc-events.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    media_streams::install_inert_media_tracks(&mut vm);
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        for (interface, name) in [
            ("RTCRtpReceiver", "rtpReceiver"),
            ("RTCRtpTransceiver", "rtpTransceiver"),
        ] {
            let object = moli_webapi_declare::web_api_object(scope);
            let prototype =
                crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, interface)?;
            assert_eq!(object.set_prototype(scope, prototype.into()), Some(true));
            crate::web_api_interfaces::initialize(scope, object, interface)?;
            assert_eq!(
                global.create_data_property(
                    scope,
                    crate::util::v8str(scope, name).into(),
                    object.into()
                ),
                Some(true)
            );
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(include_str!(
            "../../../tests/fixtures/webrtc-event-native.js"
        ))
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
      const other=document.querySelector('iframe').contentWindow;
      for(const w of [window,other]) {
        const tone=Object.getOwnPropertyDescriptor(w.RTCDTMFToneChangeEvent.prototype,'tone').get;
        if(tone.call(toneEvent)!=='\ud800')throw Error('borrowed tone getter');
        for(const property of ['receiver','track','streams','transceiver']) {
          const get=Object.getOwnPropertyDescriptor(w.RTCTrackEvent.prototype,property).get;
          if(get.call(trackEvent)!==trackEvent[property])throw Error('borrowed track getter');
          let error;try{get.call(new Proxy(trackEvent,{}))}catch(caught){error=caught}
          if(!(error instanceof w.TypeError))throw Error('author Proxy around native event');
        }
      }
      return true;
    })()"#
        )
        .unwrap(),
        "true"
    );
}
