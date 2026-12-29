(() => {
  const check = (ok, message) => { if (!ok) throw new Error(message); };
  const typeError = fn => {
    try { fn(); } catch (error) {
      check(error instanceof TypeError, String(error));
      return;
    }
    throw new Error("expected TypeError");
  };
  const session = navigator.mediaSession;
  check(session.metadata === null && !Object.hasOwn(session, "metadata"), "initial state");
  // A player that sees mediaSession immediately constructs metadata, even
  // before the user selects any media or registers playback handlers.
  session.metadata = new window.MediaMetadata();
  const empty = session.metadata;
  check(empty instanceof MediaMetadata && MediaMetadata.length === 0, "constructor");
  check(empty.title === "" && empty.artist === "" && empty.album === "", "default strings");
  check(empty.artwork.length === 0 && empty.chapterInfo.length === 0, "default sequences");

  const image = {src: "../cover.png", sizes: "64x64", type: "image/png"};
  const info = new MediaMetadata({
    title: "track", artist: "a", album: "b", artwork: [image],
    chapterInfo: [{title: "intro", startTime: 1.5, artwork: [image]}]
  });
  session.metadata = info;
  image.src = "/changed";
  info.title = "\ud800";
  info.artist = 7;
  info.album = null;
  check(session.metadata === info && info.title === "\ud800" &&
        info.artist === "7" && info.album === "null", "live DOMString attributes");
  const art = info.artwork;
  check(Object.isFrozen(art) && Object.isFrozen(art[0]), "frozen artwork");
  check(art[0].src === "https://player.test/cover.png" &&
        art[0].sizes === "64x64" && art[0].type === "image/png", "copied artwork");
  const chapters = info.chapterInfo, chapter = chapters[0];
  check(chapters === info.chapterInfo && Object.isFrozen(chapters) &&
        chapter instanceof ChapterInformation && chapter.title === "intro" &&
        chapter.startTime === 1.5 && chapter.artwork[0].src === art[0].src,
        "chapter snapshot");
  typeError(() => MediaMetadata());
  typeError(() => new ChapterInformation());
  typeError(() => new MediaMetadata({artwork: [{}]}));
  typeError(() => new MediaMetadata({chapterInfo: [{startTime: Infinity}]}));
  typeError(() => { info.artwork = [{src: "valid"}, {src: "http://["}]; });
  check(info.artwork === art, "failed update keeps previous artwork");
  const sentinel = {};
  let caught;
  try { info.artwork = [{get src() {throw sentinel;}}]; }
  catch (e) { caught = e; }
  check(caught === sentinel && info.artwork === art, "image getter exception");
  for (const invalid of [{}, Object.create(info), new Proxy(info, {})]) {
    typeError(() => { session.metadata = invalid; });
    typeError(() => Object.getOwnPropertyDescriptor(MediaMetadata.prototype, "title").get.call(invalid));
  }
  check(session.metadata === info, "failed assignment preserves session");
  document.body.innerHTML = "<iframe></iframe>";
  const other = document.querySelector("iframe").contentWindow;
  check(other.navigator.mediaSession.metadata === null, "independent window");
  const foreign = new other.MediaMetadata({
    title: "other", artwork: [{src: "https://player.test/other.png"}], chapterInfo: [{}]
  });
  const read = name => Object.getOwnPropertyDescriptor(MediaMetadata.prototype, name).get.call(foreign);
  check(read("artwork") instanceof other.Array &&
        read("chapterInfo")[0] instanceof other.ChapterInformation, "receiver realm");
  session.metadata = foreign;
  check(session.metadata === foreign, "same-world identity across frames");
  session.metadata = undefined;
  check(session.metadata === null, "nullable value");
  return "ok";
})()
