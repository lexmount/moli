//! Measure cells at resolved column widths and pass solved rows to Grid.
use super::*;
use rows::{RowConstraint, RowspanConstraint};

#[derive(Clone, Copy)]
pub(super) struct CellBlockLayout {
    pub size: f32,
    pub natural_size: f32,
    pub definite: bool,
    pub baseline: Option<f32>,
    baseline_is_stable: bool,
}

pub(super) fn set_block<T>(mode: WritingMode, size: &mut Size<T>, value: T) {
    if mode.is_horizontal() {
        size.height = value;
    } else {
        size.width = value;
    }
}

fn fixed(dimension: Dimension) -> Option<f32> {
    (dimension.tag() == taffy::CompactLength::LENGTH_TAG).then(|| dimension.value().max(0.0))
}

fn percent(dimension: Dimension) -> Option<f32> {
    (dimension.tag() == taffy::CompactLength::PERCENT_TAG).then(|| dimension.value().max(0.0))
}

fn block_sum(mode: WritingMode, rect: Rect<f32>) -> f32 {
    if mode.is_horizontal() {
        rect.top + rect.bottom
    } else {
        rect.left + rect.right
    }
}

impl TableContext {
    fn cell_inline_size(&self, cell: TableCell) -> f32 {
        self.column_sizes[cell.column..cell.column + cell.column_span]
            .iter()
            .sum::<f32>()
            + self.inline_border_spacing * cell.column_span.saturating_sub(1) as f32
    }

    pub(super) fn align_row_baselines<N>(
        &self,
        world: &mut LayoutWorld<N>,
        output: &mut LayoutOutput,
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        let mut baselines: Vec<Option<f32>> = vec![None; self.structure.rows.len()];
        for (cell, layout) in self.structure.cells.iter().zip(&self.cell_layouts) {
            if let Some(baseline) = layout.block_layout.and_then(|layout| layout.baseline) {
                baselines[cell.row] = Some(baselines[cell.row].unwrap_or(0.0).max(baseline));
            }
        }
        for (cell, layout) in self.structure.cells.iter().zip(&self.cell_layouts) {
            if let Some(baseline) = layout.block_layout.and_then(|layout| layout.baseline) {
                let offset = baselines[cell.row].unwrap_or(baseline) - baseline;
                if offset > 0.0 {
                    shift_cell_contents(world, cell.id, offset);
                }
            }
        }
        if let Some(detailed) = &self.detailed {
            // A row past the grid limit of Taffy has no track. The table then
            // keeps the baseline from the measurement of its rows.
            let row_start = |row| {
                let track = detailed.rows.positions.get(self.grid_row(row))?;
                Some(track.start)
            };
            if let Some(Some(baseline)) = baselines.first()
                && let Some(start) = row_start(0)
            {
                output.baselines.first = Some(start + baseline);
            }
            if let Some(Some(baseline)) = baselines.last()
                && let Some(start) = row_start(baselines.len() - 1)
            {
                output.baselines.last = Some(start + baseline);
            }
        }
    }

    pub(super) fn resolve_row_tracks<N>(
        &mut self,
        world: &mut LayoutWorld<N>,
        inputs: LayoutInput,
        mut measured_sizes: Option<&mut MeasuredSizes>,
    ) -> LayoutInput
    where
        N: Copy + Debug + Eq + Hash,
    {
        let mode = self.writing_mode;
        // The Grid backend still places table tracks on physical axes. Keep
        // the existing vertical-table path until that boundary is converted;
        // logical block constraints must not become physical row heights.
        if !mode.is_horizontal() {
            return inputs;
        }
        // Inline-only intrinsic probes do not need a second cell measurement.
        if inputs.run_mode == RunMode::ComputeSize
            && inputs.axis == RequestedAxis::from(mode.inline_axis())
        {
            return inputs;
        }
        let mut space = inputs.constraint_space(mode);
        let percentage_basis = space.margin_padding_percentage_basis();
        let padding = self
            .style
            .padding
            .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
        let border = self
            .style
            .border
            .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
        let insets = block_sum(mode, padding) + block_sum(mode, border);
        let preferred = mode.to_logical(self.style.size).block_size;
        let adjustment = if self.style.box_sizing == taffy::BoxSizing::ContentBox {
            // Outer cell spacing is projected as Grid padding, but belongs
            // inside the CSS table's content box.
            insets - 2.0 * self.block_border_spacing
        } else {
            0.0
        };
        let resolve = |d: Dimension| {
            d.maybe_resolve(
                space.percentage_resolution_size.block_size,
                resolve_stylo_calc_value,
            )
            .map(|v| v + adjustment)
        };
        let authored = inputs.sizing_mode == SizingMode::InherentSize;
        let target = space
            .known_size
            .block_size
            .or_else(|| authored.then(|| resolve(preferred)).flatten())
            .or_else(|| {
                // Table wrappers now resolve their own dimensions instead of
                // receiving an aspect-ratio height from the block parent.
                // The ratio supplies a preferred row target; cell minima can
                // still grow it. Internal table boxes never enter this path.
                if !authored || !preferred.is_auto() {
                    return None;
                }
                let ratio = taffy::ResolvedAspectRatio::new(
                    self.style.aspect_ratio?,
                    self.style.box_sizing,
                );
                let decoration = Size {
                    width: padding.left + padding.right + border.left + border.right
                        - 2.0 * self.inline_border_spacing,
                    height: insets - 2.0 * self.block_border_spacing,
                };
                Size {
                    width: space.known_size.inline_size,
                    height: None,
                }
                .maybe_apply_aspect_ratio_with_box_sizing(
                    ratio,
                    taffy::BoxSizing::BorderBox,
                    decoration,
                )
                .height
            });
        let min = authored
            .then(|| resolve(mode.to_logical(self.style.min_size).block_size.into()))
            .flatten();
        let max = authored
            .then(|| resolve(mode.to_logical(self.style.max_size).block_size.into()))
            .flatten();
        let target = target
            .map(|v| v.min(max.unwrap_or(f32::INFINITY)))
            .unwrap_or(0.0)
            .max(min.unwrap_or(0.0));
        let mut rows: Vec<_> = self
            .structure
            .rows
            .iter()
            .map(|row| {
                let dimension = mode
                    .to_logical(world.boxes[row.id].style.numeric().size())
                    .block_size;
                RowConstraint {
                    size: fixed(dimension).unwrap_or(0.0),
                    percent: percent(dimension),
                    constrained: fixed(dimension).is_some() || percent(dimension).is_some(),
                    ..Default::default()
                }
            })
            .collect();
        let mut spans = Vec::new();
        let cell_percentage_basis = self.column_sizes.iter().sum::<f32>()
            + self.inline_border_spacing * self.structure.column_count.saturating_sub(1) as f32;
        // The first cell pass uses the table content box, including outer
        // spacing. The final pass uses the row width. Their padding can
        // differ without shrinking the row's first-pass minimum.
        let measurement_percentage_basis = cell_percentage_basis + 2.0 * self.inline_border_spacing;
        let mut fallback_descents = vec![None::<f32>; rows.len()];
        for index in 0..self.structure.cells.len() {
            let cell = self.structure.cells[index];
            let authored_style = world.boxes[cell.id].style.numeric();
            let dimension = mode.to_logical(authored_style.size()).block_size;
            let cell_padding = authored_style
                .padding()
                .resolve_or_zero(Some(measurement_percentage_basis), resolve_stylo_calc_value);
            let final_padding = authored_style
                .padding()
                .resolve_or_zero(Some(cell_percentage_basis), resolve_stylo_calc_value);
            let cell_border = authored_style
                .border()
                .resolve_or_zero(Some(cell_percentage_basis), resolve_stylo_calc_value);
            let cell_insets = block_sum(mode, cell_padding) + block_sum(mode, cell_border);
            let css_size = outer_fixed_size(dimension, cell_insets, authored_style.box_sizing());
            let cell_percent = percent(dimension);
            let baseline_aligned = matches!(
                world.boxes[cell.id].style.vertical_align().kind,
                LayoutInlineAlignment::Baseline
            ) && authored_style.align_content().keyword()
                == taffy::AlignContentKeyword::Normal;
            let inline = self.cell_inline_size(cell);
            let measure_inputs = LayoutInput {
                known_dimensions: mode.to_physical(LogicalSize {
                    inline_size: Some(inline),
                    block_size: None,
                }),
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: mode.to_physical(LogicalSize {
                    inline_size: space.known_size.inline_size,
                    block_size: None,
                }),
                parent_writing_mode: mode,
                percentage_resolution_context: taffy::PercentageResolutionContext::TableCell,
                available_space: mode.to_physical(LogicalSize {
                    inline_size: AvailableSpace::Definite(inline),
                    block_size: AvailableSpace::MaxContent,
                }),
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::InherentSize,
                sizing_purpose: SizingPurpose::Layout,
                axis: RequestedAxis::Both,
                block_auto_behavior: AutoSizeBehavior::FitContent,
                vertical_margins_are_collapsible: Line::FALSE,
            };
            // Freeze the measurement basis while determining the row minimum.
            self.cell_layouts[index]
                .style
                .set_padding(cell_padding.map(style_helpers::length));
            let restricted = !preferred.is_auto() || fixed(dimension).is_some();
            let cell_id = self.structure.cells[index].id;
            let restored =
                restrict_scrollable_percentage_children(world, cell_id, mode, restricted);
            let mut wrapper = TableTreeWrapper {
                world,
                context: self,
                measured_sizes: measured_sizes.as_deref_mut(),
            };
            let output = wrapper.with_grid_cell_style(index, |world, cell, measured_sizes| {
                world.measure_complete_layout(cell.to_taffy(), measure_inputs, measured_sizes)
            });
            self.cell_layouts[index]
                .style
                .set_padding(final_padding.map(style_helpers::length));
            for (id, style) in restored {
                world.boxes[id].style.numeric = style;
                world.cache_clear(id.to_taffy());
            }
            let natural = mode.to_logical(output.size).block_size;
            let baseline = if mode.is_horizontal() {
                output.baselines.first.or(output.block_content_end)
            } else {
                output.horizontal_baselines.first
            };
            let end_inset = if mode.is_horizontal() {
                cell_padding.bottom + cell_border.bottom
            } else {
                cell_padding.left + cell_border.left
            };
            fallback_descents[cell.row] = Some(
                fallback_descents[cell.row]
                    .unwrap_or(f32::INFINITY)
                    .min(end_inset),
            );
            let baseline = (baseline_aligned && !world.boxes[cell.id].children.is_empty())
                .then(|| baseline.unwrap_or((natural - end_inset).max(0.0)));
            let cell_box = &world.boxes[cell.id];
            let cell_style = cell_box.style.numeric();
            self.cell_layouts[index].block_layout = Some(CellBlockLayout {
                size: 0.0,
                natural_size: natural,
                definite: fixed(dimension).is_some(),
                baseline,
                // Baseline-aligned text keeps its first line's offset from
                // the top when the row grows. A second probe is only needed
                // if the row can change the line inputs or synthesize the
                // baseline from a different cell height.
                baseline_is_stable: baseline_aligned
                    && output.baselines.first.is_some()
                    && cell_box.style.uses_horizontal_writing_mode()
                    && cell_box
                        .inline_layout
                        .as_ref()
                        .is_some_and(|inline| inline.objects.is_empty())
                    && cell_style.aspect_ratio().is_none()
                    && cell_padding == final_padding
                    && cell_border
                        == cell_style.border().resolve_or_zero(
                            space.known_size.inline_size,
                            resolve_stylo_calc_value,
                        ),
            });
            let row = &mut rows[cell.row];
            if baseline_aligned && !world.boxes[cell.id].children.is_empty() {
                row.ascent = Some(row.ascent.unwrap_or(0.0).max(baseline.unwrap_or(0.0)));
                if cell.row_span == 1 {
                    row.descent = row.descent.max(natural - baseline.unwrap_or(0.0));
                }
            }
            let minimum = natural.max(css_size.unwrap_or(0.0));
            if cell.row_span == 1 {
                row.size = row.size.max(minimum);
                row.constrained |= css_size.is_some() || cell_percent.is_some();
                if let Some(p) = cell_percent {
                    row.percent = Some(row.percent.unwrap_or(0.0).max(p));
                }
            } else {
                row.has_rowspan_start = true;
                spans.push(RowspanConstraint {
                    rows: cell.row..cell.row + cell.row_span,
                    size: minimum,
                });
            }
        }
        rows::resolve_minimums(
            &mut rows,
            &mut self.sections,
            &mut spans,
            self.block_border_spacing,
        );
        let nonempty_sections = self
            .sections
            .iter()
            .filter(|section| !section.rows.is_empty())
            .count();
        let minimum = self
            .sections
            .iter()
            .map(|section| section.size)
            .sum::<f32>()
            + nonempty_sections.saturating_sub(1) as f32 * self.block_border_spacing
            + insets
            - if nonempty_sections == 0 {
                2.0 * self.block_border_spacing
            } else {
                0.0
            };
        let used = minimum.max(target);
        rows::distribute_table(
            &mut rows,
            &mut self.sections,
            (used - insets).max(0.0),
            self.block_border_spacing,
        );
        for (cell, layout) in self.structure.cells.iter().zip(&mut self.cell_layouts) {
            let layout = layout.block_layout.as_mut().unwrap();
            layout.size = rows[cell.row..cell.row + cell.row_span]
                .iter()
                .map(|row| row.size)
                .sum::<f32>()
                + cell.row_span.saturating_sub(1) as f32 * self.block_border_spacing;
            layout.definite |= !preferred.is_auto() && layout.size > layout.natural_size;
        }
        // Percentage descendants can acquire a different baseline once the
        // row heights are known. Return that baseline even during ComputeSize:
        // a parent table uses it to solve its own ascent/descent constraints.
        // These probes retain content bounds without publishing child layouts.
        for row in &mut rows {
            row.ascent = None;
        }
        for index in 0..self.structure.cells.len() {
            let cell = self.structure.cells[index];
            let layout = self.cell_layouts[index].block_layout.unwrap();
            if let Some(sizes) = &mut measured_sizes {
                // The solved tracks give the cell's used size during a probe,
                // before Grid would normally place the cell.
                sizes.insert(
                    cell.id,
                    mode.to_physical(LogicalSize {
                        inline_size: self.cell_inline_size(cell),
                        block_size: layout.size,
                    }),
                );
            }
            let Some(baseline) = layout.baseline else {
                continue;
            };
            if layout.baseline_is_stable {
                let ascent = &mut rows[cell.row].ascent;
                *ascent = Some(ascent.unwrap_or(0.0).max(baseline));
                continue;
            }
            let inline = self.cell_inline_size(cell);
            let measure_inputs = LayoutInput {
                known_dimensions: Size {
                    width: Some(inline),
                    height: None,
                },
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: Size {
                    width: Some(cell_percentage_basis),
                    height: None,
                },
                percentage_resolution_context: taffy::PercentageResolutionContext::Ordinary,
                parent_writing_mode: mode,
                available_space: Size {
                    width: AvailableSpace::Definite(inline),
                    height: AvailableSpace::Definite(layout.size),
                },
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::InherentSize,
                sizing_purpose: SizingPurpose::Layout,
                axis: RequestedAxis::Both,
                block_auto_behavior: AutoSizeBehavior::FitContent,
                vertical_margins_are_collapsible: Line::FALSE,
            };
            let mut wrapper = TableTreeWrapper {
                world,
                context: self,
                measured_sizes: measured_sizes.as_deref_mut(),
            };
            let output = wrapper.with_grid_cell_style(index, |world, cell, measured_sizes| {
                layout_cell(
                    world,
                    cell,
                    measure_inputs,
                    mode,
                    Some(layout),
                    measured_sizes,
                )
            });
            self.cell_layouts[index]
                .block_layout
                .as_mut()
                .unwrap()
                .baseline = output.baselines.first;
            if let Some(baseline) = output.baselines.first {
                let row = &mut rows[cell.row];
                row.ascent = Some(row.ascent.unwrap_or(0.0).max(baseline));
            }
        }
        let mut tracks = Vec::new();
        // Empty sections take up height, but do not introduce cell spacing.
        // With such sections, explicit spacer tracks express the gaps before
        // real rows and after the table that a uniform Grid gap cannot model.
        let explicit_spacing = (self.structure.rows.is_empty()
            || self.sections.iter().any(|section| section.rows.is_empty()))
            && self.block_border_spacing > 0.0;
        if explicit_spacing {
            self.style.gap.height = style_helpers::length(0.0);
            self.style.padding.top =
                style_helpers::length((padding.top - self.block_border_spacing).max(0.0));
            self.style.padding.bottom =
                style_helpers::length((padding.bottom - self.block_border_spacing).max(0.0));
        }
        self.grid_rows.resize(self.structure.rows.len(), 0);
        for section in &self.sections {
            let mut start = tracks.len();
            if section.rows.is_empty() {
                // A section can have height even without a DOM row. Reserve a
                // numeric track without creating an anonymous CSS row box.
                tracks.push(section.size);
            } else {
                for index in section.rows.clone() {
                    if explicit_spacing {
                        tracks.push(self.block_border_spacing);
                        if index == section.rows.start {
                            start += 1;
                        }
                    }
                    self.grid_rows[index] = tracks.len();
                    tracks.push(rows[index].size);
                }
            }
            self.section_tracks.push(start..tracks.len());
        }
        if explicit_spacing && !self.structure.rows.is_empty() {
            tracks.push(self.block_border_spacing);
        }
        for (cell, layout) in self.structure.cells.iter().zip(&mut self.cell_layouts) {
            layout.style.set_table_cell_rows((
                (self.grid_rows[cell.row] + 1).min(i16::MAX as usize) as i16,
                (self.grid_rows[cell.row + cell.row_span - 1] - self.grid_rows[cell.row] + 1)
                    .min(u16::MAX as usize) as u16,
            ));
        }
        if tracks.is_empty() {
            tracks.push(
                (used - insets
                    + if explicit_spacing {
                        2.0 * self.block_border_spacing
                    } else {
                        0.0
                    })
                .max(0.0),
            );
        }
        let mut position = padding.top + border.top
            - if explicit_spacing {
                self.block_border_spacing
            } else {
                0.0
            };
        let starts: Vec<_> = tracks
            .iter()
            .map(|&size| {
                let start = position;
                position += size
                    + if explicit_spacing {
                        0.0
                    } else {
                        self.block_border_spacing
                    };
                start
            })
            .collect();
        let baseline = |index: usize| {
            starts[self.grid_row(index)]
                + rows[index].ascent.unwrap_or_else(|| {
                    fallback_descents[index]
                        .map_or(0.0, |descent| (rows[index].size - descent).max(0.0))
                })
        };
        self.measured_baselines = if rows.is_empty() {
            (None, None)
        } else {
            (Some(baseline(0)), Some(baseline(rows.len() - 1)))
        };
        self.style.grid_template_rows = tracks
            .into_iter()
            .map(|size| {
                let track: taffy::TrackSizingFunction = style_helpers::length(size);
                track.into()
            })
            .collect();
        self.style.align_content = taffy::AlignContent::START;
        set_block(
            mode,
            &mut self.style.size,
            style_helpers::length(if self.style.box_sizing == taffy::BoxSizing::ContentBox {
                (used - insets
                    + if explicit_spacing {
                        2.0 * self.block_border_spacing
                    } else {
                        0.0
                    })
                .max(0.0)
            } else {
                used
            }),
        );
        set_block(mode, &mut self.style.min_size, Dimension::auto().into());
        set_block(mode, &mut self.style.max_size, Dimension::auto().into());
        space.known_size.block_size = Some(used);
        // Used geometry alone is not a new percentage-resolution guarantee.
        space.into_layout_input()
    }
}

pub(super) fn layout_cell<N>(
    world: &mut LayoutWorld<N>,
    cell: LayoutBoxId,
    mut inputs: LayoutInput,
    mode: WritingMode,
    layout: Option<CellBlockLayout>,
    measured_sizes: Option<&mut MeasuredSizes>,
) -> LayoutOutput
where
    N: Copy + Debug + Eq + Hash,
{
    inputs.percentage_resolution_context = taffy::PercentageResolutionContext::TableCell;
    let Some(layout) = layout else {
        return world.compute_child_layout_with_measurements(
            cell.to_taffy(),
            inputs,
            measured_sizes,
        );
    };
    set_block(mode, &mut inputs.parent_size, None);
    set_block(mode, &mut inputs.known_dimensions, Some(layout.size));
    set_block(
        mode,
        &mut inputs.known_dimensions_are_definite,
        layout.definite,
    );
    let mut output = if inputs.run_mode == RunMode::ComputeSize {
        world.measure_complete_layout(cell.to_taffy(), inputs, measured_sizes)
    } else {
        world.compute_child_layout(cell.to_taffy(), inputs)
    };
    if layout.baseline.is_some() && output.baselines.first.is_none() {
        // This is measured again with final percentage constraints, but before
        // relative positioning or absolute descendants contribute overflow.
        output.baselines.first = output.block_content_end;
    }
    // Block/inline layout has already aligned the content group inside this
    // final geometry. Only baseline alignment needs a later table-wide shift.
    set_block(mode, &mut output.size, layout.size);
    output
}

/// Blink's restricted-cell first pass sizes direct scrollable percentage
/// children to their initial minimum. The normal second pass restores the
/// authored style and resolves the percentage against the final cell height.
fn restrict_scrollable_percentage_children<N>(
    world: &mut LayoutWorld<N>,
    cell: LayoutBoxId,
    mode: WritingMode,
    restricted: bool,
) -> Vec<(LayoutBoxId, NumericStyle)>
where
    N: Copy + Debug + Eq + Hash,
{
    if !restricted {
        return Vec::new();
    }
    let mut restored = Vec::new();
    for id in world.boxes[cell].layout_children.clone() {
        let child = &world.boxes[id];
        let style = child.style.numeric();
        if !child.is_replaced()
            && mode
                .to_logical(style.size())
                .block_size
                .may_have_percentage_dependence()
            && matches!(
                child.style.overflow_modes()[usize::from(mode.is_horizontal())],
                crate::style::LayoutOverflowMode::Auto | crate::style::LayoutOverflowMode::Scroll
            )
        {
            let minimum = mode
                .to_logical(style.min_size())
                .block_size
                .maybe_resolve(None, resolve_stylo_calc_value)
                .unwrap_or(0.0);
            let mut size = style.size();
            set_block(mode, &mut size, Dimension::length(minimum));
            let numeric = &mut world.boxes[id].style.numeric;
            restored.push((id, numeric.clone()));
            numeric.set_size(size);
            world.cache_clear(id.to_taffy());
        }
    }
    restored
}

fn shift_cell_contents<N>(world: &mut LayoutWorld<N>, cell: LayoutBoxId, offset: f32)
where
    N: Copy + Debug + Eq + Hash,
{
    for child in world.boxes[cell].layout_children.clone() {
        if !world.boxes[child]
            .style
            .numeric()
            .position()
            .is_out_of_flow()
        {
            world.boxes[child].unrounded_layout.location.y += offset;
        }
    }
    if let Some(context) = &mut world.boxes[cell].inline_layout {
        for line in &mut context.line_placements {
            line.translate_block_axis(offset);
        }
        for line in &mut context.fragments.lines {
            line.rect.y += offset;
            line.baseline += offset;
            if let crate::inline::InlinePaintBounds::Bounded(rect) = &mut line.paint_bounds {
                rect.y += offset;
            }
        }
        context.fragments.text.translate_block_axis(offset);
        for fragment in &mut context.fragments.boxes {
            fragment.rect.y += offset;
        }
    }
}
