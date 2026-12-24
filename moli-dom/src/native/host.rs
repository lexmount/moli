use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ops::Deref,
};

use crate::dom::NodeId;
use indexmap::IndexSet;
use url::Url;

use super::NodeData;
use super::{Element, LiveDomNodeMetadata, NativeDom, NativeNodeId, Node, NodeType};

mod adoption;
mod clone;
mod collections;
mod content_patch;
mod document;
mod element_reference;
mod flat_tree;
mod focus;
#[cfg(test)]
mod frame_candidate_tests;
mod html_serialization;
mod image_map;
mod inheritance;
pub use inheritance::{CssDirection, first_strong_text_direction, html_auto_directionality_root};
mod labels;
mod layout_tracking;
mod mutation;
mod parser;
mod query_index;
mod retarget;
mod stylesheet_candidates;
mod subtree;
mod svg_use;
mod svg_user_transform;
mod transfer;
mod types;

pub use adoption::{DomAdoptionTarget, DomAssociatedTreeEdgeKind};
pub(super) use content_patch::ContentPatchMarkers;
pub use content_patch::HtmlContentPatchPlan;
pub use document::FragmentTarget;
pub use element_reference::ElementReference;
pub use focus::DomFocusStateChange;
pub use html_serialization::{
    ShadowRootInclusion, ShadowRootMarkupProfile, ShadowRootRegistryAttributePolicy,
};
pub use labels::LabelAssociation;
pub use stylesheet_candidates::StylesheetCandidateTreeScopeSnapshots;
pub(crate) use stylesheet_candidates::{StylesheetCandidateChanges, StylesheetCandidateRegistries};

pub use self::mutation::{
    DomAttributeMutation, DomAttributeMutationOutcome, DomChildListMutation, DomMutationEffects,
    DomMutationObserverEffect, DomMutationRecord, DomMutationRecordBatch, DomMutationRecordKind,
    DomScriptMutationEffects, DomSlotAssignmentChange, DomSlotMutationEffects,
    DomStyleInvalidationInputs, DomStylesheetOwnerChange, DomStylesheetOwnerChangeKind,
    DomStylesheetOwnerTransitions, DomStylesheetOwnerTreeScopes, DomTextNormalizationStep,
    DomTextareaValueChange, DomToolFormChange, DomTreeMutationEffects, ScriptPrepareTrigger,
    ScriptPrepareTriggerKind,
};

use self::layout_tracking::{LayoutInputChange, TrackedLayoutChanges};
pub use self::layout_tracking::{LayoutTargetChange, LayoutUpdateScope};
use self::query_index::ElementQueryIndex;
use self::types::{
    CachedConnectedShadowRoots, CachedLiveCollection, LiveCollectionCacheKey,
    LiveCollectionCacheKind, MutationScope, NamedElementHandles, NamedElementIndex,
    ShadowRootState, ShadowSlotNameIndex, ThinArcStr,
};
pub use self::types::{ConnectedShadowRootSnapshot, DomHandle, DomHost};
pub use self::types::{
    HostElementSnapshot, ShadowRootBindingSnapshot, ShadowRootInit, ShadowRootKind, SvgUseInstance,
};
pub use transfer::{DomSubtreeTransfer, DomSubtreeTransferError};

fn is_html_frame_owner_candidate(local_name: &str, namespace: &str) -> bool {
    (namespace.is_empty() || namespace == "http://www.w3.org/1999/xhtml")
        && ["iframe", "frame", "embed", "object"]
            .into_iter()
            .any(|name| local_name.eq_ignore_ascii_case(name))
}

pub fn is_builtin_reassociateable_form_associated_element(element: &Element) -> bool {
    element.namespace() == "http://www.w3.org/1999/xhtml"
        && matches!(
            element.local_name(),
            "button"
                | "fieldset"
                | "input"
                | "object"
                | "output"
                | "rangegroup"
                | "select"
                | "textarea"
        )
}

fn is_parser_form_association_candidate(element: &Element) -> bool {
    // HTMLImageElement keeps a parser/ancestor form owner for legacy
    // behavior, but is neither listed nor reassociateable.
    is_builtin_reassociateable_form_associated_element(element)
        || (element.namespace() == "http://www.w3.org/1999/xhtml" && element.local_name() == "img")
}
