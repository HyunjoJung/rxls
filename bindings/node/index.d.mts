export declare const VERSION: string;
export declare const DEFAULT_EXPORT_MAX_BYTES: number;
export declare const DEFAULT_SYNC_MAX_INPUT_BYTES: number;

export type WorkbookFormat = "xls" | "xlsx" | "xlsm" | "xlsb" | "ods" | string;
export type SheetType = "worksheet" | "chart" | "dialog" | "macro" | "vba";
export type SheetVisible = "visible" | "hidden" | "very_hidden";
export type CellKind = "text" | "number" | "date" | "boolean" | "error";
export type CellScalar = string | number | boolean;
export type CellWriteValue = CellScalar | Date;
export type DuplicateHeaderPolicy = "suffix" | "last" | "error";
export type RangeInput = readonly [number, number, number, number] | string;
export type ColorInput = string | readonly [number, number, number];
export type HAlign = "left" | "center" | "right";
export type VAlign = "top" | "center" | "middle" | "bottom";
export type BorderStyle = "none" | "thin" | "medium" | "thick" | "double";
export type CsvNewline = "lf" | "crlf" | "\n" | "\r\n";
export type CsvFormulaPolicy = "preserve" | "escape";
export type ReadOnlyReason =
  | "legacy_biff"
  | "binary_package"
  | "open_document"
  | "package_metadata_loss";

export type RxlsErrorKind =
  | "not_ole2"
  | "legacy_biff"
  | "cfb"
  | "invalid_cfb"
  | "missing_workbook"
  | "biff"
  | "zip"
  | "unsupported_compression"
  | "xml"
  | "encrypted"
  | "encrypted_package"
  | "encrypted_open_document"
  | "no_text"
  | "sheet_out_of_range"
  | "invalid_export_delimiter"
  | "output_too_large"
  | "work_limit_exceeded"
  | "export_error"
  | "cell_out_of_grid"
  | "cell_under_merged_range"
  | "non_finite_number"
  | "invalid_formula_cached_value"
  | "invalid_hyperlink_target"
  | "cell_text_too_long"
  | "invalid_sheet_name"
  | "duplicate_sheet_name"
  | "unknown_defined_name_sheet"
  | "too_many_sheets"
  | "merge_out_of_grid"
  | "write_error"
  | "invalid_argument"
  | "overwrite_refused"
  | "io_error"
  | "read_only"
  | "internal_error"
  | "input_too_large"
  | "unsupported_platform"
  | "binding_load_failed"
  | "unknown"
  | (string & {});

export type PathLike = string | URL;
export type SheetSelector = number | string;

export interface RxlsErrorDetails {
  readonly kind?: RxlsErrorKind;
  readonly location?: string;
  readonly cause?: string | null;
  readonly sheet?: string | null;
  readonly row?: number | null;
  readonly col?: number | null;
}

export declare class RxlsError extends Error {
  readonly name: "RxlsError";
  readonly kind: RxlsErrorKind;
  readonly location: string;
  readonly cause: string | null;
  readonly sheet: string | null;
  readonly row: number | null;
  readonly col: number | null;
  constructor(message: string, details?: RxlsErrorDetails);
}

/**
 * Bounded loading and filtering options for `open`, `openPath`, `extractText`,
 * `openReader`, and `openReaderPath`.
 *
 * Note: `openEditable` and `openEditablePath` only accept tighter
 * `maxInflatedBytes` (<= 512 MiB) and `maxSheets` (<= 4096). Passing DOM-only
 * fields (`codepage`, `sheetNames`, `maxRetainedBytes`, `maxStyleBytes`,
 * `maxImageBytes`) or raising limits above defaults fails closed with
 * `RxlsError(kind: "invalid_argument")`.
 */
export interface OpenOptions {
  readonly codepage?: number;
  readonly maxRetainedBytes?: number;
  readonly maxInflatedBytes?: number;
  readonly maxStyleBytes?: number;
  readonly maxImageBytes?: number;
  readonly maxSheets?: number;
  readonly sheetNames?: readonly string[];
}

export interface FormatOptions {
  readonly fontName?: string;
  readonly size?: number;
  readonly color?: ColorInput;
  readonly bold?: boolean;
  readonly italic?: boolean;
  readonly underline?: boolean;
  readonly strikethrough?: boolean;
  readonly fill?: ColorInput;
  readonly numFmt?: string;
  readonly wrap?: boolean;
  readonly align?: HAlign;
  readonly valign?: VAlign;
  readonly indent?: number;
  readonly shrinkToFit?: boolean;
  readonly textRotation?: number;
  readonly borderTop?: BorderStyle;
  readonly borderBottom?: BorderStyle;
  readonly borderLeft?: BorderStyle;
  readonly borderRight?: BorderStyle;
  readonly locked?: boolean;
  readonly hidden?: boolean;
}

export type RichTextRun =
  | string
  | readonly [string, (Format | FormatOptions | null | undefined)?]
  | { readonly text: string; readonly format?: Format | FormatOptions | null };

export interface DocumentProperties {
  readonly title: string | null;
  readonly subject: string | null;
  readonly creator: string | null;
  readonly keywords: string | null;
  readonly description: string | null;
  readonly lastModifiedBy: string | null;
  readonly company: string | null;
  readonly created: string | null;
}

export interface DocumentPropertiesPatch {
  readonly title?: string;
  readonly subject?: string;
  readonly creator?: string;
  readonly keywords?: string;
  readonly description?: string;
  readonly lastModifiedBy?: string;
  readonly company?: string;
  readonly created?: string;
}

export interface FormulaEvaluation {
  readonly status: "computed" | "fallback";
  readonly kind: CellKind | "empty";
  readonly value: CellScalar | null;
  readonly reason: string | null;
}

export interface SheetCsvExportOptions {
  readonly range?: string;
  readonly delimiter?: string;
  readonly newline?: CsvNewline;
  readonly bom?: boolean;
  readonly formulaPolicy?: CsvFormulaPolicy;
  readonly maxOutputBytes?: number;
}

export interface CsvExportOptions extends SheetCsvExportOptions {
  readonly sheet?: SheetSelector;
  readonly sheetName?: string;
}

export interface SheetMarkupExportOptions {
  readonly maxOutputBytes?: number;
}

export interface MarkupExportOptions extends SheetMarkupExportOptions {
  readonly sheet?: SheetSelector;
  readonly sheetName?: string;
}

export interface SaveXlsxOptions {
  readonly checked?: boolean;
  readonly overwrite?: boolean;
}

export interface SaveToOptions {
  readonly overwrite?: boolean;
}

export interface SheetMetadata {
  readonly name: string;
  readonly sheetType: SheetType;
  readonly visible: SheetVisible;
}

export interface Comment {
  readonly row: number;
  readonly col: number;
  readonly text: string;
  readonly author: string | null;
}

export interface TableInfo {
  readonly name: string;
  readonly range: [number, number, number, number];
  readonly columns: string[];
  readonly style: string | null;
}

export interface SheetRowsOptions {
  readonly dense?: boolean;
  readonly valuesOnly?: boolean;
  readonly minRow?: number;
  readonly maxRow?: number;
  readonly minCol?: number;
  readonly maxCol?: number;
}

export interface SheetToObjectsOptions {
  readonly headerRow?: number;
  readonly raw?: boolean;
  readonly defval?: CellScalar | null;
  readonly duplicateHeaders?: DuplicateHeaderPolicy;
}

export interface ReadWorksheetCellsOptions {
  readonly sheet?: SheetSelector;
  readonly sheetName?: string;
  readonly limit?: number;
}

export interface WorkbookReport {
  readonly schema_version: number;
  readonly format: string;
  readonly stats: {
    readonly sheets: number;
    readonly [key: string]: unknown;
  };
  readonly features: Record<string, unknown>;
  readonly warnings: readonly string[];
  readonly [key: string]: unknown;
}

export declare class Format {
  constructor(options?: FormatOptions);
  withBold(): Format;
  withItalic(): Format;
  withUnderline(): Format;
  withStrikethrough(): Format;
  withFontName(name: string): Format;
  withSize(points: number): Format;
  withColor(color: ColorInput): Format;
  withFill(color: ColorInput): Format;
  withNumFmt(code: string): Format;
  withWrap(): Format;
  withAlign(align: HAlign): Format;
  withValign(valign: VAlign): Format;
  merge(overlay: Format | FormatOptions): Format;
}

export declare class Cell {
  readonly row: number;
  readonly col: number;
  readonly kind: CellKind;
  readonly value: CellScalar;
  readonly displayText: string;
  readonly formula: string | null;
  readonly cachedValue: CellScalar | null;
  readonly isFormula: boolean;
  asDatetimeTuple(): [number, number, number, number, number, number] | null;
  /**
   * Decode an Excel date serial into a UTC `Date` (honoring workbook `date1904`).
   *
   * Returns `null` for non-date/non-numeric cells or serials outside `0001-01-01..=9999-12-31`.
   */
  asDate(): Date | null;
}

export declare class Sheet {
  readonly name: string;
  readonly sheetType: SheetType;
  readonly visible: SheetVisible;
  readonly isHidden: boolean;
  readonly dimensions: [number, number, number, number] | null;
  readonly maxRow: number | null;
  readonly maxCol: number | null;
  cells(): Cell[];
  rows(): Cell[][];
  rows(options: SheetRowsOptions & { readonly valuesOnly: true; readonly dense: true }): Array<Array<CellScalar | null>>;
  rows(options: SheetRowsOptions & { readonly valuesOnly: true; readonly dense?: false }): CellScalar[][];
  rows(options: SheetRowsOptions & { readonly valuesOnly?: false; readonly dense: true }): Array<Array<Cell | null>>;
  rows(options: SheetRowsOptions & { readonly valuesOnly?: false; readonly dense?: false }): Cell[][];
  rows(options: SheetRowsOptions): Array<Array<Cell | CellScalar | null>>;
  toObjects(options?: SheetToObjectsOptions): Array<Record<string, CellScalar | null>>;
  toJson(options?: SheetToObjectsOptions): Array<Record<string, CellScalar | null>>;
  cell(address: string): Cell | null;
  cell(row: number, col: number): Cell | null;
  range(a1Range: string): Array<Array<Cell | null>>;
  [Symbol.iterator](): IterableIterator<Cell[]>;
  comments(): Comment[];
  tables(): TableInfo[];
  columnWidths(): Record<number, number>;
  rowHeights(): Record<number, number>;
  hiddenRows(): number[];
  hiddenColumns(): number[];
  autofilterRange(): [number, number, number, number] | null;
  tabColor(): string | null;
  mergedRanges(): Array<[number, number, number, number]>;
  hyperlinks(): Array<[number, number, string]>;
  text(): Promise<string>;
  textSync(): string;
  toCsv(options?: SheetCsvExportOptions): Promise<string>;
  toCsvSync(options?: SheetCsvExportOptions): string;
  toHtml(options?: SheetMarkupExportOptions): Promise<string>;
  toHtmlSync(options?: SheetMarkupExportOptions): string;
  toMarkdown(options?: SheetMarkupExportOptions): Promise<string>;
  toMarkdownSync(options?: SheetMarkupExportOptions): string;
  write(row: number, col: number, value: CellWriteValue, format?: Format | FormatOptions): void;
  writeDate(row: number, col: number, serial: number, format?: Format | FormatOptions): void;
  writeFormula(
    row: number,
    col: number,
    formula: string,
    format: Format | FormatOptions
  ): void;
  writeFormula(
    row: number,
    col: number,
    formula: string,
    cached?: CellScalar | null,
    format?: Format | FormatOptions
  ): void;
  writeRichText(
    row: number,
    col: number,
    runs: readonly RichTextRun[],
    format?: Format | FormatOptions
  ): void;
  writeUrl(
    row: number,
    col: number,
    url: string,
    format: Format | FormatOptions
  ): void;
  writeUrl(
    row: number,
    col: number,
    url: string,
    text?: string,
    format?: Format | FormatOptions
  ): void;
  merge(firstRow: number, firstCol: number, lastRow: number, lastCol: number): void;
  mergeRange(
    firstRow: number,
    firstCol: number,
    lastRow: number,
    lastCol: number,
    value: string,
    format?: Format | FormatOptions
  ): void;
  setColumnWidth(col: number, width: number): void;
  setRowHeight(row: number, points: number): void;
  freezePanes(row: number, col: number): void;
  setAutofilter(firstRow: number, firstCol: number, lastRow: number, lastCol: number): void;
  hide(): void;
  hideVery(): void;
  setTabColor(color: ColorInput): void;
  setAutofit(): void;
}

export declare class Workbook {
  readonly format: WorkbookFormat;
  readonly truncated: boolean;
  readonly date1904: boolean;
  sheetNames(): string[];
  sheets(): Sheet[];
  sheet(selector: SheetSelector): Sheet;
  [Symbol.iterator](): IterableIterator<Sheet>;
  text(): Promise<string>;
  textSync(): string;
  reportJson(): Promise<string>;
  reportJsonSync(): string;
  report(): Promise<WorkbookReport>;
  reportSync(): WorkbookReport;
  properties(): DocumentProperties;
  setProperties(patch: DocumentPropertiesPatch): void;
  definedNames(): Array<[string, string]>;
  localDefinedNames(): Array<[string, string, string]>;
  tableNames(): string[];
  evaluateCell(sheetName: string, row: number, col: number): FormulaEvaluation;
  evaluateCells(
    targets: readonly (readonly [string, number, number])[]
  ): FormulaEvaluation[];
  toCsv(options?: CsvExportOptions): Promise<string>;
  toCsvSync(options?: CsvExportOptions): string;
  toHtml(options?: MarkupExportOptions): Promise<string>;
  toHtmlSync(options?: MarkupExportOptions): string;
  toMarkdown(options?: MarkupExportOptions): Promise<string>;
  toMarkdownSync(options?: MarkupExportOptions): string;
  addSheet(name: string): Sheet;
  defineName(name: string, refersTo: string): void;
  defineLocalName(sheet: string, name: string, refersTo: string): void;
  setActiveSheet(index: number): void;
  toXlsx(): Promise<Buffer>;
  toXlsxSync(): Buffer;
  toXlsxChecked(): Promise<Buffer>;
  toXlsxCheckedSync(): Buffer;
  saveXlsx(path: PathLike, options?: SaveXlsxOptions): Promise<void>;
  saveXlsxSync(path: PathLike, options?: SaveXlsxOptions): void;
}

export declare class Spreadsheet {
  readonly format: WorkbookFormat;
  readonly canEdit: boolean;
  readonly readOnlyReason: ReadOnlyReason | null;
  editCapability(): string;
  editedParts(): string[];
  /**
   * Return the pre-edit `Workbook` snapshot captured when this `Spreadsheet` was opened.
   *
   * Mutations made via `setCell()` and other edit methods are staged in the
   * retained OOXML package and are not applied in-place to this snapshot; call
   * `save()` and reopen to inspect edited values.
   */
  workbook(): Workbook;
  setCell(sheetName: string, row: number, col: number, value: CellWriteValue): void;
  setCellDate(sheetName: string, row: number, col: number, serial: number): void;
  setCellError(sheetName: string, row: number, col: number, error: string): void;
  setCellRange(
    sheetName: string,
    startRow: number,
    startCol: number,
    values: readonly (readonly (CellWriteValue | null | undefined)[])[]
  ): void;
  setFormula(
    sheetName: string,
    row: number,
    col: number,
    formula: string,
    cached?: CellScalar | null
  ): void;
  setFormulaCachedValues(
    updates: readonly (readonly [string, number, number, CellScalar])[]
  ): void;
  clearCell(sheetName: string, row: number, col: number): void;
  clearRange(
    sheetName: string,
    startRow: number,
    startCol: number,
    endRow: number,
    endCol: number
  ): void;
  appendRow(sheetName: string, values: readonly CellWriteValue[]): number;
  mergeCells(
    sheetName: string,
    firstRow: number,
    firstCol: number,
    lastRow: number,
    lastCol: number
  ): void;
  unmergeCells(
    sheetName: string,
    firstRow: number,
    firstCol: number,
    lastRow: number,
    lastCol: number
  ): void;
  setRowHeight(sheetName: string, row: number, points: number): void;
  setRowHidden(sheetName: string, row: number, hidden: boolean): void;
  setColumnWidth(sheetName: string, col: number, width: number): void;
  setColumnHidden(sheetName: string, col: number, hidden: boolean): void;
  setFreezePanes(sheetName: string, row: number, col: number): void;
  clearFreezePanes(sheetName: string): void;
  renameSheet(oldName: string, newName: string): void;
  addSheet(name: string): void;
  deleteSheet(name: string): void;
  setSheetVisibility(sheetName: string, visible: SheetVisible): void;
  setActiveSheet(sheetName: string): void;
  setDefinedName(name: string, refersTo: string): void;
  setComment(
    sheetName: string,
    row: number,
    col: number,
    text: string,
    author?: string | null
  ): void;
  deleteComment(sheetName: string, row: number, col: number): void;
  setExternalHyperlink(sheetName: string, row: number, col: number, target: string): void;
  setInternalHyperlink(sheetName: string, row: number, col: number, location: string): void;
  deleteHyperlink(sheetName: string, row: number, col: number): void;
  setSheetTabColor(sheetName: string, color: ColorInput): void;
  setPrintArea(sheetName: string, area: RangeInput | null): void;
  setTableRange(sheetName: string, tableName: string, range: RangeInput): void;
  setDocumentProperties(patch: DocumentPropertiesPatch): void;
  transaction<T>(fn: (spreadsheet: Spreadsheet) => T | Promise<T>): Promise<T>;
  transactionSync<T>(fn: (spreadsheet: Spreadsheet) => T): T;
  save(): Promise<Buffer>;
  saveSync(): Buffer;
  saveTo(path: PathLike, options?: SaveToOptions): Promise<void>;
  saveToSync(path: PathLike, options?: SaveToOptions): void;
}

/**
 * Lazy streaming workbook reader for `.xlsx` and `.xlsb` files.
 *
 * Call `close()` (or dispose via `[Symbol.dispose]()`) to release the
 * underlying OS file handle deterministically. Subsequent reads after closing
 * fail closed with `RxlsError(kind: "invalid_argument")`.
 */
export declare class WorkbookReader {
  readonly date1904: boolean;
  readonly inflatedBytesUsed: number;
  readonly remainingInflatedBytes: number;
  /**
   * Deterministically close the reader and release its OS file handle.
   *
   * Idempotent on repeated calls. Subsequent reads after `close()` fail closed
   * with `RxlsError(kind: "invalid_argument")`.
   */
  close(): void;
  /**
   * Explicit resource management hook delegating to `close()`.
   */
  [Symbol.dispose](): void;
  sheetNames(): string[];
  sheetMetadata(): SheetMetadata[];
  readWorksheetCells(options?: ReadWorksheetCellsOptions): Promise<Cell[]>;
  readWorksheetCells(
    sheet: SheetSelector,
    options?: { readonly limit?: number }
  ): Promise<Cell[]>;
  readWorksheetCellsSync(options?: ReadWorksheetCellsOptions): Cell[];
  readWorksheetCellsSync(
    sheet: SheetSelector,
    options?: { readonly limit?: number }
  ): Cell[];
}

export declare function open(data: Uint8Array, options?: OpenOptions): Promise<Workbook>;
export declare function openSync(data: Uint8Array, options?: OpenOptions): Workbook;
export declare function openPath(path: PathLike, options?: OpenOptions): Promise<Workbook>;
export declare function openPathSync(path: PathLike, options?: OpenOptions): Workbook;
export declare function extractText(data: Uint8Array, options?: OpenOptions): Promise<string>;
export declare function extractTextSync(data: Uint8Array, options?: OpenOptions): string;
export declare function extractTextPath(path: PathLike, options?: OpenOptions): Promise<string>;
export declare function extractTextPathSync(path: PathLike, options?: OpenOptions): string;
/**
 * Decode an Excel date serial number into a UTC `Date`, or `null` if out of range.
 *
 * Honors the 1900 date system (folding Excel's phantom `1900-02-29` onto `1900-02-28` and
 * mapping serial `0` to `1899-12-31` / negative serials from `1899-12-30`) or the 1904
 * system when `date1904` is `true`. Returns `null` when the decoded year falls outside
 * `0001..=9999` (including midnight rollover past `9999-12-31`).
 */
export declare function excelSerialToDatetime(serial: number, date1904?: boolean): Date | null;
/**
 * Convert a valid JS `Date` (interpreted via its UTC calendar components) into an Excel serial number.
 *
 * Rejects `Invalid Date` or years outside `0001..=9999` with `RxlsError(kind: "invalid_argument")`.
 */
export declare function dateToExcelSerial(date: Date, date1904?: boolean): number;
export declare function openEditable(
  data: Uint8Array,
  options?: OpenOptions
): Promise<Spreadsheet>;
export declare function openEditableSync(data: Uint8Array, options?: OpenOptions): Spreadsheet;
export declare function openEditablePath(
  path: PathLike,
  options?: OpenOptions
): Promise<Spreadsheet>;
export declare function openEditablePathSync(path: PathLike, options?: OpenOptions): Spreadsheet;
export declare function openReader(
  data: Uint8Array,
  options?: OpenOptions
): Promise<WorkbookReader>;
export declare function openReaderSync(data: Uint8Array, options?: OpenOptions): WorkbookReader;
export declare function openReaderPath(
  path: PathLike,
  options?: OpenOptions
): Promise<WorkbookReader>;
export declare function openReaderPathSync(
  path: PathLike,
  options?: OpenOptions
): WorkbookReader;
export declare function createWorkbook(): Workbook;

declare const rxls: {
  readonly VERSION: typeof VERSION;
  readonly DEFAULT_EXPORT_MAX_BYTES: typeof DEFAULT_EXPORT_MAX_BYTES;
  readonly DEFAULT_SYNC_MAX_INPUT_BYTES: typeof DEFAULT_SYNC_MAX_INPUT_BYTES;
  readonly RxlsError: typeof RxlsError;
  readonly Format: typeof Format;
  readonly Cell: typeof Cell;
  readonly Sheet: typeof Sheet;
  readonly Workbook: typeof Workbook;
  readonly Spreadsheet: typeof Spreadsheet;
  readonly WorkbookReader: typeof WorkbookReader;
  readonly open: typeof open;
  readonly openSync: typeof openSync;
  readonly openPath: typeof openPath;
  readonly openPathSync: typeof openPathSync;
  readonly extractText: typeof extractText;
  readonly extractTextSync: typeof extractTextSync;
  readonly extractTextPath: typeof extractTextPath;
  readonly extractTextPathSync: typeof extractTextPathSync;
  readonly excelSerialToDatetime: typeof excelSerialToDatetime;
  readonly dateToExcelSerial: typeof dateToExcelSerial;
  readonly openEditable: typeof openEditable;
  readonly openEditableSync: typeof openEditableSync;
  readonly openEditablePath: typeof openEditablePath;
  readonly openEditablePathSync: typeof openEditablePathSync;
  readonly openReader: typeof openReader;
  readonly openReaderSync: typeof openReaderSync;
  readonly openReaderPath: typeof openReaderPath;
  readonly openReaderPathSync: typeof openReaderPathSync;
  readonly createWorkbook: typeof createWorkbook;
};

export default rxls;
