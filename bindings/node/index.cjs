"use strict";

const { RxlsError, fromNativeError, wrapAsync, wrapSync } = require("./lib/errors.cjs");
const { loadNative } = require("./lib/native.cjs");
const {
  isPlainObject,
  assertAllowedKeys,
  assertBytes,
  assertPath,
  assertNonNegSafeInt,
  assertU32,
  assertCol,
  assertFiniteNumber,
  assertBool,
  assertString,
  assertSheetSelector,
  resolveSelectorFromOptions,
  normalizeOpenOptions,
  normalizeColor,
  normalizeFormatOptions,
  normalizeCellScalar,
  assertValidDate,
  isDateValue,
  normalizeDocPropertiesPatch,
} = require("./lib/validate.cjs");

const native = loadNative();

const VERSION = native.nativeVersion();
const DEFAULT_EXPORT_MAX_BYTES = native.defaultExportMaxBytes();
const DEFAULT_SYNC_MAX_INPUT_BYTES = native.defaultSyncMaxInputBytes();

const FORMAT_SPEC = Symbol("rxls.format.spec");
const NATIVE_HANDLE = Symbol("rxls.native.handle");
const TX_TOKEN = Symbol("rxls.tx.token");
const TX_STATE = Symbol("rxls.tx.state");

const WORKBOOK_CSV_OPTION_KEYS = new Set([
  "sheet",
  "sheetName",
  "range",
  "delimiter",
  "newline",
  "bom",
  "formulaPolicy",
  "maxOutputBytes",
]);

const SHEET_CSV_OPTION_KEYS = new Set([
  "range",
  "delimiter",
  "newline",
  "bom",
  "formulaPolicy",
  "maxOutputBytes",
]);

const WORKBOOK_MARKUP_OPTION_KEYS = new Set([
  "sheet",
  "sheetName",
  "maxOutputBytes",
]);

const SHEET_MARKUP_OPTION_KEYS = new Set(["maxOutputBytes"]);
const SAVE_XLSX_OPTION_KEYS = new Set(["checked", "overwrite"]);
const SAVE_TO_OPTION_KEYS = new Set(["overwrite"]);
const READER_CELLS_OPTION_KEYS = new Set(["sheet", "sheetName", "limit"]);
const READER_CELLS_LIMIT_ONLY_KEYS = new Set(["limit"]);
const SHEET_ROWS_OPTION_KEYS = new Set([
  "dense",
  "valuesOnly",
  "minRow",
  "maxRow",
  "minCol",
  "maxCol",
]);
const SHEET_TO_OBJECTS_OPTION_KEYS = new Set([
  "headerRow",
  "raw",
  "defval",
  "duplicateHeaders",
]);

function tupleToUtcDate(tuple) {
  const [y, mo, day, h, min, s] = tuple;
  const d = new Date(Date.UTC(y, mo - 1, day, h, min, s));
  d.setUTCFullYear(y);
  return d;
}

function dateToExcelSerialImpl(date, date1904) {
  assertValidDate(date, "date", "cell");
  const is1904 =
    date1904 !== undefined ? assertBool(date1904, "date1904", "cell") : false;
  return wrapSync(() =>
    native.datetimePartsToExcelSerialNative(
      date.getUTCFullYear(),
      date.getUTCMonth() + 1,
      date.getUTCDate(),
      date.getUTCHours(),
      date.getUTCMinutes(),
      date.getUTCSeconds(),
      date.getUTCMilliseconds(),
      is1904
    )
  );
}

function excelSerialToDatetimeImpl(serial, date1904) {
  if (typeof serial !== "number") {
    throw new RxlsError("serial must be a number", {
      kind: "invalid_argument",
      location: "cell",
    });
  }
  const is1904 =
    date1904 !== undefined ? assertBool(date1904, "date1904", "cell") : false;
  const tuple = wrapSync(() => native.excelSerialToDatetime(serial, is1904));
  return tuple ? tupleToUtcDate(tuple) : null;
}

function normalizeCellWriteValue(value, { allowNull = false, location = "cell", getDate1904 } = {}) {
  if (isDateValue(value)) {
    assertValidDate(value, "value", location);
    const is1904 = typeof getDate1904 === "function" ? getDate1904() : false;
    const serial = dateToExcelSerialImpl(value, is1904);
    return { kind: "date", number: serial };
  }
  return normalizeCellScalar(value, { allowNull, location });
}

function parseRangeArgForEdit(range, fieldName) {
  if (typeof range === "string") {
    return { a1: range, coords: undefined };
  }
  if (Array.isArray(range) && range.length === 4) {
    const r0 = assertU32(range[0], `${fieldName}[0]`, "edit");
    const c0 = assertCol(range[1], `${fieldName}[1]`, "edit");
    const r1 = assertU32(range[2], `${fieldName}[2]`, "edit");
    const c1 = assertCol(range[3], `${fieldName}[3]`, "edit");
    return { a1: undefined, coords: [r0, c0, r1, c1] };
  }
  throw new RxlsError(
    `${fieldName} must be an A1 range string or [firstRow, firstCol, lastRow, lastCol] tuple`,
    { kind: "invalid_argument", location: "edit" }
  );
}

function cleanFormatSpec(spec) {
  /** @type {Record<string, unknown>} */
  const clean = {};
  for (const [key, value] of Object.entries(spec)) {
    if (value !== undefined) {
      clean[key] = value;
    }
  }
  return clean;
}

/**
 * Immutable cell format specification for styled `.xlsx` authoring.
 */
class Format {
  /**
   * @param {Record<string, unknown>} [options]
   */
  constructor(options) {
    const spec = cleanFormatSpec(normalizeFormatOptions(options));
    wrapSync(() => native.validateFormatSpec(spec));
    this[FORMAT_SPEC] = Object.freeze(spec);
  }

  /** @param {Record<string, unknown>} spec */
  static _fromSpec(spec) {
    const clean = cleanFormatSpec(spec);
    wrapSync(() => native.validateFormatSpec(clean));
    const next = Object.create(Format.prototype);
    next[FORMAT_SPEC] = Object.freeze(clean);
    return next;
  }

  /** @param {Record<string, unknown>} patch */
  _cloneWith(patch) {
    const merged = { ...this[FORMAT_SPEC] };
    for (const [k, v] of Object.entries(patch)) {
      if (v === undefined) {
        delete merged[k];
      } else {
        if (k === "colorHex") delete merged.colorRgb;
        if (k === "colorRgb") delete merged.colorHex;
        if (k === "fillHex") delete merged.fillRgb;
        if (k === "fillRgb") delete merged.fillHex;
        merged[k] = v;
      }
    }
    return Format._fromSpec(merged);
  }

  withBold() {
    return this._cloneWith({ bold: true });
  }

  withItalic() {
    return this._cloneWith({ italic: true });
  }

  withUnderline() {
    return this._cloneWith({ underline: true });
  }

  withStrikethrough() {
    return this._cloneWith({ strikethrough: true });
  }

  withFontName(name) {
    assertString(name, "fontName", "format");
    return this._cloneWith({ fontName: name });
  }

  withSize(points) {
    const size = assertNonNegSafeInt(points, "size", "format");
    if (size > 0xffff) {
      throw new RxlsError("size must be between 0 and 65535", {
        kind: "invalid_argument",
        location: "format",
      });
    }
    return this._cloneWith({ size });
  }

  withColor(color) {
    const parsed = normalizeColor(color, "color");
    return this._cloneWith({
      colorHex: parsed.hex,
      colorRgb: parsed.rgb,
    });
  }

  withFill(color) {
    const parsed = normalizeColor(color, "fill");
    return this._cloneWith({
      fillHex: parsed.hex,
      fillRgb: parsed.rgb,
    });
  }

  withNumFmt(code) {
    assertString(code, "numFmt", "format");
    return this._cloneWith({ numFmt: code });
  }

  withWrap() {
    return this._cloneWith({ wrap: true });
  }

  withAlign(align) {
    assertString(align, "align", "format");
    return this._cloneWith({ align });
  }

  withValign(valign) {
    assertString(valign, "valign", "format");
    return this._cloneWith({ valign });
  }

  merge(overlay) {
    const otherSpec = resolveFormatSpec(overlay);
    if (!otherSpec) {
      return Format._fromSpec(this[FORMAT_SPEC]);
    }
    const merged = { ...this[FORMAT_SPEC] };
    for (const [k, v] of Object.entries(otherSpec)) {
      if (v !== undefined) {
        if (k === "colorHex") delete merged.colorRgb;
        if (k === "colorRgb") delete merged.colorHex;
        if (k === "fillHex") delete merged.fillRgb;
        if (k === "fillRgb") delete merged.fillHex;
        merged[k] = v;
      }
    }
    return Format._fromSpec(merged);
  }
}

function resolveFormatSpec(format) {
  if (format === undefined || format === null) {
    return undefined;
  }
  if (format instanceof Format) {
    return format[FORMAT_SPEC];
  }
  const spec = normalizeFormatOptions(format);
  wrapSync(() => native.validateFormatSpec(spec));
  return spec;
}

/**
 * Snapshot of a single spreadsheet cell.
 */
class Cell {
  constructor(raw) {
    /** @type {number} */
    this.row = raw.row;
    /** @type {number} */
    this.col = raw.col;
    /** @type {"text" | "number" | "date" | "boolean" | "error"} */
    this.kind = raw.kind;
    /** @type {string | number | boolean} */
    this.value =
      raw.kind === "text" || raw.kind === "error"
        ? raw.valueStr ?? ""
        : raw.kind === "number" || raw.kind === "date"
        ? raw.valueNum ?? 0
        : raw.valueBool ?? false;
    /** @type {string} */
    this.displayText = raw.displayText;
    /** @type {string | null} */
    this.formula = raw.formula ?? null;
    /** @type {string | number | boolean | null} */
    this.cachedValue = this.formula !== null ? this.value : null;
    /** @type {boolean} */
    this.isFormula = this.formula !== null;
    this._date1904 = Boolean(raw.date1904);
    Object.freeze(this);
  }

  /**
   * Decode an Excel date serial into `[year, month, day, hour, minute, second]`, or `null`.
   * @returns {[number, number, number, number, number, number] | null}
   */
  asDatetimeTuple() {
    if (this.kind !== "date" && this.kind !== "number") {
      return null;
    }
    const result = native.excelSerialToDatetime(
      /** @type {number} */ (this.value),
      this._date1904
    );
    return result ? /** @type {[number, number, number, number, number, number]} */ (result) : null;
  }

  /**
   * Decode an Excel date serial into a UTC `Date`, or `null`.
   * @returns {Date | null}
   */
  asDate() {
    const tuple = this.asDatetimeTuple();
    return tuple ? tupleToUtcDate(tuple) : null;
  }
}

function toDocProperties(raw) {
  return {
    title: raw.title ?? null,
    subject: raw.subject ?? null,
    creator: raw.creator ?? null,
    keywords: raw.keywords ?? null,
    description: raw.description ?? null,
    lastModifiedBy: raw.lastModifiedBy ?? null,
    company: raw.company ?? null,
    created: raw.created ?? null,
  };
}

function formatFormulaEvaluation(res) {
  let value = null;
  if (res.kind === "text" || res.kind === "error") {
    value = res.valueStr ?? "";
  } else if (res.kind === "number" || res.kind === "date") {
    value = res.valueNum ?? 0;
  } else if (res.kind === "boolean") {
    value = res.valueBool ?? false;
  }
  return {
    status: res.status,
    kind: res.kind,
    value,
    reason: res.reason ?? null,
  };
}

function buildCsvCallOptions(options, fixedSelector) {
  if (options !== undefined && !isPlainObject(options)) {
    throw new RxlsError("CSV export options must be a plain object", {
      kind: "invalid_argument",
      location: "output",
    });
  }
  const opts = options || {};
  assertAllowedKeys(
    opts,
    fixedSelector ? SHEET_CSV_OPTION_KEYS : WORKBOOK_CSV_OPTION_KEYS,
    "CSV export options",
    "output"
  );
  const selector = fixedSelector || resolveSelectorFromOptions(opts);
  const out = { selector };
  if (opts.range !== undefined) {
    out.range = assertString(opts.range, "range", "output");
  }
  if (opts.delimiter !== undefined) {
    out.delimiter = assertString(opts.delimiter, "delimiter", "output");
  }
  if (opts.newline !== undefined) {
    out.newline = assertString(opts.newline, "newline", "output");
  }
  if (opts.bom !== undefined) {
    out.bom = assertBool(opts.bom, "bom", "output");
  }
  if (opts.formulaPolicy !== undefined) {
    out.formulaPolicy = assertString(opts.formulaPolicy, "formulaPolicy", "output");
  }
  if (opts.maxOutputBytes !== undefined) {
    out.maxOutputBytes = assertNonNegSafeInt(
      opts.maxOutputBytes,
      "maxOutputBytes",
      "output"
    );
  }
  return out;
}

function buildMarkupCallOptions(options, fixedSelector) {
  if (options !== undefined && !isPlainObject(options)) {
    throw new RxlsError("Export options must be a plain object", {
      kind: "invalid_argument",
      location: "output",
    });
  }
  const opts = options || {};
  assertAllowedKeys(
    opts,
    fixedSelector ? SHEET_MARKUP_OPTION_KEYS : WORKBOOK_MARKUP_OPTION_KEYS,
    "export options",
    "output"
  );
  const selector = fixedSelector || resolveSelectorFromOptions(opts);
  const out = { selector };
  if (opts.maxOutputBytes !== undefined) {
    out.maxOutputBytes = assertNonNegSafeInt(
      opts.maxOutputBytes,
      "maxOutputBytes",
      "output"
    );
  }
  return out;
}

function parseSaveXlsxOptions(options) {
  if (options === undefined) {
    return { checked: true, overwrite: false };
  }
  if (!isPlainObject(options)) {
    throw new RxlsError("saveXlsx options must be a plain object", {
      kind: "invalid_argument",
      location: "path",
    });
  }
  assertAllowedKeys(options, SAVE_XLSX_OPTION_KEYS, "saveXlsx options", "path");
  const checked =
    options.checked !== undefined
      ? assertBool(options.checked, "checked", "path")
      : true;
  const overwrite =
    options.overwrite !== undefined
      ? assertBool(options.overwrite, "overwrite", "path")
      : false;
  return { checked, overwrite };
}

function parseSaveToOptions(options) {
  if (options === undefined) {
    return { overwrite: false };
  }
  if (!isPlainObject(options)) {
    throw new RxlsError("saveTo options must be a plain object", {
      kind: "invalid_argument",
      location: "path",
    });
  }
  assertAllowedKeys(options, SAVE_TO_OPTION_KEYS, "saveTo options", "path");
  const overwrite =
    options.overwrite !== undefined
      ? assertBool(options.overwrite, "overwrite", "path")
      : false;
  return { overwrite };
}

/**
 * Worksheet handle belonging to a `Workbook`.
 */
class Sheet {
  constructor(nativeWorkbook, index) {
    this[NATIVE_HANDLE] = nativeWorkbook;
    this._index = index;
  }

  get name() {
    return wrapSync(() => native.workbookSheetNameAt(this[NATIVE_HANDLE], this._index));
  }

  get sheetType() {
    return wrapSync(() => native.workbookSheetTypeAt(this[NATIVE_HANDLE], this._index));
  }

  get visible() {
    return wrapSync(() => native.workbookSheetVisibleAt(this[NATIVE_HANDLE], this._index));
  }

  get isHidden() {
    return this.visible !== "visible";
  }

  get dimensions() {
    const dims = wrapSync(() =>
      native.workbookSheetDimensionsAt(this[NATIVE_HANDLE], this._index)
    );
    return dims ? [dims[0], dims[1], dims[2], dims[3]] : null;
  }

  get maxRow() {
    const dims = this.dimensions;
    return dims ? dims[2] : null;
  }

  get maxCol() {
    const dims = this.dimensions;
    return dims ? dims[3] : null;
  }

  cells() {
    const raw = wrapSync(() =>
      native.workbookSheetCellsAt(this[NATIVE_HANDLE], this._index)
    );
    return raw.map((c) => new Cell(c));
  }

  rows(options) {
    if (options === undefined) {
      const cells = this.cells();
      const grouped = [];
      let currentRow = -1;
      let bucket = null;
      for (const cell of cells) {
        if (cell.row !== currentRow) {
          currentRow = cell.row;
          bucket = [cell];
          grouped.push(bucket);
        } else {
          bucket.push(cell);
        }
      }
      return grouped;
    }
    if (!isPlainObject(options)) {
      throw new RxlsError("rows options must be a plain object", {
        kind: "invalid_argument",
        location: "cell",
      });
    }
    assertAllowedKeys(options, SHEET_ROWS_OPTION_KEYS, "rows options", "cell");
    const dense =
      options.dense !== undefined
        ? assertBool(options.dense, "dense", "cell")
        : false;
    const valuesOnly =
      options.valuesOnly !== undefined
        ? assertBool(options.valuesOnly, "valuesOnly", "cell")
        : false;
    const query = { dense };
    if (options.minRow !== undefined) {
      query.minRow = assertU32(options.minRow, "minRow", "cell");
    }
    if (options.maxRow !== undefined) {
      query.maxRow = assertU32(options.maxRow, "maxRow", "cell");
    }
    if (options.minCol !== undefined) {
      query.minCol = assertCol(options.minCol, "minCol", "cell");
    }
    if (options.maxCol !== undefined) {
      query.maxCol = assertCol(options.maxCol, "maxCol", "cell");
    }

    if (valuesOnly) {
      return wrapSync(() =>
        native.workbookSheetRowsValuesAt(this[NATIVE_HANDLE], this._index, query)
      );
    }

    const res = wrapSync(() =>
      native.workbookSheetRowsCellsAt(this[NATIVE_HANDLE], this._index, query)
    );
    if (dense) {
      const grid = new Array(res.rowCount);
      for (let r = 0; r < res.rowCount; r += 1) {
        grid[r] = new Array(res.colCount).fill(null);
      }
      for (const rawCell of res.cells) {
        const rIdx = rawCell.row - res.startRow;
        const cIdx = rawCell.col - res.startCol;
        if (rIdx >= 0 && rIdx < res.rowCount && cIdx >= 0 && cIdx < res.colCount) {
          grid[rIdx][cIdx] = new Cell(rawCell);
        }
      }
      return grid;
    }

    const grouped = [];
    let currentRow = -1;
    let bucket = null;
    for (const rawCell of res.cells) {
      const cell = new Cell(rawCell);
      if (cell.row !== currentRow) {
        currentRow = cell.row;
        bucket = [cell];
        grouped.push(bucket);
      } else {
        bucket.push(cell);
      }
    }
    return grouped;
  }

  toObjects(options) {
    if (options !== undefined && !isPlainObject(options)) {
      throw new RxlsError("toObjects options must be a plain object", {
        kind: "invalid_argument",
        location: "sheet",
      });
    }
    const opts = options || {};
    assertAllowedKeys(
      opts,
      SHEET_TO_OBJECTS_OPTION_KEYS,
      "toObjects options",
      "sheet"
    );
    const headerRow =
      opts.headerRow !== undefined
        ? assertU32(opts.headerRow, "headerRow", "sheet")
        : 0;
    const raw =
      opts.raw !== undefined ? assertBool(opts.raw, "raw", "sheet") : true;
    const duplicateHeaders =
      opts.duplicateHeaders !== undefined
        ? assertString(opts.duplicateHeaders, "duplicateHeaders", "sheet")
        : "suffix";
    let defval = null;
    if (opts.defval !== undefined) {
      if (opts.defval === null) {
        defval = null;
      } else if (
        typeof opts.defval === "string" ||
        typeof opts.defval === "boolean"
      ) {
        defval = opts.defval;
      } else if (typeof opts.defval === "number" && Number.isFinite(opts.defval)) {
        defval = opts.defval;
      } else {
        throw new RxlsError(
          "defval must be a string, finite number, boolean, or null",
          { kind: "invalid_argument", location: "sheet" }
        );
      }
    }

    const payload = wrapSync(() =>
      native.workbookSheetToObjectsDataAt(
        this[NATIVE_HANDLE],
        this._index,
        headerRow,
        raw,
        duplicateHeaders
      )
    );
    const { headers, rows } = payload;
    const colCount = headers.length;
    const out = new Array(rows.length);
    for (let i = 0; i < rows.length; i += 1) {
      const row = rows[i];
      /** @type {Record<string, string | number | boolean | null>} */
      const obj = {};
      for (let c = 0; c < colCount; c += 1) {
        const key = headers[c];
        const val = row[c];
        const resolved = val === null ? defval : val;
        if (key === "__proto__") {
          Object.defineProperty(obj, key, {
            value: resolved,
            writable: true,
            enumerable: true,
            configurable: true,
          });
        } else {
          obj[key] = resolved;
        }
      }
      out[i] = obj;
    }
    return out;
  }

  toJson(options) {
    return this.toObjects(options);
  }

  cell(rowOrAddress, col) {
    if (typeof rowOrAddress === "string") {
      if (col !== undefined) {
        throw new RxlsError(
          "cell() accepts either an A1 address string or (row, col) integers",
          { kind: "invalid_argument", location: "cell" }
        );
      }
      const raw = wrapSync(() =>
        native.workbookSheetCellA1At(
          this[NATIVE_HANDLE],
          this._index,
          rowOrAddress
        )
      );
      return raw ? new Cell(raw) : null;
    }
    const r = assertU32(rowOrAddress, "row", "cell");
    const c = assertCol(col, "col", "cell");
    const raw = wrapSync(() =>
      native.workbookSheetCellAt(this[NATIVE_HANDLE], this._index, r, c)
    );
    return raw ? new Cell(raw) : null;
  }

  range(a1Range) {
    assertString(a1Range, "a1Range", "cell");
    const res = wrapSync(() =>
      native.workbookSheetRangeAt(this[NATIVE_HANDLE], this._index, a1Range)
    );
    const grid = new Array(res.rowCount);
    for (let r = 0; r < res.rowCount; r += 1) {
      grid[r] = new Array(res.colCount).fill(null);
    }
    for (const rawCell of res.cells) {
      const rIdx = rawCell.row - res.startRow;
      const cIdx = rawCell.col - res.startCol;
      if (rIdx >= 0 && rIdx < res.rowCount && cIdx >= 0 && cIdx < res.colCount) {
        grid[rIdx][cIdx] = new Cell(rawCell);
      }
    }
    return grid;
  }

  [Symbol.iterator]() {
    return this.rows()[Symbol.iterator]();
  }

  comments() {
    const raw = wrapSync(() =>
      native.workbookSheetCommentsAt(this[NATIVE_HANDLE], this._index)
    );
    return raw.map((c) => ({
      row: c.row,
      col: c.col,
      text: c.text,
      author: c.author ?? null,
    }));
  }

  tables() {
    const raw = wrapSync(() =>
      native.workbookSheetTablesAt(this[NATIVE_HANDLE], this._index)
    );
    return raw.map((t) => ({
      name: t.name,
      range: [t.firstRow, t.firstCol, t.lastRow, t.lastCol],
      columns: t.columns,
      style: t.style ?? null,
    }));
  }

  columnWidths() {
    const raw = wrapSync(() =>
      native.workbookSheetColumnWidthsAt(this[NATIVE_HANDLE], this._index)
    );
    /** @type {Record<number, number>} */
    const out = {};
    for (const entry of raw) {
      out[entry.index] = entry.size;
    }
    return out;
  }

  rowHeights() {
    const raw = wrapSync(() =>
      native.workbookSheetRowHeightsAt(this[NATIVE_HANDLE], this._index)
    );
    /** @type {Record<number, number>} */
    const out = {};
    for (const entry of raw) {
      out[entry.index] = entry.size;
    }
    return out;
  }

  hiddenRows() {
    return wrapSync(() =>
      native.workbookSheetHiddenRowsAt(this[NATIVE_HANDLE], this._index)
    );
  }

  hiddenColumns() {
    return wrapSync(() =>
      native.workbookSheetHiddenColumnsAt(this[NATIVE_HANDLE], this._index)
    );
  }

  autofilterRange() {
    const raw = wrapSync(() =>
      native.workbookSheetAutofilterRangeAt(this[NATIVE_HANDLE], this._index)
    );
    return raw ? [raw.firstRow, raw.firstCol, raw.lastRow, raw.lastCol] : null;
  }

  tabColor() {
    return wrapSync(
      () => native.workbookSheetTabColorAt(this[NATIVE_HANDLE], this._index) ?? null
    );
  }

  mergedRanges() {
    const raw = wrapSync(() =>
      native.workbookSheetMergedRangesAt(this[NATIVE_HANDLE], this._index)
    );
    return raw.map((m) => [m.firstRow, m.firstCol, m.lastRow, m.lastCol]);
  }

  hyperlinks() {
    const raw = wrapSync(() =>
      native.workbookSheetHyperlinksAt(this[NATIVE_HANDLE], this._index)
    );
    return raw.map((h) => [h.row, h.col, h.target]);
  }

  text() {
    return wrapAsync(() =>
      native.workbookSheetTextAsync(this[NATIVE_HANDLE], this._index)
    );
  }

  textSync() {
    return wrapSync(() =>
      native.workbookSheetTextSync(this[NATIVE_HANDLE], this._index)
    );
  }

  toCsv(options) {
    return wrapAsync(() => {
      const callOpts = buildCsvCallOptions(options, { index: this._index });
      return native.workbookToCsvAsync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toCsvSync(options) {
    return wrapSync(() => {
      const callOpts = buildCsvCallOptions(options, { index: this._index });
      return native.workbookToCsvSync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toHtml(options) {
    return wrapAsync(() => {
      const callOpts = buildMarkupCallOptions(options, { index: this._index });
      return native.workbookToHtmlAsync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toHtmlSync(options) {
    return wrapSync(() => {
      const callOpts = buildMarkupCallOptions(options, { index: this._index });
      return native.workbookToHtmlSync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toMarkdown(options) {
    return wrapAsync(() => {
      const callOpts = buildMarkupCallOptions(options, { index: this._index });
      return native.workbookToMarkdownAsync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toMarkdownSync(options) {
    return wrapSync(() => {
      const callOpts = buildMarkupCallOptions(options, { index: this._index });
      return native.workbookToMarkdownSync(this[NATIVE_HANDLE], callOpts);
    });
  }

  write(row, col, value, format) {
    const r = assertU32(row, "row", "cell");
    const c = assertCol(col, "col", "cell");
    const input = normalizeCellWriteValue(value, {
      allowNull: false,
      location: "cell",
      getDate1904: () =>
        wrapSync(() => native.workbookDate1904(this[NATIVE_HANDLE])),
    });
    const spec = resolveFormatSpec(format);
    wrapSync(() =>
      native.workbookSheetWrite(this[NATIVE_HANDLE], this._index, r, c, input, spec)
    );
  }

  writeDate(row, col, serial, format) {
    const r = assertU32(row, "row", "cell");
    const c = assertCol(col, "col", "cell");
    const num = assertFiniteNumber(serial, "serial", "cell");
    const spec = resolveFormatSpec(format);
    wrapSync(() =>
      native.workbookSheetWrite(
        this[NATIVE_HANDLE],
        this._index,
        r,
        c,
        { kind: "date", number: num },
        spec
      )
    );
  }

  writeFormula(row, col, formula, cached, format) {
    const r = assertU32(row, "row", "cell");
    const c = assertCol(col, "col", "cell");
    assertString(formula, "formula", "cell");
    let cachedArg = cached;
    let formatArg = format;
    if (
      formatArg === undefined &&
      (cachedArg instanceof Format || isPlainObject(cachedArg))
    ) {
      formatArg = cachedArg;
      cachedArg = undefined;
    }
    const cachedInput =
      cachedArg === undefined || cachedArg === null
        ? undefined
        : normalizeCellScalar(cachedArg, { allowNull: false, location: "cell" });
    const spec = resolveFormatSpec(formatArg);
    wrapSync(() =>
      native.workbookSheetWriteFormula(
        this[NATIVE_HANDLE],
        this._index,
        r,
        c,
        formula,
        cachedInput,
        spec
      )
    );
  }

  writeRichText(row, col, runs, format) {
    const r = assertU32(row, "row", "cell");
    const c = assertCol(col, "col", "cell");
    if (!Array.isArray(runs)) {
      throw new RxlsError("runs must be an array of strings, [text, format] tuples, or { text, format } objects", {
        kind: "invalid_argument",
        location: "cell",
      });
    }
    const parsedRuns = runs.map((entry, idx) => {
      if (typeof entry === "string") {
        return { text: entry };
      }
      if (Array.isArray(entry) && entry.length >= 1 && entry.length <= 2) {
        assertString(entry[0], `runs[${idx}][0]`, "cell");
        return {
          text: entry[0],
          format: resolveFormatSpec(entry[1]),
        };
      }
      if (isPlainObject(entry) && typeof entry.text === "string") {
        return {
          text: entry.text,
          format: resolveFormatSpec(entry.format),
        };
      }
      throw new RxlsError(
        `runs[${idx}] must be a string, [text, Format?] tuple, or { text, format? } object`,
        { kind: "invalid_argument", location: "cell" }
      );
    });
    const spec = resolveFormatSpec(format);
    wrapSync(() =>
      native.workbookSheetWriteRichText(
        this[NATIVE_HANDLE],
        this._index,
        r,
        c,
        parsedRuns,
        spec
      )
    );
  }

  writeUrl(row, col, url, text, format) {
    const r = assertU32(row, "row", "cell");
    const c = assertCol(col, "col", "cell");
    assertString(url, "url", "cell");
    let textArg = text;
    let formatArg = format;
    if (
      formatArg === undefined &&
      (textArg instanceof Format || isPlainObject(textArg))
    ) {
      formatArg = textArg;
      textArg = undefined;
    }
    if (textArg !== undefined) {
      assertString(textArg, "text", "cell");
    }
    const spec = resolveFormatSpec(formatArg);
    wrapSync(() =>
      native.workbookSheetWriteUrl(
        this[NATIVE_HANDLE],
        this._index,
        r,
        c,
        url,
        textArg,
        spec
      )
    );
  }

  merge(firstRow, firstCol, lastRow, lastCol) {
    const r0 = assertU32(firstRow, "firstRow", "cell");
    const c0 = assertCol(firstCol, "firstCol", "cell");
    const r1 = assertU32(lastRow, "lastRow", "cell");
    const c1 = assertCol(lastCol, "lastCol", "cell");
    wrapSync(() =>
      native.workbookSheetMerge(this[NATIVE_HANDLE], this._index, r0, c0, r1, c1)
    );
  }

  mergeRange(firstRow, firstCol, lastRow, lastCol, value, format) {
    const r0 = assertU32(firstRow, "firstRow", "cell");
    const c0 = assertCol(firstCol, "firstCol", "cell");
    const r1 = assertU32(lastRow, "lastRow", "cell");
    const c1 = assertCol(lastCol, "lastCol", "cell");
    assertString(value, "value", "cell");
    const spec = resolveFormatSpec(format);
    wrapSync(() =>
      native.workbookSheetMergeRange(
        this[NATIVE_HANDLE],
        this._index,
        r0,
        c0,
        r1,
        c1,
        value,
        spec
      )
    );
  }

  setColumnWidth(col, width) {
    const c = assertCol(col, "col", "cell");
    const w = assertFiniteNumber(width, "width", "cell");
    wrapSync(() =>
      native.workbookSheetSetColumnWidth(this[NATIVE_HANDLE], this._index, c, w)
    );
  }

  setRowHeight(row, points) {
    const r = assertU32(row, "row", "cell");
    const pt = assertFiniteNumber(points, "points", "cell");
    wrapSync(() =>
      native.workbookSheetSetRowHeight(this[NATIVE_HANDLE], this._index, r, pt)
    );
  }

  freezePanes(row, col) {
    const r = assertU32(row, "row", "cell");
    const c = assertCol(col, "col", "cell");
    wrapSync(() =>
      native.workbookSheetFreezePanes(this[NATIVE_HANDLE], this._index, r, c)
    );
  }

  setAutofilter(firstRow, firstCol, lastRow, lastCol) {
    const r0 = assertU32(firstRow, "firstRow", "cell");
    const c0 = assertCol(firstCol, "firstCol", "cell");
    const r1 = assertU32(lastRow, "lastRow", "cell");
    const c1 = assertCol(lastCol, "lastCol", "cell");
    wrapSync(() =>
      native.workbookSheetSetAutofilter(
        this[NATIVE_HANDLE],
        this._index,
        r0,
        c0,
        r1,
        c1
      )
    );
  }

  hide() {
    wrapSync(() => native.workbookSheetHide(this[NATIVE_HANDLE], this._index));
  }

  hideVery() {
    wrapSync(() => native.workbookSheetHideVery(this[NATIVE_HANDLE], this._index));
  }

  setTabColor(color) {
    const parsed = normalizeColor(color, "color");
    wrapSync(() =>
      native.workbookSheetSetTabColor(
        this[NATIVE_HANDLE],
        this._index,
        parsed.hex,
        parsed.rgb
      )
    );
  }

  setAutofit() {
    wrapSync(() => native.workbookSheetSetAutofit(this[NATIVE_HANDLE], this._index));
  }
}

/**
 * Workbook model supporting structured reading, export, and styled `.xlsx` authoring.
 */
class Workbook {
  constructor(nativeHandle) {
    this[NATIVE_HANDLE] = nativeHandle;
  }

  get format() {
    return wrapSync(() => native.workbookFormat(this[NATIVE_HANDLE]));
  }

  get truncated() {
    return wrapSync(() => native.workbookTruncated(this[NATIVE_HANDLE]));
  }

  get date1904() {
    return wrapSync(() => native.workbookDate1904(this[NATIVE_HANDLE]));
  }

  sheetNames() {
    return wrapSync(() => native.workbookSheetNames(this[NATIVE_HANDLE]));
  }

  sheets() {
    const count = wrapSync(() => native.workbookSheetCount(this[NATIVE_HANDLE]));
    const out = [];
    for (let i = 0; i < count; i += 1) {
      out.push(new Sheet(this[NATIVE_HANDLE], i));
    }
    return out;
  }

  sheet(selector) {
    const sel = assertSheetSelector(selector, { allowUndefined: false });
    const index = wrapSync(() =>
      native.workbookResolveSheetIndex(this[NATIVE_HANDLE], sel)
    );
    return new Sheet(this[NATIVE_HANDLE], index);
  }

  [Symbol.iterator]() {
    return this.sheets()[Symbol.iterator]();
  }

  text() {
    return wrapAsync(() => native.workbookTextAsync(this[NATIVE_HANDLE]));
  }

  textSync() {
    return wrapSync(() => native.workbookTextSync(this[NATIVE_HANDLE]));
  }

  reportJson() {
    return wrapAsync(() => native.workbookReportJsonAsync(this[NATIVE_HANDLE]));
  }

  reportJsonSync() {
    return wrapSync(() => native.workbookReportJsonSync(this[NATIVE_HANDLE]));
  }

  async report() {
    const raw = await this.reportJson();
    return JSON.parse(raw);
  }

  reportSync() {
    return JSON.parse(this.reportJsonSync());
  }

  properties() {
    const raw = wrapSync(() => native.workbookProperties(this[NATIVE_HANDLE]));
    return toDocProperties(raw);
  }

  setProperties(patch) {
    const normalized = normalizeDocPropertiesPatch(patch, "workbook");
    wrapSync(() => native.workbookSetProperties(this[NATIVE_HANDLE], normalized));
  }

  definedNames() {
    const raw = wrapSync(() => native.workbookDefinedNames(this[NATIVE_HANDLE]));
    return raw.map((d) => [d.name, d.refersTo]);
  }

  localDefinedNames() {
    const raw = wrapSync(() =>
      native.workbookLocalDefinedNames(this[NATIVE_HANDLE])
    );
    return raw.map((d) => [d.sheet, d.name, d.refersTo]);
  }

  tableNames() {
    return wrapSync(() => native.workbookTableNames(this[NATIVE_HANDLE]));
  }

  evaluateCell(sheetName, row, col) {
    assertString(sheetName, "sheetName", "workbook");
    const r = assertU32(row, "row", "cell");
    const c = assertCol(col, "col", "cell");
    const res = wrapSync(() =>
      native.workbookEvaluateCell(this[NATIVE_HANDLE], sheetName, r, c)
    );
    return formatFormulaEvaluation(res);
  }

  evaluateCells(targets) {
    if (!Array.isArray(targets)) {
      throw new RxlsError(
        "targets must be an array of [sheetName, row, col] tuples",
        { kind: "invalid_argument", location: "workbook" }
      );
    }
    const converted = targets.map((entry, idx) => {
      if (!Array.isArray(entry) || entry.length !== 3) {
        throw new RxlsError(
          `targets[${idx}] must be a [sheetName, row, col] tuple`,
          { kind: "invalid_argument", location: "workbook" }
        );
      }
      assertString(entry[0], `targets[${idx}][0]`, "workbook");
      const r = assertU32(entry[1], `targets[${idx}][1]`, "cell");
      const c = assertCol(entry[2], `targets[${idx}][2]`, "cell");
      return { sheet: entry[0], row: r, col: c };
    });
    const results = wrapSync(() =>
      native.workbookEvaluateCells(this[NATIVE_HANDLE], converted)
    );
    return results.map(formatFormulaEvaluation);
  }

  toCsv(options) {
    return wrapAsync(() => {
      const callOpts = buildCsvCallOptions(options, null);
      return native.workbookToCsvAsync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toCsvSync(options) {
    return wrapSync(() => {
      const callOpts = buildCsvCallOptions(options, null);
      return native.workbookToCsvSync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toHtml(options) {
    return wrapAsync(() => {
      const callOpts = buildMarkupCallOptions(options, null);
      return native.workbookToHtmlAsync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toHtmlSync(options) {
    return wrapSync(() => {
      const callOpts = buildMarkupCallOptions(options, null);
      return native.workbookToHtmlSync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toMarkdown(options) {
    return wrapAsync(() => {
      const callOpts = buildMarkupCallOptions(options, null);
      return native.workbookToMarkdownAsync(this[NATIVE_HANDLE], callOpts);
    });
  }

  toMarkdownSync(options) {
    return wrapSync(() => {
      const callOpts = buildMarkupCallOptions(options, null);
      return native.workbookToMarkdownSync(this[NATIVE_HANDLE], callOpts);
    });
  }

  addSheet(name) {
    assertString(name, "name", "workbook");
    const index = wrapSync(() => native.workbookAddSheet(this[NATIVE_HANDLE], name));
    return new Sheet(this[NATIVE_HANDLE], index);
  }

  defineName(name, refersTo) {
    assertString(name, "name", "workbook");
    assertString(refersTo, "refersTo", "workbook");
    wrapSync(() =>
      native.workbookDefineName(this[NATIVE_HANDLE], name, refersTo)
    );
  }

  defineLocalName(sheet, name, refersTo) {
    assertString(sheet, "sheet", "workbook");
    assertString(name, "name", "workbook");
    assertString(refersTo, "refersTo", "workbook");
    wrapSync(() =>
      native.workbookDefineLocalName(this[NATIVE_HANDLE], sheet, name, refersTo)
    );
  }

  setActiveSheet(index) {
    const idx = assertU32(index, "index", "sheet_index");
    wrapSync(() => native.workbookSetActiveSheet(this[NATIVE_HANDLE], idx));
  }

  toXlsx() {
    return wrapAsync(() => native.workbookToXlsxAsync(this[NATIVE_HANDLE]));
  }

  toXlsxSync() {
    return wrapSync(() => native.workbookToXlsxSync(this[NATIVE_HANDLE]));
  }

  toXlsxChecked() {
    return wrapAsync(() => native.workbookToXlsxCheckedAsync(this[NATIVE_HANDLE]));
  }

  toXlsxCheckedSync() {
    return wrapSync(() => native.workbookToXlsxCheckedSync(this[NATIVE_HANDLE]));
  }

  saveXlsx(filePath, options) {
    return wrapAsync(() => {
      const dest = assertPath(filePath, "saveXlsx");
      const { checked, overwrite } = parseSaveXlsxOptions(options);
      return native.workbookSaveXlsxAsync(
        this[NATIVE_HANDLE],
        dest,
        checked,
        overwrite
      );
    });
  }

  saveXlsxSync(filePath, options) {
    return wrapSync(() => {
      const dest = assertPath(filePath, "saveXlsxSync");
      const { checked, overwrite } = parseSaveXlsxOptions(options);
      return native.workbookSaveXlsxSync(
        this[NATIVE_HANDLE],
        dest,
        checked,
        overwrite
      );
    });
  }
}

/**
 * Lossless package-preserving editor for `.xlsx` and `.xlsm` workbooks.
 */
class Spreadsheet {
  constructor(nativeHandle) {
    this[NATIVE_HANDLE] = nativeHandle;
    this[TX_TOKEN] = undefined;
    this[TX_STATE] = { activeTxId: null };
  }

  _createTransactionHandle(txId) {
    const handle = Object.create(Spreadsheet.prototype);
    handle[NATIVE_HANDLE] = this[NATIVE_HANDLE];
    handle[TX_TOKEN] = txId;
    handle[TX_STATE] = this[TX_STATE];
    return handle;
  }

  _assertHandleUsable() {
    const token = this[TX_TOKEN];
    const state = this[TX_STATE];
    if (token !== undefined && state.activeTxId !== token) {
      throw new RxlsError(
        "transaction handle has expired or is no longer active",
        { kind: "invalid_argument", location: "edit" }
      );
    }
  }

  _assertCanMutate() {
    const token = this[TX_TOKEN];
    const state = this[TX_STATE];
    if (token !== undefined) {
      if (state.activeTxId !== token) {
        throw new RxlsError(
          "transaction handle has expired or is no longer active",
          { kind: "invalid_argument", location: "edit" }
        );
      }
      return;
    }
    if (state.activeTxId !== null) {
      throw new RxlsError(
        "cannot mutate Spreadsheet directly while a transaction is active; use the transaction handle",
        { kind: "invalid_argument", location: "edit" }
      );
    }
  }

  _assertCanSave() {
    const token = this[TX_TOKEN];
    const state = this[TX_STATE];
    if (token !== undefined) {
      throw new RxlsError(
        state.activeTxId === token
          ? "cannot save while a transaction is active; commit the transaction first"
          : "transaction handle has expired or is no longer active",
        { kind: "invalid_argument", location: "edit" }
      );
    }
    if (state.activeTxId !== null) {
      throw new RxlsError(
        "cannot save while a transaction is active; commit the transaction first",
        { kind: "invalid_argument", location: "edit" }
      );
    }
  }

  get format() {
    this._assertHandleUsable();
    return wrapSync(() => native.spreadsheetFormat(this[NATIVE_HANDLE]));
  }

  get canEdit() {
    this._assertHandleUsable();
    return wrapSync(() => native.spreadsheetCanEdit(this[NATIVE_HANDLE]));
  }

  get readOnlyReason() {
    this._assertHandleUsable();
    return wrapSync(
      () => native.spreadsheetReadOnlyReason(this[NATIVE_HANDLE]) ?? null
    );
  }

  editCapability() {
    this._assertHandleUsable();
    return wrapSync(() => native.spreadsheetEditCapability(this[NATIVE_HANDLE]));
  }

  editedParts() {
    this._assertHandleUsable();
    return wrapSync(() => native.spreadsheetEditedParts(this[NATIVE_HANDLE]));
  }

  /**
   * Return the pre-edit `Workbook` snapshot captured when this `Spreadsheet` was opened.
   *
   * Mutations made via `setCell()` and other edit methods are staged in the
   * retained OOXML package and are not applied in-place to this snapshot; call
   * `save()` and reopen to inspect edited values.
   */
  workbook() {
    this._assertHandleUsable();
    const wbHandle = wrapSync(() => native.spreadsheetWorkbook(this[NATIVE_HANDLE]));
    return new Workbook(wbHandle);
  }

  setCell(sheetName, row, col, value) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    if (value === null || value === undefined) {
      throw new RxlsError(
        "setCell does not accept null/undefined; use clearCell to clear a cell value",
        { kind: "invalid_argument", location: "edit", sheet: sheetName, row: r, col: c }
      );
    }
    const input = normalizeCellWriteValue(value, {
      allowNull: false,
      location: "edit",
      getDate1904: () =>
        wrapSync(() => native.spreadsheetDate1904(this[NATIVE_HANDLE])),
    });
    wrapSync(() =>
      native.spreadsheetSetCell(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        input,
        this[TX_TOKEN]
      )
    );
  }

  setCellDate(sheetName, row, col, serial) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    const num = assertFiniteNumber(serial, "serial", "edit");
    wrapSync(() =>
      native.spreadsheetSetCell(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        { kind: "date", number: num },
        this[TX_TOKEN]
      )
    );
  }

  setCellError(sheetName, row, col, error) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    assertString(error, "error", "edit");
    wrapSync(() =>
      native.spreadsheetSetCell(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        { kind: "error", text: error },
        this[TX_TOKEN]
      )
    );
  }

  setCellRange(sheetName, startRow, startCol, values) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(startRow, "startRow", "edit");
    const c = assertCol(startCol, "startCol", "edit");
    if (!Array.isArray(values)) {
      throw new RxlsError("values must be a 2D array", {
        kind: "invalid_argument",
        location: "edit",
      });
    }
    let cachedDate1904;
    const getDate1904 = () => {
      if (cachedDate1904 === undefined) {
        cachedDate1904 = wrapSync(() =>
          native.spreadsheetDate1904(this[NATIVE_HANDLE])
        );
      }
      return cachedDate1904;
    };
    const grid = values.map((rowArr, rIdx) => {
      if (!Array.isArray(rowArr)) {
        throw new RxlsError(`values[${rIdx}] must be an array`, {
          kind: "invalid_argument",
          location: "edit",
        });
      }
      return rowArr.map((cellVal) =>
        normalizeCellWriteValue(cellVal, {
          allowNull: true,
          location: "edit",
          getDate1904,
        })
      );
    });
    wrapSync(() =>
      native.spreadsheetSetCellRange(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        grid,
        this[TX_TOKEN]
      )
    );
  }

  setFormula(sheetName, row, col, formula, cached) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    assertString(formula, "formula", "edit");
    const cachedInput =
      cached === undefined || cached === null
        ? undefined
        : normalizeCellScalar(cached, { allowNull: false, location: "edit" });
    wrapSync(() =>
      native.spreadsheetSetFormula(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        formula,
        cachedInput,
        this[TX_TOKEN]
      )
    );
  }

  setFormulaCachedValues(updates) {
    this._assertCanMutate();
    if (!Array.isArray(updates)) {
      throw new RxlsError(
        "updates must be an array of [sheetName, row, col, value] tuples",
        { kind: "invalid_argument", location: "edit" }
      );
    }
    const converted = updates.map((entry, idx) => {
      if (!Array.isArray(entry) || entry.length !== 4) {
        throw new RxlsError(
          `updates[${idx}] must be a [sheetName, row, col, value] tuple`,
          { kind: "invalid_argument", location: "edit" }
        );
      }
      assertString(entry[0], `updates[${idx}][0]`, "edit");
      const r = assertU32(entry[1], `updates[${idx}][1]`, "edit");
      const c = assertCol(entry[2], `updates[${idx}][2]`, "edit");
      const v = normalizeCellScalar(entry[3], { allowNull: false, location: "edit" });
      return { sheet: entry[0], row: r, col: c, value: v };
    });
    wrapSync(() =>
      native.spreadsheetSetFormulaCachedValues(
        this[NATIVE_HANDLE],
        converted,
        this[TX_TOKEN]
      )
    );
  }

  clearCell(sheetName, row, col) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    wrapSync(() =>
      native.spreadsheetClearCell(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        this[TX_TOKEN]
      )
    );
  }

  clearRange(sheetName, startRow, startCol, endRow, endCol) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r0 = assertU32(startRow, "startRow", "edit");
    const c0 = assertCol(startCol, "startCol", "edit");
    const r1 = assertU32(endRow, "endRow", "edit");
    const c1 = assertCol(endCol, "endCol", "edit");
    wrapSync(() =>
      native.spreadsheetClearRange(
        this[NATIVE_HANDLE],
        sheetName,
        r0,
        c0,
        r1,
        c1,
        this[TX_TOKEN]
      )
    );
  }

  appendRow(sheetName, values) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    if (!Array.isArray(values)) {
      throw new RxlsError("values must be an array of scalar cell values", {
        kind: "invalid_argument",
        location: "edit",
      });
    }
    let cachedDate1904;
    const getDate1904 = () => {
      if (cachedDate1904 === undefined) {
        cachedDate1904 = wrapSync(() =>
          native.spreadsheetDate1904(this[NATIVE_HANDLE])
        );
      }
      return cachedDate1904;
    };
    const cells = values.map((v) =>
      normalizeCellWriteValue(v, {
        allowNull: false,
        location: "edit",
        getDate1904,
      })
    );
    return wrapSync(() =>
      native.spreadsheetAppendRow(
        this[NATIVE_HANDLE],
        sheetName,
        cells,
        this[TX_TOKEN]
      )
    );
  }

  mergeCells(sheetName, firstRow, firstCol, lastRow, lastCol) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r0 = assertU32(firstRow, "firstRow", "edit");
    const c0 = assertCol(firstCol, "firstCol", "edit");
    const r1 = assertU32(lastRow, "lastRow", "edit");
    const c1 = assertCol(lastCol, "lastCol", "edit");
    wrapSync(() =>
      native.spreadsheetMergeCells(
        this[NATIVE_HANDLE],
        sheetName,
        r0,
        c0,
        r1,
        c1,
        this[TX_TOKEN]
      )
    );
  }

  unmergeCells(sheetName, firstRow, firstCol, lastRow, lastCol) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r0 = assertU32(firstRow, "firstRow", "edit");
    const c0 = assertCol(firstCol, "firstCol", "edit");
    const r1 = assertU32(lastRow, "lastRow", "edit");
    const c1 = assertCol(lastCol, "lastCol", "edit");
    wrapSync(() =>
      native.spreadsheetUnmergeCells(
        this[NATIVE_HANDLE],
        sheetName,
        r0,
        c0,
        r1,
        c1,
        this[TX_TOKEN]
      )
    );
  }

  setRowHeight(sheetName, row, points) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const pt = assertFiniteNumber(points, "points", "edit");
    wrapSync(() =>
      native.spreadsheetSetRowHeight(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        pt,
        this[TX_TOKEN]
      )
    );
  }

  setRowHidden(sheetName, row, hidden) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const h = assertBool(hidden, "hidden", "edit");
    wrapSync(() =>
      native.spreadsheetSetRowHidden(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        h,
        this[TX_TOKEN]
      )
    );
  }

  setColumnWidth(sheetName, col, width) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const c = assertCol(col, "col", "edit");
    const w = assertFiniteNumber(width, "width", "edit");
    wrapSync(() =>
      native.spreadsheetSetColumnWidth(
        this[NATIVE_HANDLE],
        sheetName,
        c,
        w,
        this[TX_TOKEN]
      )
    );
  }

  setColumnHidden(sheetName, col, hidden) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const c = assertCol(col, "col", "edit");
    const h = assertBool(hidden, "hidden", "edit");
    wrapSync(() =>
      native.spreadsheetSetColumnHidden(
        this[NATIVE_HANDLE],
        sheetName,
        c,
        h,
        this[TX_TOKEN]
      )
    );
  }

  setFreezePanes(sheetName, row, col) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    wrapSync(() =>
      native.spreadsheetSetFreezePanes(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        this[TX_TOKEN]
      )
    );
  }

  clearFreezePanes(sheetName) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    wrapSync(() =>
      native.spreadsheetClearFreezePanes(
        this[NATIVE_HANDLE],
        sheetName,
        this[TX_TOKEN]
      )
    );
  }

  renameSheet(oldName, newName) {
    this._assertCanMutate();
    assertString(oldName, "oldName", "edit");
    assertString(newName, "newName", "edit");
    wrapSync(() =>
      native.spreadsheetRenameSheet(
        this[NATIVE_HANDLE],
        oldName,
        newName,
        this[TX_TOKEN]
      )
    );
  }

  addSheet(name) {
    this._assertCanMutate();
    assertString(name, "name", "edit");
    wrapSync(() =>
      native.spreadsheetAddSheet(this[NATIVE_HANDLE], name, this[TX_TOKEN])
    );
  }

  deleteSheet(name) {
    this._assertCanMutate();
    assertString(name, "name", "edit");
    wrapSync(() =>
      native.spreadsheetDeleteSheet(this[NATIVE_HANDLE], name, this[TX_TOKEN])
    );
  }

  setSheetVisibility(sheetName, visible) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    assertString(visible, "visible", "edit");
    wrapSync(() =>
      native.spreadsheetSetSheetVisibility(
        this[NATIVE_HANDLE],
        sheetName,
        visible,
        this[TX_TOKEN]
      )
    );
  }

  setActiveSheet(sheetName) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    wrapSync(() =>
      native.spreadsheetSetActiveSheet(
        this[NATIVE_HANDLE],
        sheetName,
        this[TX_TOKEN]
      )
    );
  }

  setDefinedName(name, refersTo) {
    this._assertCanMutate();
    assertString(name, "name", "edit");
    assertString(refersTo, "refersTo", "edit");
    wrapSync(() =>
      native.spreadsheetSetDefinedName(
        this[NATIVE_HANDLE],
        name,
        refersTo,
        this[TX_TOKEN]
      )
    );
  }

  setComment(sheetName, row, col, text, author) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    assertString(text, "text", "edit");
    let authorArg;
    if (author !== undefined && author !== null) {
      authorArg = assertString(author, "author", "edit");
    }
    wrapSync(() =>
      native.spreadsheetSetComment(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        text,
        authorArg,
        this[TX_TOKEN]
      )
    );
  }

  deleteComment(sheetName, row, col) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    wrapSync(() =>
      native.spreadsheetDeleteComment(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        this[TX_TOKEN]
      )
    );
  }

  setExternalHyperlink(sheetName, row, col, target) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    assertString(target, "target", "edit");
    wrapSync(() =>
      native.spreadsheetSetExternalHyperlink(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        target,
        this[TX_TOKEN]
      )
    );
  }

  setInternalHyperlink(sheetName, row, col, location) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    assertString(location, "location", "edit");
    wrapSync(() =>
      native.spreadsheetSetInternalHyperlink(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        location,
        this[TX_TOKEN]
      )
    );
  }

  deleteHyperlink(sheetName, row, col) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const r = assertU32(row, "row", "edit");
    const c = assertCol(col, "col", "edit");
    wrapSync(() =>
      native.spreadsheetDeleteHyperlink(
        this[NATIVE_HANDLE],
        sheetName,
        r,
        c,
        this[TX_TOKEN]
      )
    );
  }

  setSheetTabColor(sheetName, color) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    const parsed = normalizeColor(color, "color");
    wrapSync(() =>
      native.spreadsheetSetSheetTabColor(
        this[NATIVE_HANDLE],
        sheetName,
        parsed.hex,
        parsed.rgb,
        this[TX_TOKEN]
      )
    );
  }

  setPrintArea(sheetName, area) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    if (area === null || area === undefined) {
      wrapSync(() =>
        native.spreadsheetSetPrintArea(
          this[NATIVE_HANDLE],
          sheetName,
          true,
          undefined,
          undefined,
          this[TX_TOKEN]
        )
      );
      return;
    }
    const { a1, coords } = parseRangeArgForEdit(area, "area");
    wrapSync(() =>
      native.spreadsheetSetPrintArea(
        this[NATIVE_HANDLE],
        sheetName,
        false,
        a1,
        coords,
        this[TX_TOKEN]
      )
    );
  }

  setTableRange(sheetName, tableName, range) {
    this._assertCanMutate();
    assertString(sheetName, "sheetName", "edit");
    assertString(tableName, "tableName", "edit");
    const { a1, coords } = parseRangeArgForEdit(range, "range");
    wrapSync(() =>
      native.spreadsheetSetTableRange(
        this[NATIVE_HANDLE],
        sheetName,
        tableName,
        a1,
        coords,
        this[TX_TOKEN]
      )
    );
  }

  setDocumentProperties(patch) {
    this._assertCanMutate();
    const normalized = normalizeDocPropertiesPatch(patch, "edit");
    wrapSync(() =>
      native.spreadsheetSetDocumentProperties(
        this[NATIVE_HANDLE],
        normalized,
        this[TX_TOKEN]
      )
    );
  }

  /**
   * Execute an atomic edit transaction (supports both sync and async callbacks).
   *
   * Automatically rolls back if `fn` throws or returns a rejected Promise,
   * rejects nested/concurrent transactions, blocks external edits on the parent
   * `Spreadsheet` while active, invalidates the `tx` handle upon settlement,
   * and blocks `save()`/`saveTo()` while active.
   */
  async transaction(fn) {
    if (this[TX_TOKEN] !== undefined) {
      throw new RxlsError(
        this[TX_STATE].activeTxId === this[TX_TOKEN]
          ? "nested or concurrent transactions are not supported on the same Spreadsheet"
          : "transaction handle has expired or is no longer active",
        { kind: "invalid_argument", location: "edit" }
      );
    }
    if (typeof fn !== "function") {
      throw new RxlsError("transaction expects a callback function", {
        kind: "invalid_argument",
        location: "edit",
      });
    }
    const txId = wrapSync(() =>
      native.spreadsheetBeginTransaction(this[NATIVE_HANDLE])
    );
    this[TX_STATE].activeTxId = txId;
    const txHandle = this._createTransactionHandle(txId);
    let settled = false;
    try {
      const result = await fn(txHandle);
      await wrapAsync(() =>
        native.spreadsheetCommitTransactionAsync(this[NATIVE_HANDLE], txId)
      );
      settled = true;
      this[TX_STATE].activeTxId = null;
      return result;
    } catch (err) {
      if (!settled) {
        try {
          native.spreadsheetRollbackTransaction(this[NATIVE_HANDLE], txId);
        } catch {
          // Preserve original error.
        }
        this[TX_STATE].activeTxId = null;
      }
      throw err;
    }
  }

  /**
   * Execute a synchronous atomic edit transaction.
   *
   * Rolls back and throws `RxlsError(kind: "invalid_argument")` if the callback
   * returns a Promise/thenable.
   */
  transactionSync(fn) {
    if (this[TX_TOKEN] !== undefined) {
      throw new RxlsError(
        this[TX_STATE].activeTxId === this[TX_TOKEN]
          ? "nested or concurrent transactions are not supported on the same Spreadsheet"
          : "transaction handle has expired or is no longer active",
        { kind: "invalid_argument", location: "edit" }
      );
    }
    if (typeof fn !== "function") {
      throw new RxlsError("transactionSync expects a callback function", {
        kind: "invalid_argument",
        location: "edit",
      });
    }
    const txId = wrapSync(() =>
      native.spreadsheetBeginTransaction(this[NATIVE_HANDLE])
    );
    this[TX_STATE].activeTxId = txId;
    const txHandle = this._createTransactionHandle(txId);
    let settled = false;
    try {
      const result = fn(txHandle);
      if (
        result !== null &&
        (typeof result === "object" || typeof result === "function") &&
        typeof result.then === "function"
      ) {
        throw new RxlsError(
          "transactionSync callback returned a Promise; use async spreadsheet.transaction() instead",
          { kind: "invalid_argument", location: "edit" }
        );
      }
      wrapSync(() =>
        native.spreadsheetCommitTransactionSync(this[NATIVE_HANDLE], txId)
      );
      settled = true;
      this[TX_STATE].activeTxId = null;
      return result;
    } catch (err) {
      if (!settled) {
        try {
          native.spreadsheetRollbackTransaction(this[NATIVE_HANDLE], txId);
        } catch {
          // Preserve original error.
        }
        this[TX_STATE].activeTxId = null;
      }
      throw err;
    }
  }

  save() {
    return wrapAsync(() => {
      this._assertCanSave();
      return native.spreadsheetSaveAsync(this[NATIVE_HANDLE]);
    });
  }

  saveSync() {
    return wrapSync(() => {
      this._assertCanSave();
      return native.spreadsheetSaveSync(this[NATIVE_HANDLE]);
    });
  }

  saveTo(filePath, options) {
    return wrapAsync(() => {
      this._assertCanSave();
      const dest = assertPath(filePath, "saveTo");
      const { overwrite } = parseSaveToOptions(options);
      return native.spreadsheetSaveToAsync(this[NATIVE_HANDLE], dest, overwrite);
    });
  }

  saveToSync(filePath, options) {
    return wrapSync(() => {
      this._assertCanSave();
      const dest = assertPath(filePath, "saveToSync");
      const { overwrite } = parseSaveToOptions(options);
      return native.spreadsheetSaveToSync(this[NATIVE_HANDLE], dest, overwrite);
    });
  }
}

function parseReadWorksheetCellsArgs(first, second) {
  let selector = { index: 0 };
  let limit;
  if (first === undefined) {
    return { selector, limit };
  }
  if (isPlainObject(first)) {
    if (second !== undefined) {
      throw new RxlsError(
        "readWorksheetCells accepts either (options) or (sheet, options)",
        { kind: "invalid_argument", location: "options" }
      );
    }
    assertAllowedKeys(
      first,
      READER_CELLS_OPTION_KEYS,
      "readWorksheetCells options",
      "options"
    );
    selector = resolveSelectorFromOptions(first);
    if (first.limit !== undefined) {
      limit = assertNonNegSafeInt(first.limit, "limit", "options");
    }
    return { selector, limit };
  }
  // Treat first argument as a sheet selector (`number | string`), strictly validated.
  selector = assertSheetSelector(first, { allowUndefined: false });
  if (second !== undefined) {
    if (!isPlainObject(second)) {
      throw new RxlsError("readWorksheetCells options must be a plain object", {
        kind: "invalid_argument",
        location: "options",
      });
    }
    assertAllowedKeys(
      second,
      READER_CELLS_LIMIT_ONLY_KEYS,
      "readWorksheetCells options",
      "options"
    );
    if (second.limit !== undefined) {
      limit = assertNonNegSafeInt(second.limit, "limit", "options");
    }
  }
  return { selector, limit };
}

/**
 * Lazy streaming workbook reader for `.xlsx` and `.xlsb` files.
 *
 * Call `close()` (or use `Symbol.dispose` on runtimes with explicit resource
 * management) to deterministically release the underlying OS file handle.
 * Subsequent reads after `close()` fail closed with
 * `RxlsError(kind: "invalid_argument")`.
 */
class WorkbookReader {
  constructor(nativeHandle) {
    this[NATIVE_HANDLE] = nativeHandle;
  }

  /**
   * Deterministically close the reader and release its underlying file handle.
   *
   * Idempotent on repeated calls. Subsequent reads after `close()` fail closed
   * with `RxlsError(kind: "invalid_argument")`.
   */
  close() {
    wrapSync(() => native.readerClose(this[NATIVE_HANDLE]));
  }

  get date1904() {
    return wrapSync(() => native.readerDate1904(this[NATIVE_HANDLE]));
  }

  get inflatedBytesUsed() {
    return wrapSync(() => native.readerInflatedBytesUsed(this[NATIVE_HANDLE]));
  }

  get remainingInflatedBytes() {
    return wrapSync(() =>
      native.readerRemainingInflatedBytes(this[NATIVE_HANDLE])
    );
  }

  sheetNames() {
    return wrapSync(() => native.readerSheetNames(this[NATIVE_HANDLE]));
  }

  sheetMetadata() {
    return wrapSync(() => native.readerSheetMetadata(this[NATIVE_HANDLE]));
  }

  readWorksheetCells(first, second) {
    return wrapAsync(async () => {
      const { selector, limit } = parseReadWorksheetCellsArgs(first, second);
      const raw = await native.readerReadWorksheetCellsAsync(
        this[NATIVE_HANDLE],
        selector,
        limit
      );
      return raw.map((c) => new Cell(c));
    });
  }

  readWorksheetCellsSync(first, second) {
    return wrapSync(() => {
      const { selector, limit } = parseReadWorksheetCellsArgs(first, second);
      const raw = native.readerReadWorksheetCellsSync(
        this[NATIVE_HANDLE],
        selector,
        limit
      );
      return raw.map((c) => new Cell(c));
    });
  }
}

if (typeof Symbol.dispose === "symbol") {
  WorkbookReader.prototype[Symbol.dispose] = function dispose() {
    this.close();
  };
}

// ---------- Top-level functions ----------

async function open(data, options) {
  return wrapAsync(async () => {
    const bytes = assertBytes(data, "open");
    const opts = normalizeOpenOptions(options);
    const handle = await native.openAsync(bytes, opts);
    return new Workbook(handle);
  });
}

function openSync(data, options) {
  return wrapSync(() => {
    const bytes = assertBytes(data, "openSync");
    const opts = normalizeOpenOptions(options);
    return new Workbook(native.openSync(bytes, opts));
  });
}

async function openPath(filePath, options) {
  return wrapAsync(async () => {
    const resolved = assertPath(filePath, "openPath");
    const opts = normalizeOpenOptions(options);
    const handle = await native.openPathAsync(resolved, opts);
    return new Workbook(handle);
  });
}

function openPathSync(filePath, options) {
  return wrapSync(() => {
    const resolved = assertPath(filePath, "openPathSync");
    const opts = normalizeOpenOptions(options);
    return new Workbook(native.openPathSync(resolved, opts));
  });
}

async function extractText(data, options) {
  return wrapAsync(async () => {
    const bytes = assertBytes(data, "extractText");
    const opts = normalizeOpenOptions(options);
    return await native.extractTextAsync(bytes, opts);
  });
}

function extractTextSync(data, options) {
  return wrapSync(() => {
    const bytes = assertBytes(data, "extractTextSync");
    const opts = normalizeOpenOptions(options);
    return native.extractTextSync(bytes, opts);
  });
}

async function extractTextPath(filePath, options) {
  return wrapAsync(async () => {
    const resolved = assertPath(filePath, "extractTextPath");
    const opts = normalizeOpenOptions(options);
    return await native.extractTextPathAsync(resolved, opts);
  });
}

function extractTextPathSync(filePath, options) {
  return wrapSync(() => {
    const resolved = assertPath(filePath, "extractTextPathSync");
    const opts = normalizeOpenOptions(options);
    return native.extractTextPathSync(resolved, opts);
  });
}

function excelSerialToDatetime(serial, date1904) {
  return excelSerialToDatetimeImpl(serial, date1904);
}

function dateToExcelSerial(date, date1904) {
  return dateToExcelSerialImpl(date, date1904);
}

async function openEditable(data, options) {
  return wrapAsync(async () => {
    const bytes = assertBytes(data, "openEditable");
    const opts = normalizeOpenOptions(options);
    const handle = await native.openEditableAsync(bytes, opts);
    return new Spreadsheet(handle);
  });
}

function openEditableSync(data, options) {
  return wrapSync(() => {
    const bytes = assertBytes(data, "openEditableSync");
    const opts = normalizeOpenOptions(options);
    return new Spreadsheet(native.openEditableSync(bytes, opts));
  });
}

async function openEditablePath(filePath, options) {
  return wrapAsync(async () => {
    const resolved = assertPath(filePath, "openEditablePath");
    const opts = normalizeOpenOptions(options);
    const handle = await native.openEditablePathAsync(resolved, opts);
    return new Spreadsheet(handle);
  });
}

function openEditablePathSync(filePath, options) {
  return wrapSync(() => {
    const resolved = assertPath(filePath, "openEditablePathSync");
    const opts = normalizeOpenOptions(options);
    return new Spreadsheet(native.openEditablePathSync(resolved, opts));
  });
}

async function openReader(data, options) {
  return wrapAsync(async () => {
    const bytes = assertBytes(data, "openReader");
    const opts = normalizeOpenOptions(options);
    const handle = await native.openReaderAsync(bytes, opts);
    return new WorkbookReader(handle);
  });
}

function openReaderSync(data, options) {
  return wrapSync(() => {
    const bytes = assertBytes(data, "openReaderSync");
    const opts = normalizeOpenOptions(options);
    return new WorkbookReader(native.openReaderSync(bytes, opts));
  });
}

async function openReaderPath(filePath, options) {
  return wrapAsync(async () => {
    const resolved = assertPath(filePath, "openReaderPath");
    const opts = normalizeOpenOptions(options);
    const handle = await native.openReaderPathAsync(resolved, opts);
    return new WorkbookReader(handle);
  });
}

function openReaderPathSync(filePath, options) {
  return wrapSync(() => {
    const resolved = assertPath(filePath, "openReaderPathSync");
    const opts = normalizeOpenOptions(options);
    return new WorkbookReader(native.openReaderPathSync(resolved, opts));
  });
}

function createWorkbook() {
  return new Workbook(native.createWorkbookNative());
}

module.exports = {
  VERSION,
  DEFAULT_EXPORT_MAX_BYTES,
  DEFAULT_SYNC_MAX_INPUT_BYTES,
  RxlsError,
  Format,
  Cell,
  Sheet,
  Workbook,
  Spreadsheet,
  WorkbookReader,
  open,
  openSync,
  openPath,
  openPathSync,
  extractText,
  extractTextSync,
  extractTextPath,
  extractTextPathSync,
  excelSerialToDatetime,
  dateToExcelSerial,
  openEditable,
  openEditableSync,
  openEditablePath,
  openEditablePathSync,
  openReader,
  openReaderSync,
  openReaderPath,
  openReaderPathSync,
  createWorkbook,
};
