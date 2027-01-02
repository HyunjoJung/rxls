//! Python wrapper for lazy `.xlsx`/`.xlsb` streaming (`rxls::WorkbookReader`).

use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt};

use crate::error::ErrorDetails;
use crate::export::SheetSelector;
use crate::workbook::PyCell;

/// Seekable byte or file source for `rxls::WorkbookReader`.
pub(crate) enum ReaderSource {
    Bytes(Cursor<Vec<u8>>),
    File(File),
}

impl Read for ReaderSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Bytes(c) => c.read(buf),
            Self::File(f) => f.read(buf),
        }
    }
}

impl Seek for ReaderSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        match self {
            Self::Bytes(c) => c.seek(pos),
            Self::File(f) => f.seek(pos),
        }
    }
}

/// Lazy workbook reader for `.xlsx` and `.xlsb` packages with bounded streaming.
///
/// Call `close()` or use `WorkbookReader` as a context manager (`with ... as r:`)
/// to release the underlying OS file handle deterministically. Subsequent reads
/// after `close()` fail closed with `RxlsError(kind="invalid_argument")`.
#[pyclass(name = "WorkbookReader", module = "rxls")]
pub(crate) struct PyWorkbookReader {
    inner: Arc<Mutex<Option<rxls::WorkbookReader<ReaderSource>>>>,
}

impl PyWorkbookReader {
    pub(crate) fn new(reader: rxls::WorkbookReader<ReaderSource>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(reader))),
        }
    }
}

fn closed_reader_err() -> ErrorDetails {
    ErrorDetails::invalid_argument("WorkbookReader is closed", "workbook")
}

fn parse_reader_sheet_selector(
    py: Python<'_>,
    sheet: Option<&Bound<'_, PyAny>>,
) -> PyResult<SheetSelector> {
    let Some(obj) = sheet else {
        return Ok(SheetSelector::Index(0));
    };
    if obj.is_instance_of::<PyBool>() {
        return Err(PyTypeError::new_err(
            "sheet must be an int index or str name, not bool",
        ));
    }
    if let Ok(name) = obj.extract::<String>() {
        return Ok(SheetSelector::Name(name));
    }
    if obj.is_instance_of::<PyInt>() {
        let index = obj
            .extract::<isize>()
            .ok()
            .and_then(|idx| usize::try_from(idx).ok())
            .ok_or_else(|| {
                ErrorDetails::simple(
                    "sheet_out_of_range",
                    "sheet index out of range",
                    "sheet_index",
                    None,
                )
                .into_py_err(py)
            })?;
        return Ok(SheetSelector::Index(index));
    }
    Err(PyTypeError::new_err(
        "sheet must be an int index or str name",
    ))
}

#[pymethods]
impl PyWorkbookReader {
    /// Close the reader and deterministically release its underlying file handle.
    ///
    /// Idempotent when called multiple times. Any subsequent read raises
    /// `RxlsError(kind="invalid_argument")`.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let mut guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let dropped = guard.take();
            drop(guard);
            drop(dropped);
            Ok(())
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))
    }

    /// Enter a `with` context, returning this `WorkbookReader`.
    fn __enter__(slf: PyRef<'_, Self>) -> PyResult<PyRef<'_, Self>> {
        let py = slf.py();
        let guard = slf
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        if guard.is_none() {
            return Err(closed_reader_err().into_py_err(py));
        }
        drop(guard);
        Ok(slf)
    }

    /// Exit a `with` context by closing the reader and releasing its file handle.
    fn __exit__(
        &self,
        py: Python<'_>,
        _exc_type: Option<&Bound<'_, PyAny>>,
        _exc_val: Option<&Bound<'_, PyAny>>,
        _exc_tb: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        self.close(py)
    }

    /// Return all sheet names in workbook order without inflating worksheets.
    fn sheet_names(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let reader = guard
            .as_ref()
            .ok_or_else(|| closed_reader_err().into_py_err(py))?;
        Ok(reader
            .sheet_names()
            .into_iter()
            .map(str::to_string)
            .collect())
    }

    /// Return sheet metadata dictionaries (`name`, `sheet_type`, `visible`).
    fn sheet_metadata(&self, py: Python<'_>) -> PyResult<Vec<Py<PyDict>>> {
        let meta = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
            let reader = guard
                .as_ref()
                .ok_or_else(|| closed_reader_err().into_py_err(py))?;
            reader.sheet_metadata().to_vec()
        };
        let mut out = Vec::with_capacity(meta.len());
        for entry in meta {
            let d = PyDict::new(py);
            d.set_item("name", entry.name)?;
            d.set_item(
                "sheet_type",
                match entry.typ {
                    rxls::SheetType::WorkSheet => "worksheet",
                    rxls::SheetType::ChartSheet => "chart",
                    rxls::SheetType::DialogSheet => "dialog",
                    rxls::SheetType::MacroSheet => "macro",
                    rxls::SheetType::Vba => "vba",
                },
            )?;
            d.set_item(
                "visible",
                match entry.visible {
                    rxls::SheetVisible::Visible => "visible",
                    rxls::SheetVisible::Hidden => "hidden",
                    rxls::SheetVisible::VeryHidden => "very_hidden",
                },
            )?;
            out.push(d.unbind());
        }
        Ok(out)
    }

    /// `True` when the workbook uses the 1904 date epoch.
    #[getter]
    fn date1904(&self, py: Python<'_>) -> PyResult<bool> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let reader = guard
            .as_ref()
            .ok_or_else(|| closed_reader_err().into_py_err(py))?;
        Ok(reader.date1904())
    }

    /// Cumulative ZIP-inflated bytes consumed so far.
    #[getter]
    fn inflated_bytes_used(&self, py: Python<'_>) -> PyResult<u64> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let reader = guard
            .as_ref()
            .ok_or_else(|| closed_reader_err().into_py_err(py))?;
        Ok(reader.inflated_bytes_used())
    }

    /// Remaining ZIP-inflated bytes before `OpenOptions.max_inflated_bytes` is reached.
    #[getter]
    fn remaining_inflated_bytes(&self, py: Python<'_>) -> PyResult<u64> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let reader = guard
            .as_ref()
            .ok_or_else(|| closed_reader_err().into_py_err(py))?;
        Ok(reader.remaining_inflated_bytes())
    }

    /// Stream cells from one worksheet (selected by index or name), optionally stopping after `limit` cells.
    #[pyo3(signature = (sheet = None, *, limit = None))]
    fn read_worksheet_cells(
        &self,
        py: Python<'_>,
        sheet: Option<&Bound<'_, PyAny>>,
        limit: Option<usize>,
    ) -> PyResult<Vec<PyCell>> {
        let selector = parse_reader_sheet_selector(py, sheet)?;
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let mut guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let reader = guard.as_mut().ok_or_else(closed_reader_err)?;
            let date1904 = reader.date1904();
            let mut cells_reader = match &selector {
                SheetSelector::Index(idx) => reader
                    .worksheet_cells_at(*idx)
                    .map_err(|e| ErrorDetails::from_rxls_error(&e))?,
                SheetSelector::Name(name) => reader
                    .worksheet_cells(name)
                    .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(name.clone()))?,
            };
            if limit == Some(0) {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            while let Some(stream_cell) = cells_reader
                .next_cell()
                .map_err(|e| ErrorDetails::from_rxls_error(&e))?
            {
                let row = stream_cell.row();
                let col = stream_cell.col();
                let display = stream_cell.format_display().into_owned();
                let owned = stream_cell.into_cell();
                out.push(PyCell::from_parts(row, col, &owned, display, date1904));
                if let Some(max) = limit {
                    if out.len() >= max {
                        break;
                    }
                }
            }
            Ok(out)
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        match guard.as_ref() {
            Some(reader) => Ok(format!(
                "WorkbookReader(sheets={})",
                reader.sheet_names().len()
            )),
            None => Ok("WorkbookReader(closed=True)".to_string()),
        }
    }
}
