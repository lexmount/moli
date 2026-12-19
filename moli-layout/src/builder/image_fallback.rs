// SPDX-License-Identifier: MIT OR Apache-2.0

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use super::BoxBuilder;
use crate::{
    LayoutAnonymousReason, LayoutAnonymousStyleContext, LayoutBoxId, LayoutBoxKind, LayoutDisplay,
    LayoutElementCategory, LayoutElementSemantics, LayoutError, LayoutImageContent,
    LayoutImageResource, LayoutNamespace, LayoutPseudo, LayoutReplacedKind, LayoutSource,
    LayoutStyleResolver, LayoutWorld, ReplacedMetrics, ResolvedLayoutPseudoStyle,
    ResolvedLayoutStyle, replaced::ReplacedContext, style::ImageFallbackStyles,
};

impl<S, R> BoxBuilder<'_, S, R>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    pub(super) fn prepare_image_fallback(
        &mut self,
        source: S::NodeId,
        semantics: &mut LayoutElementSemantics,
        style: &mut ResolvedLayoutStyle,
    ) -> Result<Option<ImageFallbackStyles>, LayoutError> {
        if !semantics.is_html_element("img")
            || semantics.metadata.image_has_request
            || matches!(
                style.display(),
                LayoutDisplay::None | LayoutDisplay::Contents
            )
        {
            return Ok(None);
        }
        let Some(content) = self.source.image_fallback(source) else {
            return Ok(None);
        };
        let fallback = ImageFallbackStyles::new(style, content, |host_style| {
            self.styles.anonymous_style(
                LayoutAnonymousStyleContext::new(source, host_style),
                LayoutDisplay::FlowRoot,
            )
        })?;
        semantics.replaced = None;
        Ok(Some(fallback))
    }

    pub(super) fn populate_image_fallback(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        host: LayoutBoxId,
        owner: S::NodeId,
        host_style: &ResolvedLayoutStyle,
        fallback: ImageFallbackStyles,
        pseudos: (
            Option<ResolvedLayoutPseudoStyle>,
            Option<ResolvedLayoutPseudoStyle>,
        ),
    ) -> Result<(), LayoutError> {
        let label = self.source.label(owner);
        let content_style = fallback.container.as_deref().unwrap_or(host_style);
        let mut content = Vec::new();
        if fallback.show_icon {
            let mut style = self.styles.anonymous_style(
                LayoutAnonymousStyleContext::new(owner, content_style),
                LayoutDisplay::FlowRoot,
            )?;
            style.make_broken_image_icon();
            let semantics = LayoutElementSemantics::new(
                LayoutNamespace::Html,
                "img",
                LayoutElementCategory::Generic,
                Some(LayoutReplacedKind::Image),
            );
            let mut icon = LayoutWorld::new_box(
                None,
                Some(owner),
                None,
                format!("image-fallback({label})::icon"),
                Some(label.clone()),
                Some(semantics),
                Some(LayoutAnonymousReason::ImageFallbackContent),
                LayoutBoxKind::Replaced,
                style,
                None,
            );
            icon.replaced_context = Some(ReplacedContext::for_element(
                LayoutReplacedKind::Image,
                Some(ReplacedMetrics {
                    intrinsic_width: Some(16.0),
                    intrinsic_height: Some(16.0),
                    ..ReplacedMetrics::default()
                }),
            ));
            icon.replaced_image = Some(Cow::Borrowed(broken_image_icon()));
            content.push(world.allocate(icon));
        }
        if let Some(text) = fallback.content.alt_text.filter(|text| !text.is_empty()) {
            let text = LayoutWorld::new_box(
                None,
                Some(owner),
                None,
                format!("image-fallback({label})::text"),
                Some(label.clone()),
                None,
                Some(LayoutAnonymousReason::ImageFallbackContent),
                LayoutBoxKind::Text,
                ResolvedLayoutStyle::text_leaf_from(content_style),
                Some(text),
            );
            content.push(world.allocate(text));
        }
        if let Some(style) = fallback.container {
            let container = world.allocate(LayoutWorld::new_box(
                None,
                Some(owner),
                None,
                format!("image-fallback({label})::container"),
                Some(label),
                None,
                Some(LayoutAnonymousReason::ImageFallbackContent),
                LayoutBoxKind::AnonymousBlock,
                (*style).clone(),
                None,
            ));
            self.attach_children(world, container, owner, &style, content, false)?;
            content = vec![container];
        }
        let (before, after) = pseudos;
        let mut children = self.build_pseudo(world, owner, LayoutPseudo::Before, before)?;
        children.extend(content);
        children.extend(self.build_pseudo(world, owner, LayoutPseudo::After, after)?);
        self.attach_children(world, host, owner, host_style, children, false)?;
        Ok(())
    }
}

/// A shared 2x bitmap of the built-in artwork. Its layout size is 16 CSS pixels.
fn broken_image_icon() -> &'static LayoutImageResource {
    static ICON: OnceLock<LayoutImageResource> = OnceLock::new();
    ICON.get_or_init(|| {
        let pixels = moli_image::decode_png(include_bytes!("broken-image.png"))
            .expect("built-in broken image icon is a valid PNG");
        LayoutImageResource {
            intrinsic_width: 16.0,
            intrinsic_height: 16.0,
            content: LayoutImageContent::Raster(Arc::new(pixels).into()),
        }
    })
}
