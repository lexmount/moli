/// Document-wide runtime inputs for one layout demand.
///
/// These values are independent of authored CSS and apply to every generated
/// box, including pseudo elements and anonymous boxes. The renderer supplies
/// the same target policy when composing embedded documents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutEnvironment {
    /// Suppresses painting and hit testing of overlay scrollbar controls.
    pub scrollbars_hidden: bool,
}
