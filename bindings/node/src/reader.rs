//! N-API wrapper for lazy `.xlsx`/`.xlsb` streaming (`rxls::WorkbookReader`).

use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

use napi::bindgen_prelude::*;
use napi_derive::napi;

use crate::error::ErrorDetails;
use crate::export::SheetSelector;
use crate::workbook::{cell_to_js_data, parse_selector, JsCellData, JsSheetSelector};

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

/// Sheet metadata summary returned by `WorkbookReader.sheetMetadata()`.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsSheetMetadata {
    /// Worksheet name.
    pub name: String,
    /// Sheet type (`"worksheet"`, `"chart"`, `"dialog"`, `"macro"`, or `"vba"`).
    pub sheet_type: String,
    /// Visibility (`"visible"`, `"hidden"`, or `"very_hidden"`).
    pub visible: String,
}

fn parse_limit(limit: Option<f64>) -> std::result::Result<Option<usize>, ErrorDetails> {
    let Some(val) = limit else {
        return Ok(None);
    };
    if !val.is_finite() || val < 0.0 || val.fract() != 0.0 || val > 9_007_199_254_740_991.0 {
        return Err(ErrorDetails::invalid_argument(
            "limit must be a non-negative safe integer",
            "options",
        ));
    }
    usize::try_from(val as u64)
        .map(Some)
        .map_err(|_| ErrorDetails::invalid_argument("limit exceeds platform size limit", "options"))
}

fn read_cells_impl(
    reader: &mut rxls::WorkbookReader<ReaderSource>,
    selector: &SheetSelector,
    limit: Option<usize>,
) -> std::result::Result<Vec<JsCellData>, ErrorDetails> {
    let date1904 = reader.date1904();
    let mut cells_reader = match selector {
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
        out.push(cell_to_js_data(row, col, &owned, display, date1904));
        if let Some(max) = limit {
            if out.len() >= max {
                break;
            }
        }
    }
    Ok(out)
}

fn closed_reader_err() -> ErrorDetails {
    ErrorDetails::invalid_argument("WorkbookReader is closed", "workbook")
}

/// Libuv task streaming cells from one worksheet.
pub struct ReadWorksheetCellsTask {
    inner: Arc<Mutex<Option<rxls::WorkbookReader<ReaderSource>>>>,
    selector: SheetSelector,
    limit: Option<usize>,
}

impl Task for ReadWorksheetCellsTask {
    type Output = Vec<JsCellData>;
    type JsValue = Vec<JsCellData>;

    fn compute(&mut self) -> Result<Self::Output> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let reader = guard
            .as_mut()
            .ok_or_else(|| closed_reader_err().into_napi_err())?;
        read_cells_impl(reader, &self.selector, self.limit).map_err(ErrorDetails::into_napi_err)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

/// Opaque native handle for a lazy workbook reader stored inside a JS `External`.
pub struct ReaderHandle {
    inner: Arc<Mutex<Option<rxls::WorkbookReader<ReaderSource>>>>,
}

impl ReaderHandle {
    pub(crate) fn new(reader: rxls::WorkbookReader<ReaderSource>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(reader))),
        }
    }
}

/// Deterministically close the reader and release its underlying file handle.
///
/// Idempotent on repeated calls. Subsequent reads fail closed with
/// `RxlsError(kind: "invalid_argument")`.
#[allow(unsafe_code)]
#[napi]
pub fn reader_close(handle: &External<ReaderHandle>) -> Result<()> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let dropped = guard.take();
    drop(guard);
    drop(dropped);
    Ok(())
}

/// Return all sheet names without inflating worksheets.
#[allow(unsafe_code)]
#[napi]
pub fn reader_sheet_names(handle: &External<ReaderHandle>) -> Result<Vec<String>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let reader = guard
        .as_ref()
        .ok_or_else(|| closed_reader_err().into_napi_err())?;
    Ok(reader
        .sheet_names()
        .into_iter()
        .map(str::to_string)
        .collect())
}

/// Return sheet metadata entries (`name`, `sheetType`, `visible`).
#[allow(unsafe_code)]
#[napi]
pub fn reader_sheet_metadata(handle: &External<ReaderHandle>) -> Result<Vec<JsSheetMetadata>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let reader = guard
        .as_ref()
        .ok_or_else(|| closed_reader_err().into_napi_err())?;
    Ok(reader
        .sheet_metadata()
        .iter()
        .map(|entry| JsSheetMetadata {
            name: entry.name.clone(),
            sheet_type: match entry.typ {
                rxls::SheetType::WorkSheet => "worksheet",
                rxls::SheetType::ChartSheet => "chart",
                rxls::SheetType::DialogSheet => "dialog",
                rxls::SheetType::MacroSheet => "macro",
                rxls::SheetType::Vba => "vba",
            }
            .to_string(),
            visible: match entry.visible {
                rxls::SheetVisible::Visible => "visible",
                rxls::SheetVisible::Hidden => "hidden",
                rxls::SheetVisible::VeryHidden => "very_hidden",
            }
            .to_string(),
        })
        .collect())
}

/// True when the workbook uses the 1904 date epoch.
#[allow(unsafe_code)]
#[napi]
pub fn reader_date1904(handle: &External<ReaderHandle>) -> Result<bool> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let reader = guard
        .as_ref()
        .ok_or_else(|| closed_reader_err().into_napi_err())?;
    Ok(reader.date1904())
}

/// Cumulative ZIP-inflated bytes consumed so far.
#[allow(unsafe_code)]
#[napi]
pub fn reader_inflated_bytes_used(handle: &External<ReaderHandle>) -> Result<f64> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let reader = guard
        .as_ref()
        .ok_or_else(|| closed_reader_err().into_napi_err())?;
    Ok(reader.inflated_bytes_used() as f64)
}

/// Remaining ZIP-inflated bytes before `maxInflatedBytes` is reached.
#[allow(unsafe_code)]
#[napi]
pub fn reader_remaining_inflated_bytes(handle: &External<ReaderHandle>) -> Result<f64> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let reader = guard
        .as_ref()
        .ok_or_else(|| closed_reader_err().into_napi_err())?;
    Ok(reader.remaining_inflated_bytes() as f64)
}

/// Stream worksheet cells asynchronously on the libuv threadpool.
#[allow(unsafe_code)]
#[napi]
pub fn reader_read_worksheet_cells_async(
    handle: &External<ReaderHandle>,
    selector: Option<JsSheetSelector>,
    limit: Option<f64>,
) -> Result<AsyncTask<ReadWorksheetCellsTask>> {
    let selector = parse_selector(selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
    let limit = parse_limit(limit).map_err(ErrorDetails::into_napi_err)?;
    Ok(AsyncTask::new(ReadWorksheetCellsTask {
        inner: Arc::clone(&handle.inner),
        selector,
        limit,
    }))
}

/// Stream worksheet cells synchronously.
#[allow(unsafe_code)]
#[napi]
pub fn reader_read_worksheet_cells_sync(
    handle: &External<ReaderHandle>,
    selector: Option<JsSheetSelector>,
    limit: Option<f64>,
) -> Result<Vec<JsCellData>> {
    let selector = parse_selector(selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
    let limit = parse_limit(limit).map_err(ErrorDetails::into_napi_err)?;
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let reader = guard
        .as_mut()
        .ok_or_else(|| closed_reader_err().into_napi_err())?;
    read_cells_impl(reader, &selector, limit).map_err(ErrorDetails::into_napi_err)
}
