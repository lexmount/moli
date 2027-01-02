//! Highlight values and their V8-traced live registry; style projection remains with the embedder.
use crate::interfaces as web_api_interfaces;
use crate::webidl_iterator::webidl_collection_reflect_apply_intrinsic;
use anyhow::{Result, anyhow};
use moli_v8_util::{throw_type_error, v8_string, v8str};
mod iterators;
use iterators::highlight_iterator_factory_callback;
pub struct HighlightRuntimeState<'s> {
    pub registry: v8::Local<'s, v8::Object>,
    pub highlight_constructor: v8::Local<'s, v8::Value>,
    pub registry_constructor: v8::Local<'s, v8::Value>,
}

pub fn build_highlight_runtime_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<HighlightRuntimeState<'s>> {
    let Some(source) = v8_string(scope, HIGHLIGHT_RUNTIME_SOURCE) else {
        return Err(anyhow!("failed to allocate Highlight runtime source"));
    };
    let Some(script) = v8::Script::compile(scope, source, None) else {
        return Err(anyhow!("failed to compile Highlight runtime source"));
    };
    let initializer = moli_v8_util::with_microtasks_scope(scope, |scope| {
        moli_v8_util::js::pending::run(scope, script)
    })
    .map_err(|_| anyhow!("failed to run Highlight runtime source"))?;
    let initializer = v8::Local::<v8::Function>::try_from(initializer)
        .map_err(|_| anyhow!("Highlight runtime must return an initializer"))?;
    let Some(iterator_factory) = v8::Function::builder(highlight_iterator_factory_callback)
        .length(3)
        .build(scope)
    else {
        return Err(anyhow!("failed to create Highlight iterator factory"));
    };
    let Some(call_callback) = webidl_collection_reflect_apply_intrinsic(scope) else {
        return Err(anyhow!(
            "failed to read the bootstrap-captured Reflect.apply intrinsic"
        ));
    };
    let Some(callback_is_callable) = v8::Function::builder(highlight_callback_is_callable_callback)
        .length(1)
        .build(scope)
    else {
        return Err(anyhow!(
            "failed to create the Highlight callback callability predicate"
        ));
    };
    let allocate = v8::Function::new(scope, allocate_highlight)
        .ok_or_else(|| anyhow!("failed to create Highlight factory"))?;
    let check_range = v8::Function::new(scope, check_highlight_range)
        .ok_or_else(|| anyhow!("failed to create Highlight range validator"))?;
    let check_highlight = v8::Function::new(scope, check_registry_highlight)
        .ok_or_else(|| anyhow!("failed to create HighlightRegistry value validator"))?;
    let Ok(constructors) = moli_v8_util::js::pending::call(
        scope,
        initializer,
        v8::undefined(scope).into(),
        &[
            iterator_factory.into(),
            call_callback.into(),
            callback_is_callable.into(),
            allocate.into(),
            check_range.into(),
            check_highlight.into(),
        ],
    ) else {
        return Err(anyhow!("failed to initialize Highlight runtime"));
    };
    // The initializer can run JavaScript. Keep the registry private until
    // its prototype and constructor references are complete.
    let constructors = v8::Local::<v8::Array>::try_from(constructors)
        .map_err(|_| anyhow!("Highlight initializer did not return constructors"))?;
    let highlight_constructor = constructors
        .get_index(scope, 0)
        .ok_or_else(|| anyhow!("missing Highlight constructor"))?;
    let registry_constructor = constructors
        .get_index(scope, 1)
        .ok_or_else(|| anyhow!("missing HighlightRegistry constructor"))?;
    let prototype = v8::Local::<v8::Object>::try_from(registry_constructor)
        .ok()
        .and_then(|ctor| ctor.get(scope, v8str(scope, "prototype").into()))
        .ok_or_else(|| anyhow!("missing HighlightRegistry prototype"))?;
    let registry = web_api_interfaces::HighlightRegistry::DESCRIPTOR.new_private_instance(scope)?;
    if registry.set_prototype(scope, prototype) != Some(true) {
        return Err(anyhow!("failed to install HighlightRegistry prototype"));
    }
    for (key, constructor) in [
        ("__MoliHighlight", highlight_constructor),
        ("__MoliHighlightRegistry", registry_constructor),
    ] {
        if registry.define_own_property(
            scope,
            v8str(scope, key).into(),
            constructor,
            v8::PropertyAttribute::DONT_ENUM
                | v8::PropertyAttribute::DONT_DELETE
                | v8::PropertyAttribute::READ_ONLY,
        ) != Some(true)
        {
            return Err(anyhow!(
                "failed to install HighlightRegistry constructor reference"
            ));
        }
    }
    Ok(HighlightRuntimeState {
        registry,
        highlight_constructor,
        registry_constructor,
    })
}

fn allocate_highlight<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    // Keep the prototype chosen by new.target, including JS subclasses.
    let Ok(receiver) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let Some(prototype) = receiver.get_prototype(scope) else {
        return;
    };
    let object = match web_api_interfaces::Highlight::DESCRIPTOR.new_private_instance(scope) {
        Ok(value) => value,
        Err(error) => {
            throw_type_error(scope, &error.to_string());
            return;
        }
    };
    if object.set_prototype(scope, prototype) != Some(true) {
        throw_type_error(scope, "Failed to set Highlight prototype");
        return;
    }
    rv.set(object.into());
}

fn check_highlight_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !v8::Local::<v8::Object>::try_from(args.get(0))
        .is_ok_and(|object| web_api_interfaces::AbstractRange::is_instance(scope, object))
    {
        throw_type_error(scope, "Expected a value of type AbstractRange object");
    }
}

fn check_registry_highlight<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !v8::Local::<v8::Object>::try_from(args.get(0))
        .is_ok_and(|object| web_api_interfaces::Highlight::is_instance(scope, object))
    {
        throw_type_error(scope, "Expected a value of type Highlight object");
    }
}

fn highlight_callback_is_callable_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let callable =
        v8::Local::<v8::Object>::try_from(args.get(0)).is_ok_and(|callback| callback.is_callable());
    rv.set(v8::Boolean::new(scope, callable).into());
}

const HIGHLIGHT_RUNTIME_SOURCE: &str = r#"
((createIterator, callCallback, callbackIsCallable, allocateHighlight, checkRange, checkHighlight) => {
  // Generated maplike/setlike forEach performs an ordinary Call. The caller
  // supplies the Reflect.apply intrinsic captured during Window bootstrap;
  // reading callback.call would instead invoke a page-observable property.
  const rangeSlot = Symbol('MoliHighlightRanges');
  const typeSlot = Symbol('MoliHighlightType');
  const registryEntries = [];

  function activeCount(records) {
    let count = 0;
    for (const record of records) {
      if (!record.deleted) count++;
    }
    return count;
  }

  function addRange(highlight, range) {
    checkRange(range);
    if (!highlightRecord(highlight, range)) {
      highlight[rangeSlot].push({ range, deleted: false });
    }
  }

  function highlightRecord(highlight, range) {
    const records = highlight && highlight[rangeSlot];
    if (!records) return null;
    return records.find(record => !record.deleted && record.range === range) || null;
  }

  function highlightRanges(highlight) {
    const records = highlight && highlight[rangeSlot];
    if (!records) return [];
    return records.filter(record => !record.deleted).map(record => record.range);
  }

  function registryRecord(name) {
    const key = `${name}`;
    return registryEntries.find(record => !record.deleted && record.name === key) || null;
  }

  function liveIterator(kind, records, valueForRecord) {
    return createIterator(kind, records, valueForRecord);
  }

  class Highlight {
    constructor(...ranges) {
      const highlight = allocateHighlight(this);
      highlight[rangeSlot] = [];
      highlight[typeSlot] = 'highlight';
      highlight.priority = 0;
      for (const range of ranges) addRange(highlight, range);
      return highlight;
    }
    get size() {
      return activeCount(this[rangeSlot]);
    }
    get type() {
      return this[typeSlot];
    }
    set type(value) {
      const next = String(value);
      if (next === 'highlight' || next === 'spelling-error' || next === 'grammar-error') {
        this[typeSlot] = next;
      }
    }
    add(range) {
      addRange(this, range);
      return this;
    }
    clear() {
      for (const record of this[rangeSlot]) {
        record.deleted = true;
      }
    }
    delete(range) {
      checkRange(range);
      const record = highlightRecord(this, range);
      if (!record) return false;
      record.deleted = true;
      return true;
    }
    has(range) {
      checkRange(range);
      return !!highlightRecord(this, range);
    }
    entries() {
      return liveIterator(0, this[rangeSlot], record => [record.range, record.range]);
    }
    keys() {
      return this.values();
    }
    values() {
      return liveIterator(0, this[rangeSlot], record => record.range);
    }
    forEach(callback, thisArg = undefined) {
      if (!callbackIsCallable(callback)) {
        throw new TypeError('Highlight.forEach callback must be callable');
      }
      for (const range of this.values()) {
        callCallback(callback, thisArg, [range, range, this]);
      }
    }
  }
  for (const key of ['type', 'size', 'add', 'clear', 'delete', 'entries', 'forEach', 'has', 'keys', 'values']) {
    Object.defineProperty(Highlight.prototype, key, { enumerable: true });
  }
  Object.defineProperties(Highlight.prototype, {
    [Symbol.iterator]: { value: Highlight.prototype.values, writable: true, configurable: true },
    [Symbol.toStringTag]: { value: 'Highlight', configurable: true }
  });

  function HighlightRegistry() {
    throw new TypeError('Illegal constructor');
  }

  Object.defineProperty(HighlightRegistry, 'prototype', { writable: false });
  Object.defineProperties(HighlightRegistry.prototype, {
    [Symbol.toStringTag]: { value: 'HighlightRegistry', configurable: true },
    size: {
      configurable: true,
      enumerable: true,
      get() {
        return activeCount(registryEntries);
      }
    },
    set: {
      configurable: true,
      enumerable: true,
      writable: true,
      value(name, highlight) {
        if (arguments.length < 2) throw new TypeError('HighlightRegistry.set requires a name and highlight');
        const key = `${name}`;
        checkHighlight(highlight);
        const existing = registryRecord(key);
        if (existing) {
          existing.highlight = highlight;
          return this;
        }
        registryEntries.push({
          name: key,
          highlight,
          order: registryEntries.length,
          deleted: false
        });
        return this;
      }
    },
    get: {
      configurable: true,
      enumerable: true,
      writable: true,
      value(name) {
        if (!arguments.length) throw new TypeError('A highlight name is required');
        const record = registryRecord(name);
        return record ? record.highlight : undefined;
      }
    },
    has: {
      configurable: true,
      enumerable: true,
      writable: true,
      value(name) {
        if (!arguments.length) throw new TypeError('A highlight name is required');
        return !!registryRecord(name);
      }
    },
    delete: {
      configurable: true,
      enumerable: true,
      writable: true,
      value(name) {
        if (!arguments.length) throw new TypeError('A highlight name is required');
        const record = registryRecord(name);
        if (!record) return false;
        record.deleted = true;
        return true;
      }
    },
    clear: {
      configurable: true,
      enumerable: true,
      writable: true,
      value() {
        for (const record of registryEntries) {
          record.deleted = true;
        }
      }
    },
    entries: {
      configurable: true,
      enumerable: true,
      writable: true,
      value() {
        return liveIterator(1, registryEntries, record => [record.name, record.highlight]);
      }
    },
    keys: {
      configurable: true,
      enumerable: true,
      writable: true,
      value() {
        return liveIterator(1, registryEntries, record => record.name);
      }
    },
    values: {
      configurable: true,
      enumerable: true,
      writable: true,
      value() {
        return liveIterator(1, registryEntries, record => record.highlight);
      }
    },
    forEach: {
      configurable: true,
      enumerable: true,
      writable: true,
      value(callback, thisArg = undefined) {
        if (!callbackIsCallable(callback)) {
          throw new TypeError('HighlightRegistry.forEach callback must be callable');
        }
        for (const [name, highlight] of this.entries()) {
          callCallback(callback, thisArg, [highlight, name, this]);
        }
      }
    }
  });
  Object.defineProperty(HighlightRegistry.prototype, Symbol.iterator, {
    value: HighlightRegistry.prototype.entries, writable: true, configurable: true
  });

  function isShadowRoot(value) {
    return !!value && value.nodeType === 11 && typeof value.host === 'object';
  }

  function rootOf(node) {
    return node && typeof node.getRootNode === 'function' ? node.getRootNode() : null;
  }

  function shadowRootAllowed(root, allowedShadowRoots) {
    return !isShadowRoot(root) || allowedShadowRoots.includes(root);
  }

  function pointInRect(rect, x, y) {
    return x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
  }

  function materializedRangeForBoundaryChecks(range) {
    if (range && typeof range.isPointInRange === 'function') {
      return range;
    }
    const start = range && range.startContainer;
    const end = range && range.endContainer;
    if (!start || !end) return null;
    const doc = start.ownerDocument || document;
    const materialized = doc.createRange();
    materialized.setStart(start, range.startOffset);
    materialized.setEnd(end, range.endOffset);
    return materialized;
  }

  function commonAncestorNode(a, b) {
    const ancestors = [];
    for (let current = a; current; current = current.parentNode) {
      ancestors.push(current);
    }
    for (let current = b; current; current = current.parentNode) {
      if (ancestors.includes(current)) return current;
    }
    return null;
  }

  function forEachTextDescendant(root, callback) {
    if (!root) return;
    if (root.nodeType === 3) {
      callback(root);
      return;
    }
    const doc = root.ownerDocument || document;
    const walker = doc.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    for (let current = walker.nextNode(); current; current = walker.nextNode()) {
      callback(current);
    }
  }

  function rangeContainsTextOffset(range, node, offset) {
    try {
      if (!range.isPointInRange(node, offset)) return false;
      return range.endContainer !== node || range.endOffset !== offset;
    } catch {
      return false;
    }
  }

  function rangeContainsPoint(range, x, y, allowedShadowRoots) {
    const start = range && range.startContainer;
    const end = range && range.endContainer;
    if (!start || !end) return false;
    if (start === end && range.startOffset === range.endOffset) return false;
    const startRoot = rootOf(start);
    const endRoot = rootOf(end);
    if (startRoot !== endRoot || !shadowRootAllowed(startRoot, allowedShadowRoots)) {
      return false;
    }
    const materialized = materializedRangeForBoundaryChecks(range);
    if (!materialized || typeof materialized.getClientRects !== 'function') return false;
    const common = commonAncestorNode(start, end);
    let hit = false;
    forEachTextDescendant(common, textNode => {
      if (hit) return;
      const length = (textNode.data || '').length;
      const first = textNode === materialized.startContainer
        ? Math.min(materialized.startOffset, length)
        : 0;
      const last = textNode === materialized.endContainer
        ? Math.min(materialized.endOffset, length)
        : length;
      if (first >= last || !rangeContainsTextOffset(materialized, textNode, first)) return;
      try {
        const textRange = (textNode.ownerDocument || document).createRange();
        textRange.setStart(textNode, first);
        textRange.setEnd(textNode, last);
        const rects = textRange.getClientRects();
        for (let index = 0; index < rects.length; index++) {
          if (pointInRect(rects[index], x, y)) {
            hit = true;
            return;
          }
        }
      } catch {
        return;
      }
    });
    return hit;
  }

  Object.defineProperty(HighlightRegistry.prototype, 'highlightsFromPoint', {
    configurable: true,
    writable: true,
    enumerable: true,
    value(x, y, options = {}) {
      if (arguments.length < 2) {
        throw new TypeError('highlightsFromPoint requires x and y coordinates');
      }
      x = Number(x);
      y = Number(y);
      if (!Number.isFinite(x) || !Number.isFinite(y)) {
        throw new TypeError('highlightsFromPoint coordinates must be finite numbers');
      }
      if (options === null || (typeof options !== 'undefined' && typeof options !== 'object')) {
        throw new TypeError('highlightsFromPoint options must be an object');
      }
      const allowedShadowRoots = [];
      if (options && options.shadowRoots !== undefined) {
        for (const root of options.shadowRoots) {
          if (!isShadowRoot(root)) {
            throw new TypeError('shadowRoots must contain ShadowRoot objects');
          }
          allowedShadowRoots.push(root);
        }
      }
      const matches = [];
      for (const entry of registryEntries) {
        if (entry.deleted) continue;
        const ranges = highlightRanges(entry.highlight);
        if (!ranges) continue;
        const hitRanges = ranges.filter(range => rangeContainsPoint(range, x, y, allowedShadowRoots));
        if (hitRanges.length > 0) {
          matches.push({
            highlight: entry.highlight,
            ranges: hitRanges,
            priority: Number(entry.highlight.priority) || 0,
            order: entry.order
          });
        }
      }
      matches.sort((a, b) => (b.priority - a.priority) || (b.order - a.order));
      return matches.map(match => ({ highlight: match.highlight, ranges: match.ranges }));
    }
  });

  return [Highlight, HighlightRegistry];
})
"#;
