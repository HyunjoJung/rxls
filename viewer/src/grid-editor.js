import { describeError } from "./core.js";

const MAX_CELLS = 250_000;
const DECIMAL = /^[+-]?(?:(?:0|[1-9]\d*)(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/;
const COMPOSITION_END_ENTER_GUARD_MS = 50;
// ECMA-376 / MS-XLS error literals plus modern dynamic-array errors.
const EXCEL_ERROR_LITERALS = new Set([
  "#NULL!",
  "#DIV/0!",
  "#VALUE!",
  "#REF!",
  "#NAME?",
  "#NUM!",
  "#N/A",
  "#GETTING_DATA",
  "#DATA!",
  "#SPILL!",
  "#CALC!",
]);

function needsTextEscape(text) {
  return (
    text.startsWith("'") ||
    text.startsWith("=") ||
    /^(?:TRUE|FALSE)$/i.test(text) ||
    DECIMAL.test(text) ||
    EXCEL_ERROR_LITERALS.has(text.toUpperCase())
  );
}

/** Format a source cell for inline editing so committing preserves literal text and apostrophes. */
export function inlineEditText(cell) {
  let text;
  if (!cell || cell.kind === "blank") text = "";
  else if (cell.kind === "formula") text = `=${cell.formula}`;
  else if (cell.kind === "boolean") text = cell.value ? "TRUE" : "FALSE";
  else if (cell.kind === "text") {
    const raw = String(cell.value ?? "").replace(/\r\n?/g, "\n");
    return needsTextEscape(raw) ? `'${raw}` : raw;
  } else text = String(cell.value ?? "");
  // Match native textarea line endings for comparisons, without rewriting source cells.
  return text.replace(/\r\n?/g, "\n");
}

function plainCellText(cell) {
  if (!cell || cell.kind === "blank") return "";
  if (cell.kind === "formula") {
    if (cell.cached) return plainCellText(cell.cached);
    return `=${cell.formula}`;
  }
  if (cell.kind === "boolean") return cell.value ? "TRUE" : "FALSE";
  return String(cell.value ?? "");
}

function copyText(entry) {
  if (!entry) return "";
  if (typeof entry.formatted === "string" && entry.formatted !== "")
    return entry.formatted;
  return plainCellText(entry.value);
}

/** Parse only unambiguous scalar input; formula caches are calculated by the worker. */
export function inlineCellValue(text, previous = { kind: "blank" }) {
  if (text === "") return { kind: "blank" };
  if (text.startsWith("'")) return { kind: "text", value: text.slice(1) };
  if (text.startsWith("=")) {
    const formula = text.slice(1).trim();
    if (!formula) throw new Error("Enter a formula after '='.");
    return { kind: "formula-auto", formula };
  }
  if (/^(?:TRUE|FALSE)$/i.test(text))
    return { kind: "boolean", value: /^true$/i.test(text) };
  const upperError = text.toUpperCase();
  if (EXCEL_ERROR_LITERALS.has(upperError))
    return { kind: "error", value: upperError };
  if (DECIMAL.test(text)) {
    const value = Number(text);
    if (!Number.isFinite(value)) throw new RangeError("Enter a finite number.");
    return { kind: previous.kind === "date" ? "date" : "number", value };
  }
  return { kind: "text", value: text };
}

export function gridCellReference(row, col) {
  let letters = "";
  for (let n = col + 1; n > 0; n = Math.floor((n - 1) / 26)) {
    letters = String.fromCharCode(65 + ((n - 1) % 26)) + letters;
  }
  return `${letters}${row + 1}`;
}

/** Validate bounded worker geometry before making it interactive. */
export function gridCells(interaction) {
  if (
    interaction?.schemaVersion !== 1 ||
    !Number.isFinite(interaction.width) ||
    !Number.isFinite(interaction.height) ||
    interaction.width <= 0 ||
    interaction.height <= 0 ||
    !Array.isArray(interaction.cells) ||
    interaction.cells.length > MAX_CELLS
  ) {
    throw new Error(
      "The renderer returned invalid interactive sheet geometry.",
    );
  }
  const seen = new Set();
  return interaction.cells
    .map((cell) => {
      if (!Array.isArray(cell) || cell.length !== 6)
        throw new Error("Invalid interactive cell geometry.");
      const [row, col, x, y, width, height] = cell;
      const key = `${row}:${col}`;
      if (
        !Number.isInteger(row) ||
        row < 0 ||
        row > 1_048_575 ||
        !Number.isInteger(col) ||
        col < 0 ||
        col > 16_383 ||
        ![x, y, width, height].every(Number.isFinite) ||
        x < 0 ||
        y < 0 ||
        width <= 0 ||
        height <= 0 ||
        x + width > interaction.width ||
        y + height > interaction.height ||
        seen.has(key)
      ) {
        throw new Error("Invalid interactive cell geometry.");
      }
      seen.add(key);
      return {
        row,
        col,
        x,
        y,
        width,
        height,
        key,
        reference: gridCellReference(row, col),
      };
    })
    .sort((a, b) => a.row - b.row || a.col - b.col);
}

/** Convert a viewport pointer to the exact SVG coordinate space, including CSS zoom/scroll. */
export function gridPointer(svg, clientX, clientY) {
  try {
    const inverse = svg?.getScreenCTM()?.inverse();
    if (
      !inverse ||
      ![
        inverse.a,
        inverse.b,
        inverse.c,
        inverse.d,
        inverse.e,
        inverse.f,
        clientX,
        clientY,
      ].every(Number.isFinite)
    )
      return null;
    const x = inverse.a * clientX + inverse.c * clientY + inverse.e;
    const y = inverse.b * clientX + inverse.d * clientY + inverse.f;
    return Number.isFinite(x) && Number.isFinite(y) ? { x, y } : null;
  } catch {
    return null;
  }
}

function buildRowIndex(cells) {
  const bands = [];
  let current = null;
  for (let order = 0; order < cells.length; order++) {
    const cell = cells[order];
    cell.order = order;
    if (!current || current.row !== cell.row) {
      current = {
        row: cell.row,
        cells: [],
        minX: Infinity,
        maxRight: -Infinity,
        minY: Infinity,
        maxY: -Infinity,
        maxBottom: -Infinity,
        prefixMaxRight: null,
        prefixMaxTop: -Infinity,
        prefixMaxBottom: -Infinity,
      };
      bands.push(current);
    }
    current.cells.push(cell);
    const right = cell.x + cell.width;
    const bottom = cell.y + cell.height;
    if (cell.x < current.minX) current.minX = cell.x;
    if (right > current.maxRight) current.maxRight = right;
    if (cell.y < current.minY) current.minY = cell.y;
    if (cell.y > current.maxY) current.maxY = cell.y;
    if (bottom > current.maxBottom) current.maxBottom = bottom;
  }
  let bandsSorted = true;
  for (let i = 0; i < bands.length; i++) {
    const band = bands[i];
    if (i > 0 && band.minY < bands[i - 1].minY) bandsSorted = false;
    let cellsSorted = true;
    for (let j = 1; j < band.cells.length; j++) {
      if (band.cells[j].x < band.cells[j - 1].x) {
        cellsSorted = false;
        break;
      }
    }
    if (!cellsSorted) band.cells.sort((a, b) => a.x - b.x || a.order - b.order);
    const prefix = new Float64Array(band.cells.length);
    let maxRight = -Infinity;
    for (let j = 0; j < band.cells.length; j++) {
      const right = band.cells[j].x + band.cells[j].width;
      if (right > maxRight) maxRight = right;
      prefix[j] = maxRight;
    }
    band.prefixMaxRight = prefix;
  }
  if (!bandsSorted) bands.sort((a, b) => a.minY - b.minY || a.row - b.row);
  let runningTop = -Infinity;
  let runningBottom = -Infinity;
  for (let i = 0; i < bands.length; i++) {
    const band = bands[i];
    if (band.maxY > runningTop) runningTop = band.maxY;
    if (band.maxBottom > runningBottom) runningBottom = band.maxBottom;
    band.prefixMaxTop = runningTop;
    band.prefixMaxBottom = runningBottom;
  }
  return bands;
}

function upperBoundBandsMinY(bands, y) {
  let lo = 0;
  let hi = bands.length - 1;
  let result = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    if (bands[mid].minY <= y) {
      result = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return result;
}

function lowerBoundBandsPrefixTop(bands, minY) {
  let lo = 0;
  let hi = bands.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (bands[mid].prefixMaxTop < minY) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function upperBoundCellsX(bandCells, x) {
  let lo = 0;
  let hi = bandCells.length - 1;
  let result = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    if (bandCells[mid].x <= x) {
      result = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return result;
}

function lowerBoundCellsX(bandCells, minX) {
  let lo = 0;
  let hi = bandCells.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (bandCells[mid].x < minX) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/** A single native textarea handles selection, keyboard entry, and IME over rendered cell boxes. */
export function createGridEditor({
  state,
  editing,
  elements,
  onSelection = () => {},
  onDraft = () => {},
  focusOutsideGrid = () => false,
  showError,
  readOnly = false,
  now = () => globalThis.performance?.now?.() ?? Date.now(),
}) {
  const surface = elements["document-surface"];
  const layer = elements["grid-layer"];
  const outline = elements["grid-selection"];
  const input = elements["grid-input"];
  const status = elements["grid-status"];
  let cells = [];
  let rowIndex = [];
  const cellIndices = new Map();
  let svg = null;
  let context = null;
  let selected = null;
  let loaded = null;
  let request = 0;
  let readPromise = null;
  let draft = null;
  let composing = false;
  let lastCompositionEndAt = -Infinity;
  let committing = false;

  surface.addEventListener("pointerdown", (event) => void pointer(event));
  surface.addEventListener("copy", onCopy);
  surface.addEventListener("keydown", (event) => {
    if (event.target !== input) void keydown(event);
  });
  input.addEventListener("keydown", (event) => void keydown(event));
  input.addEventListener("input", () => {
    if (!draft && available()) startDraft(input.value);
    if (draft) draft.touched = true;
    notifyDraft();
  });
  input.addEventListener("compositionstart", () => {
    if (!available()) return;
    if (!draft) startDraft("");
    composing = true;
    lastCompositionEndAt = -Infinity;
  });
  input.addEventListener("compositionend", () => {
    composing = false;
    lastCompositionEndAt = now();
    if (draft) draft.touched = true;
    notifyDraft();
  });
  // Blur is deliberately not a save action: drafts survive toolbar focus and failures.
  input.addEventListener("blur", () => {
    if (draft)
      announce(
        "Uncommitted cell edit. Press Enter to apply or Escape to cancel.",
      );
  });

  return {
    mount,
    invalidate,
    update,
    reposition,
    hasSelection: () => Boolean(selected),
    hasDraft: () => Boolean(draft),
    hasChanges,
    cancel,
    commit,
    select,
    beginEdit,
    getPasteTarget,
    applyRange,
  };

  function snapshot() {
    return {
      client: state.client,
      documentId: state.documentId,
      sheetIndex: state.sheetIndex,
    };
  }

  function sameContext(left, right = snapshot()) {
    return Boolean(
      left &&
        right &&
        left.client === right.client &&
        left.documentId === right.documentId &&
        left.sheetIndex === right.sheetIndex,
    );
  }

  function editable() {
    return Boolean(!readOnly && state.editState?.capability === "read-write");
  }

  function selectable() {
    return Boolean(
      !state.busy &&
        !committing &&
        state.client &&
        state.workbook &&
        state.mode === "sheet" &&
        state.displayKind !== "tiled" &&
        svg &&
        sameContext(context),
    );
  }

  function available() {
    return Boolean(selectable() && editable());
  }

  function focusTarget() {
    return editable() ? input : surface;
  }

  function announce(message) {
    status.textContent = message;
  }

  function hasChanges() {
    return Boolean(
      draft &&
        (composing ||
          (draft.initial === null
            ? draft.replace || draft.touched
            : input.value !== draft.initial)),
    );
  }

  function notifyDraft(options) {
    onDraft(
      draft
        ? {
            ...draft.target,
            reference: gridCellReference(draft.target.row, draft.target.col),
            text: input.value,
          }
        : null,
      options,
    );
  }

  function mount(interaction, nextSvg) {
    const nextContext = snapshot();
    try {
      const nextCells = gridCells(interaction);
      const same = sameContext(context, nextContext);
      if (!same && draft) {
        invalidate();
        announce("Finish or cancel the cell draft before changing workbooks.");
        return false;
      }
      cells = nextCells;
      rowIndex = buildRowIndex(cells);
      cellIndices.clear();
      for (let index = 0; index < cells.length; index++)
        cellIndices.set(cells[index].key, index);
      context = nextContext;
      svg = nextSvg;
      if (layer.parentElement !== surface) surface.append(layer);
      if (!same) {
        selected = null;
        loaded = null;
        readPromise = null;
        request += 1;
      }
      selected = cells[cellIndices.get(selected?.key)] ?? null;
      if (committing || draft) {
        update();
        reposition();
        return true;
      }
      if (!selectable()) {
        update();
        return true;
      }
      const next = selected ?? cells[0];
      selected = null;
      if (next) void select(next.row, next.col, { focus: false });
      else update();
      return true;
    } catch (error) {
      invalidate({ preserveSelection: true });
      showError(error);
      return false;
    }
  }

  function invalidate({ preserveSelection = false } = {}) {
    request += 1;
    loaded = null;
    readPromise = null;
    lastCompositionEndAt = -Infinity;
    svg = null;
    cells = [];
    rowIndex = [];
    cellIndices.clear();
    if (!preserveSelection) selected = null;
    layer.hidden = true;
    layer.classList.toggle("is-readonly", false);
    outline.hidden = true;
    input.hidden = true;
    input.disabled = true;
    surface.classList.toggle("grid-active", false);
    surface.setAttribute("aria-label", "Worksheet cells");
    surface.setAttribute("aria-describedby", "grid-status");
  }

  function update() {
    const canEdit = editable();
    const visible = Boolean(
      svg &&
        selected &&
        sameContext(context) &&
        state.mode === "sheet" &&
        state.displayKind !== "tiled",
    );
    layer.hidden = !visible;
    surface.classList.toggle("grid-active", visible);
    outline.hidden = !visible;
    layer.classList.toggle("is-readonly", visible && !canEdit);
    input.disabled =
      !available() || Boolean(draft && !draft.original && !draft.replace);
    input.hidden = !visible || !canEdit;
    layer.classList.toggle("is-editing", Boolean(draft));
    layer.classList.toggle("is-pending", committing);
    outline.dataset.reference = selected?.reference ?? "";
    if (visible && selected) {
      if (canEdit) {
        input.setAttribute(
          "aria-label",
          `${selected.reference}: ${draft ? "Edit cell" : "Selected cell. Click to edit or type to replace"}`,
        );
        surface.setAttribute("aria-label", "Worksheet cells");
        surface.setAttribute("aria-describedby", "grid-help grid-status");
      } else {
        surface.setAttribute(
          "aria-label",
          `${selected.reference}: Selected cell, read-only`,
        );
        surface.setAttribute("aria-describedby", "grid-status");
      }
    } else {
      surface.setAttribute("aria-label", "Worksheet cells");
      surface.setAttribute("aria-describedby", "grid-status");
    }
    reposition();
  }

  function reposition() {
    if (!svg || !selected) return;
    try {
      const matrix = svg.getScreenCTM();
      if (
        !matrix ||
        ![matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f].every(
          Number.isFinite,
        )
      )
        return;
      const fontScale = Math.hypot(matrix.c, matrix.d);
      if (Number.isFinite(fontScale) && fontScale > 0)
        input.style.fontSize = `${14 * fontScale}px`;
      const parent = surface.getBoundingClientRect();
      const points = [
        [selected.x, selected.y],
        [selected.x + selected.width, selected.y],
        [selected.x, selected.y + selected.height],
        [selected.x + selected.width, selected.y + selected.height],
      ].map(([x, y]) => ({
        x: matrix.a * x + matrix.c * y + matrix.e,
        y: matrix.b * x + matrix.d * y + matrix.f,
      }));
      const left = Math.min(...points.map((point) => point.x));
      const top = Math.min(...points.map((point) => point.y));
      outline.style.left = `${left - parent.left + (surface.scrollLeft || 0) - (surface.clientLeft || 0)}px`;
      outline.style.top = `${top - parent.top + (surface.scrollTop || 0) - (surface.clientTop || 0)}px`;
      outline.style.width = `${Math.max(...points.map((point) => point.x)) - left}px`;
      outline.style.height = `${Math.max(...points.map((point) => point.y)) - top}px`;
    } catch {
      /* A detached SVG has no usable screen transform. */
    }
  }

  function onCopy(event) {
    if (
      event.defaultPrevented ||
      draft ||
      composing ||
      !selectable() ||
      !selected
    )
      return;
    if (
      !event.clipboardData ||
      typeof event.clipboardData.setData !== "function"
    )
      return;
    if (
      event.target === input &&
      typeof input.selectionStart === "number" &&
      typeof input.selectionEnd === "number" &&
      input.selectionStart !== input.selectionEnd
    )
      return;
    if (
      event.target &&
      event.target !== surface &&
      event.target !== input &&
      typeof event.target.matches === "function" &&
      event.target.matches("input, textarea, select")
    )
      return;
    const selectionText =
      surface.ownerDocument?.getSelection?.()?.toString?.() ??
      surface.ownerDocument?.defaultView?.getSelection?.()?.toString?.() ??
      "";
    if (selectionText.length > 0) return;
    if (!loaded || loaded.key !== selected.key || !sameContext(loaded)) return;
    event.clipboardData.setData("text/plain", copyText(loaded));
    event.preventDefault();
    announce(`${selected.reference} copied.`);
  }

  function cachedReadPromise(targetKey) {
    if (loaded && loaded.key === targetKey && sameContext(loaded)) {
      return Promise.resolve({
        value: loaded.value,
        formatted: loaded.formatted,
      });
    }
    return null;
  }

  function refreshSelected() {
    if (!selected || !selectable()) return null;
    const read = readSelected();
    onSelection({
      row: selected.row,
      col: selected.col,
      reference: selected.reference,
      read,
    });
    return read;
  }

  async function select(row, col, { focus = true, readResult = undefined } = {}) {
    if (!selectable()) return false;
    if (!Number.isInteger(row) || !Number.isInteger(col)) return false;
    const next = cells[cellIndices.get(`${row}:${col}`)];
    if (!next) return false;
    if (selected?.key === next.key) {
      if (readResult !== undefined) {
        request += 1;
        readPromise = null;
        loaded = {
          ...snapshot(),
          row: next.row,
          col: next.col,
          key: next.key,
          openGeneration: state.openGeneration,
          value: readResult.value,
          formatted: readResult.formatted ?? "",
        };
      }
      if (focus) {
        outline.scrollIntoView?.({ block: "nearest", inline: "nearest" });
        focusTarget().focus({ preventScroll: true });
        const read =
          cachedReadPromise(next.key) ?? readPromise ?? readSelected();
        onSelection({ row, col, reference: next.reference, read });
      }
      return true;
    }
    if (draft && !hasChanges()) cancel();
    if (draft) {
      announce("Press Enter to apply the current edit or Escape to cancel it.");
      input.focus({ preventScroll: true });
      return false;
    }
    selected = next;
    loaded = null;
    readPromise = null;
    input.value = "";
    update();
    if (focus) {
      outline.scrollIntoView?.({ block: "nearest", inline: "nearest" });
      focusTarget().focus({ preventScroll: true });
    }
    if (readResult !== undefined) {
      request += 1;
      readPromise = null;
      loaded = {
        ...snapshot(),
        row: next.row,
        col: next.col,
        key: next.key,
        openGeneration: state.openGeneration,
        value: readResult.value,
        formatted: readResult.formatted ?? "",
      };
      announce(`${selected.reference}: ${copyText(loaded) || "Blank cell"}`);
      return true;
    }
    const read = readSelected();
    onSelection({ row, col, reference: next.reference, read });
    await read;
    return true;
  }

  async function readSelected() {
    if (!selected || !selectable()) return null;
    const token = ++request;
    const target = {
      ...snapshot(),
      row: selected.row,
      col: selected.col,
      key: selected.key,
      openGeneration: state.openGeneration,
    };
    let settled = false;
    let promise;
    promise = (async () => {
      try {
        const result = await target.client.readCell(
          target.documentId,
          target.sheetIndex,
          target.row,
          target.col,
        );
        if (
          token !== request ||
          !sameContext(target) ||
          target.openGeneration !== state.openGeneration ||
          target.key !== selected?.key
        )
          return null;
        loaded = {
          ...target,
          value: result.value,
          formatted: result.formatted ?? "",
        };
        if (
          draft &&
          draft.target.key === target.key &&
          sameContext(draft.target)
        ) {
          draft.original = result.value;
          draft.initial = editText(result.value);
          if (!draft.replace && !draft.touched) input.value = draft.initial;
          update();
          notifyDraft();
        }
        announce(`${selected.reference}: ${copyText(loaded) || "Blank cell"}`);
        return { value: result.value, formatted: result.formatted ?? "" };
      } catch (error) {
        if (
          token === request &&
          sameContext(target) &&
          target.openGeneration === state.openGeneration
        ) {
          announce(describeError(error));
          showError(error);
          return { error };
        }
        return null;
      } finally {
        settled = true;
        if (readPromise === promise) readPromise = null;
      }
    })();
    if (!settled) readPromise = promise;
    return promise;
  }

  function editText(cell) {
    return inlineEditText(cell);
  }

  function startDraft(replacement) {
    if (!available() || !selected || draft) return;
    const current =
      loaded && loaded.key === selected.key && sameContext(loaded)
        ? loaded.value
        : null;
    draft = {
      target: {
        ...snapshot(),
        row: selected.row,
        col: selected.col,
        key: selected.key,
      },
      original: current,
      initial: current ? editText(current) : null,
      replace: replacement !== undefined,
      touched: false,
    };
    input.value = replacement ?? draft.initial ?? "";
    update();
    notifyDraft();
  }

  async function beginEdit(replacement) {
    if (!available() || !selected) return false;
    startDraft(replacement);
    if (!draft) return false;
    const current = draft;
    const generation = state.openGeneration;
    input.focus({ preventScroll: true });
    if (!current.original) await (readPromise ?? readSelected());
    if (
      draft !== current ||
      !sameContext(current.target) ||
      generation !== state.openGeneration
    )
      return false;
    if (!current.original) {
      announce(
        "The cell could not be read. Your draft is retained; retry or press Escape.",
      );
      return false;
    }
    if (replacement === undefined && !current.touched)
      input.setSelectionRange(input.value.length, input.value.length);
    input.focus({ preventScroll: true });
    return true;
  }

  function cancel() {
    if (committing) return false;
    const hadDraft = Boolean(draft);
    draft = null;
    composing = false;
    lastCompositionEndAt = -Infinity;
    input.value = "";
    update();
    const cached =
      hadDraft && selected
        ? (cachedReadPromise(selected.key) ?? readPromise)
        : null;
    notifyDraft(
      cached
        ? { read: cached }
        : hadDraft && selected
          ? { refresh: false }
          : undefined,
    );
    if (hadDraft && selected && !cached) void refreshSelected();
    if (selected) announce(`${selected.reference} selected. Edit cancelled.`);
    return true;
  }

  function getPasteTarget() {
    if (!available() || !selected || composing) return null;
    return {
      ...snapshot(),
      row: selected.row,
      col: selected.col,
      key: selected.key,
      openGeneration: state.openGeneration,
    };
  }

  async function applyRange(target, values) {
    const isCurrent = () =>
      sameContext(target) &&
      target.openGeneration === state.openGeneration &&
      selected?.key === target.key;
    if (!available() || composing || !isCurrent()) return false;
    try {
      committing = true;
      update();
      const applied = await editing.commitRangeEdit(target, values);
      if (
        !applied ||
        !sameContext(target) ||
        target.openGeneration !== state.openGeneration
      )
        return false;
      draft = null;
      input.value = "";
      loaded = null;
      readPromise = null;
      notifyDraft({ refresh: false });
      announce("Pasted range updated. Undo restores the entire range.");
      return true;
    } catch (error) {
      if (
        sameContext(target) &&
        target.openGeneration === state.openGeneration
      ) {
        announce(
          `${describeError(error)} The range was not applied; your draft is retained.`,
        );
        showError(error);
      }
      return false;
    } finally {
      committing = false;
      update();
      if (
        !draft &&
        available() &&
        sameContext(target) &&
        target.openGeneration === state.openGeneration
      )
        void refreshSelected();
    }
  }

  async function commit({ deferRead = false } = {}) {
    if (committing || composing) return false;
    if (!draft) return true;
    if (!available() || !sameContext(draft.target)) {
      announce(
        "The workbook changed or is busy. Your cell draft has not been applied.",
      );
      return false;
    }
    const current = draft;
    const generation = state.openGeneration;
    if (!current.original) {
      await readSelected();
      if (
        draft !== current ||
        !current.original ||
        generation !== state.openGeneration ||
        !sameContext(current.target)
      )
        return false;
    }
    if (input.value === current.initial) {
      cancel();
      return true;
    }
    const ownerDocument = input.ownerDocument;
    const hadInputFocus = ownerDocument?.activeElement === input;
    try {
      const value = inlineCellValue(input.value, current.original);
      committing = true;
      update();
      const applied = await editing.commitCellEdit(current.target, value);
      if (
        !applied ||
        !sameContext(current.target) ||
        generation !== state.openGeneration
      ) {
        if (generation !== state.openGeneration) return false;
        announce(
          "The workbook changed before the edit completed. The draft was retained.",
        );
        return false;
      }
      draft = null;
      input.value = "";
      loaded = null;
      readPromise = null;
      notifyDraft({ refresh: false });
      announce(`${selected?.reference ?? "Cell"} updated.`);
      return true;
    } catch (error) {
      if (sameContext(current.target) && generation === state.openGeneration) {
        announce(`${describeError(error)} Your draft is retained.`);
        showError(error);
      }
      return false;
    } finally {
      committing = false;
      update();
      // Disabling a focused native textarea blurs it. Keep failed edits keyboard-retryable,
      // without stealing focus from a toolbar command or a newer document/control.
      if (
        draft === current &&
        sameContext(current.target) &&
        generation === state.openGeneration &&
        hadInputFocus &&
        available() &&
        !input.disabled &&
        !input.hidden &&
        (ownerDocument.activeElement === ownerDocument.body ||
          ownerDocument.activeElement === input)
      )
        input.focus({ preventScroll: true });
      if (
        !draft &&
        !deferRead &&
        available() &&
        generation === state.openGeneration
      )
        void refreshSelected();
    }
  }

  function hitTest(px, py) {
    let match = null;
    let matchOrder = Infinity;
    for (let r = upperBoundBandsMinY(rowIndex, py); r >= 0; r--) {
      const band = rowIndex[r];
      if (band.prefixMaxBottom <= py) break;
      if (band.maxBottom <= py || px < band.minX || px >= band.maxRight)
        continue;
      const bandCells = band.cells;
      const prefix = band.prefixMaxRight;
      for (let j = upperBoundCellsX(bandCells, px); j >= 0; j--) {
        if (prefix[j] <= px) break;
        const cell = bandCells[j];
        if (
          cell.order < matchOrder &&
          px >= cell.x &&
          px < cell.x + cell.width &&
          py >= cell.y &&
          py < cell.y + cell.height
        ) {
          match = cell;
          matchOrder = cell.order;
        }
      }
    }
    return match;
  }

  async function pointer(event) {
    if (event.button !== undefined && event.button !== 0) return;
    if (!selectable()) return;
    if (event.target === input) {
      // Once editing, native clicks position the caret and double-clicks select words.
      if (available() && !draft) {
        event.preventDefault();
        await beginEdit();
      }
      return;
    }
    const point = gridPointer(svg, event.clientX, event.clientY);
    if (!point) return;
    const cell = hitTest(point.x, point.y);
    if (!cell) return;
    event.preventDefault();
    // select changes the target synchronously; create its draft before awaiting a read.
    // An older click must never resume later and open an editor on a newer target.
    const selecting = select(cell.row, cell.col);
    if (available() && selected?.key === cell.key && !draft) await beginEdit();
    await selecting;
  }

  function adjacent(direction) {
    if (!selected) return null;
    if (direction === "next" || direction === "previous") {
      const index = cellIndices.get(selected.key);
      return cells[index + (direction === "next" ? 1 : -1)] ?? null;
    }
    const x = selected.x + Math.min(1, selected.width / 2);
    const y = selected.y + Math.min(1, selected.height / 2);
    let nearest = selected;
    let nearestDistance = Infinity;
    let nearestOrder = Infinity;
    const consider = (cell, nextDistance) => {
      if (
        nextDistance < nearestDistance ||
        (nextDistance === nearestDistance && cell.order < nearestOrder)
      ) {
        nearest = cell;
        nearestDistance = nextDistance;
        nearestOrder = cell.order;
      }
    };
    if (direction === "right") {
      const minX = selected.x + selected.width - 0.001;
      for (let r = upperBoundBandsMinY(rowIndex, y); r >= 0; r--) {
        const band = rowIndex[r];
        if (band.prefixMaxBottom <= y) break;
        if (band.maxBottom <= y || band.maxRight < minX) continue;
        const bandCells = band.cells;
        for (
          let j = lowerBoundCellsX(bandCells, minX);
          j < bandCells.length;
          j++
        ) {
          const cell = bandCells[j];
          const nextDistance = cell.x - selected.x;
          if (nextDistance > nearestDistance) break;
          if (y >= cell.y && y < cell.y + cell.height) {
            consider(cell, nextDistance);
          }
        }
      }
      return nearest;
    }
    if (direction === "left") {
      const maxRight = selected.x + 0.001;
      for (let r = upperBoundBandsMinY(rowIndex, y); r >= 0; r--) {
        const band = rowIndex[r];
        if (band.prefixMaxBottom <= y) break;
        if (band.maxBottom <= y || band.minX > maxRight) continue;
        const bandCells = band.cells;
        const prefix = band.prefixMaxRight;
        for (let j = upperBoundCellsX(bandCells, maxRight); j >= 0; j--) {
          if (selected.x - prefix[j] > nearestDistance) break;
          const cell = bandCells[j];
          const right = cell.x + cell.width;
          if (right <= maxRight && y >= cell.y && y < cell.y + cell.height) {
            consider(cell, selected.x - right);
          }
        }
      }
      return nearest;
    }
    if (direction === "down") {
      const minY = selected.y + selected.height - 0.001;
      for (
        let r = lowerBoundBandsPrefixTop(rowIndex, minY);
        r < rowIndex.length;
        r++
      ) {
        const band = rowIndex[r];
        if (band.minY - selected.y > nearestDistance) break;
        if (x < band.minX || x >= band.maxRight) continue;
        const bandCells = band.cells;
        const prefix = band.prefixMaxRight;
        for (let j = upperBoundCellsX(bandCells, x); j >= 0; j--) {
          if (prefix[j] <= x) break;
          const cell = bandCells[j];
          if (cell.y >= minY && x >= cell.x && x < cell.x + cell.width) {
            consider(cell, cell.y - selected.y);
          }
        }
      }
      return nearest;
    }
    const maxBottom = selected.y + 0.001;
    for (let r = upperBoundBandsMinY(rowIndex, maxBottom); r >= 0; r--) {
      const band = rowIndex[r];
      if (selected.y - band.prefixMaxBottom > nearestDistance) break;
      if (x < band.minX || x >= band.maxRight) continue;
      const bandCells = band.cells;
      const prefix = band.prefixMaxRight;
      for (let j = upperBoundCellsX(bandCells, x); j >= 0; j--) {
        if (prefix[j] <= x) break;
        const cell = bandCells[j];
        const bottom = cell.y + cell.height;
        if (bottom <= maxBottom && x >= cell.x && x < cell.x + cell.width) {
          consider(cell, selected.y - bottom);
        }
      }
    }
    return nearest;
  }

  async function keydown(event) {
    if (!selectable() || !selected) return;
    if (composing || event.isComposing || event.keyCode === 229) return;
    if (
      event.key === "Enter" &&
      !event.altKey &&
      !event.ctrlKey &&
      !event.metaKey &&
      now() - lastCompositionEndAt <= COMPOSITION_END_ENTER_GUARD_MS
    ) {
      // Safari/WebKit and some Linux IBus/Fcitx engines emit keydown("Enter") right after
      // compositionend for the same confirmation press; absorb it without committing or adding a newline.
      lastCompositionEndAt = -Infinity;
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.key !== "Enter" && event.key !== "Process") {
      lastCompositionEndAt = -Infinity;
    }
    if (!available()) {
      if (event.ctrlKey || event.metaKey || event.altKey) return;
      if (event.key.startsWith("Arrow")) {
        event.preventDefault();
        event.stopPropagation();
        const next = adjacent(event.key.slice(5).toLowerCase());
        if (next) await select(next.row, next.col);
      }
      return;
    }
    if (draft && !draft.original && !draft.replace && event.key !== "Escape")
      return;
    const modified = event.ctrlKey || event.metaKey || event.altKey;
    if (modified) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      cancel();
      return;
    }
    if (event.key === "Enter" || event.key === "Tab") {
      event.preventDefault();
      event.stopPropagation();
      if (!draft && event.key === "Enter") {
        await beginEdit();
        return;
      }
      const direction =
        event.key === "Tab"
          ? event.shiftKey
            ? "previous"
            : "next"
          : event.shiftKey
            ? "up"
            : "down";
      const target = { ...snapshot(), key: selected.key };
      const exit = event.key === "Tab" && !adjacent(direction);
      const ownerDocument = input.ownerDocument;
      const activeElement = ownerDocument?.activeElement;
      const hadDraft = Boolean(draft);
      const committed = await commit({ deferRead: true });
      if (
        committed &&
        available() &&
        sameContext(target) &&
        (selected?.key === target.key || (exit && !selected))
      ) {
        if (exit) {
          if (hadDraft && selected && !loaded) void refreshSelected();
          // The native Tab action cannot resume after an asynchronous commit.
          // Move to an actual outside control, unless the user moved focus meanwhile.
          const currentFocus = ownerDocument?.activeElement;
          if (
            !ownerDocument ||
            currentFocus === activeElement ||
            currentFocus === input ||
            currentFocus === surface ||
            currentFocus === ownerDocument.body
          )
            focusOutsideGrid(direction);
          return;
        }
        const next = adjacent(direction);
        if (next && next.key !== target.key) await select(next.row, next.col);
        else if (hadDraft && selected && !loaded) void refreshSelected();
      } else if (committed && hadDraft && !draft && available() && selected && !loaded) {
        void refreshSelected();
      }
      return;
    }
    if (!draft && event.key === "F2") {
      event.preventDefault();
      event.stopPropagation();
      await beginEdit();
      return;
    }
    if (!draft && event.key.startsWith("Arrow")) {
      event.preventDefault();
      event.stopPropagation();
      const next = adjacent(event.key.slice(5).toLowerCase());
      if (next) await select(next.row, next.col);
      return;
    }
    if (
      !draft &&
      (event.key === "Backspace" ||
        event.key === "Delete" ||
        event.key.length === 1)
    ) {
      event.preventDefault();
      event.stopPropagation();
      await beginEdit(event.key.length === 1 ? event.key : "");
    }
  }
}
