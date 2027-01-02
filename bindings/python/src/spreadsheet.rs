//! Python wrapper for lossless package-preserving `.xlsx`/`.xlsm` editing (`rxls::Spreadsheet`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyByteArray, PyBytes, PyInt, PyMemoryView, PySequence};

use crate::error::{
    extract_path, paths_refer_to_same_file, py_scalar_to_cell, py_value_to_cell,
    read_only_reason_code, ErrorDetails,
};
use crate::export::parse_a1_range;
use crate::format::parse_py_color;
use crate::workbook::PyWorkbook;

const MAX_XLSX_ROW: u32 = 1_048_575;
const MAX_XLSX_COL: u16 = 16_383;

fn parse_range_arg(obj: &Bound<'_, PyAny>) -> PyResult<(u32, u16, u32, u16)> {
    let py = obj.py();
    if let Ok(raw) = obj.extract::<String>() {
        return parse_a1_range(&raw).ok_or_else(|| {
            ErrorDetails::invalid_argument(format!("invalid A1 range {raw:?}"), "edit")
                .into_py_err(py)
        });
    }
    if obj.is_instance_of::<PyBytes>()
        || obj.is_instance_of::<PyByteArray>()
        || obj.is_instance_of::<PyMemoryView>()
    {
        return Err(ErrorDetails::invalid_argument(
            "range must be an A1 range string or a (first_row, first_col, last_row, last_col) 4-tuple, not bytes",
            "edit",
        )
        .into_py_err(py));
    }
    if let Ok(seq) = obj.cast::<PySequence>() {
        if seq.len()? == 4 {
            let extract_row = |idx: usize, label: &str| -> PyResult<u32> {
                let item = seq.get_item(idx)?;
                if item.is_instance_of::<PyBool>() || !item.is_instance_of::<PyInt>() {
                    return Err(PyTypeError::new_err(format!("{label} must be an int")));
                }
                let v: i64 = item.extract().map_err(|_| {
                    ErrorDetails::invalid_argument(
                        format!("{label} must be between 0 and {MAX_XLSX_ROW}"),
                        "edit",
                    )
                    .into_py_err(py)
                })?;
                if v < 0 || v > i64::from(MAX_XLSX_ROW) {
                    return Err(ErrorDetails::invalid_argument(
                        format!("{label} must be between 0 and {MAX_XLSX_ROW}"),
                        "edit",
                    )
                    .into_py_err(py));
                }
                Ok(v as u32)
            };
            let extract_col = |idx: usize, label: &str| -> PyResult<u16> {
                let item = seq.get_item(idx)?;
                if item.is_instance_of::<PyBool>() || !item.is_instance_of::<PyInt>() {
                    return Err(PyTypeError::new_err(format!("{label} must be an int")));
                }
                let v: i64 = item.extract().map_err(|_| {
                    ErrorDetails::invalid_argument(
                        format!("{label} must be between 0 and {MAX_XLSX_COL}"),
                        "edit",
                    )
                    .into_py_err(py)
                })?;
                if v < 0 || v > i64::from(MAX_XLSX_COL) {
                    return Err(ErrorDetails::invalid_argument(
                        format!("{label} must be between 0 and {MAX_XLSX_COL}"),
                        "edit",
                    )
                    .into_py_err(py));
                }
                Ok(v as u16)
            };
            let r0 = extract_row(0, "first_row")?;
            let c0 = extract_col(1, "first_col")?;
            let r1 = extract_row(2, "last_row")?;
            let c1 = extract_col(3, "last_col")?;
            if r0 > r1 || c0 > c1 {
                return Err(ErrorDetails::invalid_argument(
                    "range start must not exceed range end",
                    "edit",
                )
                .into_py_err(py));
            }
            return Ok((r0, c0, r1, c1));
        }
    }
    Err(ErrorDetails::invalid_argument(
        "range must be an A1 range string or a (first_row, first_col, last_row, last_col) 4-tuple",
        "edit",
    )
    .into_py_err(py))
}

struct TransactionSnapshot {
    spreadsheet: rxls::Spreadsheet,
    properties: rxls::DocProperties,
}

struct SpreadsheetInner {
    spreadsheet: rxls::Spreadsheet,
    properties: rxls::DocProperties,
    format: String,
    source_path: Option<PathBuf>,
    transaction_snapshot: Option<TransactionSnapshot>,
}

impl SpreadsheetInner {
    fn ensure_editable(&self) -> Result<(), ErrorDetails> {
        match self.spreadsheet.edit_capability() {
            rxls::EditCapability::ReadWrite => Ok(()),
            rxls::EditCapability::ReadOnly(reason) => Err(ErrorDetails::read_only(reason)),
        }
    }
}

fn check_save_destination(
    dest: &Path,
    source_path: Option<&Path>,
    overwrite: bool,
) -> Result<(), ErrorDetails> {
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
            "output path {} already exists; pass overwrite=True to replace a non-source file",
            dest.display()
        )));
    }
    Ok(())
}

/// Package-preserving editor for `.xlsx` and `.xlsm` workbooks.
///
/// Legacy `.xls`, binary `.xlsb`, and `.ods` files open read-only and reject
/// every mutation and save attempt with a typed `RxlsError(kind="read_only")`.
#[pyclass(name = "Spreadsheet", module = "rxls")]
pub(crate) struct PySpreadsheet {
    inner: Arc<Mutex<SpreadsheetInner>>,
}

impl PySpreadsheet {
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
                transaction_snapshot: None,
            })),
        }
    }

    fn run_edit<T, F>(&self, py: Python<'_>, op: F) -> PyResult<T>
    where
        T: Send,
        F: FnOnce(&mut rxls::Spreadsheet) -> Result<T, ErrorDetails> + Send,
    {
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let mut guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            guard.ensure_editable()?;
            op(&mut guard.spreadsheet)
        })
        .map_err(|e| e.into_py_err(py))
    }
}

#[pymethods]
impl PySpreadsheet {
    /// Detected source format (`"xls"`, `"xlsx"`, `"xlsm"`, `"xlsb"`, or `"ods"`).
    #[getter]
    fn format(&self, py: Python<'_>) -> PyResult<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(guard.format.clone())
    }

    /// `True` when this spreadsheet supports lossless package-preserving edits.
    #[getter]
    fn can_edit(&self, py: Python<'_>) -> PyResult<bool> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(matches!(
            guard.spreadsheet.edit_capability(),
            rxls::EditCapability::ReadWrite
        ))
    }

    /// Read-only reason code (`"legacy_biff"`, `"binary_package"`, `"open_document"`,
    /// `"package_metadata_loss"`), or `None` when editable.
    #[getter]
    fn read_only_reason(&self, py: Python<'_>) -> PyResult<Option<&'static str>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(match guard.spreadsheet.edit_capability() {
            rxls::EditCapability::ReadWrite => None,
            rxls::EditCapability::ReadOnly(reason) => Some(read_only_reason_code(reason)),
        })
    }

    /// Return the capability status (`"read_write"` or `"read_only:<reason>"`).
    fn edit_capability(&self, py: Python<'_>) -> PyResult<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(match guard.spreadsheet.edit_capability() {
            rxls::EditCapability::ReadWrite => "read_write".to_string(),
            rxls::EditCapability::ReadOnly(reason) => {
                format!("read_only:{}", read_only_reason_code(reason))
            }
        })
    }

    /// Package parts edited since open, in deterministic part-name order.
    fn edited_parts(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(guard.spreadsheet.edited_parts().to_vec())
    }

    /// Return a read-only `Workbook` snapshot captured when this `Spreadsheet` was opened.
    ///
    /// Mutations made via `set_cell` and other edit methods are staged in the
    /// retained OOXML package and are not applied in-place to this pre-edit
    /// snapshot; call `save()` and reopen to inspect edited values.
    fn workbook(&self, py: Python<'_>) -> PyResult<PyWorkbook> {
        let inner = Arc::clone(&self.inner);
        let (wb, fmt) = py
            .detach(move || {
                let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
                Ok((guard.spreadsheet.workbook().clone(), guard.format.clone()))
            })
            .map_err(|e: ErrorDetails| e.into_py_err(py))?;
        Ok(PyWorkbook::from_parts(wb, fmt, None))
    }

    /// Set a single cell's value (`str`, `int`, `float`, `bool`, `datetime.datetime`, or `datetime.date`).
    fn set_cell(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
        value: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        if value.is_none() {
            return Err(ErrorDetails::invalid_argument(
                "set_cell does not accept None; use clear_cell to clear a cell value",
                "edit",
            )
            .with_sheet(sheet_name)
            .with_coord(row, col)
            .into_py_err(py));
        }
        let date1904 = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
            guard.spreadsheet.workbook().date1904
        };
        let cell = py_value_to_cell(value, date1904)?;
        self.run_edit(py, move |sp| {
            sp.set_cell_value(&sheet_name, row, col, cell).map_err(|e| {
                ErrorDetails::from_rxls_error(&e)
                    .with_sheet(sheet_name)
                    .with_coord(row, col)
            })
        })
    }

    /// Set a single cell to an Excel date serial value.
    fn set_cell_date(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
        serial: f64,
    ) -> PyResult<()> {
        if !serial.is_finite() {
            return Err(
                ErrorDetails::invalid_argument("date serial must be finite", "edit")
                    .with_sheet(sheet_name)
                    .with_coord(row, col)
                    .into_py_err(py),
            );
        }
        self.run_edit(py, move |sp| {
            sp.set_cell_value(&sheet_name, row, col, rxls::Cell::Date(serial))
                .map_err(|e| {
                    ErrorDetails::from_rxls_error(&e)
                        .with_sheet(sheet_name)
                        .with_coord(row, col)
                })
        })
    }

    /// Set a single cell to an Excel error literal (e.g. `"#N/A"`).
    fn set_cell_error(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
        error: String,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.set_cell_value(&sheet_name, row, col, rxls::Cell::Error(error))
                .map_err(|e| {
                    ErrorDetails::from_rxls_error(&e)
                        .with_sheet(sheet_name)
                        .with_coord(row, col)
                })
        })
    }

    /// Replace a rectangular range of cells starting at `(start_row, start_col)`.
    ///
    /// Each cell entry may be `str | int | float | bool | None` (`None` clears the cell value).
    fn set_cell_range(
        &self,
        py: Python<'_>,
        sheet_name: String,
        start_row: u32,
        start_col: u16,
        values: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let date1904 = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
            guard.spreadsheet.workbook().date1904
        };
        let rows_seq = values.cast::<PySequence>()?;
        let row_count = rows_seq.len()?;
        let mut grid: Vec<Vec<Option<rxls::Cell>>> = Vec::with_capacity(row_count);
        for r in 0..row_count {
            let row_obj = rows_seq.get_item(r)?;
            let row_seq = row_obj.cast::<PySequence>()?;
            let col_count = row_seq.len()?;
            let mut row_vec = Vec::with_capacity(col_count);
            for c in 0..col_count {
                let item = row_seq.get_item(c)?;
                if item.is_none() {
                    row_vec.push(None);
                } else {
                    row_vec.push(Some(py_value_to_cell(&item, date1904)?));
                }
            }
            grid.push(row_vec);
        }

        self.run_edit(py, move |sp| {
            sp.set_cell_range_values(&sheet_name, start_row, start_col, &grid)
                .map_err(|e| {
                    ErrorDetails::from_rxls_error(&e)
                        .with_sheet(sheet_name)
                        .with_coord(start_row, start_col)
                })
        })
    }

    /// Set a formula expression and its cached scalar value on one cell.
    #[pyo3(signature = (sheet_name, row, col, formula, cached = None))]
    fn set_formula(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
        formula: String,
        cached: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let cached_cell = match cached {
            Some(val) if !val.is_none() => py_scalar_to_cell(val)?,
            _ => rxls::Cell::Text(String::new()),
        };
        self.run_edit(py, move |sp| {
            sp.set_cell_formula(&sheet_name, row, col, &formula, cached_cell)
                .map_err(|e| {
                    ErrorDetails::from_rxls_error(&e)
                        .with_sheet(sheet_name)
                        .with_coord(row, col)
                })
        })
    }

    /// Refresh cached scalar values of existing formula cells atomically.
    ///
    /// `updates` is a sequence of `(sheet_name, row, col, cached_value)` tuples.
    fn set_formula_cached_values(
        &self,
        py: Python<'_>,
        updates: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let seq = updates.cast::<PySequence>()?;
        let count = seq.len()?;
        let mut owned: Vec<(String, u32, u16, rxls::Cell)> = Vec::with_capacity(count);
        for i in 0..count {
            let item = seq.get_item(i)?;
            let (sheet, row, col, raw_val): (String, u32, u16, Bound<'_, PyAny>) =
                item.extract()?;
            let cell = py_scalar_to_cell(&raw_val)?;
            owned.push((sheet, row, col, cell));
        }
        self.run_edit(py, move |sp| {
            let refs: Vec<(&str, u32, u16, rxls::Cell)> = owned
                .iter()
                .map(|(s, r, c, v)| (s.as_str(), *r, *c, v.clone()))
                .collect();
            sp.set_formula_cached_values(&refs)
                .map_err(|e| ErrorDetails::from_rxls_error(&e))
        })
    }

    /// Clear one cell's value or formula while preserving its style metadata.
    fn clear_cell(&self, py: Python<'_>, sheet_name: String, row: u32, col: u16) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.clear_cell_value(&sheet_name, row, col).map_err(|e| {
                ErrorDetails::from_rxls_error(&e)
                    .with_sheet(sheet_name)
                    .with_coord(row, col)
            })
        })
    }

    /// Clear an inclusive rectangular range of cells.
    fn clear_range(
        &self,
        py: Python<'_>,
        sheet_name: String,
        start_row: u32,
        start_col: u16,
        end_row: u32,
        end_col: u16,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.clear_range(&sheet_name, start_row, start_col, end_row, end_col)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Append a row of scalar values to the target worksheet and return its 0-based row index.
    fn append_row(
        &self,
        py: Python<'_>,
        sheet_name: String,
        values: &Bound<'_, PyAny>,
    ) -> PyResult<u32> {
        let date1904 = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
            guard.spreadsheet.workbook().date1904
        };
        let seq = values.cast::<PySequence>()?;
        let len = seq.len()?;
        let mut cells = Vec::with_capacity(len);
        for i in 0..len {
            let item = seq.get_item(i)?;
            cells.push(py_value_to_cell(&item, date1904)?);
        }
        self.run_edit(py, move |sp| {
            sp.append_row(&sheet_name, cells)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Merge an inclusive rectangular range atomically.
    fn merge_cells(
        &self,
        py: Python<'_>,
        sheet_name: String,
        first_row: u32,
        first_col: u16,
        last_row: u32,
        last_col: u16,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.merge_cells(&sheet_name, first_row, first_col, last_row, last_col)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Remove an exact merged-cell range atomically.
    fn unmerge_cells(
        &self,
        py: Python<'_>,
        sheet_name: String,
        first_row: u32,
        first_col: u16,
        last_row: u32,
        last_col: u16,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.unmerge_cells(&sheet_name, first_row, first_col, last_row, last_col)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Set a row's explicit height in points.
    fn set_row_height(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        points: f64,
    ) -> PyResult<()> {
        let points_f32 = if points == 0.0 { 0.0 } else { points as f32 };
        if !points.is_finite() || points < 0.0 || !points_f32.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "row height must be finite within f32 range and >= 0",
                "edit",
            )
            .into_py_err(py));
        }
        self.run_edit(py, move |sp| {
            sp.set_row_height(&sheet_name, row, points_f32)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Hide or unhide a row.
    fn set_row_hidden(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        hidden: bool,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.set_row_hidden(&sheet_name, row, hidden)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Set a column's explicit width in character units.
    fn set_column_width(
        &self,
        py: Python<'_>,
        sheet_name: String,
        col: u16,
        width: f64,
    ) -> PyResult<()> {
        let width_f32 = if width == 0.0 { 0.0 } else { width as f32 };
        if !width.is_finite() || width < 0.0 || !width_f32.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "column width must be finite within f32 range and >= 0",
                "edit",
            )
            .into_py_err(py));
        }
        self.run_edit(py, move |sp| {
            sp.set_column_width(&sheet_name, col, width_f32)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Hide or unhide a column.
    fn set_column_hidden(
        &self,
        py: Python<'_>,
        sheet_name: String,
        col: u16,
        hidden: bool,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.set_column_hidden(&sheet_name, col, hidden)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Freeze panes above `row` and left of `col`.
    fn set_freeze_panes(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.set_freeze_panes(&sheet_name, row, col)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Clear frozen panes on a worksheet.
    fn clear_freeze_panes(&self, py: Python<'_>, sheet_name: String) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.clear_freeze_panes(&sheet_name)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Rename a worksheet and rewrite direct sheet-qualified references atomically.
    fn rename_sheet(&self, py: Python<'_>, old_name: String, new_name: String) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.rename_sheet(&old_name, &new_name)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(old_name))
        })
    }

    /// Append a new empty worksheet to the retained OOXML package.
    fn add_sheet(&self, py: Python<'_>, name: String) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.add_sheet(&name)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(name))
        })
    }

    /// Delete a worksheet from the retained OOXML package.
    fn delete_sheet(&self, py: Python<'_>, name: String) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.delete_sheet(&name)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(name))
        })
    }

    /// Set worksheet visibility (`"visible"`, `"hidden"`, or `"very_hidden"`).
    fn set_sheet_visibility(
        &self,
        py: Python<'_>,
        sheet_name: String,
        visible: String,
    ) -> PyResult<()> {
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
                .into_py_err(py));
            }
        };
        self.run_edit(py, move |sp| {
            sp.set_sheet_visibility(&sheet_name, vis)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Set the active worksheet by name.
    fn set_active_sheet(&self, py: Python<'_>, sheet_name: String) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.set_active_sheet(&sheet_name)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Set or replace a workbook-global defined name.
    fn set_defined_name(&self, py: Python<'_>, name: String, refers_to: String) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.set_defined_name(&name, &refers_to)
                .map_err(|e| ErrorDetails::from_rxls_error(&e))
        })
    }

    /// Create or replace a legacy cell comment (Excel note) atomically.
    #[pyo3(signature = (sheet_name, row, col, text, author = None))]
    fn set_comment(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
        text: String,
        author: Option<String>,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.set_comment(&sheet_name, row, col, &text, author.as_deref())
                .map_err(|e| {
                    ErrorDetails::from_rxls_error(&e)
                        .with_sheet(sheet_name)
                        .with_coord(row, col)
                })
        })
    }

    /// Delete a legacy cell comment (Excel note) atomically.
    fn delete_comment(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.delete_comment(&sheet_name, row, col).map_err(|e| {
                ErrorDetails::from_rxls_error(&e)
                    .with_sheet(sheet_name)
                    .with_coord(row, col)
            })
        })
    }

    /// Create or replace an external hyperlink on a cell atomically.
    fn set_external_hyperlink(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
        target: String,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.set_external_hyperlink(&sheet_name, row, col, &target)
                .map_err(|e| {
                    ErrorDetails::from_rxls_error(&e)
                        .with_sheet(sheet_name)
                        .with_coord(row, col)
                })
        })
    }

    /// Create or replace an internal workbook hyperlink on a cell atomically.
    fn set_internal_hyperlink(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
        location: String,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.set_internal_hyperlink(&sheet_name, row, col, &location)
                .map_err(|e| {
                    ErrorDetails::from_rxls_error(&e)
                        .with_sheet(sheet_name)
                        .with_coord(row, col)
                })
        })
    }

    /// Delete an external or internal hyperlink from a cell atomically.
    fn delete_hyperlink(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
    ) -> PyResult<()> {
        self.run_edit(py, move |sp| {
            sp.delete_hyperlink(&sheet_name, row, col).map_err(|e| {
                ErrorDetails::from_rxls_error(&e)
                    .with_sheet(sheet_name)
                    .with_coord(row, col)
            })
        })
    }

    /// Set the worksheet tab color atomically.
    fn set_sheet_tab_color(
        &self,
        py: Python<'_>,
        sheet_name: String,
        color: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let parsed = parse_py_color(color)?;
        self.run_edit(py, move |sp| {
            sp.set_sheet_tab_color(&sheet_name, parsed)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Set or clear a worksheet print area atomically.
    ///
    /// Pass `(first_row, first_col, last_row, last_col)`, an A1 range string
    /// like `"A1:D20"`, or `None` to clear the print area.
    fn set_print_area(
        &self,
        py: Python<'_>,
        sheet_name: String,
        area: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let parsed_area = match area {
            Some(obj) if !obj.is_none() => Some(parse_range_arg(obj)?),
            _ => None,
        };
        self.run_edit(py, move |sp| {
            sp.set_print_area(&sheet_name, parsed_area)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Resize or move an existing worksheet table atomically.
    ///
    /// `cell_range` may be a `(first_row, first_col, last_row, last_col)` tuple
    /// or an A1 range string such as `"A1:C10"`.
    fn set_table_range(
        &self,
        py: Python<'_>,
        sheet_name: String,
        table_name: String,
        cell_range: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let parsed_range = parse_range_arg(cell_range)?;
        self.run_edit(py, move |sp| {
            sp.set_table_range(&sheet_name, &table_name, parsed_range)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).with_sheet(sheet_name))
        })
    }

    /// Update workbook document properties in `docProps/core.xml` (and `docProps/app.xml`).
    ///
    /// Fields passed as `None` preserve their existing values, matching
    /// `Workbook.set_properties()`.
    #[pyo3(signature = (
        *,
        title = None,
        subject = None,
        creator = None,
        keywords = None,
        description = None,
        last_modified_by = None,
        company = None,
        created = None,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn set_document_properties(
        &self,
        py: Python<'_>,
        title: Option<String>,
        subject: Option<String>,
        creator: Option<String>,
        keywords: Option<String>,
        description: Option<String>,
        last_modified_by: Option<String>,
        company: Option<String>,
        created: Option<String>,
    ) -> PyResult<()> {
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let mut guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            guard.ensure_editable()?;
            let mut merged = guard.properties.clone();
            if title.is_some() {
                merged.title = title;
            }
            if subject.is_some() {
                merged.subject = subject;
            }
            if creator.is_some() {
                merged.creator = creator;
            }
            if keywords.is_some() {
                merged.keywords = keywords;
            }
            if description.is_some() {
                merged.description = description;
            }
            if last_modified_by.is_some() {
                merged.last_modified_by = last_modified_by;
            }
            if company.is_some() {
                merged.company = company;
            }
            if created.is_some() {
                merged.created = created;
            }
            guard
                .spreadsheet
                .set_document_properties(merged.clone())
                .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
            guard.properties = merged;
            Ok(())
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))
    }

    /// Return a single-use context manager that commits edits atomically or rolls back on exception.
    fn transaction(&self) -> PySpreadsheetTransaction {
        PySpreadsheetTransaction {
            inner: Arc::clone(&self.inner),
            active: false,
            consumed: false,
        }
    }

    /// Serialize the retained OOXML package to bytes.
    fn save(&self, py: Python<'_>) -> PyResult<Py<PyBytes>> {
        let inner = Arc::clone(&self.inner);
        let bytes = py
            .detach(move || {
                let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
                if guard.transaction_snapshot.is_some() {
                    return Err(ErrorDetails::invalid_argument(
                        "cannot save while a transaction is active; commit the transaction first",
                        "edit",
                    ));
                }
                if let rxls::EditCapability::ReadOnly(reason) = guard.spreadsheet.edit_capability()
                {
                    if matches!(
                        reason,
                        rxls::EditReadOnlyReason::LegacyBiff
                            | rxls::EditReadOnlyReason::BinaryPackage
                            | rxls::EditReadOnlyReason::OpenDocument
                    ) {
                        return Err(ErrorDetails::read_only(reason));
                    }
                }
                guard
                    .spreadsheet
                    .save()
                    .map_err(|e| ErrorDetails::from_rxls_error(&e))
            })
            .map_err(|e| e.into_py_err(py))?;
        Ok(PyBytes::new(py, &bytes).unbind())
    }

    /// Atomically persist the retained OOXML package to an explicit output path.
    ///
    /// Always refuses to overwrite the original input file opened by
    /// `open_editable_path`. Refuses to overwrite any other existing file or
    /// symlink unless `overwrite=True` is passed explicitly.
    #[pyo3(signature = (path, *, overwrite = false))]
    fn save_to(&self, py: Python<'_>, path: &Bound<'_, PyAny>, overwrite: bool) -> PyResult<()> {
        let dest = extract_path(path)?;
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            if guard.transaction_snapshot.is_some() {
                return Err(ErrorDetails::invalid_argument(
                    "cannot save while a transaction is active; commit the transaction first",
                    "edit",
                ));
            }
            if let rxls::EditCapability::ReadOnly(reason) = guard.spreadsheet.edit_capability() {
                if matches!(
                    reason,
                    rxls::EditReadOnlyReason::LegacyBiff
                        | rxls::EditReadOnlyReason::BinaryPackage
                        | rxls::EditReadOnlyReason::OpenDocument
                ) {
                    return Err(ErrorDetails::read_only(reason));
                }
            }
            check_save_destination(&dest, guard.source_path.as_deref(), overwrite)?;
            guard
                .spreadsheet
                .save_to_path(&dest)
                .map_err(|e| ErrorDetails::from_rxls_error(&e))
        })
        .map_err(|e| e.into_py_err(py))
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let cap = self.edit_capability(py)?;
        let fmt = self.format(py)?;
        Ok(format!("Spreadsheet(format={fmt:?}, capability={cap:?})"))
    }
}

/// Single-use context manager implementing atomic commit/rollback over `Spreadsheet` edits.
#[pyclass(name = "SpreadsheetTransaction", module = "rxls")]
pub(crate) struct PySpreadsheetTransaction {
    inner: Arc<Mutex<SpreadsheetInner>>,
    active: bool,
    consumed: bool,
}

impl Drop for PySpreadsheetTransaction {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(prev) = guard.transaction_snapshot.take() {
                guard.spreadsheet = prev.spreadsheet;
                guard.properties = prev.properties;
            }
        }
    }
}

#[pymethods]
impl PySpreadsheetTransaction {
    fn __enter__(&mut self, py: Python<'_>) -> PyResult<PySpreadsheet> {
        if self.consumed {
            return Err(ErrorDetails::invalid_argument(
                "SpreadsheetTransaction cannot be entered more than once; call sp.transaction() again",
                "edit",
            )
            .into_py_err(py));
        }
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let mut guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            guard.ensure_editable()?;
            if guard.transaction_snapshot.is_some() {
                return Err(ErrorDetails::invalid_argument(
                    "nested transactions are not supported on the same Spreadsheet",
                    "edit",
                ));
            }
            guard.transaction_snapshot = Some(TransactionSnapshot {
                spreadsheet: guard.spreadsheet.clone(),
                properties: guard.properties.clone(),
            });
            Ok(())
        })
        .map_err(|e| e.into_py_err(py))?;
        self.consumed = true;
        self.active = true;
        Ok(PySpreadsheet {
            inner: Arc::clone(&self.inner),
        })
    }

    fn __exit__(
        &mut self,
        py: Python<'_>,
        exc_type: Option<&Bound<'_, PyAny>>,
        _exc_val: Option<&Bound<'_, PyAny>>,
        _exc_tb: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        if !self.active {
            return Ok(false);
        }
        self.active = false;
        let has_exception = exc_type.is_some_and(|e| !e.is_none());
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let mut guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let snapshot = guard.transaction_snapshot.take();
            if has_exception {
                if let Some(prev) = snapshot {
                    guard.spreadsheet = prev.spreadsheet;
                    guard.properties = prev.properties;
                }
                return Ok(());
            }
            if let Err(err) = guard.spreadsheet.save() {
                if let Some(prev) = snapshot {
                    guard.spreadsheet = prev.spreadsheet;
                    guard.properties = prev.properties;
                }
                return Err(ErrorDetails::from_rxls_error(&err));
            }
            Ok(())
        })
        .map_err(|e| e.into_py_err(py))?;
        Ok(false)
    }
}
