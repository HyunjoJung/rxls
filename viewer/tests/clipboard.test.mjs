import test from "node:test";
import assert from "node:assert/strict";
import {
  parseClipboardRange,
  rangePasteRequest,
  classifyClipboardPaste,
  isRangePasteCandidate,
  MAX_PASTE_BYTES,
  MAX_EDIT_REQUEST_BYTES,
} from "../src/clipboard.js";
import { createRangePasteController } from "../src/range-paste.js";
import { setup as setupGrid, flush } from "./support/grid-editor.mjs";

test("clipboard TSV keeps quoted separators, blank cells and CRLF rows", () => {
  assert.deepEqual(
    parseClipboardRange('1\t"two\tparts"\t\r\n3\t"two\r\nlines"\t"a""b"\r\n'),
    [
      ["1", "two\tparts", ""],
      ["3", "two\nlines", 'a"b'],
    ],
  );
  assert.deepEqual(parseClipboardRange("a\n\n"), [["a"], [""]]);
  assert.deepEqual(parseClipboardRange("\t\n"), [["", ""]]);
  assert.deepEqual(parseClipboardRange('"line one\nline two"'), [
    ["line one\nline two"],
  ]);
  assert.deepEqual(parseClipboardRange('ordinary "quote"'), [
    ['ordinary "quote"'],
  ]);
});

test("clipboard rejects malformed, ragged and oversized rectangles before application", () => {
  for (const text of [
    "",
    '"unfinished',
    '"closed"suffix',
    "a\tb\nc",
    "a\nb\tc",
  ])
    assert.throws(
      () => parseClipboardRange(text),
      /clipboard|rectang|quot|empty/i,
    );
  assert.throws(
    () => parseClipboardRange("x".repeat(MAX_PASTE_BYTES + 1)),
    /size/i,
  );
  assert.throws(
    () => parseClipboardRange("한".repeat(Math.floor(MAX_PASTE_BYTES / 3) + 1)),
    /size/i,
  );
  assert.throws(
    () => parseClipboardRange(Array(10_001).fill("1").join("\t")),
    /10,000/,
  );
});

test("range paste uses existing scalar rules and bounded worksheet coordinates", () => {
  const request = rangePasteRequest("001\tTRUE\t\n=1+2\t'004\t-2.5\n", 3, 1);
  assert.equal(request.reference, "B4:D5");
  assert.equal(request.cellCount, 6);
  assert.deepEqual(request.values, [
    [
      { kind: "text", value: "001" },
      { kind: "boolean", value: true },
      { kind: "blank" },
    ],
    [
      { kind: "formula-auto", formula: "1+2" },
      { kind: "text", value: "004" },
      { kind: "number", value: -2.5 },
    ],
  ]);
  assert.throws(() => rangePasteRequest("1\t2", 0, 16_383), /worksheet/i);
  assert.throws(() => rangePasteRequest("1\n2", 1_048_575, 0), /worksheet/i);
  for (const coordinate of [-1, 0.5, NaN, Infinity])
    assert.throws(() => rangePasteRequest("1", coordinate, 0), /worksheet/i);
  assert.throws(() => rangePasteRequest("1e999\t2", 0, 0), /finite/i);
  assert.throws(() => rangePasteRequest("=\t2", 0, 0), /formula/i);
});

test("serialized range budget includes escaping and typed-cell overhead", () => {
  assert.throws(
    () => rangePasteRequest("\\".repeat(MAX_PASTE_BYTES / 2 + 1), 0, 0),
    /size/i,
  );
  assert.equal(
    rangePasteRequest("a\nb", 0, 0, { asText: true }).values[0][0].value,
    "a\nb",
  );
  assert.equal(
    rangePasteRequest("=1+2\t3", 0, 0, { asText: true }).values[0][0].kind,
    "text",
  );
});

test("single-cell clipboard and in-cell multiline paste bypass Range Paste modal while TSV triggers it", () => {
  // Single-cell payloads with Excel/Sheets trailing newline must NOT open the range modal.
  for (const text of [
    "hello",
    "hello\r\n",
    "hello\n",
    "hello\r",
    '"line one\r\nline two"\r\n',
  ]) {
    assert.equal(isRangePasteCandidate(text, { hasDraft: false }), false, text);
    assert.equal(isRangePasteCandidate(text, { hasDraft: true }), false, text);
  }

  // Multiline without tab bypasses modal during active in-cell draft, but triggers when not drafting.
  assert.equal(isRangePasteCandidate("line1\nline2", { hasDraft: true }), false);
  assert.equal(
    isRangePasteCandidate("line1\r\nline2\r\n", { hasDraft: true }),
    false,
  );
  assert.equal(isRangePasteCandidate("line1\nline2", { hasDraft: false }), true);

  // Multi-cell TSV and malformed TSV always trigger Range Paste.
  for (const text of ["1\t2", "1\t2\r\n3\t4\r\n", "a\tb\nc"]) {
    assert.equal(isRangePasteCandidate(text, { hasDraft: false }), true, text);
    assert.equal(isRangePasteCandidate(text, { hasDraft: true }), true, text);
  }
});

test("preflight enforces the 128 KiB per-cell worker edit limit independently of the 1 MiB total range limit", () => {
  const overCell = "x".repeat(MAX_EDIT_REQUEST_BYTES);
  assert.throws(
    () => rangePasteRequest(`ok\t${overCell}`, 0, 0),
    /B1.*128 KiB|size/i,
  );
  assert.throws(
    () => rangePasteRequest("한".repeat(Math.floor(MAX_EDIT_REQUEST_BYTES / 3) + 1), 2, 1),
    /B3.*128 KiB|size/i,
  );
  assert.throws(
    () => rangePasteRequest(`a\t${overCell}`, 0, 0, { asText: true }),
    /A1.*128 KiB|size/i,
  );

  // Multiple cells under 128 KiB each succeed even when their combined total exceeds 128 KiB.
  const underCell = "x".repeat(100_000);
  const multi = rangePasteRequest(`${underCell}\t${underCell}`, 0, 0);
  assert.equal(multi.cellCount, 2);

  // Total serialized range above 1 MiB is still rejected even when each cell is under 128 KiB.
  const tenCells = Array(10).fill("x".repeat(110_000)).join("\t");
  assert.throws(() => rangePasteRequest(tenCells, 0, 0), /1 MiB|size/i);
});

test("range paste controller bypasses single-cell and in-cell multiline pastes and disables oversized paste-as-text", () => {
  const makeEl = () => {
    const listeners = new Map();
    return {
      open: false,
      disabled: false,
      textContent: "",
      children: [],
      addEventListener(type, fn) {
        listeners.set(type, fn);
      },
      dispatch(type, event) {
        listeners.get(type)?.(event);
      },
      replaceChildren() {
        this.children = [];
      },
      append(child) {
        this.children.push(child);
      },
      showModal() {
        this.open = true;
      },
      close() {
        this.open = false;
      },
      focus() {},
      ownerDocument: {
        createElement: () => ({
          textContent: "",
          children: [],
          append(child) {
            this.children.push(child);
          },
        }),
      },
    };
  };
  const elements = Object.fromEntries(
    [
      "document-surface",
      "paste-dialog",
      "paste-status",
      "paste-summary",
      "paste-preview",
      "apply-range-paste",
      "paste-as-text",
      "cancel-range-paste",
    ].map((id) => [id, makeEl()]),
  );
  let hasDraft = false;
  const errors = [];
  const edits = [];
  const controller = createRangePasteController({
    grid: {
      hasDraft: () => hasDraft,
      getPasteTarget: () => ({ row: 0, col: 0, sheetIndex: 0 }),
      beginEdit: async (value) => {
        edits.push(value);
        return true;
      },
      applyRange: async () => true,
    },
    elements,
    showError: (error) => errors.push(error),
  });
  const paste = (text) => {
    const event = {
      defaultPrevented: false,
      isComposing: false,
      clipboardData: { getData: () => text },
      preventDefault() {
        this.defaultPrevented = true;
      },
    };
    elements["document-surface"].dispatch("paste", event);
    return event;
  };

  // Excel single-cell "foo\r\n" intercepts raw paste, skips modal, and decodes into inline edit.
  assert.equal(paste("foo\r\n").defaultPrevented, true);
  assert.equal(elements["paste-dialog"].open, false);
  assert.deepEqual(edits, ["foo"]);

  // In-cell multiline paste without tab stays native and skips modal.
  hasDraft = true;
  assert.equal(paste("line1\nline2").defaultPrevented, false);
  assert.equal(elements["paste-dialog"].open, false);
  assert.deepEqual(edits, ["foo"]);

  // Multi-cell TSV with 2x100KiB cells: range apply enabled, paste-as-text disabled (>128 KiB single cell).
  hasDraft = false;
  const twoBig = `${"x".repeat(100_000)}\t${"y".repeat(100_000)}`;
  assert.equal(paste(twoBig).defaultPrevented, true);
  assert.equal(elements["paste-dialog"].open, true);
  assert.equal(elements["apply-range-paste"].disabled, false);
  assert.equal(elements["paste-as-text"].disabled, true);
  controller.cancel();

  // Single oversized cell (>128 KiB) inside a range disables both buttons with upfront preflight error.
  const oversizedCell = `ok\t${"z".repeat(MAX_EDIT_REQUEST_BYTES)}`;
  assert.equal(paste(oversizedCell).defaultPrevented, true);
  assert.equal(elements["apply-range-paste"].disabled, true);
  assert.equal(elements["paste-as-text"].disabled, true);
  assert.match(elements["paste-status"].textContent, /128 KiB/i);
  controller.cancel();
  assert.deepEqual(errors, []);
});

test("single-cell spreadsheet paste decodes trailing newlines and RFC-4180 quotes cleanly into inline edits", async () => {
  const makeDialogEl = () => {
    const listeners = new Map();
    return {
      open: false,
      disabled: false,
      textContent: "",
      addEventListener(type, fn) {
        listeners.set(type, fn);
      },
      replaceChildren() {},
      append() {},
      showModal() {
        this.open = true;
      },
      close() {
        this.open = false;
      },
      focus() {},
    };
  };
  for (const [raw, expectedInput, expectedCommit] of [
    ["100\r\n", "100", { kind: "number", value: 100 }],
    ["hello\r\n", "hello", { kind: "text", value: "hello" }],
    ["TRUE\r\n", "TRUE", { kind: "boolean", value: true }],
    ["#N/A\r\n", "#N/A", { kind: "error", value: "#N/A" }],
    ["\r\n", "", { kind: "blank" }],
    [
      '"line1\r\nline2"\r\n',
      "line1\nline2",
      { kind: "text", value: "line1\nline2" },
    ],
    [
      '"say ""hi""\r\nnow"\r\n',
      'say "hi"\nnow',
      { kind: "text", value: 'say "hi"\nnow' },
    ],
  ]) {
    assert.deepEqual(classifyClipboardPaste(raw, { hasDraft: false }), {
      kind: "single-cell",
      value: expectedInput,
    });
    const env = setupGrid({
      readCell: async () => ({
        value: { kind: "text", value: "initial" },
        formatted: "initial",
      }),
    });
    await flush();
    const pasteElements = {
      "document-surface": env.surface,
      "paste-dialog": makeDialogEl(),
      "paste-status": makeDialogEl(),
      "paste-summary": makeDialogEl(),
      "paste-preview": makeDialogEl(),
      "apply-range-paste": makeDialogEl(),
      "paste-as-text": makeDialogEl(),
      "cancel-range-paste": makeDialogEl(),
    };
    createRangePasteController({
      grid: env.grid,
      elements: pasteElements,
      showError: (error) => env.calls.errors.push(error),
    });

    const event = await env.surface.fire("paste", {
      isComposing: false,
      clipboardData: { getData: () => raw },
    });
    assert.equal(event.prevented, true, raw);
    assert.equal(pasteElements["paste-dialog"].open, false, raw);
    assert.equal(env.grid.hasDraft(), true, raw);
    assert.equal(env.input.value, expectedInput, raw);

    await env.input.fire("keydown", { key: "Enter" });
    assert.equal(env.calls.commits.length, 1, raw);
    assert.deepEqual(env.calls.commits[0][1], expectedCommit, raw);
    assert.deepEqual(env.calls.errors, [], raw);
  }
});
