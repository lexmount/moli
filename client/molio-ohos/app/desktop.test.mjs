import test from "node:test";
import assert from "node:assert/strict";
import vm from "node:vm";
import { readFileSync } from "node:fs";

// Supply ArkUI's drawing and input boundary; dispatch events through Index.js.
function setup() {
  const sent = [],
    labels = [];
  const source = readFileSync(
    new URL("./Index.js", import.meta.url),
    "utf8",
  ).replace(/^import .*;$/gm, "");
  const context = {
    image: {
      PixelMapFormat: { RGBA_8888: 3 },
      createPixelMapSync: (bytes) => ({
        bytes,
        release() {
          this.released = true;
        },
      }),
    },
    engine: {
      call: (raw) => {
        if (raw.startsWith("{")) sent.push(JSON.parse(raw));
      },
    },
    ViewPU: class {
      finalizeConstruction() {}
    },
    RenderingContextSettings: class {},
    ObservedPropertySimplePU: class {
      get() {
        return this.value;
      }
      set(v) {
        this.value = v;
      }
    },
    TextInputController: class {
      stopEditing() {}
    },
    CanvasRenderingContext2D: class {
      constructor() {
        return new Proxy(
          {
            measureText: (t) => ({ width: t.length * 6 }),
            fillText: (t) => labels.push(t),
          },
          { get: (o, k) => o[k] ?? (() => {}) },
        );
      }
    },
    loadDocument: (b) => (context.browser = b),
    setTimeout: () => {},
    getContext: () => ({ config: { colorMode: 1 } }),
  };
  vm.runInNewContext(source, context);
  const b = context.browser;
  b.w = 1200;
  b.h = 800;
  b.s.ready = true;
  b.s.desktop = true;
  b.s.uaMode = "auto";
  b.s.tabs = [b.t, { ...b.t, id: 2 }];
  b.draw();
  const point = (type, x, y) => b.touch({ type, changedTouches: [{ x, y }] });
  const click = (x, y) => {
    point(0, x, y);
    point(1, x, y);
  };
  const key = (keyCode, shift = false) =>
    b.key({
      keyCode,
      type: 0,
      getModifierKeyState: ([m]) => m === "Ctrl" || (m === "Shift" && shift),
    });
  return { b, sent, labels, point, click, key };
}
test("desktop new tab, address entry and selection", () => {
  const { b, labels, click, sent } = setup();
  assert.ok(labels.includes("molio"));
  click(600, 480);
  assert.ok(b.input.get());
  b.value = "example.com";
  b.submit();
  assert.equal(sent.at(-1).input, "example.com");
  click(234, 20);
  assert.equal(sent.at(-1).id, 2);
  click(348, 22);
  assert.equal(sent.at(-1).type, "newTab");
});
test("menu settings and identity changes", () => {
  const { click, labels, sent } = setup();
  click(1176, 62);
  click(980, 240);
  assert.ok(labels.includes("Automatic · Desktop"));
  click(980, 206);
  assert.deepEqual(sent.at(-1), { type: "setUa", tab: 1, mode: "mobile" });
});
test("reorder, close and reopen, downloads and zoom", () => {
  const { point, sent, key } = setup();
  point(0, 70, 20);
  point(1, 231, 20);
  assert.deepEqual(sent.at(-1), { type: "moveTab", tab: 1, id: 1, target: 2 });
  key(2039);
  assert.equal(sent.at(-1).type, "closeTab");
  key(2036, true);
  assert.equal(sent.at(-1).url, "about:blank");
  key(2026);
  assert.equal(sent.at(-1).type, "newTab");
  key(2058);
  assert.equal(sent.at(-1).zoom, 1.1);
});
test("content uses 85vp top inset and no bottom bar", () => {
  const { b, click, sent } = setup();
  b.t.url = "https://example.com";
  b.draw();
  click(400, 792);
  assert.deepEqual(sent.at(-1), {
    type: "touch",
    tab: 1,
    phase: "up",
    x: 400,
    y: 707,
  });
});
test("mobile device offers the desktop override and automatic reset", () => {
  for (const [y, mode] of [[173, "desktop"], [138, "auto"]]) {
    const { b, click, labels, sent } = setup();
    b.s.desktop = false;
    b.s.uaMode = "mobile";
    click(1176, 62);
    click(980, 240);
    assert.ok(labels.includes("Automatic · Mobile"));
    click(980, y);
    assert.equal(sent.at(-1).mode, mode);
  }
});
test("tab icon is reused across state updates and released on close", () => {
  const { b } = setup();
  b.t.favicon = [1, 1, [255, 0, 0, 255]];
  b.syncIcons();
  const icon = b.icons.get(b.t.id).map;
  assert.equal(icon.bytes.byteLength, 4);
  b.s.tabs = JSON.parse(JSON.stringify(b.s.tabs));
  b.syncIcons();
  assert.equal(b.icons.get(b.t.id).map, icon);
  b.s.tabs.shift();
  b.syncIcons();
  assert.equal(icon.released, true);
  assert.equal(b.icons.size, 0);
});
