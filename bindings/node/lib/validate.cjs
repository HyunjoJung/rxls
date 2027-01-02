"use strict";

const path = require("node:path");
const { fileURLToPath } = require("node:url");
const { types } = require("node:util");
const { RxlsError } = require("./errors.cjs");

const OPEN_OPTION_KEYS = new Set([
  "codepage",
  "maxRetainedBytes",
  "maxInflatedBytes",
  "maxStyleBytes",
  "maxImageBytes",
  "maxSheets",
  "sheetNames",
]);

const DOC_PROPERTY_KEYS = new Set([
  "title",
  "subject",
  "creator",
  "keywords",
  "description",
  "lastModifiedBy",
  "company",
  "created",
]);

const FORMAT_KEYS = new Set([
  "fontName",
  "size",
  "color",
  "bold",
  "italic",
  "underline",
  "strikethrough",
  "fill",
  "numFmt",
  "wrap",
  "align",
  "valign",
  "indent",
  "shrinkToFit",
  "textRotation",
  "borderTop",
  "borderBottom",
  "borderLeft",
  "borderRight",
  "locked",
  "hidden",
]);

function isPlainObject(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function assertBytes(data, fnName) {
  if (!types.isUint8Array(data)) {
    throw new RxlsError(
      `${fnName} expects a Buffer or Uint8Array`,
      { kind: "invalid_argument", location: "input" }
    );
  }
  return data;
}

function assertAllowedKeys(obj, allowedKeys, label, location) {
  for (const key of Object.keys(obj)) {
    if (!allowedKeys.has(key)) {
      throw new RxlsError(`unknown ${label} field ${JSON.stringify(key)}`, {
        kind: "invalid_argument",
        location,
      });
    }
  }
}

function assertPath(input, fnName) {
  if (input instanceof URL) {
    if (input.protocol !== "file:") {
      throw new RxlsError(
        `${fnName} URL must use the file: protocol`,
        { kind: "invalid_argument", location: "path" }
      );
    }
    return path.resolve(fileURLToPath(input));
  }
  if (typeof input !== "string" || input.length === 0) {
    throw new RxlsError(
      `${fnName} expects a non-empty file path string or file: URL`,
      { kind: "invalid_argument", location: "path" }
    );
  }
  return path.resolve(input);
}

function assertNonNegSafeInt(value, field, location) {
  if (
    typeof value !== "number" ||
    !Number.isFinite(value) ||
    !Number.isInteger(value) ||
    value < 0 ||
    value > Number.MAX_SAFE_INTEGER
  ) {
    throw new RxlsError(
      `${field} must be a non-negative safe integer`,
      { kind: "invalid_argument", location }
    );
  }
  return value;
}

function assertU32(value, field, location) {
  const n = assertNonNegSafeInt(value, field, location);
  if (n > 0xffffffff) {
    throw new RxlsError(
      `${field} exceeds 32-bit unsigned integer range`,
      { kind: "invalid_argument", location }
    );
  }
  return n;
}

function assertCol(value, field, location) {
  const n = assertNonNegSafeInt(value, field, location);
  if (n > 0xffff) {
    throw new RxlsError(
      `${field} exceeds 16-bit unsigned column range (0..65535)`,
      { kind: "invalid_argument", location }
    );
  }
  return n;
}

function assertFiniteNumber(value, field, location) {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new RxlsError(
      `${field} must be a finite number`,
      { kind: "invalid_argument", location }
    );
  }
  return value;
}

function assertBool(value, field, location) {
  if (typeof value !== "boolean") {
    throw new RxlsError(
      `${field} must be a boolean`,
      { kind: "invalid_argument", location }
    );
  }
  return value;
}

function assertString(value, field, location) {
  if (typeof value !== "string") {
    throw new RxlsError(
      `${field} must be a string`,
      { kind: "invalid_argument", location }
    );
  }
  return value;
}

/**
 * Strictly validate a sheet selector (`number | string`), rejecting booleans,
 * NaN, Infinity, non-integers, and out-of-range values without silent coercion.
 */
function assertSheetSelector(selector, { allowUndefined = false } = {}) {
  if (selector === undefined) {
    if (allowUndefined) {
      return { index: 0 };
    }
    throw new RxlsError(
      "sheet selector must be a non-negative integer index or string name",
      { kind: "invalid_argument", location: "sheet_index" }
    );
  }
  if (typeof selector === "boolean") {
    throw new RxlsError(
      "sheet selector must be an integer index or string name, not boolean",
      { kind: "invalid_argument", location: "sheet_index" }
    );
  }
  if (typeof selector === "string") {
    return { name: selector };
  }
  if (typeof selector === "number") {
    if (!Number.isFinite(selector) || !Number.isInteger(selector)) {
      throw new RxlsError(
        `sheet index must be a finite integer, got ${selector}`,
        { kind: "invalid_argument", location: "sheet_index" }
      );
    }
    if (selector < 0 || selector > 0xffffffff) {
      throw new RxlsError(
        `sheet index ${selector} out of range`,
        { kind: "sheet_out_of_range", location: "sheet_index" }
      );
    }
    return { index: selector };
  }
  throw new RxlsError(
    "sheet selector must be a non-negative integer index or string name",
    { kind: "invalid_argument", location: "sheet_index" }
  );
}

function resolveSelectorFromOptions(options) {
  if (options === undefined) {
    return { index: 0 };
  }
  const hasSheet = options.sheet !== undefined;
  const hasSheetName = options.sheetName !== undefined;
  if (hasSheet && hasSheetName) {
    throw new RxlsError(
      "pass either sheet or sheetName, not both",
      { kind: "invalid_argument", location: "sheet_index" }
    );
  }
  if (hasSheetName) {
    assertString(options.sheetName, "sheetName", "sheet_index");
    return { name: options.sheetName };
  }
  if (hasSheet) {
    return assertSheetSelector(options.sheet, { allowUndefined: false });
  }
  return { index: 0 };
}

function normalizeOpenOptions(options) {
  if (options === undefined || options === null) {
    return undefined;
  }
  if (!isPlainObject(options)) {
    throw new RxlsError(
      "OpenOptions must be a plain object",
      { kind: "invalid_argument", location: "options" }
    );
  }
  for (const key of Object.keys(options)) {
    if (!OPEN_OPTION_KEYS.has(key)) {
      throw new RxlsError(
        `unknown OpenOptions field ${JSON.stringify(key)}`,
        { kind: "invalid_argument", location: "options" }
      );
    }
  }
  /** @type {Record<string, unknown>} */
  const out = {};
  if (options.codepage !== undefined) {
    const cp = assertNonNegSafeInt(options.codepage, "codepage", "options");
    if (cp > 0xffff) {
      throw new RxlsError(
        "codepage must be an integer between 0 and 65535",
        { kind: "invalid_argument", location: "options" }
      );
    }
    out.codepage = cp;
  }
  if (options.maxRetainedBytes !== undefined) {
    out.maxRetainedBytes = assertNonNegSafeInt(
      options.maxRetainedBytes,
      "maxRetainedBytes",
      "options"
    );
  }
  if (options.maxInflatedBytes !== undefined) {
    out.maxInflatedBytes = assertNonNegSafeInt(
      options.maxInflatedBytes,
      "maxInflatedBytes",
      "options"
    );
  }
  if (options.maxStyleBytes !== undefined) {
    out.maxStyleBytes = assertNonNegSafeInt(
      options.maxStyleBytes,
      "maxStyleBytes",
      "options"
    );
  }
  if (options.maxImageBytes !== undefined) {
    out.maxImageBytes = assertNonNegSafeInt(
      options.maxImageBytes,
      "maxImageBytes",
      "options"
    );
  }
  if (options.maxSheets !== undefined) {
    out.maxSheets = assertNonNegSafeInt(
      options.maxSheets,
      "maxSheets",
      "options"
    );
  }
  if (options.sheetNames !== undefined) {
    if (!Array.isArray(options.sheetNames)) {
      throw new RxlsError(
        "sheetNames must be an array of strings",
        { kind: "invalid_argument", location: "options" }
      );
    }
    for (let i = 0; i < options.sheetNames.length; i += 1) {
      if (typeof options.sheetNames[i] !== "string") {
        throw new RxlsError(
          `sheetNames[${i}] must be a string`,
          { kind: "invalid_argument", location: "options" }
        );
      }
    }
    out.sheetNames = [...options.sheetNames];
  }
  return out;
}

function normalizeColor(color, field) {
  if (typeof color === "string") {
    return { hex: color, rgb: undefined };
  }
  if (Array.isArray(color) && color.length === 3) {
    const rgb = [];
    for (let i = 0; i < 3; i += 1) {
      const ch = color[i];
      if (
        typeof ch !== "number" ||
        !Number.isFinite(ch) ||
        !Number.isInteger(ch) ||
        ch < 0 ||
        ch > 255
      ) {
        throw new RxlsError(
          `${field} RGB tuple must contain three integers in 0..255`,
          { kind: "invalid_argument", location: "format" }
        );
      }
      rgb.push(ch);
    }
    return { hex: undefined, rgb };
  }
  throw new RxlsError(
    `${field} must be a hex string '#RRGGBB' or [r, g, b] tuple`,
    { kind: "invalid_argument", location: "format" }
  );
}

function normalizeFormatOptions(options) {
  if (options === undefined || options === null) {
    return {};
  }
  if (!isPlainObject(options)) {
    throw new RxlsError(
      "Format options must be a plain object",
      { kind: "invalid_argument", location: "format" }
    );
  }
  for (const key of Object.keys(options)) {
    if (!FORMAT_KEYS.has(key)) {
      throw new RxlsError(
        `unknown Format field ${JSON.stringify(key)}`,
        { kind: "invalid_argument", location: "format" }
      );
    }
  }
  /** @type {Record<string, unknown>} */
  const spec = {};
  if (options.fontName !== undefined) {
    spec.fontName = assertString(options.fontName, "fontName", "format");
  }
  if (options.size !== undefined) {
    const size = assertNonNegSafeInt(options.size, "size", "format");
    if (size > 0xffff) {
      throw new RxlsError("size must be between 0 and 65535", {
        kind: "invalid_argument",
        location: "format",
      });
    }
    spec.size = size;
  }
  if (options.color !== undefined) {
    const parsed = normalizeColor(options.color, "color");
    if (parsed.hex !== undefined) spec.colorHex = parsed.hex;
    if (parsed.rgb !== undefined) spec.colorRgb = parsed.rgb;
  }
  if (options.bold !== undefined) spec.bold = assertBool(options.bold, "bold", "format");
  if (options.italic !== undefined) spec.italic = assertBool(options.italic, "italic", "format");
  if (options.underline !== undefined) {
    spec.underline = assertBool(options.underline, "underline", "format");
  }
  if (options.strikethrough !== undefined) {
    spec.strikethrough = assertBool(options.strikethrough, "strikethrough", "format");
  }
  if (options.fill !== undefined) {
    const parsed = normalizeColor(options.fill, "fill");
    if (parsed.hex !== undefined) spec.fillHex = parsed.hex;
    if (parsed.rgb !== undefined) spec.fillRgb = parsed.rgb;
  }
  if (options.numFmt !== undefined) {
    spec.numFmt = assertString(options.numFmt, "numFmt", "format");
  }
  if (options.wrap !== undefined) spec.wrap = assertBool(options.wrap, "wrap", "format");
  if (options.align !== undefined) {
    spec.align = assertString(options.align, "align", "format");
  }
  if (options.valign !== undefined) {
    spec.valign = assertString(options.valign, "valign", "format");
  }
  if (options.indent !== undefined) {
    const indent = assertNonNegSafeInt(options.indent, "indent", "format");
    if (indent > 255) {
      throw new RxlsError("indent must be between 0 and 255", {
        kind: "invalid_argument",
        location: "format",
      });
    }
    spec.indent = indent;
  }
  if (options.shrinkToFit !== undefined) {
    spec.shrinkToFit = assertBool(options.shrinkToFit, "shrinkToFit", "format");
  }
  if (options.textRotation !== undefined) {
    if (
      typeof options.textRotation !== "number" ||
      !Number.isFinite(options.textRotation) ||
      !Number.isInteger(options.textRotation)
    ) {
      throw new RxlsError("textRotation must be a finite integer", {
        kind: "invalid_argument",
        location: "format",
      });
    }
    spec.textRotation = options.textRotation;
  }
  if (options.borderTop !== undefined) {
    spec.borderTop = assertString(options.borderTop, "borderTop", "format");
  }
  if (options.borderBottom !== undefined) {
    spec.borderBottom = assertString(options.borderBottom, "borderBottom", "format");
  }
  if (options.borderLeft !== undefined) {
    spec.borderLeft = assertString(options.borderLeft, "borderLeft", "format");
  }
  if (options.borderRight !== undefined) {
    spec.borderRight = assertString(options.borderRight, "borderRight", "format");
  }
  if (options.locked !== undefined) {
    spec.locked = assertBool(options.locked, "locked", "format");
  }
  if (options.hidden !== undefined) {
    spec.hidden = assertBool(options.hidden, "hidden", "format");
  }
  return spec;
}

function normalizeCellScalar(value, { allowNull = false, location = "cell" } = {}) {
  if (value === null || value === undefined) {
    if (allowNull) {
      return { kind: "empty" };
    }
    throw new RxlsError(
      "cell value must be a string, finite number, or boolean",
      { kind: "invalid_argument", location }
    );
  }
  if (typeof value === "string") {
    return { kind: "text", text: value };
  }
  if (typeof value === "boolean") {
    return { kind: "bool", boolean: value };
  }
  if (typeof value === "number") {
    if (!Number.isFinite(value)) {
      throw new RxlsError("numeric cell value must be finite", {
        kind: "invalid_argument",
        location,
      });
    }
    return { kind: "number", number: value };
  }
  throw new RxlsError(
    "cell value must be a string, finite number, or boolean",
    { kind: "invalid_argument", location }
  );
}

function assertValidDate(value, field, location = "cell") {
  if (!types.isDate(value)) {
    throw new RxlsError(`${field} must be a Date instance`, {
      kind: "invalid_argument",
      location,
    });
  }
  if (Number.isNaN(value.getTime())) {
    throw new RxlsError(`${field} must be a valid Date (received Invalid Date)`, {
      kind: "invalid_argument",
      location,
    });
  }
  return value;
}

function isDateValue(value) {
  return types.isDate(value);
}

function normalizeDocPropertiesPatch(patch, location = "edit") {
  if (!isPlainObject(patch)) {
    throw new RxlsError(
      "document properties patch must be a plain object",
      { kind: "invalid_argument", location }
    );
  }
  /** @type {Record<string, string>} */
  const out = {};
  for (const [key, val] of Object.entries(patch)) {
    if (!DOC_PROPERTY_KEYS.has(key)) {
      throw new RxlsError(
        `unknown document property ${JSON.stringify(key)}`,
        { kind: "invalid_argument", location }
      );
    }
    if (val === undefined) {
      continue;
    }
    if (typeof val !== "string") {
      throw new RxlsError(
        `document property ${key} must be a string or undefined`,
        { kind: "invalid_argument", location }
      );
    }
    out[key] = val;
  }
  return out;
}

module.exports = {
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
};
