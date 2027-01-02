import test from "node:test";
import assert from "node:assert/strict";
import {
  gridCells,
  gridPointer,
  inlineCellValue,
  inlineEditText,
} from "../src/grid-editor.js";

import {
  setup,
  element,
  deferred,
  flush,
  interaction,
} from "./support/grid-editor.mjs";

test("tiled view hides a retained grid and rejects selection, edit and paste before any write", async () => {
  const env = setup();
  await flush();
  const captured = env.grid.getPasteTarget();
  env.state.displayKind = "tiled";
  env.grid.update();
  assert.equal(env.layer.hidden, true);
  assert.equal(env.input.disabled, true);
  assert.equal(env.grid.getPasteTarget(), null);
  assert.equal(await env.grid.select(0, 2), false);
  assert.equal(await env.grid.beginEdit("blocked"), false);
  assert.equal(await env.grid.applyRange(captured, [[{ kind: "number", value: 5 }]]), false);
  assert.equal(env.calls.commits.length + env.calls.ranges.length, 0);
});

test("range paste keeps the draft on failure and clears it only after one successful transaction", async () => {
  let fail = true;
  const env = setup({
    commitRangeEdit: async () => {
      if (fail) throw new Error("Merged cell interior");
      return true;
    },
  });
  await flush();
  await env.grid.beginEdit("original draft");
  const target = env.grid.getPasteTarget();
  const values = [[{ kind: "number", value: 2 }, { kind: "blank" }]];
  assert.equal(await env.grid.applyRange(target, values), false);
  assert.equal(env.input.value, "original draft");
  assert.equal(env.grid.hasChanges(), true);
  assert.equal(env.calls.commits.length, 0);
  fail = false;
  assert.equal(await env.grid.applyRange(target, values), true);
  assert.equal(env.grid.hasDraft(), false);
  assert.equal(env.calls.ranges.length, 2);
  assert.deepEqual(env.calls.ranges[1][1], values);
});

test("range paste is unavailable in read-only, busy, IME and stale-open contexts", async () => {
  assert.equal(setup({ readOnly: true }).grid.getPasteTarget(), null);
  const env = setup();
  await flush();
  const target = env.grid.getPasteTarget();
  env.state.openGeneration = 1;
  assert.equal(await env.grid.applyRange(target, [[{ kind: "blank" }]]), false);
  assert.equal(env.calls.ranges.length, 0);
  env.state.busy = true;
  assert.equal(env.grid.getPasteTarget(), null);
  env.state.busy = false;
  await env.input.fire("compositionstart");
  assert.equal(env.grid.getPasteTarget(), null);
});

test("a late range completion cannot clear a draft or focus a replacement workbook", async () => {
  const pending = deferred();
  const env = setup({ commitRangeEdit: () => pending.promise });
  await flush();
  await env.grid.beginEdit("keep me");
  const applying = env.grid.applyRange(env.grid.getPasteTarget(), [
    [{ kind: "blank" }],
  ]);
  env.state.openGeneration = 1;
  pending.resolve(true);
  assert.equal(await applying, false);
  assert.equal(env.input.value, "keep me");
  assert.equal(env.grid.hasChanges(), true);
});

test("large-grid selection and Tab avoid linear lookup and arrows avoid candidate sorting", async () => {
  const env = setup();
  const cells = Array.from({ length: 10_000 }, (_, i) => [
    Math.floor(i / 100),
    i % 100,
    (i % 100) * 50,
    Math.floor(i / 100) * 20,
    50,
    20,
  ]);
  env.grid.mount(
    { schemaVersion: 1, width: 5000, height: 2000, cells },
    env.svg,
  );
  await flush();
  assert.equal(await env.grid.select("50", 50), false);
  const originals = Object.fromEntries(
    ["find", "findIndex", "filter", "sort"].map((key) => [
      key,
      Array.prototype[key],
    ]),
  );
  const scans = [];
  try {
    for (const [key, original] of Object.entries(originals))
      Array.prototype[key] = function (...args) {
        if (this.length >= 100 && this[0]?.reference) scans.push(key);
        return Reflect.apply(original, this, args);
      };
    await env.grid.select(50, 50);
    await env.input.fire("keydown", { key: "Tab" });
    await env.input.fire("keydown", { key: "ArrowDown" });
    assert.equal(env.outline.dataset.reference, "AZ52");
    assert.deepEqual(scans, []);
  } finally {
    for (const [key, original] of Object.entries(originals))
      Array.prototype[key] = original;
  }
});

test("inline values preserve text intent and date serials without fabricating formula caches", () => {
  for (const [text, expected] of [
    ["", { kind: "blank" }],
    ["'00123", { kind: "text", value: "00123" }],
    ["00123", { kind: "text", value: "00123" }],
    ["12.5", { kind: "number", value: 12.5 }],
    ["-.5", { kind: "number", value: -0.5 }],
    ["1e3", { kind: "number", value: 1000 }],
    ["TRUE", { kind: "boolean", value: true }],
    ["false", { kind: "boolean", value: false }],
    ["=SUM(A1:A2)", { kind: "formula-auto", formula: "SUM(A1:A2)" }],
    ["'=1", { kind: "text", value: "=1" }],
    [" 12 ", { kind: "text", value: " 12 " }],
    ["9/7/2026", { kind: "text", value: "9/7/2026" }],
  ])
    assert.deepEqual(inlineCellValue(text), expected);
  assert.deepEqual(inlineCellValue("45200.5", { kind: "date", value: 1 }), {
    kind: "date",
    value: 45200.5,
  });
  assert.throws(() => inlineCellValue("="), /formula/);
  assert.throws(() => inlineCellValue("1e999"), /finite/);
});

test("interactive geometry rejects invalid bounds, duplicates, and non-finite boxes", () => {
  assert.deepEqual(
    gridCells(interaction).map((cell) => cell.reference),
    ["A1", "C1", "A3", "C3"],
  );
  for (const cell of [
    [-1, 0, 0, 0, 1, 1],
    [0, 16384, 0, 0, 1, 1],
    [0, 0, 0, 0, 0, 1],
    [0, 0, NaN, 0, 1, 1],
    [0, 0, -1, 0, 10, 10],
    [0, 0, 149, 0, 2, 10],
    [0, 0, 0, 39, 1, 2],
  ]) {
    assert.throws(
      () => gridCells({ ...interaction, cells: [cell] }),
      /geometry/,
    );
  }
  assert.throws(
    () =>
      gridCells({
        ...interaction,
        cells: [interaction.cells[0], interaction.cells[0]],
      }),
    /geometry/,
  );
  assert.throws(
    () => gridCells({ ...interaction, schemaVersion: 2 }),
    /geometry/,
  );
  assert.throws(
    () => gridCells({ ...interaction, cells: new Array(250_001) }),
    /geometry/,
  );
});

test("pointer conversion includes SVG CSS scale and safely rejects detached or singular transforms", () => {
  const { svg } = setup();
  assert.deepEqual(gridPointer(svg, 320, 60), { x: 110, y: 5 });
  assert.equal(gridPointer({ getScreenCTM: () => null }, 1, 1), null);
  assert.equal(
    gridPointer(
      {
        getScreenCTM: () => ({
          inverse() {
            throw new Error("singular");
          },
        }),
      },
      1,
      1,
    ),
    null,
  );
  assert.equal(gridPointer(svg, Infinity, 1), null);
});

test("mount creates a single transparent native input over the exact merged anchor box", async () => {
  const { grid, input, outline, layer, surface, calls } = setup();
  await flush();
  assert.equal(outline.dataset.reference, "A1");
  assert.equal(outline.style.width, "200px");
  assert.equal(outline.style.height, "40px");
  assert.equal(
    input.style.fontSize,
    "28px",
    "inline text follows the SVG screen scale",
  );
  assert.equal(input.hidden, false);
  assert.equal(layer.parentElement, surface);
  assert.equal(layer.classList.contains("is-editing"), false);
  assert.equal(grid.hasDraft(), false);
  assert.deepEqual(calls.reads, [["one", 0, 0, 0]]);
});

test("pointer hits retain source coordinates and inspector same-cell selection cannot recurse", async () => {
  const { surface, outline, grid, calls } = setup();
  await surface.fire("pointerdown", { clientX: 320, clientY: 60, button: 0 });
  assert.equal(outline.dataset.reference, "C1");
  assert.equal(outline.style.left, "200px");
  const count = calls.selections.length;
  await grid.select(0, 2, { focus: false });
  assert.equal(calls.selections.length, count);
  assert.equal(
    await grid.select(0, 1),
    false,
    "covered merged-cell coordinate must not exist",
  );
});

test("one painted-cell click opens the existing value without changing the workbook", async () => {
  const { surface, input, grid, calls } = setup();
  await surface.fire("pointerdown", { clientX: 320, clientY: 60, button: 0 });
  assert.equal(grid.hasDraft(), true);
  assert.equal(input.value, "10");
  assert.equal(input.selectionStart, 2);
  assert.equal(grid.hasChanges(), false);
  assert.deepEqual(calls.commits, []);
});

test("one selected-input click edits, then native caret and word selection remain untouched", async () => {
  const { surface, input, grid } = setup();
  await flush();
  await surface.fire("pointerdown", { target: input, button: 0 });
  assert.equal(grid.hasDraft(), true);
  assert.equal(input.value, "10");
  input.setSelectionRange(1, 1);
  const click = await surface.fire("pointerdown", { target: input, button: 0 });
  assert.equal(click.prevented, false);
  assert.equal(input.selectionStart, 1);
  const doubleClick = await surface.fire("dblclick", { target: input });
  assert.equal(doubleClick.prevented, false);
  assert.equal(input.selectionStart, 1);
});

test("clicking through unchanged cells never coerces source values or adds history", async () => {
  for (const value of [
    { kind: "text", value: "TRUE" },
    { kind: "text", value: "123" },
    { kind: "text", value: "a\r\nb\rc" },
    {
      kind: "formula",
      formula: "UNKNOWN(1)",
      cached: { kind: "number", value: 8 },
    },
  ]) {
    const { surface, input, outline, grid, calls } = setup({
      readCell: async () => ({ value }),
    });
    await flush();
    await surface.fire("pointerdown", { target: input, button: 0 });
    await surface.fire("pointerdown", { clientX: 320, clientY: 60, button: 0 });
    assert.equal(outline.dataset.reference, "C1");
    assert.equal(grid.hasDraft(), true);
    assert.equal(grid.hasChanges(), false);
    await input.fire("keydown", { key: "Tab" });
    assert.deepEqual(calls.commits, []);
  }
});

test("one-click reads guard input until the existing value arrives and cannot reopen a cancelled draft", async () => {
  const pending = deferred();
  const { surface, input, grid } = setup({ readCell: () => pending.promise });
  await surface.fire("pointerdown", { target: input, button: 0 });
  assert.equal(grid.hasDraft(), true);
  assert.equal(input.disabled, true);
  await input.fire("keydown", { key: "7" });
  assert.equal(input.value, "");
  grid.cancel();
  pending.resolve({ value: { kind: "number", value: 42 } });
  await flush();
  assert.equal(grid.hasDraft(), false);
  assert.equal(input.value, "");
});

test("a delayed one-click read cannot edit a more recently clicked cell", async () => {
  const pending = deferred();
  const { surface, input, outline, grid } = setup({
    readCell: (_id, _sheet, row, col) =>
      row === 0 && col === 2
        ? pending.promise
        : { value: { kind: "text", value: "Current" } },
  });
  await surface.fire("pointerdown", { clientX: 320, clientY: 60, button: 0 });
  await surface.fire("pointerdown", { clientX: 320, clientY: 100, button: 0 });
  assert.equal(outline.dataset.reference, "C3");
  assert.equal(input.value, "Current");
  grid.cancel();
  pending.resolve({ value: { kind: "text", value: "Stale" } });
  await flush();
  assert.equal(grid.hasDraft(), false);
  assert.equal(outline.dataset.reference, "C3");
});

test("an unchanged composition remains protected when another cell is clicked", async () => {
  const { surface, input, outline, grid, calls } = setup();
  await flush();
  await surface.fire("pointerdown", { target: input, button: 0 });
  await input.fire("compositionstart");
  await surface.fire("pointerdown", { clientX: 320, clientY: 60, button: 0 });
  assert.equal(outline.dataset.reference, "A1");
  assert.equal(input.value, "10");
  assert.equal(grid.hasChanges(), true);
  assert.deepEqual(calls.commits, []);
});

test("a pending one-click editor becomes editable with its source value after loading", async () => {
  const pending = deferred();
  const { surface, input, grid } = setup({ readCell: () => pending.promise });
  await surface.fire("pointerdown", { target: input, button: 0 });
  assert.equal(input.disabled, true);
  pending.resolve({ value: { kind: "number", value: 42 } });
  await flush();
  assert.equal(input.disabled, false);
  assert.equal(input.value, "42");
  assert.equal(input.selectionStart, 2);
  assert.equal(grid.hasChanges(), false);
});

test("focused navigation reveals the cell while inspector synchronization never steals scroll", async () => {
  const { grid, outline } = setup();
  const reveals = [];
  outline.scrollIntoView = (options) => reveals.push(options);
  await grid.select(0, 2, { focus: false });
  assert.equal(reveals.length, 0);
  await grid.select(2, 0);
  assert.deepEqual(reveals, [{ block: "nearest", inline: "nearest" }]);
});

test("keyboard navigation skips hidden/covered cells and stays bounded to rendered anchors", async () => {
  const { input, outline, calls } = setup();
  await input.fire("keydown", { key: "ArrowRight" });
  assert.equal(outline.dataset.reference, "C1");
  await input.fire("keydown", { key: "Tab" });
  assert.equal(outline.dataset.reference, "A3");
  await input.fire("keydown", { key: "Tab", shiftKey: true });
  assert.equal(outline.dataset.reference, "C1");
  await input.fire("keydown", { key: "ArrowLeft" });
  assert.equal(outline.dataset.reference, "A1");
  await input.fire("keydown", { key: "ArrowLeft" });
  assert.equal(outline.dataset.reference, "A1");
  assert.deepEqual(calls.exits, []);
});

test("Tab and Shift+Tab focus real outside targets at the last and first cell", async () => {
  for (const [direction, row, col, shiftKey] of [
    ["next", 2, 2, false],
    ["previous", 0, 0, true],
  ]) {
    const { grid, input, calls, exitTargets } = setup();
    await grid.select(row, col);
    const event = await input.fire("keydown", { key: "Tab", shiftKey });
    assert.equal(event.prevented, true);
    assert.equal(event.stopped, true);
    assert.deepEqual(calls.exits, [direction]);
    assert.equal(exitTargets[direction].focused, true);
    assert.deepEqual(calls.commits, []);
    assert.equal(grid.hasDraft(), false);
  }
});

test("edge Tab waits for its own async commit and remount before moving focus", async () => {
  for (const [direction, row, col, shiftKey] of [
    ["next", 2, 2, false],
    ["previous", 0, 0, true],
  ]) {
    const pending = deferred();
    const fixture = setup({
      commitCellEdit: () => {
        fixture.grid.mount(interaction, fixture.svg);
        return pending.promise;
      },
    });
    await fixture.grid.select(row, col);
    await fixture.grid.beginEdit("77");
    const event = await fixture.input.fire("keydown", { key: "Tab", shiftKey });
    assert.equal(
      event.prevented,
      true,
      "default is cancelled before the async write",
    );
    assert.deepEqual(fixture.calls.exits, []);
    assert.equal(fixture.grid.hasDraft(), true);
    pending.resolve(true);
    await flush();
    assert.deepEqual(fixture.calls.exits, [direction]);
    assert.equal(fixture.exitTargets[direction].focused, true);
    assert.equal(fixture.grid.hasDraft(), false);
    assert.equal(fixture.calls.commits.length, 1);
  }
});

test("edge Tab preserves failed or stale drafts without moving focus", async () => {
  for (const outcome of ["failed", "rejected", "stale"]) {
    const pending = deferred();
    const { grid, state, input, calls } = setup({
      commitCellEdit: () => pending.promise,
    });
    await grid.select(2, 2);
    await grid.beginEdit("77");
    await input.fire("keydown", { key: "Tab" });
    if (outcome === "failed") pending.reject(new Error("Save failed"));
    else if (outcome === "rejected") pending.resolve(false);
    else {
      state.documentId = "another workbook";
      pending.resolve(true);
    }
    await flush();
    assert.deepEqual(calls.exits, [], outcome);
    assert.equal(grid.hasDraft(), true, outcome);
    assert.equal(input.value, "77", outcome);
  }
});

test("failed keyboard commits restore the retained draft after disabling blurs the input", async () => {
  for (const key of ["Tab", "Enter"]) {
    for (const outcome of ["failed", "rejected"]) {
      const pending = deferred();
      const { grid, input, calls } = setup({
        commitCellEdit: () => pending.promise,
      });
      const document = { activeElement: null, body: element() };
      input.ownerDocument = document;
      await grid.select(2, 2);
      await grid.beginEdit("=UNKNOWNFUNCTION()");
      assert.equal(document.activeElement, input);
      await input.fire("keydown", { key });
      assert.equal(input.disabled, true);
      assert.equal(document.activeElement, document.body);
      if (outcome === "failed")
        pending.reject(new Error("Unsupported formula"));
      else pending.resolve(false);
      await flush();
      assert.equal(input.disabled, false);
      assert.equal(document.activeElement, input, `${key}: ${outcome}`);
      assert.equal(input.value, "=UNKNOWNFUNCTION()");
      assert.equal(grid.hasDraft(), true);
      assert.deepEqual(calls.exits, []);
    }
  }
});

test("failed commits never steal focus after a user focus move or workbook change", async () => {
  for (const outcome of ["other-control", "stale", "toolbar"]) {
    const pending = deferred();
    const { grid, state, input } = setup({
      commitCellEdit: () => pending.promise,
    });
    const document = { activeElement: null, body: element() };
    input.ownerDocument = document;
    await grid.select(2, 2);
    await grid.beginEdit("77");
    const otherControl = element();
    if (outcome === "toolbar") document.activeElement = otherControl;
    const committing = grid.commit();
    if (outcome === "other-control") document.activeElement = otherControl;
    if (outcome === "stale") state.documentId = "another workbook";
    pending.resolve(false);
    assert.equal(await committing, false);
    assert.equal(
      document.activeElement,
      outcome === "stale" ? document.body : otherControl,
    );
    assert.equal(grid.hasDraft(), true);
    assert.equal(input.value, "77");
  }
});

test("edge Tab can exit when its committed blank removes the last rendered cell", async () => {
  const fixture = setup({
    commitCellEdit: async () => {
      fixture.grid.mount(
        { ...interaction, cells: interaction.cells.slice(0, 1) },
        fixture.svg,
      );
      return true;
    },
  });
  await fixture.grid.select(2, 2);
  await fixture.grid.beginEdit("");
  await fixture.input.fire("keydown", { key: "Tab" });
  assert.equal(fixture.grid.hasDraft(), false);
  assert.deepEqual(fixture.calls.commits[0][1], { kind: "blank" });
  assert.deepEqual(fixture.calls.exits, ["next"]);
  assert.equal(fixture.exitTargets.next.focused, true);
});

test("edge Tab preserves selection when no outside target can accept focus", async () => {
  const { grid, input, outline, calls, exitTargets } = setup({
    focusOutsideGrid: () => false,
  });
  await grid.select(2, 2);
  await input.fire("keydown", { key: "Tab" });
  assert.deepEqual(calls.exits, ["next"]);
  assert.equal(exitTargets.next.focused, undefined);
  assert.equal(outline.dataset.reference, "C3");
  assert.equal(grid.hasDraft(), false);
  assert.deepEqual(calls.commits, []);
});

test("a successful edge commit does not steal focus from another control", async () => {
  const pending = deferred();
  const { grid, input, calls } = setup({
    commitCellEdit: () => pending.promise,
  });
  const document = { activeElement: input, body: element() };
  input.ownerDocument = document;
  await grid.select(2, 2);
  await grid.beginEdit("77");
  await input.fire("keydown", { key: "Tab" });
  const otherControl = element();
  document.activeElement = otherControl;
  pending.resolve(true);
  await flush();
  assert.equal(grid.hasDraft(), false);
  assert.deepEqual(calls.exits, []);
  assert.equal(document.activeElement, otherControl);
});

test("edge Tab leaves IME composition to the native input without committing", async () => {
  const { grid, input, calls } = setup();
  await grid.select(2, 2);
  await input.fire("compositionstart");
  input.value = "한글";
  await input.fire("input");
  const event = await input.fire("keydown", { key: "Tab", isComposing: true });
  assert.equal(event.prevented, false);
  assert.deepEqual(calls.exits, []);
  assert.deepEqual(calls.commits, []);
  assert.equal(grid.hasDraft(), true);
});

test("F2/Enter edit the selected source value; Escape and blur never write", async () => {
  const { grid, input, calls } = setup();
  await input.fire("keydown", { key: "F2" });
  assert.equal(input.value, "10");
  input.value = "draft";
  await input.fire("input");
  await input.fire("blur");
  assert.equal(grid.hasDraft(), true);
  assert.deepEqual(calls.commits, []);
  await input.fire("keydown", { key: "Escape" });
  assert.equal(grid.hasDraft(), false);
  await input.fire("keydown", { key: "Enter" });
  assert.equal(grid.hasDraft(), true);
  assert.equal(input.value, "10");
});

test("typing replaces a selected cell and Enter commits before navigating down", async () => {
  const { grid, input, calls, outline } = setup();
  await input.fire("keydown", { key: "7" });
  assert.equal(input.value, "7");
  await input.fire("keydown", { key: "Enter" });
  assert.equal(grid.hasDraft(), false);
  assert.equal(calls.commits.length, 1);
  assert.deepEqual(calls.commits[0][1], { kind: "number", value: 7 });
  assert.equal(calls.commits[0][0].row, 0);
  assert.equal(calls.commits[0][0].col, 0);
  assert.equal(outline.dataset.reference, "A3");
});

test("native IME Enter confirms composition without committing the cell", async () => {
  let clock = 1000;
  const { grid, input, calls } = setup({ now: () => clock });
  await flush();
  await input.fire("compositionstart");
  input.value = "한글";
  await input.fire("input");
  await input.fire("keydown", {
    key: "Enter",
    isComposing: true,
    keyCode: 229,
  });
  assert.equal(await grid.commit(), false);
  assert.deepEqual(calls.commits, []);
  await input.fire("compositionend");
  assert.equal(grid.hasDraft(), true);
  clock += 60;
  await input.fire("keydown", { key: "Enter" });
  assert.deepEqual(calls.commits[0][1], { kind: "text", value: "한글" });
});

test("Safari/WebKit and Linux IME Enter immediately after compositionend does not commit", async () => {
  let clock = 1000;
  const { grid, input, outline, calls } = setup({ now: () => clock });
  await flush();
  await input.fire("compositionstart");
  input.value = "한글";
  await input.fire("input");
  await input.fire("compositionend");
  // Immediate post-compositionend Enter (same tick, isComposing=false) is absorbed.
  const immediate = await input.fire("keydown", {
    key: "Enter",
    isComposing: false,
  });
  assert.equal(immediate.prevented, true);
  assert.equal(immediate.stopped, true);
  assert.equal(grid.hasDraft(), true);
  assert.equal(outline.dataset.reference, "A1");
  assert.deepEqual(calls.commits, []);
  // A subsequent intentional Enter commits cleanly and advances down.
  await input.fire("keydown", { key: "Enter", isComposing: false });
  assert.equal(grid.hasDraft(), false);
  assert.deepEqual(calls.commits[0][1], { kind: "text", value: "한글" });
  assert.equal(outline.dataset.reference, "A3");

  // Also guard within the 50ms window (e.g. 40ms later on IBus/Fcitx) and clear on non-Enter keys.
  await input.fire("compositionstart");
  input.value = "조합";
  await input.fire("input");
  await input.fire("compositionend");
  clock += 40;
  const delayed = await input.fire("keydown", {
    key: "Enter",
    isComposing: false,
  });
  assert.equal(delayed.prevented, true);
  assert.equal(grid.hasDraft(), true);
  assert.equal(calls.commits.length, 1);
  // keyCode 229 is also ignored without committing.
  await input.fire("keydown", { key: "Enter", keyCode: 229 });
  assert.equal(calls.commits.length, 1);
  // Modified Enter (Ctrl/Alt/Meta+Enter) right after compositionend is not swallowed by the IME guard.
  await input.fire("compositionstart");
  input.value = "단축";
  await input.fire("input");
  await input.fire("compositionend");
  for (const mod of [{ ctrlKey: true }, { altKey: true }, { metaKey: true }]) {
    const ev = await input.fire("keydown", { key: "Enter", ...mod });
    assert.equal(ev.prevented, false, JSON.stringify(mod));
    assert.equal(grid.hasDraft(), true, JSON.stringify(mod));
  }
  // Plain Enter within 50ms is still absorbed because modified Enter did not clear the guard.
  const stillGuarded = await input.fire("keydown", { key: "Enter" });
  assert.equal(stillGuarded.prevented, true);
  assert.equal(grid.hasDraft(), true);
  assert.equal(calls.commits.length, 1);

  // Typing a non-Enter key clears any guard and allows immediate Enter commit.
  await input.fire("compositionstart");
  input.value = "완료";
  await input.fire("input");
  await input.fire("compositionend");
  await input.fire("keydown", { key: "a" });
  input.value = "완료a";
  await input.fire("input");
  await input.fire("keydown", { key: "Enter" });
  assert.equal(calls.commits.length, 2);
  assert.deepEqual(calls.commits[1][1], { kind: "text", value: "완료a" });
});

test("transient readCell failure clears readPromise so beginEdit, cancel, and re-select recover", async () => {
  let fail = true;
  const env = setup({
    readCell: async () => {
      if (fail) throw new Error("Transient worker hiccup");
      return { value: { kind: "number", value: 42 }, formatted: "42" };
    },
  });
  await flush();
  // Initial mount read failed on A1.
  assert.equal(env.calls.reads.length, 1);
  assert.equal(env.calls.errors.length, 1);

  // Recover: beginEdit() must retry readCell instead of reusing the failed settled promise.
  fail = false;
  const started = await env.grid.beginEdit();
  assert.equal(started, true);
  assert.equal(env.calls.reads.length, 2);
  assert.equal(env.input.disabled, false);
  assert.equal(env.input.value, "42");
  env.grid.cancel();

  // Failure during beginEdit followed by recovery on cancel() and re-select.
  fail = true;
  await env.grid.select(0, 2);
  assert.equal(env.calls.reads.length, 3);
  const failedEdit = await env.grid.beginEdit();
  assert.equal(failedEdit, false);
  assert.equal(env.calls.reads.length, 4);
  assert.equal(env.input.disabled, true);

  fail = false;
  env.grid.cancel();
  await flush();
  assert.equal(env.calls.reads.length, 5);
  assert.equal(env.input.disabled, false);
  // Now editing C1 succeeds immediately from cached recovered read.
  assert.equal(await env.grid.beginEdit(), true);
  assert.equal(env.input.disabled, false);
  assert.equal(env.input.value, "42");
});

test("an out-of-order read never replaces the selected cell or typed draft", async () => {
  const pending = deferred();
  const { grid, input, outline } = setup({
    readCell: async (_id, _sheet, _row, col) =>
      col === 0
        ? pending.promise
        : { value: { kind: "text", value: "Current" } },
  });
  await grid.select(0, 2);
  await grid.beginEdit("Keep me");
  pending.resolve({ value: { kind: "text", value: "Stale" } });
  await flush();
  assert.equal(outline.dataset.reference, "C1");
  assert.equal(input.value, "Keep me");
});

test("a stale document or sheet cannot receive an inline draft commit", async () => {
  const { grid, state, calls, input } = setup();
  await grid.beginEdit("new");
  state.documentId = "two";
  assert.equal(await grid.commit(), false);
  assert.equal(grid.hasDraft(), true);
  assert.equal(input.value, "new");
  assert.deepEqual(calls.commits, []);
});

test("worker formula errors preserve the complete draft and permit a corrected retry", async () => {
  let fail = true;
  const { grid, input, calls } = setup({
    commitCellEdit: async () => {
      if (fail)
        throw new Error(
          "Unsupported formula: no deterministic cache available",
        );
      return true;
    },
  });
  await grid.beginEdit("=UNSUPPORTED(A1)");
  assert.equal(await grid.commit(), false);
  assert.equal(input.value, "=UNSUPPORTED(A1)");
  assert.equal(grid.hasDraft(), true);
  fail = false;
  input.value = "=1+2";
  assert.equal(await grid.commit(), true);
  assert.deepEqual(calls.commits[1][1], {
    kind: "formula-auto",
    formula: "1+2",
  });
});

test("own-commit remount preserves draft until success and blocks simultaneous commands", async () => {
  const pending = deferred();
  const fixture = setup({
    commitCellEdit: async () => {
      fixture.state.busy = true;
      fixture.grid.update();
      fixture.state.busy = false;
      fixture.grid.mount(interaction, fixture.svg);
      return pending.promise;
    },
  });
  await fixture.grid.beginEdit("77");
  const commit = fixture.grid.commit();
  assert.equal(fixture.input.value, "77");
  assert.equal(fixture.grid.hasDraft(), true);
  assert.equal(await fixture.grid.commit(), false);
  assert.equal(fixture.grid.cancel(), false);
  pending.resolve(true);
  assert.equal(await commit, true);
  assert.equal(fixture.grid.hasDraft(), false);
  assert.equal(fixture.outline.dataset.reference, "A1");
});

test("a late successful write cannot clear a draft for a now-different document", async () => {
  const pending = deferred();
  const { grid, state, input } = setup({
    commitCellEdit: () => pending.promise,
  });
  await grid.beginEdit("77");
  const commit = grid.commit();
  state.documentId = "two";
  pending.resolve(true);
  assert.equal(await commit, false);
  assert.equal(grid.hasDraft(), true);
  assert.equal(input.value, "77");
});

test("read-only, page, and busy states cannot start inline editing", async () => {
  for (const mode of ["host", "format", "page", "busy"]) {
    const { grid, state, calls } = setup({ readOnly: mode === "host" });
    if (mode === "format") state.editState.capability = "read-only";
    if (mode === "page") state.mode = "page";
    if (mode === "busy") state.busy = true;
    grid.update();
    assert.equal(await grid.beginEdit("99"), false, mode);
    assert.equal(
      await grid.commit(),
      true,
      "no draft must not block latest-open requests",
    );
    assert.deepEqual(calls.commits, []);
  }
});

test("clicking another cell while drafting does not save or discard that draft", async () => {
  const { grid, surface, outline, input, calls } = setup();
  await grid.beginEdit("do not lose");
  await surface.fire("pointerdown", { clientX: 320, clientY: 60, button: 0 });
  assert.equal(outline.dataset.reference, "A1");
  assert.equal(input.value, "do not lose");
  assert.deepEqual(calls.commits, []);
});

test("read-only host and format select cells via pointer, merged interior, and arrows without editing", async () => {
  for (const mode of ["host", "format"]) {
    const env = setup({
      readOnly: mode === "host",
      readCell: async (_id, _sheet, row, col) =>
        row === 2 && col === 2
          ? {
              value: {
                kind: "formula",
                formula: "SUM(A1:A2)",
                cached: { kind: "number", value: 30 },
              },
              formatted: "30",
            }
          : { value: { kind: "text", value: `${row}:${col}` }, formatted: `${row}:${col}` },
    });
    if (mode === "format") {
      env.state.editState.capability = "read-only";
      env.grid.update();
    }
    await flush();
    const doc = { activeElement: null, body: element() };
    env.surface.ownerDocument = doc;
    env.input.ownerDocument = doc;

    assert.equal(env.layer.hidden, false, mode);
    assert.equal(env.layer.classList.contains("is-readonly"), true, mode);
    assert.equal(env.outline.hidden, false, mode);
    assert.equal(env.outline.dataset.reference, "A1", mode);
    assert.equal(env.input.hidden, true, mode);
    assert.equal(env.input.disabled, true, mode);
    assert.equal(env.surface.classList.contains("grid-active"), true, mode);

    // Click C1 (x=100..150 -> clientX=300..400, y=0..20 -> clientY=50..90).
    await env.surface.fire("pointerdown", { clientX: 320, clientY: 60, button: 0 });
    assert.equal(env.outline.dataset.reference, "C1", mode);
    assert.equal(doc.activeElement, env.surface, mode);
    assert.equal(env.grid.hasDraft(), false, mode);
    assert.equal(env.input.hidden, true, mode);
    assert.equal(env.calls.selections.at(-1)?.reference, "C1", mode);

    // Click interior of merged A1:B1 (x=75 -> clientX=250, y=10 -> clientY=70) selects anchor A1.
    await env.surface.fire("pointerdown", { clientX: 250, clientY: 70, button: 0 });
    assert.equal(env.outline.dataset.reference, "A1", mode);
    assert.equal(env.calls.selections.at(-1)?.reference, "A1", mode);

    // Arrow keys navigate while surface has focus.
    const right = await env.surface.fire("keydown", { key: "ArrowRight" });
    assert.equal(right.prevented, true, mode);
    assert.equal(env.outline.dataset.reference, "C1", mode);
    const down = await env.surface.fire("keydown", { key: "ArrowDown" });
    assert.equal(down.prevented, true, mode);
    assert.equal(env.outline.dataset.reference, "C3", mode);
    const left = await env.surface.fire("keydown", { key: "ArrowLeft" });
    assert.equal(left.prevented, true, mode);
    assert.equal(env.outline.dataset.reference, "A3", mode);
    const up = await env.surface.fire("keydown", { key: "ArrowUp" });
    assert.equal(up.prevented, true, mode);
    assert.equal(env.outline.dataset.reference, "A1", mode);
    assert.equal(env.grid.hasDraft(), false, mode);
    assert.deepEqual(env.calls.commits, [], mode);
  }
});

test("read-only grid leaves Tab/Shift+Tab to native focus and blocks edit triggers and paste", async () => {
  const env = setup({ readOnly: true });
  await flush();
  await env.grid.select(0, 2);
  for (const eventDetails of [
    { key: "Tab" },
    { key: "Tab", shiftKey: true },
    { key: "Enter" },
    { key: "F2" },
    { key: "Backspace" },
    { key: "Delete" },
    { key: "a" },
    { key: "=" },
    { key: "ArrowRight", ctrlKey: true },
  ]) {
    const event = await env.surface.fire("keydown", eventDetails);
    assert.equal(event.prevented, false, JSON.stringify(eventDetails));
    assert.equal(env.grid.hasDraft(), false, JSON.stringify(eventDetails));
    assert.equal(env.input.hidden, true, JSON.stringify(eventDetails));
    assert.equal(env.input.disabled, true, JSON.stringify(eventDetails));
  }
  await env.input.fire("compositionstart");
  await env.input.fire("input");
  assert.equal(env.grid.hasDraft(), false);
  assert.equal(env.grid.getPasteTarget(), null);
  assert.equal(await env.grid.beginEdit("blocked"), false);
  assert.deepEqual(env.calls.commits, []);
  assert.deepEqual(env.calls.ranges, []);
  assert.equal(env.outline.dataset.reference, "C1");
});

test("focused re-click on the active anchor notifies selection while focus:false does not recurse", async () => {
  const env = setup({ readOnly: true });
  await flush();
  const initialCount = env.calls.selections.length;
  await env.grid.select(0, 0, { focus: false });
  assert.equal(env.calls.selections.length, initialCount);
  await env.surface.fire("pointerdown", { clientX: 250, clientY: 70, button: 0 });
  assert.equal(env.calls.selections.length, initialCount + 1);
  assert.equal(env.calls.selections.at(-1)?.reference, "A1");
});

test("invalidate clears read-only overlay cleanly for plain-SVG fallback", async () => {
  const env = setup({ readOnly: true });
  await flush();
  assert.equal(env.surface.getAttribute("aria-describedby"), "grid-status");
  env.grid.invalidate();
  assert.equal(env.layer.hidden, true);
  assert.equal(env.layer.classList.contains("is-readonly"), false);
  assert.equal(env.outline.hidden, true);
  assert.equal(env.input.hidden, true);
  assert.equal(env.surface.classList.contains("grid-active"), false);
  assert.equal(env.surface.getAttribute("aria-describedby"), "grid-status");
  const count = env.calls.selections.length;
  await env.surface.fire("pointerdown", { clientX: 320, clientY: 60, button: 0 });
  await env.surface.fire("keydown", { key: "ArrowRight" });
  assert.equal(env.calls.selections.length, count);
  assert.deepEqual(env.calls.errors, []);
});

test("inline editing escapes ambiguous text cells and preserves Excel error literals", async () => {
  for (const [cell, expectedEdit, editedInput, expectedCommitted] of [
    [
      { kind: "text", value: "'notes" },
      "''notes",
      "''notes!",
      { kind: "text", value: "'notes!" },
    ],
    [
      { kind: "text", value: "=1+1" },
      "'=1+1",
      "'=1+2",
      { kind: "text", value: "=1+2" },
    ],
    [
      { kind: "text", value: "100" },
      "'100",
      "'1000",
      { kind: "text", value: "1000" },
    ],
    [
      { kind: "text", value: "-2.5" },
      "'-2.5",
      "'-2.50",
      { kind: "text", value: "-2.50" },
    ],
    [
      { kind: "text", value: "TRUE" },
      "'TRUE",
      "'FALSE",
      { kind: "text", value: "FALSE" },
    ],
    [
      { kind: "text", value: "false" },
      "'false",
      "'true",
      { kind: "text", value: "true" },
    ],
    [
      { kind: "text", value: "#N/A" },
      "'#N/A",
      "'#REF!",
      { kind: "text", value: "#REF!" },
    ],
    [
      { kind: "text", value: "#div/0!" },
      "'#div/0!",
      "'#VALUE!",
      { kind: "text", value: "#VALUE!" },
    ],
    [
      { kind: "text", value: "00123" },
      "00123",
      "00124",
      { kind: "text", value: "00124" },
    ],
    [
      { kind: "text", value: "plain text" },
      "plain text",
      "plain text!",
      { kind: "text", value: "plain text!" },
    ],
    [
      { kind: "error", value: "#DIV/0!" },
      "#DIV/0!",
      "#ref!",
      { kind: "error", value: "#REF!" },
    ],
    [
      { kind: "error", value: "#N/A" },
      "#N/A",
      "#SPILL!",
      { kind: "error", value: "#SPILL!" },
    ],
    [
      { kind: "error", value: "#VALUE!" },
      "#VALUE!",
      "'#VALUE!",
      { kind: "text", value: "#VALUE!" },
    ],
    [
      { kind: "error", value: "#DATA!" },
      "#DATA!",
      "#data!",
      { kind: "error", value: "#DATA!" },
    ],
    [
      { kind: "text", value: "#DATA!" },
      "'#DATA!",
      "'#DATA! ",
      { kind: "text", value: "#DATA! " },
    ],
  ]) {
    assert.equal(inlineEditText(cell), expectedEdit);
    assert.deepEqual(inlineCellValue(inlineEditText(cell), cell), cell);
    assert.deepEqual(inlineCellValue(editedInput, cell), expectedCommitted);

    const env = setup({ readCell: async () => ({ value: cell, formatted: String(cell.value ?? "") }) });
    await flush();
    await env.input.fire("keydown", { key: "F2" });
    assert.equal(env.input.value, expectedEdit);
    env.input.value = editedInput;
    await env.input.fire("input");
    await env.input.fire("keydown", { key: "Enter" });
    assert.deepEqual(env.calls.commits[0][1], expectedCommitted);
  }
  for (const literal of [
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
  ]) {
    assert.deepEqual(inlineCellValue(literal), { kind: "error", value: literal });
    assert.deepEqual(inlineCellValue(literal.toLowerCase()), {
      kind: "error",
      value: literal,
    });
  }
});

test("Ctrl+C copy writes selected cell text in read-only and editable modes without intercepting active selections", async () => {
  for (const mode of ["readonly-host", "readonly-format", "editable"]) {
    const env = setup({
      readOnly: mode === "readonly-host",
      readCell: async (_id, _sheet, row, col) =>
        row === 0 && col === 2
          ? {
              value: {
                kind: "formula",
                formula: "SUM(A1:A2)",
                cached: { kind: "number", value: 1200 },
              },
              formatted: "$1,200",
            }
          : {
              value: { kind: "text", value: "'notes" },
              formatted: "'notes",
            },
    });
    if (mode === "readonly-format") {
      env.state.editState.capability = "read-only";
      env.grid.update();
    }
    await flush();

    // Copy A1 (literal "'notes" must NOT include the inline edit escape quote).
    const copiedA1 = new Map();
    const copyEventA1 = await env.surface.fire("copy", {
      target: mode === "editable" ? env.input : env.surface,
      clipboardData: { setData: (type, val) => copiedA1.set(type, val) },
    });
    assert.equal(copyEventA1.prevented, true, mode);
    assert.equal(copiedA1.get("text/plain"), "'notes", mode);
    assert.equal(env.grid.hasDraft(), false, mode);
    assert.deepEqual(env.calls.commits, [], mode);

    // Move to C1 and copy formatted formula display value.
    await env.grid.select(0, 2);
    const copiedC1 = new Map();
    const copyEventC1 = await env.surface.fire("copy", {
      target: mode === "editable" ? env.input : env.surface,
      clipboardData: { setData: (type, val) => copiedC1.set(type, val) },
    });
    assert.equal(copyEventC1.prevented, true, mode);
    assert.equal(copiedC1.get("text/plain"), "$1,200", mode);

    // Do not intercept when a browser text selection is active.
    env.surface.ownerDocument = {
      getSelection: () => ({ toString: () => "selected text" }),
    };
    const skipped = new Map();
    const skippedEvent = await env.surface.fire("copy", {
      target: env.surface,
      clipboardData: { setData: (type, val) => skipped.set(type, val) },
    });
    assert.equal(skippedEvent.prevented, false, mode);
    assert.equal(skipped.size, 0, mode);
    env.surface.ownerDocument = null;
  }

  // Do not intercept copy when editing a cell draft in editable mode.
  const editable = setup();
  await flush();
  await editable.grid.beginEdit("draft text");
  const draftCopied = new Map();
  const draftEvent = await editable.surface.fire("copy", {
    target: editable.input,
    clipboardData: { setData: (type, val) => draftCopied.set(type, val) },
  });
  assert.equal(draftEvent.prevented, false);
  assert.equal(draftCopied.size, 0);
});

test("row-indexed hit-testing and 4-way navigation match linear scan on merged cells, gaps, and large grids", async () => {
  // Complex layout with horizontal merge, vertical merge, 2D merge, and gaps.
  const complexInteraction = {
    schemaVersion: 1,
    width: 300,
    height: 160,
    cells: [
      // Row 0: A1:A4 vertical merge (0..50, 0..80), B1:C1 horizontal merge (50..150, 0..20), E1 (200..250, 0..20)
      [0, 0, 0, 0, 50, 80],
      [0, 1, 50, 0, 100, 20],
      [0, 4, 200, 0, 50, 20],
      // Row 1: B2 (50..100, 20..40), C2:D3 2D merge (100..200, 20..60), E2 (200..250, 20..40)
      [1, 1, 50, 20, 50, 20],
      [1, 2, 100, 20, 100, 40],
      [1, 4, 200, 20, 50, 20],
      // Row 2: B3 (50..100, 40..60), E3 (200..250, 40..60)
      [2, 1, 50, 40, 50, 20],
      [2, 4, 200, 40, 50, 20],
      // Row 3: B4 (50..100, 60..80), C4 (100..150, 60..80), D4 (150..200, 60..80)
      [3, 1, 50, 60, 50, 20],
      [3, 2, 100, 60, 50, 20],
      [3, 3, 150, 60, 50, 20],
      // Row 6 (gap over rows 4-5): A7:E7 full-width merge (0..250, 120..140)
      [6, 0, 0, 120, 250, 20],
    ],
  };
  const parsed = gridCells(complexInteraction);
  const bruteHit = (px, py) =>
    parsed.find(
      (c) => px >= c.x && px < c.x + c.width && py >= c.y && py < c.y + c.height,
    ) ?? null;
  const bruteAdjacent = (sel, direction) => {
    const x = sel.x + Math.min(1, sel.width / 2);
    const y = sel.y + Math.min(1, sel.height / 2);
    let nearest = sel;
    let nearestDistance = Infinity;
    for (const cell of parsed) {
      const ok =
        direction === "right"
          ? cell.x >= sel.x + sel.width - 0.001 && y >= cell.y && y < cell.y + cell.height
          : direction === "left"
            ? cell.x + cell.width <= sel.x + 0.001 && y >= cell.y && y < cell.y + cell.height
            : direction === "down"
              ? cell.y >= sel.y + sel.height - 0.001 && x >= cell.x && x < cell.x + cell.width
              : cell.y + cell.height <= sel.y + 0.001 && x >= cell.x && x < cell.x + cell.width;
      if (!ok) continue;
      const dist =
        direction === "right"
          ? cell.x - sel.x
          : direction === "left"
            ? sel.x - cell.x - cell.width
            : direction === "down"
              ? cell.y - sel.y
              : sel.y - cell.y - cell.height;
      if (dist < nearestDistance) {
        nearest = cell;
        nearestDistance = dist;
      }
    }
    return nearest;
  };

  const env = setup({ readOnly: true });
  env.grid.mount(complexInteraction, env.svg);
  await flush();

  // Verify pointer hit-testing across a dense grid of sample points (including merged interiors & gaps).
  for (let py = 5; py < 155; py += 10) {
    for (let px = 10; px < 260; px += 25) {
      const expected = bruteHit(px, py);
      if (!expected) continue;
      // svg CTM is scale(2) + translate(100, 50)
      await env.surface.fire("pointerdown", {
        clientX: px * 2 + 100,
        clientY: py * 2 + 50,
        button: 0,
      });
      assert.equal(
        env.outline.dataset.reference,
        expected.reference,
        `hit (${px}, ${py})`,
      );
    }
  }

  // Verify 4-way arrow navigation from every single cell matches brute-force oracle.
  for (const cell of parsed) {
    for (const [key, dir] of [
      ["ArrowRight", "right"],
      ["ArrowLeft", "left"],
      ["ArrowDown", "down"],
      ["ArrowUp", "up"],
    ]) {
      await env.grid.select(cell.row, cell.col);
      await env.surface.fire("keydown", { key });
      const expected = bruteAdjacent(cell, dir);
      assert.equal(
        env.outline.dataset.reference,
        expected.reference,
        `${cell.reference} + ${key}`,
      );
    }
  }

  // Large 50,000-cell grid (500 rows x 100 cols) hit-test and 4-way navigation without array scans.
  const largeCells = Array.from({ length: 50_000 }, (_, i) => [
    Math.floor(i / 100),
    i % 100,
    (i % 100) * 50,
    Math.floor(i / 100) * 20,
    50,
    20,
  ]);
  env.grid.mount(
    { schemaVersion: 1, width: 5000, height: 10000, cells: largeCells },
    env.svg,
  );
  await flush();
  const origFind = Array.prototype.find;
  let findCalls = 0;
  Array.prototype.find = function (...args) {
    if (this.length >= 100) findCalls++;
    return Reflect.apply(origFind, this, args);
  };
  try {
    // Hit row 420, col 73 -> x=3650..3700, y=8400..8420
    await env.surface.fire("pointerdown", {
      clientX: 3675 * 2 + 100,
      clientY: 8410 * 2 + 50,
      button: 0,
    });
    assert.equal(env.outline.dataset.reference, "BV421");
    await env.surface.fire("keydown", { key: "ArrowRight" });
    assert.equal(env.outline.dataset.reference, "BW421");
    await env.surface.fire("keydown", { key: "ArrowDown" });
    assert.equal(env.outline.dataset.reference, "BW422");
    await env.surface.fire("keydown", { key: "ArrowLeft" });
    assert.equal(env.outline.dataset.reference, "BV422");
    await env.surface.fire("keydown", { key: "ArrowUp" });
    assert.equal(env.outline.dataset.reference, "BV421");
    assert.equal(findCalls, 0);
  } finally {
    Array.prototype.find = origFind;
  }
});
