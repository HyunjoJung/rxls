export declare const PROTOCOL: "rxls.render-worker.v3";
export declare const MAX_INPUT_BYTES: 33554432;
export declare const MAX_FONT_BYTES: 67108864;
export declare const MAX_FONT_MANIFEST_BYTES: 4194304;
export declare const MAX_FONT_FILES: 512;
export declare const MAX_FONT_FILE_BYTES: 33554432;
export declare const MAX_OPEN_DOCUMENTS: 4;
export declare const MAX_OPEN_RESOURCE_BYTES: 134217728;
export declare const MAX_OPTIONS_BYTES: 65536;
export declare const MAX_EDIT_REQUEST_BYTES: 131072;
export declare const MAX_RANGE_EDIT_REQUEST_BYTES: 1048576;
export declare const MAX_RANGE_EDIT_CELLS: 10000;
export declare const MAX_EDIT_HISTORY_ENTRIES: 20;
export declare const MAX_EDIT_HISTORY_BYTES: 33554432;
export declare const MAX_PENDING_REQUESTS: 32;
export declare const MAX_PENDING_RESOURCE_BYTES: 134217728;
export declare const MAX_OUTPUT_BYTES: 16777216;
export declare const MAX_INTERACTION_CELLS: 250000;
export declare const MAX_INTERACTION_DIMENSION_RAW: 2048000000;
export declare const MAX_PNG_BYTES: 16777216;
export declare const MAX_SHEETS: 255;
export declare const MAX_PAGES: 512;
export declare const MAX_MANUAL_PAGE_BREAKS: 1026;
export declare const MIN_DPI: 36;
export declare const MAX_DPI: 300;

export type RenderBinary = ArrayBuffer | ArrayBufferView;
export type RenderJsonPrimitive = boolean | number | string | null;
export type RenderJsonValue =
  | RenderJsonPrimitive
  | readonly RenderJsonValue[]
  | { readonly [key: string]: RenderJsonValue };

export interface RenderRange {
  readonly firstRow: number;
  readonly firstCol: number;
  readonly lastRow: number;
  readonly lastCol: number;
}

export interface RenderLimits {
  readonly maxRows?: number;
  readonly maxColumns?: number;
  readonly maxCells?: number;
  readonly maxConditionalRules?: number;
  readonly maxConditionalEvaluations?: number;
  readonly maxDrawingObjects?: number;
  readonly maxMediaBytes?: number;
  readonly maxImageDimension?: number;
  readonly maxImagePixels?: number;
  readonly maxDecodedMediaBytes?: number;
  readonly maxChartSeries?: number;
  readonly maxChartPoints?: number;
  readonly maxTextBytes?: number;
  readonly maxGlyphs?: number;
  readonly maxTextRuns?: number;
  readonly maxTextLines?: number;
  readonly maxPathCommands?: number;
  readonly maxSceneNodes?: number;
  readonly maxDimensionRaw?: number;
  readonly maxOutputBytes?: number;
  readonly maxLogicalPages?: number;
  readonly maxPages?: number;
  readonly maxTotalSceneNodes?: number;
  readonly maxBackendCommands?: number;
  readonly maxRasterDimension?: number;
  readonly maxRasterPixels?: number;
  readonly maxPngBytes?: number;
  readonly maxImageBytes?: number;
  readonly maxImages?: number;
  readonly maxFontBytes?: number;
}

export interface RenderOptions {
  readonly range?: RenderRange;
  readonly gridlines?: boolean;
  readonly includeHidden?: boolean;
  readonly omitSparsePages?: boolean;
  readonly singlePageSheets?: boolean;
  readonly limits?: RenderLimits;
}

export interface FontPackMember {
  readonly name: string;
  readonly bytes: RenderBinary;
}

export interface FontPack {
  readonly manifest: RenderBinary;
  readonly members: readonly FontPackMember[];
}

export interface ValidatedFontPackMember {
  readonly nameBytes: Uint8Array;
  readonly bytes: Uint8Array;
}

export interface ValidatedFontPack {
  readonly manifest: Uint8Array;
  readonly members: readonly ValidatedFontPackMember[];
}

export interface RenderProtocolErrorDetails {
  readonly resource?: string | null;
  readonly limit?: number | null;
  readonly actual?: number | null;
}

export interface RenderErrorPayload {
  readonly code: string;
  readonly message: string;
  readonly location: string;
  readonly resource: string | null;
  readonly limit: number | null;
  readonly actual: number | null;
}

export declare class RenderProtocolError extends Error {
  readonly name: "RenderProtocolError";
  readonly code: string;
  readonly location: string;
  readonly resource: string | null;
  readonly limit: number | null;
  readonly actual: number | null;
  constructor(
    code: string,
    message: string,
    location?: string,
    details?: RenderProtocolErrorDetails,
  );
}

export interface RenderCapabilityLimits {
  readonly maxInputBytes: number;
  readonly maxImageBytes: number;
  readonly maxImages: number;
  readonly maxFontBytes: number;
  readonly maxRows: number;
  readonly maxColumns: number;
  readonly maxCells: number;
  readonly maxConditionalRules: number;
  readonly maxConditionalEvaluations: number;
  readonly maxDrawingObjects: number;
  readonly maxMediaBytes: number;
  readonly maxImageDimension: number;
  readonly maxImagePixels: number;
  readonly maxDecodedMediaBytes: number;
  readonly maxChartSeries: number;
  readonly maxChartPoints: number;
  readonly maxTextBytes: number;
  readonly maxGlyphs: number;
  readonly maxTextRuns: number;
  readonly maxTextLines: number;
  readonly maxPathCommands: number;
  readonly maxSceneNodes: number;
  readonly maxDimensionRaw: number;
  readonly maxOutputBytes: number;
  readonly maxSheets: number;
  readonly maxLogicalPages: number;
  readonly maxPages: number;
  readonly maxTotalSceneNodes: number;
  readonly maxBackendCommands: number;
  readonly maxRasterDimension: number;
  readonly maxRasterPixels: number;
  readonly maxPngBytes: number;
  readonly minDpi: number;
  readonly maxDpi: number;
}

export interface RenderCapabilities {
  readonly schemaVersion: 1;
  readonly protocol: typeof PROTOCOL;
  readonly outputs: readonly ["sheet-svg", "tile-svg", "page-svg", "page-png"];
  readonly limits: RenderCapabilityLimits;
  readonly fontUploads: {
    readonly supported: true;
    readonly verified: true;
    readonly maxBytes: number;
    readonly bundleSchema: "rxls.font-bundle.v1";
  };
  readonly embeddedImages: {
    readonly bounded: true;
    readonly painted: true;
  };
  readonly editing: {
    readonly supported: true;
    readonly formats: readonly ["xlsx", "xlsm"];
    readonly preservation: "untouched-package-parts";
    readonly operations: readonly [
      "read-cell",
      "set-cell",
      "set-document-properties",
      "undo-edit",
      "redo-edit",
      "save-document",
    ];
    readonly maxHistoryEntries: number;
    readonly maxHistoryBytes: number;
  };
}

export interface DocumentPropertiesInspection {
  readonly title: string | null;
  readonly subject: string | null;
  readonly creator: string | null;
  readonly keywords: string | null;
  readonly description: string | null;
  readonly lastModifiedBy: string | null;
  readonly company: string | null;
  readonly created: string | null;
}

export interface WorkbookSheetInspection {
  readonly index: number;
  readonly name: string;
  readonly embeddedImages: number;
}

export interface WorkbookInspection {
  readonly schemaVersion: 1;
  readonly sheetCount: number;
  readonly sheets: readonly WorkbookSheetInspection[];
  readonly embeddedImages: number;
  readonly embeddedImageBytes: number;
  readonly fontPackSha256: string | null;
  readonly fontFaces: number;
  readonly properties: DocumentPropertiesInspection;
}

export type EditableCachedCell =
  | { readonly kind: "text"; readonly value: string }
  | { readonly kind: "number"; readonly value: number }
  | { readonly kind: "date"; readonly value: number }
  | { readonly kind: "boolean"; readonly value: boolean }
  | { readonly kind: "error"; readonly value: string };

export type EditableCell =
  | { readonly kind: "blank" }
  | EditableCachedCell
  | { readonly kind: "formula-auto"; readonly formula: string }
  | {
      readonly kind: "formula";
      readonly formula: string;
      readonly cached: EditableCachedCell;
    };

export type InspectedCell =
  | { readonly kind: "blank" }
  | EditableCachedCell
  | {
      readonly kind: "formula";
      readonly formula: string;
      readonly cached: InspectedCell;
    };

/** Session-local evaluator observation; not persisted into the saved workbook. */
export type CalculationObservation =
  | { readonly status: "unknown"; readonly summary: null }
  | { readonly status: "observed" | "stale"; readonly summary: RecalculationSummary };

export interface EditState {
  readonly schemaVersion: 2;
  readonly calculation: CalculationObservation;
  readonly capability: "read-write" | "read-only";
  readonly reason:
    | "legacy-biff"
    | "binary-package"
    | "open-document"
    | "package-metadata-loss"
    | null;
  readonly dirty: boolean;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  readonly undoDepth: number;
  readonly redoDepth: number;
  readonly historyBytes: number;
  readonly editedParts: readonly string[];
}

export interface RenderReportRange {
  readonly first_row: number;
  readonly first_col: number;
  readonly last_row: number;
  readonly last_col: number;
}

export interface RenderedFontFace {
  readonly source_pack_sha256: string;
  readonly face_sha256: string;
  readonly family: string;
  readonly weight: number;
  readonly italic: boolean;
  readonly substituted: boolean;
}

export interface RenderWarning {
  readonly code: string;
  readonly occurrences: number;
  readonly first_cell: { readonly row: number; readonly col: number } | null;
}

export interface RenderReport {
  readonly schema_version: 2;
  readonly sheet_index: number;
  readonly sheet_name: string;
  readonly range: RenderReportRange;
  readonly rows_considered: number;
  readonly columns_considered: number;
  readonly cells_considered: number;
  readonly visible_rows: number;
  readonly visible_columns: number;
  readonly rendered_regions: number;
  readonly hidden_rows_skipped: number;
  readonly hidden_columns_skipped: number;
  readonly merged_regions: number;
  readonly text_bytes: number;
  readonly glyphs: number;
  readonly scene_nodes: number;
  readonly svg_bytes: number;
  readonly font_pack_sha256: string | null;
  readonly font_faces: readonly RenderedFontFace[];
  readonly warnings: readonly RenderWarning[];
}

export interface PrintPageMapEntry {
  readonly output_index: number;
  readonly displayed_page_number: number;
  readonly area_index: number;
  readonly horizontal_index: number;
  readonly vertical_index: number;
  readonly manual_col_break_before: boolean;
  readonly manual_row_break_before: boolean;
  readonly body_range: RenderReportRange;
  readonly repeat_rows: readonly [number, number] | null;
  readonly repeat_cols: readonly [number, number] | null;
  readonly scale_permille: number;
}

export interface PrintManifest {
  readonly schema_version: 2;
  readonly sheet_index: number;
  readonly sheet_name: string;
  readonly source_report: RenderReport;
  readonly source_reports: readonly RenderReport[];
  readonly paper: {
    readonly code: number;
    readonly width_raw: number;
    readonly height_raw: number;
  };
  readonly content_rect: {
    readonly x_raw: number;
    readonly y_raw: number;
    readonly width_raw: number;
    readonly height_raw: number;
  };
  readonly layout_override?: "single_page_sheets";
  readonly page_order?: "down_then_over" | "over_then_down" | "unknown";
  readonly manual_row_breaks: readonly number[];
  readonly manual_col_breaks: readonly number[];
  readonly scale_permille: number;
  readonly logical_pages: number;
  readonly sparse_pages_omitted: number;
  readonly pages: readonly PrintPageMapEntry[];
  readonly warnings: readonly { readonly code: string; readonly occurrences: number }[];
}

export interface OpenDocumentResult {
  readonly documentId: string;
  readonly workbook: WorkbookInspection;
  readonly editState: EditState;
}

export interface CloseDocumentResult {
  readonly documentId: string;
  readonly closed: boolean;
}

export interface PreparePagesResult {
  readonly documentId: string;
  readonly sheetIndex: number;
  readonly manifest: PrintManifest;
}

export interface RenderSheetResult {
  readonly documentId: string;
  readonly sheetIndex: number;
  readonly mimeType: "image/svg+xml";
  readonly svg: string;
}

/** Original zero-based cell anchor and its rectangle in CSS pixels. */
export type RenderCellGeometry = readonly [
  row: number, col: number, x: number, y: number, width: number, height: number,
];

/** Text-free geometry resolved in the same layout pass as the SVG. */
export interface RenderSheetInteraction {
  readonly schemaVersion: 1;
  readonly width: number;
  readonly height: number;
  readonly cells: readonly RenderCellGeometry[];
}

export interface RenderSheetInteractiveResult extends RenderSheetResult {
  readonly interaction: RenderSheetInteraction;
}

export interface RenderInteractionLimits {
  readonly maxCells: number;
  readonly maxDimensionRaw: number;
  readonly maxOutputBytes: number;
}

export interface RenderTileResult extends RenderSheetResult {
  readonly range: RenderRange;
}

export interface RenderPageResult extends RenderSheetResult {
  readonly pageIndex: number;
}

export interface RenderPagePngResult {
  readonly documentId: string;
  readonly sheetIndex: number;
  readonly pageIndex: number;
  readonly dpi: number;
  readonly mimeType: "image/png";
  readonly bytes: Uint8Array;
}

export interface EditStatusResult {
  readonly documentId: string;
  readonly editState: EditState;
}

export interface ReadCellResult {
  readonly documentId: string;
  readonly schemaVersion: 1;
  readonly sheetIndex: number;
  readonly row: number;
  readonly col: number;
  readonly value: InspectedCell;
  readonly formatted: string | null;
}

export interface EditMutationResult {
  readonly documentId: string;
  readonly workbook: WorkbookInspection;
  readonly editState: EditState;
}

export interface RecalculationSummary {
  /** All successfully computed formulas, including unchanged caches. */
  readonly computedCells: number;
  readonly unchangedCells: number;
  readonly unsupportedCells: number;
  /** Sorted, unique semantic fallback codes; never formulas or cell text. */
  readonly reasons: readonly string[];
}

export interface RecalculatedEditResult extends EditMutationResult {
  readonly recalculation: RecalculationSummary;
}

export interface SaveDocumentResult {
  readonly documentId: string;
  readonly mimeType: "application/octet-stream";
  readonly bytes: Uint8Array;
}

export type RenderOperation =
  | "viewport-capabilities"
  | "prepare-viewport"
  | "render-viewport-tile"
  | "release-viewport"
  | "capabilities"
  | "open"
  | "close"
  | "prepare-pages"
  | "render-sheet"
  | "render-sheet-interactive"
  | "render-tile"
  | "render-page"
  | "render-page-png"
  | "edit-status"
  | "read-cell"
  | "set-cell"
  | "set-cell-recalculate"
  | "set-range-recalculate"
  | "set-document-properties"
  | "undo-edit"
  | "redo-edit"
  | "save-document";

export interface RenderOperationPayloads {
  readonly "viewport-capabilities": Readonly<Record<string, never>>;
  readonly "prepare-viewport": { readonly documentId: string; readonly sheetIndex: number; readonly options?: ViewportOptions };
  readonly "render-viewport-tile": ViewportTileIdentity;
  readonly "release-viewport": ViewportIdentity;
  readonly capabilities: Readonly<Record<string, never>>;
  readonly open: {
    readonly documentId: string;
    readonly bytes: RenderBinary;
    readonly fontPack?: FontPack;
  };
  readonly close: { readonly documentId: string };
  readonly "edit-status": { readonly documentId: string };
  readonly "read-cell": {
    readonly documentId: string;
    readonly sheetIndex: number;
    readonly row: number;
    readonly col: number;
  };
  readonly "set-cell": {
    readonly documentId: string;
    readonly sheetIndex: number;
    readonly row: number;
    readonly col: number;
    readonly value: EditableCell;
  };
  readonly "set-cell-recalculate": RenderOperationPayloads["set-cell"];
  readonly "set-range-recalculate": {
    readonly documentId: string;
    readonly sheetIndex: number;
    readonly startRow: number;
    readonly startCol: number;
    readonly values: readonly (readonly EditableCell[])[];
  };
  readonly "set-document-properties": {
    readonly documentId: string;
    readonly properties: DocumentPropertiesInspection;
  };
  readonly "undo-edit": { readonly documentId: string };
  readonly "redo-edit": { readonly documentId: string };
  readonly "save-document": { readonly documentId: string };
  readonly "prepare-pages": {
    readonly documentId: string;
    readonly sheetIndex: number;
    readonly options?: RenderOptions;
  };
  readonly "render-sheet": {
    readonly documentId: string;
    readonly sheetIndex: number;
    readonly options?: RenderOptions;
  };
  readonly "render-sheet-interactive": {
    readonly documentId: string;
    readonly sheetIndex: number;
    readonly options?: RenderOptions;
  };
  readonly "render-tile": {
    readonly documentId: string;
    readonly sheetIndex: number;
    readonly range: RenderRange;
    readonly options?: RenderOptions;
  };
  readonly "render-page": {
    readonly documentId: string;
    readonly sheetIndex: number;
    readonly pageIndex: number;
    readonly options?: RenderOptions;
  };
  readonly "render-page-png": {
    readonly documentId: string;
    readonly sheetIndex: number;
    readonly pageIndex: number;
    readonly dpi?: number;
    readonly options?: RenderOptions;
  };
}

export interface RenderOperationResults {
  readonly "viewport-capabilities": ViewportCapabilities;
  readonly "prepare-viewport": ViewportPrepareResult;
  readonly "render-viewport-tile": ViewportTileResult;
  readonly "release-viewport": ViewportReleaseResult;
  readonly capabilities: RenderCapabilities;
  readonly open: OpenDocumentResult;
  readonly close: CloseDocumentResult;
  readonly "edit-status": EditStatusResult;
  readonly "read-cell": ReadCellResult;
  readonly "set-cell": EditMutationResult;
  readonly "set-cell-recalculate": RecalculatedEditResult;
  readonly "set-range-recalculate": RecalculatedEditResult;
  readonly "set-document-properties": EditMutationResult;
  readonly "undo-edit": EditMutationResult;
  readonly "redo-edit": EditMutationResult;
  readonly "save-document": SaveDocumentResult;
  readonly "prepare-pages": PreparePagesResult;
  readonly "render-sheet": RenderSheetResult;
  readonly "render-sheet-interactive": RenderSheetInteractiveResult;
  readonly "render-tile": RenderTileResult;
  readonly "render-page": RenderPageResult;
  readonly "render-page-png": RenderPagePngResult;
}

export type RenderWorkerRequestMessage<
  Operation extends RenderOperation = RenderOperation,
> = Operation extends RenderOperation
  ? {
      readonly protocol: typeof PROTOCOL;
      readonly type: "request";
      readonly requestId: string;
      readonly operation: Operation;
      readonly payload: RenderOperationPayloads[Operation];
    }
  : never;

export interface RenderWorkerCancelMessage {
  readonly protocol: typeof PROTOCOL;
  readonly type: "cancel";
  readonly requestId: string;
}

export interface ParsedRenderWorkerRequestMessage {
  readonly protocol: typeof PROTOCOL;
  readonly type: "request";
  readonly requestId: string;
  readonly operation: RenderOperation;
  readonly payload: Readonly<Record<string, unknown>>;
}

export interface RenderWorkerReadyMessage {
  readonly protocol: typeof PROTOCOL;
  readonly type: "ready";
  readonly capabilities: RenderCapabilities;
}

export interface RenderWorkerProgressMessage {
  readonly protocol: typeof PROTOCOL;
  readonly type: "progress";
  readonly requestId: string;
  readonly completed: number;
  readonly total: number;
  readonly stage: string;
}

export type RenderWorkerSuccessMessage<
  Operation extends RenderOperation = RenderOperation,
> = Operation extends RenderOperation
  ? {
      readonly protocol: typeof PROTOCOL;
      readonly type: "result";
      readonly requestId: string;
      readonly ok: true;
      readonly result: RenderOperationResults[Operation];
      readonly error: null;
    }
  : never;

export interface RenderWorkerFailureMessage {
  readonly protocol: typeof PROTOCOL;
  readonly type: "result";
  readonly requestId: string;
  readonly ok: false;
  readonly result: null;
  readonly error: RenderErrorPayload;
}

export type RenderWorkerResultMessage =
  | RenderWorkerSuccessMessage
  | RenderWorkerFailureMessage;
export type RenderWorkerOutgoingMessage =
  | RenderWorkerReadyMessage
  | RenderWorkerProgressMessage
  | RenderWorkerResultMessage;

export declare function asBytes(value: RenderBinary, location?: string): Uint8Array;
export declare function validateRequestId(value: unknown): string;
export declare function validateDocumentId(value: unknown): string;
export declare function parseWorkerMessage(
  message: unknown,
): ParsedRenderWorkerRequestMessage | RenderWorkerCancelMessage;
export declare function preflightRequest<Operation extends RenderOperation>(request: {
  readonly operation: Operation;
  readonly payload: RenderOperationPayloads[Operation];
}): number;
export declare function preflightRequest(request: ParsedRenderWorkerRequestMessage): number;
export declare function validateRange(value: unknown): RenderRange;
export declare function validateCellCoordinate(
  row: unknown,
  col: unknown,
): { readonly row: number; readonly col: number };
export declare function editJson(value: RenderJsonValue): Uint8Array;
export declare function boundedIndex(
  value: unknown,
  location: string,
  countLimit: number,
  resource: string,
): number;
export declare function positiveInteger(value: unknown, location: string): number;
export declare function optionsJson(options?: RenderOptions | RenderJsonValue): string;
export declare function encodeFontBundle(fontPack?: FontPack | null): Uint8Array;
export declare function fontPackByteLength(fontPack?: FontPack | null): number;
export declare function validateFontPack(fontPack: unknown): ValidatedFontPack;
export declare function validateSvgOutput(svg: unknown, maxBytes?: number): number;
export declare function interactiveSheetLimits(
  options?: RenderOptions,
  capabilities?: Partial<RenderInteractionLimits>,
): RenderInteractionLimits;
export declare function validateInteractiveSheetOutput(
  value: unknown,
  limits?: Partial<RenderInteractionLimits>,
): number;
export declare function normalizeError(error: unknown): RenderErrorPayload;
export declare function validateRecalculationSummary(value: unknown): RecalculationSummary;
export declare function limitError(
  resource: string,
  limit: number,
  actual: number,
  location?: string,
): RenderProtocolError;

/** Canonical decimal u64 strings are validated at runtime, never coerced to Number. */
export interface ViewportRect {
  readonly xRaw: number;
  readonly yRaw: number;
  readonly widthRaw: number;
  readonly heightRaw: number;
}
export interface ViewportOptions {
  readonly gridlines?: boolean;
  readonly includeHidden?: boolean;
  readonly limits?: RenderLimits;
}
export interface ViewportIdentity {
  readonly documentId: string;
  readonly sheetIndex: number;
  readonly geometryId: string;
  readonly revision: string;
}
export interface ViewportTileIdentity extends ViewportIdentity {
  readonly rect: ViewportRect;
  readonly namespace: string;
}
export interface ViewportPreparationReport {
  readonly coordinateVisits: number;
  readonly sourceRawCells: number;
  readonly sourceHyperlinks: number;
  readonly sourceIndexBuildPeakBytes: number;
  readonly geometryBytes: number;
  readonly textBytes: number;
  readonly shapedGlyphs: number;
  readonly textWork: number;
  readonly shapedRuns: number;
  readonly textLines: number;
  readonly pathCommands: number;
  readonly conditionalEvaluations: number;
  readonly fontPackSha256: string | null;
  readonly fontFaces: readonly RenderedFontFace[];
  readonly warnings: readonly RenderWarning[];
}
export interface ViewportDescriptor {
  readonly schemaVersion: 1;
  readonly sheetIndex: number;
  readonly geometryId: string;
  readonly revision: string;
  readonly sourceRange: RenderRange | null;
  readonly widthRaw: number;
  readonly heightRaw: number;
  readonly sheetVisibility: "visible" | "hidden" | "veryHidden";
  /** Null exactly for empty Used; a non-null source includes the actual report. */
  readonly preparationReport: ViewportPreparationReport | null;
}
export interface ViewportPrepareResult extends ViewportDescriptor {
  readonly documentId: string;
  readonly resources: {
    readonly geometryReservationBytes: 8388608;
    readonly sourceIndexReservationBytes: 8388608;
  };
}
export interface ViewportTileResult extends ViewportIdentity {
  readonly schemaVersion: 1;
  readonly namespace: string;
  readonly requestedRect: ViewportRect;
  readonly mimeType: "image/svg+xml";
  readonly logicalRect: ViewportRect | null;
  readonly sourceRange: RenderRange | null;
  readonly svg: string | null;
  readonly report: RenderReport | null;
  readonly metrics: {
    readonly coordinateVisits: number;
    readonly geometryBytes: number;
    readonly haloRows: number;
    readonly haloColumns: number;
    readonly haloCells: number;
  } | null;
}
export interface ViewportReleaseResult extends ViewportIdentity {
  readonly schemaVersion: 1;
  readonly released: boolean;
}
export declare const VIEWPORT_LIMITS: Readonly<{
  maxOptionsBytes: 65536;
  maxCoordinateVisits: 2000000;
  maxAxisRuns: 65536;
  maxGeometryBytes: 8388608;
  maxLogicalDimensionRaw: 16384000000;
  maxSourceRecords: 250000;
  maxTileDimensionRaw: 8388608;
  maxTileSvgBytes: 2097152;
  maxTileSceneNodes: 100000;
  maxMetadataBytes: 65536;
}>;
export declare const VIEWPORT_RESOURCE_POLICY: Readonly<{
  maxPreparedPerDocument: 1;
  maxPreparedTotal: 4;
  maxProvisionalTotal: 1;
  geometryReservationBytes: 8388608;
  sourceIndexReservationBytes: 8388608;
  maxOpenResourceBytes: 134217728;
}>;
export interface ViewportNativeCapabilities {
  readonly schemaVersion: 1;
  readonly unitsPerPixel: 1024;
  readonly limits: typeof VIEWPORT_LIMITS;
}
export interface ViewportCapabilities extends ViewportNativeCapabilities {
  readonly resourcePolicy: typeof VIEWPORT_RESOURCE_POLICY;
}
export declare function validateViewportU64(value: unknown, location?: string): string;
export declare function validateViewportGeometryId(value: unknown): string;
export declare function validateViewportRect(value: unknown): ViewportRect;
export declare function viewportOptionsJson(value?: unknown): string;
export declare function validateViewportRequest(operation: string, payload: unknown): number;
export declare function validateViewportCapabilities(value: unknown, workerResult?: false): ViewportNativeCapabilities;
export declare function validateViewportCapabilities(value: unknown, workerResult: true): ViewportCapabilities;
export declare function validateViewportDescriptor(value: unknown, expected: { readonly sheetIndex: number; readonly geometryId?: string }): ViewportDescriptor;
export declare function validateViewportPrepareResult(value: unknown, expected: { readonly documentId: string; readonly sheetIndex: number; readonly geometryId?: string }): ViewportPrepareResult;
export declare function validateViewportTileResult(value: unknown, expected: ViewportTileIdentity, workerResult?: true): ViewportTileResult;
export declare function validateViewportTileResult(value: unknown, expected: ViewportTileIdentity, workerResult: false): Omit<ViewportTileResult, "documentId">;
export declare function validateViewportReleaseResult(value: unknown, expected: ViewportIdentity): ViewportReleaseResult;
