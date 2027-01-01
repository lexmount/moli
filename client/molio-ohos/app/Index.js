import engine from "@app:org.molio.browser/entry/molio";
import win from "@ohos:window";
import image from "@ohos:multimedia.image";
import picker from "@ohos:file.picker";
import fs from "@ohos:file.fs";
const symbols = {
  back: [
    [8.5, 3.0, 3.5, 8.0, 8.5, 13.0],
    [3.5, 8.0, 13.0, 8.0],
  ],
  forward: [
    [7.5, 3.0, 12.5, 8.0, 7.5, 13.0],
    [3.0, 8.0, 12.5, 8.0],
  ],
  stop: [[4.0, 4.0, 12.0, 4.0, 12.0, 12.0, 4.0, 12.0, 4.0, 4.0]],
  close: [
    [4.5, 4.5, 11.5, 11.5],
    [4.5, 11.5, 11.5, 4.5],
  ],
  add: [
    [3.0, 8.0, 13.0, 8.0],
    [8.0, 3.0, 8.0, 13.0],
  ],
  remove: [[3.0, 8.0, 13.0, 8.0]],
  site: [
    [2.5, 5.0, 13.5, 5.0],
    [6.0, 3.0, 6.0, 7.0],
    [2.5, 11.0, 13.5, 11.0],
    [10.0, 9.0, 10.0, 13.0],
  ],
  menu: [
    [4.0, 7.25, 4.0, 8.75],
    [8.0, 7.25, 8.0, 8.75],
    [12.0, 7.25, 12.0, 8.75],
  ],
  page: [
    [4.0, 2.5, 9.0, 2.5, 12.0, 5.5, 12.0, 13.5, 4.0, 13.5, 4.0, 2.5],
    [9.0, 2.5, 9.0, 5.5, 12.0, 5.5],
  ],
  download: [
    [8.0, 2.5, 8.0, 10.0],
    [4.75, 7.0, 8.0, 10.25, 11.25, 7.0],
    [3.0, 11.5, 3.0, 13.5, 13.0, 13.5, 13.0, 11.5],
  ],
  reload: [[9.6, 5.4, 12.75, 5.4, 12.75, 2.25]],
  loading: [],
};
let ink, blue, muted, fog, white, frame, border, hover;
function palette(dark) {
  [frame, white, fog, border, ink, muted, blue, hover] = dark
    ? [
        "#182420",
        "#22312c",
        "#15221e",
        "#3a4a43",
        "#e5eee9",
        "#a5bbb0",
        "#68d6b1",
        "#31453d",
      ]
    : [
        "#e2ece7",
        "#f5f8f6",
        "#e9f1ed",
        "#c5d7ce",
        "#182a24",
        "#52675e",
        "#137659",
        "#d8e9e1",
      ];
}
palette(false);
const sites = [
  ["W", "维基百科", "www.wikipedia.org", "#26354a"],
  ["G", "GitHub", "github.com", "#191f2b"],
  ["B", "百度", "www.baidu.com", "#385bfc"],
  ["Y", "Hacker News", "news.ycombinator.com", "#ff7224"],
  ["M", "MDN", "developer.mozilla.org", "#15191f"],
  ["V", "V2EX", "www.v2ex.com", "#52647c"],
  ["R", "Rust", "www.rust-lang.org", "#bc5126"],
  ["E", "Example", "example.com", "#158476"],
];
const paths = {
  back: [3, -7, -4, 0, 3, 7],
  forward: [-3, -7, 4, 0, -3, 7],
  plus: [-8, 0, 8, 0],
};
class Browser extends ViewPU {
  constructor(...args) {
    super(...args);
    this.finalizeConstruction();
    this.c = new CanvasRenderingContext2D(new RenderingContextSettings(true));
    this.input = new ObservedPropertySimplePU(false, this, "input");
    this.ctrl = new TextInputController();
    this.s = {
      revision: 0,
      tabs: [],
      bookmarks: [],
      history: [],
      downloads: [],
    };
    this.t = { url: "about:blank", id: 1, zoom: 1 };
    this.panel = "";
    this.offset = 0;
    this.hits = [];
    this.closed = [];
    this.icons = new Map();
    this.tabOffset = 0;
    this.hoverY = -1;
    this.highlight = -1;
    this.w = 360;
    this.h = 656;
  }
  send(type, opt = {}) {
    if (
      type === "newTab" &&
      !this.waitDownload &&
      this.s.tabs.length < 24 &&
      (!opt.url || opt.url === "about:blank")
    )
      this.focusNew = this.t.id;
    if (type === "open" && this.downloadTab === this.t.id)
      this.downloadTab = null;
    engine.call(JSON.stringify({ type, tab: this.t.id, ...opt }));
  }
  close(id) {
    const t = this.s.tabs.find((t) => t.id === id);
    if (!t) return;
    this.closed.push(
      id === this.downloadTab ? "molio://downloads/" : t.pendingUrl || t.url,
    );
    if (this.closed.length > 20) this.closed.shift();
    if (id === this.downloadTab) {
      this.downloadTab = null;
      this.downloadQuery = "";
    }
    this.send("closeTab", { id });
    this.dismiss();
    if (this.s.tabs.length === 1) getContext(this).terminateSelf();
  }
  reopen() {
    if (this.closed.length && this.s.tabs.length < 24) {
      const url = this.closed.pop();
      if (url === "molio://downloads/") return this.showDownloads();
      this.send("newTab", { url });
    }
    this.dismiss();
  }
  zoom(step) {
    const levels = [0.5, 0.67, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5];
    let z = this.t.zoom;
    this.send("zoom", {
      zoom:
        step === 0
          ? 1
          : step > 0
            ? levels.find((l) => l > z) || 2.5
            : levels.reverse().find((l) => l < z) || 0.5,
    });
  }
  showDownloads() {
    this.dismiss();
    if (this.s.tabs.some((a) => a.id === this.downloadTab))
      this.send("selectTab", { id: this.downloadTab });
    else if (this.s.tabs.length < 24) {
      this.waitDownload = this.t.id;
      this.send("newTab");
    }
  }
  key(e) {
    if (e.type !== 0 || this.s.prompt) return false;
    const key = e.keyCode,
      mod = (name) => e.getModifierKeyState?.([name]);
    if (key === 2070) {
      this.dismiss();
      return true;
    }
    if (mod("Alt") && (key === 2014 || key === 2015)) {
      this.send(key === 2014 ? "back" : "forward");
      return true;
    }
    if (!mod("Ctrl")) return false;
    const shift = mod("Shift");
    switch (key) {
      case 2028:
        this.edit(this.home() ? "" : this.t.pendingUrl || this.t.url);
        break;
      case 2036:
        if (shift) this.reopen();
        else {
          this.dismiss();
          this.send("newTab");
        }
        break;
      case 2039:
        this.close(this.t.id);
        break;
      case 2034:
        this.send("reload");
        break;
      case 2033:
        getContext(this).terminateSelf();
        break;
      case 2026:
        this.showDownloads();
        break;
      case 2049: {
        const a = this.s.tabs,
          i = a.findIndex((t) => t.id === this.t.id);
        if (a.length) {
          this.dismiss();
          this.send("selectTab", {
            id: a[(i + (shift ? -1 : 1) + a.length) % a.length].id,
          });
        }
        break;
      }
      case 2000:
        this.zoom(0);
        break;
      case 2057:
        this.zoom(-1);
        break;
      case 2058:
        this.zoom(1);
        break;
      default:
        return false;
    }
    return true;
  }
  mouse(e) {
    const tab = this.tabAt(e.x, e.y);
    if (e.action === MouseAction.Press && !this.panel && !this.input.get()) {
      if (e.button === MouseButton.Back && this.t.canGoBack) this.send("back");
      if (e.button === MouseButton.Forward && this.t.canGoForward)
        this.send("forward");
    }
    if (e.action === MouseAction.Press && tab && !this.panel) {
      if (e.button === MouseButton.Middle) this.close(tab.id);
      if (e.button === MouseButton.Right) {
        if (this.input.get()) this.dismiss();
        this.contextTab = tab;
        this.menuX = e.x;
        this.panel = "tab";
        this.draw();
      }
    }
    if (
      e.action === MouseAction.Move &&
      (this.panel || this.home() || e.y < 85 || this.hoverY < 85)
    ) {
      this.hoverX = e.x;
      this.hoverY = e.y;
      this.draw();
    }
  }
  tabAt(x, y) {
    return y >= 6 && y < 40 && x >= 8 && x < this.tabsEnd
      ? this.s.tabs[Math.floor((x - 8 + this.tabOffset) / this.tabStep)]
      : null;
  }
  wheel(e) {
    const dy = e.getVerticalAxisValue?.() ?? e.verticalAxisValue ?? 0;
    if (!dy) return;
    if (
      (this.downloadTab === this.t.id && !this.panel && e.y >= 85) ||
      ["书签", "历史记录"].includes(this.panel)
    ) {
      this.offset = Math.max(0, Math.min(this.max || 0, this.offset - dy));
      this.draw();
    } else if (e.y < 40) {
      this.tabOffset = Math.max(
        0,
        Math.min(this.maxTabOffset, this.tabOffset - dy),
      );
      this.draw();
    } else if (!this.home() && !this.panel && e.y >= 85) {
      const point = { x: e.x, y: e.y - 85, dx: 0, dy: 0 };
      for (const phase of ["begin", "move", "end"])
        this.send("scroll", {
          ...point,
          phase,
          dy: phase === "move" ? -dy : 0,
        });
    }
  }
  initialRender() {
    Stack.create({ alignContent: Alignment.TopStart });
    Stack.width("100%");
    Stack.height("100%");
    Stack.onKeyEvent((e) => this.key(e));
    Canvas.create(this.c);
    Canvas.width("100%");
    Canvas.height("100%");
    Canvas.onTouch((e) => this.touch(e));
    Canvas.focusable(true);
    Canvas.defaultFocus(true);
    Canvas.onMouse((e) => this.mouse(e));
    Canvas.onAxisEvent((e) => this.wheel(e));
    Canvas.onReady(() => {
      win
        .getLastWindow(getContext(this))
        .then((window) => {
          this.window = window;
          this.updateTitle();
        })
        .catch(() => {});
      engine.call(getContext(this).filesDir);
      this.tick();
      this.timer = setInterval(() => {
        if (!this.hidden) this.tick();
      }, 55);
    });
    Canvas.pop();
    this.observeComponentCreation2((id, first) => {
      const editing = this.input.get();
      const search = this.searchDownloads;
      const inset = Math.max(20, (this.w - 820) / 2) + 12;
      TextInput.create({
        text: this.value || "",
        placeholder: search
          ? "Search downloads"
          : this.editor
            ? "网页输入"
            : "Search or enter an address",
        controller: this.ctrl,
      });
      TextInput.position(search ? { x: inset, y: 170 } : { x: 146, y: 47 });
      TextInput.width(search ? this.w - 2 * inset : "calc(100% - 228vp)");
      TextInput.fontSize(14);
      TextInput.fontColor(ink);
      TextInput.padding({ left: 2, right: 4 });
      TextInput.height(30);
      TextInput.backgroundColor(search ? white : fog);
      TextInput.visibility(editing ? Visibility.Visible : Visibility.Hidden);
      TextInput.type(this.password ? InputType.Password : InputType.Normal);
      TextInput.enterKeyType(EnterKeyType.Go);
      TextInput.id("address");
      TextInput.onChange((v) => {
        this.value = v;
        if (this.searchDownloads) {
          this.downloadQuery = v;
          this.offset = 0;
        }
        this.highlight = -1;
        this.draw();
      });
      TextInput.onKeyEvent((e) => {
        if (
          e.type !== 0 ||
          !this.matches?.length ||
          ![2012, 2013].includes(e.keyCode)
        )
          return false;
        this.highlight =
          ((this.highlight === -1 && e.keyCode === 2012 ? 0 : this.highlight) +
            (e.keyCode === 2012 ? -1 : 1) +
            this.matches.length) %
          this.matches.length;
        this.draw();
        return true;
      });
      TextInput.onSubmit(() => this.submit());
    }, TextInput);
    TextInput.pop();
    Stack.pop();
  }
  onPageHide() {
    this.hidden = true;
    this.send("visible", { visible: false });
  }
  onPageShow() {
    this.hidden = false;
    if (this.started) this.send("visible", { visible: true });
  }
  async pick(p) {
    const files = [];
    try {
      const ctx = getContext(this);
      const paths = await new picker.DocumentViewPicker(ctx).select({
        maxSelectNumber: p.multiple ? 32 : 1,
      });
      for (const uri of paths) {
        const f = await fs.open(uri, fs.OpenMode.READ_ONLY);
        try {
          if ((await fs.stat(f.fd)).size > 33554432)
            throw Error("文件超过 32 MB");
          const path =
            ctx.filesDir + "/FilePicker/" + Date.now() + "-" + files.length;
          await fs.copyFile(f.fd, path);
          files.push({ path, name: f.name });
        } finally {
          await fs.close(f);
        }
      }
    } catch (e) {
      this.getUIContext()
        .getPromptAction()
        .showToast({ message: "未能选择文件，单个文件上限 32 MB" });
    }
    this.send("respond", {
      id: p.id,
      accepted: files.length > 0,
      value: "",
      files,
    });
    this.panel = "";
  }
  async save(a) {
    if (!a.path) return;
    try {
      const paths = await new picker.DocumentViewPicker(getContext(this)).save({
        newFileNames: [a.name],
      });
      if (!paths.length) return;
      const dst = await fs.open(paths[0], fs.OpenMode.WRITE_ONLY);
      try {
        await fs.copyFile(a.path, dst.fd);
      } finally {
        await fs.close(dst);
      }
      this.getUIContext().getPromptAction().showToast({ message: "已保存" });
    } catch (e) {
      this.getUIContext()
        .getPromptAction()
        .showToast({ message: "未保存文件" });
    }
  }
  rerender() {
    this.updateDirtyElements();
  }
  updateTitle() {
    if (!this.window || !this.s.desktop) return;
    const title =
      this.downloadTab === this.t.id
        ? "Downloads"
        : this.t.title ||
          (this.home()
            ? "New tab"
            : this.t.url.replace(/^https?:\/\//, "").split("/")[0]);
    if (title !== this.lastTitle) {
      this.lastTitle = title;
      try {
        this.window.setWindowTitle(title + " · molio").catch(() => {});
      } catch {}
    }
  }
  syncIcons() {
    for (const [id, item] of this.icons) {
      const tab = this.s.tabs.find((t) => t.id === id);
      if (
        !tab?.favicon ||
        tab.url !== item.url ||
        item.key !== JSON.stringify(tab.favicon)
      ) {
        item.map.release();
        this.icons.delete(id);
      }
    }
    for (const t of this.s.tabs) {
      if (!t.favicon || this.icons.has(t.id)) continue;
      const [width, height, pixels] = t.favicon;
      if (!width || !height || width * height * 4 !== pixels.length) continue;
      const map = image.createPixelMapSync(new Uint8Array(pixels).buffer, {
        size: { width, height },
        srcPixelFormat: image.PixelMapFormat.RGBA_8888,
        pixelFormat: image.PixelMapFormat.RGBA_8888,
      });
      this.icons.set(t.id, { url: t.url, key: JSON.stringify(t.favicon), map });
    }
  }
  aboutToBeDeleted() {
    for (const item of this.icons.values()) item.map.release();
    this.icons.clear();
    clearInterval(this.timer);
    this.input.aboutToBeDeleted();
    this.aboutToBeDeletedInternal();
  }
  onBackPress() {
    if (this.s.prompt) {
      this.respond(false);
      this.dismiss();
      return true;
    }
    if (this.panel || this.input.get()) {
      this.dismiss();
      return true;
    }
    if (this.t.canGoBack) {
      this.send("back");
      return true;
    }
    if (!this.home()) {
      this.send("home");
      return true;
    }
    return false;
  }
  home() {
    return this.t.url === "about:blank" && !this.t.pendingUrl && !this.t.error;
  }
  dismiss() {
    this.searchDownloads = false;
    this.highlight = -1;
    this.matches = [];
    this.panel = "";
    this.offset = 0;
    this.ctrl.stopEditing();
    this.input.set(false);
    this.draw();
  }
  edit(value = "", editor = null) {
    this.panel = "";
    this.recentTap = 0;
    this.editor = editor;
    this.value = value;
    this.password = !!editor?.password;
    this.input.set(true);
    this.draw();
    setTimeout(() => {
      if (!this.input.get()) return;
      this.getUIContext().getFocusController().requestFocus("address");
      this.ctrl.setTextSelection(0, value.length);
    }, 120);
  }
  submit() {
    let v = this.value,
      e = this.editor;
    if (this.searchDownloads) {
      this.dismiss();
      return;
    }
    if (!e && !this.s.prompt && /^molio:\/\/downloads\/*$/i.test(v.trim())) {
      this.showDownloads();
      return;
    }
    if (e) {
      this.recentTap = 0;
      let send = (action, args) =>
        this.send("edit", { token: e.token, action, ...args });
      send("delete", { count: e.text.length, left: true });
      send("delete", { count: e.text.length, left: false });
      send("insert", { text: v });
      send("submit", {});
    } else if (this.s.prompt) this.respond(true, v);
    else if (v.trim()) {
      this.send("open", { input: this.matches?.[this.highlight]?.url || v });
    }
    this.dismiss();
  }
  respond(accepted, value = "") {
    this.send("respond", { id: this.s.prompt.id, accepted, value, files: [] });
    this.panel = "";
  }
  tick() {
    let w = Math.round(this.c.width),
      h = Math.round(this.c.height);
    if (!w || !h) return;
    const dark = getContext(this).config?.colorMode === 0;
    if (this.dark !== dark) {
      this.dark = dark;
      palette(dark);
      this.started = false;
    }
    let changed = !this.started || w !== this.w || h !== this.h;
    if (changed) {
      this.started = true;
      this.w = w;
      this.h = h;
      this.send("resize", { width: w, height: Math.max(1, h - 85), dpr: 1 });
      console.info("MOLIO canvas " + w + "x" + h);
    }
    const raw = engine.call("s" + this.s.revision);
    if (raw) {
      this.s = JSON.parse(raw);
      this.syncIcons();
      if (
        this.s.ready &&
        this.lastUa !== this.s.userAgent &&
        this.restoreDownloadIndex != null
      ) {
        this.downloadTab = this.s.tabs[this.restoreDownloadIndex]?.id;
        this.restoreDownloadIndex = null;
      }
      if (this.s.ready && this.lastUa !== this.s.userAgent) {
        this.lastUa = this.s.userAgent;
        console.info("MOLIO ua " + this.s.uaMode + " " + this.lastUa);
      }
      if (
        this.waitDownload &&
        this.s.selectedTab !== this.waitDownload &&
        this.s.ready
      ) {
        this.downloadTab = this.s.selectedTab;
        this.waitDownload = null;
      }
      const selected = this.s.tabs.find((t) => t.id === this.s.selectedTab);
      if (selected && this.t.id !== selected.id) {
        this.offset = 0;
        this.recentTap = 0;
        this.lastToken = null;
        if (this.input.get()) this.dismiss();
      }
      this.t = selected || this.t;
      this.updateTitle();
      if (this.focusNew && selected && this.focusNew !== selected.id) {
        this.focusNew = null;
        if (this.home() && !this.s.prompt) this.edit();
      }
      if (
        !this.panel &&
        this.t.editor &&
        Date.now() - this.recentTap < 550 &&
        this.t.editor.token !== this.lastToken &&
        !this.input.get()
      )
        this.edit(this.t.editor.text, this.t.editor);
      this.lastToken = this.t.editor?.token;
      if (this.s.prompt && !this.input.get()) this.panel = "提示";
    }
    if (
      changed ||
      raw ||
      this.t.loading ||
      (!this.home() && !this.panel && !this.input.get())
    )
      this.draw();
  }
  hit(x, y, w, h, fn) {
    this.hits.push({ x, y, w, h, fn });
  }
  touch(e) {
    const p = e.changedTouches[0];
    if (!p) return;
    const x = p.x,
      y = p.y;
    if (e.type === 0) {
      this.start = y;
      this.last = y;
      this.dragTab = !this.panel && this.tabAt(x, y);
      this.web =
        this.downloadTab !== this.t.id &&
        !this.home() &&
        !this.panel &&
        !this.input.get() &&
        y >= 85 &&
        y < this.h &&
        !this.t.error;
    }
    if (e.type === 1 && this.dragTab) {
      const target = this.tabAt(x, y);
      if (target && target.id !== this.dragTab.id) {
        this.shown = null;
        this.send("moveTab", { id: this.dragTab.id, target: target.id });
        this.dragTab = null;
        return;
      }
    }
    if (this.web) {
      const point = { x, y: y - 85 };
      if (e.type === 0) {
        this.drag = false;
        this.lastX = x;
        this.origin = x;
        this.point = point;
        this.send("touch", { phase: "down", ...point });
        return;
      }
      if (
        !this.drag &&
        e.type === 2 &&
        Math.hypot(y - this.start, x - this.origin) > 6
      ) {
        this.send("touch", { phase: "cancel", ...point });
        this.drag = true;
        this.send("scroll", { phase: "begin", ...point, dx: 0, dy: 0 });
      }
      if (this.drag) {
        this.send("scroll", {
          phase: e.type === 2 ? "move" : e.type === 1 ? "end" : "cancel",
          ...point,
          dx: this.lastX - x,
          dy: this.last - y,
        });
        this.last = y;
        this.lastX = x;
      } else if (e.type !== 2) {
        if (e.type === 1) {
          this.recentTap = Date.now();
          this.lastToken = null;
        }
        this.send("touch", { phase: e.type === 1 ? "up" : "cancel", ...point });
      }
      return;
    }
    if (e.type === 2 && (this.panel || this.t.id === this.downloadTab)) {
      this.offset = Math.max(
        0,
        Math.min(this.max || 0, this.offset + this.last - y),
      );
      this.last = y;
      this.draw();
    }
    if (e.type === 1 && Math.abs(y - this.start) < 12) {
      const item = this.hits
        .slice()
        .reverse()
        .find((a) => x >= a.x && x < a.x + a.w && y >= a.y && y < a.y + a.h);
      if (item) item.fn();
      else if (this.input.get()) {
        if (this.s.prompt) this.respond(false);
        this.dismiss();
      }
    }
  }
  draw() {
    const c = this.c,
      w = this.w,
      h = this.h,
      t = this.t,
      s = this.s,
      hit = (...args) => this.hit(...args);
    this.hits = [];
    function box(x, y, a, b, r, color) {
      c.fillStyle = color;
      c.beginPath();
      c.moveTo(x + r, y);
      c.arcTo(x + a, y, x + a, y + b, r);
      c.arcTo(x + a, y + b, x, y + b, r);
      c.arcTo(x, y + b, x, y, r);
      c.arcTo(x, y, x + a, y, r);
      c.fill();
    }
    function dot(x, y, r, col) {
      c.fillStyle = col;
      c.beginPath();
      c.arc(x, y, r, 0, Math.PI * 2);
      c.fill();
    }
    function txt(
      str,
      x,
      y,
      size,
      col = ink,
      bold = false,
      align = "left",
      limit = 1000,
    ) {
      c.font = (bold ? "bold " : "") + size + "vp sans-serif";
      c.fillStyle = col;
      c.textAlign = align;
      c.textBaseline = "middle";
      let a = String(str || "").slice(0, 120);
      while (a.length > 1 && c.measureText(a).width > limit)
        a = a.slice(0, -2) + "…";
      c.fillText(a, x, y);
    }
    function line(x, y, pts, col = ink, l = 2) {
      c.strokeStyle = col;
      c.lineWidth = l;
      c.lineCap = "round";
      c.lineJoin = "round";
      c.beginPath();
      c.moveTo(x + pts[0], y + pts[1]);
      for (let i = 2; i < pts.length; i += 2)
        c.lineTo(x + pts[i], y + pts[i + 1]);
      c.stroke();
    }
    function icon(k, x, y, col = ink) {
      if (paths[k]) line(x, y, paths[k], col);
      if (k === "plus") line(x, y, [0, -8, 0, 8], col);
    }
    const panel = (name) => {
      if (this.input.get()) this.dismiss();
      this.panel = name;
      this.offset = 0;
      this.draw();
    };
    const cmd = (type, opt) => {
      this.send(type, opt);
      this.dismiss();
    };
    const open = (url) => cmd("open", { input: url });
    const url = t.pendingUrl || t.url || "",
      host = (u) => u.replace(/^https?:\/\//, "").split("/")[0];
    const saved = s.bookmarks.some((b) => b.url === t.url);
    box(0, 0, w, h, 0, white);
    if (
      ["提示", "历史记录", "书签"].includes(this.panel) &&
      !this.input.get()
    ) {
      let name = this.panel,
        rows = [];
      if (name === "提示") {
        let p = s.prompt;
        if (!p) return;
        rows = [
          [
            p.kind === "file" ? "选择要上传的文件" : p.message,
            p.source || host(t.url),
            () => {},
          ],
          ["取消", "", () => this.respond(false)],
          [
            "确定",
            "",
            () =>
              p.kind === "file"
                ? this.pick(p)
                : p.kind === "prompt"
                  ? this.edit(p.value)
                  : this.respond(true),
          ],
        ];
      } else
        rows = (name === "书签" ? s.bookmarks : s.history).map((a) => [
          a.title || host(a.url),
          a.url,
          () => open(a.url),
        ]);
      this.max = Math.max(0, rows.length * 68 + 90 - h);
      rows.forEach(([title, sub, fn], i) => {
        let y = 74 + i * 68 - this.offset;
        if (y > h || y < -10) return;
        box(14, y, w - 28, 60, 16, fog);
        let left = 31;
        if (name === "书签" || name === "历史记录") {
          const site = sites.find((a) => sub.includes(a[2]));
          dot(45, y + 30, 18, site ? site[3] : blue);
          txt(
            site ? site[0] : (title || "M")[0].toUpperCase(),
            45,
            y + 30,
            17,
            white,
            true,
            "center",
          );
          left = 76;
        }
        txt(
          title,
          left,
          y + (sub ? 20 : 30),
          16,
          ink,
          true,
          "left",
          w - left - 68,
        );
        if (sub)
          txt(sub, left, y + 42, 12, muted, false, "left", w - left - 68);
        hit(14, y, w - 28, 60, fn);
        icon("forward", w - 40, y + 30, muted);
      });
      if (!rows.length)
        txt("暂无" + name, w / 2, h * 0.43, 16, muted, false, "center");
      box(0, 0, w, 68, 0, white);
      hit(0, 0, w, 68, () => {});
      icon("back", 25, 34);
      hit(0, 0, 55, 66, () => this.dismiss());
      txt(name, 52, 34, 22, ink, true);
      if (name === "提示") {
        hit(0, 0, 55, 66, () => this.respond(false));
      } else if (name === "历史记录") {
        txt("清空", w - 58, 34, 15, blue);
        hit(w - 75, 0, 75, 62, () => cmd("clearHistory"));
      } else {
        icon("plus", w - 32, 34, blue);
        hit(w - 60, 0, 60, 60, () => cmd("newTab"));
      }
      return;
    }
    const over = (x, y, a, b) =>
      this.hoverX >= x &&
      this.hoverX < x + a &&
      this.hoverY >= y &&
      this.hoverY < y + b;
    const surface = (x, y, a, b, r, fill, edge = border) => {
      box(x, y, a, b, r, edge);
      box(x + 1, y + 1, a - 2, b - 2, r - 1, fill);
    };
    const center = (h + 85) / 2;
    if (t.error || s.error) {
      txt(
        "Unable to load this page",
        w / 2,
        center - 46,
        20,
        ink,
        true,
        "center",
      );
      txt(
        t.error || s.error,
        w / 2,
        center,
        13,
        muted,
        false,
        "center",
        Math.min(480, w - 32),
      );
      surface(w / 2 - 47, center + 25, 94, 34, 6, fog);
      txt("Try again", w / 2, center + 42, 13, ink, false, "center");
      hit(w / 2 - 47, center + 25, 94, 34, () => cmd("reload"));
    } else if (this.home()) {
      txt("molio", w / 2, center - 28, 54, blue, true, "center");
      const a = Math.min(216, w - 32),
        x = (w - a) / 2,
        y = center + 22;
      surface(x, y, a, 36, 6, over(x, y, a, 36) ? hover : fog);
      txt(
        "Search or enter an address",
        w / 2,
        y + 18,
        13,
        ink,
        false,
        "center",
        a - 12,
      );
      hit(x, y, a, 36, () => this.edit());
    } else {
      const buf = engine.call("f");
      if (buf && buf.byteLength === w * (h - 85) * 4) {
        const im = image.createPixelMapSync(buf, {
          size: { width: w, height: h - 85 },
          srcPixelFormat: image.PixelMapFormat.RGBA_8888,
          pixelFormat: image.PixelMapFormat.RGBA_8888,
        });
        try {
          c.drawImage(im, 0, 85, w, h - 85);
        } finally {
          im.release();
        }
      }
    }
    const glyph = (k, x, y, color = ink) => {
      for (const pts of symbols[k] || []) line(x - 8, y - 8, pts, color, 1.5);
      if (k === "reload" || k === "loading") {
        const angle = k === "reload" ? 0.23 : Date.now() / 114;
        c.strokeStyle = color;
        c.lineWidth = 1.5;
        c.beginPath();
        c.arc(x, y, 5.2, angle, angle + 4.99);
        c.stroke();
      }
    };
    const button = (k, x, y, fn, size = 32) => {
      if (fn && over(x - size / 2, y - size / 2, size, size))
        box(x - size / 2, y - size / 2, size, size, 6, hover);
      glyph(k, x, y, fn ? ink : muted);
      if (fn) hit(x - size / 2, y - size / 2, size, size, fn);
    };
    box(0, 0, w, 40, 0, frame);
    const tabs = s.tabs,
      n = Math.max(tabs.length, 1),
      space = w - 48;
    const step = (this.tabStep = Math.max(112, Math.min(164, (space + 4) / n)));
    const end = (this.tabsEnd = 8 + Math.min(space, n * step - 4));
    this.maxTabOffset = Math.max(0, n * step - 4 - space);
    const index = Math.max(
      0,
      tabs.findIndex((a) => a.id === t.id),
    );
    if (
      this.shown !== t.id ||
      this.tabWidth !== w ||
      this.lastIndex !== index
    ) {
      this.tabOffset = Math.min(
        index * step,
        Math.max(this.tabOffset, (index + 1) * step - 4 - space),
      );
      this.lastIndex = index;
      this.shown = t.id;
      this.tabWidth = w;
    }
    this.tabOffset = Math.max(0, Math.min(this.tabOffset, this.maxTabOffset));
    c.save();
    c.beginPath();
    c.rect(8, 0, end - 8, 40);
    c.clip();
    tabs.forEach((a, i) => {
      const x = 8 + i * step - this.tabOffset,
        b = step - 4,
        active = a.id === t.id;
      if (x >= end || x + b <= 8) return;
      const fill = active ? white : over(x, 6, b, 34) ? hover : frame;
      box(x, 6, b, 40, 6, active ? blue : fill);
      box(x, active ? 8 : 6, b, 40, 6, fill);
      const d = this.downloadTab === a.id;
      const iconMap = this.icons.get(a.id)?.map;
      if (iconMap && !d && !a.loading) c.drawImage(iconMap, x + 8, 16, 16, 16);
      else
        glyph(
          d ? "download" : a.loading ? "loading" : "page",
          x + 16,
          24,
          a.loading ? blue : muted,
        );
      txt(
        d
          ? "Downloads"
          : a.title || (a.url === "about:blank" ? "New tab" : host(a.url)),
        x + 32,
        24,
        12,
        ink,
        false,
        "left",
        b - 64,
      );
      hit(Math.max(8, x), 6, Math.min(x + b, end) - Math.max(8, x), 34, () =>
        cmd("selectTab", { id: a.id }),
      );
      if (x + b - 19 < end && x + b - 19 >= 8)
        button("close", x + b - 19, 24, () => this.close(a.id), 22);
    });
    c.restore();
    button("add", end + 16, 22, () => cmd("newTab"));
    box(0, 40, w, 45, 0, white);
    box(0, 84, w, 1, 0, border);
    button("back", 24, 62, t.canGoBack ? () => cmd("back") : null);
    button("forward", 60, 62, t.canGoForward ? () => cmd("forward") : null);
    button(t.loading ? "stop" : "reload", 96, 62, () =>
      cmd(t.loading ? "stop" : "reload"),
    );
    const fieldW = w - 196,
      insecure = url.startsWith("http:") && fieldW > 220;
    surface(116, 46, fieldW, 32, 6, fog, this.input.get() ? blue : border);
    if (insecure) txt("Not secure", 125, 62, 12, muted);
    else glyph("site", 131, 62);
    const left = insecure ? 198 : 146;
    hit(116, 46, left - 116, 32, () => panel("site"));
    const downloads = this.downloadTab === t.id;
    const address = downloads ? "molio://downloads/" : this.home() ? "" : url;
    if (!this.input.get() || this.searchDownloads)
      txt(
        address || "Search or enter an address",
        left,
        62,
        14,
        address ? ink : muted,
        false,
        "left",
        w - left - 88,
      );
    hit(left, 46, w - left - 80, 32, () => this.edit(downloads ? "" : address));
    const showDownloads = () => this.showDownloads();
    button("download", w - 60, 62, showDownloads);
    button("menu", w - 24, 62, () => panel("menu"));
    if (downloads) {
      this.hits = this.hits.filter((a) => a.y < 85);
      box(0, 85, w, h - 85, 0, fog);
      const x = Math.max(20, (w - 820) / 2),
        width = w - 2 * x;
      glyph("download", x + 8, 132, blue);
      txt("Downloads", x + 28, 132, 24, ink, true);
      if (s.downloads.some((d) => d.status !== "downloading")) {
        surface(w - x - 110, 117, 110, 30, 6, white);
        txt("Clear history", w - x - 55, 132, 13, ink, false, "center");
        hit(w - x - 110, 117, 110, 30, () => cmd("clearDownloads"));
      }
      surface(
        x,
        165,
        width,
        40,
        6,
        white,
        this.searchDownloads ? blue : border,
      );
      const q = this.downloadQuery || "";
      if (!this.searchDownloads)
        txt(
          q || "Search downloads",
          x + 12,
          185,
          14,
          q ? ink : muted,
          false,
          "left",
          width - 24,
        );
      hit(x, 165, width, 40, () => {
        this.searchDownloads = true;
        this.edit(q);
      });
      const list = s.downloads.filter((d) =>
        (d.name + " " + d.source)
          .toLowerCase()
          .includes(q.trim().toLowerCase()),
      );
      this.max = Math.max(0, 221 + list.length * 112 - h);
      this.offset = Math.min(this.offset, this.max);
      if (!list.length) {
        surface(x, 221, width, 86, 8, white);
        txt(
          q ? "No matching downloads" : "No downloads yet",
          w / 2,
          264,
          14,
          muted,
          false,
          "center",
        );
      }
      c.save();
      c.beginPath();
      c.rect(0, 211, w, h - 211);
      c.clip();
      list.forEach((d, i) => {
        const y = 221 + i * 112 - this.offset;
        if (y + 96 < 211 || y > h) return;
        surface(x, y, width, 96, 8, white);
        box(x + 16, y + 16, 38, 38, 6, fog);
        glyph("page", x + 35, y + 35, blue);
        txt(d.name, x + 68, y + 23, 14, ink, true, "left", width - 154);
        txt(d.source, x + 68, y + 45, 13, muted, false, "left", width - 154);
        txt(
          d.error || d.status + " · " + Math.round(d.received / 1024) + " KiB",
          x + 68,
          y + 68,
          13,
          muted,
          false,
          "left",
          width - 94,
        );
        if (d.total && d.status === "downloading")
          box(
            x + 68,
            y + 82,
            (width - 94) * Math.min(1, d.received / d.total),
            4,
            1,
            blue,
          );
        if (y + 16 >= 211) {
          if (d.path)
            button("download", w - x - 62, y + 32, () => this.save(d));
          button("close", w - x - 24, y + 32, () =>
            cmd(
              d.status === "downloading" ? "cancelDownload" : "removeDownload",
              { id: d.id },
            ),
          );
        }
      });
      c.restore();
    }
    const popup = (x, y, a, b) => {
      this.hits = [];
      hit(0, 0, w, h, () => this.dismiss());
      hit(x, y, a, b, () => {});
      box(x - 2, y + 3, a + 4, b + 2, 9, "#00000015");
      surface(x, y, a, b, 7, white);
    };
    if (this.input.get()) {
      const controls = this.hits.filter((a) => a.y < 85);
      this.hits = [];
      hit(0, 0, w, h, () => this.dismiss());
      if (!s.prompt) this.hits.push(...controls);
      const query = this.value.trim().toLowerCase();
      const list = (this.matches =
        !this.editor && !this.searchDownloads && !s.prompt && query
          ? s.history
              .filter(
                (a) =>
                  a.url !== this.value &&
                  (a.title + " " + a.url).toLowerCase().includes(query),
              )
              .slice(0, 6)
          : []);
      if (list.length) {
        popup(116, 80, fieldW, list.length * 42 + 8);
        list.forEach((a, i) => {
          const y = 84 + i * 42;
          if (over(120, y, fieldW - 8, 42) || i === this.highlight)
            box(120, y, fieldW - 8, 42, 5, hover);
          txt(
            a.title || a.url,
            128,
            y + 12,
            13,
            ink,
            false,
            "left",
            fieldW - 24,
          );
          txt(a.url, 128, y + 30, 11, muted, false, "left", fieldW - 24);
          hit(120, y, fieldW - 8, 42, () => open(a.url));
        });
      }
    } else if (this.panel === "site") {
      popup(120, 82, 244, 68);
      txt(
        this.home() ? "Local page" : host(url),
        134,
        103,
        14,
        ink,
        true,
        "left",
        212,
      );
      txt(
        url.startsWith("http:")
          ? "Not secure"
          : url.startsWith("https:")
            ? "HTTPS"
            : "Browser content",
        134,
        132,
        12,
        muted,
      );
    } else if (this.panel) {
      const mode = s.uaMode || "auto",
        device = s.desktop ? "Desktop" : "Mobile";
      const ctx = this.contextTab;
      const restore = [
        "Reopen closed tab",
        this.closed.length ? () => this.reopen() : null,
      ];
      const add = ["New tab", () => cmd("newTab")];
      const rows =
        this.panel === "settings"
          ? [
              ["User agent", null],
              ...["auto", "desktop", "mobile"].map((m, i) => [
                ["Automatic · " + device, "Desktop", "Mobile"][i],
                () => {
                  if (s.downloads.some((d) => d.status === "downloading")) {
                    this.getUIContext().getPromptAction().showToast({
                      message: "Wait for active downloads to finish",
                    });
                    return;
                  }
                  if (this.downloadTab)
                    this.restoreDownloadIndex = s.tabs.findIndex(
                      (a) => a.id === this.downloadTab,
                    );
                  cmd("setUa", { mode: m });
                },
                m === mode ? "✓" : "",
              ]),
              ["Switching identity reloads tabs", null],
            ]
          : this.panel === "tab"
            ? [
                add,
                ["Reload", () => cmd("reload", { tab: ctx.id })],
                ["Duplicate", () => cmd("newTab", { url: ctx.url })],
                restore,
                ["Close tab", () => this.close(ctx.id)],
              ]
            : [
                add,
                restore,
                ["Downloads", showDownloads],
                ["Page zoom"],
                ["Settings", () => panel("settings"), "›"],
                ["Bookmarks", () => panel("书签")],
                [
                  saved ? "Remove bookmark" : "Add bookmark",
                  this.home() ? null : () => cmd("bookmark"),
                ],
                ["History", () => panel("历史记录")],
                ["Quit molio", () => getContext(this).terminateSelf()],
              ];
      const x = Math.min(w - 252, this.panel === "tab" ? this.menuX : w - 252),
        y = this.panel === "tab" ? 40 : 82;
      popup(x, y, 244, rows.length * 34 + 10);
      rows.forEach(([label, fn, hint], i) => {
        const top = y + 5 + 34 * i;
        if (fn && over(x + 5, top, 234, 34)) box(x + 5, top, 234, 34, 6, hover);
        txt(
          label,
          x + 13,
          top + 17,
          13,
          fn || label === "Page zoom" ? ink : muted,
        );
        if (fn) hit(x + 5, top, 234, 34, fn);
        if (hint) txt(hint, x + 226, top + 17, 15, blue, true, "center");
        if (label === "Page zoom") {
          button("remove", x + 133, top + 17, () => this.zoom(-1));
          txt(
            Math.round(t.zoom * 100) + "%",
            x + 173,
            top + 17,
            12,
            ink,
            false,
            "center",
          );
          hit(x + 151, top, 44, 34, () => this.zoom(0));
          button("add", x + 216, top + 17, () => this.zoom(1));
        }
      });
    }
  }
}
loadDocument(new Browser(undefined, {}));
