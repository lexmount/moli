(() => {
  let count = 0;
  const check = (value, message) => {
    if (!value) throw new Error(message);
    ++count;
  };
  for (const mediaQueryList of [true, false]) {
    const frame = document.createElement("iframe");
    frame.width = "200";
    document.body.appendChild(frame);
    const realm = frame.contentWindow;
    const target = mediaQueryList ? realm.matchMedia("(max-width: 200px)") : new realm.EventTarget();
    const calls = [];
    const listener = function(event) {
      calls.push("listener");
      check(this === target && event.target === target && event.currentTarget === target,
        "active target dispatch receivers");
      check(event.eventPhase === Event.AT_TARGET && window.event === event && !event.isTrusted,
        "active target dispatch state");
      check(event.composedPath().length === 1 && event.composedPath()[0] === target,
        "active target dispatch path");
      try { target.dispatchEvent(event); throw new Error("redispatched active event"); }
      catch (error) { check(error.name === "InvalidStateError", "active event validation"); }
      event.preventDefault();
    };
    if (mediaQueryList) {
      target.addListener(listener);
    } else {
      target.addEventListener("change", listener);
    }
    target.addEventListener("change", () => calls.push("modern"));
    target.addEventListener("change", () => calls.push("once"), {once: true});
    const activeEvent = new Event("change", {cancelable: true});
    check(!target.dispatchEvent(activeEvent) && activeEvent.defaultPrevented,
      "active target cancellation");
    check(calls.join() === "listener,modern,once", "active target listener order");
    check(target.dispatchEvent(new Event("change")) &&
      calls.join() === "listener,modern,once,listener,modern", "once listener was removed");
    frame.remove();
  }
  return count;
})();
