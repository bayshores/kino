//! The one reader of hex digits. Every crate that takes a hex color apart calls `hex_rgba`, so
//! a short color such as `#fff` reads the same everywhere. `scripts/code-health.py` refuses a
//! second reader.

/// Two hex digits as one byte: `b"ff"` is 255. `None` when they are not two hex digits.
pub fn hex_byte(pair: &[u8]) -> Option<u8> {
    let [high, low] = pair else { return None };
    let digit = |byte: u8| char::from(byte).to_digit(16);
    u8::try_from(digit(*high)? * 16 + digit(*low)?).ok()
}

/// Red, green, blue and alpha of `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`. Alpha is 255 when the
/// color names none. `None` for anything else: the caller says what a wrong color means.
pub fn hex_rgba(color: &str) -> Option<[u8; 4]> {
    let digits = color.strip_prefix('#')?.as_bytes();
    let mut channels = [0, 0, 0, 255];
    match digits.len() {
        3 | 4 => {
            for (channel, digit) in channels.iter_mut().zip(digits) {
                *channel = hex_byte(&[*digit, *digit])?;
            }
        }
        6 | 8 => {
            for (channel, pair) in channels.iter_mut().zip(digits.chunks(2)) {
                *channel = hex_byte(pair)?;
            }
        }
        _ => return None,
    }
    Some(channels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_and_long_hex_colors_read_the_same() {
        assert_eq!(hex_rgba("#f80"), Some([255, 136, 0, 255]));
        assert_eq!(hex_rgba("#ff8800"), hex_rgba("#F80"));
        assert_eq!(hex_rgba("#f808"), Some([255, 136, 0, 136]));
        assert_eq!(hex_rgba("#ff880088"), hex_rgba("#f808"));
        for wrong in [
            "", "#", "fff", "#ff", "#fffff", "#ggg", "#+1+2+3", "#é1", "white",
        ] {
            assert_eq!(hex_rgba(wrong), None, "{wrong}");
        }
        assert_eq!(hex_byte(b"2F"), Some(47));
        assert_eq!(hex_byte(b"+1"), None);
    }
}
