use super::super::DomStringValue;

#[derive(Debug, Clone)]
pub struct Text {
    data: DomStringValue,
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
    pub fn new(data: impl Into<DomStringValue>) -> Self {
        Self { data: data.into() }
    }

    pub fn data(&self) -> &str {
        self.data.as_str_lossy()
    }

    pub fn value(&self) -> &DomStringValue {
        &self.data
    }

    pub(crate) fn value_mut(&mut self) -> &mut DomStringValue {
        &mut self.data
    }

    pub fn set_data(&mut self, data: impl Into<DomStringValue>) {
        self.data = data.into();
    }

    pub(crate) fn append_data(&mut self, data: &str) {
        self.data.append(&data.into());
    }
}

#[derive(Debug, Clone)]
pub struct CDataSection {
    data: DomStringValue,
}

impl CDataSection {
    pub fn new(data: impl Into<DomStringValue>) -> Self {
        Self { data: data.into() }
    }

    pub fn data(&self) -> &str {
        self.data.as_str_lossy()
    }

    pub fn value(&self) -> &DomStringValue {
        &self.data
    }

    pub(crate) fn value_mut(&mut self) -> &mut DomStringValue {
        &mut self.data
    }

    pub fn set_data(&mut self, data: impl Into<DomStringValue>) {
        self.data = data.into();
    }
}

#[derive(Debug, Clone)]
pub struct Comment {
    data: DomStringValue,
}

impl Comment {
    pub fn new(data: impl Into<DomStringValue>) -> Self {
        Self { data: data.into() }
    }

    pub fn data(&self) -> &str {
        self.data.as_str_lossy()
    }

    pub fn value(&self) -> &DomStringValue {
        &self.data
    }

    pub(crate) fn value_mut(&mut self) -> &mut DomStringValue {
        &mut self.data
    }

    pub fn set_data(&mut self, data: impl Into<DomStringValue>) {
        self.data = data.into();
    }
}

#[derive(Debug, Clone)]
pub struct ProcessingInstruction {
    target: Box<str>,
    data: DomStringValue,
}

impl ProcessingInstruction {
    pub fn new(target: String, data: impl Into<DomStringValue>) -> Self {
        Self {
            target: target.into_boxed_str(),
            data: data.into(),
        }
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn data(&self) -> &str {
        self.data.as_str_lossy()
    }

    pub fn value(&self) -> &DomStringValue {
        &self.data
    }

    pub(crate) fn value_mut(&mut self) -> &mut DomStringValue {
        &mut self.data
    }

    pub fn set_data(&mut self, data: impl Into<DomStringValue>) {
        self.data = data.into();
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
        // One pointer holds the optional unpaired UTF-16 units alongside the inline string.
        assert_eq!(
            std::mem::size_of::<Text>(),
            std::mem::size_of::<String>() + std::mem::size_of::<usize>()
        );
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
