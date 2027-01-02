//! JavaScript bindings for the portable `rxls::wasm` byte adapters.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use wasm_bindgen::prelude::*;

/// Maximum JavaScript input accepted by the synchronous byte adapters.
///
/// Input length is checked on the JavaScript `Uint8Array` before copying bytes
/// into 32-bit WebAssembly linear memory so oversized buffers fail with a
/// structured `RxlsError` instead of trapping on allocation failure.
pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;

#[wasm_bindgen(typescript_custom_section)]
const ERROR_TYPES: &str = r#"
/** Stable shape thrown by synchronous rxls-wasm adapter functions. */
export interface RxlsErrorObject extends Error {
  readonly name: "RxlsError";
  readonly kind: string;
  readonly location: string;
  readonly cause: string | null;
}
"#;

#[derive(Debug, PartialEq, Eq)]
struct ErrorDetails {
    kind: &'static str,
    location: &'static str,
    cause: Option<String>,
}

fn error_details(err: &rxls::Error) -> ErrorDetails {
    use rxls::Error;

    let (kind, location, cause) = match err {
        Error::NotOle2 => ("not_ole2", "container", None),
        Error::LegacyBiff => ("legacy_biff", "workbook", None),
        Error::Cfb(cause) => ("cfb", "container", Some(cause.to_string())),
        Error::InvalidCfb(cause) => ("invalid_cfb", "container", Some((*cause).into())),
        Error::MissingWorkbook => ("missing_workbook", "workbook", None),
        Error::Biff(cause) => ("biff", "workbook", Some((*cause).into())),
        Error::Zip(cause) => ("zip", "container", Some((*cause).into())),
        Error::UnsupportedCompression { part, method } => (
            "unsupported_compression",
            "container",
            Some(format!("part {part} uses ZIP compression method {method}")),
        ),
        Error::Xml(cause) => ("xml", "xml", Some((*cause).into())),
        Error::Encrypted => ("encrypted", "workbook", None),
        Error::EncryptedPackage => ("encrypted_package", "container", None),
        Error::EncryptedOpenDocument => ("encrypted_open_document", "container", None),
        Error::NoText => ("no_text", "workbook", None),
        Error::SheetOutOfRange => ("sheet_out_of_range", "sheet_index", None),
        Error::ExportInvalidDelimiter { format, delimiter } => (
            "invalid_export_delimiter",
            "output",
            Some(format!("{format} delimiter {delimiter:?}")),
        ),
        Error::ExportOutputTooLarge { format, limit } => (
            "output_too_large",
            "output",
            Some(format!("{format} output limit is {limit} bytes")),
        ),
        Error::ExportWorkLimitExceeded { format, limit } => (
            "work_limit_exceeded",
            "output",
            Some(format!("{format} work limit is {limit} operations")),
        ),
        #[allow(unreachable_patterns)]
        _ => ("unknown", "workbook", None),
    };
    ErrorDetails {
        kind,
        location,
        cause,
    }
}

fn js_error(err: rxls::Error) -> JsValue {
    let details = error_details(&err);
    make_js_error(
        details.kind,
        &err.to_string(),
        details.location,
        details.cause.as_deref(),
    )
}

fn make_js_error(kind: &str, message: &str, location: &str, cause: Option<&str>) -> JsValue {
    let error = js_sys::Error::new(message);
    error.set_name("RxlsError");
    let object: &JsValue = error.as_ref();
    let _ = js_sys::Reflect::set(object, &JsValue::from_str("kind"), &JsValue::from_str(kind));
    let _ = js_sys::Reflect::set(
        object,
        &JsValue::from_str("location"),
        &JsValue::from_str(location),
    );
    let cause = cause.map_or(JsValue::NULL, JsValue::from_str);
    let _ = js_sys::Reflect::set(object, &JsValue::from_str("cause"), &cause);
    error.into()
}

fn validate_input_len(len: usize) -> std::result::Result<(), usize> {
    if len <= MAX_INPUT_BYTES {
        Ok(())
    } else {
        Err(len)
    }
}

fn check_input_len(len: usize) -> std::result::Result<(), JsValue> {
    if validate_input_len(len).is_ok() {
        return Ok(());
    }
    Err(make_js_error(
        "input_too_large",
        &format!("input is {len} bytes; rxls-wasm accepts at most {MAX_INPUT_BYTES} bytes"),
        "input",
        None,
    ))
}

fn read_input_bytes(bytes: &js_sys::Uint8Array) -> std::result::Result<Vec<u8>, JsValue> {
    check_input_len(bytes.byte_length() as usize)?;
    Ok(bytes.to_vec())
}

fn validate_sheet_index(sheet_index: f64) -> Option<usize> {
    if !sheet_index.is_finite()
        || sheet_index < 0.0
        || sheet_index.fract() != 0.0
        || sheet_index > f64::from(u32::MAX)
    {
        return None;
    }
    Some(sheet_index as usize)
}

fn parse_sheet_index(sheet_index: f64) -> std::result::Result<usize, JsValue> {
    validate_sheet_index(sheet_index).ok_or_else(|| js_error(rxls::Error::SheetOutOfRange))
}

/// Return the maximum accepted input size in bytes.
#[wasm_bindgen(js_name = maxInputBytes)]
pub fn max_input_bytes() -> usize {
    MAX_INPUT_BYTES
}

/// Return the maximum text, CSV, HTML, or Markdown output size in UTF-8 bytes.
#[wasm_bindgen(js_name = maxExportOutputBytes)]
pub fn max_export_output_bytes() -> usize {
    rxls::wasm::MAX_EXPORT_OUTPUT_BYTES
}

/// Extract workbook text from spreadsheet bytes.
#[wasm_bindgen(js_name = extractText)]
pub fn extract_text(bytes: &js_sys::Uint8Array) -> std::result::Result<String, JsValue> {
    let bytes = read_input_bytes(bytes)?;
    rxls::wasm::extract_text_bytes(&bytes).map_err(js_error)
}

/// Export one worksheet as CSV from spreadsheet bytes.
#[wasm_bindgen(js_name = toCsv)]
pub fn to_csv(
    bytes: &js_sys::Uint8Array,
    sheet_index: f64,
) -> std::result::Result<String, JsValue> {
    check_input_len(bytes.byte_length() as usize)?;
    let sheet_index = parse_sheet_index(sheet_index)?;
    let bytes = bytes.to_vec();
    rxls::wasm::to_csv_bytes(&bytes, sheet_index).map_err(js_error)
}

/// Export one worksheet as an HTML table fragment from spreadsheet bytes.
#[wasm_bindgen(js_name = toHtml)]
pub fn to_html(
    bytes: &js_sys::Uint8Array,
    sheet_index: f64,
) -> std::result::Result<String, JsValue> {
    check_input_len(bytes.byte_length() as usize)?;
    let sheet_index = parse_sheet_index(sheet_index)?;
    let bytes = bytes.to_vec();
    rxls::wasm::to_html_bytes(&bytes, sheet_index).map_err(js_error)
}

/// Export one worksheet as Markdown from spreadsheet bytes.
#[wasm_bindgen(js_name = toMarkdown)]
pub fn to_markdown(
    bytes: &js_sys::Uint8Array,
    sheet_index: f64,
) -> std::result::Result<String, JsValue> {
    check_input_len(bytes.byte_length() as usize)?;
    let sheet_index = parse_sheet_index(sheet_index)?;
    let bytes = bytes.to_vec();
    rxls::wasm::to_markdown_bytes(&bytes, sheet_index).map_err(js_error)
}

/// Build the machine-readable diagnose JSON report from spreadsheet bytes.
#[wasm_bindgen(js_name = reportJson)]
pub fn report_json(bytes: &js_sys::Uint8Array) -> std::result::Result<String, JsValue> {
    let bytes = read_input_bytes(bytes)?;
    rxls::wasm::report_json_bytes(&bytes).map_err(js_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_error_details_preserve_kind_location_and_cause() {
        assert_eq!(
            error_details(&rxls::Error::Biff("truncated record")),
            ErrorDetails {
                kind: "biff",
                location: "workbook",
                cause: Some("truncated record".into()),
            }
        );
        assert_eq!(
            error_details(&rxls::Error::SheetOutOfRange),
            ErrorDetails {
                kind: "sheet_out_of_range",
                location: "sheet_index",
                cause: None,
            }
        );
        assert_eq!(
            error_details(&rxls::Error::UnsupportedCompression {
                part: "xl/media.bin".into(),
                method: 99,
            }),
            ErrorDetails {
                kind: "unsupported_compression",
                location: "container",
                cause: Some("part xl/media.bin uses ZIP compression method 99".into()),
            }
        );
        assert_eq!(
            error_details(&rxls::Error::ExportOutputTooLarge {
                format: "HTML",
                limit: 16,
            }),
            ErrorDetails {
                kind: "output_too_large",
                location: "output",
                cause: Some("HTML output limit is 16 bytes".into()),
            }
        );
        assert_eq!(
            error_details(&rxls::Error::ExportWorkLimitExceeded {
                format: "Markdown",
                limit: 4_000_000,
            }),
            ErrorDetails {
                kind: "work_limit_exceeded",
                location: "output",
                cause: Some("Markdown work limit is 4000000 operations".into()),
            }
        );
    }

    #[test]
    fn input_limit_is_fixed_and_browser_conservative() {
        assert_eq!(max_input_bytes(), 32 * 1024 * 1024);
        assert_eq!(max_export_output_bytes(), 16 * 1024 * 1024);
        assert_eq!(validate_input_len(MAX_INPUT_BYTES), Ok(()));
        assert_eq!(
            validate_input_len(MAX_INPUT_BYTES + 1),
            Err(MAX_INPUT_BYTES + 1)
        );
    }

    #[test]
    fn sheet_index_validation_rejects_non_integer_negative_and_non_finite_values() {
        assert_eq!(validate_sheet_index(0.0), Some(0));
        assert_eq!(validate_sheet_index(42.0), Some(42));
        assert_eq!(validate_sheet_index(f64::NAN), None);
        assert_eq!(validate_sheet_index(f64::INFINITY), None);
        assert_eq!(validate_sheet_index(f64::NEG_INFINITY), None);
        assert_eq!(validate_sheet_index(-1.0), None);
        assert_eq!(validate_sheet_index(1.5), None);
        assert_eq!(validate_sheet_index(f64::from(u32::MAX) + 1.0), None);
    }
}
