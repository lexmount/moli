// Scaling each polynomial avoids overflowing sums of valid finite doubles;
// coefficients stay immutable and keep double precision, including tiny a0.
fn polynomial(coefficients: &[f64], z: (f64, f64)) -> ((f64, f64), f64) {
    let scale = coefficients
        .iter()
        .fold(0.0_f64, |scale, value| scale.max(value.abs()));
    let value = coefficients
        .iter()
        .rev()
        .fold((0.0, 0.0), |(real, imag), coefficient| {
            (
                real * z.0 - imag * z.1 + coefficient / scale,
                real * z.1 + imag * z.0,
            )
        });
    (value, scale)
}

pub fn frequency_response(
    feedforward: &[f64],
    feedback: &[f64],
    frequency: f64,
    sample_rate: f64,
) -> (f32, f32) {
    if !(0.0..=sample_rate / 2.0).contains(&frequency) {
        return (f32::NAN, f32::NAN);
    }
    let omega = -std::f64::consts::TAU * frequency / sample_rate;
    let z = (omega.cos(), omega.sin());
    let ((nr, ni), ns) = polynomial(feedforward, z);
    let ((dr, di), ds) = polynomial(feedback, z);
    let numerator = nr.hypot(ni);
    let denominator = dr.hypot(di);
    if denominator == 0.0 {
        return ((numerator / denominator) as f32, f32::NAN);
    }
    let mut magnitude = (numerator / denominator) * (ns / ds);
    if numerator > 0.0 && (!magnitude.is_finite() || magnitude == 0.0) {
        magnitude = (numerator.ln() - denominator.ln() + ns.ln() - ds.ln()).exp();
    }
    let dr = dr / denominator;
    let di = di / denominator;
    let phase = (ni * dr - nr * di).atan2(nr * dr + ni * di);
    (magnitude as f32, phase as f32)
}
