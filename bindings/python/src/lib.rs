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

use std::fs::File;
use std::io::Cursor;

use pyo3::prelude::*;

use crate::error::{detect_format, extract_bytes_like, extract_path, ErrorDetails};
use crate::format::PyFormat;
use crate::options::PyOpenOptions;
use crate::reader::{PyWorkbookReader, ReaderSource};
use crate::spreadsheet::{PySpreadsheet, PySpreadsheetTransaction};
use crate::workbook::{PyCell, PySheet, PyWorkbook};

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
    let (wb, fmt, retained) = py
        .detach(move || {
            let workbook = match &opts {
                Some(o) => rxls::Workbook::open_with_options(&bytes, o),
                None => rxls::Workbook::open(&bytes),
            }
            .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            let fmt = detect_format(&bytes, None).to_string();
            Ok((workbook, fmt, bytes))
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))?;
    Ok(PyWorkbook::from_parts(wb, fmt, Some(retained)))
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
    let (wb, fmt, retained) = py
        .detach(move || {
            let bytes = std::fs::read(&file_path)
                .map_err(|e| ErrorDetails::io_error("failed to read workbook file", &e))?;
            let workbook = match &opts {
                Some(o) => rxls::Workbook::open_with_options(&bytes, o),
                None => rxls::Workbook::open(&bytes),
            }
            .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            let fmt = detect_format(&bytes, Some(&file_path)).to_string();
            Ok((workbook, fmt, bytes))
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))?;
    Ok(PyWorkbook::from_parts(wb, fmt, Some(retained)))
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
    py.detach(move || match opts {
        None => rxls::extract_text(&bytes).map_err(|e| ErrorDetails::from_rxls_error(&e)),
        Some(o) => {
            let wb = rxls::Workbook::open_with_options(&bytes, &o)
                .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            let text = wb.text();
            if has_indexable_text(&text) {
                Ok(text)
            } else {
                Err(ErrorDetails::from_rxls_error(&rxls::Error::NoText))
            }
        }
    })
    .map_err(|e| e.into_py_err(py))
}

/// Open a spreadsheet for package-preserving `.xlsx`/`.xlsm` editing from bytes.
#[pyfunction]
#[pyo3(signature = (data, *, options = None))]
fn open_editable(
    py: Python<'_>,
    data: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<PySpreadsheet> {
    let bytes = extract_bytes_like(data)?;
    let non_default_opts = options
        .filter(|o| !o.is_default())
        .map(|o| o.as_rust().clone());
    if let Some(opts) = &non_default_opts {
        if opts.selected_sheet_names().is_some() {
            return Err(ErrorDetails::invalid_argument(
                "sheet_names filtering is not supported for package-preserving edits",
                "options",
            )
            .into_py_err(py));
        }
    }
    let (sp, fmt) = py
        .detach(move || {
            if let Some(opts) = &non_default_opts {
                let _ = rxls::Workbook::open_with_options(&bytes, opts)
                    .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            }
            let spreadsheet =
                rxls::Spreadsheet::open(&bytes).map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            let fmt = detect_format(&bytes, None).to_string();
            Ok((spreadsheet, fmt))
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))?;
    Ok(PySpreadsheet::from_parts(sp, fmt, None))
}

/// Open a spreadsheet for package-preserving `.xlsx`/`.xlsm` editing from a file path.
///
/// The original path is recorded so `Spreadsheet.save_to()` always refuses to
/// overwrite the source input file.
#[pyfunction]
#[pyo3(signature = (path, *, options = None))]
fn open_editable_path(
    py: Python<'_>,
    path: &Bound<'_, PyAny>,
    options: Option<&PyOpenOptions>,
) -> PyResult<PySpreadsheet> {
    let file_path = extract_path(path)?;
    let non_default_opts = options
        .filter(|o| !o.is_default())
        .map(|o| o.as_rust().clone());
    if let Some(opts) = &non_default_opts {
        if opts.selected_sheet_names().is_some() {
            return Err(ErrorDetails::invalid_argument(
                "sheet_names filtering is not supported for package-preserving edits",
                "options",
            )
            .into_py_err(py));
        }
    }
    let (sp, fmt, src) = py
        .detach(move || {
            let bytes = std::fs::read(&file_path)
                .map_err(|e| ErrorDetails::io_error("failed to read workbook file", &e))?;
            if let Some(opts) = &non_default_opts {
                let _ = rxls::Workbook::open_with_options(&bytes, opts)
                    .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            }
            let spreadsheet =
                rxls::Spreadsheet::open(&bytes).map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            let fmt = detect_format(&bytes, Some(&file_path)).to_string();
            Ok((spreadsheet, fmt, file_path))
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))?;
    Ok(PySpreadsheet::from_parts(sp, fmt, Some(src)))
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
            let file = File::open(&file_path)
                .map_err(|e| ErrorDetails::io_error("failed to open workbook file", &e))?;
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
    m.add_function(wrap_pyfunction!(open_editable, m)?)?;
    m.add_function(wrap_pyfunction!(open_editable_path, m)?)?;
    m.add_function(wrap_pyfunction!(create_workbook, m)?)?;
    m.add_function(wrap_pyfunction!(open_reader, m)?)?;
    m.add_function(wrap_pyfunction!(open_reader_path, m)?)?;

    m.add_class::<PyOpenOptions>()?;
    m.add_class::<PyFormat>()?;
    m.add_class::<PyWorkbook>()?;
    m.add_class::<PySheet>()?;
    m.add_class::<PyCell>()?;
    m.add_class::<PySpreadsheet>()?;
    m.add_class::<PySpreadsheetTransaction>()?;
    m.add_class::<PyWorkbookReader>()?;

    Ok(())
}
