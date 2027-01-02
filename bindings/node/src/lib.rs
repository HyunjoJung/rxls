//! Node.js native bindings (`napi-rs`) for the `rxls` spreadsheet toolkit.
//!
//! Pure Rust modules (`error`, `export`, `format`, `options`) enforce
//! `#![forbid(unsafe_code)]`; FFI modules forbid manual `unsafe` via
//! `#![deny(unsafe_code)]` with targeted `#[allow(unsafe_code)]` restricted to
//! `#[napi]` macro expansions. Panic-inducing clippy lints are denied in
//! non-test builds so malformed inputs always surface as structured `RxlsError`
//! objects.

#![deny(unsafe_code)]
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
        reason = "malformed input must never panic Node.js; return RxlsError instead"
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
use std::path::PathBuf;

use napi::bindgen_prelude::*;
use napi::{JsExternal, ScopedTask};
use napi_derive::napi;

use crate::error::{
    check_sync_input_budget, check_zip_declared_inflated_bytes, datetime_parts_to_excel_serial,
    detect_format, extract_package_inventory, normalized_path, open_regular_file,
    read_bounded_file, ErrorDetails, PackageInventory, DEFAULT_SYNC_MAX_INPUT_BYTES,
};
use crate::options::{
    build_open_options, validate_editable_options, EditableOptions, RawOpenOptions,
};
use crate::reader::ReaderSource;
pub use crate::reader::{
    reader_close, reader_date1904, reader_inflated_bytes_used, reader_read_worksheet_cells_async,
    reader_read_worksheet_cells_sync, reader_remaining_inflated_bytes, reader_sheet_metadata,
    reader_sheet_names, JsSheetMetadata, ReadWorksheetCellsTask, ReaderHandle,
};
pub use crate::spreadsheet::{
    spreadsheet_add_sheet, spreadsheet_append_row, spreadsheet_begin_transaction,
    spreadsheet_can_edit, spreadsheet_clear_cell, spreadsheet_clear_freeze_panes,
    spreadsheet_clear_range, spreadsheet_commit_transaction_async,
    spreadsheet_commit_transaction_sync, spreadsheet_date1904, spreadsheet_delete_comment,
    spreadsheet_delete_hyperlink, spreadsheet_delete_sheet, spreadsheet_edit_capability,
    spreadsheet_edited_parts, spreadsheet_format, spreadsheet_merge_cells,
    spreadsheet_read_only_reason, spreadsheet_rename_sheet, spreadsheet_rollback_transaction,
    spreadsheet_save_async, spreadsheet_save_sync, spreadsheet_save_to_async,
    spreadsheet_save_to_sync, spreadsheet_set_active_sheet, spreadsheet_set_cell,
    spreadsheet_set_cell_range, spreadsheet_set_column_hidden, spreadsheet_set_column_width,
    spreadsheet_set_comment, spreadsheet_set_defined_name, spreadsheet_set_document_properties,
    spreadsheet_set_external_hyperlink, spreadsheet_set_formula,
    spreadsheet_set_formula_cached_values, spreadsheet_set_freeze_panes,
    spreadsheet_set_internal_hyperlink, spreadsheet_set_print_area, spreadsheet_set_row_height,
    spreadsheet_set_row_hidden, spreadsheet_set_sheet_tab_color, spreadsheet_set_sheet_visibility,
    spreadsheet_set_table_range, spreadsheet_unmerge_cells, spreadsheet_workbook,
    JsFormulaCachedUpdate, SpreadsheetCommitTask, SpreadsheetHandle, SpreadsheetSaveTask,
    SpreadsheetSaveToTask,
};
use crate::workbook::js_format_to_rust;
pub use crate::workbook::{
    workbook_add_sheet, workbook_date1904, workbook_define_local_name, workbook_define_name,
    workbook_defined_names, workbook_evaluate_cell, workbook_evaluate_cells, workbook_format,
    workbook_local_defined_names, workbook_properties, workbook_report_json_async,
    workbook_report_json_sync, workbook_resolve_sheet_index, workbook_save_xlsx_async,
    workbook_save_xlsx_sync, workbook_set_active_sheet, workbook_set_properties,
    workbook_sheet_autofilter_range_at, workbook_sheet_cell_a1_at, workbook_sheet_cell_at,
    workbook_sheet_cells_at, workbook_sheet_column_widths_at, workbook_sheet_comments_at,
    workbook_sheet_count, workbook_sheet_dimensions_at, workbook_sheet_freeze_panes,
    workbook_sheet_hidden_columns_at, workbook_sheet_hidden_rows_at, workbook_sheet_hide,
    workbook_sheet_hide_very, workbook_sheet_hyperlinks_at, workbook_sheet_merge,
    workbook_sheet_merge_range, workbook_sheet_merged_ranges_at, workbook_sheet_name_at,
    workbook_sheet_names, workbook_sheet_range_at, workbook_sheet_row_heights_at,
    workbook_sheet_rows_cells_at, workbook_sheet_rows_values_at, workbook_sheet_set_autofilter,
    workbook_sheet_set_autofit, workbook_sheet_set_column_width, workbook_sheet_set_row_height,
    workbook_sheet_set_tab_color, workbook_sheet_tab_color_at, workbook_sheet_tables_at,
    workbook_sheet_text_async, workbook_sheet_text_sync, workbook_sheet_to_objects_data_at,
    workbook_sheet_type_at, workbook_sheet_visible_at, workbook_sheet_write,
    workbook_sheet_write_formula, workbook_sheet_write_rich_text, workbook_sheet_write_url,
    workbook_table_names, workbook_text_async, workbook_text_sync, workbook_to_csv_async,
    workbook_to_csv_sync, workbook_to_html_async, workbook_to_html_sync,
    workbook_to_markdown_async, workbook_to_markdown_sync, workbook_to_xlsx_async,
    workbook_to_xlsx_checked_async, workbook_to_xlsx_checked_sync, workbook_to_xlsx_sync,
    workbook_truncated, JsAxisMeasure, JsCellData, JsCellInput, JsComment, JsCsvOptions,
    JsDefinedName, JsDocProperties, JsEvalTarget, JsFormatSpec, JsFormulaEvaluation, JsHyperlink,
    JsLocalDefinedName, JsMarkupOptions, JsMergedRange, JsPrimitiveValue, JsRangeResult,
    JsRichTextRun, JsRowQueryOptions, JsSheetSelector, JsTableInfo, JsToObjectsData, SheetTextTask,
    WorkbookCsvTask, WorkbookHandle, WorkbookMarkupTask, WorkbookReportTask, WorkbookSaveXlsxTask,
    WorkbookTextTask, WorkbookToXlsxTask,
};

/// Raw open options object transferred from JavaScript.
#[allow(unsafe_code)]
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct JsOpenOptions {
    /// Forced ANSI codepage override for legacy BIFF5/7 `.xls` files.
    pub codepage: Option<f64>,
    /// Workbook-wide retained cell and metadata memory budget in bytes.
    pub max_retained_bytes: Option<f64>,
    /// Cumulative ZIP inflated-bytes limit across package entries in bytes.
    pub max_inflated_bytes: Option<f64>,
    /// Workbook-wide retained style-clone budget in bytes.
    pub max_style_bytes: Option<f64>,
    /// Workbook-wide retained embedded-image budget in bytes.
    pub max_image_bytes: Option<f64>,
    /// Maximum number of worksheets accepted in one workbook.
    pub max_sheets: Option<f64>,
    /// Optional worksheet name filter for selective DOM loading.
    pub sheet_names: Option<Vec<String>>,
}

impl From<JsOpenOptions> for RawOpenOptions {
    fn from(value: JsOpenOptions) -> Self {
        Self {
            codepage: value.codepage,
            max_retained_bytes: value.max_retained_bytes,
            max_inflated_bytes: value.max_inflated_bytes,
            max_style_bytes: value.max_style_bytes,
            max_image_bytes: value.max_image_bytes,
            max_sheets: value.max_sheets,
            sheet_names: value.sheet_names,
        }
    }
}

fn has_indexable_text(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_alphanumeric() || ('가'..='힣').contains(&c))
}

fn open_bytes_impl(
    bytes: &[u8],
    opts: Option<rxls::OpenOptions>,
) -> std::result::Result<(rxls::Workbook, String, Option<PackageInventory>), ErrorDetails> {
    let workbook = match &opts {
        Some(o) => rxls::Workbook::open_with_options(bytes, o),
        None => rxls::Workbook::open(bytes),
    }
    .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
    let fmt = detect_format(bytes, None).to_string();
    let inv = extract_package_inventory(bytes);
    Ok((workbook, fmt, inv))
}

fn open_path_impl(
    file_path: PathBuf,
    opts: Option<rxls::OpenOptions>,
    max_file_bytes: u64,
) -> std::result::Result<(rxls::Workbook, String, Option<PackageInventory>), ErrorDetails> {
    let bytes = read_bounded_file(&file_path, max_file_bytes)?;
    let workbook = match &opts {
        Some(o) => rxls::Workbook::open_with_options(&bytes, o),
        None => rxls::Workbook::open(&bytes),
    }
    .map_err(|e| ErrorDetails::from_rxls_error(&e))?;
    let fmt = detect_format(&bytes, Some(&file_path)).to_string();
    let inv = extract_package_inventory(&bytes);
    drop(bytes);
    Ok((workbook, fmt, inv))
}

fn extract_text_impl(
    bytes: &[u8],
    opts: Option<rxls::OpenOptions>,
) -> std::result::Result<String, ErrorDetails> {
    match opts {
        None => rxls::extract_text(bytes).map_err(|e| ErrorDetails::from_rxls_error(&e)),
        Some(o) => {
            let wb = rxls::Workbook::open_with_options(bytes, &o)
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

fn extract_text_path_impl(
    file_path: PathBuf,
    opts: Option<rxls::OpenOptions>,
    max_file_bytes: u64,
) -> std::result::Result<String, ErrorDetails> {
    let bytes = read_bounded_file(&file_path, max_file_bytes)?;
    extract_text_impl(&bytes, opts)
}

fn open_editable_bytes_impl(
    bytes: Vec<u8>,
    editable_opts: EditableOptions,
) -> std::result::Result<(rxls::Spreadsheet, String), ErrorDetails> {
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
                "workbook contains {} sheets; configured maxSheets limit is {}",
                spreadsheet.workbook().sheets.len(),
                editable_opts.max_sheets
            ),
            "workbook",
            None,
        ));
    }
    let fmt = detect_format(&bytes, None).to_string();
    Ok((spreadsheet, fmt))
}

fn open_editable_path_impl(
    file_path: PathBuf,
    editable_opts: EditableOptions,
    max_file_bytes: u64,
) -> std::result::Result<(rxls::Spreadsheet, String, PathBuf), ErrorDetails> {
    let bytes = read_bounded_file(&file_path, max_file_bytes)?;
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
                "workbook contains {} sheets; configured maxSheets limit is {}",
                spreadsheet.workbook().sheets.len(),
                editable_opts.max_sheets
            ),
            "workbook",
            None,
        ));
    }
    let fmt = detect_format(&bytes, Some(&canonical_src)).to_string();
    Ok((spreadsheet, fmt, canonical_src))
}

// ---------- AsyncTask types for top-level operations ----------

/// Libuv task opening a workbook from memory.
pub struct OpenBytesTask {
    bytes: Vec<u8>,
    options: Option<rxls::OpenOptions>,
}

impl<'task> ScopedTask<'task> for OpenBytesTask {
    type Output = WorkbookHandle;
    type JsValue = JsExternal<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        let bytes = std::mem::take(&mut self.bytes);
        let opts = self.options.take();
        let (wb, fmt, inv) = open_bytes_impl(&bytes, opts).map_err(ErrorDetails::into_napi_err)?;
        drop(bytes);
        Ok(WorkbookHandle::from_parts(wb, fmt, inv))
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        External::new(output).into_js_external(env)
    }
}

/// Libuv task opening a workbook from a filesystem path.
pub struct OpenPathTask {
    path: PathBuf,
    options: Option<rxls::OpenOptions>,
    max_file_bytes: u64,
}

impl<'task> ScopedTask<'task> for OpenPathTask {
    type Output = WorkbookHandle;
    type JsValue = JsExternal<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        let path = std::mem::take(&mut self.path);
        let opts = self.options.take();
        let (wb, fmt, inv) =
            open_path_impl(path, opts, self.max_file_bytes).map_err(ErrorDetails::into_napi_err)?;
        Ok(WorkbookHandle::from_parts(wb, fmt, inv))
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        External::new(output).into_js_external(env)
    }
}

/// Libuv task extracting plain text from bytes.
pub struct ExtractTextTask {
    bytes: Vec<u8>,
    options: Option<rxls::OpenOptions>,
}

impl Task for ExtractTextTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        let bytes = std::mem::take(&mut self.bytes);
        let opts = self.options.take();
        extract_text_impl(&bytes, opts).map_err(ErrorDetails::into_napi_err)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

/// Libuv task extracting plain text from a filesystem path.
pub struct ExtractTextPathTask {
    path: PathBuf,
    options: Option<rxls::OpenOptions>,
    max_file_bytes: u64,
}

impl Task for ExtractTextPathTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<Self::Output> {
        let path = std::mem::take(&mut self.path);
        let opts = self.options.take();
        extract_text_path_impl(path, opts, self.max_file_bytes).map_err(ErrorDetails::into_napi_err)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

/// Libuv task opening an editable spreadsheet from bytes.
pub struct OpenEditableBytesTask {
    bytes: Vec<u8>,
    editable_opts: EditableOptions,
}

impl<'task> ScopedTask<'task> for OpenEditableBytesTask {
    type Output = (rxls::Spreadsheet, String);
    type JsValue = JsExternal<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        let bytes = std::mem::take(&mut self.bytes);
        open_editable_bytes_impl(bytes, self.editable_opts).map_err(ErrorDetails::into_napi_err)
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        let (sp, fmt) = output;
        External::new(SpreadsheetHandle::from_parts(sp, fmt, None)).into_js_external(env)
    }
}

/// Libuv task opening an editable spreadsheet from a filesystem path.
pub struct OpenEditablePathTask {
    path: PathBuf,
    editable_opts: EditableOptions,
}

impl<'task> ScopedTask<'task> for OpenEditablePathTask {
    type Output = (rxls::Spreadsheet, String, PathBuf);
    type JsValue = JsExternal<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        let path = std::mem::take(&mut self.path);
        open_editable_path_impl(
            path,
            self.editable_opts,
            self.editable_opts.max_inflated_bytes,
        )
        .map_err(ErrorDetails::into_napi_err)
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        let (sp, fmt, canonical_src) = output;
        External::new(SpreadsheetHandle::from_parts(sp, fmt, Some(canonical_src)))
            .into_js_external(env)
    }
}

/// Libuv task opening a lazy streaming `WorkbookReader` from bytes.
pub struct OpenReaderBytesTask {
    bytes: Vec<u8>,
    options: rxls::OpenOptions,
}

impl<'task> ScopedTask<'task> for OpenReaderBytesTask {
    type Output = ReaderHandle;
    type JsValue = JsExternal<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        let bytes = std::mem::take(&mut self.bytes);
        let reader = rxls::WorkbookReader::open_with_options(
            ReaderSource::Bytes(Cursor::new(bytes)),
            &self.options,
        )
        .map_err(|e| ErrorDetails::from_rxls_error(&e).into_napi_err())?;
        Ok(ReaderHandle::new(reader))
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        External::new(output).into_js_external(env)
    }
}

/// Libuv task opening a lazy streaming `WorkbookReader` from a file path.
pub struct OpenReaderPathTask {
    path: PathBuf,
    options: rxls::OpenOptions,
}

impl<'task> ScopedTask<'task> for OpenReaderPathTask {
    type Output = ReaderHandle;
    type JsValue = JsExternal<'task>;

    fn compute(&mut self) -> Result<Self::Output> {
        let file = open_regular_file(&self.path, None).map_err(ErrorDetails::into_napi_err)?;
        let reader =
            rxls::WorkbookReader::open_with_options(ReaderSource::File(file), &self.options)
                .map_err(|e| ErrorDetails::from_rxls_error(&e).into_napi_err())?;
        Ok(ReaderHandle::new(reader))
    }

    fn resolve(&mut self, env: &'task Env, output: Self::Output) -> Result<Self::JsValue> {
        External::new(output).into_js_external(env)
    }
}

// ---------- Exported N-API functions ----------

/// Return the native binding crate version.
#[allow(unsafe_code)]
#[napi]
pub fn native_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Return the default export output byte ceiling.
#[allow(unsafe_code)]
#[napi]
pub fn default_export_max_bytes() -> f64 {
    rxls::DEFAULT_EXPORT_MAX_BYTES as f64
}

/// Return the synchronous API input byte ceiling (32 MiB).
#[allow(unsafe_code)]
#[napi]
pub fn default_sync_max_input_bytes() -> f64 {
    DEFAULT_SYNC_MAX_INPUT_BYTES as f64
}

/// Validate a `JsFormatSpec` immediately (used by `new Format(...)`).
#[allow(unsafe_code)]
#[napi]
pub fn validate_format_spec(spec: JsFormatSpec) -> Result<()> {
    let _ = js_format_to_rust(&spec).map_err(ErrorDetails::into_napi_err)?;
    Ok(())
}

/// Decode an Excel serial date into `[year, month, day, hour, minute, second]`.
#[allow(unsafe_code)]
#[napi]
pub fn excel_serial_to_datetime(serial: f64, date1904: bool) -> Option<Vec<f64>> {
    let dt = rxls::excel_serial_to_datetime(serial, date1904)?;
    if !(1..=9999).contains(&dt.year) {
        return None;
    }
    Some(vec![
        dt.year as f64,
        f64::from(dt.month),
        f64::from(dt.day),
        f64::from(dt.hour),
        f64::from(dt.minute),
        f64::from(dt.second),
    ])
}

/// Convert validated UTC calendar parts to an Excel date serial number.
#[allow(unsafe_code, clippy::too_many_arguments)]
#[napi]
pub fn datetime_parts_to_excel_serial_native(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    millisecond: u32,
    date1904: bool,
) -> Result<f64> {
    datetime_parts_to_excel_serial(
        i64::from(year),
        month,
        day,
        hour,
        minute,
        second,
        millisecond,
        date1904,
    )
    .map_err(ErrorDetails::into_napi_err)
}

/// Create a new empty workbook for `.xlsx` authoring.
#[allow(unsafe_code)]
#[napi]
pub fn create_workbook_native() -> External<WorkbookHandle> {
    External::new(WorkbookHandle::from_parts(
        rxls::Workbook::new(),
        "xlsx",
        None,
    ))
}

/// Open a workbook asynchronously from a `Uint8Array` / `Buffer`.
#[allow(unsafe_code)]
#[napi]
pub fn open_async(
    data: Uint8Array,
    options: Option<JsOpenOptions>,
) -> Result<AsyncTask<OpenBytesTask>> {
    let opts = build_open_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    Ok(AsyncTask::new(OpenBytesTask {
        bytes: data.as_ref().to_vec(),
        options: opts,
    }))
}

/// Open a workbook synchronously from a `Uint8Array` / `Buffer` (capped at 32 MiB).
#[allow(unsafe_code)]
#[napi]
pub fn open_sync(
    data: Uint8Array,
    options: Option<JsOpenOptions>,
) -> Result<External<WorkbookHandle>> {
    let slice = data.as_ref();
    check_sync_input_budget(slice.len() as u64, "open()").map_err(ErrorDetails::into_napi_err)?;
    let opts = build_open_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    let (wb, fmt, inv) = open_bytes_impl(slice, opts).map_err(ErrorDetails::into_napi_err)?;
    Ok(External::new(WorkbookHandle::from_parts(wb, fmt, inv)))
}

/// Open a workbook asynchronously from a filesystem path.
#[allow(unsafe_code)]
#[napi]
pub fn open_path_async(
    path: String,
    options: Option<JsOpenOptions>,
) -> Result<AsyncTask<OpenPathTask>> {
    let opts = build_open_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    let max_file_bytes = opts.as_ref().map_or_else(
        || rxls::OpenOptions::default().inflated_bytes_limit(),
        rxls::OpenOptions::inflated_bytes_limit,
    );
    Ok(AsyncTask::new(OpenPathTask {
        path: normalized_path(std::path::Path::new(&path)),
        options: opts,
        max_file_bytes,
    }))
}

/// Open a workbook synchronously from a filesystem path (capped at 32 MiB).
#[allow(unsafe_code)]
#[napi]
pub fn open_path_sync(
    path: String,
    options: Option<JsOpenOptions>,
) -> Result<External<WorkbookHandle>> {
    let opts = build_open_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    let configured_limit = opts.as_ref().map_or_else(
        || rxls::OpenOptions::default().inflated_bytes_limit(),
        rxls::OpenOptions::inflated_bytes_limit,
    );
    let file_path = PathBuf::from(path);
    // Validate regular file before File::open so FIFOs/directories never block,
    // then re-check after opening and enforce the sync 32 MiB budget.
    let pre_meta = std::fs::metadata(&file_path).map_err(|e| {
        ErrorDetails::io_error("failed to inspect workbook file", &e).into_napi_err()
    })?;
    if !pre_meta.is_file() {
        return Err(ErrorDetails::invalid_argument(
            "workbook path must refer to a regular file",
            "path",
        )
        .into_napi_err());
    }
    let meta = std::fs::File::open(&file_path)
        .and_then(|f| f.metadata())
        .map_err(|e| ErrorDetails::io_error("failed to read workbook file", &e).into_napi_err())?;
    if !meta.is_file() {
        return Err(ErrorDetails::invalid_argument(
            "workbook path must refer to a regular file",
            "path",
        )
        .into_napi_err());
    }
    check_sync_input_budget(meta.len(), "openPath()").map_err(ErrorDetails::into_napi_err)?;
    let max_file_bytes = configured_limit.min(DEFAULT_SYNC_MAX_INPUT_BYTES);
    let (wb, fmt, inv) =
        open_path_impl(file_path, opts, max_file_bytes).map_err(ErrorDetails::into_napi_err)?;
    Ok(External::new(WorkbookHandle::from_parts(wb, fmt, inv)))
}

/// Extract plain text asynchronously from a `Uint8Array` / `Buffer`.
#[allow(unsafe_code)]
#[napi]
pub fn extract_text_async(
    data: Uint8Array,
    options: Option<JsOpenOptions>,
) -> Result<AsyncTask<ExtractTextTask>> {
    let opts = build_open_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    Ok(AsyncTask::new(ExtractTextTask {
        bytes: data.as_ref().to_vec(),
        options: opts,
    }))
}

/// Extract plain text synchronously from a `Uint8Array` / `Buffer` (capped at 32 MiB).
#[allow(unsafe_code)]
#[napi]
pub fn extract_text_sync(data: Uint8Array, options: Option<JsOpenOptions>) -> Result<String> {
    let slice = data.as_ref();
    check_sync_input_budget(slice.len() as u64, "extractText()")
        .map_err(ErrorDetails::into_napi_err)?;
    let opts = build_open_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    extract_text_impl(slice, opts).map_err(ErrorDetails::into_napi_err)
}

/// Extract plain text asynchronously from a filesystem path.
#[allow(unsafe_code)]
#[napi]
pub fn extract_text_path_async(
    path: String,
    options: Option<JsOpenOptions>,
) -> Result<AsyncTask<ExtractTextPathTask>> {
    let opts = build_open_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    let max_file_bytes = opts.as_ref().map_or_else(
        || rxls::OpenOptions::default().inflated_bytes_limit(),
        rxls::OpenOptions::inflated_bytes_limit,
    );
    Ok(AsyncTask::new(ExtractTextPathTask {
        path: normalized_path(std::path::Path::new(&path)),
        options: opts,
        max_file_bytes,
    }))
}

/// Extract plain text synchronously from a filesystem path (capped at 32 MiB).
#[allow(unsafe_code)]
#[napi]
pub fn extract_text_path_sync(path: String, options: Option<JsOpenOptions>) -> Result<String> {
    let opts = build_open_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    let configured_limit = opts.as_ref().map_or_else(
        || rxls::OpenOptions::default().inflated_bytes_limit(),
        rxls::OpenOptions::inflated_bytes_limit,
    );
    let file_path = PathBuf::from(path);
    let pre_meta = std::fs::metadata(&file_path).map_err(|e| {
        ErrorDetails::io_error("failed to inspect workbook file", &e).into_napi_err()
    })?;
    if !pre_meta.is_file() {
        return Err(ErrorDetails::invalid_argument(
            "workbook path must refer to a regular file",
            "path",
        )
        .into_napi_err());
    }
    let meta = std::fs::File::open(&file_path)
        .and_then(|f| f.metadata())
        .map_err(|e| ErrorDetails::io_error("failed to read workbook file", &e).into_napi_err())?;
    if !meta.is_file() {
        return Err(ErrorDetails::invalid_argument(
            "workbook path must refer to a regular file",
            "path",
        )
        .into_napi_err());
    }
    check_sync_input_budget(meta.len(), "extractTextPath()")
        .map_err(ErrorDetails::into_napi_err)?;
    let max_file_bytes = configured_limit.min(DEFAULT_SYNC_MAX_INPUT_BYTES);
    extract_text_path_impl(file_path, opts, max_file_bytes).map_err(ErrorDetails::into_napi_err)
}

/// Open an editable spreadsheet asynchronously from a `Uint8Array` / `Buffer`.
#[allow(unsafe_code)]
#[napi]
pub fn open_editable_async(
    data: Uint8Array,
    options: Option<JsOpenOptions>,
) -> Result<AsyncTask<OpenEditableBytesTask>> {
    let editable_opts =
        validate_editable_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    Ok(AsyncTask::new(OpenEditableBytesTask {
        bytes: data.as_ref().to_vec(),
        editable_opts,
    }))
}

/// Open an editable spreadsheet synchronously from a `Uint8Array` / `Buffer` (capped at 32 MiB).
#[allow(unsafe_code)]
#[napi]
pub fn open_editable_sync(
    data: Uint8Array,
    options: Option<JsOpenOptions>,
) -> Result<External<SpreadsheetHandle>> {
    let editable_opts =
        validate_editable_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    let slice = data.as_ref();
    check_sync_input_budget(slice.len() as u64, "openEditable()")
        .map_err(ErrorDetails::into_napi_err)?;
    let (sp, fmt) = open_editable_bytes_impl(slice.to_vec(), editable_opts)
        .map_err(ErrorDetails::into_napi_err)?;
    Ok(External::new(SpreadsheetHandle::from_parts(sp, fmt, None)))
}

/// Open an editable spreadsheet asynchronously from a filesystem path.
#[allow(unsafe_code)]
#[napi]
pub fn open_editable_path_async(
    path: String,
    options: Option<JsOpenOptions>,
) -> Result<AsyncTask<OpenEditablePathTask>> {
    let editable_opts =
        validate_editable_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    Ok(AsyncTask::new(OpenEditablePathTask {
        path: normalized_path(std::path::Path::new(&path)),
        editable_opts,
    }))
}

/// Open an editable spreadsheet synchronously from a filesystem path (capped at 32 MiB).
#[allow(unsafe_code)]
#[napi]
pub fn open_editable_path_sync(
    path: String,
    options: Option<JsOpenOptions>,
) -> Result<External<SpreadsheetHandle>> {
    let editable_opts =
        validate_editable_options(options.map(Into::into)).map_err(ErrorDetails::into_napi_err)?;
    let file_path = PathBuf::from(path);
    let pre_meta = std::fs::metadata(&file_path).map_err(|e| {
        ErrorDetails::io_error("failed to inspect workbook file", &e).into_napi_err()
    })?;
    if !pre_meta.is_file() {
        return Err(ErrorDetails::invalid_argument(
            "workbook path must refer to a regular file",
            "path",
        )
        .into_napi_err());
    }
    let meta = std::fs::File::open(&file_path)
        .and_then(|f| f.metadata())
        .map_err(|e| ErrorDetails::io_error("failed to read workbook file", &e).into_napi_err())?;
    if !meta.is_file() {
        return Err(ErrorDetails::invalid_argument(
            "workbook path must refer to a regular file",
            "path",
        )
        .into_napi_err());
    }
    check_sync_input_budget(meta.len(), "openEditablePath()")
        .map_err(ErrorDetails::into_napi_err)?;
    let max_file_bytes = editable_opts
        .max_inflated_bytes
        .min(DEFAULT_SYNC_MAX_INPUT_BYTES);
    let (sp, fmt, canonical_src) =
        open_editable_path_impl(file_path, editable_opts, max_file_bytes)
            .map_err(ErrorDetails::into_napi_err)?;
    Ok(External::new(SpreadsheetHandle::from_parts(
        sp,
        fmt,
        Some(canonical_src),
    )))
}

/// Open a lazy streaming `WorkbookReader` asynchronously from a `Uint8Array` / `Buffer`.
#[allow(unsafe_code)]
#[napi]
pub fn open_reader_async(
    data: Uint8Array,
    options: Option<JsOpenOptions>,
) -> Result<AsyncTask<OpenReaderBytesTask>> {
    let opts = build_open_options(options.map(Into::into))
        .map_err(ErrorDetails::into_napi_err)?
        .unwrap_or_default();
    Ok(AsyncTask::new(OpenReaderBytesTask {
        bytes: data.as_ref().to_vec(),
        options: opts,
    }))
}

/// Open a lazy streaming `WorkbookReader` synchronously from a `Uint8Array` / `Buffer` (capped at 32 MiB).
#[allow(unsafe_code)]
#[napi]
pub fn open_reader_sync(
    data: Uint8Array,
    options: Option<JsOpenOptions>,
) -> Result<External<ReaderHandle>> {
    let slice = data.as_ref();
    check_sync_input_budget(slice.len() as u64, "openReader()")
        .map_err(ErrorDetails::into_napi_err)?;
    let opts = build_open_options(options.map(Into::into))
        .map_err(ErrorDetails::into_napi_err)?
        .unwrap_or_default();
    let reader = rxls::WorkbookReader::open_with_options(
        ReaderSource::Bytes(Cursor::new(slice.to_vec())),
        &opts,
    )
    .map_err(|e| ErrorDetails::from_rxls_error(&e).into_napi_err())?;
    Ok(External::new(ReaderHandle::new(reader)))
}

/// Open a lazy streaming `WorkbookReader` asynchronously from a filesystem path.
#[allow(unsafe_code)]
#[napi]
pub fn open_reader_path_async(
    path: String,
    options: Option<JsOpenOptions>,
) -> Result<AsyncTask<OpenReaderPathTask>> {
    let opts = build_open_options(options.map(Into::into))
        .map_err(ErrorDetails::into_napi_err)?
        .unwrap_or_default();
    Ok(AsyncTask::new(OpenReaderPathTask {
        path: normalized_path(std::path::Path::new(&path)),
        options: opts,
    }))
}

/// Open a lazy streaming `WorkbookReader` synchronously from a filesystem path (capped at 32 MiB).
#[allow(unsafe_code)]
#[napi]
pub fn open_reader_path_sync(
    path: String,
    options: Option<JsOpenOptions>,
) -> Result<External<ReaderHandle>> {
    let opts = build_open_options(options.map(Into::into))
        .map_err(ErrorDetails::into_napi_err)?
        .unwrap_or_default();
    let file = open_regular_file(std::path::Path::new(&path), Some("openReaderPath()"))
        .map_err(ErrorDetails::into_napi_err)?;
    let reader = rxls::WorkbookReader::open_with_options(ReaderSource::File(file), &opts)
        .map_err(|e| ErrorDetails::from_rxls_error(&e).into_napi_err())?;
    Ok(External::new(ReaderHandle::new(reader)))
}
