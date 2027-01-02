//! Python wrapper for `rxls::Format` (styled `.xlsx` authoring).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use pyo3::prelude::*;

use crate::error::ErrorDetails;

/// Parse a hex color (`"#RRGGBB"`, `"RRGGBB"`, `"#AARRGGBB"`) or `(r, g, b)` tuple.
pub(crate) fn parse_py_color(obj: &Bound<'_, PyAny>) -> PyResult<rxls::Color> {
    let py = obj.py();
    if let Ok(hex) = obj.extract::<String>() {
        return parse_hex_color(&hex).map_err(|e| e.into_py_err(py));
    }
    if let Ok((r, g, b)) = obj.extract::<(u8, u8, u8)>() {
        return Ok(rxls::Color::rgb(r, g, b));
    }
    Err(ErrorDetails::invalid_argument(
        "color must be a hex string '#RRGGBB' or (r, g, b) tuple",
        "format",
    )
    .into_py_err(py))
}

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

fn parse_halign(name: &str) -> Result<rxls::HAlign, ErrorDetails> {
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

fn parse_valign(name: &str) -> Result<rxls::VAlign, ErrorDetails> {
    match name.to_ascii_lowercase().as_str() {
        "top" => Ok(rxls::VAlign::Top),
        "center" | "centre" | "middle" => Ok(rxls::VAlign::Middle),
        "bottom" => Ok(rxls::VAlign::Bottom),
        _ => Err(ErrorDetails::invalid_argument(
            format!(
                "unsupported vertical alignment {name:?}; expected 'top', 'center', or 'bottom'"
            ),
            "format",
        )),
    }
}

fn parse_border_style(name: &str) -> Result<rxls::BorderStyle, ErrorDetails> {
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

/// Cell format builder for styled `.xlsx` authoring.
#[pyclass(name = "Format", module = "rxls", from_py_object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PyFormat {
    inner: rxls::Format,
}

impl PyFormat {
    /// Borrow the underlying `rxls::Format`.
    pub(crate) fn as_rust(&self) -> &rxls::Format {
        &self.inner
    }
}

#[pymethods]
impl PyFormat {
    #[new]
    #[pyo3(signature = (
        *,
        font_name = None,
        size = None,
        color = None,
        bold = false,
        italic = false,
        underline = false,
        strikethrough = false,
        fill = None,
        num_fmt = None,
        wrap = false,
        align = None,
        valign = None,
        indent = None,
        shrink_to_fit = false,
        text_rotation = None,
        border_top = None,
        border_bottom = None,
        border_left = None,
        border_right = None,
        locked = None,
        hidden = false,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        font_name: Option<String>,
        size: Option<u16>,
        color: Option<&Bound<'_, PyAny>>,
        bold: bool,
        italic: bool,
        underline: bool,
        strikethrough: bool,
        fill: Option<&Bound<'_, PyAny>>,
        num_fmt: Option<String>,
        wrap: bool,
        align: Option<String>,
        valign: Option<String>,
        indent: Option<u8>,
        shrink_to_fit: bool,
        text_rotation: Option<i16>,
        border_top: Option<String>,
        border_bottom: Option<String>,
        border_left: Option<String>,
        border_right: Option<String>,
        locked: Option<bool>,
        hidden: bool,
    ) -> PyResult<Self> {
        let mut fmt = rxls::Format::new();
        if let Some(name) = font_name {
            fmt = fmt.font_name(name);
        }
        if let Some(pts) = size {
            fmt = fmt.size(pts);
        }
        if let Some(c) = color {
            fmt = fmt.color(parse_py_color(c)?);
        }
        if bold {
            fmt = fmt.bold();
        }
        if italic {
            fmt = fmt.italic();
        }
        if underline {
            fmt = fmt.underline();
        }
        if strikethrough {
            fmt = fmt.strikethrough();
        }
        if let Some(c) = fill {
            fmt = fmt.fill(parse_py_color(c)?);
        }
        if let Some(code) = num_fmt {
            fmt = fmt.num_fmt(code);
        }
        if wrap {
            fmt = fmt.wrap();
        }
        if let Some(a) = align {
            let parsed = parse_halign(&a).map_err(|e| e.into_py_err(py))?;
            fmt = fmt.align(parsed);
        }
        if let Some(v) = valign {
            let parsed = parse_valign(&v).map_err(|e| e.into_py_err(py))?;
            fmt = fmt.valign(parsed);
        }
        if let Some(ind) = indent {
            fmt = fmt.indent(ind);
        }
        if shrink_to_fit {
            fmt = fmt.shrink_to_fit();
        }
        if let Some(deg) = text_rotation {
            fmt = fmt.text_rotation(deg);
        }
        if let Some(b) = border_top {
            let parsed = parse_border_style(&b).map_err(|e| e.into_py_err(py))?;
            fmt = fmt.border_top(parsed);
        }
        if let Some(b) = border_bottom {
            let parsed = parse_border_style(&b).map_err(|e| e.into_py_err(py))?;
            fmt = fmt.border_bottom(parsed);
        }
        if let Some(b) = border_left {
            let parsed = parse_border_style(&b).map_err(|e| e.into_py_err(py))?;
            fmt = fmt.border_left(parsed);
        }
        if let Some(b) = border_right {
            let parsed = parse_border_style(&b).map_err(|e| e.into_py_err(py))?;
            fmt = fmt.border_right(parsed);
        }
        if let Some(is_locked) = locked {
            fmt = if is_locked {
                fmt.locked()
            } else {
                fmt.unlocked()
            };
        }
        if hidden {
            fmt = fmt.hidden();
        }
        Ok(Self { inner: fmt })
    }

    /// Return a new format with bold enabled.
    fn with_bold(&self) -> Self {
        Self {
            inner: self.inner.clone().bold(),
        }
    }

    /// Return a new format with italic enabled.
    fn with_italic(&self) -> Self {
        Self {
            inner: self.inner.clone().italic(),
        }
    }

    /// Return a new format with underline enabled or disabled.
    #[pyo3(signature = (enabled = true))]
    fn with_underline(&self, enabled: bool) -> Self {
        if enabled {
            Self {
                inner: self.inner.clone().underline(),
            }
        } else {
            let mut style = self.inner.as_cell_style().clone();
            if let Some(font) = style.font.as_mut() {
                font.underline = false;
                if *font == rxls::Font::default() {
                    style.font = None;
                }
            }
            Self {
                inner: rxls::Format::from_cell_style(style),
            }
        }
    }

    /// Return a new format with strikethrough enabled or disabled.
    #[pyo3(signature = (enabled = true))]
    fn with_strikethrough(&self, enabled: bool) -> Self {
        if enabled {
            Self {
                inner: self.inner.clone().strikethrough(),
            }
        } else {
            let mut style = self.inner.as_cell_style().clone();
            if let Some(font) = style.font.as_mut() {
                font.strikethrough = false;
                if *font == rxls::Font::default() {
                    style.font = None;
                }
            }
            Self {
                inner: rxls::Format::from_cell_style(style),
            }
        }
    }

    /// Return a new format with the given font family name.
    fn with_font_name(&self, name: &str) -> Self {
        Self {
            inner: self.inner.clone().font_name(name),
        }
    }

    /// Return a new format with the given font size in points.
    fn with_size(&self, points: u16) -> Self {
        Self {
            inner: self.inner.clone().size(points),
        }
    }

    /// Return a new format with the given text color.
    fn with_color(&self, color: &Bound<'_, PyAny>) -> PyResult<Self> {
        let parsed = parse_py_color(color)?;
        Ok(Self {
            inner: self.inner.clone().color(parsed),
        })
    }

    /// Return a new format with the given solid background fill color.
    fn with_fill(&self, color: &Bound<'_, PyAny>) -> PyResult<Self> {
        let parsed = parse_py_color(color)?;
        Ok(Self {
            inner: self.inner.clone().fill(parsed),
        })
    }

    /// Return a new format with the given Excel number format code.
    fn with_num_fmt(&self, code: &str) -> Self {
        Self {
            inner: self.inner.clone().num_fmt(code),
        }
    }

    /// Return a new format with text wrapping enabled.
    fn with_wrap(&self) -> Self {
        Self {
            inner: self.inner.clone().wrap(),
        }
    }

    /// Return a new format with the given horizontal alignment.
    fn with_align(&self, py: Python<'_>, align: &str) -> PyResult<Self> {
        let parsed = parse_halign(align).map_err(|e| e.into_py_err(py))?;
        Ok(Self {
            inner: self.inner.clone().align(parsed),
        })
    }

    /// Return a new format with the given vertical alignment.
    fn with_valign(&self, py: Python<'_>, valign: &str) -> PyResult<Self> {
        let parsed = parse_valign(valign).map_err(|e| e.into_py_err(py))?;
        Ok(Self {
            inner: self.inner.clone().valign(parsed),
        })
    }

    /// Merge `overlay` on top of this format, returning a new `Format`.
    fn merge(&self, overlay: &Self) -> Self {
        Self {
            inner: self.inner.merge(&overlay.inner),
        }
    }

    fn __eq__(&self, other: &Self) -> bool {
        self.inner == other.inner
    }

    fn __hash__(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.inner.hash(&mut hasher);
        hasher.finish()
    }

    fn __repr__(&self) -> String {
        format!("Format({:?})", self.inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_colors() {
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
        ] {
            assert!(parse_hex_color(bad).is_err(), "expected error for {bad:?}");
        }
    }
}
