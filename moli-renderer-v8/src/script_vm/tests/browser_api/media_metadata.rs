use super::*;

#[test]
fn media_session_bootstrap_can_publish_and_update_metadata() {
    let mut vm = new_storage_html_test_vm("https://player.test/home/");
    assert_eq!(vm.eval(include_str!("media_metadata.js")).unwrap(), "ok");
}

#[test]
fn media_metadata_uses_the_document_base_after_dictionary_conversion() {
    let mut vm = new_storage_html_test_vm("https://player.test/home/");
    assert_eq!(
        vm.eval(
            r#"
(() => {
    const base = document.createElement("base");
    document.head.append(base);
    const m = new MediaMetadata({
        artwork: [{src: "image one.png"}],
        get title() { base.href = "/one/"; return "name"; }
    });
    const first = m.artwork;
    base.href = "/two/";
    m.artwork = new Set([{src: "second.png"}]);
    return JSON.stringify([first[0].src, m.artwork[0].src]);
})()
"#
        )
        .unwrap(),
        r#"["https://player.test/one/image%20one.png","https://player.test/two/second.png"]"#
    );
}

#[test]
fn media_metadata_is_shared_without_leaking_wrappers_between_worlds() {
    let mut vm = new_storage_html_test_vm("https://player.test/");
    vm.eval(
        r#"
globalThis.track = new MediaMetadata({
  title: "first", artwork: [{src:"cover"}], chapterInfo: [{title:"intro"}]
});
track.marker = true;
globalThis.oldArtwork = track.artwork;
navigator.mediaSession.metadata = track;
"#,
    )
    .unwrap();
    let isolated = vm.create_isolated_world("media-metadata", false).unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(
            isolated,
            r#"
(() => {
  const m = navigator.mediaSession.metadata;
  m.title = "changed";
  m.artwork = [{src:"next"}];
  return [m === navigator.mediaSession.metadata, m instanceof MediaMetadata,
          !("marker" in m), m.artwork instanceof Array, m.artwork[0] instanceof Object,
          m.chapterInfo[0] instanceof ChapterInformation].every(Boolean);
})()
"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("JSON.stringify([track === navigator.mediaSession.metadata, track.title, oldArtwork[0].src, track.artwork[0].src])").unwrap(),
        r#"[true,"changed","https://player.test/cover","https://player.test/next"]"#
    );
    vm.destroy_isolated_world_context(isolated);
}
