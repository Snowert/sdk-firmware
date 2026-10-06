//! Hardware-independent brightness curves for PWM or other linear outputs.

/// Failure while configuring a gamma mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GammaError {
	/// The exponent is zero, negative, infinite, or NaN.
	InvalidExponent,
}

/// Maps a normalized perceived-brightness level through a gamma curve.
///
/// `level` is clamped to `0..=1000`; `gamma` is the positive exponent applied
/// to normalized brightness; and the result is rounded to `0..=max_output`.
/// An exponent above one keeps low perceived levels dimmer for a linear PWM
/// output. Hardware polarity and output limits remain the caller's concern.
pub fn gamma_correct(level: u16, max_output: u32, gamma: f32) -> Result<u32, GammaError> {
	if !gamma.is_finite() || gamma <= 0.0 {
		return Err(GammaError::InvalidExponent);
	}
	let normalized = f32::from(level.min(1000)) / 1000.0;
	let corrected = libm::powf(normalized, gamma) * max_output as f32;
	Ok((corrected + 0.5) as u32)
}

#[cfg(test)]
mod tests {
	use super::{GammaError, gamma_correct};

	#[test]
	fn gamma_mapping_has_exact_endpoints_and_clamps_input() {
		assert_eq!(gamma_correct(0, 4095, 2.2), Ok(0));
		assert_eq!(gamma_correct(1000, 4095, 2.2), Ok(4095));
		assert_eq!(gamma_correct(u16::MAX, 4095, 2.2), Ok(4095));
	}

	#[test]
	fn gamma_mapping_is_monotonic_and_bounded() {
		let mut previous = 0;
		for level in 0..=1000 {
			let duty = gamma_correct(level, 65535, 2.2).unwrap();
			assert!(duty >= previous);
			assert!(duty <= 65535);
			previous = duty;
		}
	}

	#[test]
	fn gamma_mapping_rejects_invalid_exponents() {
		assert_eq!(
			gamma_correct(500, 1000, 0.0),
			Err(GammaError::InvalidExponent)
		);
		assert_eq!(
			gamma_correct(500, 1000, f32::NAN),
			Err(GammaError::InvalidExponent)
		);
	}
}
