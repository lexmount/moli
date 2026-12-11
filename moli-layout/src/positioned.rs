use taffy::{
    AbsoluteAxis, AlignContent, AlignContentKeyword, AlignItems, AlignItemsKeyword, AlignSelf,
    AlignmentSafety, AxisStaticAlign, AxisStaticEdge, Direction, FlexWrap, WritingMode,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LogicalStaticEdge {
    Start,
    Center,
    End,
}

impl LogicalStaticEdge {
    pub(crate) fn physical(self, reversed: bool) -> AxisStaticEdge {
        match (self, reversed) {
            (Self::Start, false) | (Self::End, true) => AxisStaticEdge::Start,
            (Self::End, false) | (Self::Start, true) => AxisStaticEdge::End,
            (Self::Center, _) => AxisStaticEdge::Center,
        }
    }
}

pub(crate) fn flex_main_axis_static_edge(
    justify_content: Option<AlignContent>,
    is_reverse: bool,
) -> LogicalStaticEdge {
    match justify_content
        .unwrap_or(AlignContent::FLEX_START)
        .keyword()
    {
        AlignContentKeyword::FlexEnd => {
            if is_reverse {
                LogicalStaticEdge::Start
            } else {
                LogicalStaticEdge::End
            }
        }
        AlignContentKeyword::Center
        | AlignContentKeyword::SpaceAround
        | AlignContentKeyword::SpaceEvenly => LogicalStaticEdge::Center,
        AlignContentKeyword::Start => LogicalStaticEdge::Start,
        AlignContentKeyword::End => LogicalStaticEdge::End,
        AlignContentKeyword::Normal
        | AlignContentKeyword::FlexStart
        | AlignContentKeyword::Stretch
        | AlignContentKeyword::SpaceBetween => {
            if is_reverse {
                LogicalStaticEdge::End
            } else {
                LogicalStaticEdge::Start
            }
        }
    }
}

pub(crate) struct StaticSelfAlignment {
    pub(crate) align_self: Option<AlignSelf>,
    pub(crate) align_items: Option<AlignItems>,
    pub(crate) flex_wrap: FlexWrap,
    pub(crate) child_writing_mode: WritingMode,
    pub(crate) child_direction: Direction,
    pub(crate) container_writing_mode: WritingMode,
    pub(crate) container_direction: Direction,
    pub(crate) physical_axis: AbsoluteAxis,
}

impl StaticSelfAlignment {
    pub(crate) fn resolve(self, containing_block_start: AxisStaticEdge) -> AxisStaticAlign {
        let alignment = self
            .align_self
            .or(self.align_items)
            .unwrap_or(AlignItems::STRETCH);
        let keyword = alignment.keyword();
        let wrap_reverse = matches!(
            self.flex_wrap,
            FlexWrap::WrapReverse | FlexWrap::BalanceReverse
        );
        let reversed = self
            .container_writing_mode
            .is_axis_flow_reversed(self.physical_axis, self.container_direction);
        let edge = match (keyword, wrap_reverse) {
            (AlignItemsKeyword::Start | AlignItemsKeyword::Baseline, _)
            | (
                AlignItemsKeyword::Normal
                | AlignItemsKeyword::Stretch
                | AlignItemsKeyword::FlexStart,
                false,
            )
            | (AlignItemsKeyword::FlexEnd, true) => LogicalStaticEdge::Start,
            (AlignItemsKeyword::End, _)
            | (
                AlignItemsKeyword::Normal
                | AlignItemsKeyword::Stretch
                | AlignItemsKeyword::FlexStart,
                true,
            )
            | (AlignItemsKeyword::FlexEnd, false) => LogicalStaticEdge::End,
            (AlignItemsKeyword::Center, _) => LogicalStaticEdge::Center,
            (AlignItemsKeyword::SelfStart | AlignItemsKeyword::SelfEnd, _) => {
                let child_start_reversed = self
                    .child_writing_mode
                    .is_axis_flow_reversed(self.physical_axis, self.child_direction);
                let starts_match = child_start_reversed == reversed;
                if starts_match == (keyword == AlignItemsKeyword::SelfStart) {
                    LogicalStaticEdge::Start
                } else {
                    LogicalStaticEdge::End
                }
            }
        };
        // The container supplies a default keyword. Only an explicit
        // self-alignment supplies an overflow modifier for the positioned box.
        let safety = self
            .align_self
            .map_or(AlignmentSafety::Default, |align| align.safety);
        let keyword = edge.physical(reversed);
        let fallback = if safety == AlignmentSafety::Safe {
            containing_block_start
        } else {
            keyword
        };
        AxisStaticAlign {
            keyword,
            safety,
            fallback,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flex_static_edges_distinguish_flow_and_flex_relative_values() {
        assert_eq!(
            flex_main_axis_static_edge(Some(AlignContent::START), true),
            LogicalStaticEdge::Start
        );
        assert_eq!(
            flex_main_axis_static_edge(Some(AlignContent::FLEX_START), true),
            LogicalStaticEdge::End
        );
        assert_eq!(
            flex_main_axis_static_edge(Some(AlignContent::FLEX_END), true),
            LogicalStaticEdge::Start
        );
        assert_eq!(
            StaticSelfAlignment {
                align_self: None,
                align_items: None,
                flex_wrap: FlexWrap::WrapReverse,
                child_writing_mode: WritingMode::HorizontalTb,
                child_direction: Direction::Ltr,
                container_writing_mode: WritingMode::HorizontalTb,
                container_direction: Direction::Ltr,
                physical_axis: AbsoluteAxis::Vertical,
            }
            .resolve(AxisStaticEdge::Start)
            .keyword,
            AxisStaticEdge::End
        );
        assert_eq!(
            StaticSelfAlignment {
                align_self: Some(AlignItems::START),
                align_items: None,
                flex_wrap: FlexWrap::WrapReverse,
                child_writing_mode: WritingMode::HorizontalTb,
                child_direction: Direction::Ltr,
                container_writing_mode: WritingMode::HorizontalTb,
                container_direction: Direction::Ltr,
                physical_axis: AbsoluteAxis::Vertical,
            }
            .resolve(AxisStaticEdge::Start)
            .keyword,
            AxisStaticEdge::Start
        );
    }
}
