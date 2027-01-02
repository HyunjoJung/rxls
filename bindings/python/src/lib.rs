//! PyO3 native extension module (`rxls._rxls`) for the `rxls` spreadsheet toolkit.
//!
//! Enforces `#![forbid(unsafe_code)]` across the entire binding crate and denies
//! panic-inducing lints in non-test builds so malformed inputs always surface as
//! structured `rxls.RxlsError` exceptions.

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        reason = "malformed input must never panic the Python interpreter; return RxlsError instead"
    )
)]

mod error;
mod export;
mod format;
mod options;
mod reader;
mod spreadsheet;
mod workbook;

use std::io::Cursor;

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyInt};

use crate::error::{
    check_zip_declared_inflated_bytes, detect_format, excel_serial_to_py_datetime,
    extract_bytes_like, extract_package_inventory, extract_path, normalized_path,
    open_regular_file, py_datetime_to_excel_serial, read_bounded_file, ErrorDetails,
};
use crate::format::PyFormat;
use crate::options::PyOpenOptions;
use crate::reader::{PyWorkbookReader, ReaderSource};
use crate::spreadsheet::{PySpreadsheet, PySpreadsheetTransaction};
use crate::workbook::{PyCell, PyIterRows, PySheet, PySheetIter, PyWorkbook, PyWorkbookIter};

fn has_indexable_text(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_alphanumeric() || ('가'..='힣').contains(&c))
}

/// Open a spreadsheet from bytes (`bytes`, `bytearray`, or `memoryview`).
#[pyfunction]
#[pyo3(signature = (data, *, options = None))]
fn open(
    py: Python<'_>,
    data: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<PyWorkbook> {
    let bytes = extract_bytes_like(data)?;
    let opts = options.map(|o| o.as_rust().clone());
    let (wb, fmt, inv) = py
        .detach(move || {
            let workbook = match &opts {
                Some(o) => rxls::Workbook::open_with_options(&bytes, o),
                None => rxls::Workbook::open(&bytes),
            }
            .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            let fmt = detect_format(&bytes, None).to_string();
            let inv = extract_package_inventory(&bytes);
            drop(bytes);
            Ok((workbook, fmt, inv))
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))?;
    Ok(PyWorkbook::from_parts(wb, fmt, inv))
}

struct EditableOptions {
    max_inflated_bytes: u64,
    max_sheets: usize,
    enforce_tighter_inflated: bool,
    enforce_tighter_sheets: bool,
}

fn validate_editable_options(
    options: Option<&PyOpenOptions>,
) -> Result<EditableOptions, ErrorDetails> {
    let defaults = rxls::OpenOptions::default();
    let Some(py_opts) = options else {
        return Ok(EditableOptions {
            max_inflated_bytes: defaults.inflated_bytes_limit(),
            max_sheets: defaults.sheet_limit(),
            enforce_tighter_inflated: false,
            enforce_tighter_sheets: false,
        });
    };
    let opts = py_opts.as_rust();
    if py_opts.has_explicit_codepage() || opts.codepage_override().is_some() {
        return Err(ErrorDetails::invalid_argument(
            "codepage override is not supported by open_editable; use open() for legacy BIFF5/7 reading",
            "options",
        ));
    }
    if py_opts.has_explicit_sheet_names() || opts.selected_sheet_names().is_some() {
        return Err(ErrorDetails::invalid_argument(
            "sheet_names filtering is not supported by open_editable because package-preserving edits retain the full workbook",
            "options",
        ));
    }
    if py_opts.has_explicit_max_retained_bytes()
        || opts.retained_bytes_limit() != defaults.retained_bytes_limit()
    {
        return Err(ErrorDetails::invalid_argument(
            "max_retained_bytes is not supported by open_editable; use open() for bounded read-only DOM loading",
            "options",
        ));
    }
    if py_opts.has_explicit_max_style_bytes()
        || opts.style_bytes_limit() != defaults.style_bytes_limit()
    {
        return Err(ErrorDetails::invalid_argument(
            "max_style_bytes is not supported by open_editable",
            "options",
        ));
    }
    if py_opts.has_explicit_max_image_bytes()
        || opts.image_bytes_limit() != defaults.image_bytes_limit()
    {
        return Err(ErrorDetails::invalid_argument(
            "max_image_bytes is not supported by open_editable",
            "options",
        ));
    }
    if opts.inflated_bytes_limit() > defaults.inflated_bytes_limit() {
        return Err(ErrorDetails::invalid_argument(
            "open_editable cannot raise max_inflated_bytes above the default 512 MiB package limit",
            "options",
        ));
    }
    if opts.sheet_limit() > defaults.sheet_limit() {
        return Err(ErrorDetails::invalid_argument(
            "open_editable cannot raise max_sheets above the default 4096 limit",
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

/// Open a spreadsheet from a filesystem path (`str` or `os.PathLike`).
#[pyfunction]
#[pyo3(signature = (path, *, options = None))]
fn open_path(
    py: Python<'_>,
    path: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<PyWorkbook> {
    let file_path = extract_path(path)?;
    let opts = options.map(|o| o.as_rust().clone());
    let max_bytes = opts.as_ref().map_or_else(
        || rxls::OpenOptions::default().inflated_bytes_limit(),
        rxls::OpenOptions::inflated_bytes_limit,
    );
    let (wb, fmt, inv) = py
        .detach(move || {
            let bytes = read_bounded_file(&file_path, max_bytes)?;
            let workbook = match &opts {
                Some(o) => rxls::Workbook::open_with_options(&bytes, o),
                None => rxls::Workbook::open(&bytes),
            }
            .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            let fmt = detect_format(&bytes, Some(&file_path)).to_string();
            let inv = extract_package_inventory(&bytes);
            drop(bytes);
            Ok((workbook, fmt, inv))
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))?;
    Ok(PyWorkbook::from_parts(wb, fmt, inv))
}

fn extract_text_from_bytes(
    bytes: &[u8],
    opts: Option<&rxls::OpenOptions>,
) -> Result<String, ErrorDetails> {
    match opts {
        None => rxls::extract_text(bytes).map_err(|e| ErrorDetails::from_rxls_error(&e)),
        Some(o) => {
            let wb = rxls::Workbook::open_with_options(bytes, o)
                .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            let text = wb.text();
            if has_indexable_text(&text) {
                Ok(text)
            } else {
                Err(ErrorDetails::from_rxls_error(&rxls::Error::NoText))
            }
        }
    }
}

/// Extract normalized plain text from spreadsheet bytes.
#[pyfunction]
#[pyo3(signature = (data, *, options = None))]
fn extract_text(
    py: Python<'_>,
    data: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<String> {
    let bytes = extract_bytes_like(data)?;
    let opts = options.map(|o| o.as_rust().clone());
    py.detach(move || extract_text_from_bytes(&bytes, opts.as_ref()))
        .map_err(|e| e.into_py_err(py))
}

/// Extract normalized plain text from a spreadsheet file path (`str` or `os.PathLike`).
#[pyfunction]
#[pyo3(signature = (path, *, options = None))]
fn extract_text_path(
    py: Python<'_>,
    path: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<String> {
    let file_path = extract_path(path)?;
    let opts = options.map(|o| o.as_rust().clone());
    let max_bytes = opts.as_ref().map_or_else(
        || rxls::OpenOptions::default().inflated_bytes_limit(),
        rxls::OpenOptions::inflated_bytes_limit,
    );
    py.detach(move || {
        let bytes = read_bounded_file(&file_path, max_bytes)?;
        extract_text_from_bytes(&bytes, opts.as_ref())
    })
    .map_err(|e| e.into_py_err(py))
}

/// Convert an Excel serial number into a Python `datetime.datetime`, or `None` if out of range.
#[pyfunction]
#[pyo3(signature = (serial, *, date1904 = false))]
fn excel_serial_to_datetime(
    py: Python<'_>,
    serial: &Bound<'_, PyAny>,
    date1904: bool,
) -> PyResult<Option<Py<PyAny>>> {
    if serial.is_instance_of::<PyBool>() {
        return Err(PyTypeError::new_err(
            "serial must be a float or int, not bool",
        ));
    }
    let val: f64 = if serial.is_instance_of::<PyInt>() {
        match serial.extract::<f64>() {
            Ok(v) => v,
            Err(_) => return Ok(None),
        }
    } else {
        serial.extract()?
    };
    excel_serial_to_py_datetime(py, val, date1904)
}

/// Convert a Python `datetime.datetime` or `datetime.date` into an Excel serial number.
#[pyfunction]
#[pyo3(signature = (dt, *, date1904 = false))]
fn datetime_to_excel_serial(dt: &Bound<'_, PyAny>, date1904: bool) -> PyResult<f64> {
    py_datetime_to_excel_serial(dt, date1904)
}

/// Open a spreadsheet for package-preserving `.xlsx`/`.xlsm` editing from bytes.
///
/// Only tighter `max_inflated_bytes` and `max_sheets` limits in `OpenOptions`
/// are accepted for editable sessions; options that cannot be enforced by
/// `Spreadsheet` fail closed with `RxlsError(kind="invalid_argument")`.
#[pyfunction]
#[pyo3(signature = (data, *, options = None))]
fn open_editable(
    py: Python<'_>,
    data: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<PySpreadsheet> {
    let editable_opts = validate_editable_options(options).map_err(|e| e.into_py_err(py))?;
    let bytes = extract_bytes_like(data)?;
    let (sp, fmt) = py
        .detach(move || {
            if editable_opts.enforce_tighter_inflated {
                if (bytes.len() as u64) > editable_opts.max_inflated_bytes {
                    return Err(ErrorDetails::simple(
                        "input_too_large",
                        format!(
                            "input is {} bytes; configured limit is {} bytes",
                            bytes.len(),
                            editable_opts.max_inflated_bytes
                        ),
                        "input",
                        Some(format!(
                            "input exceeds {}-byte limit",
                            editable_opts.max_inflated_bytes
                        )),
                    ));
                }
                check_zip_declared_inflated_bytes(&bytes, editable_opts.max_inflated_bytes)?;
            }
            let spreadsheet =
                rxls::Spreadsheet::open(&bytes).map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            if editable_opts.enforce_tighter_sheets
                && spreadsheet.workbook().sheets.len() > editable_opts.max_sheets
            {
                return Err(ErrorDetails::simple(
                    "zip",
                    format!(
                        "workbook contains {} sheets; configured max_sheets limit is {}",
                        spreadsheet.workbook().sheets.len(),
                        editable_opts.max_sheets
                    ),
                    "workbook",
                    None,
                ));
            }
            let fmt = detect_format(&bytes, None).to_string();
            Ok((spreadsheet, fmt))
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))?;
    Ok(PySpreadsheet::from_parts(sp, fmt, None))
}

/// Open a spreadsheet for package-preserving `.xlsx`/`.xlsm` editing from a file path.
///
/// The canonical absolute source path is captured at open time so
/// `Spreadsheet.save_to()` always refuses to overwrite the original input file,
/// even if the process working directory changes later.
#[pyfunction]
#[pyo3(signature = (path, *, options = None))]
fn open_editable_path(
    py: Python<'_>,
    path: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<PySpreadsheet> {
    let editable_opts = validate_editable_options(options).map_err(|e| e.into_py_err(py))?;
    let file_path = extract_path(path)?;
    let (sp, fmt, canonical_src) = py
        .detach(move || {
            let bytes = read_bounded_file(&file_path, editable_opts.max_inflated_bytes)?;
            let canonical_src = normalized_path(&file_path);
            if editable_opts.enforce_tighter_inflated {
                check_zip_declared_inflated_bytes(&bytes, editable_opts.max_inflated_bytes)?;
            }
            let spreadsheet =
                rxls::Spreadsheet::open(&bytes).map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            if editable_opts.enforce_tighter_sheets
                && spreadsheet.workbook().sheets.len() > editable_opts.max_sheets
            {
                return Err(ErrorDetails::simple(
                    "zip",
                    format!(
                        "workbook contains {} sheets; configured max_sheets limit is {}",
                        spreadsheet.workbook().sheets.len(),
                        editable_opts.max_sheets
                    ),
                    "workbook",
                    None,
                ));
            }
            let fmt = detect_format(&bytes, Some(&canonical_src)).to_string();
            Ok((spreadsheet, fmt, canonical_src))
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))?;
    Ok(PySpreadsheet::from_parts(sp, fmt, Some(canonical_src)))
}

/// Create a new empty `Workbook` for `.xlsx` authoring.
#[pyfunction]
fn create_workbook() -> PyWorkbook {
    PyWorkbook::from_parts(rxls::Workbook::new(), "xlsx", None)
}

/// Open a lazy `.xlsx`/`.xlsb` streaming reader from bytes.
#[pyfunction]
#[pyo3(signature = (data, *, options = None))]
fn open_reader(
    py: Python<'_>,
    data: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<PyWorkbookReader> {
    let bytes = extract_bytes_like(data)?;
    let opts = options.map(|o| o.as_rust().clone()).unwrap_or_default();
    let reader = py
        .detach(move || {
            rxls::WorkbookReader::open_with_options(ReaderSource::Bytes(Cursor::new(bytes)), &opts)
                .map_err(|e| ErrorDetails::from_rxls_error(&e))
        })
        .map_err(|e| e.into_py_err(py))?;
    Ok(PyWorkbookReader::new(reader))
}

/// Open a lazy `.xlsx`/`.xlsb` streaming reader directly from a filesystem path.
#[pyfunction]
#[pyo3(signature = (path, *, options = None))]
fn open_reader_path(
    py: Python<'_>,
    path: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<PyWorkbookReader> {
    let file_path = extract_path(path)?;
    let opts = options.map(|o| o.as_rust().clone()).unwrap_or_default();
    let reader = py
        .detach(move || {
            let file = open_regular_file(&file_path)?;
            rxls::WorkbookReader::open_with_options(ReaderSource::File(file), &opts)
                .map_err(|e| ErrorDetails::from_rxls_error(&e))
        })
        .map_err(|e| e.into_py_err(py))?;
    Ok(PyWorkbookReader::new(reader))
}

/// Native extension module for `rxls`.
#[pymodule]
fn _rxls(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add("DEFAULT_EXPORT_MAX_BYTES", rxls::DEFAULT_EXPORT_MAX_BYTES)?;

    m.add_function(wrap_pyfunction!(open, m)?)?;
    m.add_function(wrap_pyfunction!(open_path, m)?)?;
    m.add_function(wrap_pyfunction!(extract_text, m)?)?;
    m.add_function(wrap_pyfunction!(extract_text_path, m)?)?;
    m.add_function(wrap_pyfunction!(excel_serial_to_datetime, m)?)?;
    m.add_function(wrap_pyfunction!(datetime_to_excel_serial, m)?)?;
    m.add_function(wrap_pyfunction!(open_editable, m)?)?;
    m.add_function(wrap_pyfunction!(open_editable_path, m)?)?;
    m.add_function(wrap_pyfunction!(create_workbook, m)?)?;
    m.add_function(wrap_pyfunction!(open_reader, m)?)?;
    m.add_function(wrap_pyfunction!(open_reader_path, m)?)?;

    m.add_class::<PyOpenOptions>()?;
    m.add_class::<PyFormat>()?;
    m.add_class::<PyWorkbook>()?;
    m.add_class::<PyWorkbookIter>()?;
    m.add_class::<PySheet>()?;
    m.add_class::<PySheetIter>()?;
    m.add_class::<PyIterRows>()?;
    m.add_class::<PyCell>()?;
    m.add_class::<PySpreadsheet>()?;
    m.add_class::<PySpreadsheetTransaction>()?;
    m.add_class::<PyWorkbookReader>()?;

    Ok(())
}
