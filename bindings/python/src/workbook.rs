//! Python wrappers for `rxls::Workbook`, `rxls::Sheet`, and `rxls::Cell`.

use std::sync::{Arc, Mutex};

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyInt, PySequence};

use crate::error::{atomic_write_file, extract_path, py_scalar_to_cell, ErrorDetails};
use crate::export::{
    build_csv_options, export_sheet_csv, export_sheet_html, export_sheet_markdown,
    resolve_sheet_index, resolve_worksheet, SheetSelector,
};
use crate::format::{parse_py_color, PyFormat};

/// Owned scalar value stored inside a Python `Cell` snapshot so collections can
/// be built while the GIL is released.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OwnedCellValue {
    Text(String),
    Number(f64),
    Date(f64),
    Bool(bool),
    Error(String),
}

impl OwnedCellValue {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Number(_) => "number",
            Self::Date(_) => "date",
            Self::Bool(_) => "boolean",
            Self::Error(_) => "error",
        }
    }

    pub(crate) fn to_py(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match self {
            Self::Text(s) | Self::Error(s) => Ok(s.into_pyobject(py)?.into_any().unbind()),
            Self::Number(n) | Self::Date(n) => Ok(n.into_pyobject(py)?.into_any().unbind()),
            Self::Bool(b) => Ok(b.into_pyobject(py)?.to_owned().into_any().unbind()),
        }
    }
}

/// Flatten a `rxls::Cell` into `(scalar_value, optional_formula)`.
pub(crate) fn flatten_cell(cell: &rxls::Cell) -> (OwnedCellValue, Option<String>) {
    match cell {
        rxls::Cell::Text(s) => (OwnedCellValue::Text(s.clone()), None),
        rxls::Cell::Number(n) => (OwnedCellValue::Number(*n), None),
        rxls::Cell::Date(serial) => (OwnedCellValue::Date(*serial), None),
        rxls::Cell::Bool(b) => (OwnedCellValue::Bool(*b), None),
        rxls::Cell::Error(e) => (OwnedCellValue::Error(e.clone()), None),
        rxls::Cell::Formula { formula, cached } => {
            let (inner, _) = flatten_cell(cached);
            (inner, Some(formula.clone()))
        }
    }
}

/// A single cell snapshot returned by `Sheet` or `WorkbookReader`.
#[pyclass(name = "Cell", module = "rxls")]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PyCell {
    row: u32,
    col: u16,
    value: OwnedCellValue,
    display_text: String,
    formula: Option<String>,
    date1904: bool,
}

impl PyCell {
    pub(crate) fn from_display_cell(cell: rxls::DisplayCell<'_>, date1904: bool) -> Self {
        let (value, formula) = flatten_cell(cell.value);
        Self {
            row: cell.row,
            col: cell.col,
            value,
            display_text: cell.formatted.to_string(),
            formula,
            date1904,
        }
    }

    pub(crate) fn from_parts(
        row: u32,
        col: u16,
        cell: &rxls::Cell,
        display_text: String,
        date1904: bool,
    ) -> Self {
        let (value, formula) = flatten_cell(cell);
        Self {
            row,
            col,
            value,
            display_text,
            formula,
            date1904,
        }
    }
}

#[pymethods]
impl PyCell {
    /// Zero-based row index.
    #[getter]
    fn row(&self) -> u32 {
        self.row
    }

    /// Zero-based column index.
    #[getter]
    fn col(&self) -> u16 {
        self.col
    }

    /// Cell value kind: `"text"`, `"number"`, `"date"`, `"boolean"`, or `"error"`.
    #[getter]
    fn kind(&self) -> &'static str {
        self.value.kind()
    }

    /// Native Python cell value (`str | float | bool`).
    #[getter]
    fn value(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        self.value.to_py(py)
    }

    /// Display-formatted text as rendered by Excel number formats.
    #[getter]
    fn display_text(&self) -> &str {
        &self.display_text
    }

    /// Formula expression without a leading `=`, or `None` for non-formula cells.
    #[getter]
    fn formula(&self) -> Option<&str> {
        self.formula.as_deref()
    }

    /// Cached formula value (`str | float | bool`), or `None` for non-formula cells.
    #[getter]
    fn cached_value(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        if self.formula.is_some() {
            Ok(Some(self.value.to_py(py)?))
        } else {
            Ok(None)
        }
    }

    /// `True` when this cell carries a formula.
    #[getter]
    fn is_formula(&self) -> bool {
        self.formula.is_some()
    }

    /// Decode an Excel serial date into `(year, month, day, hour, minute, second)`, or `None`.
    fn as_datetime_tuple(&self) -> Option<(i64, u32, u32, u32, u32, u32)> {
        let serial = match self.value {
            OwnedCellValue::Date(s) | OwnedCellValue::Number(s) => s,
            _ => return None,
        };
        let dt = rxls::excel_serial_to_datetime(serial, self.date1904)?;
        Some((dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second))
    }

    fn __eq__(&self, other: &Self) -> bool {
        self.row == other.row
            && self.col == other.col
            && self.value == other.value
            && self.display_text == other.display_text
            && self.formula == other.formula
    }

    fn __repr__(&self) -> String {
        format!(
            "Cell(row={}, col={}, kind={:?}, display_text={:?}, formula={:?})",
            self.row,
            self.col,
            self.value.kind(),
            self.display_text,
            self.formula,
        )
    }
}

pub(crate) struct WorkbookInner {
    pub(crate) workbook: rxls::Workbook,
    pub(crate) format: String,
    pub(crate) source_bytes: Option<Vec<u8>>,
}

/// Workbook model supporting structured reading, export, and styled `.xlsx` authoring.
#[pyclass(name = "Workbook", module = "rxls")]
pub(crate) struct PyWorkbook {
    inner: Arc<Mutex<WorkbookInner>>,
}

impl PyWorkbook {
    pub(crate) fn from_parts(
        workbook: rxls::Workbook,
        format: impl Into<String>,
        source_bytes: Option<Vec<u8>>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(WorkbookInner {
                workbook,
                format: format.into(),
                source_bytes,
            })),
        }
    }
}

fn parse_sheet_selector(
    py: Python<'_>,
    sheet: Option<&Bound<'_, PyAny>>,
    sheet_name: Option<String>,
) -> PyResult<SheetSelector> {
    if sheet.is_some() && sheet_name.is_some() {
        return Err(ErrorDetails::invalid_argument(
            "pass either sheet or sheet_name, not both",
            "sheet_index",
        )
        .into_py_err(py));
    }
    if let Some(name) = sheet_name {
        return Ok(SheetSelector::Name(name));
    }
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
impl PyWorkbook {
    /// Detected source format (`"xls"`, `"xlsx"`, `"xlsm"`, `"xlsb"`, or `"ods"`).
    #[getter]
    fn format(&self, py: Python<'_>) -> PyResult<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(guard.format.clone())
    }

    /// `True` when parsing stopped early due to the retained-text memory budget.
    #[getter]
    fn truncated(&self, py: Python<'_>) -> PyResult<bool> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(guard.workbook.text_truncated)
    }

    /// `True` when the workbook uses the 1904 date epoch.
    #[getter]
    fn date1904(&self, py: Python<'_>) -> PyResult<bool> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(guard.workbook.date1904)
    }

    /// Return all sheet names in workbook order.
    fn sheet_names(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(guard
            .workbook
            .sheets
            .iter()
            .map(|s| s.name.clone())
            .collect())
    }

    /// Return all sheet handles in workbook order.
    fn sheets(&self, py: Python<'_>) -> PyResult<Vec<PySheet>> {
        let count = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
            guard.workbook.sheets.len()
        };
        Ok((0..count)
            .map(|index| PySheet {
                inner: Arc::clone(&self.inner),
                index,
            })
            .collect())
    }

    /// Retrieve a sheet handle by zero-based index or exact sheet name.
    fn sheet(&self, py: Python<'_>, name_or_index: &Bound<'_, PyAny>) -> PyResult<PySheet> {
        let selector = parse_sheet_selector(py, Some(name_or_index), None)?;
        let index = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
            resolve_sheet_index(&guard.workbook, &selector).map_err(|e| e.into_py_err(py))?
        };
        Ok(PySheet {
            inner: Arc::clone(&self.inner),
            index,
        })
    }

    /// Flatten every worksheet to plain text prefixed with `# <name>`.
    fn text(&self, py: Python<'_>) -> PyResult<String> {
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            Ok(guard.workbook.text())
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))
    }

    /// Build the deterministic diagnose JSON report string.
    fn report_json(&self, py: Python<'_>) -> PyResult<String> {
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let report = match guard.source_bytes.as_deref() {
                Some(bytes) => rxls::WorkbookReport::from_workbook_with_package(
                    guard.format.as_str(),
                    &guard.workbook,
                    bytes,
                ),
                None => rxls::WorkbookReport::from_workbook(guard.format.as_str(), &guard.workbook),
            };
            Ok(report.to_json())
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))
    }

    /// Build the deterministic diagnose report as a Python `dict`.
    fn report(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let json_text = self.report_json(py)?;
        let json_mod = py.import("json")?;
        let parsed = json_mod.call_method1("loads", (json_text,))?;
        Ok(parsed.unbind())
    }

    /// Return workbook document properties as a dictionary.
    fn properties(&self, py: Python<'_>) -> PyResult<Py<PyDict>> {
        let props = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
            guard.workbook.properties.clone()
        };
        let dict = PyDict::new(py);
        dict.set_item("title", props.title)?;
        dict.set_item("subject", props.subject)?;
        dict.set_item("creator", props.creator)?;
        dict.set_item("keywords", props.keywords)?;
        dict.set_item("description", props.description)?;
        dict.set_item("last_modified_by", props.last_modified_by)?;
        dict.set_item("company", props.company)?;
        dict.set_item("created", props.created)?;
        Ok(dict.unbind())
    }

    /// Return workbook-global defined names as `(name, refers_to)` tuples.
    fn defined_names(&self, py: Python<'_>) -> PyResult<Vec<(String, String)>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(guard.workbook.defined_names.clone())
    }

    /// Return worksheet-scoped defined names as `(sheet, name, refers_to)` tuples.
    fn local_defined_names(&self, py: Python<'_>) -> PyResult<Vec<(String, String, String)>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(guard
            .workbook
            .local_defined_names
            .iter()
            .map(|item| {
                (
                    item.sheet.clone(),
                    item.name.clone(),
                    item.refers_to.clone(),
                )
            })
            .collect())
    }

    /// Evaluate a single cell with the deterministic formula evaluator.
    fn evaluate_cell(
        &self,
        py: Python<'_>,
        sheet_name: String,
        row: u32,
        col: u16,
    ) -> PyResult<Py<PyDict>> {
        let inner = Arc::clone(&self.inner);
        let eval = py
            .detach(move || {
                let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
                Ok(guard.workbook.evaluate_cell(&sheet_name, row, col))
            })
            .map_err(|e: ErrorDetails| e.into_py_err(py))?;

        let dict = PyDict::new(py);
        match eval {
            rxls::FormulaEvaluation::Computed(cell) => {
                let (val, _) = flatten_cell(&cell);
                dict.set_item("status", "computed")?;
                dict.set_item("kind", val.kind())?;
                dict.set_item("value", val.to_py(py)?)?;
                dict.set_item("reason", py.None())?;
            }
            rxls::FormulaEvaluation::Fallback { cached, reason } => {
                let (val, _) = flatten_cell(&cached);
                dict.set_item("status", "fallback")?;
                dict.set_item("kind", val.kind())?;
                dict.set_item("value", val.to_py(py)?)?;
                dict.set_item("reason", reason.code())?;
            }
            _ => {
                dict.set_item("status", "fallback")?;
                dict.set_item("kind", "empty")?;
                dict.set_item("value", py.None())?;
                dict.set_item("reason", "unknown")?;
            }
        }
        Ok(dict.unbind())
    }

    /// Export one worksheet (or an A1 range within it) as bounded CSV.
    #[pyo3(signature = (
        sheet = None,
        *,
        sheet_name = None,
        cell_range = None,
        delimiter = ",",
        newline = "lf",
        bom = false,
        formula_policy = "preserve",
        max_output_bytes = rxls::DEFAULT_EXPORT_MAX_BYTES,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn to_csv(
        &self,
        py: Python<'_>,
        sheet: Option<&Bound<'_, PyAny>>,
        sheet_name: Option<String>,
        cell_range: Option<String>,
        delimiter: &str,
        newline: &str,
        bom: bool,
        formula_policy: &str,
        max_output_bytes: usize,
    ) -> PyResult<String> {
        let selector = parse_sheet_selector(py, sheet, sheet_name)?;
        let options = build_csv_options(delimiter, newline, bom, formula_policy, max_output_bytes)
            .map_err(|e| e.into_py_err(py))?;
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let ws = resolve_worksheet(&guard.workbook, &selector)?;
            export_sheet_csv(ws, cell_range.as_deref(), options)
        })
        .map_err(|e| e.into_py_err(py))
    }

    /// Export one worksheet as a bounded HTML table fragment.
    #[pyo3(signature = (
        sheet = None,
        *,
        sheet_name = None,
        max_output_bytes = rxls::DEFAULT_EXPORT_MAX_BYTES,
    ))]
    fn to_html(
        &self,
        py: Python<'_>,
        sheet: Option<&Bound<'_, PyAny>>,
        sheet_name: Option<String>,
        max_output_bytes: usize,
    ) -> PyResult<String> {
        let selector = parse_sheet_selector(py, sheet, sheet_name)?;
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let ws = resolve_worksheet(&guard.workbook, &selector)?;
            export_sheet_html(ws, max_output_bytes)
        })
        .map_err(|e| e.into_py_err(py))
    }

    /// Export one worksheet as bounded GitHub-flavored Markdown.
    #[pyo3(signature = (
        sheet = None,
        *,
        sheet_name = None,
        max_output_bytes = rxls::DEFAULT_EXPORT_MAX_BYTES,
    ))]
    fn to_markdown(
        &self,
        py: Python<'_>,
        sheet: Option<&Bound<'_, PyAny>>,
        sheet_name: Option<String>,
        max_output_bytes: usize,
    ) -> PyResult<String> {
        let selector = parse_sheet_selector(py, sheet, sheet_name)?;
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let ws = resolve_worksheet(&guard.workbook, &selector)?;
            export_sheet_markdown(ws, max_output_bytes)
        })
        .map_err(|e| e.into_py_err(py))
    }

    /// Append a new worksheet for authoring and return its `Sheet` handle.
    fn add_sheet(&self, py: Python<'_>, name: &str) -> PyResult<PySheet> {
        let index = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
            guard.workbook.add_sheet(name);
            guard.source_bytes = None;
            guard.workbook.sheets.len().saturating_sub(1)
        };
        Ok(PySheet {
            inner: Arc::clone(&self.inner),
            index,
        })
    }

    /// Set workbook document properties for `.xlsx` authoring.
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
    fn set_properties(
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
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let props = &mut guard.workbook.properties;
        if title.is_some() {
            props.title = title;
        }
        if subject.is_some() {
            props.subject = subject;
        }
        if creator.is_some() {
            props.creator = creator;
        }
        if keywords.is_some() {
            props.keywords = keywords;
        }
        if description.is_some() {
            props.description = description;
        }
        if last_modified_by.is_some() {
            props.last_modified_by = last_modified_by;
        }
        if company.is_some() {
            props.company = company;
        }
        if created.is_some() {
            props.created = created;
        }
        guard.source_bytes = None;
        Ok(())
    }

    /// Add a workbook-global defined name for `.xlsx` authoring.
    fn define_name(&self, py: Python<'_>, name: &str, refers_to: &str) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        guard.workbook.define_name(name, refers_to);
        guard.source_bytes = None;
        Ok(())
    }

    /// Add a worksheet-scoped defined name for `.xlsx` authoring.
    fn define_local_name(
        &self,
        py: Python<'_>,
        sheet: &str,
        name: &str,
        refers_to: &str,
    ) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        guard.workbook.define_local_name(sheet, name, refers_to);
        guard.source_bytes = None;
        Ok(())
    }

    /// Set the 0-based active sheet index for `.xlsx` authoring.
    fn set_active_sheet(&self, py: Python<'_>, index: usize) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        guard.workbook.set_active_sheet(index);
        guard.source_bytes = None;
        Ok(())
    }

    /// Serialize this workbook to `.xlsx` bytes (sanitizing best-effort path).
    fn to_xlsx(&self, py: Python<'_>) -> PyResult<Py<PyBytes>> {
        let inner = Arc::clone(&self.inner);
        let bytes = py
            .detach(move || {
                let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
                Ok(guard.workbook.to_xlsx())
            })
            .map_err(|e: ErrorDetails| e.into_py_err(py))?;
        Ok(PyBytes::new(py, &bytes).unbind())
    }

    /// Validate structural bounds and serialize this workbook to `.xlsx` bytes.
    fn to_xlsx_checked(&self, py: Python<'_>) -> PyResult<Py<PyBytes>> {
        let inner = Arc::clone(&self.inner);
        let bytes = py
            .detach(move || {
                let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
                guard
                    .workbook
                    .to_xlsx_checked()
                    .map_err(|e| ErrorDetails::from_write_error(&e))
            })
            .map_err(|e| e.into_py_err(py))?;
        Ok(PyBytes::new(py, &bytes).unbind())
    }

    /// Atomically save this authored workbook to an `.xlsx` file path.
    #[pyo3(signature = (path, *, checked = true, overwrite = false))]
    fn save_xlsx(
        &self,
        py: Python<'_>,
        path: &Bound<'_, PyAny>,
        checked: bool,
        overwrite: bool,
    ) -> PyResult<()> {
        let dest = extract_path(path)?;
        let inner = Arc::clone(&self.inner);
        py.detach(move || {
            if !overwrite && dest.symlink_metadata().is_ok() {
                return Err(ErrorDetails::overwrite_refused(format!(
                    "output path {} already exists; pass overwrite=True to replace it",
                    dest.display()
                )));
            }
            let bytes = {
                let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
                if checked {
                    guard
                        .workbook
                        .to_xlsx_checked()
                        .map_err(|e| ErrorDetails::from_write_error(&e))?
                } else {
                    guard.workbook.to_xlsx()
                }
            };
            atomic_write_file(&dest, &bytes)
        })
        .map_err(|e| e.into_py_err(py))
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        Ok(format!(
            "Workbook(format={:?}, sheets={}, truncated={})",
            guard.format,
            guard.workbook.sheets.len(),
            guard.workbook.text_truncated,
        ))
    }
}

/// Worksheet handle belonging to a `Workbook`.
#[pyclass(name = "Sheet", module = "rxls")]
pub(crate) struct PySheet {
    inner: Arc<Mutex<WorkbookInner>>,
    index: usize,
}

impl PySheet {
    fn missing_sheet_err(&self) -> ErrorDetails {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {} out of range", self.index),
            "sheet_index",
            None,
        )
    }
}

#[pymethods]
impl PySheet {
    /// Worksheet name.
    #[getter]
    fn name(&self, py: Python<'_>) -> PyResult<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        Ok(sheet.name.clone())
    }

    /// Sheet type (`"worksheet"`, `"chart"`, `"dialog"`, `"macro"`, or `"vba"`).
    #[getter]
    fn sheet_type(&self, py: Python<'_>) -> PyResult<&'static str> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        Ok(match sheet.sheet_type() {
            rxls::SheetType::WorkSheet => "worksheet",
            rxls::SheetType::ChartSheet => "chart",
            rxls::SheetType::DialogSheet => "dialog",
            rxls::SheetType::MacroSheet => "macro",
            rxls::SheetType::Vba => "vba",
        })
    }

    /// Sheet visibility (`"visible"`, `"hidden"`, or `"very_hidden"`).
    #[getter]
    fn visible(&self, py: Python<'_>) -> PyResult<&'static str> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        Ok(match sheet.visible() {
            rxls::SheetVisible::Visible => "visible",
            rxls::SheetVisible::Hidden => "hidden",
            rxls::SheetVisible::VeryHidden => "very_hidden",
        })
    }

    /// `True` when the sheet is hidden (not visible).
    #[getter]
    fn is_hidden(&self, py: Python<'_>) -> PyResult<bool> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        Ok(sheet.visible() != rxls::SheetVisible::Visible)
    }

    /// Populated bounding rectangle `(min_row, min_col, max_row, max_col)`, or `None` if empty.
    #[getter]
    fn dimensions(&self, py: Python<'_>) -> PyResult<Option<(u32, u16, u32, u16)>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        Ok(sheet.dimensions())
    }

    /// Maximum populated zero-based row index, or `None` if empty.
    #[getter]
    fn max_row(&self, py: Python<'_>) -> PyResult<Option<u32>> {
        Ok(self.dimensions(py)?.map(|(_, _, r1, _)| r1))
    }

    /// Maximum populated zero-based column index, or `None` if empty.
    #[getter]
    fn max_col(&self, py: Python<'_>) -> PyResult<Option<u16>> {
        Ok(self.dimensions(py)?.map(|(_, _, _, c1)| c1))
    }

    /// Return all populated cells in ascending `(row, col)` order.
    fn cells(&self, py: Python<'_>) -> PyResult<Vec<PyCell>> {
        let inner = Arc::clone(&self.inner);
        let index = self.index;
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let date1904 = guard.workbook.date1904;
            let sheet = guard.workbook.sheets.get(index).ok_or_else(|| {
                ErrorDetails::simple(
                    "sheet_out_of_range",
                    format!("sheet index {index} out of range"),
                    "sheet_index",
                    None,
                )
            })?;
            Ok(sheet
                .display_cells()
                .map(|cell| PyCell::from_display_cell(cell, date1904))
                .collect())
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))
    }

    /// Return populated cells grouped by row in ascending `(row, col)` order.
    fn rows(&self, py: Python<'_>) -> PyResult<Vec<Vec<PyCell>>> {
        let inner = Arc::clone(&self.inner);
        let index = self.index;
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let date1904 = guard.workbook.date1904;
            let sheet = guard.workbook.sheets.get(index).ok_or_else(|| {
                ErrorDetails::simple(
                    "sheet_out_of_range",
                    format!("sheet index {index} out of range"),
                    "sheet_index",
                    None,
                )
            })?;
            let mut out: Vec<Vec<PyCell>> = Vec::new();
            let mut current_row: Option<u32> = None;
            for cell in sheet.display_cells() {
                let row_idx = cell.row;
                let py_cell = PyCell::from_display_cell(cell, date1904);
                if current_row == Some(row_idx) {
                    if let Some(last) = out.last_mut() {
                        last.push(py_cell);
                    }
                } else {
                    current_row = Some(row_idx);
                    out.push(vec![py_cell]);
                }
            }
            Ok(out)
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))
    }

    /// Look up one cell by zero-based `(row, col)`, returning `None` if empty.
    fn cell(&self, py: Python<'_>, row: u32, col: u16) -> PyResult<Option<PyCell>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let date1904 = guard.workbook.date1904;
        let sheet = guard
            .workbook
            .sheets
            .get(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        let Some(cell) = sheet.cell(row, col) else {
            return Ok(None);
        };
        let display = sheet.formatted(row, col).unwrap_or_default().to_string();
        Ok(Some(PyCell::from_parts(row, col, cell, display, date1904)))
    }

    /// Return merged cell ranges as `(first_row, first_col, last_row, last_col)` tuples.
    fn merged_ranges(&self, py: Python<'_>) -> PyResult<Vec<(u32, u16, u32, u16)>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        Ok(sheet.merged_ranges().to_vec())
    }

    /// Return hyperlinks as `(row, col, target)` tuples.
    fn hyperlinks(&self, py: Python<'_>) -> PyResult<Vec<(u32, u16, String)>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        let read_links = sheet.hyperlinks();
        if !read_links.is_empty() {
            return Ok(read_links.to_vec());
        }
        Ok(sheet
            .display_cells()
            .filter_map(|cell| {
                cell.hyperlink
                    .map(|url| (cell.row, cell.col, url.to_string()))
            })
            .collect())
    }

    /// Flatten this worksheet's cell text.
    fn text(&self, py: Python<'_>) -> PyResult<String> {
        let inner = Arc::clone(&self.inner);
        let index = self.index;
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let sheet = guard.workbook.sheets.get(index).ok_or_else(|| {
                ErrorDetails::simple(
                    "sheet_out_of_range",
                    format!("sheet index {index} out of range"),
                    "sheet_index",
                    None,
                )
            })?;
            Ok(sheet.to_text())
        })
        .map_err(|e: ErrorDetails| e.into_py_err(py))
    }

    /// Export this worksheet (or an A1 range within it) as bounded CSV.
    #[pyo3(signature = (
        *,
        cell_range = None,
        delimiter = ",",
        newline = "lf",
        bom = false,
        formula_policy = "preserve",
        max_output_bytes = rxls::DEFAULT_EXPORT_MAX_BYTES,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn to_csv(
        &self,
        py: Python<'_>,
        cell_range: Option<String>,
        delimiter: &str,
        newline: &str,
        bom: bool,
        formula_policy: &str,
        max_output_bytes: usize,
    ) -> PyResult<String> {
        let options = build_csv_options(delimiter, newline, bom, formula_policy, max_output_bytes)
            .map_err(|e| e.into_py_err(py))?;
        let inner = Arc::clone(&self.inner);
        let index = self.index;
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let sheet = resolve_worksheet(&guard.workbook, &SheetSelector::Index(index))?;
            export_sheet_csv(sheet, cell_range.as_deref(), options)
        })
        .map_err(|e| e.into_py_err(py))
    }

    /// Export this worksheet as a bounded HTML table fragment.
    #[pyo3(signature = (*, max_output_bytes = rxls::DEFAULT_EXPORT_MAX_BYTES))]
    fn to_html(&self, py: Python<'_>, max_output_bytes: usize) -> PyResult<String> {
        let inner = Arc::clone(&self.inner);
        let index = self.index;
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let sheet = resolve_worksheet(&guard.workbook, &SheetSelector::Index(index))?;
            export_sheet_html(sheet, max_output_bytes)
        })
        .map_err(|e| e.into_py_err(py))
    }

    /// Export this worksheet as bounded GitHub-flavored Markdown.
    #[pyo3(signature = (*, max_output_bytes = rxls::DEFAULT_EXPORT_MAX_BYTES))]
    fn to_markdown(&self, py: Python<'_>, max_output_bytes: usize) -> PyResult<String> {
        let inner = Arc::clone(&self.inner);
        let index = self.index;
        py.detach(move || {
            let guard = inner.lock().map_err(|_| ErrorDetails::internal_lock())?;
            let sheet = resolve_worksheet(&guard.workbook, &SheetSelector::Index(index))?;
            export_sheet_markdown(sheet, max_output_bytes)
        })
        .map_err(|e| e.into_py_err(py))
    }

    /// Write a scalar value (`str`, `int`, `float`, or `bool`) at `(row, col)`.
    #[pyo3(signature = (row, col, value, *, format = None))]
    fn write(
        &self,
        py: Python<'_>,
        row: u32,
        col: u16,
        value: &Bound<'_, PyAny>,
        format: Option<&PyFormat>,
    ) -> PyResult<()> {
        let cell = py_scalar_to_cell(value)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        match format {
            Some(fmt) => sheet.write_with_format(row, col, cell, fmt.as_rust()),
            None => sheet.write(row, col, cell),
        }
        guard.source_bytes = None;
        Ok(())
    }

    /// Write an Excel date serial at `(row, col)` with an optional `Format`.
    #[pyo3(signature = (row, col, serial, *, format = None))]
    fn write_date(
        &self,
        py: Python<'_>,
        row: u32,
        col: u16,
        serial: f64,
        format: Option<&PyFormat>,
    ) -> PyResult<()> {
        if !serial.is_finite() {
            return Err(
                ErrorDetails::invalid_argument("date serial must be finite", "cell")
                    .into_py_err(py),
            );
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        let cell = rxls::Cell::Date(serial);
        match format {
            Some(fmt) => sheet.write_with_format(row, col, cell, fmt.as_rust()),
            None => sheet.write(row, col, cell),
        }
        guard.source_bytes = None;
        Ok(())
    }

    /// Write a formula (with or without leading `=`) and cached value at `(row, col)`.
    #[pyo3(signature = (row, col, formula, cached = None, *, format = None))]
    fn write_formula(
        &self,
        py: Python<'_>,
        row: u32,
        col: u16,
        formula: &str,
        cached: Option<&Bound<'_, PyAny>>,
        format: Option<&PyFormat>,
    ) -> PyResult<()> {
        let cached_cell = match cached {
            Some(val) if !val.is_none() => py_scalar_to_cell(val)?,
            _ => rxls::Cell::Text(String::new()),
        };
        let normalized = formula.trim_start_matches('=');
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        match format {
            Some(fmt) => {
                sheet.write_formula_with_format(row, col, normalized, cached_cell, fmt.as_rust())
            }
            None => sheet.write_formula(row, col, normalized, cached_cell),
        }
        guard.source_bytes = None;
        Ok(())
    }

    /// Write mixed-format rich text runs at `(row, col)`.
    ///
    /// Each element of `runs` may be a `str` or a `(str, Format | None)` pair.
    #[pyo3(signature = (row, col, runs, *, format = None))]
    fn write_rich_text(
        &self,
        py: Python<'_>,
        row: u32,
        col: u16,
        runs: &Bound<'_, PyAny>,
        format: Option<&PyFormat>,
    ) -> PyResult<()> {
        let seq = runs.cast::<PySequence>()?;
        let len = seq.len()?;
        let mut parsed_runs: Vec<rxls::TextRun> = Vec::with_capacity(len);
        for i in 0..len {
            let item = seq.get_item(i)?;
            if let Ok(text) = item.extract::<String>() {
                parsed_runs.push(rxls::TextRun::new(text, rxls::Font::default()));
            } else if let Ok((text, maybe_fmt)) = item.extract::<(String, Option<PyFormat>)>() {
                let font = maybe_fmt
                    .and_then(|f| f.as_rust().as_cell_style().font.clone())
                    .unwrap_or_default();
                parsed_runs.push(rxls::TextRun::new(text, font));
            } else {
                return Err(PyTypeError::new_err(
                    "each rich text run must be str or (str, Format | None)",
                ));
            }
        }

        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        match format {
            Some(fmt) => sheet.write_rich_with_format(row, col, parsed_runs, fmt.as_rust()),
            None => sheet.write_rich(row, col, parsed_runs),
        }
        guard.source_bytes = None;
        Ok(())
    }

    /// Write an external hyperlink at `(row, col)` with optional display text and `Format`.
    #[pyo3(signature = (row, col, url, text = None, *, format = None))]
    fn write_url(
        &self,
        py: Python<'_>,
        row: u32,
        col: u16,
        url: &str,
        text: Option<&str>,
        format: Option<&PyFormat>,
    ) -> PyResult<()> {
        let display = text.unwrap_or(url);
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        match format {
            Some(fmt) => {
                sheet.write_url_with_text_and_format(row, col, url, display, fmt.as_rust())
            }
            None => sheet.write_url(row, col, url, display),
        }
        guard.source_bytes = None;
        Ok(())
    }

    /// Merge the inclusive rectangular range `(first_row, first_col)..=(last_row, last_col)`.
    fn merge(
        &self,
        py: Python<'_>,
        first_row: u32,
        first_col: u16,
        last_row: u32,
        last_col: u16,
    ) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        sheet.merge(first_row, first_col, last_row, last_col);
        guard.source_bytes = None;
        Ok(())
    }

    /// Merge an inclusive rectangular range and write text to its top-left cell.
    #[pyo3(signature = (first_row, first_col, last_row, last_col, value, *, format = None))]
    #[allow(clippy::too_many_arguments)]
    fn merge_range(
        &self,
        py: Python<'_>,
        first_row: u32,
        first_col: u16,
        last_row: u32,
        last_col: u16,
        value: &str,
        format: Option<&PyFormat>,
    ) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        match format {
            Some(fmt) => sheet.merge_range(
                first_row,
                first_col,
                last_row,
                last_col,
                value,
                fmt.as_rust(),
            ),
            None => {
                sheet.merge(first_row, first_col, last_row, last_col);
                sheet.write(first_row, first_col, value);
            }
        }
        guard.source_bytes = None;
        Ok(())
    }

    /// Set column width in character units.
    fn set_column_width(&self, py: Python<'_>, col: u16, width: f64) -> PyResult<()> {
        let width_f32 = if width == 0.0 { 0.0 } else { width as f32 };
        if !width.is_finite() || width < 0.0 || !width_f32.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "column width must be finite within f32 range and >= 0",
                "cell",
            )
            .into_py_err(py));
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        sheet.set_col_width(col, width_f32);
        guard.source_bytes = None;
        Ok(())
    }

    /// Set row height in points.
    fn set_row_height(&self, py: Python<'_>, row: u32, points: f64) -> PyResult<()> {
        let points_f32 = if points == 0.0 { 0.0 } else { points as f32 };
        if !points.is_finite() || points < 0.0 || !points_f32.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "row height must be finite within f32 range and >= 0",
                "cell",
            )
            .into_py_err(py));
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        sheet.set_row_height(row, points_f32);
        guard.source_bytes = None;
        Ok(())
    }

    /// Freeze panes above `row` and left of `col`.
    fn freeze_panes(&self, py: Python<'_>, row: u32, col: u16) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        sheet.freeze_panes(row, col);
        guard.source_bytes = None;
        Ok(())
    }

    /// Apply an autofilter over `(first_row, first_col)..=(last_row, last_col)`.
    fn set_autofilter(
        &self,
        py: Python<'_>,
        first_row: u32,
        first_col: u16,
        last_row: u32,
        last_col: u16,
    ) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        sheet.autofilter(first_row, first_col, last_row, last_col);
        guard.source_bytes = None;
        Ok(())
    }

    /// Hide this worksheet during `.xlsx` authoring.
    fn hide(&self, py: Python<'_>) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        sheet.hide();
        guard.source_bytes = None;
        Ok(())
    }

    /// Mark this worksheet as very hidden during `.xlsx` authoring.
    fn hide_very(&self, py: Python<'_>) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        sheet.hide_very();
        guard.source_bytes = None;
        Ok(())
    }

    /// Set the worksheet tab color.
    fn set_tab_color(&self, py: Python<'_>, color: &Bound<'_, PyAny>) -> PyResult<()> {
        let parsed = parse_py_color(color)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        sheet.set_tab_color(parsed);
        guard.source_bytes = None;
        Ok(())
    }

    /// Enable automatic column width fitting during `.xlsx` authoring.
    fn set_autofit(&self, py: Python<'_>) -> PyResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_py_err(py))?;
        let sheet = guard
            .workbook
            .sheets
            .get_mut(self.index)
            .ok_or_else(|| self.missing_sheet_err().into_py_err(py))?;
        sheet.set_autofit();
        guard.source_bytes = None;
        Ok(())
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let name = self.name(py)?;
        Ok(format!("Sheet(name={name:?}, index={})", self.index))
    }
}
