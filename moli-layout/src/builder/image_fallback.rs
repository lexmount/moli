// SPDX-License-Identifier: MIT OR Apache-2.0

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use super::BoxBuilder;
use crate::{
    LayoutAnonymousReason, LayoutAnonymousStyleContext, LayoutBoxId, LayoutBoxKind, LayoutDisplay,
    LayoutElementCategory, LayoutElementSemantics, LayoutError, LayoutImageContent,
    LayoutImageResource, LayoutNamespace, LayoutPseudo, LayoutReplacedKind, LayoutSize,
    LayoutSource, LayoutStyleResolver, LayoutTransform2D, LayoutWorld, PaintBlendMode, PaintColor,
    PaintFillRule, ReplacedMetrics, ResolvedLayoutPseudoStyle, ResolvedLayoutStyle,
    replaced::ReplacedContext,
    style::ImageFallbackStyles,
    svg::{SvgBrush, SvgSceneInput, SvgSceneNode, SvgShapeInput, SvgShapeStroke},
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
        let container = self.styles.anonymous_style(
            LayoutAnonymousStyleContext::new(source, style),
            LayoutDisplay::FlowRoot,
        )?;
        let fallback = ImageFallbackStyles::new(style, content, container);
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
        world.retain_inline_placements_for_paint(&content);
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
            if content.is_empty() {
                world.retain_inline_placements_for_paint(&[container]);
            }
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

/// Browser-owned artwork, not decoded content of the failed request. Keeping
/// it immutable and shared avoids allocations proportional to bad images.
fn broken_image_icon() -> &'static LayoutImageResource {
    static ICON: OnceLock<LayoutImageResource> = OnceLock::new();
    ICON.get_or_init(|| {
        let color = |rgb: [u8; 3]| {
            let [r, g, b] = rgb.map(|component| f32::from(component) / 255.0);
            PaintColor::new(r, g, b, 1.0)
        };
        let outline = Some((color([153; 3]), 1.0));
        let paths = [
            ("M1.5 1.5h9l4 4v9h-13z", PaintColor::WHITE, outline),
            ("M10.5 1.5v4h4", color([221; 3]), outline),
            ("M3 7h9v6H3z", color([109, 152, 187]), None),
            ("m3 12 3-4 2 2 2-1 2 4H3z", color([84, 134, 71]), None),
            (
                "m8 6-2 3 3 1-2 4",
                PaintColor::TRANSPARENT,
                Some((PaintColor::WHITE, 1.5)),
            ),
        ];
        let children = paths
            .into_iter()
            .enumerate()
            .map(|(index, (path, fill, stroke))| {
                SvgSceneNode::Shape(SvgShapeInput {
                    element_index: index,
                    geometry: moli_svg::SvgGeometryElement::from_path_data(path),
                    transform: LayoutTransform2D::IDENTITY,
                    fill: SvgBrush::Solid(fill),
                    fill_rule: PaintFillRule::NonZero,
                    hit_stroke: None,
                    opacity: 1.0,
                    blend: PaintBlendMode::Normal,
                    crisp_edges: false,
                    stroke: stroke.map(|(color, width)| {
                        Box::new(SvgShapeStroke {
                            style: kurbo::Stroke::new(width),
                            brush: SvgBrush::Solid(color),
                            paint_first: false,
                            non_scaling: false,
                        })
                    }),
                    effects: None,
                    markers: None,
                })
            })
            .collect();
        let input = SvgSceneInput {
            transform: LayoutTransform2D::IDENTITY,
            clips_overflow: true,
            root_mask: None,
            children,
        };
        let scene = Arc::new(
            input
                .project(Some(LayoutSize::new(16.0, 16.0)), false)
                .0
                .expect("broken image icon has a native scene"),
        );
        LayoutImageResource {
            intrinsic_width: 16.0,
            intrinsic_height: 16.0,
            content: LayoutImageContent::SvgScene(scene),
        }
    })
}
