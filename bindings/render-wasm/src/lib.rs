//! Bounded WebAssembly facade for the standalone `rxls-render` engine.
//!
//! The facade is intentionally synchronous. The JavaScript package runs it in
//! a dedicated module worker, so parsing and layout never block the browser's
//! main thread. Every request is capped below the native renderer defaults.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod interaction;
mod range_edit;
mod recalculation;

use rxls::{Cell, DocProperties, EditCapability, EditReadOnlyReason, Spreadsheet, Workbook};
use rxls_render::{
    build_print_page, prepare_print_document, render_print_page_png, render_scene_svg,
    render_sheet_interactive_svg, render_sheet_svg, render_viewport_tile, FontPack, FontPackError,
    FontPackLimits, FontPackMember, LimitKind, OwnedPreparedViewport, PreparedPrintDocument,
    PrintDocument, PrintLimits, PrintOptions, RenderError, RenderLimits, RenderOptions,
    RenderRange, RenderSelection, ViewportError, ViewportLimits,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use wasm_bindgen::prelude::*;

/// Maximum workbook input copied into WebAssembly linear memory.
pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum total retained embedded-image bytes in one parsed workbook.
pub const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum embedded image count in one parsed workbook.
pub const MAX_IMAGES: u64 = 256;
/// Maximum verified in-memory font-pack bytes, including auxiliary members.
pub const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;

const MAX_ROWS: u64 = 4_096;
const MAX_COLUMNS: u64 = 512;
const MAX_CELLS: u64 = 250_000;
const MAX_CONDITIONAL_RULES: u64 = 2_048;
const MAX_CONDITIONAL_EVALUATIONS: u64 = 500_000;
const MAX_DRAWING_OBJECTS: u64 = 2_048;
const MAX_MEDIA_BYTES: u64 = MAX_IMAGE_BYTES;
const MAX_IMAGE_DIMENSION: u64 = 8_192;
const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_DECODED_MEDIA_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CHART_SERIES: u64 = 128;
const MAX_CHART_POINTS: u64 = 250_000;
const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_GLYPHS: u64 = 1_000_000;
const MAX_TEXT_RUNS: u64 = 500_000;
const MAX_TEXT_LINES: u64 = 250_000;
const MAX_PATH_COMMANDS: u64 = 4_000_000;
const MAX_SCENE_NODES: u64 = 1_000_000;
const MAX_DIMENSION_RAW: u64 = 2_000_000 * 1_024;
const MAX_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SHEETS: u64 = 255;
const MAX_LOGICAL_PAGES: u64 = 2_048;
const MAX_PAGES: u64 = 512;
const MAX_TOTAL_SCENE_NODES: u64 = 2_000_000;
const MAX_BACKEND_COMMANDS: u64 = 4_000_000;
const MAX_RASTER_DIMENSION: u32 = 8_192;
const MAX_RASTER_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_PNG_BYTES: u64 = 16 * 1024 * 1024;
const MIN_DPI: u32 = 36;
const MAX_DPI: u32 = 300;
const FONT_BUNDLE_MAGIC: &[u8; 8] = b"RXLSFPK1";
const MAX_FONT_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_FONT_FILES: u64 = 512;
const MAX_FONT_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_FONT_AUXILIARY_BYTES: u64 = 1024 * 1024;
const MAX_FONT_BUNDLE_BYTES: u64 = MAX_FONT_BYTES + MAX_FONT_MANIFEST_BYTES + 64 * 1024;
const MAX_EDIT_HISTORY_ENTRIES: usize = 20;
const MAX_EDIT_HISTORY_BYTES: usize = MAX_INPUT_BYTES;

#[wasm_bindgen(typescript_custom_section)]
const ERROR_TYPES: &str = r#"
/** Stable, path-neutral error thrown by rxls-render-wasm. */
export interface RxlsRenderError extends Error {
  readonly name: "RxlsRenderError";
  readonly code: string;
  readonly location: string;
  readonly resource: string | null;
  readonly limit: number | null;
  readonly actual: number | null;
}
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
struct FacadeError {
    code: &'static str,
    message: String,
    location: &'static str,
    resource: Option<&'static str>,
    limit: Option<u64>,
    actual: Option<u64>,
}

impl FacadeError {
    fn simple(code: &'static str, message: impl Into<String>, location: &'static str) -> Self {
        Self {
            code,
            message: message.into(),
            location,
            resource: None,
            limit: None,
            actual: None,
        }
    }

    fn limit(resource: &'static str, limit: u64, actual: u64) -> Self {
        Self {
            code: "limit_exceeded",
            message: format!("{resource} limit exceeded: limit {limit}, required {actual}"),
            location: "limits",
            resource: Some(resource),
            limit: Some(limit),
            actual: Some(actual),
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RangeRequest {
    first_row: u32,
    first_col: u16,
    last_row: u32,
    last_col: u16,
}

impl From<RangeRequest> for RenderRange {
    fn from(value: RangeRequest) -> Self {
        Self::new(
            value.first_row,
            value.first_col,
            value.last_row,
            value.last_col,
        )
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct RequestedLimits {
    max_rows: Option<u64>,
    max_columns: Option<u64>,
    max_cells: Option<u64>,
    max_conditional_rules: Option<u64>,
    max_conditional_evaluations: Option<u64>,
    max_drawing_objects: Option<u64>,
    max_media_bytes: Option<u64>,
    max_image_dimension: Option<u64>,
    max_image_pixels: Option<u64>,
    max_decoded_media_bytes: Option<u64>,
    max_chart_series: Option<u64>,
    max_chart_points: Option<u64>,
    max_text_bytes: Option<u64>,
    max_glyphs: Option<u64>,
    max_text_runs: Option<u64>,
    max_text_lines: Option<u64>,
    max_path_commands: Option<u64>,
    max_scene_nodes: Option<u64>,
    max_dimension_raw: Option<u64>,
    max_output_bytes: Option<u64>,
    max_logical_pages: Option<u64>,
    max_pages: Option<u64>,
    max_total_scene_nodes: Option<u64>,
    max_backend_commands: Option<u64>,
    max_raster_dimension: Option<u32>,
    max_raster_pixels: Option<u64>,
    max_png_bytes: Option<u64>,
    max_image_bytes: Option<u64>,
    max_images: Option<u64>,
    max_font_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct RequestOptions {
    range: Option<RangeRequest>,
    gridlines: Option<bool>,
    include_hidden: Option<bool>,
    omit_sparse_pages: Option<bool>,
    single_page_sheets: Option<bool>,
    limits: RequestedLimits,
}

#[derive(Debug, Clone, Copy)]
struct EffectiveResourceLimits {
    image_bytes: u64,
    images: u64,
    font_bytes: u64,
}

#[derive(Debug)]
struct EffectiveOptions {
    render: RenderOptions,
    print: PrintOptions,
    resources: EffectiveResourceLimits,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkbookInspection<'a> {
    schema_version: u32,
    sheet_count: usize,
    sheets: Vec<SheetInspection<'a>>,
    embedded_images: u64,
    embedded_image_bytes: u64,
    font_pack_sha256: Option<&'a str>,
    font_faces: usize,
    properties: DocumentPropertiesInspection<'a>,
}

// Assemble typed response components before the one JSON encoding. Converting
// to Value only at the outer boundary preserves the existing canonical key order.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MutationResult<'a> {
    workbook: WorkbookInspection<'a>,
    edit_state: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    recalculation: Option<&'a recalculation::Summary>,
}

#[derive(Default)]
struct JsonByteCount(usize);

impl std::io::Write for JsonByteCount {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .ok_or_else(|| std::io::Error::other("JSON byte count overflow"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn serialized_json_bytes(value: &impl Serialize) -> Result<usize, FacadeError> {
    let mut count = JsonByteCount::default();
    serde_json::to_writer(&mut count, value).map_err(|_| {
        FacadeError::simple(
            "serialization_failed",
            "JSON output could not be measured",
            "output",
        )
    })?;
    Ok(count.0)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SheetInspection<'a> {
    index: usize,
    name: &'a str,
    embedded_images: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentPropertiesInspection<'a> {
    title: Option<&'a str>,
    subject: Option<&'a str>,
    creator: Option<&'a str>,
    keywords: Option<&'a str>,
    description: Option<&'a str>,
    last_modified_by: Option<&'a str>,
    company: Option<&'a str>,
    created: Option<&'a str>,
}

impl<'a> From<&'a DocProperties> for DocumentPropertiesInspection<'a> {
    fn from(properties: &'a DocProperties) -> Self {
        Self {
            title: properties.title.as_deref(),
            subject: properties.subject.as_deref(),
            creator: properties.creator.as_deref(),
            keywords: properties.keywords.as_deref(),
            description: properties.description.as_deref(),
            last_modified_by: properties.last_modified_by.as_deref(),
            company: properties.company.as_deref(),
            created: properties.created.as_deref(),
        }
    }
}

#[derive(Debug, Clone)]
struct EditSnapshot {
    bytes: Vec<u8>,
    dirty: bool,
    edited_parts: Vec<String>,
    calculation: CalculationObservation,
}

struct EditStateView<'a> {
    dirty: bool,
    undo_depth: usize,
    redo_depth: usize,
    history_bytes: usize,
    edited_parts: &'a [String],
    calculation: &'a CalculationObservation,
}

#[derive(Debug, Clone, Default, Serialize)]
struct CalculationObservation {
    status: CalculationStatus,
    summary: Option<recalculation::Summary>,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "lowercase")]
enum CalculationStatus {
    #[default]
    Unknown,
    Observed,
    Stale,
}

impl CalculationObservation {
    fn observed(summary: recalculation::Summary) -> Self {
        Self {
            status: CalculationStatus::Observed,
            summary: Some(summary),
        }
    }

    fn after_cell_edit(&self) -> Self {
        Self {
            status: if self.summary.is_some() {
                CalculationStatus::Stale
            } else {
                CalculationStatus::Unknown
            },
            summary: self.summary.clone(),
        }
    }

    fn metadata_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self
                .summary
                .as_ref()
                .map_or(0, recalculation::Summary::allocated_bytes)
    }
}

impl EditSnapshot {
    fn budget_bytes(&self) -> usize {
        self.bytes
            .len()
            .saturating_add(self.calculation.metadata_bytes())
    }
}

#[derive(Debug, Clone, Copy)]
enum HistorySide {
    Undo,
    Redo,
}

#[derive(Debug, PartialEq, Eq)]
struct HistoryProjection {
    undo_drop: usize,
    redo_drop: usize,
    undo_depth: usize,
    redo_depth: usize,
    bytes: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CellEditRequest {
    sheet_index: usize,
    row: u32,
    col: u16,
    value: EditableCell,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DocumentPropertiesEditRequest {
    title: RequiredNullableString,
    subject: RequiredNullableString,
    creator: RequiredNullableString,
    keywords: RequiredNullableString,
    description: RequiredNullableString,
    last_modified_by: RequiredNullableString,
    company: RequiredNullableString,
    created: RequiredNullableString,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RequiredNullableString {
    String(String),
    Null,
}

impl RequiredNullableString {
    fn into_option(self) -> Option<String> {
        match self {
            Self::String(value) => Some(value),
            Self::Null => None,
        }
    }
}

impl From<DocumentPropertiesEditRequest> for DocProperties {
    fn from(request: DocumentPropertiesEditRequest) -> Self {
        let mut properties = Self::new();
        properties.title = request.title.into_option();
        properties.subject = request.subject.into_option();
        properties.creator = request.creator.into_option();
        properties.keywords = request.keywords.into_option();
        properties.description = request.description.into_option();
        properties.last_modified_by = request.last_modified_by.into_option();
        properties.company = request.company.into_option();
        properties.created = request.created.into_option();
        properties
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", deny_unknown_fields, rename_all = "kebab-case")]
enum EditableCell {
    Blank,
    Text {
        value: String,
    },
    Number {
        value: f64,
    },
    Date {
        value: f64,
    },
    Boolean {
        value: bool,
    },
    Error {
        value: String,
    },
    Formula {
        formula: String,
        cached: EditableCachedCell,
    },
    FormulaAuto {
        formula: String,
    },
}

enum ResolvedCellEdit {
    Blank,
    Scalar(Cell),
    Formula { formula: String, cached: Cell },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", deny_unknown_fields, rename_all = "kebab-case")]
enum EditableCachedCell {
    Text { value: String },
    Number { value: f64 },
    Date { value: f64 },
    Boolean { value: bool },
    Error { value: String },
}

impl EditableCachedCell {
    fn into_cell(self) -> Cell {
        match self {
            Self::Text { value } => Cell::Text(value),
            Self::Number { value } => Cell::Number(value),
            Self::Date { value } => Cell::Date(value),
            Self::Boolean { value } => Cell::Bool(value),
            Self::Error { value } => Cell::Error(value),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum InspectedCell<'a> {
    Blank,
    Text {
        value: &'a str,
    },
    Number {
        value: f64,
    },
    Date {
        value: f64,
    },
    Boolean {
        value: bool,
    },
    Error {
        value: &'a str,
    },
    Formula {
        formula: &'a str,
        cached: Box<InspectedCell<'a>>,
    },
}

impl<'a> From<Option<&'a Cell>> for InspectedCell<'a> {
    fn from(cell: Option<&'a Cell>) -> Self {
        match cell {
            None => Self::Blank,
            Some(Cell::Text(value)) => Self::Text { value },
            Some(Cell::Number(value)) => Self::Number { value: *value },
            Some(Cell::Date(value)) => Self::Date { value: *value },
            Some(Cell::Bool(value)) => Self::Boolean { value: *value },
            Some(Cell::Error(value)) => Self::Error { value },
            Some(Cell::Formula { formula, cached }) => Self::Formula {
                formula,
                cached: Box::new(Self::from(Some(cached.as_ref()))),
            },
        }
    }
}

/// Return the immutable workbook input ceiling.
#[wasm_bindgen(js_name = maxInputBytes)]
pub fn max_input_bytes() -> usize {
    MAX_INPUT_BYTES
}

/// Return deterministic capability and hard-limit metadata as JSON.
#[wasm_bindgen(js_name = capabilitiesJson)]
pub fn capabilities_json() -> String {
    serde_json::json!({
        "schemaVersion": 1,
        "protocol": "rxls.render-worker.v3",
        "outputs": ["sheet-svg", "tile-svg", "page-svg", "page-png"],
        "limits": {
            "maxInputBytes": MAX_INPUT_BYTES,
            "maxImageBytes": MAX_IMAGE_BYTES,
            "maxImages": MAX_IMAGES,
            "maxFontBytes": MAX_FONT_BYTES,
            "maxRows": MAX_ROWS,
            "maxColumns": MAX_COLUMNS,
            "maxCells": MAX_CELLS,
            "maxConditionalRules": MAX_CONDITIONAL_RULES,
            "maxConditionalEvaluations": MAX_CONDITIONAL_EVALUATIONS,
            "maxDrawingObjects": MAX_DRAWING_OBJECTS,
            "maxMediaBytes": MAX_MEDIA_BYTES,
            "maxImageDimension": MAX_IMAGE_DIMENSION,
            "maxImagePixels": MAX_IMAGE_PIXELS,
            "maxDecodedMediaBytes": MAX_DECODED_MEDIA_BYTES,
            "maxChartSeries": MAX_CHART_SERIES,
            "maxChartPoints": MAX_CHART_POINTS,
            "maxTextBytes": MAX_TEXT_BYTES,
            "maxGlyphs": MAX_GLYPHS,
            "maxTextRuns": MAX_TEXT_RUNS,
            "maxTextLines": MAX_TEXT_LINES,
            "maxPathCommands": MAX_PATH_COMMANDS,
            "maxSceneNodes": MAX_SCENE_NODES,
            "maxDimensionRaw": MAX_DIMENSION_RAW,
            "maxOutputBytes": MAX_OUTPUT_BYTES,
            "maxSheets": MAX_SHEETS,
            "maxLogicalPages": MAX_LOGICAL_PAGES,
            "maxPages": MAX_PAGES,
            "maxTotalSceneNodes": MAX_TOTAL_SCENE_NODES,
            "maxBackendCommands": MAX_BACKEND_COMMANDS,
            "maxRasterDimension": MAX_RASTER_DIMENSION,
            "maxRasterPixels": MAX_RASTER_PIXELS,
            "maxPngBytes": MAX_PNG_BYTES,
            "minDpi": MIN_DPI,
            "maxDpi": MAX_DPI,
        },
        "fontUploads": {
            "supported": true,
            "verified": true,
            "maxBytes": MAX_FONT_BYTES,
            "bundleSchema": "rxls.font-bundle.v1",
        },
        "embeddedImages": {"bounded": true, "painted": true},
        "editing": {
            "supported": true,
            "formats": ["xlsx", "xlsm"],
            "preservation": "untouched-package-parts",
            "operations": [
                "read-cell",
                "set-cell",
                "set-document-properties",
                "undo-edit",
                "redo-edit",
                "save-document",
            ],
            "maxHistoryEntries": MAX_EDIT_HISTORY_ENTRIES,
            "maxHistoryBytes": MAX_EDIT_HISTORY_BYTES,
        },
    })
    .to_string()
}

/// Parsed workbook plus an optional verified, filesystem-free font pack.
///
/// A worker keeps one session per open document, avoiding repeated workbook
/// parsing and font verification for virtual page and tile requests.
#[wasm_bindgen]
pub struct RenderSession {
    spreadsheet: Spreadsheet,
    workbook: Arc<Workbook>,
    viewport_revision: u64,
    published_viewport: Option<SessionViewport>,
    provisional_viewport: Option<SessionViewport>,
    font_pack: Option<FontPack>,
    font_pack_bytes: u64,
    undo: Vec<EditSnapshot>,
    redo: Vec<EditSnapshot>,
    dirty: bool,
    edited_parts: Vec<String>,
    calculation: CalculationObservation,
}

#[wasm_bindgen]
impl RenderSession {
    /// Parse one workbook and optional `rxls.font-bundle.v1` byte envelope.
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: &[u8], font_bundle: &[u8]) -> Result<RenderSession, JsValue> {
        RenderSession::new_core(bytes, font_bundle).map_err(js_error)
    }

    /// Return bounded sheet and embedded-resource metadata.
    #[wasm_bindgen(js_name = inspectionJson)]
    pub fn inspection_json(&self) -> Result<String, JsValue> {
        self.inspection_json_core(&RequestOptions::default())
            .map_err(js_error)
    }

    /// Return typed edit capability, history, dirty state, and touched parts.
    #[wasm_bindgen(js_name = editStateJson)]
    pub fn edit_state_json(&self) -> String {
        self.edit_state_value().to_string()
    }

    /// Read one typed cell for an edit form without exposing the workbook object.
    #[wasm_bindgen(js_name = readCellJson)]
    pub fn read_cell_json(
        &self,
        sheet_index: usize,
        row: u32,
        col: u16,
    ) -> Result<String, JsValue> {
        self.read_cell_json_core(sheet_index, row, col)
            .map_err(js_error)
    }

    /// Apply one package-preserving cell value, formula, or clear operation.
    #[wasm_bindgen(js_name = setCellJson)]
    pub fn set_cell_json(&mut self, request_json: &str) -> Result<String, JsValue> {
        self.set_cell_json_core(request_json).map_err(js_error)
    }

    /// Apply one edit and atomically refresh supported formula caches with shared budgets.
    #[wasm_bindgen(js_name = setCellRecalculateJson)]
    pub fn set_cell_recalculate_json(&mut self, request_json: &str) -> Result<String, JsValue> {
        self.set_cell_recalculate_json_core(request_json)
            .map_err(js_error)
    }

    /// Atomically replace one bounded rectangle, refresh formula caches, and add one undo entry.
    #[wasm_bindgen(js_name = setRangeRecalculateJson)]
    pub fn set_range_recalculate_json(&mut self, request_json: &str) -> Result<String, JsValue> {
        self.set_range_recalculate_json_core(request_json)
            .map_err(js_error)
    }

    /// Replace the bounded workbook document-property set atomically.
    #[wasm_bindgen(js_name = setDocumentPropertiesJson)]
    pub fn set_document_properties_json(&mut self, request_json: &str) -> Result<String, JsValue> {
        self.set_document_properties_json_core(request_json)
            .map_err(js_error)
    }

    /// Restore the preceding browser edit snapshot.
    #[wasm_bindgen(js_name = undoEditJson)]
    pub fn undo_edit_json(&mut self) -> Result<String, JsValue> {
        self.undo_edit_core().map_err(js_error)
    }

    /// Reapply the next browser edit snapshot.
    #[wasm_bindgen(js_name = redoEditJson)]
    pub fn redo_edit_json(&mut self) -> Result<String, JsValue> {
        self.redo_edit_core().map_err(js_error)
    }

    /// Serialize the current retained XLSX/XLSM package for local download.
    #[wasm_bindgen(js_name = saveDocumentBytes)]
    pub fn save_document_bytes(&self) -> Result<Vec<u8>, JsValue> {
        self.save_document_bytes_core().map_err(js_error)
    }

    /// Render a whole sheet or options-selected range as SVG.
    #[wasm_bindgen(js_name = renderSheetSvg)]
    pub fn render_sheet_svg(
        &self,
        sheet_index: usize,
        options_json: &str,
    ) -> Result<String, JsValue> {
        self.render_sheet_svg_core(sheet_index, options_json)
            .map_err(js_error)
    }

    /// Render a sheet and exact, text-free cell hit geometry from the same layout pass.
    #[wasm_bindgen(js_name = renderSheetInteractiveJson)]
    pub fn render_sheet_interactive_json(
        &self,
        sheet_index: usize,
        options_json: &str,
    ) -> Result<String, JsValue> {
        self.render_sheet_interactive_json_core(sheet_index, options_json)
            .map_err(js_error)
    }

    /// Render one explicit rectangular tile as SVG.
    #[wasm_bindgen(js_name = renderTileSvg)]
    #[allow(clippy::too_many_arguments)]
    pub fn render_tile_svg(
        &self,
        sheet_index: usize,
        first_row: u32,
        first_col: u16,
        last_row: u32,
        last_col: u16,
        options_json: &str,
    ) -> Result<String, JsValue> {
        self.render_tile_svg_core(
            sheet_index,
            RangeRequest {
                first_row,
                first_col,
                last_row,
                last_col,
            },
            options_json,
        )
        .map_err(js_error)
    }

    /// Build the print/page map without serializing every page.
    #[wasm_bindgen(js_name = printManifestJson)]
    pub fn print_manifest_json(
        &self,
        sheet_index: usize,
        options_json: &str,
    ) -> Result<String, JsValue> {
        self.print_manifest_json_core(sheet_index, options_json)
            .map_err(js_error)
    }

    /// Render exactly one print page as SVG.
    #[wasm_bindgen(js_name = renderPrintPageSvg)]
    pub fn render_print_page_svg(
        &self,
        sheet_index: usize,
        page_index: usize,
        options_json: &str,
    ) -> Result<String, JsValue> {
        self.render_print_page_svg_core(sheet_index, page_index, options_json)
            .map_err(js_error)
    }

    /// Render exactly one print page as PNG.
    #[wasm_bindgen(js_name = renderPrintPagePng)]
    pub fn render_print_page_png(
        &self,
        sheet_index: usize,
        page_index: usize,
        dpi: u32,
        options_json: &str,
    ) -> Result<Vec<u8>, JsValue> {
        self.render_print_page_png_core(sheet_index, page_index, dpi, options_json)
            .map_err(js_error)
    }
    /// Stage bounded immutable Used geometry without replacing a published viewport.
    #[wasm_bindgen(js_name = stageViewportJson)]
    pub fn stage_viewport_json(
        &mut self,
        sheet_index: usize,
        geometry_id: &str,
        options_json: &str,
    ) -> Result<String, JsValue> {
        self.stage_viewport_json_core(sheet_index, geometry_id, options_json)
            .map_err(js_error)
    }

    /// Atomically publish a matching staged viewport for the current source revision.
    #[wasm_bindgen(js_name = commitViewport)]
    pub fn commit_viewport(&mut self, geometry_id: &str, revision: &str) -> Result<bool, JsValue> {
        self.commit_viewport_core(geometry_id, revision)
            .map_err(js_error)
    }

    /// Drop only the matching private stage; published geometry is untouched.
    #[wasm_bindgen(js_name = abortViewport)]
    pub fn abort_viewport(&mut self, geometry_id: &str) -> bool {
        self.abort_viewport_core(geometry_id)
    }

    /// Render a raw pixel rectangle against an exact published source/geometry revision.
    #[wasm_bindgen(js_name = renderViewportTileJson)]
    pub fn render_viewport_tile_json(
        &self,
        sheet_index: usize,
        geometry_id: &str,
        revision: &str,
        rect_json: &str,
        namespace: &str,
    ) -> Result<String, JsValue> {
        self.render_viewport_tile_json_core(
            sheet_index,
            geometry_id,
            revision,
            rect_json,
            namespace,
        )
        .map_err(js_error)
    }

    /// Release matching published geometry, retaining the source-owned display index.
    #[wasm_bindgen(js_name = releaseViewport)]
    pub fn release_viewport(
        &mut self,
        sheet_index: usize,
        geometry_id: &str,
        revision: &str,
    ) -> Result<bool, JsValue> {
        self.release_viewport_core(sheet_index, geometry_id, revision)
            .map_err(js_error)
    }
}

/// Parse workbook bytes and return bounded sheet metadata as JSON.
#[wasm_bindgen(js_name = inspectWorkbook)]
pub fn inspect_workbook(bytes: &[u8]) -> Result<String, JsValue> {
    RenderSession::new_core(bytes, &[])
        .and_then(|session| session.inspection_json_core(&RequestOptions::default()))
        .map_err(js_error)
}

/// Render a whole sheet or an options-selected range as SVG.
#[wasm_bindgen(js_name = renderSheetSvg)]
pub fn render_sheet_svg_wasm(
    bytes: &[u8],
    sheet_index: usize,
    options_json: &str,
) -> Result<String, JsValue> {
    render_sheet_svg_core(bytes, sheet_index, options_json).map_err(js_error)
}

/// Render one explicit rectangular tile as SVG.
#[wasm_bindgen(js_name = renderTileSvg)]
#[allow(clippy::too_many_arguments)]
pub fn render_tile_svg(
    bytes: &[u8],
    sheet_index: usize,
    first_row: u32,
    first_col: u16,
    last_row: u32,
    last_col: u16,
    options_json: &str,
) -> Result<String, JsValue> {
    let range = RangeRequest {
        first_row,
        first_col,
        last_row,
        last_col,
    };
    render_tile_svg_core(bytes, sheet_index, range, options_json).map_err(js_error)
}

/// Build the path-neutral print/page map as JSON without serializing pages.
#[wasm_bindgen(js_name = printManifestJson)]
pub fn print_manifest_json(
    bytes: &[u8],
    sheet_index: usize,
    options_json: &str,
) -> Result<String, JsValue> {
    print_manifest_json_core(bytes, sheet_index, options_json).map_err(js_error)
}

/// Render exactly one print page as SVG.
#[wasm_bindgen(js_name = renderPrintPageSvg)]
pub fn render_print_page_svg(
    bytes: &[u8],
    sheet_index: usize,
    page_index: usize,
    options_json: &str,
) -> Result<String, JsValue> {
    render_print_page_svg_core(bytes, sheet_index, page_index, options_json).map_err(js_error)
}

/// Rasterize exactly one print page as a PNG byte buffer.
///
/// PNG requires outlined text. This stateless convenience function has no font
/// bundle argument, so text-bearing pages return the renderer's stable
/// `png_requires_outlined_text` error. Worker clients use [`RenderSession`]
/// with a verified in-memory pack for PNG output.
#[wasm_bindgen(js_name = renderPrintPagePng)]
pub fn render_print_page_png_wasm(
    bytes: &[u8],
    sheet_index: usize,
    page_index: usize,
    dpi: u32,
    options_json: &str,
) -> Result<Vec<u8>, JsValue> {
    render_print_page_png_core(bytes, sheet_index, page_index, dpi, options_json).map_err(js_error)
}

#[cfg(test)]
fn inspect_workbook_core(bytes: &[u8], options: &RequestOptions) -> Result<String, FacadeError> {
    RenderSession::new_core(bytes, &[])?.inspection_json_core(options)
}

fn render_sheet_svg_core(
    bytes: &[u8],
    sheet_index: usize,
    options_json: &str,
) -> Result<String, FacadeError> {
    RenderSession::new_core(bytes, &[])?.render_sheet_svg_core(sheet_index, options_json)
}

fn render_tile_svg_core(
    bytes: &[u8],
    sheet_index: usize,
    range: RangeRequest,
    options_json: &str,
) -> Result<String, FacadeError> {
    RenderSession::new_core(bytes, &[])?.render_tile_svg_core(sheet_index, range, options_json)
}

fn print_manifest_json_core(
    bytes: &[u8],
    sheet_index: usize,
    options_json: &str,
) -> Result<String, FacadeError> {
    RenderSession::new_core(bytes, &[])?.print_manifest_json_core(sheet_index, options_json)
}

fn render_print_page_svg_core(
    bytes: &[u8],
    sheet_index: usize,
    page_index: usize,
    options_json: &str,
) -> Result<String, FacadeError> {
    RenderSession::new_core(bytes, &[])?.render_print_page_svg_core(
        sheet_index,
        page_index,
        options_json,
    )
}

fn render_print_page_png_core(
    bytes: &[u8],
    sheet_index: usize,
    page_index: usize,
    dpi: u32,
    options_json: &str,
) -> Result<Vec<u8>, FacadeError> {
    RenderSession::new_core(bytes, &[])?.render_print_page_png_core(
        sheet_index,
        page_index,
        dpi,
        options_json,
    )
}

impl RenderSession {
    fn new_core(bytes: &[u8], font_bundle: &[u8]) -> Result<Self, FacadeError> {
        check_input(bytes)?;
        let (font_pack, font_pack_bytes) = load_font_bundle(font_bundle)?;
        let spreadsheet = parse_spreadsheet(bytes)?;
        let workbook = Arc::new(spreadsheet.workbook().clone());
        validate_session_workbook(&workbook)?;
        Ok(Self {
            spreadsheet,
            workbook,
            viewport_revision: 0,
            published_viewport: None,
            provisional_viewport: None,
            font_pack,
            font_pack_bytes,
            undo: Vec::new(),
            redo: Vec::new(),
            dirty: false,
            edited_parts: Vec::new(),
            calculation: CalculationObservation::default(),
        })
    }

    fn inspection_json_core(&self, options: &RequestOptions) -> Result<String, FacadeError> {
        self.inspection_json_for(&self.workbook, options)
    }

    fn inspection_json_for(
        &self,
        workbook: &Workbook,
        options: &RequestOptions,
    ) -> Result<String, FacadeError> {
        let (inspection, output_limit) = self.inspection_for(workbook, options)?;
        let output = serde_json::to_string(&inspection).map_err(|_| {
            FacadeError::simple(
                "serialization_failed",
                "workbook inspection could not be serialized",
                "output",
            )
        })?;
        enforce_output(output.len(), output_limit)?;
        Ok(output)
    }

    fn inspection_for<'a>(
        &'a self,
        workbook: &'a Workbook,
        options: &RequestOptions,
    ) -> Result<(WorkbookInspection<'a>, u64), FacadeError> {
        let effective = effective_options(options, self.font_pack.as_ref())?;
        check_font_bytes(self.font_pack_bytes, effective.resources.font_bytes)?;
        let (image_count, image_bytes) = check_embedded_images(workbook, effective.resources)?;
        let inspection = WorkbookInspection {
            schema_version: 1,
            sheet_count: workbook.sheets.len(),
            sheets: workbook
                .sheets
                .iter()
                .enumerate()
                .map(|(index, sheet)| SheetInspection {
                    index,
                    name: &sheet.name,
                    embedded_images: sheet.images().len(),
                })
                .collect(),
            embedded_images: image_count,
            embedded_image_bytes: image_bytes,
            font_pack_sha256: self.font_pack.as_ref().map(FontPack::pack_sha256),
            font_faces: self.font_pack.as_ref().map_or(0, FontPack::font_count),
            properties: DocumentPropertiesInspection::from(&workbook.properties),
        };
        Ok((inspection, effective.render.limits.max_output_bytes))
    }

    fn edit_state_value(&self) -> serde_json::Value {
        Self::edit_state_value_for(
            &self.spreadsheet,
            EditStateView {
                dirty: self.dirty,
                undo_depth: self.undo.len(),
                redo_depth: self.redo.len(),
                history_bytes: history_bytes(&self.undo) + history_bytes(&self.redo),
                edited_parts: &self.edited_parts,
                calculation: &self.calculation,
            },
        )
    }

    fn edit_state_value_for(
        spreadsheet: &Spreadsheet,
        state: EditStateView<'_>,
    ) -> serde_json::Value {
        let (capability, reason) = match spreadsheet.edit_capability() {
            EditCapability::ReadWrite => ("read-write", None),
            EditCapability::ReadOnly(reason) => ("read-only", Some(edit_reason(reason))),
        };
        serde_json::json!({
            "schemaVersion": 2,
            "capability": capability,
            "reason": reason,
            "dirty": state.dirty,
            "canUndo": state.undo_depth > 0,
            "canRedo": state.redo_depth > 0,
            "undoDepth": state.undo_depth,
            "redoDepth": state.redo_depth,
            "historyBytes": state.history_bytes,
            "editedParts": state.edited_parts,
            "calculation": state.calculation,
        })
    }

    fn mutation_result_json_for(
        &self,
        spreadsheet: &Spreadsheet,
        workbook: &Workbook,
        edit_state: EditStateView<'_>,
        recalculation: Option<&recalculation::Summary>,
    ) -> Result<String, FacadeError> {
        let (inspection, output_limit) =
            self.inspection_for(workbook, &RequestOptions::default())?;
        enforce_output(serialized_json_bytes(&inspection)?, output_limit)?;
        let result = MutationResult {
            workbook: inspection,
            edit_state: Self::edit_state_value_for(spreadsheet, edit_state),
            recalculation,
        };
        let output = serde_json::to_value(result)
            .map_err(|_| {
                FacadeError::simple(
                    "serialization_failed",
                    "edit result could not be assembled",
                    "output",
                )
            })?
            .to_string();
        enforce_output(output.len(), MAX_OUTPUT_BYTES)?;
        Ok(output)
    }

    fn read_cell_json_core(
        &self,
        sheet_index: usize,
        row: u32,
        col: u16,
    ) -> Result<String, FacadeError> {
        check_cell_coordinate(row, col)?;
        let sheet = self.workbook.sheets.get(sheet_index).ok_or_else(|| {
            FacadeError::simple(
                "sheet_index_out_of_range",
                format!(
                    "sheet index {sheet_index} is out of range for {} sheets",
                    self.workbook.sheets.len()
                ),
                "sheetIndex",
            )
        })?;
        let value = InspectedCell::from(sheet.cell(row, col));
        let output = serde_json::json!({
            "schemaVersion": 1,
            "sheetIndex": sheet_index,
            "row": row,
            "col": col,
            "value": value,
            "formatted": sheet.formatted(row, col),
        })
        .to_string();
        enforce_output(output.len(), MAX_OUTPUT_BYTES)?;
        Ok(output)
    }

    fn set_cell_json_core(&mut self, request_json: &str) -> Result<String, FacadeError> {
        self.set_cell_json_with_recalculation(request_json, false)
    }

    fn set_cell_recalculate_json_core(
        &mut self,
        request_json: &str,
    ) -> Result<String, FacadeError> {
        self.set_cell_json_with_recalculation(request_json, true)
    }

    fn set_cell_json_with_recalculation(
        &mut self,
        request_json: &str,
        recalculate: bool,
    ) -> Result<String, FacadeError> {
        let request: CellEditRequest = parse_edit_request(request_json, "cell edit")?;
        check_cell_coordinate(request.row, request.col)?;
        if let EditableCell::Formula { formula, .. } | EditableCell::FormulaAuto { formula } =
            &request.value
        {
            let body = formula.trim().trim_start_matches('=').trim();
            if body.is_empty() {
                return Err(FacadeError::simple(
                    "invalid_edit",
                    "formula cannot be empty after removing leading '='",
                    "edit.value.formula",
                ));
            }
        }
        let sheet_name = self
            .workbook
            .sheets
            .get(request.sheet_index)
            .map(|sheet| sheet.name.clone())
            .ok_or_else(|| {
                FacadeError::simple(
                    "sheet_index_out_of_range",
                    format!(
                        "sheet index {} is out of range for {} sheets",
                        request.sheet_index,
                        self.workbook.sheets.len()
                    ),
                    "sheetIndex",
                )
            })?;
        let row = request.row;
        let col = request.col;
        let edit = match request.value {
            EditableCell::Blank => ResolvedCellEdit::Blank,
            EditableCell::Text { value } => ResolvedCellEdit::Scalar(Cell::Text(value)),
            EditableCell::Number { value } => ResolvedCellEdit::Scalar(Cell::Number(value)),
            EditableCell::Date { value } => ResolvedCellEdit::Scalar(Cell::Date(value)),
            EditableCell::Boolean { value } => ResolvedCellEdit::Scalar(Cell::Bool(value)),
            EditableCell::Error { value } => ResolvedCellEdit::Scalar(Cell::Error(value)),
            EditableCell::Formula { formula, cached } => ResolvedCellEdit::Formula {
                formula,
                cached: cached.into_cell(),
            },
            EditableCell::FormulaAuto { formula } => {
                let formula = formula.trim().trim_start_matches('=').trim().to_string();
                let cached = self.evaluate_formula_for_edit(
                    request.sheet_index,
                    &sheet_name,
                    row,
                    col,
                    &formula,
                )?;
                ResolvedCellEdit::Formula { formula, cached }
            }
        };
        self.apply_edit_with_recalculation(
            move |spreadsheet| match edit {
                ResolvedCellEdit::Blank => spreadsheet.clear_cell_value(&sheet_name, row, col),
                ResolvedCellEdit::Scalar(value) => {
                    spreadsheet.set_cell_value(&sheet_name, row, col, value)
                }
                ResolvedCellEdit::Formula { formula, cached } => {
                    spreadsheet.set_cell_formula(&sheet_name, row, col, formula, cached)
                }
            },
            recalculate,
        )
    }

    fn evaluate_formula_for_edit(
        &self,
        sheet_index: usize,
        sheet_name: &str,
        row: u32,
        col: u16,
        formula: &str,
    ) -> Result<Cell, FacadeError> {
        ensure_editable(&self.spreadsheet)?;
        // The session already holds a validated, bounded workbook. Replace only
        // the target in a temporary clone; last-write-wins lookup ensures both
        // direct and transitive cycles see the candidate formula, not old data.
        // The temporary fallback value is never accepted or persisted.
        let mut candidate = self.workbook.as_ref().clone();
        candidate.sheets[sheet_index].write_formula(
            row,
            col,
            formula,
            Cell::Error("#N/A".to_string()),
        );
        match candidate.evaluate_cell(sheet_name, row, col) {
            rxls::FormulaEvaluation::Computed(value) => match value {
                Cell::Number(value) | Cell::Date(value) if !value.is_finite() => {
                    Err(unsupported_automatic_formula("nonfinite_result"))
                }
                Cell::Formula { .. } => Err(unsupported_automatic_formula("non_scalar_result")),
                value => Ok(value),
            },
            rxls::FormulaEvaluation::Fallback { reason, .. } => {
                Err(unsupported_automatic_formula(reason.code()))
            }
            _ => Err(unsupported_automatic_formula("unsupported_evaluation")),
        }
    }

    fn set_document_properties_json_core(
        &mut self,
        request_json: &str,
    ) -> Result<String, FacadeError> {
        let request: DocumentPropertiesEditRequest =
            parse_edit_request(request_json, "document properties")?;
        let properties = DocProperties::from(request);
        self.apply_edit(move |spreadsheet| spreadsheet.set_document_properties(properties))
    }

    fn apply_edit(
        &mut self,
        edit: impl FnOnce(&mut Spreadsheet) -> rxls::Result<()>,
    ) -> Result<String, FacadeError> {
        self.apply_edit_checked(edit, false, false, &std::collections::BTreeSet::new())
    }

    fn apply_edit_with_recalculation(
        &mut self,
        edit: impl FnOnce(&mut Spreadsheet) -> rxls::Result<()>,
        recalculate: bool,
    ) -> Result<String, FacadeError> {
        self.apply_edit_checked(edit, recalculate, true, &std::collections::BTreeSet::new())
    }

    fn apply_edit_checked(
        &mut self,
        edit: impl FnOnce(&mut Spreadsheet) -> rxls::Result<()>,
        recalculate: bool,
        changes_cells: bool,
        required_formulas: &std::collections::BTreeSet<(usize, u32, u16)>,
    ) -> Result<String, FacadeError> {
        ensure_editable(&self.spreadsheet)?;
        let next_revision = self.next_viewport_revision()?;
        let previous = self.snapshot()?;
        let mut candidate = self.spreadsheet.clone();
        edit(&mut candidate).map_err(map_edit_error)?;
        let bytes = candidate.save().map_err(map_edit_error)?;
        check_saved_workbook(&bytes)?;
        let mut workbook = parse_workbook(&bytes)?;
        validate_session_workbook(&workbook)?;

        let recalculation = if recalculate {
            let summary = recalculation::apply(&mut candidate, &workbook, required_formulas)?;
            if summary.changed_cells() > 0 {
                let bytes = candidate.save().map_err(map_edit_error)?;
                check_saved_workbook(&bytes)?;
                workbook = parse_workbook(&bytes)?;
                validate_session_workbook(&workbook)?;
            }
            Some(summary)
        } else {
            None
        };

        let calculation = if let Some(summary) = &recalculation {
            CalculationObservation::observed(summary.clone())
        } else if changes_cells {
            self.calculation.after_cell_edit()
        } else {
            self.calculation.clone()
        };
        let mut edited_parts = self.edited_parts.clone();
        for part in candidate.edited_parts() {
            if !edited_parts.iter().any(|existing| existing == part) {
                edited_parts.push(part.clone());
            }
        }
        edited_parts.sort();

        let projection = project_history(
            self.undo
                .iter()
                .map(|snapshot| snapshot.budget_bytes())
                .chain(std::iter::once(previous.budget_bytes()))
                .collect(),
            Vec::new(),
            HistorySide::Undo,
        );
        let output = self.mutation_result_json_for(
            &candidate,
            &workbook,
            EditStateView {
                dirty: true,
                undo_depth: projection.undo_depth,
                redo_depth: projection.redo_depth,
                history_bytes: projection.bytes,
                edited_parts: &edited_parts,
                calculation: &calculation,
            },
            recalculation.as_ref(),
        )?;
        let workbook = Arc::new(workbook);
        self.undo.push(previous);
        self.redo.clear();
        apply_history_projection(&mut self.undo, &mut self.redo, &projection);
        self.spreadsheet = candidate;
        self.workbook = workbook;
        self.viewport_revision = next_revision;
        self.published_viewport = None;
        self.provisional_viewport = None;
        self.dirty = true;
        self.edited_parts = edited_parts;
        self.calculation = calculation;
        Ok(output)
    }

    fn undo_edit_core(&mut self) -> Result<String, FacadeError> {
        ensure_editable(&self.spreadsheet)?;
        let target = self.undo.last().ok_or_else(|| {
            FacadeError::simple("history_empty", "there is no edit to undo", "history")
        })?;
        let next_revision = self.next_viewport_revision()?;
        let current = self.snapshot()?;
        let spreadsheet = parse_spreadsheet(&target.bytes)?;
        let workbook = spreadsheet.workbook().clone();
        validate_session_workbook(&workbook)?;
        let dirty = target.dirty;
        let edited_parts = target.edited_parts.clone();
        let calculation = target.calculation.clone();
        let projection = project_history(
            self.undo[..self.undo.len() - 1]
                .iter()
                .map(|snapshot| snapshot.budget_bytes())
                .collect(),
            self.redo
                .iter()
                .map(|snapshot| snapshot.budget_bytes())
                .chain(std::iter::once(current.budget_bytes()))
                .collect(),
            HistorySide::Undo,
        );
        let output = self.mutation_result_json_for(
            &spreadsheet,
            &workbook,
            EditStateView {
                dirty,
                undo_depth: projection.undo_depth,
                redo_depth: projection.redo_depth,
                history_bytes: projection.bytes,
                edited_parts: &edited_parts,
                calculation: &calculation,
            },
            None,
        )?;
        let workbook = Arc::new(workbook);
        self.undo.pop();
        self.redo.push(current);
        apply_history_projection(&mut self.undo, &mut self.redo, &projection);
        self.spreadsheet = spreadsheet;
        self.workbook = workbook;
        self.viewport_revision = next_revision;
        self.published_viewport = None;
        self.provisional_viewport = None;
        self.dirty = dirty;
        self.edited_parts = edited_parts;
        self.calculation = calculation;
        Ok(output)
    }

    fn redo_edit_core(&mut self) -> Result<String, FacadeError> {
        ensure_editable(&self.spreadsheet)?;
        let target = self.redo.last().ok_or_else(|| {
            FacadeError::simple("history_empty", "there is no edit to redo", "history")
        })?;
        let next_revision = self.next_viewport_revision()?;
        let current = self.snapshot()?;
        let spreadsheet = parse_spreadsheet(&target.bytes)?;
        let workbook = spreadsheet.workbook().clone();
        validate_session_workbook(&workbook)?;
        let dirty = target.dirty;
        let edited_parts = target.edited_parts.clone();
        let calculation = target.calculation.clone();
        let projection = project_history(
            self.undo
                .iter()
                .map(|snapshot| snapshot.budget_bytes())
                .chain(std::iter::once(current.budget_bytes()))
                .collect(),
            self.redo[..self.redo.len() - 1]
                .iter()
                .map(|snapshot| snapshot.budget_bytes())
                .collect(),
            HistorySide::Redo,
        );
        let output = self.mutation_result_json_for(
            &spreadsheet,
            &workbook,
            EditStateView {
                dirty,
                undo_depth: projection.undo_depth,
                redo_depth: projection.redo_depth,
                history_bytes: projection.bytes,
                edited_parts: &edited_parts,
                calculation: &calculation,
            },
            None,
        )?;
        let workbook = Arc::new(workbook);
        self.redo.pop();
        self.undo.push(current);
        apply_history_projection(&mut self.undo, &mut self.redo, &projection);
        self.spreadsheet = spreadsheet;
        self.workbook = workbook;
        self.viewport_revision = next_revision;
        self.published_viewport = None;
        self.provisional_viewport = None;
        self.dirty = dirty;
        self.edited_parts = edited_parts;
        self.calculation = calculation;
        Ok(output)
    }

    fn snapshot(&self) -> Result<EditSnapshot, FacadeError> {
        let bytes = self.spreadsheet.save().map_err(map_edit_error)?;
        check_saved_workbook(&bytes)?;
        Ok(EditSnapshot {
            bytes,
            dirty: self.dirty,
            edited_parts: self.edited_parts.clone(),
            calculation: self.calculation.clone(),
        })
    }

    fn save_document_bytes_core(&self) -> Result<Vec<u8>, FacadeError> {
        ensure_editable(&self.spreadsheet)?;
        let bytes = self.spreadsheet.save().map_err(map_edit_error)?;
        check_saved_workbook(&bytes)?;
        Ok(bytes)
    }

    fn render_sheet_svg_core(
        &self,
        sheet_index: usize,
        options_json: &str,
    ) -> Result<String, FacadeError> {
        let request = parse_options(options_json)?;
        let effective = effective_options(&request, self.font_pack.as_ref())?;
        check_font_bytes(self.font_pack_bytes, effective.resources.font_bytes)?;
        check_embedded_images(&self.workbook, effective.resources)?;
        render_sheet_svg(&self.workbook, sheet_index, &effective.render)
            .map(|output| output.svg)
            .map_err(map_render_error)
    }

    fn render_sheet_interactive_json_core(
        &self,
        sheet_index: usize,
        options_json: &str,
    ) -> Result<String, FacadeError> {
        let request = parse_options(options_json)?;
        let effective = effective_options(&request, self.font_pack.as_ref())?;
        check_font_bytes(self.font_pack_bytes, effective.resources.font_bytes)?;
        check_embedded_images(&self.workbook, effective.resources)?;
        let output = render_sheet_interactive_svg(&self.workbook, sheet_index, &effective.render)
            .map_err(map_render_error)?;
        interaction::serialize(output, effective.render.limits.max_output_bytes)
    }

    fn render_tile_svg_core(
        &self,
        sheet_index: usize,
        range: RangeRequest,
        options_json: &str,
    ) -> Result<String, FacadeError> {
        let mut request = parse_options(options_json)?;
        if request.range.is_some() {
            return Err(FacadeError::simple(
                "conflicting_range",
                "tile coordinates and options.range cannot both be supplied",
                "options.range",
            ));
        }
        request.range = Some(range);
        let effective = effective_options(&request, self.font_pack.as_ref())?;
        check_font_bytes(self.font_pack_bytes, effective.resources.font_bytes)?;
        check_embedded_images(&self.workbook, effective.resources)?;
        render_sheet_svg(&self.workbook, sheet_index, &effective.render)
            .map(|output| output.svg)
            .map_err(map_render_error)
    }

    fn print_manifest_json_core(
        &self,
        sheet_index: usize,
        options_json: &str,
    ) -> Result<String, FacadeError> {
        let (prepared, output_limit) = self.prepare_document(sheet_index, options_json)?;
        let report = prepared.report.to_json();
        enforce_output(report.len(), output_limit)?;
        Ok(report)
    }

    fn render_print_page_svg_core(
        &self,
        sheet_index: usize,
        page_index: usize,
        options_json: &str,
    ) -> Result<String, FacadeError> {
        let (prepared, output_limit) = self.prepare_document(sheet_index, options_json)?;
        check_page_index(&prepared, page_index)?;
        let page =
            build_print_page(&self.workbook, &prepared, page_index).map_err(map_render_error)?;
        render_scene_svg(&page.scene, output_limit).map_err(map_render_error)
    }

    fn render_print_page_png_core(
        &self,
        sheet_index: usize,
        page_index: usize,
        dpi: u32,
        options_json: &str,
    ) -> Result<Vec<u8>, FacadeError> {
        if !(MIN_DPI..=MAX_DPI).contains(&dpi) {
            return Err(FacadeError::simple(
                "dpi_out_of_range",
                format!("dpi must be between {MIN_DPI} and {MAX_DPI}"),
                "dpi",
            ));
        }
        let (prepared, _) = self.prepare_document(sheet_index, options_json)?;
        check_page_index(&prepared, page_index)?;
        let page =
            build_print_page(&self.workbook, &prepared, page_index).map_err(map_render_error)?;
        let document = PrintDocument {
            pages: vec![page],
            report: prepared.report,
            limits: prepared.limits,
        };
        render_print_page_png(&document.pages[0], dpi, &document).map_err(map_render_error)
    }

    fn prepare_document(
        &self,
        sheet_index: usize,
        options_json: &str,
    ) -> Result<(PreparedPrintDocument, u64), FacadeError> {
        let request = parse_options(options_json)?;
        let effective = effective_options(&request, self.font_pack.as_ref())?;
        check_font_bytes(self.font_pack_bytes, effective.resources.font_bytes)?;
        let output_limit = effective.render.limits.max_output_bytes;
        check_embedded_images(&self.workbook, effective.resources)?;
        prepare_print_document(&self.workbook, sheet_index, &effective.print)
            .map(|prepared| (prepared, output_limit))
            .map_err(map_render_error)
    }
}

fn check_page_index(
    prepared: &PreparedPrintDocument,
    page_index: usize,
) -> Result<(), FacadeError> {
    prepared
        .report
        .pages
        .get(page_index)
        .map(|_| ())
        .ok_or_else(|| {
            FacadeError::simple(
                "page_index_out_of_range",
                format!(
                    "page index {page_index} is out of range for {} pages",
                    prepared.report.pages.len()
                ),
                "pageIndex",
            )
        })
}

fn load_font_bundle(font_bundle: &[u8]) -> Result<(Option<FontPack>, u64), FacadeError> {
    if font_bundle.is_empty() {
        return Ok((None, 0));
    }
    if font_bundle.len() as u64 > MAX_FONT_BUNDLE_BYTES {
        return Err(FacadeError::limit(
            "fontBundleBytes",
            MAX_FONT_BUNDLE_BYTES,
            font_bundle.len() as u64,
        ));
    }
    let mut cursor = BundleCursor::new(font_bundle);
    if cursor.take(FONT_BUNDLE_MAGIC.len())? != FONT_BUNDLE_MAGIC {
        return Err(invalid_font_bundle());
    }
    let manifest_len = cursor.read_u32()? as usize;
    if manifest_len as u64 > MAX_FONT_MANIFEST_BYTES {
        return Err(FacadeError::limit(
            "fontManifestBytes",
            MAX_FONT_MANIFEST_BYTES,
            manifest_len as u64,
        ));
    }
    let manifest = cursor.take(manifest_len)?.to_vec();
    let member_count = cursor.read_u32()? as u64;
    if member_count > MAX_FONT_FILES {
        return Err(FacadeError::limit(
            "fontFiles",
            MAX_FONT_FILES,
            member_count,
        ));
    }
    let mut members = Vec::with_capacity(member_count as usize);
    let mut payload_bytes = manifest_len as u64;
    for _ in 0..member_count {
        let name_len = cursor.read_u32()? as usize;
        if name_len == 0 || name_len > 4_096 {
            return Err(invalid_font_bundle());
        }
        let name = std::str::from_utf8(cursor.take(name_len)?)
            .map_err(|_| invalid_font_bundle())?
            .to_owned();
        let member_len = cursor.read_u32()? as usize;
        if member_len as u64 > MAX_FONT_FILE_BYTES {
            return Err(FacadeError::limit(
                "fontMemberBytes",
                MAX_FONT_FILE_BYTES,
                member_len as u64,
            ));
        }
        payload_bytes = payload_bytes
            .checked_add(member_len as u64)
            .ok_or_else(|| FacadeError::limit("fontBytes", MAX_FONT_BYTES, u64::MAX))?;
        if payload_bytes > MAX_FONT_BYTES {
            return Err(FacadeError::limit(
                "fontBytes",
                MAX_FONT_BYTES,
                payload_bytes,
            ));
        }
        members.push(FontPackMember::new(name, cursor.take(member_len)?.to_vec()));
    }
    if !cursor.is_empty() {
        return Err(invalid_font_bundle());
    }
    let limits = FontPackLimits {
        max_manifest_bytes: MAX_FONT_MANIFEST_BYTES,
        max_fonts: 128,
        max_font_bytes: MAX_FONT_FILE_BYTES,
        max_total_bytes: MAX_FONT_BYTES,
        max_auxiliary_bytes: MAX_FONT_AUXILIARY_BYTES,
        max_files: MAX_FONT_FILES,
        max_directory_depth: 16,
        max_outline_commands_per_glyph: 16_384,
    };
    FontPack::load_memory_with_limits(&manifest, members, limits)
        .map(|pack| (Some(pack), payload_bytes))
        .map_err(map_font_error)
}

#[derive(Debug)]
struct BundleCursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> BundleCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], FacadeError> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or_else(invalid_font_bundle)?;
        let value = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(invalid_font_bundle)?;
        self.offset = end;
        Ok(value)
    }

    fn read_u32(&mut self) -> Result<u32, FacadeError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| invalid_font_bundle())?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn is_empty(&self) -> bool {
        self.offset == self.bytes.len()
    }
}

fn invalid_font_bundle() -> FacadeError {
    FacadeError::simple(
        "invalid_font_bundle",
        "font bundle is malformed or truncated",
        "fontPack",
    )
}

fn map_font_error(error: FontPackError) -> FacadeError {
    match error {
        FontPackError::LimitExceeded {
            resource,
            limit,
            actual,
        } => FacadeError::limit(resource, limit, actual),
        FontPackError::UnsafePath => FacadeError::simple(
            "unsafe_font_path",
            "font pack contains an unsafe member name",
            "fontPack",
        ),
        _ => FacadeError::simple(
            "invalid_font_pack",
            "font pack failed manifest, digest, license, or OpenType validation",
            "fontPack",
        ),
    }
}

fn parse_options(options_json: &str) -> Result<RequestOptions, FacadeError> {
    if options_json.trim().is_empty() {
        return Ok(RequestOptions::default());
    }
    if options_json.len() > 64 * 1024 {
        return Err(FacadeError::limit(
            "options_bytes",
            64 * 1024,
            options_json.len() as u64,
        ));
    }
    serde_json::from_str(options_json).map_err(|_| {
        FacadeError::simple(
            "invalid_options",
            "render options JSON is invalid or contains an unknown field",
            "options",
        )
    })
}

fn effective_options(
    request: &RequestOptions,
    font_pack: Option<&FontPack>,
) -> Result<EffectiveOptions, FacadeError> {
    let limits = &request.limits;
    let render_limits = RenderLimits {
        max_rows: requested_u64("maxRows", limits.max_rows, MAX_ROWS)?,
        max_columns: requested_u64("maxColumns", limits.max_columns, MAX_COLUMNS)?,
        max_cells: requested_u64("maxCells", limits.max_cells, MAX_CELLS)?,
        max_conditional_rules: requested_u64(
            "maxConditionalRules",
            limits.max_conditional_rules,
            MAX_CONDITIONAL_RULES,
        )?,
        max_conditional_evaluations: requested_u64(
            "maxConditionalEvaluations",
            limits.max_conditional_evaluations,
            MAX_CONDITIONAL_EVALUATIONS,
        )?,
        max_drawing_objects: requested_u64(
            "maxDrawingObjects",
            limits.max_drawing_objects,
            MAX_DRAWING_OBJECTS,
        )?,
        max_media_bytes: requested_u64("maxMediaBytes", limits.max_media_bytes, MAX_MEDIA_BYTES)?,
        max_image_dimension: requested_u64(
            "maxImageDimension",
            limits.max_image_dimension,
            MAX_IMAGE_DIMENSION,
        )?,
        max_image_pixels: requested_u64(
            "maxImagePixels",
            limits.max_image_pixels,
            MAX_IMAGE_PIXELS,
        )?,
        max_decoded_media_bytes: requested_u64(
            "maxDecodedMediaBytes",
            limits.max_decoded_media_bytes,
            MAX_DECODED_MEDIA_BYTES,
        )?,
        max_chart_series: requested_u64(
            "maxChartSeries",
            limits.max_chart_series,
            MAX_CHART_SERIES,
        )?,
        max_chart_points: requested_u64(
            "maxChartPoints",
            limits.max_chart_points,
            MAX_CHART_POINTS,
        )?,
        max_text_bytes: requested_u64("maxTextBytes", limits.max_text_bytes, MAX_TEXT_BYTES)?,
        max_glyphs: requested_u64("maxGlyphs", limits.max_glyphs, MAX_GLYPHS)?,
        max_text_runs: requested_u64("maxTextRuns", limits.max_text_runs, MAX_TEXT_RUNS)?,
        max_text_lines: requested_u64("maxTextLines", limits.max_text_lines, MAX_TEXT_LINES)?,
        max_path_commands: requested_u64(
            "maxPathCommands",
            limits.max_path_commands,
            MAX_PATH_COMMANDS,
        )?,
        max_scene_nodes: requested_u64("maxSceneNodes", limits.max_scene_nodes, MAX_SCENE_NODES)?,
        max_dimension_raw: requested_u64(
            "maxDimensionRaw",
            limits.max_dimension_raw,
            MAX_DIMENSION_RAW,
        )?,
        max_output_bytes: requested_u64(
            "maxOutputBytes",
            limits.max_output_bytes,
            MAX_OUTPUT_BYTES,
        )?,
    };
    let print_limits = PrintLimits {
        max_logical_pages: requested_u64(
            "maxLogicalPages",
            limits.max_logical_pages,
            MAX_LOGICAL_PAGES,
        )?,
        max_pages: requested_u64("maxPages", limits.max_pages, MAX_PAGES)?,
        max_total_scene_nodes: requested_u64(
            "maxTotalSceneNodes",
            limits.max_total_scene_nodes,
            MAX_TOTAL_SCENE_NODES,
        )?,
        max_backend_commands: requested_u64(
            "maxBackendCommands",
            limits.max_backend_commands,
            MAX_BACKEND_COMMANDS,
        )?,
        max_pdf_bytes: MAX_OUTPUT_BYTES,
        max_raster_dimension: requested_u32(
            "maxRasterDimension",
            limits.max_raster_dimension,
            MAX_RASTER_DIMENSION,
        )?,
        max_raster_pixels: requested_u64(
            "maxRasterPixels",
            limits.max_raster_pixels,
            MAX_RASTER_PIXELS,
        )?,
        max_png_bytes_per_page: requested_u64("maxPngBytes", limits.max_png_bytes, MAX_PNG_BYTES)?,
    };
    let font_bytes =
        requested_allow_zero_u64("maxFontBytes", limits.max_font_bytes, MAX_FONT_BYTES)?;
    let resources = EffectiveResourceLimits {
        image_bytes: requested_allow_zero_u64(
            "maxImageBytes",
            limits.max_image_bytes,
            MAX_IMAGE_BYTES,
        )?,
        images: requested_allow_zero_u64("maxImages", limits.max_images, MAX_IMAGES)?,
        font_bytes,
    };
    let mut render = RenderOptions {
        limits: render_limits,
        ..RenderOptions::default()
    };
    if let Some(range) = request.range {
        render.selection = RenderSelection::Range(range.into());
    }
    if let Some(gridlines) = request.gridlines {
        render.gridlines = gridlines;
    }
    if let Some(include_hidden) = request.include_hidden {
        render.include_hidden = include_hidden;
    }
    // Only a verified in-memory pack can populate this field. Host font
    // discovery is never attempted in WebAssembly.
    render.font_pack = font_pack.cloned();
    let print = PrintOptions {
        render: render.clone(),
        omit_sparse_pages: request.omit_sparse_pages.unwrap_or(true),
        single_page_sheets: request.single_page_sheets.unwrap_or(false),
        limits: print_limits,
    };
    Ok(EffectiveOptions {
        render,
        print,
        resources,
    })
}

fn requested_u64(
    resource: &'static str,
    requested: Option<u64>,
    hard_max: u64,
) -> Result<u64, FacadeError> {
    let value = requested.unwrap_or(hard_max);
    if value == 0 || value > hard_max {
        return Err(FacadeError::limit(resource, hard_max, value));
    }
    Ok(value)
}

fn requested_allow_zero_u64(
    resource: &'static str,
    requested: Option<u64>,
    hard_max: u64,
) -> Result<u64, FacadeError> {
    let value = requested.unwrap_or(hard_max);
    if value > hard_max {
        return Err(FacadeError::limit(resource, hard_max, value));
    }
    Ok(value)
}

fn requested_u32(
    resource: &'static str,
    requested: Option<u32>,
    hard_max: u32,
) -> Result<u32, FacadeError> {
    let value = requested.unwrap_or(hard_max);
    if value == 0 || value > hard_max {
        return Err(FacadeError::limit(
            resource,
            u64::from(hard_max),
            u64::from(value),
        ));
    }
    Ok(value)
}

fn check_input(bytes: &[u8]) -> Result<(), FacadeError> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(FacadeError::limit(
            "inputBytes",
            MAX_INPUT_BYTES as u64,
            bytes.len() as u64,
        ));
    }
    Ok(())
}

fn check_saved_workbook(bytes: &[u8]) -> Result<(), FacadeError> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(FacadeError::limit(
            "savedWorkbookBytes",
            MAX_INPUT_BYTES as u64,
            bytes.len() as u64,
        ));
    }
    Ok(())
}

fn parse_workbook(bytes: &[u8]) -> Result<Workbook, FacadeError> {
    Workbook::open(bytes).map_err(|_| {
        FacadeError::simple(
            "parse_failed",
            "spreadsheet input is malformed, encrypted, unsupported, or over budget",
            "input",
        )
    })
}

fn parse_spreadsheet(bytes: &[u8]) -> Result<Spreadsheet, FacadeError> {
    Spreadsheet::open(bytes).map_err(|_| {
        FacadeError::simple(
            "parse_failed",
            "spreadsheet input is malformed, encrypted, unsupported, or over budget",
            "input",
        )
    })
}

fn validate_session_workbook(workbook: &Workbook) -> Result<(), FacadeError> {
    if workbook.sheets.len() as u64 > MAX_SHEETS {
        return Err(FacadeError::limit(
            "sheets",
            MAX_SHEETS,
            workbook.sheets.len() as u64,
        ));
    }
    check_embedded_images(
        workbook,
        EffectiveResourceLimits {
            image_bytes: MAX_IMAGE_BYTES,
            images: MAX_IMAGES,
            font_bytes: MAX_FONT_BYTES,
        },
    )?;
    Ok(())
}

fn parse_edit_request<T: for<'de> Deserialize<'de>>(
    request_json: &str,
    label: &'static str,
) -> Result<T, FacadeError> {
    if request_json.len() > 128 * 1024 {
        return Err(FacadeError::limit(
            "editRequestBytes",
            128 * 1024,
            request_json.len() as u64,
        ));
    }
    serde_json::from_str(request_json).map_err(|_| {
        FacadeError::simple(
            "invalid_edit",
            format!("{label} request is invalid or contains an unknown field"),
            "edit",
        )
    })
}

fn check_cell_coordinate(row: u32, col: u16) -> Result<(), FacadeError> {
    if row > 1_048_575 || col > 16_383 {
        return Err(FacadeError::simple(
            "cell_out_of_range",
            "cell is outside the Excel grid",
            "cell",
        ));
    }
    Ok(())
}

fn ensure_editable(spreadsheet: &Spreadsheet) -> Result<(), FacadeError> {
    match spreadsheet.edit_capability() {
        EditCapability::ReadWrite => Ok(()),
        EditCapability::ReadOnly(reason) => Err(FacadeError::simple(
            "edit_read_only",
            format!(
                "spreadsheet is read-only for package-preserving edit: {}",
                edit_reason(reason)
            ),
            "editCapability",
        )),
    }
}

fn edit_reason(reason: &EditReadOnlyReason) -> &'static str {
    match reason {
        EditReadOnlyReason::LegacyBiff => "legacy-biff",
        EditReadOnlyReason::BinaryPackage => "binary-package",
        EditReadOnlyReason::OpenDocument => "open-document",
        EditReadOnlyReason::PackageMetadataLoss => "package-metadata-loss",
    }
}

fn map_edit_error(_error: rxls::Error) -> FacadeError {
    FacadeError::simple(
        "edit_failed",
        "the package-preserving edit was rejected and no change was committed",
        "edit",
    )
}

fn history_bytes(history: &[EditSnapshot]) -> usize {
    history.iter().fold(0usize, |total, snapshot| {
        total.saturating_add(snapshot.budget_bytes())
    })
}

fn project_history(
    mut undo: Vec<usize>,
    mut redo: Vec<usize>,
    tie_evict: HistorySide,
) -> HistoryProjection {
    let initial_undo = undo.len();
    let initial_redo = redo.len();
    let mut bytes = undo
        .iter()
        .chain(&redo)
        .fold(0usize, |total, size| total.saturating_add(*size));
    while undo.len().saturating_add(redo.len()) > MAX_EDIT_HISTORY_ENTRIES
        || bytes > MAX_EDIT_HISTORY_BYTES
    {
        let side = match (undo.is_empty(), redo.is_empty()) {
            (false, true) => HistorySide::Undo,
            (true, false) => HistorySide::Redo,
            (false, false) if undo.len() > redo.len() => HistorySide::Undo,
            (false, false) if redo.len() > undo.len() => HistorySide::Redo,
            (false, false) => tie_evict,
            (true, true) => break,
        };
        let removed = match side {
            HistorySide::Undo => undo.remove(0),
            HistorySide::Redo => redo.remove(0),
        };
        bytes = bytes.saturating_sub(removed);
    }
    HistoryProjection {
        undo_drop: initial_undo - undo.len(),
        redo_drop: initial_redo - redo.len(),
        undo_depth: undo.len(),
        redo_depth: redo.len(),
        bytes,
    }
}

fn apply_history_projection(
    undo: &mut Vec<EditSnapshot>,
    redo: &mut Vec<EditSnapshot>,
    projection: &HistoryProjection,
) {
    undo.drain(..projection.undo_drop);
    redo.drain(..projection.redo_drop);
}

fn check_embedded_images(
    workbook: &Workbook,
    limits: EffectiveResourceLimits,
) -> Result<(u64, u64), FacadeError> {
    let mut count = 0_u64;
    let mut bytes = 0_u64;
    for sheet in &workbook.sheets {
        count = count.saturating_add(sheet.images().len() as u64);
        if count > limits.images {
            return Err(FacadeError::limit("embeddedImages", limits.images, count));
        }
        for image in sheet.images() {
            bytes = bytes.saturating_add(image.data.len() as u64);
            if bytes > limits.image_bytes {
                return Err(FacadeError::limit(
                    "embeddedImageBytes",
                    limits.image_bytes,
                    bytes,
                ));
            }
        }
    }
    Ok((count, bytes))
}

fn check_font_bytes(actual: u64, limit: u64) -> Result<(), FacadeError> {
    if actual > limit {
        return Err(FacadeError::limit("fontBytes", limit, actual));
    }
    Ok(())
}

fn enforce_output(actual: usize, limit: u64) -> Result<(), FacadeError> {
    if actual as u64 > limit {
        return Err(FacadeError::limit("outputBytes", limit, actual as u64));
    }
    Ok(())
}

fn unsupported_automatic_formula(reason: &str) -> FacadeError {
    FacadeError::simple(
        "unsupported_formula",
        format!("formula cannot be evaluated deterministically: {reason}; use the typed editor to supply an explicit cached value"),
        "edit.value.formula",
    )
}

fn map_render_error(error: RenderError) -> FacadeError {
    match error {
        RenderError::SheetIndexOutOfRange {
            requested,
            sheet_count,
        } => FacadeError::simple(
            "sheet_index_out_of_range",
            format!("sheet index {requested} is out of range for {sheet_count} sheets"),
            "sheetIndex",
        ),
        RenderError::InvalidRange { .. } => {
            FacadeError::simple("invalid_range", "render range is reversed", "range")
        }
        RenderError::RangeOutsideGrid { .. } => FacadeError::simple(
            "range_outside_grid",
            "render range exceeds the spreadsheet grid",
            "range",
        ),
        RenderError::LimitExceeded {
            kind,
            limit,
            actual,
        } => FacadeError::limit(limit_resource(kind), limit, actual),
        RenderError::CoordinateOverflow => FacadeError::simple(
            "coordinate_overflow",
            "render coordinate arithmetic overflowed",
            "layout",
        ),
        RenderError::Typography { reason } => FacadeError::simple(
            "typography_failed",
            format!("typography backend rejected input: {reason}"),
            "typography",
        ),
        RenderError::Backend { reason } => FacadeError::simple(
            "backend_failed",
            format!("output backend rejected input: {reason}"),
            "backend",
        ),
    }
}

fn limit_resource(kind: LimitKind) -> &'static str {
    kind.code()
}

fn js_error(error: FacadeError) -> JsValue {
    let js_error = js_sys::Error::new(&error.message);
    js_error.set_name("RxlsRenderError");
    let object: &JsValue = js_error.as_ref();
    set_property(object, "code", &JsValue::from_str(error.code));
    set_property(object, "location", &JsValue::from_str(error.location));
    set_property(
        object,
        "resource",
        &error.resource.map_or(JsValue::NULL, JsValue::from_str),
    );
    set_property(
        object,
        "limit",
        &error
            .limit
            .map_or(JsValue::NULL, |value| JsValue::from_f64(value as f64)),
    );
    set_property(
        object,
        "actual",
        &error
            .actual
            .map_or(JsValue::NULL, |value| JsValue::from_f64(value as f64)),
    );
    js_error.into()
}

fn set_property(object: &JsValue, name: &str, value: &JsValue) {
    let _ = js_sys::Reflect::set(object, &JsValue::from_str(name), value);
}

const VIEWPORT_METADATA_BYTES: u64 = 65_536;
const VIEWPORT_SVG_BYTES: u64 = 2_097_152;
const VIEWPORT_SCENE_NODES: u64 = 100_000;
const VIEWPORT_TILE_DIMENSION_RAW: u64 = 8_388_608;
const VIEWPORT_LOGICAL_DIMENSION_RAW: u64 = 16_384_000_000;
const VIEWPORT_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const VIEWPORT_DIAGNOSTICS: usize = 512;

/// Fixed bounded viewport preparation and tile capabilities, separate from legacy JSON.
#[wasm_bindgen(js_name = viewportCapabilitiesJson)]
pub fn viewport_capabilities_json() -> String {
    serde_json::json!({
        "schemaVersion": 1, "unitsPerPixel": 1024,
        "limits": {
            "maxOptionsBytes": 65_536, "maxCoordinateVisits": 2_000_000,
            "maxAxisRuns": 65_536, "maxGeometryBytes": 8_388_608,
            "maxLogicalDimensionRaw": VIEWPORT_LOGICAL_DIMENSION_RAW,
            "maxSourceRecords": MAX_CELLS, "maxTileDimensionRaw": VIEWPORT_TILE_DIMENSION_RAW,
            "maxTileSvgBytes": VIEWPORT_SVG_BYTES, "maxTileSceneNodes": VIEWPORT_SCENE_NODES,
            "maxMetadataBytes": VIEWPORT_METADATA_BYTES,
        }
    })
    .to_string()
}

#[derive(Debug)]
struct SessionViewport {
    geometry_id: String,
    revision: u64,
    sheet_index: usize,
    source: Arc<Workbook>,
    owner: Option<OwnedPreparedViewport>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct ViewportOptions {
    gridlines: Option<bool>,
    include_hidden: Option<bool>,
    limits: RequestedLimits,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ViewportRect {
    x_raw: u64,
    y_raw: u64,
    width_raw: u64,
    height_raw: u64,
}

impl ViewportRect {
    fn validate(self) -> Result<Self, FacadeError> {
        if self.width_raw == 0
            || self.height_raw == 0
            || self.width_raw > VIEWPORT_TILE_DIMENSION_RAW
            || self.height_raw > VIEWPORT_TILE_DIMENSION_RAW
            || self.x_raw > VIEWPORT_LOGICAL_DIMENSION_RAW
            || self.y_raw > VIEWPORT_LOGICAL_DIMENSION_RAW
            || self
                .x_raw
                .checked_add(self.width_raw)
                .is_none_or(|n| n > VIEWPORT_LOGICAL_DIMENSION_RAW)
            || self
                .y_raw
                .checked_add(self.height_raw)
                .is_none_or(|n| n > VIEWPORT_LOGICAL_DIMENSION_RAW)
        {
            return Err(viewport_failure(
                "invalid_viewport_rectangle",
                "viewport rectangle exceeds its bounds",
                "viewport.rect",
            ));
        }
        Ok(self)
    }

    fn fixed(self) -> rxls_render::Rect {
        // validate bounds every field below 2^34, safely inside signed Fixed.
        rxls_render::Rect {
            x: rxls_render::Fixed::from_raw(self.x_raw as i64),
            y: rxls_render::Fixed::from_raw(self.y_raw as i64),
            width: rxls_render::Fixed::from_raw(self.width_raw as i64),
            height: rxls_render::Fixed::from_raw(self.height_raw as i64),
        }
    }

    fn from_fixed(rect: rxls_render::Rect) -> Result<Self, FacadeError> {
        let nonnegative = |n: rxls_render::Fixed| {
            u64::try_from(n.raw()).map_err(|_| {
                viewport_failure(
                    "invalid_viewport_metadata",
                    "renderer returned negative viewport geometry",
                    "viewport.output",
                )
            })
        };
        Self {
            x_raw: nonnegative(rect.x)?,
            y_raw: nonnegative(rect.y)?,
            width_raw: nonnegative(rect.width)?,
            height_raw: nonnegative(rect.height)?,
        }
        .validate()
    }
}

impl RenderSession {
    fn next_viewport_revision(&self) -> Result<u64, FacadeError> {
        self.viewport_revision.checked_add(1).ok_or_else(|| {
            viewport_failure(
                "viewport_revision_overflow",
                "source revision cannot advance beyond u64",
                "viewport.revision",
            )
        })
    }

    fn stage_viewport_json_core(
        &mut self,
        sheet_index: usize,
        geometry_id: &str,
        options_json: &str,
    ) -> Result<String, FacadeError> {
        // At most one private stage; any new staging error leaves none behind.
        // Published geometry and its source identity remain unchanged on failure.
        self.provisional_viewport = None;
        viewport_geometry_id(geometry_id)?;
        if self
            .published_viewport
            .as_ref()
            .is_some_and(|p| p.geometry_id == geometry_id)
        {
            return Err(viewport_failure(
                "viewport_identity_in_use",
                "published geometry identity cannot be reused",
                "viewport.geometryId",
            ));
        }
        let request = viewport_options(options_json)?;
        let mut effective = effective_options(&request, self.font_pack.as_ref())?;
        effective.render.limits.max_output_bytes = effective
            .render
            .limits
            .max_output_bytes
            .min(VIEWPORT_SVG_BYTES);
        effective.render.limits.max_scene_nodes = effective
            .render
            .limits
            .max_scene_nodes
            .min(VIEWPORT_SCENE_NODES);
        check_font_bytes(self.font_pack_bytes, effective.resources.font_bytes)?;
        check_embedded_images(&self.workbook, effective.resources)?;
        let sheet = self
            .workbook
            .sheets
            .get(sheet_index)
            .ok_or(RenderError::SheetIndexOutOfRange {
                requested: sheet_index,
                sheet_count: self.workbook.sheets.len(),
            })
            .map_err(map_render_error)?;
        let visibility = match sheet.visible() {
            rxls::SheetVisible::Visible => "visible",
            rxls::SheetVisible::Hidden => "hidden",
            rxls::SheetVisible::VeryHidden => "veryHidden",
        };
        let source = Arc::clone(&self.workbook);
        let options = Arc::new(effective.render);
        // Empty Used still runs the same native source preflight and cap checks.
        let owner = OwnedPreparedViewport::prepare_used(
            Arc::clone(&source),
            sheet_index,
            options,
            ViewportLimits::default(),
        )
        .map_err(map_viewport_error)?;
        let (range, width, height, report) = if let Some(owner) = owner.as_ref() {
            let report = owner.preparation_report();
            viewport_validate_preparation(report)?;
            let width = viewport_extent(owner.columns().extent())?;
            let height = viewport_extent(owner.rows().extent())?;
            (
                Some(viewport_range(owner.source_range())),
                width,
                height,
                Some(ViewportPreparationWire::from(report)),
            )
        } else {
            (None, 0, 0, None)
        };
        let revision = self.viewport_revision.to_string();
        let descriptor = ViewportDescriptor {
            schema_version: 1,
            sheet_index,
            geometry_id,
            revision: &revision,
            source_range: range,
            width_raw: width,
            height_raw: height,
            sheet_visibility: visibility,
            preparation_report: report,
        };
        let output = viewport_serialize(&descriptor, VIEWPORT_METADATA_BYTES)?;
        let mut retained_id = String::new();
        retained_id
            .try_reserve_exact(geometry_id.len())
            .map_err(|_| viewport_allocation())?;
        retained_id.push_str(geometry_id);
        // No validation/serialization remains after retaining the complete stage.
        self.provisional_viewport = Some(SessionViewport {
            geometry_id: retained_id,
            revision: self.viewport_revision,
            sheet_index,
            source,
            owner,
        });
        Ok(output)
    }

    fn commit_viewport_core(
        &mut self,
        geometry_id: &str,
        revision: &str,
    ) -> Result<bool, FacadeError> {
        viewport_geometry_id(geometry_id)?;
        let revision = viewport_u64(revision, false, "viewport.revision")?;
        let staged = self
            .provisional_viewport
            .as_ref()
            .filter(|p| p.geometry_id == geometry_id)
            .ok_or_else(|| {
                viewport_failure(
                    "viewport_not_staged",
                    "matching viewport stage is absent",
                    "viewport.geometryId",
                )
            })?;
        self.viewport_matches(staged, staged.sheet_index, revision)?;
        let Some(staged) = self.provisional_viewport.take() else {
            return Err(viewport_failure(
                "viewport_not_staged",
                "viewport stage is absent",
                "viewport.geometryId",
            ));
        };
        // Synchronous atomic replacement; no fallible work after publication.
        self.published_viewport = Some(staged);
        Ok(true)
    }

    fn abort_viewport_core(&mut self, geometry_id: &str) -> bool {
        if self
            .provisional_viewport
            .as_ref()
            .is_some_and(|p| p.geometry_id == geometry_id)
        {
            self.provisional_viewport = None;
            true
        } else {
            false
        }
    }

    fn release_viewport_core(
        &mut self,
        sheet_index: usize,
        geometry_id: &str,
        revision: &str,
    ) -> Result<bool, FacadeError> {
        viewport_geometry_id(geometry_id)?;
        let revision = viewport_u64(revision, false, "viewport.revision")?;
        let Some(published) = self
            .published_viewport
            .as_ref()
            .filter(|p| p.geometry_id == geometry_id)
        else {
            return Ok(false);
        };
        self.viewport_matches(published, sheet_index, revision)?;
        self.published_viewport = None;
        Ok(true)
    }

    fn viewport_matches(
        &self,
        record: &SessionViewport,
        sheet_index: usize,
        revision: u64,
    ) -> Result<(), FacadeError> {
        if record.sheet_index != sheet_index {
            return Err(viewport_failure(
                "viewport_sheet_mismatch",
                "viewport belongs to a different sheet",
                "sheetIndex",
            ));
        }
        if record.revision != revision || record.revision != self.viewport_revision {
            return Err(viewport_failure(
                "viewport_revision_mismatch",
                "viewport source revision is stale or different",
                "viewport.revision",
            ));
        }
        if !Arc::ptr_eq(&record.source, &self.workbook)
            || record.owner.as_ref().is_some_and(|p| {
                !Arc::ptr_eq(p.workbook(), &record.source) || p.sheet_index() != record.sheet_index
            })
        {
            return Err(viewport_failure(
                "viewport_source_mismatch",
                "viewport belongs to a different source snapshot",
                "viewport.geometryId",
            ));
        }
        Ok(())
    }

    fn render_viewport_tile_json_core(
        &self,
        sheet_index: usize,
        geometry_id: &str,
        revision: &str,
        rect_json: &str,
        namespace: &str,
    ) -> Result<String, FacadeError> {
        viewport_geometry_id(geometry_id)?;
        let parsed_revision = viewport_u64(revision, false, "viewport.revision")?;
        let parsed_namespace = viewport_u64(namespace, false, "viewport.namespace")?;
        let requested = viewport_rect(rect_json)?;
        let published = self
            .published_viewport
            .as_ref()
            .filter(|p| p.geometry_id == geometry_id)
            .ok_or_else(|| {
                viewport_failure(
                    "viewport_not_prepared",
                    "published viewport is absent",
                    "viewport.geometryId",
                )
            })?;
        self.viewport_matches(published, sheet_index, parsed_revision)?;
        let tile = if let Some(owner) = published.owner.as_ref() {
            let facade = owner.as_prepared().map_err(map_viewport_error)?;
            render_viewport_tile(&facade, requested.fixed(), parsed_namespace)
                .map_err(map_viewport_error)?
        } else {
            None
        };
        let (logical_rect, source_range, report, metrics) = if let Some(tile) = tile.as_ref() {
            viewport_validate_tile(tile)?;
            (
                Some(ViewportRect::from_fixed(tile.logical_rect)?),
                Some(viewport_range(tile.source_range)),
                Some(ViewportRenderReportWire(&tile.report)),
                Some(ViewportMetrics {
                    coordinate_visits: tile.coordinate_visits,
                    geometry_bytes: tile.geometry_bytes,
                    halo_rows: tile.halo_rows,
                    halo_columns: tile.halo_columns,
                    halo_cells: tile.halo_cells,
                }),
            )
        } else {
            (None, None, None, None)
        };
        let metadata = ViewportTileWire {
            schema_version: 1,
            sheet_index,
            geometry_id,
            revision,
            namespace,
            requested_rect: requested,
            mime_type: "image/svg+xml",
            logical_rect,
            source_range,
            report,
            metrics,
        };
        viewport_serialize(&metadata, VIEWPORT_METADATA_BYTES)?;
        // Both passes borrow report/SVG strings, with no scene/vector clones.
        // Metadata excludes SVG; escaped JSON retains the old facade16MiB bound.
        viewport_serialize(
            &ViewportCompleteTileWire {
                metadata,
                svg: tile.as_ref().map(|tile| tile.svg.as_str()),
            },
            MAX_OUTPUT_BYTES,
        )
    }
}

fn viewport_failure(
    code: &'static str,
    message: &'static str,
    location: &'static str,
) -> FacadeError {
    FacadeError::simple(code, message, location)
}

fn map_viewport_error(error: ViewportError) -> FacadeError {
    match error {
        ViewportError::Render(error) => map_render_error(error),
        ViewportError::Limit {
            resource,
            limit,
            actual,
        } => FacadeError::limit(resource, limit, actual),
        ViewportError::Unsupported { reason } => FacadeError::simple(
            "viewport_unsupported",
            format!("viewport preparation or query is unsupported: {reason}"),
            "viewport",
        ),
    }
}

fn viewport_u64(text: &str, positive: bool, location: &'static str) -> Result<u64, FacadeError> {
    let invalid = || {
        viewport_failure(
            "invalid_viewport_request",
            "viewport counter is not a canonical u64 string",
            location,
        )
    };
    if text.is_empty() || text.len() > 20 || (text.len() > 1 && text.starts_with('0')) {
        return Err(invalid());
    }
    let mut value = 0_u64;
    for digit in text.bytes() {
        if !digit.is_ascii_digit() {
            return Err(invalid());
        }
        value = value
            .checked_mul(10)
            .and_then(|n| n.checked_add(u64::from(digit - b'0')))
            .ok_or_else(invalid)?;
    }
    if positive && value == 0 {
        return Err(invalid());
    }
    Ok(value)
}

fn viewport_geometry_id(text: &str) -> Result<(), FacadeError> {
    let invalid = || {
        viewport_failure(
            "invalid_viewport_request",
            "viewport geometry identity is invalid",
            "viewport.geometryId",
        )
    };
    let bytes = text.as_bytes();
    if bytes.len() < 41
        || bytes.len() > 60
        || bytes.get(..3) != Some(b"vp-")
        || bytes.get(39) != Some(&b'-')
    {
        return Err(invalid());
    }
    let uuid = bytes.get(3..39).ok_or_else(invalid)?;
    for (index, &byte) in uuid.iter().enumerate() {
        if [8, 13, 18, 23].contains(&index) {
            if byte != b'-' {
                return Err(invalid());
            }
        } else if !byte.is_ascii_digit() && !(b'a'..=b'f').contains(&byte) {
            return Err(invalid());
        }
    }
    if uuid.get(14) != Some(&b'4') || !uuid.get(19).is_some_and(|b| b"89ab".contains(b)) {
        return Err(invalid());
    }
    let counter = text.get(40..).ok_or_else(invalid)?;
    viewport_u64(counter, true, "viewport.geometryId")?;
    Ok(())
}

fn viewport_options(text: &str) -> Result<RequestOptions, FacadeError> {
    if text.len() as u64 > VIEWPORT_METADATA_BYTES {
        return Err(FacadeError::limit(
            "options_bytes",
            VIEWPORT_METADATA_BYTES,
            text.len() as u64,
        ));
    }
    let parsed: ViewportOptions = if text.trim().is_empty() {
        ViewportOptions::default()
    } else {
        serde_json::from_str(text).map_err(|_| {
            viewport_failure(
                "invalid_options",
                "viewport options contain an invalid or unsupported field",
                "options",
            )
        })?
    };
    Ok(RequestOptions {
        gridlines: parsed.gridlines,
        include_hidden: parsed.include_hidden,
        limits: parsed.limits,
        ..RequestOptions::default()
    })
}

fn viewport_rect(text: &str) -> Result<ViewportRect, FacadeError> {
    if text.len() as u64 > VIEWPORT_METADATA_BYTES {
        return Err(FacadeError::limit(
            "viewportMetadataBytes",
            VIEWPORT_METADATA_BYTES,
            text.len() as u64,
        ));
    }
    serde_json::from_str::<ViewportRect>(text)
        .map_err(|_| {
            viewport_failure(
                "invalid_viewport_rectangle",
                "viewport rectangle JSON is invalid",
                "viewport.rect",
            )
        })?
        .validate()
}

fn viewport_extent(value: rxls_render::Fixed) -> Result<u64, FacadeError> {
    let raw = u64::try_from(value.raw()).map_err(|_| viewport_serialization())?;
    if raw > VIEWPORT_LOGICAL_DIMENSION_RAW {
        return Err(viewport_serialization());
    }
    Ok(raw)
}

fn viewport_range(range: RenderRange) -> RangeRequest {
    RangeRequest {
        first_row: range.first_row,
        first_col: range.first_col,
        last_row: range.last_row,
        last_col: range.last_col,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewportDescriptor<'a> {
    schema_version: u32,
    sheet_index: usize,
    geometry_id: &'a str,
    revision: &'a str,
    source_range: Option<RangeRequest>,
    width_raw: u64,
    height_raw: u64,
    sheet_visibility: &'static str,
    preparation_report: Option<ViewportPreparationWire<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewportPreparationWire<'a> {
    coordinate_visits: u64,
    source_raw_cells: u64,
    source_hyperlinks: u64,
    source_index_build_peak_bytes: u64,
    geometry_bytes: u64,
    text_bytes: u64,
    shaped_glyphs: u64,
    text_work: u64,
    shaped_runs: u64,
    text_lines: u64,
    path_commands: u64,
    conditional_evaluations: u64,
    font_pack_sha256: Option<&'a str>,
    font_faces: ViewportFaces<'a>,
    warnings: ViewportWarnings<'a>,
}

impl<'a> From<&'a rxls_render::ViewportPreparationReport> for ViewportPreparationWire<'a> {
    fn from(report: &'a rxls_render::ViewportPreparationReport) -> Self {
        Self {
            coordinate_visits: report.coordinate_visits,
            source_raw_cells: report.source_raw_cells,
            source_hyperlinks: report.source_hyperlinks,
            source_index_build_peak_bytes: report.source_index_build_peak_bytes,
            geometry_bytes: report.geometry_bytes,
            text_bytes: report.text_bytes,
            shaped_glyphs: report.shaped_glyphs,
            text_work: report.text_work,
            shaped_runs: report.shaped_runs,
            text_lines: report.text_lines,
            path_commands: report.path_commands,
            conditional_evaluations: report.conditional_evaluations,
            font_pack_sha256: report.font_pack_sha256.as_deref(),
            font_faces: ViewportFaces(&report.font_faces),
            warnings: ViewportWarnings(&report.warnings),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewportTileWire<'a> {
    schema_version: u32,
    sheet_index: usize,
    geometry_id: &'a str,
    revision: &'a str,
    namespace: &'a str,
    requested_rect: ViewportRect,
    mime_type: &'static str,
    logical_rect: Option<ViewportRect>,
    source_range: Option<RangeRequest>,
    report: Option<ViewportRenderReportWire<'a>>,
    metrics: Option<ViewportMetrics>,
}

#[derive(Serialize)]
struct ViewportCompleteTileWire<'a> {
    #[serde(flatten)]
    metadata: ViewportTileWire<'a>,
    svg: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewportMetrics {
    coordinate_visits: u64,
    geometry_bytes: u64,
    halo_rows: u64,
    halo_columns: u64,
    halo_cells: u64,
}

struct ViewportRenderReportWire<'a>(&'a rxls_render::RenderReport);

impl Serialize for ViewportRenderReportWire<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        #[derive(Serialize)]
        struct SnakeRange {
            first_row: u32,
            first_col: u16,
            last_row: u32,
            last_col: u16,
        }
        let r = self.0;
        let mut map = serializer.serialize_struct("RenderReport", 20)?;
        map.serialize_field("schema_version", &r.schema_version)?;
        map.serialize_field("sheet_index", &r.sheet_index)?;
        map.serialize_field("sheet_name", &r.sheet_name)?;
        map.serialize_field(
            "range",
            &SnakeRange {
                first_row: r.range.first_row,
                first_col: r.range.first_col,
                last_row: r.range.last_row,
                last_col: r.range.last_col,
            },
        )?;
        map.serialize_field("rows_considered", &r.rows_considered)?;
        map.serialize_field("columns_considered", &r.columns_considered)?;
        map.serialize_field("cells_considered", &r.cells_considered)?;
        map.serialize_field("visible_rows", &r.visible_rows)?;
        map.serialize_field("visible_columns", &r.visible_columns)?;
        map.serialize_field("rendered_regions", &r.rendered_regions)?;
        map.serialize_field("hidden_rows_skipped", &r.hidden_rows_skipped)?;
        map.serialize_field("hidden_columns_skipped", &r.hidden_columns_skipped)?;
        map.serialize_field("merged_regions", &r.merged_regions)?;
        map.serialize_field("text_bytes", &r.text_bytes)?;
        map.serialize_field("glyphs", &r.glyphs)?;
        map.serialize_field("scene_nodes", &r.scene_nodes)?;
        map.serialize_field("svg_bytes", &r.svg_bytes)?;
        map.serialize_field("font_pack_sha256", &r.font_pack_sha256)?;
        map.serialize_field("font_faces", &ViewportFaces(&r.font_faces))?;
        map.serialize_field("warnings", &ViewportWarnings(&r.warnings))?;
        map.end()
    }
}

struct ViewportFaces<'a>(&'a [rxls_render::RenderedFontFace]);
impl Serialize for ViewportFaces<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        #[derive(Serialize)]
        struct Face<'a> {
            source_pack_sha256: &'a str,
            face_sha256: &'a str,
            family: &'a str,
            weight: u16,
            italic: bool,
            substituted: bool,
        }
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for face in self.0 {
            sequence.serialize_element(&Face {
                source_pack_sha256: &face.source_pack_sha256,
                face_sha256: &face.face_sha256,
                family: &face.family,
                weight: face.weight,
                italic: face.italic,
                substituted: face.substituted,
            })?;
        }
        sequence.end()
    }
}

struct ViewportWarnings<'a>(&'a [rxls_render::RenderWarning]);
impl Serialize for ViewportWarnings<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        #[derive(Serialize)]
        struct Coordinate {
            row: u32,
            col: u16,
        }
        #[derive(Serialize)]
        struct Warning {
            code: &'static str,
            occurrences: u64,
            first_cell: Option<Coordinate>,
        }
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for warning in self.0 {
            sequence.serialize_element(&Warning {
                code: warning.code.code(),
                occurrences: warning.occurrences,
                first_cell: warning.first_cell.map(|c| Coordinate {
                    row: c.row,
                    col: c.col,
                }),
            })?;
        }
        sequence.end()
    }
}

fn viewport_validate_count(value: u64, limit: u64) -> Result<(), FacadeError> {
    if value > limit {
        Err(viewport_serialization())
    } else {
        Ok(())
    }
}

fn viewport_validate_diagnostics(
    hash: Option<&str>,
    faces: &[rxls_render::RenderedFontFace],
    warnings: &[rxls_render::RenderWarning],
) -> Result<(), FacadeError> {
    let digest = |text: &str| {
        text.len() == 64
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if hash.is_some_and(|hash| !digest(hash))
        || faces.len() > VIEWPORT_DIAGNOSTICS
        || warnings.len() > VIEWPORT_DIAGNOSTICS
    {
        return Err(viewport_serialization());
    }
    for face in faces {
        if !digest(&face.source_pack_sha256)
            || !digest(&face.face_sha256)
            || face.family.len() > 4096
            || face.weight == 0
            || face.weight > 1000
        {
            return Err(viewport_serialization());
        }
    }
    for warning in warnings {
        if warning.occurrences == 0
            || warning.occurrences > VIEWPORT_SAFE_INTEGER
            || warning.code.code().len() > 128
            || warning
                .first_cell
                .is_some_and(|c| c.row > 1_048_575 || c.col > 16_383)
        {
            return Err(viewport_serialization());
        }
    }
    Ok(())
}

fn viewport_validate_preparation(
    report: &rxls_render::ViewportPreparationReport,
) -> Result<(), FacadeError> {
    for (value, limit) in [
        (report.coordinate_visits, 2_000_000),
        (report.source_raw_cells, MAX_CELLS),
        (report.source_hyperlinks, MAX_CELLS),
        (report.source_index_build_peak_bytes, 8_388_608),
        (report.geometry_bytes, 8_388_608),
        (report.text_bytes, MAX_TEXT_BYTES),
        (report.shaped_glyphs, MAX_GLYPHS),
        (report.text_work, VIEWPORT_SAFE_INTEGER),
        (report.shaped_runs, MAX_TEXT_RUNS),
        (report.text_lines, MAX_TEXT_LINES),
        (report.path_commands, MAX_PATH_COMMANDS),
        (report.conditional_evaluations, MAX_CONDITIONAL_EVALUATIONS),
    ] {
        viewport_validate_count(value, limit)?;
    }
    if report
        .source_raw_cells
        .checked_add(report.source_hyperlinks)
        .is_none_or(|n| n > MAX_CELLS)
    {
        return Err(viewport_serialization());
    }
    viewport_validate_diagnostics(
        report.font_pack_sha256.as_deref(),
        &report.font_faces,
        &report.warnings,
    )
}

fn viewport_validate_tile(tile: &rxls_render::ViewportTile) -> Result<(), FacadeError> {
    let r = &tile.report;
    for count in [
        r.rows_considered,
        r.columns_considered,
        r.cells_considered,
        r.visible_rows,
        r.visible_columns,
        r.rendered_regions,
        r.hidden_rows_skipped,
        r.hidden_columns_skipped,
        r.merged_regions,
        r.text_bytes,
        r.glyphs,
        r.scene_nodes,
        r.svg_bytes,
    ] {
        viewport_validate_count(count, VIEWPORT_SAFE_INTEGER)?;
    }
    for (value, limit) in [
        (r.visible_rows, MAX_ROWS),
        (r.visible_columns, MAX_COLUMNS),
        (r.cells_considered, MAX_CELLS),
        (r.text_bytes, MAX_TEXT_BYTES),
        (r.glyphs, MAX_GLYPHS),
        (r.scene_nodes, VIEWPORT_SCENE_NODES),
        (r.svg_bytes, VIEWPORT_SVG_BYTES),
        (tile.coordinate_visits, 2_000_000),
        (tile.geometry_bytes, 8_388_608),
        (tile.halo_rows, MAX_ROWS),
        (tile.halo_columns, MAX_COLUMNS),
        (tile.halo_cells, MAX_CELLS),
    ] {
        viewport_validate_count(value, limit)?;
    }
    let total_rows = r
        .visible_rows
        .checked_add(tile.halo_rows)
        .ok_or_else(viewport_serialization)?;
    let total_cols = r
        .visible_columns
        .checked_add(tile.halo_columns)
        .ok_or_else(viewport_serialization)?;
    let total = total_rows
        .checked_mul(total_cols)
        .ok_or_else(viewport_serialization)?;
    let visible = r
        .visible_rows
        .checked_mul(r.visible_columns)
        .ok_or_else(viewport_serialization)?;
    if total_rows > MAX_ROWS
        || total_cols > MAX_COLUMNS
        || total > MAX_CELLS
        || total.checked_sub(visible) != Some(tile.halo_cells)
        || r.schema_version != 2
        || r.range != tile.source_range
        || r.svg_bytes != tile.svg.len() as u64
        || r.sheet_name.len() > 4096
    {
        return Err(viewport_serialization());
    }
    viewport_validate_diagnostics(r.font_pack_sha256.as_deref(), &r.font_faces, &r.warnings)
}

fn viewport_allocation() -> FacadeError {
    viewport_failure(
        "allocation_failed",
        "bounded viewport output allocation failed",
        "viewport.output",
    )
}

fn viewport_serialization() -> FacadeError {
    viewport_failure(
        "invalid_viewport_metadata",
        "viewport metadata could not be represented within its contract",
        "viewport.output",
    )
}

struct ViewportWriter {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: Option<u64>,
    allocation_failed: bool,
}

impl std::io::Write for ViewportWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let actual = self.bytes.len().checked_add(bytes.len());
        let Some(actual) = actual.filter(|&n| n <= self.limit) else {
            self.exceeded = Some((self.bytes.len() as u64).saturating_add(bytes.len() as u64));
            return Err(std::io::Error::other("viewport output exceeds byte cap"));
        };
        if actual > self.bytes.capacity() {
            // Geometric growth avoids one reallocation per JSON token. The
            // reservation request never exceeds the same inclusive byte cap.
            let capacity = self
                .bytes
                .capacity()
                .max(256)
                .saturating_mul(2)
                .max(actual)
                .min(self.limit);
            if self
                .bytes
                .try_reserve_exact(capacity - self.bytes.len())
                .is_err()
            {
                self.allocation_failed = true;
                return Err(std::io::Error::other("viewport output allocation failed"));
            }
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn viewport_serialize<T: Serialize>(value: &T, limit: u64) -> Result<String, FacadeError> {
    let mut writer = ViewportWriter {
        bytes: Vec::new(),
        limit: usize::try_from(limit).map_err(|_| viewport_serialization())?,
        exceeded: None,
        allocation_failed: false,
    };
    if serde_json::to_writer(&mut writer, value).is_err() {
        if let Some(actual) = writer.exceeded {
            let resource = if limit == VIEWPORT_METADATA_BYTES {
                "viewportMetadataBytes"
            } else {
                "outputBytes"
            };
            return Err(FacadeError::limit(resource, limit, actual));
        }
        return Err(if writer.allocation_failed {
            viewport_allocation()
        } else {
            viewport_serialization()
        });
    }
    String::from_utf8(writer.bytes).map_err(|_| viewport_serialization())
}

#[cfg(test)]
mod viewport_tests {
    use super::*;

    const ID: &str = "vp-12345678-1234-4234-8234-123456789abc-1";
    const NEXT: &str = "vp-12345678-1234-4234-9234-123456789abc-2";
    const LAST: &str = "vp-12345678-1234-4234-a234-123456789abc-18446744073709551615";
    const RECT: &str = r#"{"xRaw":0,"yRaw":0,"widthRaw":65536,"heightRaw":40960}"#;
    const PROPERTIES: &str = r#"{"title":"changed","subject":null,"creator":null,"keywords":null,"description":null,"lastModifiedBy":null,"company":null,"created":null}"#;

    fn source() -> Vec<u8> {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Viewport 한국어");
        sheet.set_default_row_height(15.0);
        sheet.write_number(0, 0, 1);
        sheet.write_number(1, 0, 2);
        workbook.to_xlsx()
    }

    fn session() -> RenderSession {
        RenderSession::new_core(&source(), &[]).unwrap()
    }
    fn json(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    }
    fn publish(session: &mut RenderSession, id: &str) -> serde_json::Value {
        let descriptor = json(&session.stage_viewport_json_core(0, id, "{}").unwrap());
        assert!(session
            .commit_viewport_core(id, descriptor["revision"].as_str().unwrap())
            .unwrap());
        descriptor
    }

    #[test]
    fn native_capabilities_and_canonical_u64_tokens_match_worker_transport() {
        let caps = json(&viewport_capabilities_json());
        assert_eq!(caps.as_object().unwrap().len(), 3);
        assert_eq!(caps["schemaVersion"], 1);
        assert_eq!(caps["unitsPerPixel"], 1024);
        assert_eq!(caps["limits"].as_object().unwrap().len(), 10);
        assert_eq!(caps["limits"]["maxLogicalDimensionRaw"], 16_384_000_000_u64);
        assert_eq!(caps["limits"]["maxTileSvgBytes"], 2_097_152);
        assert_eq!(
            viewport_u64("18446744073709551615", false, "test").unwrap(),
            u64::MAX
        );
        assert_eq!(viewport_u64("0", false, "test").unwrap(), 0);
        for bad in [
            "",
            "00",
            "01",
            "-1",
            "+1",
            " 1",
            "1 ",
            "1.0",
            "1e3",
            "１",
            "18446744073709551616",
        ] {
            assert!(viewport_u64(bad, false, "test").is_err(), "{bad}");
        }
        assert!(viewport_u64("0", true, "test").is_err());
        for good in [ID, NEXT, LAST] {
            viewport_geometry_id(good).unwrap();
        }
        for bad in [
            ID.replace("-1", "-0"),
            ID.replace("-1", "-01"),
            ID.replace("4234", "5234"),
            ID.replace("8234", "7234"),
            ID.replace("abc", "ABC"),
            format!("{ID}x"),
            LAST.replace("18446744073709551615", "18446744073709551616"),
        ] {
            assert!(viewport_geometry_id(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn explicit_stage_commit_reuses_source_geometry_and_keeps_legacy_json_exact() {
        let mut session = session();
        let before_legacy = session.render_sheet_svg_core(0, "{}").unwrap();
        let source = Arc::clone(&session.workbook);
        let descriptor = json(&session.stage_viewport_json_core(0, ID, "{}").unwrap());
        assert_eq!(descriptor.as_object().unwrap().len(), 9);
        assert_eq!(descriptor["revision"], "0");
        assert_eq!(descriptor["sheetVisibility"], "visible");
        assert_eq!(
            descriptor["sourceRange"],
            serde_json::json!({"firstRow":0,"firstCol":0,"lastRow":1,"lastCol":0})
        );
        assert_eq!(
            descriptor["preparationReport"].as_object().unwrap().len(),
            15
        );
        assert_eq!(descriptor["preparationReport"]["sourceRawCells"], 2);
        assert!(session.published_viewport.is_none());
        assert_eq!(
            session
                .render_viewport_tile_json_core(0, ID, "0", RECT, "0")
                .unwrap_err()
                .code,
            "viewport_not_prepared"
        );
        session.commit_viewport_core(ID, "0").unwrap();
        let owner = session
            .published_viewport
            .as_ref()
            .unwrap()
            .owner
            .as_ref()
            .unwrap();
        let geometry = owner.rows() as *const _;
        let preparation = viewport_serialize(
            &ViewportPreparationWire::from(owner.preparation_report()),
            VIEWPORT_METADATA_BYTES,
        )
        .unwrap();
        assert!(Arc::ptr_eq(owner.workbook(), &source));
        let first = session
            .render_viewport_tile_json_core(0, ID, "0", RECT, "18446744073709551615")
            .unwrap();
        assert_eq!(
            first,
            session
                .render_viewport_tile_json_core(0, ID, "0", RECT, "18446744073709551615")
                .unwrap()
        );
        let wire = json(&first);
        assert_eq!(wire.as_object().unwrap().len(), 12);
        assert_eq!(wire["namespace"], "18446744073709551615");
        let facade = owner.as_prepared().unwrap();
        let native = render_viewport_tile(&facade, viewport_rect(RECT).unwrap().fixed(), u64::MAX)
            .unwrap()
            .unwrap();
        assert_eq!(wire["report"], json(&native.report.to_json()));
        assert_eq!(wire["svg"], native.svg);
        assert_eq!(
            wire["metrics"]["coordinateVisits"],
            native.coordinate_visits
        );
        assert_eq!(wire["metrics"]["haloCells"], native.halo_cells);
        assert_eq!(owner.rows() as *const _, geometry);
        assert_eq!(
            viewport_serialize(
                &ViewportPreparationWire::from(owner.preparation_report()),
                VIEWPORT_METADATA_BYTES
            )
            .unwrap(),
            preparation
        );
        assert!(Arc::ptr_eq(&session.workbook, &source));
        assert_eq!(
            session.render_sheet_svg_core(0, "{}").unwrap(),
            before_legacy
        );
        assert!(!session
            .edit_state_value()
            .as_object()
            .unwrap()
            .contains_key("revision"));
    }

    #[test]
    fn failed_stage_preserves_publication_and_removes_only_provisional_state() {
        let mut session = session();
        publish(&mut session, ID);
        let before = session
            .render_viewport_tile_json_core(0, ID, "0", RECT, "1")
            .unwrap();
        session.stage_viewport_json_core(0, NEXT, "{}").unwrap();
        assert_eq!(
            session
                .stage_viewport_json_core(0, LAST, r#"{"limits":{"maxCells":1}}"#)
                .unwrap_err()
                .code,
            "limit_exceeded"
        );
        assert!(session.provisional_viewport.is_none());
        assert_eq!(
            session
                .render_viewport_tile_json_core(0, ID, "0", RECT, "1")
                .unwrap(),
            before
        );
        assert!(!session.abort_viewport_core(NEXT));
        assert_eq!(
            session
                .stage_viewport_json_core(0, ID, "{}")
                .unwrap_err()
                .code,
            "viewport_identity_in_use"
        );
        assert!(session.provisional_viewport.is_none());
        assert!(session
            .stage_viewport_json_core(usize::MAX, NEXT, "{}")
            .is_err());
        assert!(session.provisional_viewport.is_none());
        assert_eq!(
            session
                .render_viewport_tile_json_core(0, ID, "0", RECT, "1")
                .unwrap(),
            before
        );
    }

    #[test]
    fn live_identity_requires_exact_sheet_revision_and_source_for_commit_render_release() {
        let mut session = session();
        session.stage_viewport_json_core(0, ID, "{}").unwrap();
        assert_eq!(
            session.commit_viewport_core(ID, "1").unwrap_err().code,
            "viewport_revision_mismatch"
        );
        assert!(session.provisional_viewport.is_some());
        session.commit_viewport_core(ID, "0").unwrap();
        assert_eq!(
            session
                .render_viewport_tile_json_core(1, ID, "0", RECT, "0")
                .unwrap_err()
                .code,
            "viewport_sheet_mismatch"
        );
        assert_eq!(
            session
                .render_viewport_tile_json_core(0, ID, "1", RECT, "0")
                .unwrap_err()
                .code,
            "viewport_revision_mismatch"
        );
        assert_eq!(
            session.release_viewport_core(1, ID, "0").unwrap_err().code,
            "viewport_sheet_mismatch"
        );
        assert_eq!(
            session.release_viewport_core(0, ID, "1").unwrap_err().code,
            "viewport_revision_mismatch"
        );
        assert!(!session.release_viewport_core(0, NEXT, "0").unwrap());
        let mut other = self::session();
        other.published_viewport = session.published_viewport.take();
        assert_eq!(
            other
                .render_viewport_tile_json_core(0, ID, "0", RECT, "0")
                .unwrap_err()
                .code,
            "viewport_source_mismatch"
        );
        assert_eq!(
            other.release_viewport_core(0, ID, "0").unwrap_err().code,
            "viewport_source_mismatch"
        );
        let mut third = self::session();
        other.stage_viewport_json_core(0, NEXT, "{}").unwrap();
        third.provisional_viewport = other.provisional_viewport.take();
        assert_eq!(
            third.commit_viewport_core(NEXT, "0").unwrap_err().code,
            "viewport_source_mismatch"
        );
    }

    #[test]
    fn abort_and_release_have_disjoint_exact_identity_cleanup() {
        let mut session = session();
        publish(&mut session, ID);
        session.stage_viewport_json_core(0, NEXT, "{}").unwrap();
        assert!(!session.abort_viewport_core(ID));
        assert!(session.abort_viewport_core(NEXT));
        assert!(!session.abort_viewport_core(NEXT));
        assert!(session.published_viewport.is_some());
        session.stage_viewport_json_core(0, NEXT, "{}").unwrap();
        assert!(session.release_viewport_core(0, ID, "0").unwrap());
        assert!(!session.release_viewport_core(0, ID, "0").unwrap());
        assert!(session.provisional_viewport.is_some());
        session.commit_viewport_core(NEXT, "0").unwrap();
        assert!(session.release_viewport_core(0, NEXT, "0").unwrap());
    }

    #[test]
    fn empty_used_and_all_hidden_source_are_distinct_without_fabricated_report() {
        for hidden in [false, true] {
            let mut workbook = Workbook::new();
            let sheet = workbook.add_sheet("Empty or hidden");
            sheet.set_default_row_height(15.0);
            if hidden {
                sheet.write_number(0, 0, 1);
                sheet.hide_row(0);
                sheet.hide_column(0);
            }
            let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
            let descriptor = publish(&mut session, ID);
            assert_eq!(descriptor["widthRaw"], 0);
            assert_eq!(descriptor["heightRaw"], 0);
            assert_eq!(descriptor["sourceRange"].is_null(), !hidden);
            assert_eq!(descriptor["preparationReport"].is_null(), !hidden);
            let tile = json(
                &session
                    .render_viewport_tile_json_core(0, ID, "0", RECT, "0")
                    .unwrap(),
            );
            for key in ["logicalRect", "sourceRange", "svg", "report", "metrics"] {
                assert!(tile[key].is_null());
            }
            assert_eq!(
                session
                    .stage_viewport_json_core(0, NEXT, r#"{"limits":{"maxFontBytes":67108865}}"#)
                    .unwrap_err()
                    .code,
                "limit_exceeded"
            );
            assert!(session.provisional_viewport.is_none());
            assert!(session.published_viewport.is_some());
        }
    }

    #[test]
    fn successful_cell_range_property_and_history_changes_invalidate_atomically() {
        let mut session = session();
        for change in 0..5 {
            let descriptor = publish(&mut session, ID);
            assert_eq!(descriptor["revision"], change.to_string());
            session.stage_viewport_json_core(0, NEXT, "{}").unwrap();
            let output = match change {
                0 => session.set_cell_json_core(r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":5}}"#),
                1 => session.set_range_recalculate_json_core(r#"{"sheetIndex":0,"startRow":0,"startCol":1,"values":[[{"kind":"number","value":9},{"kind":"formula-auto","formula":"=A1+B1"}]]}"#),
                2 => session.set_document_properties_json_core(PROPERTIES),
                3 => session.undo_edit_core(),
                _ => session.redo_edit_core(),
            }.unwrap();
            let response = json(&output);
            assert_eq!(response["editState"]["schemaVersion"], 2);
            assert_eq!(response["editState"], session.edit_state_value());
            let calculation = &response["editState"]["calculation"];
            assert_eq!(
                calculation["status"],
                if change == 0 { "unknown" } else { "observed" }
            );
            if change == 1 {
                assert_eq!(calculation["summary"], response["recalculation"]);
            }
            assert!(!response.as_object().unwrap().contains_key("revision"));
            assert_eq!(session.viewport_revision, change + 1);
            assert!(session.published_viewport.is_none());
            assert!(session.provisional_viewport.is_none());
            assert!(!session
                .release_viewport_core(0, ID, &change.to_string())
                .unwrap());
            assert_eq!(
                session
                    .render_viewport_tile_json_core(0, ID, &change.to_string(), RECT, "0")
                    .unwrap_err()
                    .code,
                "viewport_not_prepared"
            );
        }
        assert!(
            matches!(session.workbook.sheets[0].cell(0,2),Some(Cell::Formula { cached,.. }) if **cached==Cell::Number(14.0))
        );
    }

    #[test]
    fn rejected_edits_and_save_read_preserve_source_revision_and_both_handles() {
        let mut session = session();
        publish(&mut session, ID);
        session.stage_viewport_json_core(0, NEXT, "{}").unwrap();
        let source = Arc::clone(&session.workbook);
        let state = session.edit_state_value();
        let before = session.save_document_bytes_core().unwrap();
        session.read_cell_json_core(0, 0, 0).unwrap();
        session
            .inspection_json_core(&RequestOptions::default())
            .unwrap();
        assert!(session.set_cell_json_core(r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"formula-auto","formula":"=NOW()"}}"#).is_err());
        assert!(session
            .set_range_recalculate_json_core(
                r#"{"sheetIndex":0,"startRow":0,"startCol":0,"values":[]}"#
            )
            .is_err());
        assert!(session
            .set_document_properties_json_core(r#"{"unknown":"x"}"#)
            .is_err());
        assert!(session.undo_edit_core().is_err());
        assert_eq!(session.viewport_revision, 0);
        assert!(Arc::ptr_eq(&source, &session.workbook));
        assert_eq!(session.edit_state_value(), state);
        assert_eq!(session.save_document_bytes_core().unwrap(), before);
        assert!(session.published_viewport.is_some());
        assert!(session.provisional_viewport.is_some());
        session.commit_viewport_core(NEXT, "0").unwrap();
    }

    #[test]
    fn revision_overflow_rejects_edits_undo_redo_before_source_or_history_mutation() {
        let mut session = session();
        session
            .set_cell_json_core(
                r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":3}}"#,
            )
            .unwrap();
        session
            .set_cell_json_core(
                r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":4}}"#,
            )
            .unwrap();
        session.undo_edit_core().unwrap();
        session.viewport_revision = u64::MAX;
        publish(&mut session, ID);
        session.stage_viewport_json_core(0, NEXT, "{}").unwrap();
        let source = Arc::clone(&session.workbook);
        let state = session.edit_state_value();
        let before = session.save_document_bytes_core().unwrap();
        for action in 0..5 {
            let error = match action {
                0 => session.set_cell_json_core(r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":6}}"#),
                1 => session.set_range_recalculate_json_core(r#"{"sheetIndex":0,"startRow":0,"startCol":0,"values":[[{"kind":"number","value":6}]]}"#),
                2 => session.set_document_properties_json_core(PROPERTIES),
                3 => session.undo_edit_core(), _ => session.redo_edit_core(),
            }.unwrap_err();
            assert_eq!(error.code, "viewport_revision_overflow");
            assert!(Arc::ptr_eq(&source, &session.workbook));
            assert_eq!(session.viewport_revision, u64::MAX);
            assert_eq!(session.edit_state_value(), state);
            assert_eq!(session.save_document_bytes_core().unwrap(), before);
            assert!(session.published_viewport.is_some());
            assert!(session.provisional_viewport.is_some());
        }
        session
            .commit_viewport_core(NEXT, "18446744073709551615")
            .unwrap();
        let result = json(
            &session
                .render_viewport_tile_json_core(
                    0,
                    NEXT,
                    "18446744073709551615",
                    RECT,
                    "18446744073709551615",
                )
                .unwrap(),
        );
        assert_eq!(result["revision"], "18446744073709551615");
    }

    #[test]
    fn high_raw_coordinates_and_u64_namespace_render_without_number_truncation() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Tall sparse");
        sheet.set_default_row_height(15.0);
        sheet.write_number(0, 0, 1);
        sheet.write_number(500_000, 0, 9);
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        let descriptor = publish(&mut session, LAST);
        assert!(descriptor["heightRaw"].as_u64().unwrap() > u64::from(u32::MAX));
        let owner = session
            .published_viewport
            .as_ref()
            .unwrap()
            .owner
            .as_ref()
            .unwrap();
        let (y, height) = owner.rows().track(500_000).unwrap();
        let (_, width) = owner.columns().track(0).unwrap();
        let rect = ViewportRect {
            x_raw: 0,
            y_raw: y.raw() as u64,
            width_raw: width.raw() as u64,
            height_raw: height.raw() as u64,
        };
        let request = viewport_serialize(&rect, VIEWPORT_METADATA_BYTES).unwrap();
        let tile = json(
            &session
                .render_viewport_tile_json_core(0, LAST, "0", &request, "18446744073709551615")
                .unwrap(),
        );
        assert_eq!(tile["requestedRect"]["yRaw"], rect.y_raw);
        assert_eq!(tile["logicalRect"]["yRaw"], rect.y_raw);
        assert_eq!(tile["sourceRange"]["firstRow"], 500_000);
        assert_eq!(tile["namespace"], "18446744073709551615");
        assert!(tile["svg"]
            .as_str()
            .unwrap()
            .contains("18446744073709551615"));
        let outside = format!(
            r#"{{"xRaw":0,"yRaw":{},"widthRaw":1,"heightRaw":1}}"#,
            descriptor["heightRaw"].as_u64().unwrap()
        );
        let empty = json(
            &session
                .render_viewport_tile_json_core(0, LAST, "0", &outside, "0")
                .unwrap(),
        );
        assert!(empty["svg"].is_null());
    }

    #[test]
    fn viewport_options_reuse_all_thirty_limits_and_forbid_other_top_level_fields() {
        let all = r#"{"gridlines":false,"includeHidden":true,"limits":{"maxRows":4096,"maxColumns":512,"maxCells":250000,"maxConditionalRules":2048,"maxConditionalEvaluations":500000,"maxDrawingObjects":2048,"maxMediaBytes":16777216,"maxImageDimension":8192,"maxImagePixels":16777216,"maxDecodedMediaBytes":67108864,"maxChartSeries":128,"maxChartPoints":250000,"maxTextBytes":8388608,"maxGlyphs":1000000,"maxTextRuns":500000,"maxTextLines":250000,"maxPathCommands":4000000,"maxSceneNodes":1000000,"maxDimensionRaw":2048000000,"maxOutputBytes":16777216,"maxLogicalPages":2048,"maxPages":512,"maxTotalSceneNodes":2000000,"maxBackendCommands":4000000,"maxRasterDimension":8192,"maxRasterPixels":33554432,"maxPngBytes":16777216,"maxImageBytes":0,"maxImages":0,"maxFontBytes":0}}"#;
        assert_eq!(json(all)["limits"].as_object().unwrap().len(), 30);
        let request = viewport_options(all).unwrap();
        let effective = effective_options(&request, None).unwrap();
        assert!(!effective.render.gridlines);
        assert!(effective.render.include_hidden);
        assert_eq!(effective.resources.font_bytes, 0);
        assert_eq!(effective.resources.images, 0);
        let mut session = session();
        session.stage_viewport_json_core(0, ID, all).unwrap();
        let options = session
            .provisional_viewport
            .as_ref()
            .unwrap()
            .owner
            .as_ref()
            .unwrap()
            .options();
        assert_eq!(options.limits.max_output_bytes, VIEWPORT_SVG_BYTES);
        assert_eq!(options.limits.max_scene_nodes, VIEWPORT_SCENE_NODES);
        for key in ["range", "omitSparsePages", "singlePageSheets", "unknown"] {
            let bad = format!(r#"{{"{key}":null}}"#);
            assert_eq!(viewport_options(&bad).unwrap_err().code, "invalid_options");
        }
        assert!(viewport_options(r#"{"limits":{"unknown":1}}"#).is_err());
        assert!(viewport_options(&" ".repeat(65_537)).is_err());
        assert!(effective_options(
            &viewport_options(r#"{"limits":{"maxFontBytes":67108865}}"#).unwrap(),
            None
        )
        .is_err());
    }

    #[test]
    fn caller_lowered_tile_caps_remain_native_authoritative() {
        let mut session = session();
        let baseline = publish(&mut session, ID);
        assert!(!baseline["preparationReport"].is_null());
        let original = session
            .render_viewport_tile_json_core(0, ID, "0", RECT, "0")
            .unwrap();
        session
            .stage_viewport_json_core(
                0,
                NEXT,
                r#"{"limits":{"maxOutputBytes":1,"maxSceneNodes":100000}}"#,
            )
            .unwrap();
        session.commit_viewport_core(NEXT, "0").unwrap();
        assert_eq!(
            session
                .render_viewport_tile_json_core(0, NEXT, "0", RECT, "0")
                .unwrap_err()
                .code,
            "limit_exceeded"
        );
        session
            .stage_viewport_json_core(0, LAST, r#"{"limits":{"maxSceneNodes":1}}"#)
            .unwrap();
        session.commit_viewport_core(LAST, "0").unwrap();
        assert_eq!(
            session
                .render_viewport_tile_json_core(0, LAST, "0", RECT, "0")
                .unwrap_err()
                .code,
            "limit_exceeded"
        );
        assert!(!original.is_empty());
    }

    #[test]
    fn rectangles_reject_overflow_fraction_and_unknown_fields_before_rendering() {
        for rect in [
            r#"{"xRaw":0,"yRaw":0,"widthRaw":0,"heightRaw":1}"#,
            r#"{"xRaw":16384000000,"yRaw":0,"widthRaw":1,"heightRaw":1}"#,
            r#"{"xRaw":18446744073709551615,"yRaw":0,"widthRaw":1,"heightRaw":1}"#,
            r#"{"xRaw":0.5,"yRaw":0,"widthRaw":1,"heightRaw":1}"#,
            r#"{"xRaw":-1,"yRaw":0,"widthRaw":1,"heightRaw":1}"#,
            r#"{"xRaw":0,"yRaw":0,"widthRaw":8388609,"heightRaw":1}"#,
            r#"{"xRaw":0,"yRaw":0,"widthRaw":1,"heightRaw":1,"extra":null}"#,
        ] {
            assert!(viewport_rect(rect).is_err(), "{rect}");
        }
        assert!(viewport_rect(&" ".repeat(65_537)).is_err());
    }

    #[test]
    fn metadata_serialization_has_independent_exact_byte_cap_before_growth() {
        use std::io::Write;
        let mut writer = ViewportWriter {
            bytes: Vec::new(),
            limit: 3,
            exceeded: None,
            allocation_failed: false,
        };
        writer.write_all(b"abc").unwrap();
        assert!(writer.write_all(b"d").is_err());
        assert_eq!(writer.bytes, b"abc");
        assert_eq!(writer.exceeded, Some(4));
        let huge = "\\".repeat(32_768);
        assert_eq!(
            viewport_serialize(&huge, VIEWPORT_METADATA_BYTES)
                .unwrap_err()
                .resource,
            Some("viewportMetadataBytes")
        );
        let ordinary = serde_json::json!({"unicode":"한국어\n\"","count":9007199254740991_u64});
        let expected = serde_json::to_string(&ordinary).unwrap();
        assert_eq!(
            viewport_serialize(&ordinary, expected.len() as u64).unwrap(),
            expected
        );
        assert!(viewport_serialize(&ordinary, expected.len() as u64 - 1).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authored_workbook() -> Vec<u8> {
        let mut workbook = Workbook::new();
        workbook.add_sheet("한글 Sheet").write(0, 0, "hello");
        workbook.to_xlsx()
    }

    fn styled_authored_workbook() -> Vec<u8> {
        let mut workbook = Workbook::new();
        workbook.add_sheet("Styled").write_with_format(
            0,
            0,
            "styled",
            &rxls::Format::new().set_bold(),
        );
        workbook.to_xlsx()
    }

    #[test]
    fn interactive_sheet_json_is_exact_bounded_and_keeps_standard_svg_unchanged() {
        let session = RenderSession::new_core(&authored_workbook(), &[]).unwrap();
        let options = r#"{"range":{"firstRow":0,"firstCol":0,"lastRow":1,"lastCol":1}}"#;
        let result = session
            .render_sheet_interactive_json_core(0, options)
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 2);
        assert_eq!(
            value["svg"],
            session.render_sheet_svg_core(0, options).unwrap()
        );
        let map = &value["interaction"];
        assert_eq!(map.as_object().unwrap().len(), 4);
        assert_eq!(map["schemaVersion"], 1);
        assert_eq!(map["cells"].as_array().unwrap().len(), 4);
        assert!(map["width"].as_f64().unwrap() > 0.0);
        assert!(map["height"].as_f64().unwrap() > 0.0);
        for cell in map["cells"].as_array().unwrap() {
            assert_eq!(cell.as_array().unwrap().len(), 6);
            assert!(cell[2].as_f64().unwrap() >= 0.0);
            assert!(cell[3].as_f64().unwrap() >= 0.0);
            assert!(cell[4].as_f64().unwrap() > 0.0);
            assert!(cell[5].as_f64().unwrap() > 0.0);
        }
        let mut capped: serde_json::Value = serde_json::from_str(options).unwrap();
        capped["limits"] = serde_json::json!({"maxOutputBytes":result.len()});
        assert_eq!(
            session
                .render_sheet_interactive_json_core(0, &capped.to_string())
                .unwrap(),
            result
        );
        capped["limits"]["maxOutputBytes"] = serde_json::json!(result.len() - 1);
        let error = session
            .render_sheet_interactive_json_core(0, &capped.to_string())
            .unwrap_err();
        assert_eq!(error.resource, Some("outputBytes"));
        assert_eq!(error.limit, Some((result.len() - 1) as u64));
        assert!(error.actual.unwrap() > error.limit.unwrap());
        // The old SVG-only operation still fits: the rejected excess is the
        // combined JSON envelope/escaping/geometry, not merely the SVG bytes.
        assert!(session
            .render_sheet_svg_core(0, &capped.to_string())
            .is_ok());
        capped["limits"] = serde_json::json!({"maxCells":3});
        assert_eq!(
            session
                .render_sheet_interactive_json_core(0, &capped.to_string())
                .unwrap_err()
                .resource,
            Some("cells")
        );
    }

    #[test]
    fn automatic_formula_uses_deterministic_reference_cache_and_round_trips_history() {
        let mut workbook = Workbook::new();
        workbook.add_sheet("Data").write_number(0, 0, 7.0);
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        session.set_cell_json_core(r#"{"sheetIndex":0,"row":0,"col":1,"value":{"kind":"formula-auto","formula":"=A1*2+SUM(A1,3)"}}"#).unwrap();
        let read: serde_json::Value =
            serde_json::from_str(&session.read_cell_json_core(0, 0, 1).unwrap()).unwrap();
        assert_eq!(read["value"]["kind"], "formula");
        assert_eq!(read["value"]["formula"], "A1*2+SUM(A1,3)");
        assert_eq!(
            read["value"]["cached"],
            serde_json::json!({"kind":"number","value":24.0})
        );
        let saved = session.save_document_bytes_core().unwrap();
        let reopened = Workbook::open(&saved).unwrap();
        assert!(
            matches!(reopened.sheets[0].cell(0,1),Some(Cell::Formula { cached,.. }) if **cached==Cell::Number(24.0))
        );
        session.undo_edit_core().unwrap();
        assert!(session.workbook.sheets[0].cell(0, 1).is_none());
        session.redo_edit_core().unwrap();
        assert!(
            matches!(session.workbook.sheets[0].cell(0,1),Some(Cell::Formula { cached,.. }) if **cached==Cell::Number(24.0))
        );
    }

    #[test]
    fn automatic_formula_failures_do_not_mutate_cells_history_or_saved_bytes() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_number(0, 0, 7.0);
        sheet.write_formula(0, 1, "A1", 7.0);
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        let before = session.save_document_bytes_core().unwrap();
        let state = session.edit_state_value();
        for formula in [
            "=NOW()",
            "=NOTASUPPORTEDFUNCTION(1)",
            "=A1+1",
            "=B1+1",
            "= ",
            "",
        ] {
            let request = serde_json::json!({"sheetIndex":0,"row":0,"col":0,"value":{"kind":"formula-auto","formula":formula}});
            let error = session
                .set_cell_json_core(&request.to_string())
                .unwrap_err();
            assert_eq!(
                error.code,
                if formula.trim().trim_start_matches('=').trim().is_empty() {
                    "invalid_edit"
                } else {
                    "unsupported_formula"
                },
                "{formula}"
            );
            assert_eq!(session.edit_state_value(), state, "{formula}");
            assert_eq!(
                session.save_document_bytes_core().unwrap(),
                before,
                "{formula}"
            );
        }
    }

    #[test]
    fn automatic_formula_supports_cross_sheet_zero_text_boolean_and_error_results() {
        let mut workbook = Workbook::new();
        workbook.add_sheet("Data");
        workbook.add_sheet("Other Sheet").write_number(0, 0, 9.0);
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        for (formula, expected) in [
            ("='Other Sheet'!A1-9", Cell::Number(0.0)),
            ("=\"hello\"", Cell::Text("hello".to_string())),
            ("=1=1", Cell::Bool(true)),
            ("=1/0", Cell::Error("#DIV/0!".to_string())),
        ] {
            let request = serde_json::json!({"sheetIndex":0,"row":0,"col":0,"value":{"kind":"formula-auto","formula":formula}});
            session.set_cell_json_core(&request.to_string()).unwrap();
            assert!(
                matches!(session.workbook.sheets[0].cell(0,0),Some(Cell::Formula {cached,..}) if **cached==expected),
                "{formula}"
            );
        }
        let previous = session.save_document_bytes_core().unwrap();
        assert!(session.set_cell_json_core(r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"formula-auto","formula":"=1+1","cached":{"kind":"number","value":99}}}"#).is_err());
        assert_eq!(session.save_document_bytes_core().unwrap(), previous);
    }

    #[test]
    fn recalculating_edit_refreshes_operations_sum_and_saves_the_new_cache() {
        let bytes = include_bytes!("../../../viewer/samples/operations-report.xlsx");
        let mut session = RenderSession::new_core(bytes, &[]).unwrap();
        let response = session
            .set_cell_recalculate_json_core(
                r#"{"sheetIndex":0,"row":3,"col":2,"value":{"kind":"number","value":7}}"#,
            )
            .unwrap();
        let response: serde_json::Value = serde_json::from_str(&response).unwrap();
        assert_eq!(
            response["recalculation"],
            serde_json::json!({
                "computedCells":1,"unchangedCells":0,"unsupportedCells":0,"reasons":[],
            })
        );
        assert_eq!(response["editState"]["undoDepth"], 1);
        let reopened = Workbook::open(&session.save_document_bytes_core().unwrap()).unwrap();
        assert!(
            matches!(reopened.sheets[0].cell(9, 2), Some(Cell::Formula { cached, .. }) if **cached == Cell::Number(954_007.0))
        );
        session.undo_edit_core().unwrap();
        assert!(
            matches!(session.workbook.sheets[0].cell(9, 2), Some(Cell::Formula { cached, .. }) if **cached == Cell::Number(1_374_000.0))
        );
        session.redo_edit_core().unwrap();
        assert!(
            matches!(session.workbook.sheets[0].cell(9, 2), Some(Cell::Formula { cached, .. }) if **cached == Cell::Number(954_007.0))
        );
    }

    #[test]
    fn recalculating_edit_uses_one_snapshot_across_sheets_and_skips_unchanged_parts() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_number(0, 0, 7.0);
        sheet.write_formula(0, 1, "A1*2", 14.0);
        workbook
            .add_sheet("Other")
            .write_formula(0, 0, "Data!B1+1", 15.0);
        workbook
            .add_sheet("Unchanged")
            .write_formula(0, 0, "1+1", 2.0);
        let bytes = workbook.to_xlsx();
        let edit = r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":9}}"#;
        let mut legacy = RenderSession::new_core(&bytes, &[]).unwrap();
        let legacy_result: serde_json::Value =
            serde_json::from_str(&legacy.set_cell_json_core(edit).unwrap()).unwrap();
        assert!(legacy_result.get("recalculation").is_none());
        assert!(
            matches!(legacy.workbook.sheets[0].cell(0, 1), Some(Cell::Formula { cached, .. }) if **cached == Cell::Number(14.0))
        );

        let mut session = RenderSession::new_core(&bytes, &[]).unwrap();
        let response: serde_json::Value =
            serde_json::from_str(&session.set_cell_recalculate_json_core(edit).unwrap()).unwrap();
        assert_eq!(
            response["recalculation"],
            serde_json::json!({
                "computedCells":3,"unchangedCells":1,"unsupportedCells":0,"reasons":[],
            })
        );
        assert_eq!(
            response["editState"]["editedParts"],
            serde_json::json!(["xl/worksheets/sheet1.xml", "xl/worksheets/sheet2.xml"])
        );
        assert!(
            matches!(session.workbook.sheets[0].cell(0, 1), Some(Cell::Formula { cached, .. }) if **cached == Cell::Number(18.0))
        );
        assert!(
            matches!(session.workbook.sheets[1].cell(0, 0), Some(Cell::Formula { cached, .. }) if **cached == Cell::Number(19.0))
        );
        session.undo_edit_core().unwrap();
        assert_eq!(session.edit_state_value()["undoDepth"], 0);
        assert!(
            matches!(session.workbook.sheets[1].cell(0, 0), Some(Cell::Formula { cached, .. }) if **cached == Cell::Number(15.0))
        );
        session.redo_edit_core().unwrap();
        assert!(
            matches!(session.workbook.sheets[1].cell(0, 0), Some(Cell::Formula { cached, .. }) if **cached == Cell::Number(19.0))
        );
    }

    #[test]
    fn recalculating_edit_reports_unsupported_formulas_without_rewriting_their_caches() {
        let mut workbook = Workbook::new();
        workbook.add_sheet("Data").write_number(0, 0, 7.0);
        let sheet = workbook.add_sheet("Unsupported");
        sheet.write_formula(0, 0, "NOW()", 42.0);
        sheet.write_formula(0, 1, "A1+1", 43.0);
        sheet.write_formula(0, 2, "NOTSUPPORTED(1)", 99.0);
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        let response: serde_json::Value = serde_json::from_str(
            &session
                .set_cell_recalculate_json_core(
                    r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":8}}"#,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            response["recalculation"],
            serde_json::json!({
                "computedCells":0,"unchangedCells":0,"unsupportedCells":3,"reasons":["unsupported_function","volatile"],
            })
        );
        assert_eq!(
            response["editState"]["editedParts"],
            serde_json::json!(["xl/worksheets/sheet1.xml"])
        );
        for (col, expected) in [(0, 42.0), (1, 43.0), (2, 99.0)] {
            assert!(
                matches!(session.workbook.sheets[1].cell(0, col), Some(Cell::Formula { cached, .. }) if **cached == Cell::Number(expected))
            );
        }
    }

    #[test]
    fn formula_text_budget_failures_preserve_edits_saved_bytes_and_redo() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write(0, 0, "x");
        for row in 1..=21 {
            sheet.write_formula(row, 0, format!("A{row}&A{row}"), 0.0);
        }
        sheet.write_number(0, 1, 7.0);
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        session
            .set_cell_json_core(
                r#"{"sheetIndex":0,"row":0,"col":1,"value":{"kind":"number","value":8}}"#,
            )
            .unwrap();
        session.undo_edit_core().unwrap();
        let before = session.save_document_bytes_core().unwrap();
        let state = session.edit_state_value();
        let error = session.set_cell_json_core(r#"{"sheetIndex":0,"row":0,"col":1,"value":{"kind":"formula-auto","formula":"=A22"}}"#).unwrap_err();
        assert_eq!(error.code, "unsupported_formula");
        assert!(error.message.contains("text_limit_exceeded"));
        assert_eq!(session.edit_state_value(), state);
        assert_eq!(session.save_document_bytes_core().unwrap(), before);

        let error = session
            .set_cell_recalculate_json_core(
                r#"{"sheetIndex":0,"row":0,"col":1,"value":{"kind":"number","value":9}}"#,
            )
            .unwrap_err();
        assert_eq!(error.code, "recalculation_failed");
        assert_eq!(error.location, "recalculation");
        assert!(error.message.contains("text_limit_exceeded"));
        assert_eq!(session.edit_state_value(), state);
        assert_eq!(session.save_document_bytes_core().unwrap(), before);
        assert_eq!(
            session.workbook.sheets[0].cell(0, 1),
            Some(&Cell::Number(7.0))
        );
        session.redo_edit_core().unwrap();
        assert_eq!(
            session.workbook.sheets[0].cell(0, 1),
            Some(&Cell::Number(8.0))
        );
    }

    #[test]
    fn recalculating_edit_preserves_unchanged_date_formatted_formula_parts() {
        let mut workbook = Workbook::new();
        workbook.add_sheet("Data").write_number(0, 0, 1.0);
        workbook.add_sheet("Date").write_formula_with_format(
            0,
            0,
            "45000",
            45_000.0,
            &rxls::Format::new().set_num_format("yyyy-mm-dd"),
        );
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        assert!(
            matches!(session.workbook.sheets[1].cell(0, 0), Some(Cell::Formula { cached, .. }) if **cached == Cell::Date(45_000.0))
        );
        let response: serde_json::Value = serde_json::from_str(
            &session
                .set_cell_recalculate_json_core(
                    r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":2}}"#,
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(response["recalculation"]["unchangedCells"], 1);
        assert_eq!(
            response["editState"]["editedParts"],
            serde_json::json!(["xl/worksheets/sheet1.xml"])
        );
    }

    #[test]
    fn capabilities_are_stable_and_enable_verified_memory_fonts() {
        let capabilities: serde_json::Value =
            serde_json::from_str(&capabilities_json()).expect("capabilities JSON");
        assert_eq!(capabilities["schemaVersion"], 1);
        assert_eq!(capabilities["protocol"], "rxls.render-worker.v3");
        assert_eq!(capabilities["limits"]["maxInputBytes"], MAX_INPUT_BYTES);
        assert_eq!(capabilities["limits"]["maxSheets"], MAX_SHEETS);
        assert_eq!(capabilities["fontUploads"]["supported"], true);
        assert_eq!(capabilities["fontUploads"]["maxBytes"], MAX_FONT_BYTES);
        assert_eq!(capabilities["embeddedImages"]["painted"], true);
        assert_eq!(
            capabilities["editing"]["formats"],
            serde_json::json!(["xlsx", "xlsm"])
        );
        assert_eq!(
            capabilities["editing"]["maxHistoryEntries"],
            MAX_EDIT_HISTORY_ENTRIES
        );
        assert_eq!(
            capabilities["editing"]["maxHistoryBytes"],
            MAX_EDIT_HISTORY_BYTES
        );
    }

    #[test]
    fn history_projection_enforces_one_shared_entry_and_byte_budget() {
        let half_plus_one = MAX_EDIT_HISTORY_BYTES / 2 + 1;
        let after_undo =
            project_history(vec![half_plus_one], vec![half_plus_one], HistorySide::Undo);
        assert_eq!(
            after_undo,
            HistoryProjection {
                undo_drop: 1,
                redo_drop: 0,
                undo_depth: 0,
                redo_depth: 1,
                bytes: half_plus_one,
            }
        );

        let after_redo =
            project_history(vec![half_plus_one], vec![half_plus_one], HistorySide::Redo);
        assert_eq!(after_redo.undo_depth, 1);
        assert_eq!(after_redo.redo_depth, 0);
        assert_eq!(after_redo.undo_drop, 0);
        assert_eq!(after_redo.redo_drop, 1);
        assert!(after_redo.bytes <= MAX_EDIT_HISTORY_BYTES);

        let entry_bound = project_history(vec![1; 10], vec![1; 11], HistorySide::Undo);
        assert_eq!(entry_bound.undo_depth + entry_bound.redo_depth, 20);
        assert_eq!(entry_bound.redo_drop, 1);
        assert!(entry_bound.bytes <= MAX_EDIT_HISTORY_BYTES);
    }

    #[test]
    fn editable_session_reparses_cells_and_round_trips_history() {
        let mut session = RenderSession::new_core(&authored_workbook(), &[]).expect("open session");
        let initial: serde_json::Value =
            serde_json::from_str(&session.edit_state_json()).expect("initial edit state");
        assert_eq!(initial["capability"], "read-write");
        assert_eq!(initial["dirty"], false);

        let mutation: serde_json::Value = serde_json::from_str(
            &session
                .set_cell_json_core(
                    r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"text","value":"updated"}}"#,
                )
                .expect("edit cell"),
        )
        .expect("mutation JSON");
        let edited: serde_json::Value = serde_json::from_str(
            &session
                .read_cell_json_core(0, 0, 0)
                .expect("read edited cell"),
        )
        .expect("edited cell JSON");
        assert_eq!(edited["value"]["kind"], "text");
        assert_eq!(edited["value"]["value"], "updated");
        let state = session.edit_state_value();
        assert_eq!(state["dirty"], true);
        assert_eq!(state["canUndo"], true);
        assert_eq!(state["canRedo"], false);
        assert_eq!(mutation["editState"], state);

        let saved = session
            .save_document_bytes_core()
            .expect("save edited package");
        let reopened = Workbook::open(&saved).expect("reopen edited package");
        assert_eq!(
            reopened.sheets[0].cell(0, 0),
            Some(&Cell::Text("updated".to_string()))
        );

        let undo: serde_json::Value =
            serde_json::from_str(&session.undo_edit_core().expect("undo edit")).expect("undo JSON");
        let undone: serde_json::Value = serde_json::from_str(
            &session
                .read_cell_json_core(0, 0, 0)
                .expect("read undone cell"),
        )
        .expect("undone cell JSON");
        assert_eq!(undone["value"]["value"], "hello");
        assert_eq!(session.edit_state_value()["dirty"], false);
        assert_eq!(session.edit_state_value()["canRedo"], true);
        assert_eq!(
            session.edit_state_value()["editedParts"],
            serde_json::json!([])
        );
        assert_eq!(undo["editState"], session.edit_state_value());

        let redo: serde_json::Value =
            serde_json::from_str(&session.redo_edit_core().expect("redo edit")).expect("redo JSON");
        let redone: serde_json::Value = serde_json::from_str(
            &session
                .read_cell_json_core(0, 0, 0)
                .expect("read redone cell"),
        )
        .expect("redone cell JSON");
        assert_eq!(redone["value"]["value"], "updated");
        assert_eq!(session.edit_state_value()["dirty"], true);
        assert_eq!(
            session.edit_state_value()["editedParts"],
            serde_json::json!(["xl/worksheets/sheet1.xml"])
        );
        assert_eq!(redo["editState"], session.edit_state_value());
    }

    #[test]
    fn blank_cell_edit_preserves_style_across_save_undo_and_redo() {
        let mut session =
            RenderSession::new_core(&styled_authored_workbook(), &[]).expect("open session");
        let original_style = session.workbook.sheets[0]
            .cell_style(0, 0)
            .cloned()
            .expect("authored style");

        session
            .set_cell_json_core(r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"blank"}}"#)
            .expect("clear styled cell value");

        assert_eq!(session.workbook.sheets[0].cell(0, 0), None);
        assert_eq!(
            session.edit_state_value()["editedParts"],
            serde_json::json!(["xl/worksheets/sheet1.xml"])
        );
        let saved = session
            .save_document_bytes_core()
            .expect("save blank styled cell");
        let reopened = Workbook::open(&saved).expect("reopen saved workbook");
        assert_eq!(reopened.sheets[0].cell(0, 0), None);

        let mut restored = RenderSession::new_core(&saved, &[]).expect("open cleared workbook");
        restored
            .set_cell_json_core(
                r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"text","value":"restored"}}"#,
            )
            .expect("restore cell value");
        assert_eq!(
            restored.workbook.sheets[0].cell_style(0, 0),
            Some(&original_style)
        );

        session.undo_edit_core().expect("undo blank edit");
        assert_eq!(
            session.workbook.sheets[0].cell(0, 0),
            Some(&Cell::Text("styled".to_string()))
        );
        assert_eq!(
            session.workbook.sheets[0].cell_style(0, 0),
            Some(&original_style)
        );
        assert_eq!(session.edit_state_value()["dirty"], false);
        assert_eq!(
            session.edit_state_value()["editedParts"],
            serde_json::json!([])
        );

        session.redo_edit_core().expect("redo blank edit");
        assert_eq!(session.workbook.sheets[0].cell(0, 0), None);
        assert_eq!(session.edit_state_value()["dirty"], true);
    }

    #[test]
    fn editable_session_rejects_empty_formula_without_mutating_state() {
        let mut session = RenderSession::new_core(&authored_workbook(), &[]).expect("open session");
        let before_bytes = session
            .save_document_bytes_core()
            .expect("save before rejected formula");
        let before_state = session.edit_state_value();

        let error = session
            .set_cell_json_core(
                r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"formula","formula":"=","cached":{"kind":"number","value":0}}}"#,
            )
            .expect_err("formula without a body must fail");

        assert_eq!(error.code, "invalid_edit");
        assert_eq!(error.location, "edit.value.formula");
        assert_eq!(session.edit_state_value(), before_state);
        assert_eq!(
            session
                .save_document_bytes_core()
                .expect("save after rejected formula"),
            before_bytes
        );
    }

    #[test]
    fn editable_session_history_evicts_the_oldest_snapshot_at_the_shared_cap() {
        let mut session = RenderSession::new_core(&authored_workbook(), &[]).expect("open session");
        for index in 0..=MAX_EDIT_HISTORY_ENTRIES {
            session
                .set_cell_json_core(&format!(
                    r#"{{"sheetIndex":0,"row":0,"col":0,"value":{{"kind":"text","value":"edit-{index}"}}}}"#
                ))
                .expect("apply edit");
        }

        let full = session.edit_state_value();
        assert_eq!(full["undoDepth"], MAX_EDIT_HISTORY_ENTRIES);
        assert_eq!(full["redoDepth"], 0);
        assert!(full["historyBytes"].as_u64().unwrap() <= MAX_EDIT_HISTORY_BYTES as u64);

        for _ in 0..MAX_EDIT_HISTORY_ENTRIES {
            session.undo_edit_core().expect("undo retained edit");
        }
        assert_eq!(
            session.workbook.sheets[0].cell(0, 0),
            Some(&Cell::Text("edit-0".to_string()))
        );
        assert_eq!(session.edit_state_value()["dirty"], true);
        assert_eq!(session.edit_state_value()["undoDepth"], 0);
        assert_eq!(
            session.edit_state_value()["redoDepth"],
            MAX_EDIT_HISTORY_ENTRIES
        );
        assert_eq!(
            session
                .undo_edit_core()
                .expect_err("oldest snapshot was evicted")
                .code,
            "history_empty"
        );

        session.redo_edit_core().expect("redo retained edit");
        session
            .set_cell_json_core(
                r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"text","value":"branched"}}"#,
            )
            .expect("branch from history");
        assert_eq!(session.edit_state_value()["canRedo"], false);
        assert_eq!(session.edit_state_value()["redoDepth"], 0);
    }

    #[test]
    fn editable_session_updates_properties_and_rejects_partial_failures() {
        let mut session = RenderSession::new_core(&authored_workbook(), &[]).expect("open session");
        session
            .set_document_properties_json_core(
                r#"{"title":"Browser report","subject":null,"creator":"rxls","keywords":null,"description":null,"lastModifiedBy":null,"company":"Open source","created":null}"#,
            )
            .expect("edit properties");
        assert_eq!(
            session.workbook.properties.title.as_deref(),
            Some("Browser report")
        );
        assert_eq!(
            session.workbook.properties.company.as_deref(),
            Some("Open source")
        );

        let before = session
            .save_document_bytes_core()
            .expect("save before failure");
        let before_state = session.edit_state_value();
        let source = Arc::clone(&session.workbook);
        let revision = session.viewport_revision;
        let geometry = "vp-12345678-1234-4234-8234-123456789abc-104";
        let provisional = "vp-12345678-1234-4234-8234-123456789abc-105";
        session.stage_viewport_json_core(0, geometry, "{}").unwrap();
        session
            .commit_viewport_core(geometry, &revision.to_string())
            .unwrap();
        session
            .stage_viewport_json_core(0, provisional, "{}")
            .unwrap();
        let error = session
            .set_document_properties_json_core(r#"{"title":"incomplete replacement"}"#)
            .expect_err("missing property fields must fail");
        assert_eq!(error.code, "invalid_edit");
        assert_eq!(
            session.workbook.properties.title.as_deref(),
            Some("Browser report")
        );
        assert_eq!(session.edit_state_value(), before_state);
        assert_eq!(
            session
                .save_document_bytes_core()
                .expect("save after rejected properties"),
            before
        );

        let error = session
            .set_cell_json_core(
                "{\"sheetIndex\":0,\"row\":0,\"col\":0,\"value\":{\"kind\":\"error\",\"value\":\"#BAD\\u0001!\"}}",
            )
            .expect_err("invalid XML error value must fail");
        assert_eq!(error.code, "edit_failed");
        assert_eq!(session.edit_state_value(), before_state);
        assert_eq!(session.viewport_revision, revision);
        assert!(Arc::ptr_eq(&source, &session.workbook));
        assert!(session.published_viewport.is_some());
        assert!(session.provisional_viewport.is_some());
        assert_eq!(
            session
                .save_document_bytes_core()
                .expect("save after failure"),
            before
        );
    }

    #[test]
    fn encodable_c0_cell_text_survives_source_history_and_invalidates_viewport() {
        let mut session = RenderSession::new_core(&authored_workbook(), &[]).unwrap();
        let original = session.save_document_bytes_core().unwrap();
        let geometry = "vp-12345678-1234-4234-8234-123456789abc-106";
        let provisional = "vp-12345678-1234-4234-8234-123456789abc-107";
        session.stage_viewport_json_core(0, geometry, "{}").unwrap();
        session.commit_viewport_core(geometry, "0").unwrap();
        session
            .stage_viewport_json_core(0, provisional, "{}")
            .unwrap();
        let text = "zero\0unit\u{1}text";
        let request = serde_json::json!({"sheetIndex":0,"row":0,"col":0,"value":{"kind":"text","value":text}});
        session.set_cell_json_core(&request.to_string()).unwrap();
        assert_eq!(session.viewport_revision, 1);
        assert!(session.published_viewport.is_none());
        assert!(session.provisional_viewport.is_none());
        let saved = session.save_document_bytes_core().unwrap();
        let reopened = Workbook::open(&saved).unwrap();
        assert_eq!(
            reopened.sheets[0].cell(0, 0),
            Some(&Cell::Text(text.to_owned()))
        );
        assert_eq!(session.edit_state_value()["undoDepth"], 1);
        session.undo_edit_core().unwrap();
        assert_eq!(session.viewport_revision, 2);
        assert_eq!(session.save_document_bytes_core().unwrap(), original);
        assert_eq!(session.edit_state_value()["redoDepth"], 1);
        session.redo_edit_core().unwrap();
        assert_eq!(session.viewport_revision, 3);
        assert_eq!(session.save_document_bytes_core().unwrap(), saved);
    }

    #[test]
    fn editable_session_control_text_and_formula_caches_round_trip() {
        let text = "cell\0control\u{1}";
        for value in [
            serde_json::json!({"kind":"text","value":text}),
            serde_json::json!({"kind":"formula","formula":"=A2","cached":{"kind":"text","value":text}}),
        ] {
            let mut session = RenderSession::new_core(&authored_workbook(), &[]).unwrap();
            let original = session.save_document_bytes_core().unwrap();
            let request = serde_json::json!({"sheetIndex":0,"row":0,"col":0,"value":value});
            session.set_cell_json_core(&request.to_string()).unwrap();
            let saved = session.save_document_bytes_core().unwrap();
            let reopened = Workbook::open(&saved).unwrap();
            let cell = reopened.sheets[0].cell(0, 0).unwrap();
            let cached = match cell {
                Cell::Formula { cached, .. } => cached.as_ref(),
                value => value,
            };
            assert_eq!(cached, &Cell::Text(text.into()));
            assert_eq!(session.edit_state_value()["undoDepth"], 1);
            session.undo_edit_core().unwrap();
            assert_eq!(session.save_document_bytes_core().unwrap(), original);
            session.redo_edit_core().unwrap();
            assert_eq!(session.save_document_bytes_core().unwrap(), saved);
        }
    }

    #[test]
    fn legacy_workbook_reports_a_typed_read_only_edit_reason() {
        let bytes = include_bytes!("../../../tests/fixtures/xls/korean-cp949-biff5.xls");
        let session = RenderSession::new_core(bytes, &[]).expect("open legacy workbook");
        let state = session.edit_state_value();
        assert_eq!(state["capability"], "read-only");
        assert_eq!(state["reason"], "legacy-biff");
        assert_eq!(
            session.save_document_bytes_core().unwrap_err().code,
            "edit_read_only"
        );
    }

    #[test]
    fn options_reject_unknown_fields_and_limit_increases() {
        assert_eq!(
            parse_options(r#"{"hostPath":"/tmp/private"}"#)
                .unwrap_err()
                .code,
            "invalid_options"
        );
        let request = parse_options(r#"{"limits":{"maxCells":250001}}"#).unwrap();
        let error = effective_options(&request, None).unwrap_err();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.resource, Some("maxCells"));
        assert_eq!(error.limit, Some(MAX_CELLS));
        assert_eq!(error.actual, Some(MAX_CELLS + 1));

        let request = parse_options(r#"{"limits":{"maxChartPoints":250001}}"#).unwrap();
        let error = effective_options(&request, None).unwrap_err();
        assert_eq!(error.resource, Some("maxChartPoints"));
    }

    #[test]
    fn options_allow_stricter_resource_policies() {
        let request =
            parse_options(r#"{"limits":{"maxImages":0,"maxImageBytes":0,"maxFontBytes":0}}"#)
                .unwrap();
        let effective = effective_options(&request, None).unwrap();
        assert_eq!(effective.resources.images, 0);
        assert_eq!(effective.resources.image_bytes, 0);

        assert_eq!(effective.resources.font_bytes, 0);

        let request = parse_options(r#"{"limits":{"maxFontBytes":67108865}}"#).unwrap();
        assert_eq!(
            effective_options(&request, None).unwrap_err().resource,
            Some("maxFontBytes")
        );
        assert_eq!(
            check_font_bytes(2, 1).unwrap_err().resource,
            Some("fontBytes")
        );
    }

    #[test]
    fn calculation_observation_tracks_snapshot_state_and_never_claims_reopen_is_clean() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_number(0, 0, 1.0);
        sheet.write_formula(0, 1, "NOW()", 42.0);
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        let unknown = serde_json::json!({"status":"unknown","summary":null});
        assert_eq!(session.edit_state_value()["calculation"], unknown);
        let edit = r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":2}}"#;
        let response: serde_json::Value =
            serde_json::from_str(&session.set_cell_recalculate_json_core(edit).unwrap()).unwrap();
        let observed = serde_json::json!({"status":"observed","summary":response["recalculation"]});
        assert_eq!(response["editState"]["calculation"], observed);
        assert_eq!(observed["summary"]["unsupportedCells"], 1);
        let properties = r#"{"title":"Title","subject":null,"creator":null,"keywords":null,"description":null,"lastModifiedBy":null,"company":null,"created":null}"#;
        let response: serde_json::Value = serde_json::from_str(
            &session
                .set_document_properties_json_core(properties)
                .unwrap(),
        )
        .unwrap();
        assert!(response.get("recalculation").is_none());
        assert_eq!(response["editState"]["calculation"], observed);
        session.undo_edit_core().unwrap();
        assert_eq!(session.edit_state_value()["calculation"], observed);
        session.redo_edit_core().unwrap();
        assert_eq!(session.edit_state_value()["calculation"], observed);
        session.set_cell_json_core(edit).unwrap();
        let stale = session.edit_state_value()["calculation"].clone();
        assert_eq!(stale["status"], "stale");
        assert_eq!(stale["summary"], observed["summary"]);
        let saved = session.save_document_bytes_core().unwrap();
        let before = session.edit_state_value();
        assert!(session.set_cell_recalculate_json_core(r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"formula-auto","formula":"=NOTSUPPORTED(1)"}}"#).is_err());
        assert_eq!(session.edit_state_value(), before);
        assert_eq!(session.save_document_bytes_core().unwrap(), saved);
        session.undo_edit_core().unwrap();
        assert_eq!(session.edit_state_value()["calculation"], observed);
        session.redo_edit_core().unwrap();
        assert_eq!(session.edit_state_value()["calculation"], stale);
        let reopened = RenderSession::new_core(&saved, &[]).unwrap();
        assert_eq!(reopened.edit_state_value()["calculation"], unknown);
        let other = RenderSession::new_core(&authored_workbook(), &[]).unwrap();
        assert_eq!(other.edit_state_value()["calculation"], unknown);
    }

    #[test]
    fn recalculation_failure_preserves_stale_observation_and_saved_package() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write(0, 0, "");
        for row in 1..=21 {
            sheet.write_formula(row, 0, format!("A{row}&A{row}"), 0.0);
        }
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        session
            .set_cell_recalculate_json_core(
                r#"{"sheetIndex":0,"row":0,"col":1,"value":{"kind":"number","value":1}}"#,
            )
            .unwrap();
        assert_eq!(
            session.edit_state_value()["calculation"]["status"],
            "observed"
        );
        session
            .set_cell_json_core(
                r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"text","value":"x"}}"#,
            )
            .unwrap();
        let before = session.edit_state_value();
        assert_eq!(before["calculation"]["status"], "stale");
        let bytes = session.save_document_bytes_core().unwrap();
        let error = session
            .set_cell_recalculate_json_core(
                r#"{"sheetIndex":0,"row":0,"col":1,"value":{"kind":"number","value":2}}"#,
            )
            .unwrap_err();
        assert_eq!(error.code, "recalculation_failed");
        assert_eq!(session.edit_state_value(), before);
        assert_eq!(session.save_document_bytes_core().unwrap(), bytes);
    }

    #[test]
    fn response_budget_failure_does_not_commit_calculation_or_history() {
        let mut workbook = Workbook::new();
        workbook
            .add_sheet("Data")
            .write_formula(0, 1, "NOW()", 42.0);
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        session
            .set_cell_recalculate_json_core(
                r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":1}}"#,
            )
            .unwrap();
        let state = session.edit_state_value();
        let bytes = session.save_document_bytes_core().unwrap();
        // The inspection itself fits exactly; the surrounding mutation envelope
        // must still fail before the candidate, observation, or history is committed.
        let inspection_bytes = session
            .inspection_json_core(&RequestOptions::default())
            .unwrap()
            .len();
        let mut properties = DocProperties::new();
        properties.title = Some("x".repeat(MAX_OUTPUT_BYTES as usize - inspection_bytes + 2));
        let error = session
            .apply_edit(move |candidate| candidate.set_document_properties(properties))
            .unwrap_err();
        assert_eq!(error.resource, Some("outputBytes"));
        assert!(error.actual.unwrap() > MAX_OUTPUT_BYTES);
        assert_eq!(session.edit_state_value(), state);
        assert_eq!(session.save_document_bytes_core().unwrap(), bytes);
    }

    #[test]
    fn calculation_metadata_is_included_when_projecting_the_history_byte_limit() {
        let session = RenderSession::new_core(&authored_workbook(), &[]).unwrap();
        let mut snapshot = session.snapshot().unwrap();
        snapshot.bytes.resize(MAX_EDIT_HISTORY_BYTES, 0);
        let projection =
            project_history(vec![snapshot.budget_bytes()], Vec::new(), HistorySide::Undo);
        assert_eq!(projection.undo_depth, 0);
        assert_eq!(projection.undo_drop, 1);
        assert_eq!(projection.bytes, 0);
    }

    #[test]
    fn calculation_history_eviction_and_branching_restore_matching_observations() {
        let mut workbook = Workbook::new();
        workbook
            .add_sheet("Data")
            .write_formula(0, 1, "NOW()", 42.0);
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        let edit = r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":2}}"#;
        session.set_cell_recalculate_json_core(edit).unwrap();
        let observed = session.edit_state_value()["calculation"].clone();
        for _ in 0..MAX_EDIT_HISTORY_ENTRIES {
            session.set_cell_json_core(edit).unwrap();
        }
        for _ in 0..MAX_EDIT_HISTORY_ENTRIES - 1 {
            session.undo_edit_core().unwrap();
            assert_eq!(session.edit_state_value()["calculation"]["status"], "stale");
        }
        session.undo_edit_core().unwrap();
        assert_eq!(session.edit_state_value()["calculation"], observed);
        assert!(session.undo_edit_core().is_err());
        session.set_cell_recalculate_json_core(edit).unwrap();
        assert_eq!(session.edit_state_value()["redoDepth"], 0);
        assert_eq!(
            session.edit_state_value()["calculation"]["status"],
            "observed"
        );
        // The history reservation also covers the added fixed state and reason allocation.
        let package_bytes: usize = session
            .undo
            .iter()
            .map(|snapshot| snapshot.bytes.len())
            .sum();
        assert!(history_bytes(&session.undo) > package_bytes);
        assert!(history_bytes(&session.undo) <= MAX_EDIT_HISTORY_BYTES);
    }

    #[test]
    fn typed_mutation_assembly_preserves_canonical_json_and_utf8_limits() {
        let mut workbook = Workbook::new();
        workbook.add_sheet("한글 \"Sheet\"").write_number(0, 0, 1.0);
        workbook.properties.title = Some("문서\n\"title\"".into());
        let mut session = RenderSession::new_core(&workbook.to_xlsx(), &[]).unwrap();
        let mutation = session
            .set_cell_recalculate_json_core(
                r#"{"sheetIndex":0,"row":0,"col":0,"value":{"kind":"number","value":2}}"#,
            )
            .unwrap();
        let inspection = session
            .inspection_json_core(&RequestOptions::default())
            .unwrap();
        let legacy: serde_json::Value = serde_json::from_str(&inspection).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&mutation).unwrap();
        let expected = serde_json::json!({
            "workbook": legacy,
            "editState": session.edit_state_value(),
            "recalculation": parsed["recalculation"],
        })
        .to_string();
        assert_eq!(mutation, expected);
        let (typed, _) = session
            .inspection_for(&session.workbook, &RequestOptions::default())
            .unwrap();
        assert_eq!(serialized_json_bytes(&typed).unwrap(), inspection.len());
        assert!(inspection.len() > inspection.chars().count());
        let options = parse_options(&format!(
            r#"{{"limits":{{"maxOutputBytes":{}}}}}"#,
            inspection.len()
        ))
        .unwrap();
        assert_eq!(session.inspection_json_core(&options).unwrap(), inspection);
        let options = parse_options(&format!(
            r#"{{"limits":{{"maxOutputBytes":{}}}}}"#,
            inspection.len() - 1
        ))
        .unwrap();
        let error = session.inspection_json_core(&options).unwrap_err();
        assert_eq!(error.resource, Some("outputBytes"));
        assert_eq!(error.actual, Some(inspection.len() as u64));
    }

    #[test]
    fn inspection_obeys_the_requested_output_ceiling() {
        let session = RenderSession::new_core(&authored_workbook(), &[]).unwrap();
        let options = parse_options(r#"{"limits":{"maxOutputBytes":1}}"#).unwrap();
        let error = session.inspection_json_core(&options).unwrap_err();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.resource, Some("outputBytes"));
    }

    #[test]
    fn font_bundle_envelope_rejects_bad_magic_and_truncation() {
        assert_eq!(
            load_font_bundle(b"not-a-font-bundle").unwrap_err().code,
            "invalid_font_bundle"
        );
        let mut truncated = FONT_BUNDLE_MAGIC.to_vec();
        truncated.extend_from_slice(&8_u32.to_le_bytes());
        assert_eq!(
            load_font_bundle(&truncated).unwrap_err().code,
            "invalid_font_bundle"
        );
    }

    #[test]
    fn native_core_inspects_and_renders_sheet_and_tile() {
        let bytes = authored_workbook();
        let inspection: serde_json::Value = serde_json::from_str(
            &inspect_workbook_core(&bytes, &RequestOptions::default()).unwrap(),
        )
        .unwrap();
        assert_eq!(inspection["sheetCount"], 1);
        assert_eq!(inspection["sheets"][0]["name"], "한글 Sheet");

        let sheet = render_sheet_svg_core(&bytes, 0, "{}").unwrap();
        assert!(sheet.contains("<svg"));
        assert!(sheet.contains("hello"));
        let tile = render_tile_svg_core(
            &bytes,
            0,
            RangeRequest {
                first_row: 0,
                first_col: 0,
                last_row: 0,
                last_col: 0,
            },
            "{}",
        )
        .unwrap();
        assert_eq!(sheet, tile);
    }

    #[test]
    fn native_core_builds_page_manifest_and_one_page_svg() {
        let bytes = authored_workbook();
        let manifest: serde_json::Value =
            serde_json::from_str(&print_manifest_json_core(&bytes, 0, "{}").unwrap()).unwrap();
        assert_eq!(manifest["schema_version"], 2);
        assert_eq!(manifest["pages"].as_array().unwrap().len(), 1);
        let svg = render_print_page_svg_core(&bytes, 0, 0, "{}").unwrap();
        assert!(svg.contains("<svg"));
        assert_eq!(
            render_print_page_svg_core(&bytes, 0, 1, "{}")
                .unwrap_err()
                .code,
            "page_index_out_of_range"
        );
    }

    #[test]
    fn errors_are_path_neutral() {
        let error =
            render_sheet_svg_core(b"not a workbook", 0, r#"{"gridlines":true}"#).unwrap_err();
        assert_eq!(error.code, "parse_failed");
        assert!(!error.message.contains('/'));
        assert!(!error.message.contains('\\'));
        assert!(!error.message.contains("Users"));
    }

    #[test]
    fn browser_caps_are_stricly_below_or_equal_to_native_defaults() {
        let native = RenderLimits::default();
        assert!(MAX_ROWS <= native.max_rows);
        assert!(MAX_COLUMNS <= native.max_columns);
        assert!(MAX_CELLS <= native.max_cells);
        assert!(MAX_CONDITIONAL_RULES <= native.max_conditional_rules);
        assert!(MAX_CONDITIONAL_EVALUATIONS <= native.max_conditional_evaluations);
        assert!(MAX_DRAWING_OBJECTS <= native.max_drawing_objects);
        assert!(MAX_MEDIA_BYTES <= native.max_media_bytes);
        assert!(MAX_IMAGE_DIMENSION <= native.max_image_dimension);
        assert!(MAX_IMAGE_PIXELS <= native.max_image_pixels);
        assert!(MAX_DECODED_MEDIA_BYTES <= native.max_decoded_media_bytes);
        assert!(MAX_CHART_SERIES <= native.max_chart_series);
        assert!(MAX_CHART_POINTS <= native.max_chart_points);
        assert!(MAX_TEXT_BYTES <= native.max_text_bytes);
        assert!(MAX_SCENE_NODES <= native.max_scene_nodes);
        assert!(MAX_OUTPUT_BYTES <= native.max_output_bytes);
        assert!(MAX_DIMENSION_RAW <= native.max_dimension_raw);
        assert_eq!(rxls_render::Fixed::from_pixels(1).raw(), 1_024);
    }

    /// [`check_input`] is the Rust-side ceiling on raw workbook bytes: the
    /// last line of defense for any caller that reaches the compiled wasm
    /// module without going through the JavaScript worker's duplicate
    /// preflight check (for example a native host embedding this crate, or
    /// a hand-rolled caller of the stateless `render_sheet_svg_wasm`-style
    /// exports). It must fail closed on its own, not merely as a side effect
    /// of the JS-layer check.
    #[test]
    fn input_byte_ceiling_fails_closed_at_the_rust_boundary_independent_of_the_js_layer() {
        let oversized = vec![0_u8; MAX_INPUT_BYTES + 1];
        let error = check_input(&oversized).unwrap_err();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.resource, Some("inputBytes"));
        assert_eq!(error.limit, Some(MAX_INPUT_BYTES as u64));
        assert_eq!(error.actual, Some((MAX_INPUT_BYTES + 1) as u64));

        let saved_error = check_saved_workbook(&oversized).unwrap_err();
        assert_eq!(saved_error.code, "limit_exceeded");
        assert_eq!(saved_error.resource, Some("savedWorkbookBytes"));
        assert_eq!(saved_error.limit, Some(MAX_INPUT_BYTES as u64));
        assert_eq!(saved_error.actual, Some((MAX_INPUT_BYTES + 1) as u64));

        // The boundary itself must stay usable: exactly at the ceiling is fine.
        assert!(check_input(&vec![0_u8; MAX_INPUT_BYTES]).is_ok());
        assert!(check_saved_workbook(&vec![0_u8; MAX_INPUT_BYTES]).is_ok());
    }

    /// Request-time validation (`options_reject_unknown_fields_and_limit_increases`
    /// above) only proves that an over-hard-max override is rejected before any
    /// workbook content is inspected. It does not prove that real, in-range
    /// content which exceeds an accepted stricter limit is caught while
    /// rendering. This test exercises that second, previously untested path:
    /// a legally requested `maxRows` override that the workbook's actual used
    /// range violates must still fail closed with the renderer's own typed
    /// `LimitExceeded` error, mapped through [`map_render_error`].
    #[test]
    fn render_time_limit_breach_on_real_content_maps_to_a_typed_facade_error() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Sheet1");
        for row in 0..11 {
            sheet.write(row, 0, format!("row {row}"));
        }
        let bytes = workbook.to_xlsx();

        // maxRows: 1 is a legal, stricter-than-default request (it is not
        // rejected by `effective_options`), but the workbook actually uses
        // eleven rows, so the renderer itself must reject it while building
        // the scene rather than silently clipping the extra rows.
        let error = render_sheet_svg_core(&bytes, 0, r#"{"limits":{"maxRows":1}}"#).unwrap_err();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.resource, Some("rows"));
        assert_eq!(error.limit, Some(1));
        assert!(error.actual.unwrap() > 1, "actual was {:?}", error.actual);
    }

    /// Print pages must be independently constructible from one open,
    /// reused [`RenderSession`] in any order, with no hidden dependency on
    /// having built earlier pages first. This is the facade-level half of
    /// virtualized output: the underlying `render` crate already proves the
    /// memory distinction (see `render/tests/printing.rs`,
    /// `prepared_page_map_builds_exactly_the_requested_original_page`), and
    /// this test proves the wasm facade exposes that same random-access
    /// contract rather than accidentally reintroducing an ordering
    /// requirement or a per-page cache.
    #[test]
    fn print_pages_are_built_out_of_order_from_one_reused_session() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Print");
        for row in 0..120 {
            sheet.write(row, 0, format!("row {row}"));
        }
        let bytes = workbook.to_xlsx();

        let session = RenderSession::new_core(&bytes, &[]).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_str(&session.print_manifest_json_core(0, "{}").unwrap()).unwrap();
        let page_count = manifest["pages"].as_array().unwrap().len();
        assert!(
            page_count >= 2,
            "fixture must paginate into at least two pages, got {page_count}"
        );

        // Request the last page before the first page on the same session.
        // A cache or ordering bug would surface here as a wrong page, a
        // panic, or a dependency on having rendered page 0 first.
        let last = session
            .render_print_page_svg_core(0, page_count - 1, "{}")
            .unwrap();
        let first = session.render_print_page_svg_core(0, 0, "{}").unwrap();
        assert!(last.contains("<svg"));
        assert!(first.contains("<svg"));
        assert_ne!(
            first, last,
            "distinct pages of a multi-page sheet must render distinct content"
        );

        // The same page requested twice, out of order, is still deterministic.
        let last_again = session
            .render_print_page_svg_core(0, page_count - 1, "{}")
            .unwrap();
        assert_eq!(last, last_again);
    }
}
