//! Pure-Rust validation and conversion for `rxls::OpenOptions` and editable budgets.

#![forbid(unsafe_code)]

use crate::error::ErrorDetails;

/// Parsed raw `OpenOptions` values transferred from JavaScript.
#[derive(Debug, Clone, Default)]
pub(crate) struct RawOpenOptions {
    pub(crate) codepage: Option<f64>,
    pub(crate) max_retained_bytes: Option<f64>,
    pub(crate) max_inflated_bytes: Option<f64>,
    pub(crate) max_style_bytes: Option<f64>,
    pub(crate) max_image_bytes: Option<f64>,
    pub(crate) max_sheets: Option<f64>,
    pub(crate) sheet_names: Option<Vec<String>>,
}

/// Validated option subset enforced on `openEditable*` paths.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EditableOptions {
    pub(crate) max_inflated_bytes: u64,
    pub(crate) max_sheets: usize,
    pub(crate) enforce_tighter_inflated: bool,
    pub(crate) enforce_tighter_sheets: bool,
}

fn parse_non_neg_u64(raw: f64, field: &str) -> Result<u64, ErrorDetails> {
    if !raw.is_finite() || raw < 0.0 || raw.fract() != 0.0 || raw > 9_007_199_254_740_991.0 {
        return Err(ErrorDetails::invalid_argument(
            format!("{field} must be a non-negative safe integer"),
            "options",
        ));
    }
    Ok(raw as u64)
}

fn parse_non_neg_usize(raw: f64, field: &str) -> Result<usize, ErrorDetails> {
    let val = parse_non_neg_u64(raw, field)?;
    usize::try_from(val).map_err(|_| {
        ErrorDetails::invalid_argument(format!("{field} exceeds platform size limit"), "options")
    })
}

fn parse_u16(raw: f64, field: &str) -> Result<u16, ErrorDetails> {
    let val = parse_non_neg_u64(raw, field)?;
    u16::try_from(val).map_err(|_| {
        ErrorDetails::invalid_argument(
            format!("{field} must be an integer between 0 and 65535"),
            "options",
        )
    })
}

/// Validate and convert JS open options into `rxls::OpenOptions`.
pub(crate) fn build_open_options(
    raw: Option<RawOpenOptions>,
) -> Result<Option<rxls::OpenOptions>, ErrorDetails> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let mut opts = rxls::OpenOptions::new();
    if let Some(cp) = raw.codepage {
        opts = opts.codepage(parse_u16(cp, "codepage")?);
    }
    if let Some(bytes) = raw.max_retained_bytes {
        opts = opts.max_retained_bytes(parse_non_neg_usize(bytes, "maxRetainedBytes")?);
    }
    if let Some(bytes) = raw.max_inflated_bytes {
        opts = opts.max_inflated_bytes(parse_non_neg_u64(bytes, "maxInflatedBytes")?);
    }
    if let Some(bytes) = raw.max_style_bytes {
        opts = opts.max_style_bytes(parse_non_neg_usize(bytes, "maxStyleBytes")?);
    }
    if let Some(bytes) = raw.max_image_bytes {
        opts = opts.max_image_bytes(parse_non_neg_usize(bytes, "maxImageBytes")?);
    }
    if let Some(count) = raw.max_sheets {
        opts = opts.max_sheets(parse_non_neg_usize(count, "maxSheets")?);
    }
    if let Some(names) = raw.sheet_names {
        opts = opts.sheet_names(names);
    }
    Ok(Some(opts))
}

/// Fail-closed validation of `OpenOptions` for `openEditable` and `openEditablePath`.
pub(crate) fn validate_editable_options(
    raw: Option<RawOpenOptions>,
) -> Result<EditableOptions, ErrorDetails> {
    let defaults = rxls::OpenOptions::default();
    let Some(raw) = raw else {
        return Ok(EditableOptions {
            max_inflated_bytes: defaults.inflated_bytes_limit(),
            max_sheets: defaults.sheet_limit(),
            enforce_tighter_inflated: false,
            enforce_tighter_sheets: false,
        });
    };
    if raw.codepage.is_some() {
        return Err(ErrorDetails::invalid_argument(
            "codepage override is not supported by openEditable; use open() for legacy BIFF5/7 reading",
            "options",
        ));
    }
    if raw.sheet_names.is_some() {
        return Err(ErrorDetails::invalid_argument(
            "sheetNames filtering is not supported by openEditable because package-preserving edits retain the full workbook",
            "options",
        ));
    }
    if raw.max_retained_bytes.is_some() {
        return Err(ErrorDetails::invalid_argument(
            "maxRetainedBytes is not supported by openEditable; use open() for bounded read-only DOM loading",
            "options",
        ));
    }
    if raw.max_style_bytes.is_some() {
        return Err(ErrorDetails::invalid_argument(
            "maxStyleBytes is not supported by openEditable",
            "options",
        ));
    }
    if raw.max_image_bytes.is_some() {
        return Err(ErrorDetails::invalid_argument(
            "maxImageBytes is not supported by openEditable",
            "options",
        ));
    }
    let Some(opts) = build_open_options(Some(raw))? else {
        return Ok(EditableOptions {
            max_inflated_bytes: defaults.inflated_bytes_limit(),
            max_sheets: defaults.sheet_limit(),
            enforce_tighter_inflated: false,
            enforce_tighter_sheets: false,
        });
    };
    if opts.inflated_bytes_limit() > defaults.inflated_bytes_limit() {
        return Err(ErrorDetails::invalid_argument(
            "openEditable cannot raise maxInflatedBytes above the default 512 MiB package limit",
            "options",
        ));
    }
    if opts.sheet_limit() > defaults.sheet_limit() {
        return Err(ErrorDetails::invalid_argument(
            "openEditable cannot raise maxSheets above the default 4096 limit",
            "options",
        ));
    }
    Ok(EditableOptions {
        max_inflated_bytes: opts.inflated_bytes_limit(),
        max_sheets: opts.sheet_limit(),
        enforce_tighter_inflated: opts.inflated_bytes_limit() < defaults.inflated_bytes_limit(),
        enforce_tighter_sheets: opts.sheet_limit() < defaults.sheet_limit(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_integer_and_negative_option_numbers() {
        for bad in [f64::NAN, f64::INFINITY, -1.0, 1.5] {
            let err = build_open_options(Some(RawOpenOptions {
                max_inflated_bytes: Some(bad),
                ..Default::default()
            }))
            .unwrap_err();
            assert_eq!(err.kind, "invalid_argument");
            assert_eq!(err.location, "options");
        }
    }

    #[test]
    fn editable_options_fail_closed_on_unsupported_fields() {
        let defaults = rxls::OpenOptions::default();
        for raw in [
            RawOpenOptions {
                max_retained_bytes: Some(128.0),
                ..Default::default()
            },
            RawOpenOptions {
                max_retained_bytes: Some(defaults.retained_bytes_limit() as f64),
                ..Default::default()
            },
            RawOpenOptions {
                max_style_bytes: Some(defaults.style_bytes_limit() as f64),
                ..Default::default()
            },
            RawOpenOptions {
                max_image_bytes: Some(defaults.image_bytes_limit() as f64),
                ..Default::default()
            },
        ] {
            let err = validate_editable_options(Some(raw)).unwrap_err();
            assert_eq!(err.kind, "invalid_argument");
            assert_eq!(err.location, "options");
        }

        let tighter = validate_editable_options(Some(RawOpenOptions {
            max_inflated_bytes: Some(1024.0),
            max_sheets: Some(4.0),
            ..Default::default()
        }))
        .unwrap();
        assert!(tighter.enforce_tighter_inflated);
        assert!(tighter.enforce_tighter_sheets);
        assert_eq!(tighter.max_inflated_bytes, 1024);
        assert_eq!(tighter.max_sheets, 4);
    }
}
