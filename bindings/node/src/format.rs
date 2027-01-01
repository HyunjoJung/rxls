//! Pure-Rust color, alignment, border, and `rxls::Format` builder helpers.

#![forbid(unsafe_code)]

use crate::error::ErrorDetails;

/// Parsed raw format specification transferred from JavaScript.
#[derive(Debug, Clone, Default)]
pub(crate) struct RawFormatSpec {
    pub(crate) font_name: Option<String>,
    pub(crate) size: Option<u32>,
    pub(crate) color: Option<RawColor>,
    pub(crate) bold: Option<bool>,
    pub(crate) italic: Option<bool>,
    pub(crate) underline: Option<bool>,
    pub(crate) strikethrough: Option<bool>,
    pub(crate) fill: Option<RawColor>,
    pub(crate) num_fmt: Option<String>,
    pub(crate) wrap: Option<bool>,
    pub(crate) align: Option<String>,
    pub(crate) valign: Option<String>,
    pub(crate) indent: Option<u32>,
    pub(crate) shrink_to_fit: Option<bool>,
    pub(crate) text_rotation: Option<i32>,
    pub(crate) border_top: Option<String>,
    pub(crate) border_bottom: Option<String>,
    pub(crate) border_left: Option<String>,
    pub(crate) border_right: Option<String>,
    pub(crate) locked: Option<bool>,
    pub(crate) hidden: Option<bool>,
}

/// Color input transferred from JavaScript: hex string or RGB channel triple.
#[derive(Debug, Clone)]
pub(crate) enum RawColor {
    Hex(String),
    Rgb(u8, u8, u8),
}

/// Parse a hex color (`"#RRGGBB"`, `"RRGGBB"`, `"#AARRGGBB"`) without ever panicking
/// on multi-byte UTF-8, repeated `#` prefixes, or signed numeric prefixes.
pub(crate) fn parse_hex_color(raw: &str) -> Result<rxls::Color, ErrorDetails> {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !matches!(trimmed.len(), 6 | 8) || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ErrorDetails::invalid_argument(
            format!("invalid hex color {raw:?}; expected '#RRGGBB' or '#AARRGGBB'"),
            "format",
        ));
    }
    let hex = if trimmed.len() == 8 {
        &trimmed[2..]
    } else {
        trimmed
    };
    let parsed = u32::from_str_radix(hex, 16).map_err(|_| {
        ErrorDetails::invalid_argument(format!("invalid hex color {raw:?}"), "format")
    })?;
    let r = ((parsed >> 16) & 0xFF) as u8;
    let g = ((parsed >> 8) & 0xFF) as u8;
    let b = (parsed & 0xFF) as u8;
    Ok(rxls::Color::rgb(r, g, b))
}

pub(crate) fn parse_raw_color(raw: &RawColor) -> Result<rxls::Color, ErrorDetails> {
    match raw {
        RawColor::Hex(s) => parse_hex_color(s),
        RawColor::Rgb(r, g, b) => Ok(rxls::Color::rgb(*r, *g, *b)),
    }
}

pub(crate) fn parse_halign(name: &str) -> Result<rxls::HAlign, ErrorDetails> {
    match name.to_ascii_lowercase().as_str() {
        "left" => Ok(rxls::HAlign::Left),
        "center" | "centre" => Ok(rxls::HAlign::Center),
        "right" => Ok(rxls::HAlign::Right),
        _ => Err(ErrorDetails::invalid_argument(
            format!(
                "unsupported horizontal alignment {name:?}; expected 'left', 'center', or 'right'"
            ),
            "format",
        )),
    }
}

pub(crate) fn parse_valign(name: &str) -> Result<rxls::VAlign, ErrorDetails> {
    match name.to_ascii_lowercase().as_str() {
        "top" => Ok(rxls::VAlign::Top),
        "center" | "centre" | "middle" => Ok(rxls::VAlign::Middle),
        "bottom" => Ok(rxls::VAlign::Bottom),
        _ => Err(ErrorDetails::invalid_argument(
            format!(
                "unsupported vertical alignment {name:?}; expected 'top', 'center', 'middle', or 'bottom'"
            ),
            "format",
        )),
    }
}

pub(crate) fn parse_border_style(name: &str) -> Result<rxls::BorderStyle, ErrorDetails> {
    match name.to_ascii_lowercase().as_str() {
        "none" => Ok(rxls::BorderStyle::None),
        "thin" => Ok(rxls::BorderStyle::Thin),
        "medium" => Ok(rxls::BorderStyle::Medium),
        "thick" => Ok(rxls::BorderStyle::Thick),
        "double" => Ok(rxls::BorderStyle::Double),
        _ => Err(ErrorDetails::invalid_argument(
            format!(
                "unsupported border style {name:?}; expected 'none', 'thin', 'medium', 'thick', or 'double'"
            ),
            "format",
        )),
    }
}

/// Build a validated `rxls::Format` from a raw specification.
pub(crate) fn build_format(spec: &RawFormatSpec) -> Result<rxls::Format, ErrorDetails> {
    let mut fmt = rxls::Format::new();
    if let Some(name) = &spec.font_name {
        fmt = fmt.font_name(name.clone());
    }
    if let Some(pts) = spec.size {
        let pts = u16::try_from(pts).map_err(|_| {
            ErrorDetails::invalid_argument("font size must be between 0 and 65535", "format")
        })?;
        fmt = fmt.size(pts);
    }
    if let Some(c) = &spec.color {
        fmt = fmt.color(parse_raw_color(c)?);
    }
    if spec.bold == Some(true) {
        fmt = fmt.bold();
    }
    if spec.italic == Some(true) {
        fmt = fmt.italic();
    }
    if spec.underline == Some(true) {
        fmt = fmt.underline();
    }
    if spec.strikethrough == Some(true) {
        fmt = fmt.strikethrough();
    }
    if let Some(c) = &spec.fill {
        fmt = fmt.fill(parse_raw_color(c)?);
    }
    if let Some(code) = &spec.num_fmt {
        fmt = fmt.num_fmt(code.clone());
    }
    if spec.wrap == Some(true) {
        fmt = fmt.wrap();
    }
    if let Some(a) = &spec.align {
        fmt = fmt.align(parse_halign(a)?);
    }
    if let Some(v) = &spec.valign {
        fmt = fmt.valign(parse_valign(v)?);
    }
    if let Some(ind) = spec.indent {
        let ind = u8::try_from(ind).map_err(|_| {
            ErrorDetails::invalid_argument("indent must be between 0 and 255", "format")
        })?;
        fmt = fmt.indent(ind);
    }
    if spec.shrink_to_fit == Some(true) {
        fmt = fmt.shrink_to_fit();
    }
    if let Some(deg) = spec.text_rotation {
        let deg = i16::try_from(deg)
            .map_err(|_| ErrorDetails::invalid_argument("textRotation out of range", "format"))?;
        fmt = fmt.text_rotation(deg);
    }
    if let Some(b) = &spec.border_top {
        fmt = fmt.border_top(parse_border_style(b)?);
    }
    if let Some(b) = &spec.border_bottom {
        fmt = fmt.border_bottom(parse_border_style(b)?);
    }
    if let Some(b) = &spec.border_left {
        fmt = fmt.border_left(parse_border_style(b)?);
    }
    if let Some(b) = &spec.border_right {
        fmt = fmt.border_right(parse_border_style(b)?);
    }
    if let Some(is_locked) = spec.locked {
        fmt = if is_locked {
            fmt.locked()
        } else {
            fmt.unlocked()
        };
    }
    if spec.hidden == Some(true) {
        fmt = fmt.hidden();
    }
    Ok(fmt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_colors_and_rejects_malformed_utf8_and_prefixes() {
        assert_eq!(
            parse_hex_color("#1A2B3C").unwrap(),
            rxls::Color::rgb(0x1A, 0x2B, 0x3C)
        );
        assert_eq!(
            parse_hex_color("FF0080").unwrap(),
            rxls::Color::rgb(0xFF, 0x00, 0x80)
        );
        assert_eq!(
            parse_hex_color("#FF112233").unwrap(),
            rxls::Color::rgb(0x11, 0x22, 0x33)
        );
        for bad in [
            "bad",
            "🔥abcd",
            "가a나b",
            "####FF0000",
            "#+00001",
            "#-00001",
            "ZZZZZZ",
            "#12345",
        ] {
            let err = parse_hex_color(bad).unwrap_err();
            assert_eq!(err.kind, "invalid_argument");
            assert_eq!(err.location, "format");
        }
    }
}
