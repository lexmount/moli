use std::f64::consts::PI;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum BiquadFilterType {
    #[default]
    Lowpass,
    Highpass,
    Bandpass,
    Lowshelf,
    Highshelf,
    Peaking,
    Notch,
    Allpass,
}

pub struct BiquadFrequencyResponse {
    nyquist: f64,
    transfer: Transfer,
}

enum Transfer {
    Constant(f64),
    Filter {
        numerator: Polynomial,
        denominator: Polynomial,
    },
}

#[derive(Clone, Copy)]
struct Polynomial {
    dc: f64,
    nyquist: f64,
    sine: f64,
}

impl Polynomial {
    fn evaluate(self, sin_half: f64, cos_half: f64) -> (f64, f64) {
        // Multiply each quadratic in z^-1 by z, which cancels in the ratio.
        // Using the response at DC and Nyquist preserves zeros at the edges.
        (
            self.dc * cos_half.powi(2) - self.nyquist * sin_half.powi(2),
            self.sine * 2.0 * sin_half * cos_half,
        )
    }
}

impl BiquadFrequencyResponse {
    pub fn new(
        kind: BiquadFilterType,
        sample_rate: f64,
        frequency: f64,
        detune: f64,
        q: f64,
        gain: f64,
    ) -> Self {
        let nyquist = sample_rate / 2.0;
        let cutoff = (frequency * 2.0_f64.powf(detune / 1200.0)).clamp(0.0, nyquist);
        Self {
            nyquist,
            transfer: transfer(kind, cutoff / nyquist, q, gain),
        }
    }

    pub fn at(&self, frequency: f64) -> (f32, f32) {
        if !(0.0..=self.nyquist).contains(&frequency) {
            return (f32::NAN, f32::NAN);
        }
        let (numerator, denominator) = match self.transfer {
            Transfer::Constant(value) if value < 0.0 => {
                return (-value as f32, std::f32::consts::PI);
            }
            Transfer::Constant(value) => return (value as f32, 0.0),
            Transfer::Filter {
                numerator,
                denominator,
            } => (numerator, denominator),
        };
        let (sin_half, cos_half) = if frequency == self.nyquist {
            (1.0, 0.0)
        } else {
            (PI / 2.0 * frequency / self.nyquist).sin_cos()
        };
        let (nr, ni) = numerator.evaluate(sin_half, cos_half);
        let (dr, di) = denominator.evaluate(sin_half, cos_half);
        let magnitude = nr.hypot(ni);
        let denominator = dr.hypot(di);
        if magnitude == 0.0 && denominator > 0.0 {
            return (0.0, 0.0);
        }
        let (dr, di) = (dr / denominator, di / denominator);
        let phase = (ni * dr - nr * di).atan2(nr * dr + ni * di);
        ((magnitude / denominator) as f32, phase as f32)
    }
}

fn transfer(kind: BiquadFilterType, cutoff: f64, q: f64, gain: f64) -> Transfer {
    use BiquadFilterType::*;

    let amplitude = 10.0_f64.powf(gain / 40.0);
    if cutoff == 0.0 || cutoff == 1.0 {
        // At these limits common factors cancel, leaving a constant response.
        return Transfer::Constant(match (kind, cutoff == 0.0) {
            (Lowpass, true) | (Highpass, false) | (Bandpass, _) => 0.0,
            (Lowshelf, false) | (Highshelf, true) => amplitude.powi(2),
            _ => 1.0,
        });
    }
    if q <= 0.0 {
        match kind {
            Bandpass => return Transfer::Constant(1.0),
            Notch => return Transfer::Constant(0.0),
            Allpass => return Transfer::Constant(-1.0),
            Peaking => return Transfer::Constant(amplitude.powi(2)),
            _ => {}
        }
    }
    // Keep the transfer coefficients finite after very large negative gain.
    // At this floor the gain already rounds to zero in the Float32 output.
    let amplitude = amplitude.max(f64::from(f32::MIN_POSITIVE).powi(2));
    let (sin_half, cos_half) = (PI / 2.0 * cutoff).sin_cos();
    let dc = 4.0 * sin_half.powi(2);
    let nyquist = 4.0 * cos_half.powi(2);
    let sin = 2.0 * sin_half * cos_half;
    let (numerator, denominator) = match kind {
        Lowpass | Highpass => {
            let q_limit = 20.0 * f64::from(f32::MAX).log10();
            let linear_q = 10.0_f64.powf(q.clamp(-q_limit, q_limit) / 20.0);
            let denominator = Polynomial {
                dc,
                nyquist,
                sine: sin / linear_q,
            };
            let numerator = Polynomial {
                dc: if kind == Lowpass { dc } else { 0.0 },
                nyquist: if kind == Highpass { nyquist } else { 0.0 },
                sine: 0.0,
            };
            (numerator, denominator)
        }
        Bandpass | Notch | Allpass | Peaking => {
            let sine = sin / q;
            let mut denominator = Polynomial { dc, nyquist, sine };
            let numerator = match kind {
                Bandpass => Polynomial {
                    dc: 0.0,
                    nyquist: 0.0,
                    sine,
                },
                Notch => Polynomial {
                    sine: 0.0,
                    ..denominator
                },
                Allpass => Polynomial {
                    sine: -sine,
                    ..denominator
                },
                Peaking => {
                    denominator.sine = sine / amplitude;
                    Polynomial {
                        sine: sine * amplitude,
                        ..denominator
                    }
                }
                _ => unreachable!(),
            };
            (numerator, denominator)
        }
        Lowshelf | Highshelf => {
            let sine = 2.0 * sin * (amplitude / 2.0).sqrt();
            let denominator = Polynomial {
                dc: if kind == Lowshelf { dc } else { dc * amplitude },
                nyquist: if kind == Highshelf {
                    nyquist
                } else {
                    nyquist * amplitude
                },
                sine,
            };
            let numerator = Polynomial {
                dc: dc
                    * if kind == Lowshelf {
                        amplitude.powi(2)
                    } else {
                        amplitude
                    },
                nyquist: nyquist
                    * if kind == Highshelf {
                        amplitude.powi(2)
                    } else {
                        amplitude
                    },
                sine: sine * amplitude,
            };
            (numerator, denominator)
        }
    };
    Transfer::Filter {
        numerator,
        denominator,
    }
}
