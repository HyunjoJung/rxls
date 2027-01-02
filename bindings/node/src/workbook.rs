//! N-API wrappers for `rxls::Workbook`, sheets, cells, authoring, and bounded exports.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use napi::bindgen_prelude::*;
use napi_derive::napi;

use crate::error::{atomic_write_file, normalized_path, ErrorDetails, PackageInventory};
use crate::export::{
    build_csv_options, export_sheet_csv, export_sheet_html, export_sheet_markdown, parse_a1_cell,
    parse_a1_range, resolve_sheet_index, resolve_worksheet, SheetSelector,
};
use crate::format::{build_format, parse_raw_color, RawColor, RawFormatSpec};

const MAX_XLSX_ROW: u32 = 1_048_575;
const MAX_XLSX_COL: u16 = 16_383;
const MAX_DENSE_CELLS: u64 = 10_000_000;

/// Primitive JS value (`string | number | boolean | null`) returned directly
/// across N-API for `valuesOnly` / `toObjects` without `JsCellData` or `Cell`.
pub type JsPrimitiveValue = Either4<String, f64, bool, Null>;

fn cell_to_primitive(cell: &rxls::Cell) -> JsPrimitiveValue {
    match cell {
        rxls::Cell::Text(s) | rxls::Cell::Error(s) => Either4::A(s.clone()),
        rxls::Cell::Number(n) | rxls::Cell::Date(n) => Either4::B(*n),
        rxls::Cell::Bool(b) => Either4::C(*b),
        rxls::Cell::Formula { cached, .. } => cell_to_primitive(cached),
    }
}

fn check_dense_cell_budget(rows: u64, cols: u64) -> std::result::Result<(), ErrorDetails> {
    let total = rows.checked_mul(cols).ok_or_else(|| {
        ErrorDetails::simple(
            "work_limit_exceeded",
            format!("dense extraction exceeds maximum {MAX_DENSE_CELLS} cells"),
            "output",
            Some(format!("dense cell limit is {MAX_DENSE_CELLS}")),
        )
    })?;
    if total > MAX_DENSE_CELLS {
        return Err(ErrorDetails::simple(
            "work_limit_exceeded",
            format!(
                "dense extraction of {total} cells exceeds maximum {MAX_DENSE_CELLS} cells; narrow bounds or pass dense: false"
            ),
            "output",
            Some(format!("dense cell limit is {MAX_DENSE_CELLS}")),
        ));
    }
    Ok(())
}

fn resolve_duplicate_headers(
    raw_headers: Vec<String>,
    policy: &str,
) -> std::result::Result<Vec<String>, ErrorDetails> {
    match policy {
        "last" => Ok(raw_headers),
        "error" => {
            let mut seen = HashSet::with_capacity(raw_headers.len());
            for name in &raw_headers {
                if !seen.insert(name.as_str()) {
                    return Err(ErrorDetails::invalid_argument(
                        format!("duplicate header {name:?} in header row"),
                        "sheet",
                    ));
                }
            }
            Ok(raw_headers)
        }
        "suffix" => {
            let mut used = HashSet::with_capacity(raw_headers.len());
            let mut next_suffix: HashMap<String, usize> = HashMap::new();
            let mut out = Vec::with_capacity(raw_headers.len());
            for base in raw_headers {
                if used.insert(base.clone()) {
                    out.push(base);
                } else {
                    let mut suffix = *next_suffix.get(&base).unwrap_or(&2);
                    loop {
                        let candidate = format!("{base}_{suffix}");
                        if used.insert(candidate.clone()) {
                            next_suffix.insert(base, suffix + 1);
                            out.push(candidate);
                            break;
                        }
                        suffix += 1;
                    }
                }
            }
            Ok(out)
        }
        other => Err(ErrorDetails::invalid_argument(
            format!(
                "unsupported duplicateHeaders policy {other:?}; expected 'suffix', 'last', or 'error'"
            ),
            "sheet",
        )),
    }
}

/// Target cell specification for batch `evaluateCells`.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsEvalTarget {
    /// Worksheet name.
    pub sheet: String,
    /// Zero-based row index.
    pub row: u32,
    /// Zero-based column index.
    pub col: u32,
}

/// Legacy cell comment transferred from Rust to JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsComment {
    /// Zero-based row index.
    pub row: u32,
    /// Zero-based column index.
    pub col: u32,
    /// Comment text body.
    pub text: String,
    /// Optional author name.
    pub author: Option<String>,
}

/// Worksheet table metadata transferred from Rust to JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsTableInfo {
    /// Table name.
    pub name: String,
    /// Zero-based first row.
    pub first_row: u32,
    /// Zero-based first column.
    pub first_col: u32,
    /// Zero-based last row.
    pub last_row: u32,
    /// Zero-based last column.
    pub last_col: u32,
    /// Header column names in order.
    pub columns: Vec<String>,
    /// Optional Excel table style name.
    pub style: Option<String>,
}

/// Explicit row height or column width entry transferred from Rust to JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsAxisMeasure {
    /// Zero-based row or column index.
    pub index: u32,
    /// Explicit size (width in characters or height in points).
    pub size: f64,
}

/// Bounded dense range cell data returned for `Sheet.range(a1Range)`.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsRangeResult {
    /// Zero-based start row of the parsed A1 range.
    pub start_row: u32,
    /// Zero-based start column of the parsed A1 range.
    pub start_col: u32,
    /// Total rows in the dense rectangle.
    pub row_count: u32,
    /// Total columns in the dense rectangle.
    pub col_count: u32,
    /// Populated cells within the rectangle.
    pub cells: Vec<JsCellData>,
}

/// Bounded dense row-cell query options for `Sheet.rows(options)`.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct JsRowQueryOptions {
    /// Optional inclusive start row.
    pub min_row: Option<u32>,
    /// Optional inclusive end row.
    pub max_row: Option<u32>,
    /// Optional inclusive start column.
    pub min_col: Option<u32>,
    /// Optional inclusive end column.
    pub max_col: Option<u32>,
    /// Whether to emit dense rectangular rows padded with `null`.
    pub dense: bool,
}

/// Fast row-object payload bypassing `Cell` construction for `Sheet.toObjects()`.
#[allow(unsafe_code)]
#[napi(object)]
pub struct JsToObjectsData {
    /// Resolved header column names.
    pub headers: Vec<String>,
    /// Row values aligned to `headers` (`null` for missing cells).
    pub rows: Vec<Vec<JsPrimitiveValue>>,
}

/// Raw cell input passed from the JS wrapper to Rust authoring and editing methods.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsCellInput {
    /// Cell kind: `"text"`, `"number"`, `"bool"`, `"date"`, `"error"`, or `"empty"`.
    pub kind: String,
    /// Text or error string payload.
    pub text: Option<String>,
    /// Numeric or Excel date serial payload.
    pub number: Option<f64>,
    /// Boolean payload.
    pub boolean: Option<bool>,
}

/// Convert a `JsCellInput` into a validated `rxls::Cell`.
pub(crate) fn js_input_to_cell(
    input: &JsCellInput,
    location: &'static str,
) -> std::result::Result<rxls::Cell, ErrorDetails> {
    match input.kind.as_str() {
        "text" => Ok(rxls::Cell::Text(input.text.clone().unwrap_or_default())),
        "number" => {
            let n = input.number.ok_or_else(|| {
                ErrorDetails::invalid_argument("numeric cell value is missing", location)
            })?;
            if !n.is_finite() {
                return Err(ErrorDetails::invalid_argument(
                    "numeric cell value must be finite",
                    location,
                ));
            }
            Ok(rxls::Cell::Number(n))
        }
        "bool" => {
            let b = input.boolean.ok_or_else(|| {
                ErrorDetails::invalid_argument("boolean cell value is missing", location)
            })?;
            Ok(rxls::Cell::Bool(b))
        }
        "date" => {
            let serial = input.number.ok_or_else(|| {
                ErrorDetails::invalid_argument("date serial value is missing", location)
            })?;
            if !serial.is_finite() {
                return Err(ErrorDetails::invalid_argument(
                    "date serial must be finite",
                    location,
                ));
            }
            Ok(rxls::Cell::Date(serial))
        }
        "error" => Ok(rxls::Cell::Error(input.text.clone().unwrap_or_default())),
        other => Err(ErrorDetails::invalid_argument(
            format!("unsupported cell value kind {other:?}"),
            location,
        )),
    }
}

/// Raw format specification transferred from JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct JsFormatSpec {
    /// Font family name.
    pub font_name: Option<String>,
    /// Font size in points.
    pub size: Option<u32>,
    /// Hex text color string.
    pub color_hex: Option<String>,
    /// RGB text color triple `[r, g, b]`.
    pub color_rgb: Option<Vec<u32>>,
    /// Bold flag.
    pub bold: Option<bool>,
    /// Italic flag.
    pub italic: Option<bool>,
    /// Underline flag.
    pub underline: Option<bool>,
    /// Strikethrough flag.
    pub strikethrough: Option<bool>,
    /// Hex fill color string.
    pub fill_hex: Option<String>,
    /// RGB fill color triple `[r, g, b]`.
    pub fill_rgb: Option<Vec<u32>>,
    /// Excel number format string.
    pub num_fmt: Option<String>,
    /// Text wrap flag.
    pub wrap: Option<bool>,
    /// Horizontal alignment (`"left"`, `"center"`, `"right"`).
    pub align: Option<String>,
    /// Vertical alignment (`"top"`, `"center"`, `"middle"`, `"bottom"`).
    pub valign: Option<String>,
    /// Indent level.
    pub indent: Option<u32>,
    /// Shrink-to-fit flag.
    pub shrink_to_fit: Option<bool>,
    /// Text rotation angle in degrees.
    pub text_rotation: Option<i32>,
    /// Top border style.
    pub border_top: Option<String>,
    /// Bottom border style.
    pub border_bottom: Option<String>,
    /// Left border style.
    pub border_left: Option<String>,
    /// Right border style.
    pub border_right: Option<String>,
    /// Cell protection locked flag.
    pub locked: Option<bool>,
    /// Formula hidden flag.
    pub hidden: Option<bool>,
}

fn parse_rgb_vec(rgb: &[u32], field: &str) -> std::result::Result<RawColor, ErrorDetails> {
    if rgb.len() != 3 {
        return Err(ErrorDetails::invalid_argument(
            format!("{field} RGB tuple must have exactly 3 integers in 0..=255"),
            "format",
        ));
    }
    let r = u8::try_from(rgb[0]).map_err(|_| {
        ErrorDetails::invalid_argument(format!("{field} red channel out of 0..=255"), "format")
    })?;
    let g = u8::try_from(rgb[1]).map_err(|_| {
        ErrorDetails::invalid_argument(format!("{field} green channel out of 0..=255"), "format")
    })?;
    let b = u8::try_from(rgb[2]).map_err(|_| {
        ErrorDetails::invalid_argument(format!("{field} blue channel out of 0..=255"), "format")
    })?;
    Ok(RawColor::Rgb(r, g, b))
}

/// Parse a `JsColorInput` from separate hex/rgb fields.
pub(crate) fn parse_js_color(
    hex: Option<&str>,
    rgb: Option<&[u32]>,
    field: &str,
) -> std::result::Result<Option<RawColor>, ErrorDetails> {
    match (hex, rgb) {
        (Some(_), Some(_)) => Err(ErrorDetails::invalid_argument(
            format!("pass either hex string or [r, g, b] for {field}, not both"),
            "format",
        )),
        (Some(s), None) => Ok(Some(RawColor::Hex(s.to_string()))),
        (None, Some(v)) => Ok(Some(parse_rgb_vec(v, field)?)),
        (None, None) => Ok(None),
    }
}

/// Convert a `JsFormatSpec` into a validated `rxls::Format`.
pub(crate) fn js_format_to_rust(
    spec: &JsFormatSpec,
) -> std::result::Result<rxls::Format, ErrorDetails> {
    let color = parse_js_color(
        spec.color_hex.as_deref(),
        spec.color_rgb.as_deref(),
        "color",
    )?;
    let fill = parse_js_color(spec.fill_hex.as_deref(), spec.fill_rgb.as_deref(), "fill")?;
    let raw = RawFormatSpec {
        font_name: spec.font_name.clone(),
        size: spec.size,
        color,
        bold: spec.bold,
        italic: spec.italic,
        underline: spec.underline,
        strikethrough: spec.strikethrough,
        fill,
        num_fmt: spec.num_fmt.clone(),
        wrap: spec.wrap,
        align: spec.align.clone(),
        valign: spec.valign.clone(),
        indent: spec.indent,
        shrink_to_fit: spec.shrink_to_fit,
        text_rotation: spec.text_rotation,
        border_top: spec.border_top.clone(),
        border_bottom: spec.border_bottom.clone(),
        border_left: spec.border_left.clone(),
        border_right: spec.border_right.clone(),
        locked: spec.locked,
        hidden: spec.hidden,
    };
    build_format(&raw)
}

/// Rich text run passed from JS to `writeRichText`.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsRichTextRun {
    /// Text content of this run.
    pub text: String,
    /// Optional format specification whose font properties apply to this run.
    pub format: Option<JsFormatSpec>,
}

/// Document properties snapshot or partial patch transferred across N-API.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct JsDocProperties {
    /// Document title.
    pub title: Option<String>,
    /// Document subject.
    pub subject: Option<String>,
    /// Document author/creator.
    pub creator: Option<String>,
    /// Document keywords.
    pub keywords: Option<String>,
    /// Document description.
    pub description: Option<String>,
    /// Last modified by user.
    pub last_modified_by: Option<String>,
    /// Company name.
    pub company: Option<String>,
    /// Creation timestamp (W3CDTF).
    pub created: Option<String>,
}

/// Serializable cell snapshot transferred from Rust to JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsCellData {
    /// Zero-based row index.
    pub row: u32,
    /// Zero-based column index.
    pub col: u32,
    /// Cell kind: `"text"`, `"number"`, `"date"`, `"boolean"`, or `"error"`.
    pub kind: String,
    /// String value for `"text"` and `"error"` kinds.
    pub value_str: Option<String>,
    /// Numeric value for `"number"` and `"date"` kinds.
    pub value_num: Option<f64>,
    /// Boolean value for `"boolean"` kind.
    pub value_bool: Option<bool>,
    /// Formatted display text.
    pub display_text: String,
    /// Formula expression without leading `=`, or `None`.
    pub formula: Option<String>,
    /// Whether the parent workbook uses the 1904 date epoch.
    pub date1904: bool,
}

/// Result of deterministic single-cell formula evaluation.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsFormulaEvaluation {
    /// `"computed"` or `"fallback"`.
    pub status: String,
    /// Cell value kind.
    pub kind: String,
    /// String value if kind is `"text"` or `"error"`.
    pub value_str: Option<String>,
    /// Numeric value if kind is `"number"` or `"date"`.
    pub value_num: Option<f64>,
    /// Boolean value if kind is `"boolean"`.
    pub value_bool: Option<bool>,
    /// Fallback reason code when `status === "fallback"`, else `None`.
    pub reason: Option<String>,
}

/// Hyperlink entry transferred from Rust to JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsHyperlink {
    /// Zero-based row index.
    pub row: u32,
    /// Zero-based column index.
    pub col: u32,
    /// Hyperlink target URL or reference.
    pub target: String,
}

/// Merged range entry transferred from Rust to JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsMergedRange {
    /// Zero-based first row.
    pub first_row: u32,
    /// Zero-based first column.
    pub first_col: u32,
    /// Zero-based last row.
    pub last_row: u32,
    /// Zero-based last column.
    pub last_col: u32,
}

/// Defined name pair transferred from Rust to JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsDefinedName {
    /// Defined name identifier.
    pub name: String,
    /// Formula or reference target.
    pub refers_to: String,
}

/// Worksheet-scoped defined name entry transferred from Rust to JS.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone)]
pub struct JsLocalDefinedName {
    /// Owning worksheet name.
    pub sheet: String,
    /// Defined name identifier.
    pub name: String,
    /// Formula or reference target.
    pub refers_to: String,
}

/// Sheet selector passed from the validated JS layer.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct JsSheetSelector {
    /// Optional non-negative integer sheet index.
    pub index: Option<u32>,
    /// Optional exact sheet name.
    pub name: Option<String>,
}

/// Parse a validated `JsSheetSelector` into a `SheetSelector`.
pub(crate) fn parse_selector(
    selector: Option<&JsSheetSelector>,
) -> std::result::Result<SheetSelector, ErrorDetails> {
    let Some(sel) = selector else {
        return Ok(SheetSelector::Index(0));
    };
    match (sel.index, sel.name.as_ref()) {
        (Some(_), Some(_)) => Err(ErrorDetails::invalid_argument(
            "pass either sheet index or sheetName, not both",
            "sheet_index",
        )),
        (Some(idx), None) => Ok(SheetSelector::Index(idx as usize)),
        (None, Some(name)) => Ok(SheetSelector::Name(name.clone())),
        (None, None) => Ok(SheetSelector::Index(0)),
    }
}

/// CSV export options passed from the validated JS layer.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct JsCsvOptions {
    /// Optional sheet selector.
    pub selector: Option<JsSheetSelector>,
    /// Optional A1 range string (e.g. `"A1:C10"`).
    pub range: Option<String>,
    /// Single-character field delimiter (default `","`).
    pub delimiter: Option<String>,
    /// Record separator (`"lf"` or `"crlf"`, default `"lf"`).
    pub newline: Option<String>,
    /// Prefix UTF-8 BOM when `true`.
    pub bom: Option<bool>,
    /// Formula injection policy (`"preserve"` or `"escape"`).
    pub formula_policy: Option<String>,
    /// Output byte ceiling.
    pub max_output_bytes: Option<f64>,
}

/// HTML/Markdown export options passed from the validated JS layer.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct JsMarkupOptions {
    /// Optional sheet selector.
    pub selector: Option<JsSheetSelector>,
    /// Output byte ceiling.
    pub max_output_bytes: Option<f64>,
}

pub(crate) fn parse_max_output_bytes(raw: Option<f64>) -> std::result::Result<usize, ErrorDetails> {
    let Some(val) = raw else {
        return Ok(rxls::DEFAULT_EXPORT_MAX_BYTES);
    };
    if !val.is_finite() || val < 0.0 || val.fract() != 0.0 || val > 9_007_199_254_740_991.0 {
        return Err(ErrorDetails::invalid_argument(
            "maxOutputBytes must be a non-negative safe integer",
            "output",
        ));
    }
    usize::try_from(val as u64).map_err(|_| {
        ErrorDetails::invalid_argument("maxOutputBytes exceeds platform size limit", "output")
    })
}

pub(crate) fn parse_col(
    col: u32,
    location: &'static str,
) -> std::result::Result<u16, ErrorDetails> {
    u16::try_from(col).map_err(|_| {
        ErrorDetails::invalid_argument(
            format!("column index {col} exceeds u16 range (0..=65535)"),
            location,
        )
    })
}

/// Flatten a `rxls::Cell` into `(kind, str, num, bool, optional_formula)`.
pub(crate) fn cell_to_js_data(
    row: u32,
    col: u16,
    cell: &rxls::Cell,
    display_text: String,
    date1904: bool,
) -> JsCellData {
    let (inner, formula) = match cell {
        rxls::Cell::Formula { formula, cached } => (cached.as_ref(), Some(formula.clone())),
        other => (other, None),
    };
    let (kind, value_str, value_num, value_bool) = match inner {
        rxls::Cell::Text(s) => ("text", Some(s.clone()), None, None),
        rxls::Cell::Number(n) => ("number", None, Some(*n), None),
        rxls::Cell::Date(serial) => ("date", None, Some(*serial), None),
        rxls::Cell::Bool(b) => ("boolean", None, None, Some(*b)),
        rxls::Cell::Error(e) => ("error", Some(e.clone()), None, None),
        rxls::Cell::Formula { cached, .. } => match cached.as_ref() {
            rxls::Cell::Text(s) => ("text", Some(s.clone()), None, None),
            rxls::Cell::Number(n) => ("number", None, Some(*n), None),
            rxls::Cell::Date(serial) => ("date", None, Some(*serial), None),
            rxls::Cell::Bool(b) => ("boolean", None, None, Some(*b)),
            rxls::Cell::Error(e) => ("error", Some(e.clone()), None, None),
            rxls::Cell::Formula { .. } => ("text", Some(String::new()), None, None),
        },
    };
    JsCellData {
        row,
        col: u32::from(col),
        kind: kind.to_string(),
        value_str,
        value_num,
        value_bool,
        display_text,
        formula,
        date1904,
    }
}

pub(crate) struct WorkbookInner {
    pub(crate) workbook: rxls::Workbook,
    pub(crate) format: String,
    pub(crate) package_inventory: Option<PackageInventory>,
}

/// Opaque native handle for a workbook stored inside a JS `External`.
pub struct WorkbookHandle {
    inner: Arc<Mutex<WorkbookInner>>,
}

impl WorkbookHandle {
    pub(crate) fn from_parts(
        workbook: rxls::Workbook,
        format: impl Into<String>,
        package_inventory: Option<PackageInventory>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(WorkbookInner {
                workbook,
                format: format.into(),
                package_inventory,
            })),
        }
    }
}

// ---------- AsyncTask implementations for Workbook ----------

/// Libuv task extracting plain text from a workbook.
pub struct WorkbookTextTask {
    inner: Arc<Mutex<WorkbookInner>>,
}

impl Task for WorkbookTextTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        Ok(guard.workbook.text())
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

/// Libuv task generating diagnose JSON report.
pub struct WorkbookReportTask {
    inner: Arc<Mutex<WorkbookInner>>,
}

impl Task for WorkbookReportTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let mut report =
            rxls::WorkbookReport::from_workbook(guard.format.as_str(), &guard.workbook);
        if let Some(inv) = guard.package_inventory {
            inv.apply_to_report(&mut report);
        }
        Ok(report.to_json())
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

/// Libuv task exporting CSV.
pub struct WorkbookCsvTask {
    inner: Arc<Mutex<WorkbookInner>>,
    selector: SheetSelector,
    range: Option<String>,
    options: rxls::CsvOptions,
}

impl Task for WorkbookCsvTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let ws = resolve_worksheet(&guard.workbook, &self.selector)
            .map_err(ErrorDetails::into_napi_err)?;
        export_sheet_csv(ws, self.range.as_deref(), self.options)
            .map_err(ErrorDetails::into_napi_err)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

/// Libuv task exporting HTML or Markdown.
pub struct WorkbookMarkupTask {
    inner: Arc<Mutex<WorkbookInner>>,
    selector: SheetSelector,
    max_output_bytes: usize,
    is_html: bool,
}

impl Task for WorkbookMarkupTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let ws = resolve_worksheet(&guard.workbook, &self.selector)
            .map_err(ErrorDetails::into_napi_err)?;
        if self.is_html {
            export_sheet_html(ws, self.max_output_bytes).map_err(ErrorDetails::into_napi_err)
        } else {
            export_sheet_markdown(ws, self.max_output_bytes).map_err(ErrorDetails::into_napi_err)
        }
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

/// Libuv task serializing `.xlsx` bytes.
pub struct WorkbookToXlsxTask {
    inner: Arc<Mutex<WorkbookInner>>,
    checked: bool,
}

impl Task for WorkbookToXlsxTask {
    type Output = Vec<u8>;
    type JsValue = Buffer;

    fn compute(&mut self) -> Result<Self::Output> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        if self.checked {
            guard
                .workbook
                .to_xlsx_checked()
                .map_err(|e| ErrorDetails::from_write_error(&e).into_napi_err())
        } else {
            Ok(guard.workbook.to_xlsx())
        }
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(Buffer::from(output))
    }
}

/// Libuv task atomically saving an authored `.xlsx` file.
pub struct WorkbookSaveXlsxTask {
    inner: Arc<Mutex<WorkbookInner>>,
    dest: PathBuf,
    checked: bool,
    overwrite: bool,
}

impl Task for WorkbookSaveXlsxTask {
    type Output = ();
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        if !self.overwrite && self.dest.symlink_metadata().is_ok() {
            return Err(ErrorDetails::overwrite_refused(format!(
                "output path {} already exists; pass {{ overwrite: true }} to replace it",
                self.dest.display()
            ))
            .into_napi_err());
        }
        let bytes = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
            if self.checked {
                guard
                    .workbook
                    .to_xlsx_checked()
                    .map_err(|e| ErrorDetails::from_write_error(&e).into_napi_err())?
            } else {
                guard.workbook.to_xlsx()
            }
        };
        atomic_write_file(&self.dest, &bytes).map_err(ErrorDetails::into_napi_err)
    }

    fn resolve(&mut self, _env: Env, _output: Self::Output) -> Result<Self::JsValue> {
        Ok(())
    }
}

/// Libuv task extracting plain text for a single sheet.
pub struct SheetTextTask {
    inner: Arc<Mutex<WorkbookInner>>,
    index: usize,
}

impl Task for SheetTextTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let sheet = guard.workbook.sheets.get(self.index).ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {} out of range", self.index),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
        Ok(sheet.to_text())
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

fn parse_csv_params(
    opts: Option<JsCsvOptions>,
) -> std::result::Result<(SheetSelector, Option<String>, rxls::CsvOptions), ErrorDetails> {
    let opts = opts.unwrap_or_default();
    let selector = parse_selector(opts.selector.as_ref())?;
    let max_bytes = parse_max_output_bytes(opts.max_output_bytes)?;
    let csv_opts = build_csv_options(
        opts.delimiter.as_deref().unwrap_or(","),
        opts.newline.as_deref().unwrap_or("lf"),
        opts.bom.unwrap_or(false),
        opts.formula_policy.as_deref().unwrap_or("preserve"),
        max_bytes,
    )?;
    Ok((selector, opts.range, csv_opts))
}

/// Detected source format (`"xls"`, `"xlsx"`, `"xlsm"`, `"xlsb"`, or `"ods"`).
#[allow(unsafe_code)]
#[napi]
pub fn workbook_format(handle: &External<WorkbookHandle>) -> Result<String> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard.format.clone())
}

/// True when parsing stopped early due to the retained-text memory budget.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_truncated(handle: &External<WorkbookHandle>) -> Result<bool> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard.workbook.text_truncated)
}

/// True when the workbook uses the 1904 date epoch.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_date1904(handle: &External<WorkbookHandle>) -> Result<bool> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard.workbook.date1904)
}

/// Return all sheet names in workbook order.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_names(handle: &External<WorkbookHandle>) -> Result<Vec<String>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard
        .workbook
        .sheets
        .iter()
        .map(|s| s.name.clone())
        .collect())
}

/// Return the total number of sheets.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_count(handle: &External<WorkbookHandle>) -> Result<u32> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard.workbook.sheets.len() as u32)
}

/// Resolve a sheet selector to its 0-based sheet index.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_resolve_sheet_index(
    handle: &External<WorkbookHandle>,
    selector: JsSheetSelector,
) -> Result<u32> {
    let parsed = parse_selector(Some(&selector)).map_err(ErrorDetails::into_napi_err)?;
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let idx = resolve_sheet_index(&guard.workbook, &parsed).map_err(ErrorDetails::into_napi_err)?;
    Ok(idx as u32)
}

/// Async plain text extraction on the libuv threadpool.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_text_async(handle: &External<WorkbookHandle>) -> AsyncTask<WorkbookTextTask> {
    AsyncTask::new(WorkbookTextTask {
        inner: Arc::clone(&handle.inner),
    })
}

/// Synchronous plain text extraction.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_text_sync(handle: &External<WorkbookHandle>) -> Result<String> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard.workbook.text())
}

/// Async diagnose JSON report on the libuv threadpool.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_report_json_async(
    handle: &External<WorkbookHandle>,
) -> AsyncTask<WorkbookReportTask> {
    AsyncTask::new(WorkbookReportTask {
        inner: Arc::clone(&handle.inner),
    })
}

/// Synchronous diagnose JSON report.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_report_json_sync(handle: &External<WorkbookHandle>) -> Result<String> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let mut report = rxls::WorkbookReport::from_workbook(guard.format.as_str(), &guard.workbook);
    if let Some(inv) = guard.package_inventory {
        inv.apply_to_report(&mut report);
    }
    Ok(report.to_json())
}

/// Return workbook document properties.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_properties(handle: &External<WorkbookHandle>) -> Result<JsDocProperties> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let p = &guard.workbook.properties;
    Ok(JsDocProperties {
        title: p.title.clone(),
        subject: p.subject.clone(),
        creator: p.creator.clone(),
        keywords: p.keywords.clone(),
        description: p.description.clone(),
        last_modified_by: p.last_modified_by.clone(),
        company: p.company.clone(),
        created: p.created.clone(),
    })
}

/// Set document properties (preserving omitted fields).
#[allow(unsafe_code)]
#[napi]
pub fn workbook_set_properties(
    handle: &External<WorkbookHandle>,
    patch: JsDocProperties,
) -> Result<()> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let props = &mut guard.workbook.properties;
    if patch.title.is_some() {
        props.title = patch.title;
    }
    if patch.subject.is_some() {
        props.subject = patch.subject;
    }
    if patch.creator.is_some() {
        props.creator = patch.creator;
    }
    if patch.keywords.is_some() {
        props.keywords = patch.keywords;
    }
    if patch.description.is_some() {
        props.description = patch.description;
    }
    if patch.last_modified_by.is_some() {
        props.last_modified_by = patch.last_modified_by;
    }
    if patch.company.is_some() {
        props.company = patch.company;
    }
    if patch.created.is_some() {
        props.created = patch.created;
    }
    guard.package_inventory = None;
    Ok(())
}

/// Return workbook-global defined names.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_defined_names(handle: &External<WorkbookHandle>) -> Result<Vec<JsDefinedName>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard
        .workbook
        .defined_names
        .iter()
        .map(|(name, refers_to)| JsDefinedName {
            name: name.clone(),
            refers_to: refers_to.clone(),
        })
        .collect())
}

/// Return worksheet-scoped defined names.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_local_defined_names(
    handle: &External<WorkbookHandle>,
) -> Result<Vec<JsLocalDefinedName>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard
        .workbook
        .local_defined_names
        .iter()
        .map(|item| JsLocalDefinedName {
            sheet: item.sheet.clone(),
            name: item.name.clone(),
            refers_to: item.refers_to.clone(),
        })
        .collect())
}

fn formula_eval_to_js(
    eval: rxls::FormulaEvaluation,
    row: u32,
    col: u16,
    date1904: bool,
) -> JsFormulaEvaluation {
    match eval {
        rxls::FormulaEvaluation::Computed(cell) => {
            let d = cell_to_js_data(row, col, &cell, String::new(), date1904);
            JsFormulaEvaluation {
                status: "computed".to_string(),
                kind: d.kind,
                value_str: d.value_str,
                value_num: d.value_num,
                value_bool: d.value_bool,
                reason: None,
            }
        }
        rxls::FormulaEvaluation::Fallback { cached, reason } => {
            let d = cell_to_js_data(row, col, &cached, String::new(), date1904);
            JsFormulaEvaluation {
                status: "fallback".to_string(),
                kind: d.kind,
                value_str: d.value_str,
                value_num: d.value_num,
                value_bool: d.value_bool,
                reason: Some(reason.code().to_string()),
            }
        }
        _ => JsFormulaEvaluation {
            status: "fallback".to_string(),
            kind: "empty".to_string(),
            value_str: None,
            value_num: None,
            value_bool: None,
            reason: Some("unknown".to_string()),
        },
    }
}

/// Return all worksheet table names across the workbook.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_table_names(handle: &External<WorkbookHandle>) -> Result<Vec<String>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(guard
        .workbook
        .table_names()
        .into_iter()
        .map(str::to_string)
        .collect())
}

/// Evaluate a single cell with the deterministic formula evaluator.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_evaluate_cell(
    handle: &External<WorkbookHandle>,
    sheet_name: String,
    row: u32,
    col: u32,
) -> Result<JsFormulaEvaluation> {
    let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let eval = guard.workbook.evaluate_cell(&sheet_name, row, col);
    Ok(formula_eval_to_js(eval, row, col, guard.workbook.date1904))
}

/// Evaluate a batch of cells with one shared evaluator budget.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_evaluate_cells(
    handle: &External<WorkbookHandle>,
    targets: Vec<JsEvalTarget>,
) -> Result<Vec<JsFormulaEvaluation>> {
    let mut parsed: Vec<(String, u32, u16)> = Vec::with_capacity(targets.len());
    for t in targets {
        if t.row > MAX_XLSX_ROW {
            return Err(ErrorDetails::invalid_argument(
                format!("row must be between 0 and {MAX_XLSX_ROW}"),
                "cell",
            )
            .into_napi_err());
        }
        let col = parse_col(t.col, "cell").map_err(ErrorDetails::into_napi_err)?;
        if col > MAX_XLSX_COL {
            return Err(ErrorDetails::invalid_argument(
                format!("col must be between 0 and {MAX_XLSX_COL}"),
                "cell",
            )
            .into_napi_err());
        }
        parsed.push((t.sheet, t.row, col));
    }
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let refs: Vec<(&str, u32, u16)> = parsed
        .iter()
        .map(|(s, r, c)| (s.as_str(), *r, *c))
        .collect();
    let evals = guard.workbook.evaluate_cells(&refs).map_err(|reason| {
        ErrorDetails::simple(
            "work_limit_exceeded",
            format!("batch formula evaluation exceeded limit: {}", reason.code()),
            "workbook",
            Some(reason.code().to_string()),
        )
        .into_napi_err()
    })?;
    let date1904 = guard.workbook.date1904;
    Ok(evals
        .into_iter()
        .zip(parsed.iter())
        .map(|(eval, (_, r, c))| formula_eval_to_js(eval, *r, *c, date1904))
        .collect())
}

/// Async CSV export on the libuv threadpool.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_csv_async(
    handle: &External<WorkbookHandle>,
    options: Option<JsCsvOptions>,
) -> Result<AsyncTask<WorkbookCsvTask>> {
    let (selector, range, csv_opts) =
        parse_csv_params(options).map_err(ErrorDetails::into_napi_err)?;
    Ok(AsyncTask::new(WorkbookCsvTask {
        inner: Arc::clone(&handle.inner),
        selector,
        range,
        options: csv_opts,
    }))
}

/// Synchronous CSV export.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_csv_sync(
    handle: &External<WorkbookHandle>,
    options: Option<JsCsvOptions>,
) -> Result<String> {
    let (selector, range, csv_opts) =
        parse_csv_params(options).map_err(ErrorDetails::into_napi_err)?;
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let ws = resolve_worksheet(&guard.workbook, &selector).map_err(ErrorDetails::into_napi_err)?;
    export_sheet_csv(ws, range.as_deref(), csv_opts).map_err(ErrorDetails::into_napi_err)
}

/// Async HTML export on the libuv threadpool.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_html_async(
    handle: &External<WorkbookHandle>,
    options: Option<JsMarkupOptions>,
) -> Result<AsyncTask<WorkbookMarkupTask>> {
    let opts = options.unwrap_or_default();
    let selector = parse_selector(opts.selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
    let max_output_bytes =
        parse_max_output_bytes(opts.max_output_bytes).map_err(ErrorDetails::into_napi_err)?;
    Ok(AsyncTask::new(WorkbookMarkupTask {
        inner: Arc::clone(&handle.inner),
        selector,
        max_output_bytes,
        is_html: true,
    }))
}

/// Synchronous HTML export.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_html_sync(
    handle: &External<WorkbookHandle>,
    options: Option<JsMarkupOptions>,
) -> Result<String> {
    let opts = options.unwrap_or_default();
    let selector = parse_selector(opts.selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
    let max_output_bytes =
        parse_max_output_bytes(opts.max_output_bytes).map_err(ErrorDetails::into_napi_err)?;
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let ws = resolve_worksheet(&guard.workbook, &selector).map_err(ErrorDetails::into_napi_err)?;
    export_sheet_html(ws, max_output_bytes).map_err(ErrorDetails::into_napi_err)
}

/// Async Markdown export on the libuv threadpool.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_markdown_async(
    handle: &External<WorkbookHandle>,
    options: Option<JsMarkupOptions>,
) -> Result<AsyncTask<WorkbookMarkupTask>> {
    let opts = options.unwrap_or_default();
    let selector = parse_selector(opts.selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
    let max_output_bytes =
        parse_max_output_bytes(opts.max_output_bytes).map_err(ErrorDetails::into_napi_err)?;
    Ok(AsyncTask::new(WorkbookMarkupTask {
        inner: Arc::clone(&handle.inner),
        selector,
        max_output_bytes,
        is_html: false,
    }))
}

/// Synchronous Markdown export.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_markdown_sync(
    handle: &External<WorkbookHandle>,
    options: Option<JsMarkupOptions>,
) -> Result<String> {
    let opts = options.unwrap_or_default();
    let selector = parse_selector(opts.selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
    let max_output_bytes =
        parse_max_output_bytes(opts.max_output_bytes).map_err(ErrorDetails::into_napi_err)?;
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let ws = resolve_worksheet(&guard.workbook, &selector).map_err(ErrorDetails::into_napi_err)?;
    export_sheet_markdown(ws, max_output_bytes).map_err(ErrorDetails::into_napi_err)
}

/// Append a new worksheet and return its 0-based index.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_add_sheet(handle: &External<WorkbookHandle>, name: String) -> Result<u32> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    guard.workbook.add_sheet(&name);
    guard.package_inventory = None;
    Ok(guard.workbook.sheets.len().saturating_sub(1) as u32)
}

/// Add a workbook-global defined name.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_define_name(
    handle: &External<WorkbookHandle>,
    name: String,
    refers_to: String,
) -> Result<()> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    guard.workbook.define_name(&name, &refers_to);
    guard.package_inventory = None;
    Ok(())
}

/// Add a worksheet-scoped defined name.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_define_local_name(
    handle: &External<WorkbookHandle>,
    sheet: String,
    name: String,
    refers_to: String,
) -> Result<()> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    guard.workbook.define_local_name(&sheet, &name, &refers_to);
    guard.package_inventory = None;
    Ok(())
}

/// Set the 0-based active sheet index.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_set_active_sheet(handle: &External<WorkbookHandle>, index: u32) -> Result<()> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    guard.workbook.set_active_sheet(index as usize);
    guard.package_inventory = None;
    Ok(())
}

/// Async `.xlsx` serialization (unchecked best-effort path).
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_xlsx_async(handle: &External<WorkbookHandle>) -> AsyncTask<WorkbookToXlsxTask> {
    AsyncTask::new(WorkbookToXlsxTask {
        inner: Arc::clone(&handle.inner),
        checked: false,
    })
}

/// Synchronous `.xlsx` serialization (unchecked best-effort path).
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_xlsx_sync(handle: &External<WorkbookHandle>) -> Result<Buffer> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    Ok(Buffer::from(guard.workbook.to_xlsx()))
}

/// Async checked `.xlsx` serialization on the libuv threadpool.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_xlsx_checked_async(
    handle: &External<WorkbookHandle>,
) -> AsyncTask<WorkbookToXlsxTask> {
    AsyncTask::new(WorkbookToXlsxTask {
        inner: Arc::clone(&handle.inner),
        checked: true,
    })
}

/// Synchronous checked `.xlsx` serialization.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_to_xlsx_checked_sync(handle: &External<WorkbookHandle>) -> Result<Buffer> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let bytes = guard
        .workbook
        .to_xlsx_checked()
        .map_err(|e| ErrorDetails::from_write_error(&e).into_napi_err())?;
    Ok(Buffer::from(bytes))
}

/// Async atomic `.xlsx` save on the libuv threadpool.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_save_xlsx_async(
    handle: &External<WorkbookHandle>,
    path: String,
    checked: bool,
    overwrite: bool,
) -> AsyncTask<WorkbookSaveXlsxTask> {
    AsyncTask::new(WorkbookSaveXlsxTask {
        inner: Arc::clone(&handle.inner),
        dest: normalized_path(std::path::Path::new(&path)),
        checked,
        overwrite,
    })
}

/// Synchronous atomic `.xlsx` save.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_save_xlsx_sync(
    handle: &External<WorkbookHandle>,
    path: String,
    checked: bool,
    overwrite: bool,
) -> Result<()> {
    let dest = PathBuf::from(path);
    if !overwrite && dest.symlink_metadata().is_ok() {
        return Err(ErrorDetails::overwrite_refused(format!(
            "output path {} already exists; pass {{ overwrite: true }} to replace it",
            dest.display()
        ))
        .into_napi_err());
    }
    let bytes = {
        let guard = handle
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        if checked {
            guard
                .workbook
                .to_xlsx_checked()
                .map_err(|e| ErrorDetails::from_write_error(&e).into_napi_err())?
        } else {
            guard.workbook.to_xlsx()
        }
    };
    atomic_write_file(&dest, &bytes).map_err(ErrorDetails::into_napi_err)
}

// ---------- Sheet-scoped operations addressed by index ----------

/// Return the name of the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_name_at(handle: &External<WorkbookHandle>, index: u32) -> Result<String> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet.name.clone())
}

/// Return the sheet type string (`"worksheet"`, `"chart"`, `"dialog"`, `"macro"`, `"vba"`).
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_type_at(handle: &External<WorkbookHandle>, index: u32) -> Result<String> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    let label = match sheet.sheet_type() {
        rxls::SheetType::WorkSheet => "worksheet",
        rxls::SheetType::ChartSheet => "chart",
        rxls::SheetType::DialogSheet => "dialog",
        rxls::SheetType::MacroSheet => "macro",
        rxls::SheetType::Vba => "vba",
    };
    Ok(label.to_string())
}

/// Return sheet visibility (`"visible"`, `"hidden"`, `"very_hidden"`).
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_visible_at(handle: &External<WorkbookHandle>, index: u32) -> Result<String> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    let label = match sheet.visible() {
        rxls::SheetVisible::Visible => "visible",
        rxls::SheetVisible::Hidden => "hidden",
        rxls::SheetVisible::VeryHidden => "very_hidden",
    };
    Ok(label.to_string())
}

/// Return sheet bounding rectangle `[minRow, minCol, maxRow, maxCol]` or `None`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_dimensions_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Option<Vec<u32>>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet
        .dimensions()
        .map(|(r0, c0, r1, c1)| vec![r0, u32::from(c0), r1, u32::from(c1)]))
}

/// Return all populated cells on the sheet in ascending `(row, col)` order.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_cells_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Vec<JsCellData>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let date1904 = guard.workbook.date1904;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet
        .display_cells()
        .map(|c| cell_to_js_data(c.row, c.col, c.value, c.formatted.to_string(), date1904))
        .collect())
}

/// Look up one cell by `(row, col)` on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_cell_at(
    handle: &External<WorkbookHandle>,
    index: u32,
    row: u32,
    col: u32,
) -> Result<Option<JsCellData>> {
    let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let date1904 = guard.workbook.date1904;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    let Some(cell) = sheet.cell(row, col) else {
        return Ok(None);
    };
    let display = sheet.formatted(row, col).unwrap_or_default().to_string();
    Ok(Some(cell_to_js_data(row, col, cell, display, date1904)))
}

/// Look up one cell by A1 address (e.g. `"B2"`) on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_cell_a1_at(
    handle: &External<WorkbookHandle>,
    index: u32,
    address: String,
) -> Result<Option<JsCellData>> {
    if address.chars().any(char::is_control) {
        return Err(ErrorDetails::invalid_argument(
            format!("invalid A1 cell address {address:?}"),
            "cell",
        )
        .into_napi_err());
    }
    let trimmed = address.trim_matches(' ');
    if trimmed.contains(':') {
        return Err(ErrorDetails::invalid_argument(
            format!("expected a single A1 cell address, got range {address:?}; use sheet.range()"),
            "cell",
        )
        .into_napi_err());
    }
    let (row, col) = parse_a1_cell(trimmed).ok_or_else(|| {
        ErrorDetails::invalid_argument(format!("invalid A1 cell address {address:?}"), "cell")
            .into_napi_err()
    })?;
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let date1904 = guard.workbook.date1904;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    let Some(cell) = sheet.cell(row, col) else {
        return Ok(None);
    };
    let display = sheet.formatted(row, col).unwrap_or_default().to_string();
    Ok(Some(cell_to_js_data(row, col, cell, display, date1904)))
}

/// Return populated cells and rectangular dimensions for an A1 range (e.g. `"A1:C10"`).
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_range_at(
    handle: &External<WorkbookHandle>,
    index: u32,
    a1_range: String,
) -> Result<JsRangeResult> {
    let (r0, c0, r1, c1) = parse_a1_range(&a1_range).ok_or_else(|| {
        ErrorDetails::invalid_argument(format!("invalid A1 cell range {a1_range:?}"), "cell")
            .into_napi_err()
    })?;
    let row_count = u64::from(r1 - r0) + 1;
    let col_count = u64::from(c1 - c0) + 1;
    check_dense_cell_budget(row_count, col_count).map_err(ErrorDetails::into_napi_err)?;

    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let date1904 = guard.workbook.date1904;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    let cells = sheet
        .display_cells_in_range(r0, c0, r1, c1)
        .map(|c| cell_to_js_data(c.row, c.col, c.value, c.formatted.to_string(), date1904))
        .collect();
    Ok(JsRangeResult {
        start_row: r0,
        start_col: u32::from(c0),
        row_count: row_count as u32,
        col_count: col_count as u32,
        cells,
    })
}

fn resolve_row_query_bounds(
    sheet: &rxls::Sheet,
    opts: &JsRowQueryOptions,
) -> std::result::Result<Option<(u32, u16, u32, u16)>, ErrorDetails> {
    let min_r = match opts.min_row {
        Some(v) if v > MAX_XLSX_ROW => {
            return Err(ErrorDetails::invalid_argument(
                format!("minRow must be between 0 and {MAX_XLSX_ROW}"),
                "cell",
            ))
        }
        other => other,
    };
    let max_r = match opts.max_row {
        Some(v) if v > MAX_XLSX_ROW => {
            return Err(ErrorDetails::invalid_argument(
                format!("maxRow must be between 0 and {MAX_XLSX_ROW}"),
                "cell",
            ))
        }
        other => other,
    };
    let min_c = match opts.min_col {
        Some(v) => {
            let c = parse_col(v, "cell")?;
            if c > MAX_XLSX_COL {
                return Err(ErrorDetails::invalid_argument(
                    format!("minCol must be between 0 and {MAX_XLSX_COL}"),
                    "cell",
                ));
            }
            Some(c)
        }
        None => None,
    };
    let max_c = match opts.max_col {
        Some(v) => {
            let c = parse_col(v, "cell")?;
            if c > MAX_XLSX_COL {
                return Err(ErrorDetails::invalid_argument(
                    format!("maxCol must be between 0 and {MAX_XLSX_COL}"),
                    "cell",
                ));
            }
            Some(c)
        }
        None => None,
    };
    if let (Some(r0), Some(r1)) = (min_r, max_r) {
        if r0 > r1 {
            return Err(ErrorDetails::invalid_argument(
                format!("minRow ({r0}) must be <= maxRow ({r1})"),
                "cell",
            ));
        }
    }
    if let (Some(c0), Some(c1)) = (min_c, max_c) {
        if c0 > c1 {
            return Err(ErrorDetails::invalid_argument(
                format!("minCol ({c0}) must be <= maxCol ({c1})"),
                "cell",
            ));
        }
    }
    Ok(match sheet.dimensions() {
        Some((dr0, dc0, dr1, dc1)) => {
            let r0 = min_r.unwrap_or(dr0);
            let r1 = max_r.unwrap_or(dr1);
            let c0 = min_c.unwrap_or(dc0);
            let c1 = max_c.unwrap_or(dc1);
            if r0 > r1 || c0 > c1 {
                None
            } else {
                Some((r0, c0, r1, c1))
            }
        }
        None => {
            if opts.dense {
                match (max_r, max_c) {
                    (Some(r1), Some(c1)) => {
                        let r0 = min_r.unwrap_or(0);
                        let c0 = min_c.unwrap_or(0);
                        if r0 > r1 || c0 > c1 {
                            None
                        } else {
                            Some((r0, c0, r1, c1))
                        }
                    }
                    _ => None,
                }
            } else {
                None
            }
        }
    })
}

/// Fast path returning raw scalar 2D rows (`(string | number | boolean | null)[][]`)
/// directly across N-API, bypassing `JsCellData`, `Cell`, and `Object.freeze`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_rows_values_at(
    handle: &External<WorkbookHandle>,
    index: u32,
    opts: JsRowQueryOptions,
) -> Result<Vec<Vec<JsPrimitiveValue>>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    let Some((r0, c0, r1, c1)) =
        resolve_row_query_bounds(sheet, &opts).map_err(ErrorDetails::into_napi_err)?
    else {
        return Ok(Vec::new());
    };
    if opts.dense {
        let row_count = u64::from(r1 - r0) + 1;
        let col_count = u64::from(c1 - c0) + 1;
        check_dense_cell_budget(row_count, col_count).map_err(ErrorDetails::into_napi_err)?;
        let row_len = row_count as usize;
        let col_len = col_count as usize;
        let mut grid: Vec<Vec<JsPrimitiveValue>> = (0..row_len)
            .map(|_| (0..col_len).map(|_| Either4::D(Null)).collect())
            .collect();
        for (row_idx, cells) in sheet.rows() {
            if row_idx < r0 {
                continue;
            }
            if row_idx > r1 {
                break;
            }
            let r_off = (row_idx - r0) as usize;
            for (col_idx, cell) in cells {
                if col_idx < c0 || col_idx > c1 {
                    continue;
                }
                let c_off = usize::from(col_idx - c0);
                if let Some(slot) = grid.get_mut(r_off).and_then(|row| row.get_mut(c_off)) {
                    *slot = cell_to_primitive(cell);
                }
            }
        }
        Ok(grid)
    } else {
        let mut out: Vec<Vec<JsPrimitiveValue>> = Vec::new();
        for (row_idx, cells) in sheet.rows() {
            if row_idx < r0 {
                continue;
            }
            if row_idx > r1 {
                break;
            }
            let row_vals: Vec<JsPrimitiveValue> = cells
                .into_iter()
                .filter(|(c, _)| *c >= c0 && *c <= c1)
                .map(|(_, cell)| cell_to_primitive(cell))
                .collect();
            if !row_vals.is_empty() {
                out.push(row_vals);
            }
        }
        Ok(out)
    }
}

/// Bounded cell query for `Sheet.rows({ valuesOnly: false, ... })`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_rows_cells_at(
    handle: &External<WorkbookHandle>,
    index: u32,
    opts: JsRowQueryOptions,
) -> Result<JsRangeResult> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let date1904 = guard.workbook.date1904;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    let Some((r0, c0, r1, c1)) =
        resolve_row_query_bounds(sheet, &opts).map_err(ErrorDetails::into_napi_err)?
    else {
        return Ok(JsRangeResult {
            start_row: 0,
            start_col: 0,
            row_count: 0,
            col_count: 0,
            cells: Vec::new(),
        });
    };
    let row_count = u64::from(r1 - r0) + 1;
    let col_count = u64::from(c1 - c0) + 1;
    if opts.dense {
        check_dense_cell_budget(row_count, col_count).map_err(ErrorDetails::into_napi_err)?;
    }
    let cells = sheet
        .display_cells_in_range(r0, c0, r1, c1)
        .map(|c| cell_to_js_data(c.row, c.col, c.value, c.formatted.to_string(), date1904))
        .collect();
    Ok(JsRangeResult {
        start_row: r0,
        start_col: u32::from(c0),
        row_count: row_count as u32,
        col_count: col_count as u32,
        cells,
    })
}

/// Fast path returning headers and aligned row values for `Sheet.toObjects()` / `toJson()`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_to_objects_data_at(
    handle: &External<WorkbookHandle>,
    index: u32,
    header_row: u32,
    raw: bool,
    duplicate_headers: String,
) -> Result<JsToObjectsData> {
    if header_row > MAX_XLSX_ROW {
        return Err(ErrorDetails::invalid_argument(
            format!("headerRow must be between 0 and {MAX_XLSX_ROW}"),
            "sheet",
        )
        .into_napi_err());
    }
    if !matches!(duplicate_headers.as_str(), "suffix" | "last" | "error") {
        return Err(ErrorDetails::invalid_argument(
            format!(
                "unsupported duplicateHeaders policy {duplicate_headers:?}; expected 'suffix', 'last', or 'error'"
            ),
            "sheet",
        )
        .into_napi_err());
    }
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    let Some((_, dc0, dr1, dc1)) = sheet.dimensions() else {
        return Ok(JsToObjectsData {
            headers: Vec::new(),
            rows: Vec::new(),
        });
    };
    if header_row > dr1 {
        return Ok(JsToObjectsData {
            headers: Vec::new(),
            rows: Vec::new(),
        });
    }
    let col_len = usize::from(dc1 - dc0) + 1;
    let mut raw_headers = Vec::with_capacity(col_len);
    for col in dc0..=dc1 {
        let text = sheet
            .formatted(header_row, col)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("col_{}", usize::from(col) + 1));
        raw_headers.push(text);
    }
    let headers = resolve_duplicate_headers(raw_headers, &duplicate_headers)
        .map_err(ErrorDetails::into_napi_err)?;

    let mut rows: Vec<Vec<JsPrimitiveValue>> = Vec::new();
    let mut total_cells: u64 = 0;

    if raw {
        for (row_idx, cells) in sheet.rows() {
            if row_idx <= header_row || cells.is_empty() {
                continue;
            }
            total_cells = total_cells.saturating_add(col_len as u64);
            if total_cells > MAX_DENSE_CELLS {
                return Err(ErrorDetails::simple(
                    "work_limit_exceeded",
                    format!("toObjects extraction exceeds maximum {MAX_DENSE_CELLS} cells"),
                    "output",
                    Some(format!("dense cell limit is {MAX_DENSE_CELLS}")),
                )
                .into_napi_err());
            }
            let mut row_vals: Vec<JsPrimitiveValue> =
                (0..col_len).map(|_| Either4::D(Null)).collect();
            for (col_idx, cell) in cells {
                if col_idx < dc0 || col_idx > dc1 {
                    continue;
                }
                let c_off = usize::from(col_idx - dc0);
                if let Some(slot) = row_vals.get_mut(c_off) {
                    *slot = cell_to_primitive(cell);
                }
            }
            rows.push(row_vals);
        }
    } else {
        let mut current_row: Option<u32> = None;
        for cell in sheet.display_cells() {
            if cell.row <= header_row || cell.col < dc0 || cell.col > dc1 {
                continue;
            }
            if current_row != Some(cell.row) {
                total_cells = total_cells.saturating_add(col_len as u64);
                if total_cells > MAX_DENSE_CELLS {
                    return Err(ErrorDetails::simple(
                        "work_limit_exceeded",
                        format!("toObjects extraction exceeds maximum {MAX_DENSE_CELLS} cells"),
                        "output",
                        Some(format!("dense cell limit is {MAX_DENSE_CELLS}")),
                    )
                    .into_napi_err());
                }
                current_row = Some(cell.row);
                rows.push((0..col_len).map(|_| Either4::D(Null)).collect());
            }
            let c_off = usize::from(cell.col - dc0);
            if let Some(slot) = rows.last_mut().and_then(|row| row.get_mut(c_off)) {
                *slot = Either4::A(cell.formatted.to_string());
            }
        }
    }

    Ok(JsToObjectsData { headers, rows })
}

/// Return legacy comments on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_comments_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Vec<JsComment>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet
        .comments()
        .iter()
        .map(|c| JsComment {
            row: c.row,
            col: u32::from(c.col),
            text: c.text.clone(),
            author: c.author.clone(),
        })
        .collect())
}

/// Return worksheet tables on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_tables_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Vec<JsTableInfo>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet
        .tables()
        .iter()
        .map(|t| JsTableInfo {
            name: t.name.clone(),
            first_row: t.range.0,
            first_col: u32::from(t.range.1),
            last_row: t.range.2,
            last_col: u32::from(t.range.3),
            columns: t.columns.clone(),
            style: t.style.clone(),
        })
        .collect())
}

/// Return explicit column widths on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_column_widths_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Vec<JsAxisMeasure>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet
        .column_widths()
        .iter()
        .map(|(&col, &w)| JsAxisMeasure {
            index: u32::from(col),
            size: f64::from(w),
        })
        .collect())
}

/// Return explicit row heights on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_row_heights_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Vec<JsAxisMeasure>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet
        .row_heights()
        .iter()
        .map(|(&row, &h)| JsAxisMeasure {
            index: row,
            size: f64::from(h),
        })
        .collect())
}

/// Return sorted zero-based hidden row indices on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_hidden_rows_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Vec<u32>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet.hidden_rows().iter().copied().collect())
}

/// Return sorted zero-based hidden column indices on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_hidden_columns_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Vec<u32>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet
        .hidden_columns()
        .iter()
        .map(|&c| u32::from(c))
        .collect())
}

/// Return the autofilter range on the sheet at `index`, or `None`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_autofilter_range_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Option<JsMergedRange>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet
        .autofilter_range()
        .map(|(r0, c0, r1, c1)| JsMergedRange {
            first_row: r0,
            first_col: u32::from(c0),
            last_row: r1,
            last_col: u32::from(c1),
        }))
}

/// Return the worksheet tab color as `"#RRGGBB"` on the sheet at `index`, or `None`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_tab_color_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Option<String>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet.tab_color().map(|c| {
        let [r, g, b] = c.as_rgb();
        format!("#{r:02X}{g:02X}{b:02X}")
    }))
}

/// Return merged cell ranges for the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_merged_ranges_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Vec<JsMergedRange>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet
        .merged_ranges()
        .iter()
        .map(|&(r0, c0, r1, c1)| JsMergedRange {
            first_row: r0,
            first_col: u32::from(c0),
            last_row: r1,
            last_col: u32::from(c1),
        })
        .collect())
}

/// Return hyperlinks for the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_hyperlinks_at(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> Result<Vec<JsHyperlink>> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    let read_links = sheet.hyperlinks();
    if !read_links.is_empty() {
        return Ok(read_links
            .iter()
            .map(|(r, c, url)| JsHyperlink {
                row: *r,
                col: u32::from(*c),
                target: url.clone(),
            })
            .collect());
    }
    Ok(sheet
        .display_cells()
        .filter_map(|cell| {
            cell.hyperlink.map(|url| JsHyperlink {
                row: cell.row,
                col: u32::from(cell.col),
                target: url.to_string(),
            })
        })
        .collect())
}

/// Async sheet text extraction on the libuv threadpool.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_text_async(
    handle: &External<WorkbookHandle>,
    index: u32,
) -> AsyncTask<SheetTextTask> {
    AsyncTask::new(SheetTextTask {
        inner: Arc::clone(&handle.inner),
        index: index as usize,
    })
}

/// Synchronous sheet text extraction.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_text_sync(handle: &External<WorkbookHandle>, index: u32) -> Result<String> {
    let guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard.workbook.sheets.get(index as usize).ok_or_else(|| {
        ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet index {index} out of range"),
            "sheet_index",
            None,
        )
        .into_napi_err()
    })?;
    Ok(sheet.to_text())
}

/// Write a scalar cell value with optional format on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_write(
    handle: &External<WorkbookHandle>,
    index: u32,
    row: u32,
    col: u32,
    value: JsCellInput,
    format: Option<JsFormatSpec>,
) -> Result<()> {
    let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let cell = js_input_to_cell(&value, "cell").map_err(ErrorDetails::into_napi_err)?;
    let rust_fmt = match &format {
        Some(f) => Some(js_format_to_rust(f).map_err(ErrorDetails::into_napi_err)?),
        None => None,
    };
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    match &rust_fmt {
        Some(fmt) => sheet.write_with_format(row, col, cell, fmt),
        None => sheet.write(row, col, cell),
    }
    guard.package_inventory = None;
    Ok(())
}

/// Write a formula and optional cached scalar value on the sheet at `index`.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn workbook_sheet_write_formula(
    handle: &External<WorkbookHandle>,
    index: u32,
    row: u32,
    col: u32,
    formula: String,
    cached: Option<JsCellInput>,
    format: Option<JsFormatSpec>,
) -> Result<()> {
    let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let cached_cell = match &cached {
        Some(val) if val.kind != "empty" => {
            js_input_to_cell(val, "cell").map_err(ErrorDetails::into_napi_err)?
        }
        _ => rxls::Cell::Text(String::new()),
    };
    let rust_fmt = match &format {
        Some(f) => Some(js_format_to_rust(f).map_err(ErrorDetails::into_napi_err)?),
        None => None,
    };
    let normalized = formula.trim_start_matches('=');
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    match &rust_fmt {
        Some(fmt) => sheet.write_formula_with_format(row, col, normalized, cached_cell, fmt),
        None => sheet.write_formula(row, col, normalized, cached_cell),
    }
    guard.package_inventory = None;
    Ok(())
}

/// Write rich text runs on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_write_rich_text(
    handle: &External<WorkbookHandle>,
    index: u32,
    row: u32,
    col: u32,
    runs: Vec<JsRichTextRun>,
    format: Option<JsFormatSpec>,
) -> Result<()> {
    let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let mut parsed_runs = Vec::with_capacity(runs.len());
    for run in runs {
        let font = match &run.format {
            Some(spec) => {
                let f = js_format_to_rust(spec).map_err(ErrorDetails::into_napi_err)?;
                f.as_cell_style().font.clone().unwrap_or_default()
            }
            None => rxls::Font::default(),
        };
        parsed_runs.push(rxls::TextRun::new(run.text, font));
    }
    let rust_fmt = match &format {
        Some(f) => Some(js_format_to_rust(f).map_err(ErrorDetails::into_napi_err)?),
        None => None,
    };
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    match &rust_fmt {
        Some(fmt) => sheet.write_rich_with_format(row, col, parsed_runs, fmt),
        None => sheet.write_rich(row, col, parsed_runs),
    }
    guard.package_inventory = None;
    Ok(())
}

/// Write a hyperlink on the sheet at `index`.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn workbook_sheet_write_url(
    handle: &External<WorkbookHandle>,
    index: u32,
    row: u32,
    col: u32,
    url: String,
    text: Option<String>,
    format: Option<JsFormatSpec>,
) -> Result<()> {
    let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let display = text.as_deref().unwrap_or(&url);
    let rust_fmt = match &format {
        Some(f) => Some(js_format_to_rust(f).map_err(ErrorDetails::into_napi_err)?),
        None => None,
    };
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    match &rust_fmt {
        Some(fmt) => sheet.write_url_with_text_and_format(row, col, &url, display, fmt),
        None => sheet.write_url(row, col, &url, display),
    }
    guard.package_inventory = None;
    Ok(())
}

/// Merge a rectangular range on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_merge(
    handle: &External<WorkbookHandle>,
    index: u32,
    first_row: u32,
    first_col: u32,
    last_row: u32,
    last_col: u32,
) -> Result<()> {
    let c0 = parse_col(first_col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let c1 = parse_col(last_col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    sheet.merge(first_row, c0, last_row, c1);
    guard.package_inventory = None;
    Ok(())
}

/// Merge a rectangular range and write text to its top-left cell.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn workbook_sheet_merge_range(
    handle: &External<WorkbookHandle>,
    index: u32,
    first_row: u32,
    first_col: u32,
    last_row: u32,
    last_col: u32,
    value: String,
    format: Option<JsFormatSpec>,
) -> Result<()> {
    let c0 = parse_col(first_col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let c1 = parse_col(last_col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let rust_fmt = match &format {
        Some(f) => Some(js_format_to_rust(f).map_err(ErrorDetails::into_napi_err)?),
        None => None,
    };
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    match &rust_fmt {
        Some(fmt) => sheet.merge_range(first_row, c0, last_row, c1, &value, fmt),
        None => {
            sheet.merge(first_row, c0, last_row, c1);
            sheet.write(first_row, c0, value);
        }
    }
    guard.package_inventory = None;
    Ok(())
}

/// Set column width on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_set_column_width(
    handle: &External<WorkbookHandle>,
    index: u32,
    col: u32,
    width: f64,
) -> Result<()> {
    let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let width_f32 = if width == 0.0 { 0.0 } else { width as f32 };
    if !width.is_finite() || width < 0.0 || !width_f32.is_finite() {
        return Err(ErrorDetails::invalid_argument(
            "column width must be finite within f32 range and >= 0",
            "cell",
        )
        .into_napi_err());
    }
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    sheet.set_col_width(col, width_f32);
    guard.package_inventory = None;
    Ok(())
}

/// Set row height on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_set_row_height(
    handle: &External<WorkbookHandle>,
    index: u32,
    row: u32,
    points: f64,
) -> Result<()> {
    let points_f32 = if points == 0.0 { 0.0 } else { points as f32 };
    if !points.is_finite() || points < 0.0 || !points_f32.is_finite() {
        return Err(ErrorDetails::invalid_argument(
            "row height must be finite within f32 range and >= 0",
            "cell",
        )
        .into_napi_err());
    }
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    sheet.set_row_height(row, points_f32);
    guard.package_inventory = None;
    Ok(())
}

/// Freeze panes on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_freeze_panes(
    handle: &External<WorkbookHandle>,
    index: u32,
    row: u32,
    col: u32,
) -> Result<()> {
    let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    sheet.freeze_panes(row, col);
    guard.package_inventory = None;
    Ok(())
}

/// Set autofilter on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_set_autofilter(
    handle: &External<WorkbookHandle>,
    index: u32,
    first_row: u32,
    first_col: u32,
    last_row: u32,
    last_col: u32,
) -> Result<()> {
    let c0 = parse_col(first_col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let c1 = parse_col(last_col, "cell").map_err(ErrorDetails::into_napi_err)?;
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    sheet.autofilter(first_row, c0, last_row, c1);
    guard.package_inventory = None;
    Ok(())
}

/// Hide the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_hide(handle: &External<WorkbookHandle>, index: u32) -> Result<()> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    sheet.hide();
    guard.package_inventory = None;
    Ok(())
}

/// Mark the sheet at `index` as very hidden.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_hide_very(handle: &External<WorkbookHandle>, index: u32) -> Result<()> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    sheet.hide_very();
    guard.package_inventory = None;
    Ok(())
}

/// Set the tab color of the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_set_tab_color(
    handle: &External<WorkbookHandle>,
    index: u32,
    color_hex: Option<String>,
    color_rgb: Option<Vec<u32>>,
) -> Result<()> {
    let raw_color = parse_js_color(color_hex.as_deref(), color_rgb.as_deref(), "tabColor")
        .map_err(ErrorDetails::into_napi_err)?
        .ok_or_else(|| {
            ErrorDetails::invalid_argument(
                "color must be a hex string '#RRGGBB' or [r, g, b] tuple",
                "format",
            )
            .into_napi_err()
        })?;
    let parsed = parse_raw_color(&raw_color).map_err(ErrorDetails::into_napi_err)?;
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    sheet.set_tab_color(parsed);
    guard.package_inventory = None;
    Ok(())
}

/// Enable automatic column width fitting on the sheet at `index`.
#[allow(unsafe_code)]
#[napi]
pub fn workbook_sheet_set_autofit(handle: &External<WorkbookHandle>, index: u32) -> Result<()> {
    let mut guard = handle
        .inner
        .lock()
        .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
    let sheet = guard
        .workbook
        .sheets
        .get_mut(index as usize)
        .ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("sheet index {index} out of range"),
                "sheet_index",
                None,
            )
            .into_napi_err()
        })?;
    sheet.set_autofit();
    guard.package_inventory = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::resolve_duplicate_headers;
    use std::time::Instant;

    #[test]
    fn duplicate_headers_resolution_is_linear_and_preserves_collision_order() {
        let mixed = vec![
            "col".to_string(),
            "col_2".to_string(),
            "col".to_string(),
            "col".to_string(),
            "col_2".to_string(),
        ];
        assert_eq!(
            resolve_duplicate_headers(mixed, "suffix").unwrap(),
            vec!["col", "col_2", "col_3", "col_4", "col_2_2"]
        );

        let count = 10_000usize;
        let many = vec!["dup".to_string(); count];
        let start = Instant::now();
        let resolved = resolve_duplicate_headers(many, "suffix").unwrap();
        let elapsed = start.elapsed();
        assert_eq!(resolved.len(), count);
        assert_eq!(resolved[0], "dup");
        assert_eq!(resolved[1], "dup_2");
        assert_eq!(resolved[count - 1], format!("dup_{count}"));
        assert!(
            elapsed.as_millis() < 500,
            "expected linear duplicate header resolution (<500ms), took {elapsed:?}"
        );
    }
}
