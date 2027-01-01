use super::*;

#[test]
fn iframe_srcdoc_reads_the_current_unqualified_markup_verbatim() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const doc = document.implementation.createHTMLDocument('');
        const frame = doc.createElement('iframe');
        frame.setAttributeNS('urn:test', 'srcdoc', 'other');
        if (frame.srcdoc !== '') return 'missing';
        const markup = '<!doctype html>\n<p data-k="&amp;">é 🌿</p>'.repeat(64);
        frame.setAttributeNS(null, 'srcdoc', markup);
        if (frame.srcdoc !== markup) return 'markup';
        frame.setAttributeNS(null, 'srcdoc', '<b>new</b>');
        if (frame.srcdoc !== '<b>new</b>') return 'replacement';
        frame.removeAttributeNS(null, 'srcdoc');
        if (frame.srcdoc !== '' || frame.getAttributeNS('urn:test', 'srcdoc') !== 'other') return 'removed';
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn foreign_element_attribute_mixins_validate_their_own_interfaces() {
    let mut vm = new_parsed_test_vm(
        "https://html-foreign-shared-members.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const frame = document.body.appendChild(document.createElement('iframe'));
  const nodes = [
    document.createElement('div'),
    document.createElementNS('http://www.w3.org/2000/svg', 'g'),
    document.createElementNS('http://www.w3.org/1998/Math/MathML', 'math'),
  ];
  const w = frame.contentWindow;
  for (const [i, C] of [w.HTMLElement, w.SVGElement, w.MathMLElement].entries()) {
    const right = nodes[i], wrong = nodes[(i + 1) % nodes.length];
    for (const key of ['dataset', 'autofocus', 'nonce', 'tabIndex']) {
      const {get, set} = Object.getOwnPropertyDescriptor(C.prototype, key);
      if (get.call(right) !== right[key]) return 'valid ' + key;
      for (const fn of [get, set].filter(Boolean)) {
        try { fn.call(wrong, {valueOf() { throw Error('converted'); }}); return 'accepted ' + key; }
        catch (e) { if (!(e instanceof w.TypeError)) throw e; }
      }
    }
  }
  return 'ok';
})()
"##,
        )
        .expect("validate HTMLOrSVGElement mixin accessors per prototype");
    assert_eq!(result, "ok");
}

#[test]
fn iframe_loading_and_global_keywords_follow_live_attribute_changes() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            for (const [tag, prop, name, keyword, fallback] of [
                ['iframe','loading','loading','lazy','eager'],
                ['div','dir','dir','rtl',''],
                ['input','inputMode','inputmode','tel',''],
                ['input','enterKeyHint','enterkeyhint','next','']
            ]) {
                const el = document.createElement(tag);
                el.setAttributeNS('urn:other', 'n:' + name, keyword);
                if (el[prop] !== fallback) return false;
                el.setAttribute(name, keyword.toUpperCase());
                if (el[prop] !== keyword) return false;
                el.setAttribute(name, keyword + ' ');
                if (el[prop] !== fallback) return false;
                el.removeAttribute(name);
                if (el[prop] !== fallback) return false;
            }
            return true;
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn html_reflected_legacy_unsigned_attributes() {
    let mut vm =
        new_storage_test_vm("https://reflected-html-reflected-legacy-unsigned-attributes.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["col", "span", "span", "4", "3", 1, 3], ["marquee", "vspace", "vspace", "9", "7", 0, 7]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[test]
fn marquee_behavior_and_direction_reflect_raw_motion_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://marquee-motion-reflection.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const el=document.createElement('marquee');
  for (const [name, value] of [['behavior','AlTeRnAtE'],['direction','LEFT']]) {
    if (el[name] !== '') return 'missing '+name;
    el[name]=value;
    if (el.getAttribute(name)!==value) return 'write '+name;
    el.setAttribute(name,' unknown ');
    if (el[name] !== ' unknown ') return 'read '+name;
    el.removeAttribute(name);
    if (el[name] !== '') return 'removal';
    const {set}=Object.getOwnPropertyDescriptor(HTMLMarqueeElement.prototype,name);
    try {set.call(document.createElement('div'),value); return 'brand';}
    catch(e) {if (!(e instanceof TypeError)) throw e;}
  }
  return 'ok';
})()
"##,
        )
        .expect("reflect marquee behavior and direction as DOMStrings");
    assert_eq!(result, "ok");
}

#[test]
fn meta_string_attributes_keep_member_spelling_and_conversion_order() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const meta = document.createElement('meta');
        for (const [member, name] of [['content', 'content'], ['httpEquiv', 'http-equiv']]) {
            if (meta[member] !== '') return member + ' missing';
            meta[member] = { toString: () => 'a  b' };
            if (meta.getAttribute(name) !== 'a  b') return member + ' set';
            meta.setAttribute(name, 'other');
            if (meta[member] !== 'other') return member + ' live';
            meta.removeAttribute(name);
            if (meta[member] !== '') return member + ' removal';
            const {set} = Object.getOwnPropertyDescriptor(HTMLMetaElement.prototype, member);
            let called = false;
            try {
                set.call(document.createElement('div'), { toString() { called = true; return ''; } });
                return member + ' receiver';
            } catch (e) { if (!(e instanceof TypeError) || called) return member + ' order'; }
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn meta_reflection_preserves_namespaced_metadata() {
    let mut vm =
        new_storage_html_test_vm("https://meta-reflection-preserves-namespaced-metadata.test/");
    let result = vm.eval(r#"
        (() => {
          for (const doc of [document, document.implementation.createHTMLDocument('')]) {
            for (const [prop, attr] of [['content', 'content'], ['httpEquiv', 'http-equiv']]) {
              const meta = doc.createElement('meta');
              meta.setAttributeNS('urn:other', attr, 'foreign');
              if (meta[prop] !== '') return false;
              meta[prop] = 'local';
              if (meta[prop] !== 'local' || meta.getAttributeNS(null, attr) !== 'local') return false;
              meta.removeAttributeNS(null, attr);
              if (meta[prop] !== '' || meta.getAttributeNS('urn:other', attr) !== 'foreign') return false;
              const second = doc.createElement('meta');
              second[prop] = 'first';
              second.setAttributeNS('urn:other', attr, 'second');
              second.removeAttributeNS(null, attr);
              if (second[prop] !== '') return false;
            }
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn borrowed_shared_attribute_accessors_require_the_declaring_html_interface() {
    let mut vm = new_parsed_test_vm(
        "https://reflected-legacy-member-owners.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const other = document.body.appendChild(document.createElement('iframe')).contentWindow;
  let conversions = 0;
  const input = {toString() { ++conversions; return 'changed'; }};
  for (const [prop, tags] of [
    ['name', ['input', 'button', 'select', 'iframe', 'embed', 'textarea']],
    ['align', ['p', 'div', 'table', 'hr', 'td', 'img', 'input']],
    ['compact', ['ol', 'ul', 'dl', 'menu', 'dir']],
  ]) {
    for (const tag of tags) {
      const el = document.createElement(tag);
      const wrong = document.createElement(tag === tags[0] ? tags[1] : tags[0]);
      const proto = Object.getPrototypeOf(other.document.createElement(tag));
      const {get, set} = Object.getOwnPropertyDescriptor(proto, prop);
      set.call(el, 'yes');
      if (get.call(el) !== (prop === 'compact' ? true : 'yes')) return tag + ' positive';
      for (const fn of [get, set]) {
        try { fn.call(wrong, input); return tag + '.' + prop; }
        catch (e) { if (!(e instanceof other.TypeError)) throw e; }
      }
    }
  }
  return conversions === 0 ? 'ok' : 'converted';
})()
"##,
        )
        .expect("check owners of shared name, align and compact accessors");
    assert_eq!(result, "ok");
}

#[test]
fn html_media_quote_mod_time_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };
              const absent = (prototype, name) => {
                assert(
                  Object.getOwnPropertyDescriptor(prototype, name) === undefined,
                  `${prototype.constructor.name}.${name} should be absent`
                );
              };

              accessor(HTMLHtmlElement.prototype, "version");
              accessor(HTMLMediaElement.prototype, "preload");
              accessor(HTMLQuoteElement.prototype, "cite");
              accessor(HTMLModElement.prototype, "cite");
              accessor(HTMLModElement.prototype, "dateTime");
              accessor(HTMLTimeElement.prototype, "dateTime");
              for (const name of ["version", "preload", "cite", "dateTime"]) {
                absent(HTMLElement.prototype, name);
              }
              assert(!own(HTMLAudioElement.prototype, "preload"), "audio should inherit preload");
              assert(!own(HTMLVideoElement.prototype, "preload"), "video should inherit preload");

              const html = document.documentElement;
              const audio = document.createElement("audio");
              const video = document.createElement("video");
              const q = document.createElement("q");
              const blockquote = document.createElement("blockquote");
              const ins = document.createElement("ins");
              const del = document.createElement("del");
              const time = document.createElement("time");
              const div = document.createElement("div");
              document.body.append(audio, video, q, blockquote, ins, del, time, div);

              for (const [element, names, label] of [
                [html, ["version"], "html"],
                [audio, ["preload"], "audio"],
                [video, ["preload"], "video"],
                [q, ["cite"], "q"],
                [blockquote, ["cite"], "blockquote"],
                [ins, ["cite", "dateTime"], "ins"],
                [del, ["cite", "dateTime"], "del"],
                [time, ["dateTime"], "time"]
              ]) {
                for (const name of names) {
                  assert(!own(element, name), `${label}.${name} should not be own before set`);
                }
              }
              for (const name of ["version", "preload", "cite", "dateTime"]) {
                assert(!(name in div), `div.${name} should be absent`);
              }

              html.version = "4.01";
              audio.preload = "metadata";
              video.preload = "none";
              q.cite = "refs/q.html";
              blockquote.cite = "refs/quote.html";
              ins.cite = "refs/ins.html";
              ins.dateTime = "2026-06-19";
              del.cite = "refs/del.html";
              del.dateTime = "2026-06-20";
              time.dateTime = "2026-06-21";

              assert(html.version === "4.01" && html.getAttribute("version") === "4.01", "html version");
              assert(audio.preload === "metadata" && audio.getAttribute("preload") === "metadata", "audio preload");
              assert(video.preload === "none" && video.getAttribute("preload") === "none", "video preload");
              audio.preload = "invalid";
              assert(audio.preload === "auto" && audio.getAttribute("preload") === "invalid", "audio invalid preload");
              assert(q.cite === "https://example.com/base/refs/q.html", "q cite URL");
              assert(blockquote.cite === "https://example.com/base/refs/quote.html", "blockquote cite URL");
              assert(ins.cite === "https://example.com/base/refs/ins.html", "ins cite URL");
              assert(ins.dateTime === "2026-06-19", "ins dateTime");
              assert(del.cite === "https://example.com/base/refs/del.html", "del cite URL");
              assert(del.dateTime === "2026-06-20", "del dateTime");
              assert(time.dateTime === "2026-06-21", "time dateTime");

              for (const [element, names, label] of [
                [html, ["version"], "html"],
                [audio, ["preload"], "audio"],
                [video, ["preload"], "video"],
                [q, ["cite"], "q"],
                [blockquote, ["cite"], "blockquote"],
                [ins, ["cite", "dateTime"], "ins"],
                [del, ["cite", "dateTime"], "del"],
                [time, ["dateTime"], "time"]
              ]) {
                for (const name of names) {
                  assert(!own(element, name), `${label}.${name} should not be own after set`);
                  assert(delete element[name], `${label}.${name} delete`);
                  assert(!own(element, name), `${label}.${name} should stay inherited`);
                }
              }
              assert(html.version === "4.01", "html version after delete");
              assert(audio.preload === "auto", "audio preload after delete");
              assert(q.cite === "https://example.com/base/refs/q.html", "q cite after delete");
              assert(ins.dateTime === "2026-06-19", "ins dateTime after delete");
              assert(time.dateTime === "2026-06-21", "time dateTime after delete");
              return "ok";
            })()
            "#,
        )
        .expect("HTML/media/quote/mod/time owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn label_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };

              accessor(HTMLOptGroupElement.prototype, "label");
              accessor(HTMLOptionElement.prototype, "label");
              accessor(HTMLTrackElement.prototype, "label");
              assert(!own(HTMLElement.prototype, "label"), "label should not be on HTMLElement.prototype");
              assert(!("label" in document.createElement("div")), "div should not expose label");
              assert(!("label" in document.createElement("select")), "select should not expose label");

              const optgroup = document.createElement("optgroup");
              const option = document.createElement("option");
              const track = document.createElement("track");
              option.textContent = "Fallback";
              document.body.append(optgroup, option, track);

              for (const [element, tag] of [[optgroup, "optgroup"], [option, "option"], [track, "track"]]) {
                assert(!own(element, "label"), `${tag}.label should not be own before set`);
              }
              assert(optgroup.label === "", "optgroup default label");
              assert(option.label === "Fallback", "option label fallback");
              assert(track.label === "", "track default label");

              optgroup.label = "Group";
              option.label = "Explicit";
              track.label = "English";
              assert(optgroup.label === "Group" && optgroup.getAttribute("label") === "Group", "optgroup label");
              assert(option.label === "Explicit" && option.getAttribute("label") === "Explicit", "option label");
              assert(track.label === "English" && track.getAttribute("label") === "English", "track label");

              for (const [element, tag] of [[optgroup, "optgroup"], [option, "option"], [track, "track"]]) {
                assert(!own(element, "label"), `${tag}.label should not be own after set`);
                assert(delete element.label, `${tag}.label delete`);
                assert(!own(element, "label"), `${tag}.label should stay inherited`);
              }
              assert(optgroup.label === "Group", "optgroup label after delete");
              assert(option.label === "Explicit", "option label after delete");
              assert(track.label === "English", "track label after delete");
              option.removeAttribute("label");
              assert(option.label === "Fallback", "option label fallback after attribute removal");
              return "ok";
            })()
            "#,
        )
        .expect("label owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn frame_legacy_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };

              const frameNames = ["scrolling", "frameBorder", "longDesc", "marginHeight", "marginWidth"];
              for (const name of frameNames) {
                accessor(HTMLFrameElement.prototype, name);
                accessor(HTMLIFrameElement.prototype, name);
                assert(!own(HTMLElement.prototype, name), `${name} should not be on HTMLElement.prototype`);
                assert(!(name in document.createElement("div")), `${name} should not be on div`);
              }
              accessor(HTMLImageElement.prototype, "longDesc");
              for (const name of ["scrolling", "frameBorder", "marginHeight", "marginWidth"]) {
                assert(!(name in document.createElement("img")), `${name} should not be on img`);
              }

              const frame = document.createElement("frame");
              const iframe = document.createElement("iframe");
              const img = document.createElement("img");
              document.body.append(frame, iframe, img);

              for (const [element, label] of [[frame, "frame"], [iframe, "iframe"]]) {
                for (const name of frameNames) {
                  assert(!own(element, name), `${label}.${name} should not be own before set`);
                }
                element.scrolling = `${label}-scroll`;
                element.frameBorder = `${label}-border`;
                element.longDesc = `https://assets.example/${label}-desc`;
                element.marginHeight = null;
                element.marginWidth = `${label}-width`;
                assert(element.scrolling === `${label}-scroll`, `${label} scrolling`);
                assert(element.getAttribute("scrolling") === `${label}-scroll`, `${label} scrolling attr`);
                assert(element.frameBorder === `${label}-border`, `${label} frameBorder`);
                assert(element.getAttribute("frameborder") === `${label}-border`, `${label} frameBorder attr`);
                assert(element.longDesc === `https://assets.example/${label}-desc`, `${label} longDesc`);
                assert(element.getAttribute("longdesc") === `https://assets.example/${label}-desc`, `${label} longDesc attr`);
                assert(element.marginHeight === "", `${label} marginHeight null`);
                assert(element.getAttribute("marginheight") === "", `${label} marginHeight attr`);
                assert(element.marginWidth === `${label}-width`, `${label} marginWidth`);
                assert(element.getAttribute("marginwidth") === `${label}-width`, `${label} marginWidth attr`);
                for (const name of frameNames) {
                  assert(!own(element, name), `${label}.${name} should not be own after set`);
                  assert(delete element[name], `${label}.${name} delete`);
                  assert(!own(element, name), `${label}.${name} should stay inherited`);
                }
              }

              assert(!own(img, "longDesc"), "img.longDesc should not be own before set");
              img.longDesc = "https://assets.example/image-desc";
              assert(img.longDesc === "https://assets.example/image-desc", "image longDesc");
              assert(img.getAttribute("longdesc") === "https://assets.example/image-desc", "image longDesc attr");
              assert(!own(img, "longDesc"), "img.longDesc should not be own after set");
              assert(delete img.longDesc, "img.longDesc delete");
              assert(!own(img, "longDesc"), "img.longDesc should stay inherited");
              assert(img.longDesc === "https://assets.example/image-desc", "image longDesc after delete");
              return "ok";
            })()
            "#,
        )
        .expect("frame legacy owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn interest_invoker_links_resolve_ids_and_keep_explicit_element_references() {
    let mut vm = new_parsed_test_vm(
        "https://interest-invoker-hyperlink-owners.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const target=document.createElement('div');
  target.id='target';
  const other=document.createElement('div');
  document.body.append(target,other);
  for (const el of [document.createElement('a'), document.createElement('area'),
                    document.createElementNS('http://www.w3.org/2000/svg','a'), document.createElement('button')]) {
    document.body.append(el);
    el.setAttribute('interestfor','target');
    if (el.interestForElement!==target) return 'lookup '+el.localName;
    el.interestForElement=other;
    if (el.interestForElement!==other || el.getAttribute('interestfor')!=='') return 'explicit';
    try { el.interestForElement={}; return 'conversion'; }
    catch (e) { if (!(e instanceof TypeError)) throw e; }
    el.interestForElement=null;
    if (el.interestForElement!==null || el.hasAttribute('interestfor')) return 'clear';
  }
  return 'ok';
})()
"##,
        )
        .expect("expose interestForElement on HTML and SVG hyperlinks");
    assert_eq!(result, "ok");
}

#[test]
fn interest_invokers_follow_live_link_and_menu_state() {
    let mut vm = new_parsed_test_vm(
        "https://interest-invokers.test/",
        "<!doctype html><body><div id=tip></div>",
    );
    vm.eval(
        r##"
(() => {
  const tip = document.getElementById("tip");
  const events = [];
  for (const type of ["interest", "loseinterest"])
    tip.addEventListener(type, event => events.push([type, event.source]));

  function focus(source, expected, parent = document.body) {
    source.tabIndex = 0;
    source.setAttribute("interestfor", "tip");
    parent.append(source);
    source.focus({focusVisible: true});
    if (document.activeElement !== source) throw Error("focus failed on " + source.outerHTML);
    source.blur();
    if (events.length !== (expected ? 2 : 0) || events.some(([, node]) => node !== source) ||
        (expected && events.map(([type]) => type).join() !== "interest,loseinterest"))
      throw Error("unexpected interest events for " + source.outerHTML);
    events.length = 0;
  }

  focus(document.createElement("input"), false);
  focus(document.createElement("div"), false);
  focus(document.createElement("button"), true);
  const html = document.createElement("a");
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "a");
  for (const link of [html, svg]) {
    focus(link, false);
    if (link.interestForElement !== tip) throw Error("missing reflected target");
    link.setAttribute("href", "");
    focus(link, true);
    link.removeAttribute("href");
    focus(link, false);
  }
  svg.setAttributeNS("http://www.w3.org/1999/xlink", "xlink:href", "#tip");
  focus(svg, true);

  const bar = document.body.appendChild(document.createElement("menubar"));
  const group = bar.appendChild(document.createElement("fieldset"));
  const legacy = document.body.appendChild(document.createElement("menu"));
  for (const tag of ["menuitem", "menuitemcheckbox", "menuitemradio"]) {
    const item = document.createElement(tag);
    focus(item, true, group);
    group.disabled = true;
    item.focus({focusVisible: true});
    if (events.length) throw Error("disabled " + tag + " expressed interest");
    group.disabled = false;
    focus(item, false, legacy);
    focus(item, true, group);
  }
  focus(document.createElement("div"), false, bar);

  const fieldset = document.body.appendChild(document.createElement("fieldset"));
  fieldset.innerHTML = '<button interestfor="tip">Item</button>';
  const button = fieldset.firstChild;
  for (const control of [button, fieldset]) {
    control.disabled = true;
    button.dispatchEvent(new MouseEvent("mouseover"));
    if (events.length) throw Error("disabled button expressed interest");
    control.disabled = false;
  }
})()
"##,
    )
    .expect("interest events should follow the current invoker, independently of IDL reflection");
}

#[test]
fn focus_interest_requires_visible_focus() {
    let mut vm = new_parsed_test_vm(
        "https://focus-interest.test/",
        "<!doctype html><button interestfor=tip>Show</button><div id=tip popover=hint></div>",
    );
    vm.eval(
        r#"
(() => {
  const button = document.querySelector("button");
  const hint = document.querySelector("[popover]");
  const events = [];
  for (const type of ["interest", "loseinterest"])
    hint.addEventListener(type, e => events.push(e.type));

  function check(visible) {
    button.focus({focusVisible: visible});
    if (document.activeElement !== button || button.matches(":focus-visible") !== visible)
      throw Error("unexpected focus state");
    if (hint.matches(":popover-open") !== visible) throw Error("unexpected hint visibility");
    button.blur();
    const expected = visible ? "interest,loseinterest" : "";
    if (events.splice(0).join() !== expected) throw Error("unexpected interest events");
    if (hint.matches(":popover-open")) hint.hidePopover();
  }
  check(false);
  check(true);
  check(false);
})()
"#,
    )
    .expect("focus interest and its hint should follow focus visibility");
}

#[test]
fn focus_interest_follows_the_invoker_across_focused_descendants() {
    let mut vm = new_parsed_test_vm(
        "https://descendant-interest.test/",
        "<!doctype html><button interestfor=tip><span tabindex=0>one</span><span tabindex=0>two</span></button><div id=tip popover=hint>hint</div>",
    );
    vm.eval(
        r#"
(() => {
  const invoker = document.querySelector("button");
  const [one, two] = invoker.children;
  const hint = document.getElementById("tip");
  const events = [];
  for (const type of ["interest", "loseinterest"])
    hint.addEventListener(type, e => events.push(e));

  one.focus({focusVisible: false});
  one.blur();
  if (events.length || hint.matches(":popover-open")) throw Error("non-visible focus");
  one.focus({focusVisible: true});
  if (document.activeElement !== one || !hint.matches(":popover-open"))
    throw Error("visible descendant focus did not open the hint");
  for (const node of [two, invoker, one]) {
    node.focus({focusVisible: true});
    if (document.activeElement !== node || events.length !== 1)
      throw Error("focus within the invoker interrupted interest");
  }
  two.focus({focusVisible: false});
  if (events.length !== 1) throw Error("focus visibility change interrupted interest");
  two.blur();
  if (events.map(e => e.type).join() !== "interest,loseinterest" ||
      events.some(e => e.source !== invoker)) throw Error("unexpected interest events");
})()
"#,
    )
    .expect("the invoker should gain and lose interest once across descendant focus changes");
}

#[test]
fn focus_interest_uses_the_invoker_around_a_slot() {
    let mut vm = new_parsed_test_vm(
        "https://slotted-interest.test/",
        "<!doctype html><div><span tabindex=0>child</span></div>",
    );
    vm.eval(
        r#"
(() => {
  const host = document.querySelector("div");
  const root = host.attachShadow({mode: "open"});
  root.innerHTML = "<button interestfor=tip><slot></slot></button><div id=tip></div>";
  const sources = [];
  for (const type of ["interest", "loseinterest"])
    root.lastChild.addEventListener(type, e => sources.push(e.source));
  host.firstChild.focus({focusVisible: true});
  host.firstChild.blur();
  if (sources.length !== 2 || sources.some(source => source !== root.firstChild))
    throw Error("missing slotted invoker");
})()
"#,
    )
    .expect("slotted children should express interest through their flat tree ancestors");
}

#[test]
fn canceled_or_interrupted_interest_does_not_activate_or_report_a_loss() {
    let mut vm = new_parsed_test_vm(
        "https://interest-cancellation.test/",
        "<!doctype html><button id=show interestfor=tip>Show</button><div id=tip popover=hint></div><div id=other popover=hint></div>",
    );
    vm.eval(
        r##"
(() => {
  const invoker = document.getElementById("show");
  const tip = document.getElementById("tip");
  const other = document.getElementById("other");
  const log = [];
  for (const target of [tip, other]) {
    for (const type of ["interest", "beforetoggle", "loseinterest"])
      target.addEventListener(type, event => log.push(target.id + ":" + event.type));
  }
  const focusAndBlur = () => {
    invoker.focus({focusVisible: true});
    invoker.blur();
  };
  const expectNoActivation = (expected = "tip:interest") => {
    if (log.join() !== expected || tip.matches(":popover-open") ||
        other.matches(":popover-open")) throw Error(JSON.stringify(log));
    log.length = 0;
  };
  let canceled;
  tip.addEventListener("interest", event => {
    event.preventDefault();
    canceled = event;
  }, {once: true});
  focusAndBlur();
  if (!canceled?.isTrusted || !canceled.cancelable || !canceled.defaultPrevented ||
      canceled.source !== invoker || new InterestEvent("interest").cancelable)
    throw Error("unexpected interest flags");
  expectNoActivation();

  tip.addEventListener("interest", () => { invoker.interestForElement = other; }, {once: true});
  focusAndBlur();
  expectNoActivation();
  invoker.interestForElement = tip;
  tip.addEventListener("interest", () => invoker.blur(), {once: true});
  focusAndBlur();
  expectNoActivation();

  tip.addEventListener("interest", () => {
    invoker.blur();
    tip.addEventListener("interest", event => event.preventDefault(), {once: true});
    invoker.focus({focusVisible: true});
  }, {once: true});
  focusAndBlur();
  expectNoActivation("tip:interest,tip:interest");

  invoker.focus({focusVisible: true});
  if (!tip.matches(":popover-open")) throw Error("next focus failed to open the popover");
  invoker.blur();
  if (log.slice(0, 3).join() !== "tip:interest,tip:beforetoggle,tip:loseinterest")
    throw Error(JSON.stringify(log));
})()
"##,
    )
    .expect("only an accepted interest can open a popover or be lost on blur");
}

#[test]
fn ping_lists_preserve_raw_tokens_and_distinguish_attribute_namespaces() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        for (const link of [document.createElement('a'), document.createElement('area'),
                            document.createElementNS('http://www.w3.org/2000/svg', 'a')]) {
            link.setAttributeNS('urn:test', 'ping', 'other');
            if (link.ping !== '') return 'foreign';
            link.ping = './a  \ud800\t../b';
            const expected = './a  \ufffd\t../b';
            if (link.ping !== expected || link.getAttributeNS(null, 'ping') !== expected) return 'tokens';
            if (link.getAttributeNS('urn:test', 'ping') !== 'other') return 'namespace';
            const marker = {};
            try { link.ping = { toString() { throw marker; } }; return 'accepted'; }
            catch (error) { if (error !== marker || link.ping !== expected) return 'exception'; }
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn details_open_reflection_respects_group_exclusivity_and_presence() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {
        const first = document.createElement('details');
        const second = document.createElement('details');
        first.name = second.name = 'group';
        document.body.append(first, second);
        first.setAttributeNS('urn:test', 'open', 'foreign');
        if (first.open) return 'namespace';
        first.open = 'false';
        if (!first.open || first.getAttributeNS(null, 'open') !== '') return 'presence';
        second.open = true;
        if (first.open || !second.open) return 'exclusivity';
        first.name = 'other';
        first.open = true;
        if (!first.open || !second.open) return 'independent';
        first.name = 'group';
        if (first.open || !second.open) return 'rename';
        second.open = 0;
        if (second.hasAttribute('open') || first.getAttributeNS('urn:test', 'open') !== 'foreign')
            return 'removal';
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn preload_link_image_sizes_round_trips_independently_from_the_source_set() {
    let mut vm = new_parsed_test_vm(
        "https://link-image-sizes-reflection.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const link = document.createElement('link');
  if (link.imageSizes !== '') return 'absent';
  link.rel='preload';
  link.as='image';
  link.imageSrcset='small.png 300w, large.png 900w';
  link.imageSizes={toString(){return '(width <= 600px) 100vw, 40vw';}};
  if (link.getAttribute('imagesizes') !== '(width <= 600px) 100vw, 40vw') return 'write';
  link.setAttribute('imagesizes','  auto, 25vw ');
  if (link.imageSizes !== '  auto, 25vw ') return 'read';
  link.removeAttribute('imagesizes');
  if (link.imageSizes !== '' || link.imageSrcset !== 'small.png 300w, large.png 900w') return 'separation';
  return 'ok';
})()
"##,
        )
        .expect("expose imageSizes on responsive preload links");
    assert_eq!(result, "ok");
}

#[test]
fn link_image_srcset_reflects_candidates_as_a_usv_string() {
    let mut vm = new_storage_html_test_vm("https://link-image-srcset.test/");
    let result = vm.eval(r##"
        (() => {
            const link = document.createElement('link');
            const proto = Object.getOwnPropertyDescriptor(HTMLLinkElement.prototype, 'imageSrcset');
            if (!proto || !proto.get || !proto.set || link.imageSrcset !== '') return 'initial';
            link.setAttribute('imagesrcset', 'a.png 1x, ../b.png 2x');
            if (link.imageSrcset !== 'a.png 1x, ../b.png 2x') return 'content attribute';
            link.imageSrcset = 'sm.png 320w, \ud800.png 640w';
            const expected = 'sm.png 320w, \ufffd.png 640w';
            if (link.getAttribute('imagesrcset') !== expected || Object.hasOwn(link, 'imageSrcset')) {
                return 'property';
            }
            try {
                link.imageSrcset = Symbol();
                return 'accepted symbol';
            } catch (error) {
                if (!(error instanceof TypeError) || link.imageSrcset !== expected) return 'conversion';
            }
            link.removeAttribute('imagesrcset');
            return link.imageSrcset === '' ? 'ok' : 'removed';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn resource_legacy_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r##"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };
              const absentFromPlainHtml = (name) => {
                assert(!own(HTMLElement.prototype, name), `${name} should not be on HTMLElement.prototype`);
                assert(!(name in document.createElement("div")), `${name} should not be on div`);
              };

              accessor(HTMLAreaElement.prototype, "alt");
              accessor(HTMLImageElement.prototype, "alt");
              accessor(HTMLImageElement.prototype, "useMap");
              accessor(HTMLImageElement.prototype, "srcset");
              accessor(HTMLImageElement.prototype, "lowsrc");
              accessor(HTMLImageElement.prototype, "decoding");
              accessor(HTMLSourceElement.prototype, "srcset");
              accessor(HTMLObjectElement.prototype, "useMap");
              for (const name of ["alt", "useMap", "srcset", "lowsrc", "decoding"]) {
                absentFromPlainHtml(name);
              }

              const area = document.createElement("area");
              const image = document.createElement("img");
              const source = document.createElement("source");
              const object = document.createElement("object");
              document.body.append(area, image, source, object);

              for (const [element, names, label] of [
                [area, ["alt"], "area"],
                [image, ["alt", "useMap", "srcset", "lowsrc", "decoding"], "image"],
                [source, ["srcset"], "source"],
                [object, ["useMap"], "object"]
              ]) {
                for (const name of names) {
                  assert(!own(element, name), `${label}.${name} should not be own before set`);
                }
              }

              area.alt = "map alt";
              image.alt = "image alt";
              image.useMap = "#main-map";
              image.srcset = "small.png 1x, large.png 2x";
              image.lowsrc = "https://assets.example/low.png";
              image.decoding = "ASYNC";
              source.srcset = "source-small.png 1x";
              object.useMap = "#object-map";

              assert(area.alt === "map alt" && area.getAttribute("alt") === "map alt", "area alt");
              assert(image.alt === "image alt" && image.getAttribute("alt") === "image alt", "image alt");
              assert(image.useMap === "#main-map" && image.getAttribute("usemap") === "#main-map", "image useMap");
              assert(image.srcset === "small.png 1x, large.png 2x", "image srcset");
              assert(image.lowsrc === "https://assets.example/low.png", "image lowsrc");
              assert(image.decoding === "async" && image.getAttribute("decoding") === "ASYNC", "image decoding canonical");
              image.decoding = "invalid";
              assert(image.decoding === "auto", "image decoding invalid");
              assert(source.srcset === "source-small.png 1x" && source.getAttribute("srcset") === "source-small.png 1x", "source srcset");
              assert(object.useMap === "#object-map" && object.getAttribute("usemap") === "#object-map", "object useMap");

              for (const [element, names, label] of [
                [area, ["alt"], "area"],
                [image, ["alt", "useMap", "srcset", "lowsrc", "decoding"], "image"],
                [source, ["srcset"], "source"],
                [object, ["useMap"], "object"]
              ]) {
                for (const name of names) {
                  assert(!own(element, name), `${label}.${name} should not be own after set`);
                  assert(delete element[name], `${label}.${name} delete`);
                  assert(!own(element, name), `${label}.${name} should stay inherited`);
                }
              }
              assert(image.useMap === "#main-map", "image useMap after delete");
              assert(image.decoding === "auto", "image decoding after delete");
              assert(source.srcset === "source-small.png 1x", "source srcset after delete");
              assert(object.useMap === "#object-map", "object useMap after delete");
              return "ok";
            })()
            "##,
        )
        .expect("resource legacy owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn input_and_embed_reflect_unsigned_spacing_on_their_own_prototypes() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement("input");
              const embed = document.createElement("embed");
              for (const [element, other] of [[input, embed], [embed, input]]) {
                for (const name of ["hspace", "vspace"]) {
                  const { get, set } = Object.getOwnPropertyDescriptor(element.constructor.prototype, name);
                  if (element[name] !== 0) return "missing attribute";
                  element.setAttribute(name, " +42px");
                  if (element[name] !== 42) return "parse";
                  element[name] = 7.5;
                  if (element.getAttribute(name) !== "7" || Object.hasOwn(element, name)) return "write";
                  element.removeAttribute(name);
                  if (element[name] !== 0) return "remove";
                  element[name] = 0x80000000;
                  if (element.getAttribute(name) !== "0") return "overflow";

                  const value = { valueOf() { throw new Error("converted before receiver check"); } };
                  for (const accessor of [get, set]) {
                    try {
                      accessor.call(other, value);
                      return "wrong receiver accepted";
                    } catch (e) {
                      if (!(e instanceof TypeError)) throw e;
                    }
                  }
                }
              }
              return "ok";
            })()
            "#,
        )
        .expect("input and embed spacing reflection should evaluate");
    assert_eq!(result, "ok");
}

#[test]
fn legacy_dimension_and_color_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r##"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };

              const ownerChecks = [
                [HTMLBodyElement.prototype, "bgColor"],
                [HTMLTableElement.prototype, "bgColor"],
                [HTMLTableRowElement.prototype, "bgColor"],
                [HTMLTableCellElement.prototype, "bgColor"],
                [HTMLMarqueeElement.prototype, "bgColor"],
                [HTMLTableElement.prototype, "border"],
                [HTMLImageElement.prototype, "border"],
                [HTMLObjectElement.prototype, "border"],
                [HTMLHRElement.prototype, "color"],
                [HTMLFontElement.prototype, "color"],
                [HTMLImageElement.prototype, "hspace"],
                [HTMLImageElement.prototype, "vspace"],
                [HTMLObjectElement.prototype, "hspace"],
                [HTMLObjectElement.prototype, "vspace"],
                [HTMLMarqueeElement.prototype, "hspace"],
                [HTMLMarqueeElement.prototype, "vspace"]
              ];
              for (const [prototype, name] of ownerChecks) accessor(prototype, name);
              for (const name of ["bgColor", "border", "color", "hspace", "vspace"]) {
                assert(!own(HTMLElement.prototype, name), `${name} should not be on HTMLElement.prototype`);
                assert(!(name in document.createElement("div")), `${name} should not be on div`);
              }

              const table = document.createElement("table");
              const row = document.createElement("tr");
              const cell = document.createElement("td");
              const image = document.createElement("img");
              const object = document.createElement("object");
              const hr = document.createElement("hr");
              const font = document.createElement("font");
              const marquee = document.createElement("marquee");
              document.body.append(table, row, cell, image, object, hr, font, marquee);

              for (const [element, name] of [
                [table, "bgColor"], [row, "bgColor"], [cell, "bgColor"], [marquee, "bgColor"],
                [table, "border"], [image, "border"], [object, "border"],
                [hr, "color"], [font, "color"],
                [image, "hspace"], [image, "vspace"], [object, "hspace"], [object, "vspace"],
                [marquee, "hspace"], [marquee, "vspace"]
              ]) {
                assert(!own(element, name), `${element.localName}.${name} should not be own before set`);
              }

              table.bgColor = "red";
              row.bgColor = "green";
              cell.bgColor = null;
              marquee.bgColor = "blue";
              table.border = "3";
              image.border = null;
              object.border = null;
              hr.color = "black";
              font.color = null;
              image.hspace = 7;
              image.vspace = 8;
              object.hspace = 9;
              object.vspace = 10;
              marquee.hspace = 11;
              marquee.vspace = 12;

              assert(table.bgColor === "red" && table.getAttribute("bgcolor") === "red", "table bgColor");
              assert(row.bgColor === "green" && row.getAttribute("bgcolor") === "green", "row bgColor");
              assert(cell.bgColor === "" && cell.getAttribute("bgcolor") === "", "cell bgColor null");
              assert(marquee.bgColor === "blue" && marquee.getAttribute("bgcolor") === "blue", "marquee bgColor");
              assert(table.border === "3" && table.getAttribute("border") === "3", "table border");
              assert(image.border === "" && image.getAttribute("border") === "", "image border null");
              assert(object.border === "" && object.getAttribute("border") === "", "object border null");
              assert(hr.color === "black" && hr.getAttribute("color") === "black", "hr color");
              assert(font.color === "" && font.getAttribute("color") === "", "font color null");
              assert(image.hspace === 7 && image.getAttribute("hspace") === "7", "image hspace");
              assert(image.vspace === 8 && image.getAttribute("vspace") === "8", "image vspace");
              assert(object.hspace === 9 && object.getAttribute("hspace") === "9", "object hspace");
              assert(object.vspace === 10 && object.getAttribute("vspace") === "10", "object vspace");
              assert(marquee.hspace === 11 && marquee.getAttribute("hspace") === "11", "marquee hspace");
              assert(marquee.vspace === 12 && marquee.getAttribute("vspace") === "12", "marquee vspace");

              for (const [element, name] of [
                [table, "bgColor"], [row, "bgColor"], [cell, "bgColor"], [marquee, "bgColor"],
                [table, "border"], [image, "border"], [object, "border"],
                [hr, "color"], [font, "color"],
                [image, "hspace"], [image, "vspace"], [object, "hspace"], [object, "vspace"],
                [marquee, "hspace"], [marquee, "vspace"]
              ]) {
                assert(!own(element, name), `${element.localName}.${name} should not be own after set`);
                assert(delete element[name], `${element.localName}.${name} delete`);
                assert(!own(element, name), `${element.localName}.${name} should stay inherited`);
              }
              assert(table.bgColor === "red", "table bgColor after delete");
              assert(cell.bgColor === "", "cell bgColor after delete");
              assert(font.color === "", "font color after delete");
              assert(image.hspace === 7 && marquee.vspace === 12, "unsigned after delete");
              return "ok";
            })()
            "##,
        )
        .expect("legacy dimension and color owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn dataset_descriptors_track_named_and_indexed_attribute_values() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const el = document.createElement('div');
        const map = el.dataset;
        for (const [key, attr] of [['someName','data-some-name'],['12','data-12']]) {
            if (Object.getOwnPropertyDescriptor(map, key)) return key + ' present';
            for (const value of ['one', '', 'A 🚲']) {
                el.setAttribute(attr, value);
                const d = Object.getOwnPropertyDescriptor(map, key);
                if (!d || d.value !== value || map[key] !== d.value) return key + ' read';
                if (!d.enumerable || !d.configurable || !d.writable) return key + ' flags';
            }
            el.removeAttribute(attr);
            if (Object.getOwnPropertyDescriptor(map, key) || map[key] !== undefined)
                return key + ' missing';
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn body_legacy_accessors_live_on_owner_prototype() {
    let mut vm = new_parsed_test_vm(
        "https://body-legacy-owner-prototype.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r##"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };

              const names = ["onload", "text", "link", "vLink", "aLink", "background"];
              const bodyOnlyNames = ["text", "link", "vLink", "aLink", "background"];
              for (const name of names) {
                accessor(HTMLBodyElement.prototype, name);
                assert(!own(document.body, name), `${name} should not be own before set`);
              }
              for (const name of bodyOnlyNames) {
                assert(!own(HTMLElement.prototype, name), `${name} should not live on HTMLElement`);
                assert(!(name in document.createElement("div")), `${name} should not be on div`);
              }

              const handler = () => "body-load";
              document.body.onload = handler;
              assert(window.onload === handler, "body.onload setter syncs window.onload");
              assert(document.body.onload === handler, "body.onload getter reads window.onload");

              document.body.text = "black";
              document.body.link = "#111111";
              document.body.vLink = "#222222";
              document.body.aLink = "#333333";
              document.body.background = "paper.png";
              assert(document.body.text === "black" && document.body.getAttribute("text") === "black", "body text");
              assert(document.body.link === "#111111" && document.body.getAttribute("link") === "#111111", "body link");
              assert(document.body.vLink === "#222222" && document.body.getAttribute("vlink") === "#222222", "body vLink");
              assert(document.body.aLink === "#333333" && document.body.getAttribute("alink") === "#333333", "body aLink");
              assert(document.body.background === "paper.png" && document.body.getAttribute("background") === "paper.png", "body background");

              for (const name of names) {
                assert(!own(document.body, name), `${name} should not be own after set`);
                assert(delete document.body[name], `${name} delete`);
                assert(!own(document.body, name), `${name} should stay inherited`);
              }
              assert(document.body.onload === handler, "body.onload after delete");
              assert(document.body.text === "black", "body text after delete");
              window.onload = null;
              return "ok";
            })()
            "##,
        )
        .expect("body legacy owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn global_event_handler_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://global-event-handler-owner-prototype.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r##"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
                return descriptor;
              };
              const throwsTypeError = callback => {
                try {
                  callback();
                  return false;
                } catch (error) {
                  return error instanceof TypeError;
                }
              };

              const click = accessor(HTMLElement.prototype, "onclick");
              const submit = accessor(HTMLElement.prototype, "onsubmit");
              const load = accessor(HTMLElement.prototype, "onload");
              assert(throwsTypeError(() => click.get.call(HTMLElement.prototype)),
                "HTMLElement.prototype.onclick receiver brand");
              assert(throwsTypeError(() => submit.get.call(HTMLElement.prototype)),
                "HTMLElement.prototype.onsubmit receiver brand");
              assert(throwsTypeError(() => load.get.call(HTMLElement.prototype)),
                "HTMLElement.prototype.onload receiver brand");
              assert(Object.getOwnPropertyDescriptor(HTMLBodyElement.prototype, "onload").get !== load.get,
                "HTMLBodyElement.onload should keep body/window override");

              const div = document.createElement("div");
              const other = document.createElement("div");
              const form = document.createElement("form");
              for (const [element, name] of [[div, "onclick"], [other, "onclick"], [form, "onsubmit"]]) {
                assert(!own(element, name), `${element.localName}.${name} should not be own before set`);
              }

              function handler() {}
              div.onclick = handler;
              other.onclick = "not a function";
              form.onsubmit = handler;
              assert(div.onclick === handler, "div.onclick handler");
              assert(other.onclick === null, "non-function onclick becomes null");
              assert(form.onsubmit === handler, "form.onsubmit handler");
              for (const [element, name] of [[div, "onclick"], [other, "onclick"], [form, "onsubmit"]]) {
                assert(!own(element, name), `${element.localName}.${name} should not be own after set`);
                assert(delete element[name], `${element.localName}.${name} delete`);
                assert(!own(element, name), `${element.localName}.${name} should stay inherited`);
              }
              assert(div.onclick === handler, "div.onclick after delete");
              assert(form.onsubmit === handler, "form.onsubmit after delete");

              if (typeof SVGElement === "function") {
                accessor(SVGElement.prototype, "onclick");
                const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
                assert(!own(svg, "onclick"), "svg.onclick should not be own before set");
                svg.onclick = handler;
                assert(svg.onclick === handler, "svg.onclick handler");
                assert(!own(svg, "onclick"), "svg.onclick should not be own after set");
              }

              return "ok";
            })()
            "##,
        )
        .expect("global event handler owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn global_drag_event_handlers_cover_window_document_and_elements() {
    let mut vm = new_parsed_test_vm(
        "https://global-drag-event-handlers.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const names = [
    'ondragstart', 'ondrag', 'ondragover', 'ondragenter',
    'ondragleave', 'ondrop', 'ondragend'
  ];
  const div = document.createElement('div');
  document.body.appendChild(div);
  const describe = (owner, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(owner, name);
    return !!descriptor &&
      typeof descriptor.get === 'function' &&
      typeof descriptor.set === 'function' &&
      descriptor.enumerable && descriptor.configurable;
  };
  const surfaces = names.every(name =>
    name in window && name in document && name in div &&
    describe(window, name) &&
    describe(Document.prototype, name) &&
    describe(HTMLElement.prototype, name) &&
    window[name] === null && document[name] === null && div[name] === null
  );

  const calls = [];
  window.ondrag = event => calls.push(`window:${event.type}`);
  document.ondrag = event => calls.push(`document:${event.type}`);
  div.ondrag = event => calls.push(`element:${event.type}`);
  window.dispatchEvent(new Event('drag'));
  document.dispatchEvent(new Event('drag'));
  div.dispatchEvent(new Event('drag'));

  const handlerObject = {};
  window.ondrag = handlerObject;
  document.ondrag = handlerObject;
  div.ondrag = handlerObject;
  const retained = [window.ondrag, document.ondrag, div.ondrag]
    .map(handler => handler === handlerObject);
  window.ondrag = 0;
  document.ondrag = undefined;
  div.ondrag = null;
  return JSON.stringify({
    surfaces,
    calls,
    retained,
    cleared: [window.ondrag, document.ondrag, div.ondrag]
  });
})()
"#,
        )
        .expect("GlobalEventHandlers drag surface should evaluate");

    assert_eq!(
        result,
        r#"{"surfaces":true,"calls":["window:drag","document:drag","element:drag"],"retained":[true,true,true],"cleared":[null,null,null]}"#
    );
}

/// Desktop Chrome without touch input exposes no touch handler attributes and
/// `createEvent('TouchEvent')` throws, while the TouchEvent interface and the
/// content attributes keep working (fingerprint `touchSupport` [0,false,false]).
/// The touch-enabled twin is `touch_surface_follows_max_touch_points_at_realm_creation`.
#[test]
fn global_touch_event_handlers_are_absent_without_touch_points() {
    let mut vm = new_parsed_test_vm(
        "https://global-touch-event-handlers.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const names = ['ontouchstart', 'ontouchend', 'ontouchmove', 'ontouchcancel'];
  const owners = [window, HTMLElement.prototype, SVGElement.prototype,
    MathMLElement.prototype, Document.prototype, Element.prototype];
  const exposed = owners.flatMap(owner => names.filter(name => name in owner)
    .map(name => (owner === window ? 'Window' : owner.constructor.name) + '.' + name));
  let createEvent;
  try { document.createEvent('TouchEvent'); createEvent = 'created'; }
  catch (error) { createEvent = error.name; }

  const div = document.createElement('div');
  div.setAttribute('ontouchstart', 'globalThis.attributeCalls = (globalThis.attributeCalls || 0) + 1');
  div.dispatchEvent(new Event('touchstart'));

  return JSON.stringify({ exposed, createEvent, touchEvent: typeof TouchEvent,
    maxTouchPoints: navigator.maxTouchPoints, attributeCalls: globalThis.attributeCalls });
})()
"#,
        )
        .expect("GlobalEventHandlers touch surface should evaluate");

    assert_eq!(
        result,
        r#"{"exposed":[],"createEvent":"NotSupportedError","touchEvent":"function","maxTouchPoints":0,"attributeCalls":1}"#
    );
}

#[test]
fn media_loading_hints_follow_live_html_attribute_values() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        for (const tag of ['audio','video']) {
            const node = document.createElement(tag);
            for (const [member, token, fallback] of [['loading','lazy','eager'], ['preload','metadata','auto']]) {
                if (node[member] !== fallback) return tag + member + ' missing';
                node.setAttribute(member, token.toUpperCase());
                if (node[member] !== token) return tag + member + ' case';
                node.setAttribute(member, ' ' + token);
                if (node[member] !== fallback) return tag + member + ' padded';
                node[member] = token;
                if (node[member] !== token) return tag + member + ' set';
                node.removeAttribute(member);
                if (node[member] !== fallback) return tag + member + ' removal';
            }
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn media_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r##"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };

              accessor(HTMLLinkElement.prototype, "media");
              accessor(HTMLSourceElement.prototype, "media");
              accessor(HTMLStyleElement.prototype, "media");
              accessor(HTMLMetaElement.prototype, "media");
              assert(!own(HTMLElement.prototype, "media"), "media should not be on HTMLElement.prototype");
              assert(!("media" in document.createElement("div")), "media should not be on div");

              const link = document.createElement("link");
              const source = document.createElement("source");
              const style = document.createElement("style");
              const meta = document.createElement("meta");
              document.head.append(link, style, meta);
              document.body.append(source);

              for (const [element, label] of [
                [link, "link"],
                [source, "source"],
                [style, "style"],
                [meta, "meta"]
              ]) {
                assert(!own(element, "media"), `${label}.media should not be own before set`);
                element.media = `${label}-media`;
                assert(element.media === `${label}-media`, `${label}.media getter`);
                assert(element.getAttribute("media") === `${label}-media`, `${label}.media attr`);
                assert(!own(element, "media"), `${label}.media should not be own after set`);
                assert(delete element.media, `${label}.media delete`);
                assert(!own(element, "media"), `${label}.media should stay inherited`);
                assert(element.media === `${label}-media`, `${label}.media after delete`);
              }
              return "ok";
            })()
            "##,
        )
        .expect("media owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn html_media_element_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://media-receiver-brand.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r##"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };
  const audio = document.createElement("audio");
  const video = document.createElement("video");
  const div = document.createElement("div");
  const img = document.createElement("img");
  const source = document.createElement("source");
  const text = document.createTextNode("x");
  const mediaBadReceivers = [{}, text, div, img, source];
  const videoBadReceivers = [{}, text, div, img, source, audio];

  const mediaValues = {
    crossOrigin: "anonymous",
    loading: "lazy",
    preload: "metadata",
    src: "clip.mp4",
    volume: 0.25,
    muted: true,
    defaultMuted: true,
    playbackRate: 1.5,
    currentTime: 2,
    autoplay: true,
    controls: true,
    loop: true
  };
  const mediaNames = [
    "crossOrigin", "loading", "preload", "src", "volume", "muted", "defaultMuted",
    "playbackRate", "currentTime", "paused", "duration", "ended", "seeking",
    "readyState", "networkState", "textTracks", "autoplay", "controls", "loop"
  ];
  for (const name of mediaNames) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get.call(audio) !== "undefined", `${name} audio getter`);
    assert(typeof descriptor.get.call(video) !== "undefined", `${name} video getter`);
    if (typeof descriptor.set === "function") {
      descriptor.set.call(audio, mediaValues[name]);
      descriptor.set.call(video, mediaValues[name]);
      assert(!Object.prototype.hasOwnProperty.call(audio, name), `${name} audio inherited`);
      assert(!Object.prototype.hasOwnProperty.call(video, name), `${name} video inherited`);
    }
    for (const receiver of mediaBadReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      if (typeof descriptor.set === "function") {
        assert(throwsTypeError(() => descriptor.set.call(receiver, mediaValues[name])), `${name} setter receiver`);
      }
    }
  }

  globalThis.pendingPlayRejections = mediaBadReceivers.length;
  const mediaMethods = {
    play: [],
    pause: [],
    load: [],
    canPlayType: ["audio/mpeg"],
    addTextTrack: ["subtitles"]
  };
  for (const [name, args] of Object.entries(mediaMethods)) {
    const method = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, name).value;
    assert(typeof method === "function", `${name} method`);
    method.call(audio, ...args);
    method.call(video, ...args);
    for (const receiver of mediaBadReceivers) {
      if (name === "play") {
        const promise = method.call(receiver);
        assert(promise instanceof Promise, "play method promise");
        promise.catch(error => {
          if (error instanceof TypeError) --pendingPlayRejections;
        });
        continue;
      }
      assert(throwsTypeError(() => method.call(receiver, ...args)), `${name} method receiver`);
    }
  }

  const videoValues = {
    poster: "poster.png",
    width: 320,
    height: 180,
    playsInline: true
  };
  for (const name of ["poster", "width", "height", "playsInline", "videoWidth", "videoHeight"]) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLVideoElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get.call(video) !== "undefined", `${name} getter`);
    if (typeof descriptor.set === "function") {
      descriptor.set.call(video, videoValues[name]);
      assert(!Object.prototype.hasOwnProperty.call(video, name), `${name} inherited`);
    }
    for (const receiver of videoBadReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      if (typeof descriptor.set === "function") {
        assert(throwsTypeError(() => descriptor.set.call(receiver, videoValues[name])), `${name} setter receiver`);
      }
    }
  }
  return "ok";
})()
"##,
        )
        .expect("HTML media element receiver brand checks should evaluate");

    assert_eq!(result, "ok");
    assert_eq!(vm.eval("pendingPlayRejections").unwrap(), "0");
}

#[test]
fn specialized_structural_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name, hasSetter = true) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${name} missing on prototype`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert((typeof descriptor.set === "function") === hasSetter, `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };

              const templateNames = [
                ["content", false],
                ["shadowRootMode", true],
                ["shadowRootDelegatesFocus", true],
                ["shadowRootClonable", true],
                ["shadowRootSerializable", true],
                ["shadowRootReferenceTarget", true],
                ["shadowRootCustomElementRegistry", true],
                ["shadowRootSlotAssignment", true],
                ["shadowRootAdoptedStyleSheets", true]
              ];
              for (const [name, hasSetter] of templateNames) {
                accessor(HTMLTemplateElement.prototype, name, hasSetter);
              }
              const template = document.createElement("template");
              for (const [name] of templateNames) {
                assert(!own(template, name), `${name} should not be own on template`);
              }
              template.innerHTML = "<span>inside</span>";
              template.shadowRootMode = "open";
              template.shadowRootDelegatesFocus = true;
              template.shadowRootClonable = true;
              template.shadowRootSerializable = true;
              template.shadowRootSlotAssignment = "manual";
              template.shadowRootAdoptedStyleSheets = "[]";
              assert(template.content.firstChild.localName === "span", "template content behavior");
              assert(template.shadowRootMode === "open", "template shadowRootMode behavior");
              assert(template.shadowRootDelegatesFocus === true, "template delegates behavior");
              assert(template.shadowRootClonable === true, "template clonable behavior");
              assert(template.shadowRootSerializable === true, "template serializable behavior");
              assert(template.shadowRootSlotAssignment === "manual", "template slotAssignment behavior");
              assert(template.shadowRootAdoptedStyleSheets === "[]", "template adopted sheets behavior");

              const shadowRootNames = [
                ["host", false],
                ["mode", false],
                ["delegatesFocus", false],
                ["slotAssignment", false],
                ["clonable", false],
                ["serializable", false],
                ["referenceTarget", true],
                ["activeElement", false]
              ];
              for (const [name, hasSetter] of shadowRootNames) {
                accessor(ShadowRoot.prototype, name, hasSetter);
              }
              const shadowHost = document.createElement("section");
              document.body.append(shadowHost);
              const shadowRoot = shadowHost.attachShadow({
                mode: "open",
                delegatesFocus: true,
                slotAssignment: "manual",
                clonable: true,
                serializable: true,
                referenceTarget: "target-id"
              });
              for (const [name] of shadowRootNames) {
                assert(!own(shadowRoot, name), `${name} should not be own on shadow root`);
              }
              assert(shadowRoot.host === shadowHost, "shadow root host behavior");
              assert(shadowRoot.mode === "open", "shadow root mode behavior");
              assert(shadowRoot.delegatesFocus === true, "shadow root delegates behavior");
              assert(shadowRoot.slotAssignment === "manual", "shadow root slotAssignment behavior");
              assert(shadowRoot.clonable === true, "shadow root clonable behavior");
              assert(shadowRoot.serializable === true, "shadow root serializable behavior");
              assert(shadowRoot.referenceTarget === "target-id", "shadow root referenceTarget init");
              shadowRoot.referenceTarget = null;
              assert(shadowRoot.referenceTarget === null, "shadow root referenceTarget null setter");
              shadowRoot.referenceTarget = true;
              assert(shadowRoot.referenceTarget === "true", "shadow root referenceTarget string setter");
              assert(shadowRoot.activeElement === null, "shadow root activeElement default");

              const tableNames = [
                ["caption", true],
                ["tHead", true],
                ["tFoot", true],
                ["rows", false],
                ["tBodies", false]
              ];
              for (const [name, hasSetter] of tableNames) {
                accessor(HTMLTableElement.prototype, name, hasSetter);
              }
              const table = document.createElement("table");
              table.innerHTML = "<caption>old</caption><thead></thead><tbody><tr></tr></tbody><tfoot></tfoot>";
              for (const [name] of tableNames) {
                assert(!own(table, name), `${name} should not be own on table`);
              }
              assert(table.caption.textContent === "old", "table caption getter");
              assert(table.tHead.localName === "thead", "table tHead getter");
              assert(table.tFoot.localName === "tfoot", "table tFoot getter");
              assert(table.rows.length === 1 && table.tBodies.length === 1, "table collections");
              const caption = document.createElement("caption");
              caption.textContent = "new";
              table.caption = caption;
              assert(table.caption === caption && table.firstElementChild === caption, "table caption setter");

              for (const [prototype, name, hasSetter] of [
                [HTMLTableSectionElement.prototype, "rows", false],
                [HTMLTableRowElement.prototype, "rowIndex", false],
                [HTMLTableRowElement.prototype, "sectionRowIndex", false],
                [HTMLTableRowElement.prototype, "cells", false],
                [HTMLTableCellElement.prototype, "colSpan", true],
                [HTMLTableCellElement.prototype, "rowSpan", true],
                [HTMLTableCellElement.prototype, "cellIndex", false]
              ]) {
                accessor(prototype, name, hasSetter);
                assert(!own(HTMLElement.prototype, name), `${name} should not live on HTMLElement`);
              }
              const tableProbe = document.createElement("table");
              const section = document.createElement("tbody");
              const row = document.createElement("tr");
              const cell = document.createElement("td");
              tableProbe.append(section);
              section.append(row);
              row.append(cell);
              for (const [element, names] of [
                [section, ["rows"]],
                [row, ["rowIndex", "sectionRowIndex", "cells"]],
                [cell, ["colSpan", "rowSpan", "cellIndex"]]
              ]) {
                for (const name of names) {
                  assert(!own(element, name), `${name} should not be own before access`);
                }
              }
              assert(section.rows.length === 1, "section rows");
              assert(row.rowIndex === 0, "rowIndex");
              assert(row.sectionRowIndex === 0, "sectionRowIndex");
              assert(row.cells.length === 1, "row cells");
              assert(cell.cellIndex === 0, "cellIndex");
              cell.colSpan = 7;
              cell.rowSpan = 0;
              assert(cell.colSpan === 7 && cell.getAttribute("colspan") === "7", "colSpan behavior");
              assert(cell.rowSpan === 0 && cell.getAttribute("rowspan") === "0", "rowSpan behavior");
              for (const [element, names] of [
                [section, ["rows"]],
                [row, ["rowIndex", "sectionRowIndex", "cells"]],
                [cell, ["colSpan", "rowSpan", "cellIndex"]]
              ]) {
                for (const name of names) {
                  assert(!own(element, name), `${name} should not be own after access`);
                  assert(delete element[name], `${name} delete`);
                  assert(!own(element, name), `${name} should stay inherited`);
                }
              }

              const simpleCases = [
                [HTMLLIElement.prototype, "value", document.createElement("li"), 7, "7", "value"],
                [HTMLOListElement.prototype, "start", document.createElement("ol"), 3, "3", "start"],
                [HTMLOListElement.prototype, "reversed", document.createElement("ol"), true, "", "reversed"],
                [HTMLOListElement.prototype, "type", document.createElement("ol"), "A", "A", "type"],
                [HTMLOptGroupElement.prototype, "disabled", document.createElement("optgroup"), true, "", "disabled"],
                [HTMLDetailsElement.prototype, "open", document.createElement("details"), true, "", "open"],
                [HTMLMetaElement.prototype, "content", document.createElement("meta"), "width=device-width", "width=device-width", "content"],
                [HTMLMetaElement.prototype, "httpEquiv", document.createElement("meta"), "refresh", "refresh", "http-equiv"],
                [HTMLTitleElement.prototype, "text", document.createElement("title"), "Page Title", "Page Title", null]
              ];
              for (const [prototype, name, element, value, expected, attribute] of simpleCases) {
                accessor(prototype, name);
                assert(!own(HTMLElement.prototype, name), `${name} should not live on HTMLElement`);
                assert(!own(element, name), `${name} should not be own before set`);
                element[name] = value;
                assert(element[name] === value || element[name] === expected, `${name} getter`);
                if (attribute === null) {
                  assert(element.textContent === expected, `${name} text content`);
                } else {
                  assert(element.getAttribute(attribute) === expected, `${name} attribute`);
                }
                assert(!own(element, name), `${name} should not be own after set`);
                assert(delete element[name], `${name} delete`);
                assert(!own(element, name), `${name} should stay inherited`);
                assert(element[name] === value || element[name] === expected, `${name} after delete`);
              }
              return "ok";
            })()
            "#,
        )
        .expect("specialized structural accessor prototype probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn title_text_uses_only_direct_text_node_children() {
    let mut vm = new_parsed_test_vm(
        "https://title-text-children.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const title = document.createElement("title");
  title.append(
    document.createComment("COMMENT"),
    document.createTextNode("DIRECT"),
    Object.assign(document.createElement("span"), { textContent: "NESTED" })
  );
  if (title.text !== "DIRECT") throw new Error(`title.text: ${title.text}`);
  if (title.textContent !== "DIRECTNESTED") throw new Error(`title.textContent: ${title.textContent}`);

  title.text = "replacement";
  if (title.childNodes.length !== 1) throw new Error("title.text setter child count");
  if (title.firstChild.nodeType !== Node.TEXT_NODE) throw new Error("title.text setter child type");
  if (title.text !== "replacement") throw new Error("title.text setter value");
  return "ok";
})()
"#,
        )
        .expect("title.text should use child text content rather than descendant text content");

    assert_eq!(result, "ok");
}

#[test]
fn fetch_priority_reflection_is_shared_by_supported_elements() {
    let mut vm = new_parsed_test_vm(
        "https://fetch-priority-reflection.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };
  const svgNamespace = "http://www.w3.org/2000/svg";
  const cases = [
    [HTMLImageElement.prototype, document.createElement("img"), "img"],
    [HTMLLinkElement.prototype, document.createElement("link"), "link"],
    [HTMLScriptElement.prototype, document.createElement("script"), "script"],
    [SVGImageElement.prototype, document.createElementNS(svgNamespace, "image"), "svg image"],
    [SVGScriptElement.prototype, document.createElementNS(svgNamespace, "script"), "svg script"]
  ];

  for (const [prototype, element, label] of cases) {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, "fetchPriority");
    assert(!!descriptor, `${label} descriptor`);
    assert(typeof descriptor.get === "function", `${label} getter`);
    assert(typeof descriptor.set === "function", `${label} setter`);
    assert(descriptor.get.call(element) === "auto", `${label} missing default`);

    element.setAttribute("fetchpriority", "HIGH");
    assert(descriptor.get.call(element) === "high", `${label} high canonicalization`);
    descriptor.set.call(element, "LOW");
    assert(element.getAttribute("fetchpriority") === "LOW", `${label} setter reflection`);
    assert(descriptor.get.call(element) === "low", `${label} low canonicalization`);
    descriptor.set.call(element, "invalid");
    assert(element.getAttribute("fetchpriority") === "invalid", `${label} invalid reflection`);
    assert(descriptor.get.call(element) === "auto", `${label} invalid default`);
    assert(throwsTypeError(() => descriptor.set.call(element, Symbol())), `${label} symbol setter`);

    const invalidReceivers = [
      {},
      document.createTextNode("x"),
      document.createElement("div"),
      ...cases.filter(([, candidate]) => candidate !== element).map(([, candidate]) => candidate)
    ];
    for (const receiver of invalidReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${label} getter receiver`);
      assert(throwsTypeError(() => descriptor.set.call(receiver, "high")), `${label} setter receiver`);
    }
  }
  return "ok";
})()
"#,
        )
        .expect("fetchPriority should reflect the shared limited-known-value enumeration");

    assert_eq!(result, "ok");
}

#[test]
fn simple_specialized_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://simple-specialized-receiver-brand.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };

  const li = document.createElement("li");
  const ol = document.createElement("ol");
  const optgroup = document.createElement("optgroup");
  const details = document.createElement("details");
  const meta = document.createElement("meta");
  const title = document.createElement("title");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  const elements = [li, ol, optgroup, details, meta, title, div];

  const cases = [
    [HTMLLIElement.prototype, "value", li, 7],
    [HTMLOListElement.prototype, "start", ol, 3],
    [HTMLOListElement.prototype, "reversed", ol, true],
    [HTMLOListElement.prototype, "type", ol, "A"],
    [HTMLOptGroupElement.prototype, "disabled", optgroup, true],
    [HTMLDetailsElement.prototype, "open", details, true],
    [HTMLMetaElement.prototype, "content", meta, "width=device-width"],
    [HTMLMetaElement.prototype, "httpEquiv", meta, "refresh"],
    [HTMLTitleElement.prototype, "text", title, "Page Title"]
  ];

  for (const [prototype, name, element, value] of cases) {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert(typeof descriptor.set === "function", `${name} setter`);
    assert(typeof descriptor.get.call(element) !== "undefined", `${name} valid getter`);
    descriptor.set.call(element, value);
    assert(!own(element, name), `${name} should stay inherited`);

    for (const receiver of [{}, text, ...elements.filter(candidate => candidate !== element)]) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      assert(throwsTypeError(() => descriptor.set.call(receiver, value)), `${name} setter receiver`);
    }
  }
  return "ok";
})()
"#,
        )
        .expect("simple specialized receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn html_table_structural_members_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://table-receiver-brand.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };
  const table = document.createElement("table");
  const caption = document.createElement("caption");
  const thead = document.createElement("thead");
  const tfoot = document.createElement("tfoot");
  const tbody = document.createElement("tbody");
  const row = document.createElement("tr");
  const td = document.createElement("td");
  const th = document.createElement("th");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  table.append(caption, thead, tbody, tfoot);
  tbody.append(row);
  row.append(td, th);

  const tableBad = [{}, text, div, tbody, row, td, th];
  const sectionBad = [{}, text, div, table, row, td, th];
  const rowBad = [{}, text, div, table, tbody, td, th];
  const cellBad = [{}, text, div, table, tbody, row];

  for (const name of ["caption", "tHead", "tFoot", "rows", "tBodies"]) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLTableElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get.call(table) !== "undefined", `${name} valid getter`);
    if (typeof descriptor.set === "function") {
      descriptor.set.call(table, null);
    }
    for (const receiver of tableBad) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      if (typeof descriptor.set === "function") {
        assert(throwsTypeError(() => descriptor.set.call(receiver, null)), `${name} setter receiver`);
      }
    }
  }

  const tableMethods = {
    createCaption: [],
    deleteCaption: [],
    createTHead: [],
    deleteTHead: [],
    createTFoot: [],
    deleteTFoot: [],
    createTBody: [],
    insertRow: [-1],
    deleteRow: [-1]
  };
  const methodTable = document.createElement("table");
  for (const [name, args] of Object.entries(tableMethods)) {
    const method = Object.getOwnPropertyDescriptor(HTMLTableElement.prototype, name).value;
    assert(typeof method === "function", `${name} method`);
    method.call(methodTable, ...args);
    for (const receiver of tableBad) {
      assert(throwsTypeError(() => method.call(receiver, ...args)), `${name} method receiver`);
    }
  }

  const sectionRows = Object.getOwnPropertyDescriptor(HTMLTableSectionElement.prototype, "rows");
  assert(sectionRows.get.call(tbody).length === 1, "section rows valid getter");
  for (const receiver of sectionBad) {
    assert(throwsTypeError(() => sectionRows.get.call(receiver)), "section rows receiver");
  }
  for (const [name, args] of [["insertRow", [-1]], ["deleteRow", [-1]]]) {
    const method = Object.getOwnPropertyDescriptor(HTMLTableSectionElement.prototype, name).value;
    const section = document.createElement("tbody");
    method.call(section, ...args);
    for (const receiver of sectionBad) {
      assert(throwsTypeError(() => method.call(receiver, ...args)), `${name} receiver`);
    }
  }

  for (const name of ["rowIndex", "sectionRowIndex", "cells"]) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLTableRowElement.prototype, name);
    assert(typeof descriptor.get.call(row) !== "undefined", `${name} valid getter`);
    for (const receiver of rowBad) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} receiver`);
    }
  }
  for (const [name, args] of [["insertCell", [-1]], ["deleteCell", [-1]]]) {
    const method = Object.getOwnPropertyDescriptor(HTMLTableRowElement.prototype, name).value;
    const methodRow = document.createElement("tr");
    method.call(methodRow, ...args);
    for (const receiver of rowBad) {
      assert(throwsTypeError(() => method.call(receiver, ...args)), `${name} receiver`);
    }
  }

  for (const cell of [td, th]) {
    for (const name of ["colSpan", "rowSpan", "cellIndex"]) {
      const descriptor = Object.getOwnPropertyDescriptor(HTMLTableCellElement.prototype, name);
      assert(typeof descriptor.get.call(cell) !== "undefined", `${name} valid getter`);
      if (typeof descriptor.set === "function") {
        descriptor.set.call(cell, 2);
      }
      for (const receiver of cellBad) {
        assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
        if (typeof descriptor.set === "function") {
          assert(throwsTypeError(() => descriptor.set.call(receiver, 2)), `${name} setter receiver`);
        }
      }
    }
  }
  return "ok";
})()
"#,
        )
        .expect("HTML table structural receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn table_head_placement_uses_element_children_as_the_reference() {
    let mut vm = new_parsed_test_vm(
        "https://table-head-placement.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const buildTable = () => {
    const table = document.createElement("table");
    table.append(
      document.createTextNode("leading"),
      document.createElement("caption"),
      document.createComment("between"),
      document.createElement("colgroup"),
      document.createTextNode("before body"),
      document.createElement("tbody")
    );
    return table;
  };

  const createdTable = buildTable();
  const createdHead = createdTable.createTHead();

  const assignedTable = buildTable();
  const assignedHead = document.createElement("thead");
  assignedTable.tHead = assignedHead;

  return [
    [...createdTable.children].map(element => element.localName).join(","),
    createdHead.previousElementSibling.localName,
    createdHead.nextElementSibling.localName,
    [...assignedTable.children].map(element => element.localName).join(","),
    assignedHead.previousElementSibling.localName,
    assignedHead.nextElementSibling.localName
  ].join("|");
})()
"#,
        )
        .expect("table head placement probe should evaluate");

    assert_eq!(
        result,
        "caption,colgroup,thead,tbody|colgroup|tbody|caption,colgroup,thead,tbody|colgroup|tbody"
    );
}

#[test]
fn document_storage_access_api_minimal_surface_matches_idlharness() {
    let mut vm = new_storage_test_vm("https://example.com/");

    vm.exec(
        r#"
        globalThis.__storageAccessApiProbe = "pending";
        (async () => {
          const has = Document.prototype.hasStorageAccess;
          const request = Document.prototype.requestStorageAccess;
          const hasDesc = Object.getOwnPropertyDescriptor(Document.prototype, "hasStorageAccess");
          const requestDesc = Object.getOwnPropertyDescriptor(Document.prototype, "requestStorageAccess");
          const promiseOutcome = async (fn, receiver) => {
            let value;
            try {
              value = fn.call(receiver);
            } catch (error) {
              return `throw:${error && error.name}`;
            }
            const isPromise = value instanceof Promise;
            try {
              await value;
              return `resolved:${isPromise}`;
            } catch (error) {
              return `rejected:${isPromise}:${error && error.name}`;
            }
          };
          const hasAccess = await document.hasStorageAccess();
          const requestResult = await document.requestStorageAccess();
          return {
            hasType: typeof has,
            hasName: has.name,
            hasLength: has.length,
            hasWritable: !!hasDesc.writable,
            hasEnumerable: !!hasDesc.enumerable,
            hasConfigurable: !!hasDesc.configurable,
            requestType: typeof request,
            requestName: request.name,
            requestLength: request.length,
            requestWritable: !!requestDesc.writable,
            requestEnumerable: !!requestDesc.enumerable,
            requestConfigurable: !!requestDesc.configurable,
            hasAccess,
            requestUndefined: requestResult === undefined,
            nullReceiver: await promiseOutcome(has, null),
            objectReceiver: await promiseOutcome(request, {})
          };
        })().then(
          value => { globalThis.__storageAccessApiProbe = JSON.stringify(value); },
          error => { globalThis.__storageAccessApiProbe = `error:${error && error.message}`; }
        );
        "#,
        None,
    )
    .expect("storage access api probe should schedule");

    let result = vm
        .eval("String(globalThis.__storageAccessApiProbe)")
        .expect("storage access api probe should evaluate");

    assert_eq!(
        result,
        r#"{"hasType":"function","hasName":"hasStorageAccess","hasLength":0,"hasWritable":true,"hasEnumerable":true,"hasConfigurable":true,"requestType":"function","requestName":"requestStorageAccess","requestLength":0,"requestWritable":true,"requestEnumerable":true,"requestConfigurable":true,"hasAccess":true,"requestUndefined":true,"nullReceiver":"rejected:true:TypeError","objectReceiver":"rejected:true:TypeError"}"#
    );
}

#[test]
fn marquee_number_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-marquee-number-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["marquee", "loop", "loop", "4", "2", -1, 2], ["marquee", "scrollamount", "scrollAmount", "8", "7", 6, 7], ["marquee", "scrolldelay", "scrollDelay", "103", "90", 85, 90]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[test]
fn signed_attribute_prefixes_share_bounds_without_accepting_sign_separators() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        for (const [tag, key, fallback] of [['pre','width',0], ['li','value',0], ['ol','start',1]]) {
            const node = document.createElement(tag);
            for (const [raw, want] of [['\t-2147483648px',-2147483648],['+2147483647中',2147483647],
                ['+ 8',fallback],['-2147483649',fallback],['2147483648',fallback],['\v3',fallback],
                ['\u00a08',fallback],['-00000',0],['9'.repeat(4096),fallback]]) {
                node.setAttribute(key, raw);
                if (node[key] !== want) return [tag,raw,node[key],want].join('/');
            }
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn ordered_list_numbering_uses_only_html_attributes_in_live_and_windowless_documents() {
    let mut vm = new_storage_html_test_vm("https://list-number-reflection.test/");
    let result = vm.eval(r##"
        (() => {
            for (const doc of [document, document.implementation.createHTMLDocument('list')]) {
                const list = doc.createElement('ol');
                const item = list.appendChild(doc.createElement('li'));
                const ns = 'urn:other';
                list.setAttributeNS(ns, 'start', '12');
                list.setAttributeNS(ns, 'reversed', 'other');
                item.setAttributeNS(ns, 'value', '20');
                if (list.start !== 1 || list.reversed || item.value !== 0) return 'initial';
                list.start = -2;
                list.reversed = true;
                item.value = -5;
                if (list.start !== -2 || !list.reversed || item.value !== -5) return 'reflected values';
                if (list.getAttributeNS(ns, 'start') !== '12' || item.getAttributeNS(ns, 'value') !== '20')
                    return 'numeric collision';
                list.reversed = false;
                list.removeAttributeNS(null, 'start');
                item.removeAttributeNS(null, 'value');
                if (list.getAttributeNS(ns, 'reversed') !== 'other' || list.start !== 1 ||
                    list.reversed || item.value !== 0) return 'removal';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn table_cell_span_writes_preserve_values_outside_the_getter_limits() {
    let mut vm = new_storage_html_test_vm("https://table-cell-span-writes.test/");
    let result = vm.eval(r##"
        (() => {
            for (const tag of ['td', 'th']) {
              const cell = document.createElement(tag);
              for (const [name, max, min] of [['colSpan', 1000, 1], ['rowSpan', 65534, 0]]) {
                for (const [input, raw, read] of [
                  [90000, '90000', max], [0, '0', min], [-1, '1', 1], [2 ** 32 + 3, '3', 3]
                ]) {
                  cell[name] = input;
                  if (cell.getAttribute(name) !== raw || cell[name] !== read) return name + ':' + input;
                }
                const error = new Error('convert');
                try { cell[name] = {valueOf() { throw error; }}; return 'accepted'; }
                catch (e) { if (e !== error || cell.getAttribute(name) !== '3') return 'mutation'; }
              }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_image_dimensions_parse_unsigned_prefixes_and_html_whitespace() {
    let mut vm = new_parsed_test_vm(
        "https://image-dimension-integer-prefix.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const input=document.createElement('input');
  input.type='image';
  for (const el of [new Image(), input]) {
    for (const [raw, n] of [[' \t+12.5px',12],['50%',50],['4猫',4],['33e3',33],
                             ['-2',0],['\v65',0],['\u00a07',0],['4294967296',0]]) {
      for (const name of ['width','height']) {
        el.setAttribute(name,raw);
        if (el[name]!==n || el.getAttribute(name)!==raw) return name+' '+raw;
      }
    }
  }
  return 'ok';
})()
"##,
        )
        .expect("parse HTML integer prefixes in image dimensions");
    assert_eq!(result, "ok");
}

#[test]
fn image_and_input_dimensions_use_unqualified_attributes_on_each_read() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        for (const tag of ['img', 'input']) {
            const node = document.createElement(tag);
            if (tag === 'input') node.type = 'image';
            for (const key of ['width','height']) {
                const initial = node[key];
                node.setAttributeNS('urn:example', 'p:' + key, '17');
                if (node[key] !== initial) return tag + key + ' namespace';
                node.setAttribute(key, ' 42 ');
                if (node[key] !== 42) return tag + key + ' value';
                node[key] = 9;
                if (node[key] !== 9) return tag + key + ' setter';
                node.removeAttribute(key);
                if (node[key] !== initial) return tag + key + ' fallback';
            }
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn source_dimensions_and_legacy_spacing_share_unsigned_reflection() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            for (const [tag, name] of [['source','width'], ['source','height'], ['img','hspace'], ['marquee','vspace']]) {
                const node = document.createElement(tag);
                if (node[name] !== 0) return false;
                node.setAttribute(name, ' +17px');
                if (node[name] !== 17) return false;
                node.setAttribute(name, '2147483648');
                if (node[name] !== 0) return false;
                node[name] = 9;
                if (node.getAttribute(name) !== '9') return false;
            }
            return true;
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn reflected_string_getters_read_live_null_namespace_values() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const a = document.createElement('a');
            const img = document.createElement('img');
            for (const [el, prop] of [[a, 'target'], [img, 'alt'], [a, 'title']]) {
                el.setAttributeNS('urn:other', 'n:' + prop, 'foreign');
                if (el[prop] !== '') return false;
                el.setAttribute(prop, 'café 😀');
                if (el[prop] !== 'café 😀') return false;
                document.body.appendChild(el);
                el.setAttribute(prop, 'updated');
                if (el[prop] !== 'updated') return false;
                el.removeAttribute(prop);
                if (el[prop] !== '') return false;
            }
            return true;
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}
