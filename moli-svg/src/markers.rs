use kurbo::{BezPath, PathEl, Point, Vec2};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SvgMarkerVertexKind {
    Start,
    Mid,
    End,
}

pub struct SvgMarkerVertex {
    pub point: Point,
    pub angle: f64,
    pub kind: SvgMarkerVertexKind,
}

#[derive(Default)]
struct Vertex {
    point: Point,
    incoming: Option<Vec2>,
    outgoing: Option<Vec2>,
}

/// Vertices of the equivalent path, with orientation determined by its
/// incoming and outgoing tangents. Keep subpath boundaries for directionality.
pub fn marker_vertices(path: &BezPath) -> Vec<SvgMarkerVertex> {
    let mut vertices = Vec::new();
    let mut subpath = Vec::<Vertex>::new();
    for &command in path.elements() {
        let Some(last) = subpath.last_mut() else {
            if let PathEl::MoveTo(point) = command {
                subpath.push(Vertex {
                    point,
                    ..Default::default()
                });
            }
            continue;
        };
        let start = last.point;
        let (point, outgoing, incoming) = match command {
            PathEl::MoveTo(point) => {
                append_subpath(&mut vertices, &mut subpath, false);
                subpath.push(Vertex {
                    point,
                    ..Default::default()
                });
                continue;
            }
            PathEl::LineTo(point) => (point, point - start, point - start),
            PathEl::QuadTo(control, point) => (
                point,
                first_direction([control - start, point - start]),
                first_direction([point - control, point - start]),
            ),
            PathEl::CurveTo(first, second, point) => (
                point,
                first_direction([first - start, second - start, point - start]),
                first_direction([point - second, point - first, point - start]),
            ),
            PathEl::ClosePath => {
                let point = subpath[0].point;
                if let Some(last) = subpath.last_mut() {
                    last.outgoing = Some(point - start);
                }
                subpath.push(Vertex {
                    point,
                    incoming: Some(point - start),
                    outgoing: None,
                });
                append_subpath(&mut vertices, &mut subpath, true);
                // A draw command after close starts a new subpath at the
                // closing point, even when it did not include another M.
                subpath.push(Vertex {
                    point,
                    ..Default::default()
                });
                continue;
            }
        };
        last.outgoing = Some(outgoing);
        subpath.push(Vertex {
            point,
            incoming: Some(incoming),
            outgoing: None,
        });
    }
    append_subpath(&mut vertices, &mut subpath, false);
    if let Some(first) = vertices.first_mut() {
        first.kind = SvgMarkerVertexKind::Start;
    }
    if let Some(last) = vertices.last_mut() {
        last.kind = SvgMarkerVertexKind::End;
    }
    vertices
}

fn first_direction<const N: usize>(directions: [Vec2; N]) -> Vec2 {
    directions
        .into_iter()
        .find(|direction| *direction != Vec2::ZERO)
        .unwrap_or_default()
}

fn append_subpath(markers: &mut Vec<SvgMarkerVertex>, vertices: &mut Vec<Vertex>, closed: bool) {
    if vertices.len() < 2 {
        vertices.clear();
        return;
    }
    let nonzero = |direction: Option<Vec2>| direction.filter(|direction| *direction != Vec2::ZERO);
    let mut after = if closed {
        vertices.iter().find_map(|point| nonzero(point.outgoing))
    } else {
        None
    };
    for vertex in vertices.iter_mut().rev() {
        after = nonzero(vertex.outgoing).or(after);
        vertex.outgoing = after;
    }
    let mut before = if closed {
        vertices
            .iter()
            .rev()
            .find_map(|point| nonzero(point.incoming))
    } else {
        None
    };
    for vertex in vertices.drain(..) {
        before = nonzero(vertex.incoming).or(before);
        let direction = |vector: Vec2| vector.y.atan2(vector.x);
        let angle = match (before, vertex.outgoing) {
            (Some(incoming), Some(outgoing)) => {
                let a = direction(incoming);
                let b = direction(outgoing);
                let turn = (b - a + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU)
                    - std::f64::consts::PI;
                a + turn * 0.5
            }
            (Some(vector), None) | (None, Some(vector)) => direction(vector),
            (None, None) => 0.0,
        };
        markers.push(SvgMarkerVertex {
            point: vertex.point,
            angle,
            kind: SvgMarkerVertexKind::Mid,
        });
    }
}
