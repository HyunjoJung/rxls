//! N-API wrapper for lossless package-preserving `.xlsx`/`.xlsm` editing (`rxls::Spreadsheet`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use napi::bindgen_prelude::*;
use napi_derive::napi;

use crate::error::{
    normalized_path, paths_refer_to_same_file, read_only_reason_code, ErrorDetails,
};
use crate::export::parse_a1_range;
use crate::format::parse_raw_color;
use crate::workbook::{
    js_input_to_cell, parse_col, parse_js_color, JsCellInput, JsDocProperties, WorkbookHandle,
};

const MAX_XLSX_ROW: u32 = 1_048_575;
const MAX_XLSX_COL: u16 = 16_383;

fn parse_range_input(
    a1: Option<&str>,
    coords: Option<&[u32]>,
) -> std::result::Result<(u32, u16, u32, u16), ErrorDetails> {
    match (a1, coords) {
        (Some(raw), None) => parse_a1_range(raw).ok_or_else(|| {
            ErrorDetails::invalid_argument(format!("invalid A1 range {raw:?}"), "edit")
        }),
        (None, Some(v)) if v.len() == 4 => {
            let r0 = v[0];
            let c0 = parse_col(v[1], "edit")?;
            let r1 = v[2];
            let c1 = parse_col(v[3], "edit")?;
            if r0 > MAX_XLSX_ROW || r1 > MAX_XLSX_ROW || c0 > MAX_XLSX_COL || c1 > MAX_XLSX_COL {
                return Err(ErrorDetails::invalid_argument(
                    "range coordinates exceed Excel grid bounds",
                    "edit",
                ));
            }
            if r0 > r1 || c0 > c1 {
                return Err(ErrorDetails::invalid_argument(
                    "range start must not exceed range end",
                    "edit",
                ));
            }
            Ok((r0, c0, r1, c1))
        }
        _ => Err(ErrorDetails::invalid_argument(
            "range must be an A1 range string or [firstRow, firstCol, lastRow, lastCol] tuple",
            "edit",
        )),
    }
}

/// Formula cached-value update record passed from JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsFormulaCachedUpdate {
    /// Target worksheet name.
    pub sheet: String,
    /// Zero-based row index.
    pub row: u32,
    /// Zero-based column index.
    pub col: u32,
    /// Cached scalar cell value.
    pub value: JsCellInput,
}

struct TransactionSnapshot {
    id: u64,
    spreadsheet: rxls::Spreadsheet,
    properties: rxls::DocProperties,
}

struct SpreadsheetInner {
    spreadsheet: rxls::Spreadsheet,
    properties: rxls::DocProperties,
    format: String,
    source_path: Option<PathBuf>,
    next_tx_id: u64,
    transaction_snapshot: Option<TransactionSnapshot>,
}

impl SpreadsheetInner {
    fn ensure_editable(&self) -> std::result::Result<(), ErrorDetails> {
        match self.spreadsheet.edit_capability() {
            rxls::EditCapability::ReadWrite => Ok(()),
            rxls::EditCapability::ReadOnly(reason) => Err(ErrorDetails::read_only(reason)),
        }
    }

    fn ensure_tx_access(&self, tx_id: Option<u64>) -> std::result::Result<(), ErrorDetails> {
        match (&self.transaction_snapshot, tx_id) {
            (None, None) => Ok(()),
            (Some(snap), Some(id)) if snap.id == id => Ok(()),
            (Some(_), None) => Err(ErrorDetails::invalid_argument(
                "cannot mutate Spreadsheet directly while a transaction is active; use the transaction handle",
                "edit",
            )),
            (_, Some(_)) => Err(ErrorDetails::invalid_argument(
                "transaction handle has expired or is no longer active",
                "edit",
            )),
        }
    }

    fn ensure_can_save(&self) -> std::result::Result<(), ErrorDetails> {
        if self.transaction_snapshot.is_some() {
            return Err(ErrorDetails::invalid_argument(
                "cannot save while a transaction is active; commit the transaction first",
                "edit",
            ));
        }
        if let rxls::EditCapability::ReadOnly(reason) = self.spreadsheet.edit_capability() {
            if matches!(
                reason,
                rxls::EditReadOnlyReason::LegacyBiff
                    | rxls::EditReadOnlyReason::BinaryPackage
                    | rxls::EditReadOnlyReason::OpenDocument
            ) {
                return Err(ErrorDetails::read_only(reason));
            }
        }
        Ok(())
    }
}

fn check_save_destination(
    dest: &Path,
    source_path: Option<&Path>,
    overwrite: bool,
) -> std::result::Result<(), ErrorDetails> {
    if let Some(src) = source_path {
        if paths_refer_to_same_file(dest, src) {
            return Err(ErrorDetails::overwrite_refused(format!(
                "refusing to overwrite the original input file {}; save to a different path",
                src.display()
            )));
        }
    }
    if !overwrite && dest.symlink_metadata().is_ok() {
        return Err(ErrorDetails::overwrite_refused(format!(
            "output path {} already exists; pass {{ overwrite: true }} to replace a non-source file",
            dest.display()
        )));
    }
    Ok(())
}

/// Opaque native handle for a package-preserving spreadsheet editor stored inside a JS `External`.
pub struct SpreadsheetHandle {
    inner: Arc<Mutex<SpreadsheetInner>>,
}

fn parse_opt_tx_id(raw: Option<f64>) -> std::result::Result<Option<u64>, ErrorDetails> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if !val.is_finite() || val < 1.0 || val.fract() != 0.0 || val > 9_007_199_254_740_991.0 {
        return Err(ErrorDetails::invalid_argument(
            "invalid transaction token",
            "edit",
        ));
    }
    Ok(Some(val as u64))
}

impl SpreadsheetHandle {
    pub(crate) fn from_parts(
        spreadsheet: rxls::Spreadsheet,
        format: impl Into<String>,
        source_path: Option<PathBuf>,
    ) -> Self {
        let properties = spreadsheet.workbook().properties.clone();
        Self {
            inner: Arc::new(Mutex::new(SpreadsheetInner {
                spreadsheet,
                properties,
                format: format.into(),
                source_path,
                next_tx_id: 0,
                transaction_snapshot: None,
            })),
        }
    }

    fn run_edit<T, F>(&self, tx_id: Option<f64>, op: F) -> Result<T>
    where
        F: FnOnce(&mut rxls::Spreadsheet) -> std::result::Result<T, ErrorDetails>,
    {
        let parsed_tx = parse_opt_tx_id(tx_id).map_err(ErrorDetails::into_napi_err)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        guard
            .ensure_tx_access(parsed_tx)
            .map_err(ErrorDetails::into_napi_err)?;
        guard
            .ensure_editable()
            .map_err(ErrorDetails::into_napi_err)?;
        op(&mut guard.spreadsheet).map_err(ErrorDetails::into_napi_err)
    }
}

/// Libuv task committing an active transaction after verifying serialization.
pub struct SpreadsheetCommitTask {
    inner: Arc<Mutex<SpreadsheetInner>>,
    tx_id: u64,
}

impl Task for SpreadsheetCommitTask {
    type Output = ();
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        match &guard.transaction_snapshot {
            Some(snap) if snap.id == self.tx_id => {}
            _ => {
                return Err(ErrorDetails::invalid_argument(
                    "transaction is no longer active or has already been settled",
                    "edit",
                )
                .into_napi_err());
            }
        }
        let snapshot = guard.transaction_snapshot.take();
        if let Err(err) = guard.spreadsheet.save() {
            if let Some(prev) = snapshot {
                guard.spreadsheet = prev.spreadsheet;
                guard.properties = prev.properties;
            }
            return Err(ErrorDetails::from_rxls_error(&err).into_napi_err());
        }
        Ok(())
    }

    fn resolve(&mut self, _env: Env, _output: Self::Output) -> Result<Self::JsValue> {
        Ok(())
    }
}

/// Libuv task serializing an edited `.xlsx`/`.xlsm` package to bytes.
pub struct SpreadsheetSaveTask {
    inner: Arc<Mutex<SpreadsheetInner>>,
}

impl Task for SpreadsheetSaveTask {
    type Output = Vec<u8>;
    type JsValue = Buffer;

    fn compute(&mut self) -> Result<Self::Output> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        guard
            .ensure_can_save()
            .map_err(ErrorDetails::into_napi_err)?;
        guard
            .spreadsheet
            .save()
            .map_err(|e| ErrorDetails::from_rxls_error(&e).into_napi_err())
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(Buffer::from(output))
    }
}

/// Libuv task atomically saving an edited `.xlsx`/`.xlsm` package to a file path.
pub struct SpreadsheetSaveToTask {
    inner: Arc<Mutex<SpreadsheetInner>>,
    dest: PathBuf,
    overwrite: bool,
}

impl Task for SpreadsheetSaveToTask {
    type Output = ();
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        guard
            .ensure_can_save()
            .map_err(ErrorDetails::into_napi_err)?;
        check_save_destination(&self.dest, guard.source_path.as_deref(), self.overwrite)
            .map_err(ErrorDetails::into_napi_err)?;
        guard
            .spreadsheet
            .save_to_path(&self.dest)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).into_napi_err())
    }

    fn resolve(&mut self, _env: Env, _output: Self::Output) -> Result<Self::JsValue> {
        Ok(())
    }
}

/// True when the underlying workbook uses the 1904 date epoch.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_date1904(handle: &External<SpreadsheetHandle>) -> Result<bool> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard.spreadsheet.workbook().date1904)
}

/// Detected source format (`"xls"`, `"xlsx"`, `"xlsm"`, `"xlsb"`, or `"ods"`).
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_format(handle: &External<SpreadsheetHandle>) -> Result<String> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard.format.clone())
}

/// True when this spreadsheet supports lossless package-preserving edits.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_can_edit(handle: &External<SpreadsheetHandle>) -> Result<bool> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(matches!(
        guard.spreadsheet.edit_capability(),
        rxls::EditCapability::ReadWrite
    ))
}

/// Read-only reason code, or `None` when editable.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_read_only_reason(
    handle: &External<SpreadsheetHandle>,
) -> Result<Option<String>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(match guard.spreadsheet.edit_capability() {
        rxls::EditCapability::ReadWrite => None,
        rxls::EditCapability::ReadOnly(reason) => Some(read_only_reason_code(reason).to_string()),
    })
}

/// Return `"read_write"` or `"read_only:<reason>"`.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_edit_capability(handle: &External<SpreadsheetHandle>) -> Result<String> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(match guard.spreadsheet.edit_capability() {
        rxls::EditCapability::ReadWrite => "read_write".to_string(),
        rxls::EditCapability::ReadOnly(reason) => {
            format!("read_only:{}", read_only_reason_code(reason))
        }
    })
}

/// Package parts edited since open, in deterministic order.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_edited_parts(handle: &External<SpreadsheetHandle>) -> Result<Vec<String>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard.spreadsheet.edited_parts().to_vec())
}

/// Return a read-only `WorkbookHandle` snapshot captured when this `Spreadsheet` was opened.
///
/// Edits made via `setCell` and other mutation methods are staged in the
/// retained OOXML package and are not applied in-place to this pre-edit
/// snapshot; call `save()` and reopen to inspect edited values.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_workbook(
    handle: &External<SpreadsheetHandle>,
) -> Result<External<WorkbookHandle>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(External::new(WorkbookHandle::from_parts(
        guard.spreadsheet.workbook().clone(),
        guard.format.clone(),
        None,
    )))
}

/// Set a single cell's scalar value.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_cell(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
    value: JsCellInput,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    if value.kind == "empty" {
        return Err(ErrorDetails::invalid_argument(
            "setCell does not accept null/undefined; use clearCell to clear a cell value",
            "edit",
        )
        .with_sheet(sheet_name)
        .with_coord(row, col)
        .into_napi_err());
    }
    let cell = js_input_to_cell(&value, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.set_cell_value(&sheet_name, row, col, cell).map_err(|e| {
            ErrorDetails::from_rxls_error(&e)
                .with_sheet(sheet_name)
                .with_coord(row, col)
        })
    })
}

/// Replace a rectangular range of cells starting at `(start_row, start_col)`.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_cell_range(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    start_row: u32,
    start_col: u32,
    values: Vec<Vec<JsCellInput>>,
    tx_id: Option<f64>,
) -> Result<()> {
    let start_col = parse_col(start_col, "edit").map_err(ErrorDetails::into_napi_err)?;
    let mut grid: Vec<Vec<Option<rxls::Cell>>> = Vec::with_capacity(values.len());
    for row_vals in values {
        let mut row_vec = Vec::with_capacity(row_vals.len());
        for item in row_vals {
            if item.kind == "empty" {
                row_vec.push(None);
            } else {
                row_vec.push(Some(
                    js_input_to_cell(&item, "edit").map_err(ErrorDetails::into_napi_err)?,
                ));
            }
        }
        grid.push(row_vec);
    }
    handle.run_edit(tx_id, move |sp| {
        sp.set_cell_range_values(&sheet_name, start_row, start_col, &grid)
            .map_err(|e| {
                ErrorDetails::from_rxls_error(&e)
                    .with_sheet(sheet_name)
                    .with_coord(start_row, start_col)
            })
    })
}

/// Set a formula expression and optional cached scalar value on one cell.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn spreadsheet_set_formula(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
    formula: String,
    cached: Option<JsCellInput>,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    let cached_cell = match &cached {
        Some(val) if val.kind != "empty" => {
            js_input_to_cell(val, "edit").map_err(ErrorDetails::into_napi_err)?
        }
        _ => rxls::Cell::Text(String::new()),
    };
    handle.run_edit(tx_id, move |sp| {
        sp.set_cell_formula(&sheet_name, row, col, &formula, cached_cell)
            .map_err(|e| {
                ErrorDetails::from_rxls_error(&e)
                    .with_sheet(sheet_name)
                    .with_coord(row, col)
            })
    })
}

/// Refresh cached scalar values of existing formula cells atomically.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_formula_cached_values(
    handle: &External<SpreadsheetHandle>,
    updates: Vec<JsFormulaCachedUpdate>,
    tx_id: Option<f64>,
) -> Result<()> {
    let mut owned: Vec<(String, u32, u16, rxls::Cell)> = Vec::with_capacity(updates.len());
    for u in updates {
        let col = parse_col(u.col, "edit").map_err(ErrorDetails::into_napi_err)?;
        let cell = js_input_to_cell(&u.value, "edit").map_err(ErrorDetails::into_napi_err)?;
        owned.push((u.sheet, u.row, col, cell));
    }
    handle.run_edit(tx_id, move |sp| {
        let refs: Vec<(&str, u32, u16, rxls::Cell)> = owned
            .iter()
            .map(|(s, r, c, v)| (s.as_str(), *r, *c, v.clone()))
            .collect();
        sp.set_formula_cached_values(&refs)
            .map_err(|e| ErrorDetails::from_rxls_error(&e))
    })
}

/// Clear one cell's value or formula while preserving its style metadata.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_clear_cell(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.clear_cell_value(&sheet_name, row, col).map_err(|e| {
            ErrorDetails::from_rxls_error(&e)
                .with_sheet(sheet_name)
                .with_coord(row, col)
        })
    })
}

/// Clear an inclusive rectangular range of cells.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn spreadsheet_clear_range(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    start_row: u32,
    start_col: u32,
    end_row: u32,
    end_col: u32,
    tx_id: Option<f64>,
) -> Result<()> {
    let c0 = parse_col(start_col, "edit").map_err(ErrorDetails::into_napi_err)?;
    let c1 = parse_col(end_col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.clear_range(&sheet_name, start_row, c0, end_row, c1)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Append a row of scalar values and return its 0-based row index.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_append_row(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    values: Vec<JsCellInput>,
    tx_id: Option<f64>,
) -> Result<u32> {
    let mut cells = Vec::with_capacity(values.len());
    for v in values {
        cells.push(js_input_to_cell(&v, "edit").map_err(ErrorDetails::into_napi_err)?);
    }
    handle.run_edit(tx_id, move |sp| {
        sp.append_row(&sheet_name, cells)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Merge an inclusive rectangular range atomically.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn spreadsheet_merge_cells(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    first_row: u32,
    first_col: u32,
    last_row: u32,
    last_col: u32,
    tx_id: Option<f64>,
) -> Result<()> {
    let c0 = parse_col(first_col, "edit").map_err(ErrorDetails::into_napi_err)?;
    let c1 = parse_col(last_col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.merge_cells(&sheet_name, first_row, c0, last_row, c1)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Remove an exact merged-cell range atomically.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn spreadsheet_unmerge_cells(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    first_row: u32,
    first_col: u32,
    last_row: u32,
    last_col: u32,
    tx_id: Option<f64>,
) -> Result<()> {
    let c0 = parse_col(first_col, "edit").map_err(ErrorDetails::into_napi_err)?;
    let c1 = parse_col(last_col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.unmerge_cells(&sheet_name, first_row, c0, last_row, c1)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Set a row's explicit height in points.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_row_height(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    points: f64,
    tx_id: Option<f64>,
) -> Result<()> {
    let points_f32 = if points == 0.0 { 0.0 } else { points as f32 };
    if !points.is_finite() || points < 0.0 || !points_f32.is_finite() {
        return Err(ErrorDetails::invalid_argument(
            "row height must be finite within f32 range and >= 0",
            "edit",
        )
        .into_napi_err());
    }
    handle.run_edit(tx_id, move |sp| {
        sp.set_row_height(&sheet_name, row, points_f32)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Hide or unhide a row.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_row_hidden(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    hidden: bool,
    tx_id: Option<f64>,
) -> Result<()> {
    handle.run_edit(tx_id, move |sp| {
        sp.set_row_hidden(&sheet_name, row, hidden)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Set a column's explicit width in character units.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_column_width(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    col: u32,
    width: f64,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    let width_f32 = if width == 0.0 { 0.0 } else { width as f32 };
    if !width.is_finite() || width < 0.0 || !width_f32.is_finite() {
        return Err(ErrorDetails::invalid_argument(
            "column width must be finite within f32 range and >= 0",
            "edit",
        )
        .into_napi_err());
    }
    handle.run_edit(tx_id, move |sp| {
        sp.set_column_width(&sheet_name, col, width_f32)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Hide or unhide a column.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_column_hidden(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    col: u32,
    hidden: bool,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.set_column_hidden(&sheet_name, col, hidden)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Freeze panes above `row` and left of `col`.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_freeze_panes(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.set_freeze_panes(&sheet_name, row, col)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Clear frozen panes on a worksheet.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_clear_freeze_panes(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    tx_id: Option<f64>,
) -> Result<()> {
    handle.run_edit(tx_id, move |sp| {
        sp.clear_freeze_panes(&sheet_name)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Rename a worksheet atomically.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_rename_sheet(
    handle: &External<SpreadsheetHandle>,
    old_name: String,
    new_name: String,
    tx_id: Option<f64>,
) -> Result<()> {
    handle.run_edit(tx_id, move |sp| {
        sp.rename_sheet(&old_name, &new_name)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(old_name))
    })
}

/// Append a new empty worksheet.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_add_sheet(
    handle: &External<SpreadsheetHandle>,
    name: String,
    tx_id: Option<f64>,
) -> Result<()> {
    handle.run_edit(tx_id, move |sp| {
        sp.add_sheet(&name)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(name))
    })
}

/// Delete a worksheet.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_delete_sheet(
    handle: &External<SpreadsheetHandle>,
    name: String,
    tx_id: Option<f64>,
) -> Result<()> {
    handle.run_edit(tx_id, move |sp| {
        sp.delete_sheet(&name)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(name))
    })
}

/// Set worksheet visibility (`"visible"`, `"hidden"`, `"very_hidden"`).
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_sheet_visibility(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    visible: String,
    tx_id: Option<f64>,
) -> Result<()> {
    let vis = match visible.as_str() {
        "visible" => rxls::SheetVisible::Visible,
        "hidden" => rxls::SheetVisible::Hidden,
        "very_hidden" => rxls::SheetVisible::VeryHidden,
        other => {
            return Err(ErrorDetails::invalid_argument(
                format!(
                    "unsupported visibility {other:?}; expected 'visible', 'hidden', or 'very_hidden'"
                ),
                "edit",
            )
            .into_napi_err());
        }
    };
    handle.run_edit(tx_id, move |sp| {
        sp.set_sheet_visibility(&sheet_name, vis)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Set the active worksheet by name.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_active_sheet(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    tx_id: Option<f64>,
) -> Result<()> {
    handle.run_edit(tx_id, move |sp| {
        sp.set_active_sheet(&sheet_name)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Set or replace a workbook-global defined name.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_defined_name(
    handle: &External<SpreadsheetHandle>,
    name: String,
    refers_to: String,
    tx_id: Option<f64>,
) -> Result<()> {
    handle.run_edit(tx_id, move |sp| {
        sp.set_defined_name(&name, &refers_to)
            .map_err(|e| ErrorDetails::from_rxls_error(&e))
    })
}

/// Create or replace a legacy cell comment (Excel note) atomically.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn spreadsheet_set_comment(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
    text: String,
    author: Option<String>,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.set_comment(&sheet_name, row, col, &text, author.as_deref())
            .map_err(|e| {
                ErrorDetails::from_rxls_error(&e)
                    .with_sheet(sheet_name)
                    .with_coord(row, col)
            })
    })
}

/// Delete a legacy cell comment (Excel note) atomically.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_delete_comment(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.delete_comment(&sheet_name, row, col).map_err(|e| {
            ErrorDetails::from_rxls_error(&e)
                .with_sheet(sheet_name)
                .with_coord(row, col)
        })
    })
}

/// Create or replace an external hyperlink on a cell atomically.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn spreadsheet_set_external_hyperlink(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
    target: String,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.set_external_hyperlink(&sheet_name, row, col, &target)
            .map_err(|e| {
                ErrorDetails::from_rxls_error(&e)
                    .with_sheet(sheet_name)
                    .with_coord(row, col)
            })
    })
}

/// Create or replace an internal workbook hyperlink on a cell atomically.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn spreadsheet_set_internal_hyperlink(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
    location: String,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.set_internal_hyperlink(&sheet_name, row, col, &location)
            .map_err(|e| {
                ErrorDetails::from_rxls_error(&e)
                    .with_sheet(sheet_name)
                    .with_coord(row, col)
            })
    })
}

/// Delete an external or internal hyperlink from a cell atomically.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_delete_hyperlink(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
    tx_id: Option<f64>,
) -> Result<()> {
    let col = parse_col(col, "edit").map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.delete_hyperlink(&sheet_name, row, col).map_err(|e| {
            ErrorDetails::from_rxls_error(&e)
                .with_sheet(sheet_name)
                .with_coord(row, col)
        })
    })
}

/// Set the worksheet tab color atomically.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_sheet_tab_color(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    color_hex: Option<String>,
    color_rgb: Option<Vec<u32>>,
    tx_id: Option<f64>,
) -> Result<()> {
    let raw_color = parse_js_color(color_hex.as_deref(), color_rgb.as_deref(), "tabColor")
        .map_err(ErrorDetails::into_napi_err)?
        .ok_or_else(|| {
            ErrorDetails::invalid_argument(
                "color must be a hex string '#RRGGBB' or [r, g, b] tuple",
                "edit",
            )
            .into_napi_err()
        })?;
    let parsed = parse_raw_color(&raw_color).map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.set_sheet_tab_color(&sheet_name, parsed)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Set or clear a worksheet print area atomically.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_print_area(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    clear: bool,
    a1_range: Option<String>,
    coords: Option<Vec<u32>>,
    tx_id: Option<f64>,
) -> Result<()> {
    let area = if clear {
        None
    } else {
        Some(
            parse_range_input(a1_range.as_deref(), coords.as_deref())
                .map_err(ErrorDetails::into_napi_err)?,
        )
    };
    handle.run_edit(tx_id, move |sp| {
        sp.set_print_area(&sheet_name, area)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Resize or move an existing worksheet table atomically.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn spreadsheet_set_table_range(
    handle: &External<SpreadsheetHandle>,
    sheet_name: String,
    table_name: String,
    a1_range: Option<String>,
    coords: Option<Vec<u32>>,
    tx_id: Option<f64>,
) -> Result<()> {
    let range = parse_range_input(a1_range.as_deref(), coords.as_deref())
        .map_err(ErrorDetails::into_napi_err)?;
    handle.run_edit(tx_id, move |sp| {
        sp.set_table_range(&sheet_name, &table_name, range)
            .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
    })
}

/// Update workbook document properties with partial-patch semantics
/// (omitted/`undefined` fields preserve their existing values).
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_set_document_properties(
    handle: &External<SpreadsheetHandle>,
    patch: JsDocProperties,
    tx_id: Option<f64>,
) -> Result<()> {
    let parsed_tx = parse_opt_tx_id(tx_id).map_err(ErrorDetails::into_napi_err)?;
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    guard
        .ensure_tx_access(parsed_tx)
        .map_err(ErrorDetails::into_napi_err)?;
    guard
        .ensure_editable()
        .map_err(ErrorDetails::into_napi_err)?;
    let mut merged = guard.properties.clone();
    if patch.title.is_some() {
        merged.title = patch.title;
    }
    if patch.subject.is_some() {
        merged.subject = patch.subject;
    }
    if patch.creator.is_some() {
        merged.creator = patch.creator;
    }
    if patch.keywords.is_some() {
        merged.keywords = patch.keywords;
    }
    if patch.description.is_some() {
        merged.description = patch.description;
    }
    if patch.last_modified_by.is_some() {
        merged.last_modified_by = patch.last_modified_by;
    }
    if patch.company.is_some() {
        merged.company = patch.company;
    }
    if patch.created.is_some() {
        merged.created = patch.created;
    }
    guard
        .spreadsheet
        .set_document_properties(merged.clone())
        .map_err(|e| ErrorDetails::from_rxls_error(&e).into_napi_err())?;
    guard.properties = merged;
    Ok(())
}

/// Begin an atomic transaction, returning a unique transaction token.
///
/// Rejects read-only spreadsheets and nested/re-entrant transactions.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_begin_transaction(handle: &External<SpreadsheetHandle>) -> Result<f64> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    guard
        .ensure_editable()
        .map_err(ErrorDetails::into_napi_err)?;
    if guard.transaction_snapshot.is_some() {
        return Err(ErrorDetails::invalid_argument(
            "nested or concurrent transactions are not supported on the same Spreadsheet",
            "edit",
        )
        .into_napi_err());
    }
    guard.next_tx_id = guard.next_tx_id.saturating_add(1);
    let id = guard.next_tx_id;
    let snapshot = TransactionSnapshot {
        id,
        spreadsheet: guard.spreadsheet.clone(),
        properties: guard.properties.clone(),
    };
    guard.transaction_snapshot = Some(snapshot);
    Ok(id as f64)
}

/// Commit an active transaction asynchronously after validating package serialization.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_commit_transaction_async(
    handle: &External<SpreadsheetHandle>,
    tx_id: f64,
) -> Result<AsyncTask<SpreadsheetCommitTask>> {
    if !tx_id.is_finite() || tx_id < 1.0 || tx_id.fract() != 0.0 {
        return Err(
            ErrorDetails::invalid_argument("invalid transaction token", "edit").into_napi_err(),
        );
    }
    Ok(AsyncTask::new(SpreadsheetCommitTask {
        inner: Arc::clone(&handle.inner),
        tx_id: tx_id as u64,
    }))
}

/// Commit an active transaction synchronously after validating package serialization.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_commit_transaction_sync(
    handle: &External<SpreadsheetHandle>,
    tx_id: f64,
) -> Result<()> {
    if !tx_id.is_finite() || tx_id < 1.0 || tx_id.fract() != 0.0 {
        return Err(
            ErrorDetails::invalid_argument("invalid transaction token", "edit").into_napi_err(),
        );
    }
    let id = tx_id as u64;
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    match &guard.transaction_snapshot {
        Some(snap) if snap.id == id => {}
        _ => {
            return Err(ErrorDetails::invalid_argument(
                "transaction is no longer active or has already been settled",
                "edit",
            )
            .into_napi_err());
        }
    }
    let snapshot = guard.transaction_snapshot.take();
    if let Err(err) = guard.spreadsheet.save() {
        if let Some(prev) = snapshot {
            guard.spreadsheet = prev.spreadsheet;
            guard.properties = prev.properties;
        }
        return Err(ErrorDetails::from_rxls_error(&err).into_napi_err());
    }
    Ok(())
}

/// Roll back an active transaction to its pre-transaction snapshot.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_rollback_transaction(
    handle: &External<SpreadsheetHandle>,
    tx_id: f64,
) -> Result<()> {
    if !tx_id.is_finite() || tx_id < 1.0 || tx_id.fract() != 0.0 {
        return Ok(());
    }
    let id = tx_id as u64;
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    if guard
        .transaction_snapshot
        .as_ref()
        .is_some_and(|snap| snap.id == id)
    {
        if let Some(prev) = guard.transaction_snapshot.take() {
            guard.spreadsheet = prev.spreadsheet;
            guard.properties = prev.properties;
        }
    }
    Ok(())
}

/// Serialize the retained OOXML package to a Buffer asynchronously on libuv.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_save_async(
    handle: &External<SpreadsheetHandle>,
) -> AsyncTask<SpreadsheetSaveTask> {
    AsyncTask::new(SpreadsheetSaveTask {
        inner: Arc::clone(&handle.inner),
    })
}

/// Serialize the retained OOXML package to a Buffer synchronously.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_save_sync(handle: &External<SpreadsheetHandle>) -> Result<Buffer> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    guard
        .ensure_can_save()
        .map_err(ErrorDetails::into_napi_err)?;
    let bytes = guard
        .spreadsheet
        .save()
        .map_err(|e| ErrorDetails::from_rxls_error(&e).into_napi_err())?;
    Ok(Buffer::from(bytes))
}

/// Atomically persist the retained OOXML package to `path` asynchronously on libuv.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_save_to_async(
    handle: &External<SpreadsheetHandle>,
    path: String,
    overwrite: bool,
) -> AsyncTask<SpreadsheetSaveToTask> {
    AsyncTask::new(SpreadsheetSaveToTask {
        inner: Arc::clone(&handle.inner),
        dest: normalized_path(Path::new(&path)),
        overwrite,
    })
}

/// Atomically persist the retained OOXML package to `path` synchronously.
#[allow(unsafe_code)]
#[napi]
pub fn spreadsheet_save_to_sync(
    handle: &External<SpreadsheetHandle>,
    path: String,
    overwrite: bool,
) -> Result<()> {
    let dest = PathBuf::from(path);
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    guard
        .ensure_can_save()
        .map_err(ErrorDetails::into_napi_err)?;
    check_save_destination(&dest, guard.source_path.as_deref(), overwrite)
        .map_err(ErrorDetails::into_napi_err)?;
    guard
        .spreadsheet
        .save_to_path(&dest)
        .map_err(|e| ErrorDetails::from_rxls_error(&e).into_napi_err())
}
