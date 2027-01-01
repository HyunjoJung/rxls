//! N-API wrappers for `rxls::Workbook`, sheets, cells, authoring, and bounded exports.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use napi::bindgen_prelude::*;
use napi_derive::napi;

use crate::error::{atomic_write_file, normalized_path, ErrorDetails};
use crate::export::{
    build_csv_options, export_sheet_csv, export_sheet_html, export_sheet_markdown,
    resolve_sheet_index, resolve_worksheet, SheetSelector,
};
use crate::format::{build_format, parse_raw_color, RawColor, RawFormatSpec};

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
    pub(crate) source_bytes: Option<Vec<u8>>,
}

/// Native workbook handle wrapped by the JS `Workbook` class.
#[allow(unsafe_code)]
#[napi]
pub struct NativeWorkbook {
    inner: Arc<Mutex<WorkbookInner>>,
}

impl NativeWorkbook {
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
        let report = match guard.source_bytes.as_deref() {
            Some(bytes) => rxls::WorkbookReport::from_workbook_with_package(
                guard.format.as_str(),
                &guard.workbook,
                bytes,
            ),
            None => rxls::WorkbookReport::from_workbook(guard.format.as_str(), &guard.workbook),
        };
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

#[allow(unsafe_code)]
#[napi]
impl NativeWorkbook {
    /// Detected source format (`"xls"`, `"xlsx"`, `"xlsm"`, `"xlsb"`, or `"ods"`).
    #[napi(getter)]
    pub fn format(&self) -> Result<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        Ok(guard.format.clone())
    }

    /// True when parsing stopped early due to the retained-text memory budget.
    #[napi(getter)]
    pub fn truncated(&self) -> Result<bool> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        Ok(guard.workbook.text_truncated)
    }

    /// True when the workbook uses the 1904 date epoch.
    #[napi(getter)]
    pub fn date1904(&self) -> Result<bool> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        Ok(guard.workbook.date1904)
    }

    /// Return all sheet names in workbook order.
    #[napi]
    pub fn sheet_names(&self) -> Result<Vec<String>> {
        let guard = self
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
    #[napi]
    pub fn sheet_count(&self) -> Result<u32> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        Ok(guard.workbook.sheets.len() as u32)
    }

    /// Resolve a sheet selector to its 0-based sheet index.
    #[napi]
    pub fn resolve_sheet_index(&self, selector: JsSheetSelector) -> Result<u32> {
        let parsed = parse_selector(Some(&selector)).map_err(ErrorDetails::into_napi_err)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let idx =
            resolve_sheet_index(&guard.workbook, &parsed).map_err(ErrorDetails::into_napi_err)?;
        Ok(idx as u32)
    }

    /// Async plain text extraction on the libuv threadpool.
    #[napi]
    pub fn text_async(&self) -> AsyncTask<WorkbookTextTask> {
        AsyncTask::new(WorkbookTextTask {
            inner: Arc::clone(&self.inner),
        })
    }

    /// Synchronous plain text extraction.
    #[napi]
    pub fn text_sync(&self) -> Result<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        Ok(guard.workbook.text())
    }

    /// Async diagnose JSON report on the libuv threadpool.
    #[napi]
    pub fn report_json_async(&self) -> AsyncTask<WorkbookReportTask> {
        AsyncTask::new(WorkbookReportTask {
            inner: Arc::clone(&self.inner),
        })
    }

    /// Synchronous diagnose JSON report.
    #[napi]
    pub fn report_json_sync(&self) -> Result<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let report = match guard.source_bytes.as_deref() {
            Some(bytes) => rxls::WorkbookReport::from_workbook_with_package(
                guard.format.as_str(),
                &guard.workbook,
                bytes,
            ),
            None => rxls::WorkbookReport::from_workbook(guard.format.as_str(), &guard.workbook),
        };
        Ok(report.to_json())
    }

    /// Return workbook document properties.
    #[napi]
    pub fn properties(&self) -> Result<JsDocProperties> {
        let guard = self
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
    #[napi]
    pub fn set_properties(&self, patch: JsDocProperties) -> Result<()> {
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Return workbook-global defined names.
    #[napi]
    pub fn defined_names(&self) -> Result<Vec<JsDefinedName>> {
        let guard = self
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
    #[napi]
    pub fn local_defined_names(&self) -> Result<Vec<JsLocalDefinedName>> {
        let guard = self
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

    /// Evaluate a single cell with the deterministic formula evaluator.
    #[napi]
    pub fn evaluate_cell(
        &self,
        sheet_name: String,
        row: u32,
        col: u32,
    ) -> Result<JsFormulaEvaluation> {
        let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let eval = guard.workbook.evaluate_cell(&sheet_name, row, col);
        Ok(match eval {
            rxls::FormulaEvaluation::Computed(cell) => {
                let d = cell_to_js_data(row, col, &cell, String::new(), guard.workbook.date1904);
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
                let d = cell_to_js_data(row, col, &cached, String::new(), guard.workbook.date1904);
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
        })
    }

    /// Async CSV export on the libuv threadpool.
    #[napi]
    pub fn to_csv_async(
        &self,
        options: Option<JsCsvOptions>,
    ) -> Result<AsyncTask<WorkbookCsvTask>> {
        let (selector, range, csv_opts) =
            parse_csv_params(options).map_err(ErrorDetails::into_napi_err)?;
        Ok(AsyncTask::new(WorkbookCsvTask {
            inner: Arc::clone(&self.inner),
            selector,
            range,
            options: csv_opts,
        }))
    }

    /// Synchronous CSV export.
    #[napi]
    pub fn to_csv_sync(&self, options: Option<JsCsvOptions>) -> Result<String> {
        let (selector, range, csv_opts) =
            parse_csv_params(options).map_err(ErrorDetails::into_napi_err)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let ws =
            resolve_worksheet(&guard.workbook, &selector).map_err(ErrorDetails::into_napi_err)?;
        export_sheet_csv(ws, range.as_deref(), csv_opts).map_err(ErrorDetails::into_napi_err)
    }

    /// Async HTML export on the libuv threadpool.
    #[napi]
    pub fn to_html_async(
        &self,
        options: Option<JsMarkupOptions>,
    ) -> Result<AsyncTask<WorkbookMarkupTask>> {
        let opts = options.unwrap_or_default();
        let selector =
            parse_selector(opts.selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
        let max_output_bytes =
            parse_max_output_bytes(opts.max_output_bytes).map_err(ErrorDetails::into_napi_err)?;
        Ok(AsyncTask::new(WorkbookMarkupTask {
            inner: Arc::clone(&self.inner),
            selector,
            max_output_bytes,
            is_html: true,
        }))
    }

    /// Synchronous HTML export.
    #[napi]
    pub fn to_html_sync(&self, options: Option<JsMarkupOptions>) -> Result<String> {
        let opts = options.unwrap_or_default();
        let selector =
            parse_selector(opts.selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
        let max_output_bytes =
            parse_max_output_bytes(opts.max_output_bytes).map_err(ErrorDetails::into_napi_err)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let ws =
            resolve_worksheet(&guard.workbook, &selector).map_err(ErrorDetails::into_napi_err)?;
        export_sheet_html(ws, max_output_bytes).map_err(ErrorDetails::into_napi_err)
    }

    /// Async Markdown export on the libuv threadpool.
    #[napi]
    pub fn to_markdown_async(
        &self,
        options: Option<JsMarkupOptions>,
    ) -> Result<AsyncTask<WorkbookMarkupTask>> {
        let opts = options.unwrap_or_default();
        let selector =
            parse_selector(opts.selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
        let max_output_bytes =
            parse_max_output_bytes(opts.max_output_bytes).map_err(ErrorDetails::into_napi_err)?;
        Ok(AsyncTask::new(WorkbookMarkupTask {
            inner: Arc::clone(&self.inner),
            selector,
            max_output_bytes,
            is_html: false,
        }))
    }

    /// Synchronous Markdown export.
    #[napi]
    pub fn to_markdown_sync(&self, options: Option<JsMarkupOptions>) -> Result<String> {
        let opts = options.unwrap_or_default();
        let selector =
            parse_selector(opts.selector.as_ref()).map_err(ErrorDetails::into_napi_err)?;
        let max_output_bytes =
            parse_max_output_bytes(opts.max_output_bytes).map_err(ErrorDetails::into_napi_err)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        let ws =
            resolve_worksheet(&guard.workbook, &selector).map_err(ErrorDetails::into_napi_err)?;
        export_sheet_markdown(ws, max_output_bytes).map_err(ErrorDetails::into_napi_err)
    }

    /// Append a new worksheet and return its 0-based index.
    #[napi]
    pub fn add_sheet(&self, name: String) -> Result<u32> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        guard.workbook.add_sheet(&name);
        guard.source_bytes = None;
        Ok(guard.workbook.sheets.len().saturating_sub(1) as u32)
    }

    /// Add a workbook-global defined name.
    #[napi]
    pub fn define_name(&self, name: String, refers_to: String) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        guard.workbook.define_name(&name, &refers_to);
        guard.source_bytes = None;
        Ok(())
    }

    /// Add a worksheet-scoped defined name.
    #[napi]
    pub fn define_local_name(&self, sheet: String, name: String, refers_to: String) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        guard.workbook.define_local_name(&sheet, &name, &refers_to);
        guard.source_bytes = None;
        Ok(())
    }

    /// Set the 0-based active sheet index.
    #[napi]
    pub fn set_active_sheet(&self, index: u32) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        guard.workbook.set_active_sheet(index as usize);
        guard.source_bytes = None;
        Ok(())
    }

    /// Async `.xlsx` serialization (unchecked best-effort path).
    #[napi]
    pub fn to_xlsx_async(&self) -> AsyncTask<WorkbookToXlsxTask> {
        AsyncTask::new(WorkbookToXlsxTask {
            inner: Arc::clone(&self.inner),
            checked: false,
        })
    }

    /// Synchronous `.xlsx` serialization (unchecked best-effort path).
    #[napi]
    pub fn to_xlsx_sync(&self) -> Result<Buffer> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorDetails::internal_lock().into_napi_err())?;
        Ok(Buffer::from(guard.workbook.to_xlsx()))
    }

    /// Async checked `.xlsx` serialization on the libuv threadpool.
    #[napi]
    pub fn to_xlsx_checked_async(&self) -> AsyncTask<WorkbookToXlsxTask> {
        AsyncTask::new(WorkbookToXlsxTask {
            inner: Arc::clone(&self.inner),
            checked: true,
        })
    }

    /// Synchronous checked `.xlsx` serialization.
    #[napi]
    pub fn to_xlsx_checked_sync(&self) -> Result<Buffer> {
        let guard = self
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
    #[napi]
    pub fn save_xlsx_async(
        &self,
        path: String,
        checked: bool,
        overwrite: bool,
    ) -> AsyncTask<WorkbookSaveXlsxTask> {
        AsyncTask::new(WorkbookSaveXlsxTask {
            inner: Arc::clone(&self.inner),
            dest: normalized_path(std::path::Path::new(&path)),
            checked,
            overwrite,
        })
    }

    /// Synchronous atomic `.xlsx` save.
    #[napi]
    pub fn save_xlsx_sync(&self, path: String, checked: bool, overwrite: bool) -> Result<()> {
        let dest = PathBuf::from(path);
        if !overwrite && dest.symlink_metadata().is_ok() {
            return Err(ErrorDetails::overwrite_refused(format!(
                "output path {} already exists; pass {{ overwrite: true }} to replace it",
                dest.display()
            ))
            .into_napi_err());
        }
        let bytes = {
            let guard = self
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
    #[napi]
    pub fn sheet_name_at(&self, index: u32) -> Result<String> {
        let guard = self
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
    #[napi]
    pub fn sheet_type_at(&self, index: u32) -> Result<String> {
        let guard = self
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
    #[napi]
    pub fn sheet_visible_at(&self, index: u32) -> Result<String> {
        let guard = self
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
    #[napi]
    pub fn sheet_dimensions_at(&self, index: u32) -> Result<Option<Vec<u32>>> {
        let guard = self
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
    #[napi]
    pub fn sheet_cells_at(&self, index: u32) -> Result<Vec<JsCellData>> {
        let guard = self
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
    #[napi]
    pub fn sheet_cell_at(&self, index: u32, row: u32, col: u32) -> Result<Option<JsCellData>> {
        let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
        let guard = self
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

    /// Return merged cell ranges for the sheet at `index`.
    #[napi]
    pub fn sheet_merged_ranges_at(&self, index: u32) -> Result<Vec<JsMergedRange>> {
        let guard = self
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
    #[napi]
    pub fn sheet_hyperlinks_at(&self, index: u32) -> Result<Vec<JsHyperlink>> {
        let guard = self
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
    #[napi]
    pub fn sheet_text_async(&self, index: u32) -> AsyncTask<SheetTextTask> {
        AsyncTask::new(SheetTextTask {
            inner: Arc::clone(&self.inner),
            index: index as usize,
        })
    }

    /// Synchronous sheet text extraction.
    #[napi]
    pub fn sheet_text_sync(&self, index: u32) -> Result<String> {
        let guard = self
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
    #[napi]
    pub fn sheet_write(
        &self,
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
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Write a formula and optional cached scalar value on the sheet at `index`.
    #[napi]
    pub fn sheet_write_formula(
        &self,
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
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Write rich text runs on the sheet at `index`.
    #[napi]
    pub fn sheet_write_rich_text(
        &self,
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
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Write a hyperlink on the sheet at `index`.
    #[napi]
    pub fn sheet_write_url(
        &self,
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
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Merge a rectangular range on the sheet at `index`.
    #[napi]
    pub fn sheet_merge(
        &self,
        index: u32,
        first_row: u32,
        first_col: u32,
        last_row: u32,
        last_col: u32,
    ) -> Result<()> {
        let c0 = parse_col(first_col, "cell").map_err(ErrorDetails::into_napi_err)?;
        let c1 = parse_col(last_col, "cell").map_err(ErrorDetails::into_napi_err)?;
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Merge a rectangular range and write text to its top-left cell.
    #[allow(clippy::too_many_arguments)]
    #[napi]
    pub fn sheet_merge_range(
        &self,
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
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Set column width on the sheet at `index`.
    #[napi]
    pub fn sheet_set_column_width(&self, index: u32, col: u32, width: f64) -> Result<()> {
        let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
        let width_f32 = width as f32;
        if !width.is_finite() || width < 0.0 || !width_f32.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "column width must be finite within f32 range and >= 0",
                "cell",
            )
            .into_napi_err());
        }
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Set row height on the sheet at `index`.
    #[napi]
    pub fn sheet_set_row_height(&self, index: u32, row: u32, points: f64) -> Result<()> {
        let points_f32 = points as f32;
        if !points.is_finite() || points < 0.0 || !points_f32.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "row height must be finite within f32 range and >= 0",
                "cell",
            )
            .into_napi_err());
        }
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Freeze panes on the sheet at `index`.
    #[napi]
    pub fn sheet_freeze_panes(&self, index: u32, row: u32, col: u32) -> Result<()> {
        let col = parse_col(col, "cell").map_err(ErrorDetails::into_napi_err)?;
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Set autofilter on the sheet at `index`.
    #[napi]
    pub fn sheet_set_autofilter(
        &self,
        index: u32,
        first_row: u32,
        first_col: u32,
        last_row: u32,
        last_col: u32,
    ) -> Result<()> {
        let c0 = parse_col(first_col, "cell").map_err(ErrorDetails::into_napi_err)?;
        let c1 = parse_col(last_col, "cell").map_err(ErrorDetails::into_napi_err)?;
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Hide the sheet at `index`.
    #[napi]
    pub fn sheet_hide(&self, index: u32) -> Result<()> {
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Mark the sheet at `index` as very hidden.
    #[napi]
    pub fn sheet_hide_very(&self, index: u32) -> Result<()> {
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Set the tab color of the sheet at `index`.
    #[napi]
    pub fn sheet_set_tab_color(
        &self,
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
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }

    /// Enable automatic column width fitting on the sheet at `index`.
    #[napi]
    pub fn sheet_set_autofit(&self, index: u32) -> Result<()> {
        let mut guard = self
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
        guard.source_bytes = None;
        Ok(())
    }
}
