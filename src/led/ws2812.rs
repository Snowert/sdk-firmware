//! WS2812 RMT waveform generation.
//!
//! Uses `esp_hal`'s RMT peripheral abstraction, so it works on any chip with an RMT block
//! (selected via the crate's `chip-*` features), not just one. The RMT channel and GPIO are
//! configured by the firmware; this module only drives an already-configured channel.

use esp_hal::{
    Blocking,
    gpio::Level,
    rmt::{Channel, PulseCode, Tx},
};

use super::color::Color;

// Durations for RMT at an 80 MHz source clock. A WS2812 bit is one high pulse and one low pulse;
// logical one keeps the line high longer than logical zero.
const T0_HIGH: u16 = 28;
const T0_LOW: u16 = 64;
const T1_HIGH: u16 = 56;
const T1_LOW: u16 = 48;

/// Failure while transmitting a WS2812 frame. The RMT channel is always returned so the caller
/// can keep serving later commands regardless of the outcome.
pub struct TransmitError<'rmt>(pub Channel<'rmt, Blocking, Tx>);

/// Sends one complete GRB frame and returns the RMT channel for the next update.
///
/// Blocks until transmission completes; callers that need a responsive scheduler should run this
/// from a dedicated worker task.
pub fn set_led_color<'rmt>(
    channel: Channel<'rmt, Blocking, Tx>,
    color: Color,
) -> Result<Channel<'rmt, Blocking, Tx>, TransmitError<'rmt>> {
    // WS2812 LEDs consume color components in GRB, not the RGB order exposed by `Color`.
    let bytes = [color.green, color.red, color.blue];
    let mut pulses = [PulseCode::default(); 25];
    let mut pulse_index = 0;

    for byte in bytes {
        for bit in (0..8).rev() {
            // WS2812 shifts the most significant bit first. The final end marker leaves the line
            // low long enough for the LED to latch all 24 bits.
            let one = (byte & (1 << bit)) != 0;
            pulses[pulse_index] = if one {
                PulseCode::new(Level::High, T1_HIGH, Level::Low, T1_LOW)
            } else {
                PulseCode::new(Level::High, T0_HIGH, Level::Low, T0_LOW)
            };
            pulse_index += 1;
        }
    }
    pulses[24] = PulseCode::end_marker();

    // `transmit` consumes the channel while hardware owns it. Every error branch returns the
    // channel so the caller can continue serving later commands.
    let transaction = match channel.transmit(&pulses) {
        Ok(transaction) => transaction,
        Err((_, returned_channel)) => return Err(TransmitError(returned_channel)),
    };

    match transaction.wait() {
        Ok(returned_channel) => Ok(returned_channel),
        Err((_, returned_channel)) => Err(TransmitError(returned_channel)),
    }
}
