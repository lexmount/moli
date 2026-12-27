use crate::conn::CdpConnection;
pub(super) use crate::domains::native::NodeReferenceParams;
pub(super) use chromiumoxide_cdp::cdp::browser_protocol::accessibility::{
    GetChildAxNodesParams as ChildAxNodesParams, GetFullAxTreeParams,
};
use moli_core::page::{AccessibilityNodeId, Page};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FrameScopedParams {
    #[serde(default)]
    pub(super) frame_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AncestorsParams {
    #[serde(flatten)]
    pub(super) reference: NodeReferenceParams,
    #[serde(default)]
    pub(super) frame_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueryAxTreeParams {
    #[serde(flatten)]
    pub(super) reference: NodeReferenceParams,
    #[serde(default)]
    pub(super) frame_id: Option<String>,
    #[serde(default)]
    pub(super) accessible_name: Option<String>,
    #[serde(default)]
    pub(super) role: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PartialAxTreeParams {
    #[serde(flatten)]
    pub(super) reference: NodeReferenceParams,
    #[serde(default)]
    pub(super) frame_id: Option<String>,
    #[serde(default)]
    pub(super) fetch_relatives: Option<bool>,
}

pub(super) fn loaded_page_mut_for_session<'a>(
    conn: &'a mut CdpConnection,
    session_id: Option<&str>,
) -> Option<&'a mut Page> {
    conn.loaded_page_mut_for_protocol_access(session_id).ok()
}

pub(super) fn top_frame_id_for_session(
    conn: &CdpConnection,
    session_id: Option<&str>,
) -> Option<String> {
    conn.target_session_owner_frame_tree_identity(session_id)
        .map(|(frame_id, _, _, _)| frame_id)
}

pub(super) fn child_target(id: &str) -> Option<(u32, super::AccessibilityNodeOperation)> {
    // Older Moli clients may still supply a prefixed DOM ID.
    let id = match id.strip_prefix("AX-") {
        Some(legacy) => AccessibilityNodeId::Dom(legacy.parse().ok()?),
        None => AccessibilityNodeId::from_protocol_id(id)?,
    };
    let (owner, list_marker) = match id {
        AccessibilityNodeId::Dom(owner) => (owner, false),
        AccessibilityNodeId::ListMarker(owner) => (owner, true),
    };
    Some((
        owner.get(),
        super::AccessibilityNodeOperation::Children { list_marker },
    ))
}
