use super::{Param, RenderError, hrtf::Hrtf, render::Block};
use std::f64::consts::FRAC_PI_2;

#[derive(Clone, Copy)]
pub enum DistanceModel {
    Linear,
    Inverse,
    Exponential,
}

pub enum PanningModel {
    EqualPower,
    Hrtf,
}

pub struct PannerSettings {
    pub panning_model: PanningModel,
    pub distance_model: DistanceModel,
    pub ref_distance: f64,
    pub max_distance: f64,
    pub rolloff_factor: f64,
    pub cone_inner_angle: f64,
    pub cone_outer_angle: f64,
    pub cone_outer_gain: f64,
}

pub struct Panner {
    // Source position and orientation, then listener position, forward, and up.
    pub(super) parameters: [Param; 15],
    settings: PannerSettings,
    pub(super) hrtf: Option<Box<Hrtf>>,
}

impl Panner {
    pub fn new(mut parameters: [Param; 15], settings: PannerSettings, rate: f64) -> Self {
        let hrtf = if matches!(settings.panning_model, PanningModel::Hrtf) {
            for parameter in &mut parameters {
                parameter.use_quantum_rate();
            }
            Some(Box::new(Hrtf::new(rate)))
        } else {
            None
        };
        Self {
            parameters,
            settings,
            hrtf,
        }
    }

    pub(super) fn has_tail(&self, frame: usize) -> bool {
        self.hrtf.as_ref().is_some_and(|hrtf| hrtf.has_tail(frame))
    }

    pub(super) fn begin_quantum(&mut self, start: usize, end: usize, input_active: bool) -> bool {
        for parameter in &mut self.parameters {
            parameter.begin_quantum(start);
        }
        if input_active && let Some(hrtf) = &mut self.hrtf {
            let (direction, gain) = scene(
                self.parameters.each_ref().map(Param::computed_value),
                &self.settings,
            );
            let azimuth = direction.0.atan2(direction.2).to_degrees();
            let elevation = direction
                .1
                .atan2(direction.0.hypot(direction.2))
                .to_degrees();
            hrtf.begin_quantum(start, end, azimuth, elevation, gain);
        }
        input_active || self.has_tail(start)
    }

    pub(super) fn parameter_values(&self) -> [f32; 15] {
        self.parameters.each_ref().map(Param::current_value)
    }

    pub(super) fn render(
        &mut self,
        start: usize,
        end: usize,
        input_width: usize,
        output: &mut [Block],
        work: &mut usize,
    ) -> Result<(), RenderError> {
        if let Some(hrtf) = &mut self.hrtf {
            return hrtf.render(start, end, input_width, output, work);
        }
        let [left, right] = output else {
            unreachable!("PannerNode has two output channels while processing");
        };
        let mut frame = start;
        while frame < end {
            let values = self
                .parameters
                .each_mut()
                .map(|parameter| parameter.at(frame));
            let (direction, gain) = scene(values, &self.settings);
            // Fold the directions behind the listener into the equal-power stereo range.
            let pan = direction.0.atan2(direction.2.abs()) / FRAC_PI_2;
            let gain = gain as f32;
            let span_end = self
                .parameters
                .iter_mut()
                .filter_map(Param::next_change)
                .min()
                .unwrap_or(end)
                .min(end);
            let range = frame - start..span_end - start;
            let left = &mut left[range.clone()];
            let right = &mut right[range];
            pan_channels(pan, input_width, left, right, equal_power_gains);
            for (left, right) in left.iter_mut().zip(right) {
                *left *= gain;
                *right *= gain;
            }
            frame = span_end;
        }
        Ok(())
    }
}

impl PannerSettings {
    fn distance_gain(&self, distance: f64) -> f64 {
        let reference = self.ref_distance;
        let rolloff = self.rolloff_factor;
        match self.distance_model {
            DistanceModel::Linear => {
                let min = reference.min(self.max_distance);
                let max = reference.max(self.max_distance);
                let rolloff = rolloff.min(1.0);
                if min == max {
                    1.0 - rolloff
                } else {
                    1.0 - rolloff * ((distance.clamp(min, max) - min) / (max - min))
                }
            }
            DistanceModel::Inverse if reference != 0.0 => {
                reference / (reference + rolloff * (distance.max(reference) - reference))
            }
            DistanceModel::Exponential if reference != 0.0 => {
                (distance.max(reference) / reference).powf(-rolloff)
            }
            _ => 0.0,
        }
    }

    fn cone_gain(&self, direction: Vector, orientation: Vector) -> f64 {
        if orientation == Vector::ZERO
            || (self.cone_inner_angle == 360.0 && self.cone_outer_angle == 360.0)
        {
            return 1.0;
        }
        let angle = (-direction.dot(orientation.normalized()))
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees();
        let inner = self.cone_inner_angle.abs() / 2.0;
        let outer = self.cone_outer_angle.abs() / 2.0;
        if angle <= inner {
            1.0
        } else if angle >= outer {
            self.cone_outer_gain
        } else {
            let fraction = (angle - inner) / (outer - inner);
            1.0 - fraction * (1.0 - self.cone_outer_gain)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Vector(f64, f64, f64);

impl Vector {
    const ZERO: Self = Self(0.0, 0.0, 0.0);

    fn dot(self, other: Self) -> f64 {
        self.0 * other.0 + self.1 * other.1 + self.2 * other.2
    }

    fn cross(self, other: Self) -> Self {
        Self(
            self.1 * other.2 - self.2 * other.1,
            self.2 * other.0 - self.0 * other.2,
            self.0 * other.1 - self.1 * other.0,
        )
    }

    fn normalized(self) -> Self {
        let length = self.dot(self).sqrt();
        if length == 0.0 {
            Self::ZERO
        } else {
            Self(self.0 / length, self.1 / length, self.2 / length)
        }
    }
}

fn scene(values: [f32; 15], settings: &PannerSettings) -> (Vector, f64) {
    let [x, y, z, ox, oy, oz, lx, ly, lz, fx, fy, fz, ux, uy, uz] = values.map(f64::from);
    let source = Vector(x - lx, y - ly, z - lz);
    let distance = source.dot(source).sqrt();
    let direction = source.normalized();
    let gain = settings.distance_gain(distance) * settings.cone_gain(direction, Vector(ox, oy, oz));
    let forward = Vector(fx, fy, fz);
    let up = Vector(ux, uy, uz);
    let right = forward.cross(up).normalized();
    if right == Vector::ZERO || direction == Vector::ZERO {
        return (Vector::ZERO, gain);
    }
    let forward = forward.normalized();
    let up = right.cross(forward);
    (
        Vector(
            direction.dot(right),
            direction.dot(up),
            direction.dot(forward),
        ),
        gain,
    )
}

pub(super) fn pan_channels(
    value: f64,
    input_width: usize,
    left: &mut [f32],
    right: &mut [f32],
    gains: impl Fn(f64) -> (f32, f32),
) {
    let samples = left.iter_mut().zip(right);
    if input_width == 1 {
        let (left_gain, right_gain) = gains((value + 1.0) / 2.0);
        for (left, right) in samples {
            *right = *left * right_gain;
            *left *= left_gain;
        }
    } else if value <= 0.0 {
        let (left_gain, right_gain) = gains(value + 1.0);
        for (left, right) in samples {
            *left += *right * left_gain;
            *right *= right_gain;
        }
    } else {
        let (left_gain, right_gain) = gains(value);
        for (left, right) in samples {
            *right += *left * right_gain;
            *left *= left_gain;
        }
    }
}

pub(super) fn equal_power_gains(position: f64) -> (f32, f32) {
    let (right, left) = (position * FRAC_PI_2).sin_cos();
    (left as f32, right as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> PannerSettings {
        PannerSettings {
            panning_model: PanningModel::EqualPower,
            distance_model: DistanceModel::Inverse,
            ref_distance: 1.0,
            max_distance: 100.0,
            rolloff_factor: 1.0,
            cone_inner_angle: 60.0,
            cone_outer_angle: 120.0,
            cone_outer_gain: 0.25,
        }
    }

    #[test]
    fn listener_rotation_changes_the_pan_but_keeps_world_space_attenuation() {
        let mut values = [5., 1., 2., 0., 0., -1., 5., 1., 0., 2., 0., 0., 0., 3., 0.];
        let (right, gain) = scene(values, &settings());
        assert_eq!([right.0, right.1, right.2], [1., 0., 0.]);
        assert_eq!(gain, 0.5);
        values[9] = -2.;
        let (left, turned_gain) = scene(values, &settings());
        assert_eq!(left.0, -1.0);
        assert_eq!(turned_gain, gain);
        values[5] = 1.;
        assert_eq!(scene(values, &settings()).1, 0.125);
    }

    #[test]
    fn front_and_rear_directions_fold_together_and_degenerate_axes_center() {
        let mut values = [1., 0., -1., 0., 0., 0., 0., 0., 0., 0., 0., -1., 0., 1., 0.];
        let (front, _) = scene(values, &settings());
        values[2] = 1.;
        let (rear, _) = scene(values, &settings());
        assert_eq!(front.0, rear.0);
        assert_eq!(front.2, -rear.2);
        values[11] = 0.;
        assert!(scene(values, &settings()).0 == Vector::ZERO);
        values[11] = -1.;
        values[0] = 0.;
        values[2] = 0.;
        let (center, gain) = scene(values, &settings());
        assert!(center == Vector::ZERO);
        assert_eq!(gain, 1.0);
    }
}
