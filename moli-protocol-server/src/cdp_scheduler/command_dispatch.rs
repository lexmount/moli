use moli_protocol::{BackgroundProtocolEvent, RendererOutputDependencies};

use super::{CommandResponseFlushPermit, ProtocolOutputSequence};

/// Reply output and its explicit release authority. Published work is already
/// owned by the scheduler and cannot be stranded inside this reply.
pub(crate) struct CommandTurnOutput {
    protocol_output: ProtocolOutputSequence,
    post_renderer_output: ProtocolOutputSequence,
    renderer_output_boundary: Option<moli_core::RendererOutputFence>,
    post_response_events: Vec<BackgroundProtocolEvent>,
    renderer_output_dependencies: RendererOutputDependencies,
    output_release_permit: Option<CommandResponseFlushPermit>,
    after_delivery: Option<Box<dyn FnOnce()>>,
}

impl CommandTurnOutput {
    pub(super) fn new(protocol_output: ProtocolOutputSequence) -> Self {
        Self::new_with_post_response_events(protocol_output, Vec::new())
    }

    pub(super) fn new_with_post_response_events(
        protocol_output: ProtocolOutputSequence,
        post_response_events: Vec<BackgroundProtocolEvent>,
    ) -> Self {
        Self {
            protocol_output,
            post_renderer_output: ProtocolOutputSequence::empty(),
            renderer_output_boundary: None,
            post_response_events,
            renderer_output_dependencies: RendererOutputDependencies::default(),
            output_release_permit: None,
            after_delivery: None,
        }
    }

    pub(crate) fn with_output_release_permit(mut self, permit: CommandResponseFlushPermit) -> Self {
        self.output_release_permit = Some(permit);
        self
    }

    #[cfg(any(test, feature = "ace-protocol"))]
    pub(super) fn with_after_delivery(mut self, complete: impl FnOnce() + 'static) -> Self {
        self.after_delivery = Some(Box::new(complete));
        self
    }

    pub(super) fn take_after_delivery(&mut self) -> Option<Box<dyn FnOnce()>> {
        self.after_delivery.take()
    }

    pub(crate) fn with_renderer_output_boundary(
        mut self,
        boundary: Option<moli_core::RendererOutputFence>,
        post_renderer_output: ProtocolOutputSequence,
    ) -> Self {
        assert!(
            self.renderer_output_boundary.is_none(),
            "one command turn cannot contain multiple renderer insertion boundaries"
        );
        if boundary.is_none() {
            assert!(
                post_renderer_output.is_empty(),
                "post-renderer protocol output requires an exact boundary"
            );
        }
        self.renderer_output_boundary = boundary;
        self.post_renderer_output = post_renderer_output;
        self
    }

    pub(crate) fn with_renderer_output_predecessor(
        mut self,
        predecessor: Option<moli_core::RendererOutputFence>,
    ) -> Self {
        if let Some(predecessor) = predecessor {
            self.renderer_output_dependencies
                .add_same_stream(predecessor);
        }
        self
    }

    pub(crate) fn with_renderer_output_dependencies(
        mut self,
        dependencies: RendererOutputDependencies,
    ) -> Self {
        self.renderer_output_dependencies.merge(dependencies);
        self
    }

    pub(crate) fn take_renderer_output_dependencies(&mut self) -> RendererOutputDependencies {
        std::mem::take(&mut self.renderer_output_dependencies)
    }

    pub(super) fn renderer_output_dependencies(&self) -> &RendererOutputDependencies {
        &self.renderer_output_dependencies
    }

    /// Place output projected from the command's exact renderer cause before
    /// the command response carried by this turn.
    ///
    /// Only explicitly post-response Inspector messages remain in the exact
    /// command barrier until response delivery consumes its single-use permit.
    /// Owner work has already been transferred to the scheduler.
    pub(crate) fn prepend_protocol_output(&mut self, output: ProtocolOutputSequence) {
        if output.is_empty() {
            return;
        }
        let mut combined = output;
        combined.append(std::mem::take(&mut self.protocol_output));
        self.protocol_output = combined;
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        ProtocolOutputSequence,
        ProtocolOutputSequence,
        Option<moli_core::RendererOutputFence>,
        Vec<BackgroundProtocolEvent>,
        RendererOutputDependencies,
        Option<CommandResponseFlushPermit>,
    ) {
        (
            self.protocol_output,
            self.post_renderer_output,
            self.renderer_output_boundary,
            self.post_response_events,
            self.renderer_output_dependencies,
            self.output_release_permit,
        )
    }
}
