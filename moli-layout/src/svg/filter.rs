use crate::{LayoutPoint, LayoutRect, PaintBlendMode, PaintColor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgFilterInput {
    SourceGraphic,
    SourceAlpha,
    Transparent,
    Result(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SvgFilterComposite {
    Over,
    In,
    Out,
    Atop,
    Xor,
    Arithmetic([f32; 4]),
}

#[derive(Clone, Debug, PartialEq)]
pub enum SvgFilterColorTransform {
    Matrix([f32; 20]),
    Saturate(f32),
    HueRotate(f32),
    LuminanceToAlpha,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SvgFilterOperation {
    Blur {
        input: SvgFilterInput,
        sigma: f32,
    },
    Offset {
        input: SvgFilterInput,
        offset: LayoutPoint,
    },
    DropShadow {
        input: SvgFilterInput,
        offset: LayoutPoint,
        sigma: f32,
        color: PaintColor,
    },
    Color {
        input: SvgFilterInput,
        operation: SvgFilterColorTransform,
    },
    Flood(PaintColor),
    Merge(Vec<SvgFilterInput>),
    Composite {
        inputs: [SvgFilterInput; 2],
        operation: SvgFilterComposite,
    },
    Blend {
        inputs: [SvgFilterInput; 2],
        mode: PaintBlendMode,
    },
}

impl SvgFilterOperation {
    pub fn inputs(&self) -> &[SvgFilterInput] {
        match self {
            Self::Blur { input, .. }
            | Self::Offset { input, .. }
            | Self::DropShadow { input, .. }
            | Self::Color { input, .. } => std::slice::from_ref(input),
            Self::Flood(_) => &[],
            Self::Merge(inputs) => inputs,
            Self::Composite { inputs, .. } | Self::Blend { inputs, .. } => inputs,
        }
    }

    fn outset(&self) -> f32 {
        match *self {
            Self::Blur { sigma, .. } => sigma * moli_image::GAUSSIAN_BLUR_OUTSET,
            Self::Offset { offset, .. } => offset.x.abs().max(offset.y.abs()),
            Self::DropShadow { offset, sigma, .. } => {
                sigma * moli_image::GAUSSIAN_BLUR_OUTSET + offset.x.abs().max(offset.y.abs())
            }
            _ => 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SvgFilterNode {
    pub operation: SvgFilterOperation,
    pub region: LayoutRect,
    pub linear_rgb: bool,
}

/// Paint operations already resolved from SVG names and coordinates. Each
/// result can be consumed by several later nodes. The last node is the output.
#[derive(Clone, Debug, PartialEq)]
pub struct SvgFilterGraph {
    region: LayoutRect,
    nodes: Vec<SvgFilterNode>,
}

impl SvgFilterGraph {
    pub fn new(region: LayoutRect, nodes: Vec<SvgFilterNode>) -> Option<Self> {
        (!nodes.is_empty()
            && nodes.iter().enumerate().all(|(index, node)| {
                node.operation.inputs().iter().all(
                    |input| !matches!(*input, SvgFilterInput::Result(source) if source >= index),
                )
            }))
        .then_some(Self { region, nodes })
    }

    pub fn region(&self) -> LayoutRect {
        self.region
    }

    pub fn nodes(&self) -> &[SvgFilterNode] {
        &self.nodes
    }

    pub fn estimated_bytes(&self) -> usize {
        size_of::<Self>()
            + size_of_val(self.nodes.as_slice())
            + self
                .nodes
                .iter()
                .map(|node| match &node.operation {
                    SvgFilterOperation::Merge(inputs) => size_of_val(inputs.as_slice()),
                    _ => 0,
                })
                .sum::<usize>()
    }

    pub fn maximum_outset(&self) -> f32 {
        self.nodes.iter().map(|node| node.operation.outset()).sum()
    }

    pub fn result_uses(&self) -> Vec<usize> {
        let mut uses = vec![0; self.nodes.len()];
        for node in &self.nodes {
            for input in node.operation.inputs() {
                if let SvgFilterInput::Result(index) = *input {
                    uses[index] += 1;
                }
            }
        }
        uses
    }

    pub fn raster_temporary_surfaces(&self) -> usize {
        let mut uses = self.result_uses();
        let mut live_results = 0;
        let mut peak_results = 0;
        for (index, node) in self.nodes.iter().enumerate() {
            peak_results = peak_results.max(live_results + 1);
            for input in node.operation.inputs() {
                if let SvgFilterInput::Result(input) = *input {
                    uses[input] -= 1;
                    live_results -= usize::from(uses[input] == 0);
                }
            }
            live_results += usize::from(uses[index] > 0);
        }
        // SourceGraphic, SourceAlpha and the two intermediate buffers used
        // by a single blur or compositing operation.
        peak_results + 4
    }
}
