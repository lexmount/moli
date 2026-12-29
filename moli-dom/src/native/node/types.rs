use compact_str::CompactString;

#[derive(Debug, Clone)]
pub struct Text {
    // Short runs fit in the existing String footprint. Long runs still have
    // growable storage for incremental parsing and CharacterData.appendData.
    data: CompactString,
}

impl From<&str> for Text {
    fn from(data: &str) -> Self {
        Self { data: data.into() }
    }
}

impl From<&String> for Text {
    fn from(data: &String) -> Self {
        Self::from(data.as_str())
    }
}

impl From<String> for Text {
    fn from(data: String) -> Self {
        Self::new(data)
    }
}

impl Text {
    pub fn new(data: String) -> Self {
        // An owned character token already paid for its allocation. Keep
        // the buffer, including spare capacity for a following parser token.
        // Borrowed text uses From<&str> and needs no allocation when short.
        Self {
            data: CompactString::from_string_buffer(data),
        }
    }

    pub fn data(&self) -> &str {
        &self.data
    }

    pub fn set_data(&mut self, data: impl Into<String>) {
        self.data = data.into().into();
    }

    pub(crate) fn append_data(&mut self, data: &str) {
        self.data.push_str(data);
    }
}

#[derive(Debug, Clone)]
pub struct CDataSection {
    data: Box<str>,
}

impl CDataSection {
    pub fn new(data: String) -> Self {
        Self {
            data: data.into_boxed_str(),
        }
    }

    pub fn data(&self) -> &str {
        &self.data
    }

    pub fn set_data(&mut self, data: impl Into<String>) {
        self.data = data.into().into_boxed_str();
    }
}

#[derive(Debug, Clone)]
pub struct Comment {
    data: Box<str>,
}

impl Comment {
    pub fn new(data: String) -> Self {
        Self {
            data: data.into_boxed_str(),
        }
    }

    pub fn data(&self) -> &str {
        &self.data
    }

    pub fn set_data(&mut self, data: impl Into<String>) {
        self.data = data.into().into_boxed_str();
    }
}

#[derive(Debug, Clone)]
pub struct ProcessingInstruction {
    target: Box<str>,
    data: Box<str>,
}

impl ProcessingInstruction {
    pub fn new(target: String, data: String) -> Self {
        Self {
            target: target.into_boxed_str(),
            data: data.into_boxed_str(),
        }
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn data(&self) -> &str {
        &self.data
    }

    pub fn set_data(&mut self, data: impl Into<String>) {
        self.data = data.into().into_boxed_str();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{DomHost, NativeDom};

    #[test]
    fn creating_text_in_another_document_keeps_short_borrows_inline() {
        let mut host = DomHost::from_dom(NativeDom::new_html("about:blank".parse().unwrap()));
        let owner = host.create_detached_html_document();
        let data = String::from("a\0字");
        for handle in [
            host.create_text_node_for_document(owner, data.as_str()),
            host.create_text_node_for_document(owner, &data),
        ] {
            let node = host.node(handle).unwrap();
            assert_eq!(node.owner_document(), Some(owner));
            let text = node.as_text().unwrap();
            assert_eq!(text.data(), data);
            assert!(!text.data.is_heap_allocated());
        }
    }

    #[test]
    fn text_preserves_utf8_across_inline_and_growable_storage() {
        assert_eq!(std::mem::size_of::<Text>(), std::mem::size_of::<String>());
        let mut text = Text::from("a\0字");
        assert!(!text.data.is_heap_allocated());
        let original = text.clone();
        for _ in 0..64 {
            text.append_data("🙂");
        }
        assert_eq!(original.data(), "a\0字");
        assert_eq!(text.data(), format!("a\0字{}", "🙂".repeat(64)));
        let buffer = text.data().to_owned();
        let ptr = buffer.as_ptr();
        let owned = Text::new(buffer);
        assert_eq!(owned.data().as_ptr(), ptr);
        text.set_data("新");
        assert_eq!(text.data(), "新");
        assert_eq!(owned.data(), format!("a\0字{}", "🙂".repeat(64)));
    }
}
