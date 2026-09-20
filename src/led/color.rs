//! RGB color type: construction, named/hex parsing, and common numeric conversions.
//!
//! Hardware-agnostic: no chip, peripheral, or protocol knowledge lives here. `led::ws2812` (and
//! any future color-consuming driver) builds on top of this instead of reimplementing parsing.

/// RGB color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    /// Red component.
    pub red: u8,
    /// Green component.
    pub green: u8,
    /// Blue component.
    pub blue: u8,
}

impl Color {
    /// Pure black (`#000000`).
    pub const BLACK: Self = Self::from_rgb(0, 0, 0);
    /// Pure white (`#ffffff`).
    pub const WHITE: Self = Self::from_rgb(255, 255, 255);
    /// Pure red (`#ff0000`).
    pub const RED: Self = Self::from_rgb(255, 0, 0);
    /// Pure green (`#00ff00`).
    pub const GREEN: Self = Self::from_rgb(0, 255, 0);
    /// Pure blue (`#0000ff`).
    pub const BLUE: Self = Self::from_rgb(0, 0, 255);

    /// Creates a color from red, green, and blue components.
    pub const fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }

    fn from_name_or_hex(value: &str) -> Self {
        // Named colors are handled first. An unknown name is treated as hexadecimal; invalid
        // input intentionally falls back to black so malformed input never panics a caller.
        if value.eq_ignore_ascii_case("black") {
            Self::BLACK
        } else if value.eq_ignore_ascii_case("white") {
            Self::WHITE
        } else if value.eq_ignore_ascii_case("red") {
            Self::RED
        } else if value.eq_ignore_ascii_case("green") {
            Self::GREEN
        } else if value.eq_ignore_ascii_case("blue") {
            Self::BLUE
        } else if value.eq_ignore_ascii_case("yellow") {
            Self::from_rgb(255, 255, 0)
        } else if value.eq_ignore_ascii_case("cyan") {
            Self::from_rgb(0, 255, 255)
        } else if value.eq_ignore_ascii_case("magenta") {
            Self::from_rgb(255, 0, 255)
        } else if value.eq_ignore_ascii_case("orange") {
            Self::from_rgb(255, 165, 0)
        } else if value.eq_ignore_ascii_case("purple") {
            Self::from_rgb(128, 0, 128)
        } else if value.eq_ignore_ascii_case("gray") || value.eq_ignore_ascii_case("grey") {
            Self::from_rgb(128, 128, 128)
        } else {
            Self::from_hex(value).unwrap_or(Self::BLACK)
        }
    }

    fn from_hex(value: &str) -> Option<Self> {
        // Accept the common CSS and firmware notations, then parse either #RGB or #RRGGBB.
        let value = value
            .strip_prefix('#')
            .or_else(|| value.strip_prefix("0x"))
            .or_else(|| value.strip_prefix("0X"))
            .unwrap_or(value);
        let bytes = value.as_bytes();

        match bytes.len() {
            3 => Some(Self::from_rgb(
                hex_digit(bytes[0])?.wrapping_mul(17),
                hex_digit(bytes[1])?.wrapping_mul(17),
                hex_digit(bytes[2])?.wrapping_mul(17),
            )),
            6 => Some(Self::from_rgb(
                hex_pair(bytes[0], bytes[1])?,
                hex_pair(bytes[2], bytes[3])?,
                hex_pair(bytes[4], bytes[5])?,
            )),
            _ => None,
        }
    }
}

impl From<(u8, u8, u8)> for Color {
    fn from((red, green, blue): (u8, u8, u8)) -> Self {
        Self::from_rgb(red, green, blue)
    }
}

impl From<[u8; 3]> for Color {
    fn from([red, green, blue]: [u8; 3]) -> Self {
        Self::from_rgb(red, green, blue)
    }
}

impl From<u32> for Color {
    fn from(rgb: u32) -> Self {
        // The upper byte is ignored; the low 24 bits use the conventional 0xRRGGBB layout.
        Self::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }
}

impl From<&str> for Color {
    fn from(value: &str) -> Self {
        Self::from_name_or_hex(value)
    }
}

fn hex_pair(high: u8, low: u8) -> Option<u8> {
    // Combining two validated nibbles cannot overflow a u8.
    Some(hex_digit(high)? * 16 + hex_digit(low)?)
}

fn hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod tests;
