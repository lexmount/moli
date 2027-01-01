//! DOM getters borrow the native text until V8 copies it into a local string.
//! No edge lock is held during that copy, no JS runs and no native buffer is
//! exposed to V8 after the call. Edits still take an owned UTF-16 snapshot.
use super::{DomHandle, PageScriptHost};
use crate::util::{v8_string, v8_string_from_utf16_units};
use moli_dom::native::{Node, NodeRef};

// The DOM's scalar view is lossy for unpaired surrogates. Keep the original
// code units in that case, even when a pair spans two adjacent Text nodes.
#[derive(Clone, Copy)]
enum TextRun<'a> {
    Utf8(&'a str),
    Utf16(&'a [u16]),
}

impl TextRun<'_> {
    fn len_utf16(self) -> usize {
        match self {
            Self::Utf8(text) if text.is_ascii() => text.len(),
            Self::Utf8(text) => v8::simdutf::utf16_length_from_utf8(text.as_bytes()),
            Self::Utf16(units) => units.len(),
        }
    }

    fn append_to(self, units: &mut Vec<u16>) {
        match self {
            Self::Utf8(text) => units.extend(text.encode_utf16()),
            Self::Utf16(raw) => units.extend_from_slice(raw),
        }
    }

    fn to_v8<'s>(self, scope: &v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::String>> {
        match self {
            // NewFromUtf8 checks its input byte length before decoding. A
            // valid DOMString may still fit V8's limit in UTF-16 code units.
            Self::Utf8(text) if text.len() > v8::String::MAX_LENGTH => {
                let len = self.len_utf16();
                if len > v8::String::MAX_LENGTH {
                    return None;
                }
                let mut units = Vec::with_capacity(len);
                self.append_to(&mut units);
                v8_string_from_utf16_units(scope, &units)
            }
            Self::Utf8(text) => v8_string(scope, text),
            Self::Utf16(units) => v8_string_from_utf16_units(scope, units),
        }
    }
}

// Keep the first run borrowed. Start building a string only when a second
// nonempty run arrives, and widen only if a run needs the original units.
fn join_runs<'s, 'a>(
    scope: &v8::PinScope<'s, '_>,
    runs: impl Iterator<Item = TextRun<'a>>,
) -> Option<v8::Local<'s, v8::String>> {
    let mut runs = runs.filter(|part| match part {
        TextRun::Utf8(text) => !text.is_empty(),
        TextRun::Utf16(units) => !units.is_empty(),
    });
    let Some(first) = runs.next() else {
        return Some(v8::String::empty(scope));
    };
    let Some(second) = runs.next() else {
        return first.to_v8(scope);
    };
    let mut parts = [first, second].into_iter().chain(runs);
    let mut joined = String::new();
    if let (TextRun::Utf8(a), TextRun::Utf8(b)) = (first, second) {
        joined.reserve(a.len() + b.len());
    }
    while let Some(part) = parts.next() {
        match part {
            TextRun::Utf8(text) => joined.push_str(text),
            TextRun::Utf16(raw) => {
                let mut units = Vec::with_capacity(joined.len() + raw.len());
                units.extend(joined.encode_utf16());
                units.extend_from_slice(raw);
                for rest in parts {
                    rest.append_to(&mut units);
                }
                return v8_string_from_utf16_units(scope, &units);
            }
        }
    }
    TextRun::Utf8(&joined).to_v8(scope)
}

fn is_text(node: NodeRef<'_>) -> bool {
    node.is_text() || node.data().as_cdata_section().is_some()
}

impl PageScriptHost {
    fn data_run<'a>(
        &'a self,
        text: &'a str,
        id: impl FnOnce() -> Option<DomHandle>,
    ) -> TextRun<'a> {
        if !self.character_data_utf16_overrides.is_empty()
            && let Some(id) = id()
            && let Some(raw) = self.character_data_utf16_overrides.get(&id)
        {
            return TextRun::Utf16(raw.as_slice());
        }
        TextRun::Utf8(text)
    }

    fn character_data<'a>(&'a self, node: &'a Node) -> Option<TextRun<'a>> {
        Some(self.data_run(node.data_value()?, || Some(node.id())))
    }

    fn text_run<'a>(&'a self, node: NodeRef<'a>) -> Option<TextRun<'a>> {
        if !is_text(node) {
            return None;
        }
        // CharacterData overrides are keyed by an existing handle. Reading
        // the scalar payload must not create one merely to query that map.
        self.character_data_run(node)
    }

    fn descendant_text<'a>(&'a self, root: NodeRef<'a>) -> impl Iterator<Item = TextRun<'a>> {
        root.descendants()
            .filter_map(move |child| self.text_run(child))
    }

    fn character_data_run<'a>(&'a self, node: NodeRef<'a>) -> Option<TextRun<'a>> {
        Some(self.data_run(node.data().data_value()?, || node.existing_id()))
    }

    pub(in crate::native_bridge) fn character_data_string<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        node: NodeRef<'_>,
    ) -> Option<v8::Local<'s, v8::String>> {
        self.character_data_run(node)?.to_v8(scope)
    }

    pub(in crate::native_bridge) fn character_data_ref_length(
        &self,
        node: NodeRef<'_>,
    ) -> Option<usize> {
        self.character_data_run(node).map(TextRun::len_utf16)
    }

    pub(in crate::native_bridge) fn character_data_length(&self, node: &Node) -> Option<usize> {
        self.character_data(node).map(TextRun::len_utf16)
    }

    pub(in crate::native_bridge) fn text_content_string<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        root: NodeRef<'_>,
    ) -> Option<v8::Local<'s, v8::String>> {
        if let Some(run) = self.character_data_run(root) {
            return run.to_v8(scope);
        }
        if root.data().as_document().is_some() || root.data().as_document_type().is_some() {
            return None;
        }
        let Some(first) = root.first_child() else {
            return Some(v8::String::empty(scope));
        };
        if first.next_sibling().is_none()
            && let Some(run) = self.text_run(first)
        {
            return run.to_v8(scope);
        }
        join_runs(scope, self.descendant_text(root))
    }

    pub(in crate::native_bridge) fn whole_text_string<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        mut start: NodeRef<'_>,
    ) -> Option<v8::Local<'s, v8::String>> {
        if !is_text(start) {
            return None;
        }
        while let Some(previous) = start.previous_sibling().filter(|n| is_text(*n)) {
            start = previous;
        }
        let adjacent = std::iter::successors(Some(start), |node| node.next_sibling())
            .map_while(|node| self.text_run(node));
        join_runs(scope, adjacent)
    }

    pub(crate) fn character_data_utf16_units(&self, handle: DomHandle) -> Option<Vec<u16>> {
        let data = self.character_data(self.dom_host().node(handle)?)?;
        let mut units = Vec::new();
        data.append_to(&mut units);
        Some(units)
    }

    pub(crate) fn text_content_utf16_units(&self, handle: DomHandle) -> Vec<u16> {
        let mut units = Vec::new();
        if let Some(root) = self.dom_host().dom().node_ref(handle) {
            if let Some(data) = self.character_data(root.value()) {
                data.append_to(&mut units);
            } else {
                for part in self.descendant_text(root) {
                    part.append_to(&mut units);
                }
            }
        }
        units
    }
}
