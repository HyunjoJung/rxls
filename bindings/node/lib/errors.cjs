"use strict";

const RXLS_ERR_PREFIX = "__RXLS_ERR__:";

/**
 * Structured error thrown or rejected by rxls operations.
 *
 * Always satisfies `err instanceof Error` and `err instanceof RxlsError`.
 */
class RxlsError extends Error {
  /**
   * @param {string} message
   * @param {{
   *   kind?: string;
   *   location?: string;
   *   cause?: string | null;
   *   sheet?: string | null;
   *   row?: number | null;
   *   col?: number | null;
   * }} [details]
   */
  constructor(message, details = {}) {
    super(message);
    this.name = "RxlsError";
    /** @type {string} */
    this.kind = typeof details.kind === "string" ? details.kind : "unknown";
    /** @type {string} */
    this.location =
      typeof details.location === "string" ? details.location : "workbook";
    /** @type {string | null} */
    this.cause = typeof details.cause === "string" ? details.cause : null;
    /** @type {string | null} */
    this.sheet = typeof details.sheet === "string" ? details.sheet : null;
    /** @type {number | null} */
    this.row = typeof details.row === "number" ? details.row : null;
    /** @type {number | null} */
    this.col = typeof details.col === "number" ? details.col : null;
    if (Error.captureStackTrace) {
      Error.captureStackTrace(this, RxlsError);
    }
  }
}

/**
 * Convert a raw error thrown/rejected by the native addon into a typed `RxlsError`.
 * @param {unknown} err
 * @returns {RxlsError}
 */
function fromNativeError(err) {
  if (err instanceof RxlsError) {
    return err;
  }
  const message =
    err && typeof err === "object" && "message" in err && typeof err.message === "string"
      ? err.message
      : String(err);
  if (message.startsWith(RXLS_ERR_PREFIX)) {
    const rawJson = message.slice(RXLS_ERR_PREFIX.length);
    try {
      const parsed = JSON.parse(rawJson);
      if (parsed && typeof parsed === "object") {
        return new RxlsError(
          typeof parsed.message === "string" ? parsed.message : "rxls error",
          {
            kind: typeof parsed.kind === "string" ? parsed.kind : "unknown",
            location:
              typeof parsed.location === "string" ? parsed.location : "workbook",
            cause: typeof parsed.cause === "string" ? parsed.cause : null,
            sheet: typeof parsed.sheet === "string" ? parsed.sheet : null,
            row: typeof parsed.row === "number" ? parsed.row : null,
            col: typeof parsed.col === "number" ? parsed.col : null,
          }
        );
      }
    } catch {
      // Fall through to generic wrapper below.
    }
  }
  return new RxlsError(message, {
    kind: "invalid_argument",
    location: "binding",
  });
}

/**
 * Run a synchronous native call and translate any native error to `RxlsError`.
 * @template T
 * @param {() => T} fn
 * @returns {T}
 */
function wrapSync(fn) {
  try {
    return fn();
  } catch (err) {
    throw fromNativeError(err);
  }
}

/**
 * Wrap a native Promise so rejections are translated to `RxlsError`.
 * @template T
 * @param {() => Promise<T>} fn
 * @returns {Promise<T>}
 */
async function wrapAsync(fn) {
  try {
    return await fn();
  } catch (err) {
    throw fromNativeError(err);
  }
}

module.exports = {
  RxlsError,
  fromNativeError,
  wrapSync,
  wrapAsync,
};
