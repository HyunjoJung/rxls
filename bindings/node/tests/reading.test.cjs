"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");
const vm = require("node:vm");

const {
  FIXTURES_DIR,
  loadRxls,
  materializeXlsmFixture,
  makeTempDir,
} = require("./helpers.cjs");

const rxls = loadRxls();

test("reads all five formats via async and sync APIs", async () => {
  const tmpDir = makeTempDir();
  try {
    const xlsmPath = materializeXlsmFixture(tmpDir);
    const cases = [
      ["xls", path.join(FIXTURES_DIR, "xls", "reader-basic.xls")],
      ["xls", path.join(FIXTURES_DIR, "xls", "korean-cp949-biff5.xls")],
      ["xls", path.join(FIXTURES_DIR, "xls", "korean-unicode-biff8.xls")],
      ["xlsx", path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx")],
      ["xlsm", xlsmPath],
      ["xlsb", path.join(FIXTURES_DIR, "xlsb", "reader-basic.xlsb")],
      ["ods", path.join(FIXTURES_DIR, "ods", "repeated-hidden.ods")],
    ];

    for (const [expectedFmt, filePath] of cases) {
      const wbPath = await rxls.openPath(filePath);
      assert.equal(wbPath.format, expectedFmt);
      assert.ok(wbPath.sheetNames().length > 0);
      const text = await wbPath.text();
      assert.ok(text.trim().length > 0);

      const raw = fs.readFileSync(filePath);
      const wbBytes = await rxls.open(raw);
      assert.equal(wbBytes.format, expectedFmt);
      assert.deepEqual(wbBytes.sheetNames(), wbPath.sheetNames());
      assert.equal(await wbBytes.text(), text);

      const wbSync = rxls.openSync(raw);
      assert.equal(wbSync.format, expectedFmt);
      assert.equal(wbSync.textSync(), text);

      const wbUrl = await rxls.openPath(pathToFileURL(filePath));
      assert.equal(wbUrl.format, expectedFmt);
      assert.equal(await wbUrl.text(), text);
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("decodes Korean CP949 BIFF5 .xls with and without forced codepage", async () => {
  const filePath = path.join(FIXTURES_DIR, "xls", "korean-cp949-biff5.xls");
  const data = fs.readFileSync(filePath);
  const wb = await rxls.open(data);
  const text = await wb.text();
  assert.match(text, /[\uAC00-\uD7A3]/);

  const wbForced = await rxls.open(data, { codepage: 949 });
  assert.equal(await wbForced.text(), text);
  assert.equal(await rxls.extractText(data, { codepage: 949 }), text);
  assert.equal(rxls.extractTextSync(data, { codepage: 949 }), text);
});

test("accepts Buffer, Uint8Array, and sliced Uint8Array views with non-zero byteOffset", async () => {
  const raw = fs.readFileSync(
    path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx")
  );
  const expected = await (await rxls.open(raw)).text();

  const u8 = new Uint8Array(raw);
  assert.equal(await (await rxls.open(u8)).text(), expected);

  const padded = new Uint8Array(raw.length + 12);
  padded.fill(0x58);
  padded.set(raw, 5);
  const slice = padded.subarray(5, 5 + raw.length);
  assert.equal(slice.byteOffset, 5);
  assert.equal(await (await rxls.open(slice)).text(), expected);
  assert.equal(await rxls.extractText(slice), expected);

  await assert.rejects(
    () => rxls.open("not bytes"),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );
});

test("enforces OpenOptions budgets and selective sheetNames loading", async () => {
  const raw = fs.readFileSync(
    path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx")
  );
  const full = await rxls.open(raw);
  const firstName = full.sheetNames()[0];

  const filtered = await rxls.open(raw, { sheetNames: [firstName] });
  assert.deepEqual(filtered.sheetNames(), [firstName]);

  await assert.rejects(
    () => rxls.open(raw, { maxInflatedBytes: 16 }),
    (err) => err instanceof rxls.RxlsError && err.kind === "zip"
  );

  await assert.rejects(
    () => rxls.open(raw, { maxSheets: 0 }),
    (err) =>
      err instanceof rxls.RxlsError &&
      ["zip", "biff", "xml"].includes(err.kind)
  );

  const tiny = await rxls.open(raw, { maxRetainedBytes: 1 });
  assert.equal(typeof tiny.truncated, "boolean");
});

test("inspects sheets, cells, formulas, cachedValue, and evaluateCell", async () => {
  const wb = await rxls.openPath(
    path.join(FIXTURES_DIR, "formula", "formula-source.xlsx")
  );
  const sheet = wb.sheet(0);
  assert.equal(sheet.name, wb.sheetNames()[0]);
  assert.equal(sheet.sheetType, "worksheet");
  assert.equal(sheet.visible, "visible");
  assert.equal(sheet.isHidden, false);
  assert.ok(Array.isArray(sheet.dimensions));
  assert.equal(typeof sheet.maxRow, "number");
  assert.equal(typeof sheet.maxCol, "number");

  const cells = sheet.cells();
  assert.ok(cells.length > 0);
  const rows = sheet.rows();
  assert.equal(
    rows.reduce((sum, r) => sum + r.length, 0),
    cells.length
  );

  const first = cells[0];
  const fetched = sheet.cell(first.row, first.col);
  assert.ok(fetched !== null);
  assert.equal(fetched.value, first.value);
  assert.equal(fetched.displayText, first.displayText);
  assert.equal(sheet.cell(9999, 9999), null);

  const formulaCells = cells.filter((c) => c.isFormula);
  assert.ok(formulaCells.length > 0);
  const fc = formulaCells[0];
  assert.equal(typeof fc.formula, "string");
  assert.equal(fc.cachedValue, fc.value);

  const evalRes = wb.evaluateCell(sheet.name, fc.row, fc.col);
  assert.ok(["computed", "fallback"].includes(evalRes.status));
});

test("WorkbookReader lazy streaming supports .xlsx/.xlsb, limit, and limit: 0", async () => {
  for (const rel of ["xlsx/reader-structural.xlsx", "xlsb/reader-basic.xlsb"]) {
    const filePath = path.join(FIXTURES_DIR, rel);
    const reader = await rxls.openReaderPath(filePath);
    const names = reader.sheetNames();
    assert.ok(names.length > 0);
    const meta = reader.sheetMetadata();
    assert.equal(meta.length, names.length);
    assert.equal(meta[0].name, names[0]);

    const usedBefore = reader.inflatedBytesUsed;
    assert.ok(reader.remainingInflatedBytes > 0);

    const limited = await reader.readWorksheetCells({ sheet: 0, limit: 2 });
    assert.ok(limited.length <= 2);
    assert.ok(reader.inflatedBytesUsed >= usedBefore);

    const readerBytes = await rxls.openReader(fs.readFileSync(filePath));
    const allCells = await readerBytes.readWorksheetCells({
      sheetName: names[0],
    });
    assert.ok(allCells.length >= limited.length);
    for (let i = 0; i < limited.length; i += 1) {
      assert.equal(allCells[i].row, limited[i].row);
      assert.equal(allCells[i].col, limited[i].col);
      assert.equal(allCells[i].value, limited[i].value);
    }

    // limit: 0 returns immediately with an empty array
    assert.deepEqual(
      await readerBytes.readWorksheetCells({ sheet: 0, limit: 0 }),
      []
    );
    assert.deepEqual(
      readerBytes.readWorksheetCellsSync({ sheet: 0, limit: 0 }),
      []
    );

    // Tight inflation budget enforced
    await assert.rejects(
      () =>
        rxls.openReader(fs.readFileSync(filePath), { maxInflatedBytes: 16 }),
      (err) => err instanceof rxls.RxlsError && err.kind === "zip"
    );
  }
});

test("enforces bounded file reads and 32 MiB sync input budget", async () => {
  const src = path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx");
  const tmpDir = makeTempDir();
  try {
    // Tight maxInflatedBytes rejects before unbounded file read
    await assert.rejects(
      () => rxls.openPath(src, { maxInflatedBytes: 32 }),
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "input_too_large" &&
        err.location === "input"
    );
    await assert.rejects(
      () => rxls.openEditablePath(src, { maxInflatedBytes: 32 }),
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "input_too_large" &&
        err.location === "input"
    );

    // Directory (non-regular file) rejected cleanly
    await assert.rejects(
      () => rxls.openPath(tmpDir),
      (err) =>
        err instanceof rxls.RxlsError &&
        ["invalid_argument", "io_error"].includes(err.kind)
    );
    await assert.rejects(
      () => rxls.openEditablePath(tmpDir),
      (err) =>
        err instanceof rxls.RxlsError &&
        ["invalid_argument", "io_error"].includes(err.kind)
    );
    await assert.rejects(
      () => rxls.openReaderPath(tmpDir),
      (err) =>
        err instanceof rxls.RxlsError &&
        ["invalid_argument", "io_error"].includes(err.kind)
    );

    // Synchronous APIs enforce 32 MiB budget and guide caller to async API
    assert.equal(rxls.DEFAULT_SYNC_MAX_INPUT_BYTES, 32 * 1024 * 1024);
    const overSyncBudget = Buffer.alloc(rxls.DEFAULT_SYNC_MAX_INPUT_BYTES + 1);
    for (const fn of [
      () => rxls.openSync(overSyncBudget),
      () => rxls.extractTextSync(overSyncBudget),
      () => rxls.openEditableSync(overSyncBudget),
      () => rxls.openReaderSync(overSyncBudget),
    ]) {
      assert.throws(fn, (err) => {
        assert.ok(err instanceof Error);
        assert.ok(err instanceof rxls.RxlsError);
        assert.equal(err.kind, "input_too_large");
        assert.equal(err.location, "input");
        assert.match(err.message, /async/i);
        return true;
      });
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("WorkbookReader.close() and [Symbol.dispose]() release OS file handle deterministically", async () => {
  const src = path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx");
  const tmpDir = makeTempDir();
  try {
    // Explicit close() releases file lock on Windows so fs.unlinkSync immediately succeeds
    const copyClose = path.join(tmpDir, "close-test.xlsx");
    fs.copyFileSync(src, copyClose);
    const reader = await rxls.openReaderPath(copyClose);
    assert.ok(reader.sheetNames().length > 0);
    assert.ok((await reader.readWorksheetCells({ sheet: 0, limit: 1 })).length === 1);
    reader.close();
    // Repeated close() is idempotent
    reader.close();
    fs.unlinkSync(copyClose);
    assert.equal(fs.existsSync(copyClose), false);

    // Every post-close read fails closed with RxlsError(kind: "invalid_argument")
    for (const fn of [
      () => reader.sheetNames(),
      () => reader.sheetMetadata(),
      () => reader.date1904,
      () => reader.inflatedBytesUsed,
      () => reader.remainingInflatedBytes,
      () => reader.readWorksheetCellsSync({ sheet: 0 }),
    ]) {
      assert.throws(
        fn,
        (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
      );
    }
    await assert.rejects(
      () => reader.readWorksheetCells({ sheet: 0 }),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );

    // [Symbol.dispose]() also releases file lock immediately when Symbol.dispose is present
    if (typeof Symbol.dispose === "symbol") {
      const copyDispose = path.join(tmpDir, "dispose-test.xlsx");
      fs.copyFileSync(src, copyDispose);
      const syncReader = rxls.openReaderPathSync(copyDispose);
      assert.ok(syncReader.sheetNames().length > 0);
      syncReader[Symbol.dispose]();
      // Idempotent repeated dispose
      syncReader[Symbol.dispose]();
      fs.unlinkSync(copyDispose);
      assert.equal(fs.existsSync(copyDispose), false);
      assert.throws(
        () => syncReader.sheetNames(),
        (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
      );
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("accepts cross-realm Uint8Array created via node:vm across all byte entrypoints", async () => {
  const wb = rxls.createWorkbook();
  wb.addSheet("CrossRealm").write(0, 0, "vm-buffer-ok");
  const raw = await wb.toXlsxChecked();

  const crossRealm = vm.runInNewContext("new Uint8Array(bytes)", {
    bytes: Array.from(raw),
  });
  assert.equal(crossRealm instanceof Uint8Array, false);

  const opened = await rxls.open(crossRealm);
  assert.equal(opened.sheet("CrossRealm").cell(0, 0).value, "vm-buffer-ok");

  const openedSync = rxls.openSync(crossRealm);
  assert.equal(openedSync.sheet("CrossRealm").cell(0, 0).value, "vm-buffer-ok");

  assert.match(await rxls.extractText(crossRealm), /vm-buffer-ok/);
  assert.match(rxls.extractTextSync(crossRealm), /vm-buffer-ok/);

  const sp = await rxls.openEditable(crossRealm);
  assert.equal(sp.canEdit, true);
  const spSync = rxls.openEditableSync(crossRealm);
  assert.equal(spSync.canEdit, true);

  const reader = await rxls.openReader(crossRealm);
  assert.deepEqual(reader.sheetNames(), ["CrossRealm"]);
  reader.close();

  const readerSync = rxls.openReaderSync(crossRealm);
  assert.deepEqual(readerSync.sheetNames(), ["CrossRealm"]);
  readerSync.close();
});

test("supports file:// URL across all async and sync Node path methods", async () => {
  const tmpDir = makeTempDir();
  try {
    const wb = rxls.createWorkbook();
    wb.addSheet("UrlSheet").write(0, 0, "url-initial");

    const asyncSrcPath = path.join(tmpDir, "url-async-src.xlsx");
    const syncSrcPath = path.join(tmpDir, "url-sync-src.xlsx");
    const asyncOutPath = path.join(tmpDir, "url-async-out.xlsx");
    const syncOutPath = path.join(tmpDir, "url-sync-out.xlsx");

    const asyncSrcUrl = pathToFileURL(asyncSrcPath);
    const syncSrcUrl = pathToFileURL(syncSrcPath);
    const asyncOutUrl = pathToFileURL(asyncOutPath);
    const syncOutUrl = pathToFileURL(syncOutPath);

    await wb.saveXlsx(asyncSrcUrl);
    wb.saveXlsxSync(syncSrcUrl);

    assert.equal(
      (await rxls.openPath(asyncSrcUrl)).sheet("UrlSheet").cell(0, 0).value,
      "url-initial"
    );
    assert.equal(
      rxls.openPathSync(syncSrcUrl).sheet("UrlSheet").cell(0, 0).value,
      "url-initial"
    );

    const rAsync = await rxls.openReaderPath(asyncSrcUrl);
    assert.deepEqual(rAsync.sheetNames(), ["UrlSheet"]);
    rAsync.close();

    const rSync = rxls.openReaderPathSync(syncSrcUrl);
    assert.deepEqual(rSync.sheetNames(), ["UrlSheet"]);
    rSync.close();

    const spAsync = await rxls.openEditablePath(asyncSrcUrl);
    spAsync.setCell("UrlSheet", 0, 0, "url-edited-async");
    await spAsync.saveTo(asyncOutUrl);
    assert.equal(
      (await rxls.openPath(asyncOutUrl)).sheet("UrlSheet").cell(0, 0).value,
      "url-edited-async"
    );

    const spSync = rxls.openEditablePathSync(syncSrcUrl);
    spSync.setCell("UrlSheet", 0, 0, "url-edited-sync");
    spSync.saveToSync(syncOutUrl);
    assert.equal(
      rxls.openPathSync(syncOutUrl).sheet("UrlSheet").cell(0, 0).value,
      "url-edited-sync"
    );

    // Non-file URLs fail closed with invalid_argument
    const httpUrl = new URL("https://example.com/book.xlsx");
    await assert.rejects(
      () => rxls.openPath(httpUrl),
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "invalid_argument" &&
        err.location === "path"
    );
    assert.throws(
      () => rxls.openReaderPathSync(httpUrl),
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "invalid_argument" &&
        err.location === "path"
    );
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("P1-4: Sheet.rows({ dense, valuesOnly, bounds }) and Sheet.toObjects() / toJson()", async () => {
  const wb = rxls.createWorkbook();
  const s = wb.addSheet("Sales");
  s.write(0, 0, "Item");
  s.write(0, 1, "Qty");
  s.write(0, 2, "Price");
  s.write(1, 0, "Apple");
  s.write(1, 1, 3);
  s.write(1, 2, 1.5);
  // Row 2 blank
  s.write(3, 0, "Banana");
  s.write(3, 2, 0.75);

  // 0-arg rows() remains 100% backward-compatible sparse Cell[][]
  const legacySparse = s.rows();
  assert.equal(legacySparse.length, 3);
  assert.ok(legacySparse[0][0] instanceof rxls.Cell);
  assert.equal(legacySparse[2][1].value, 0.75);

  // valuesOnly + dense bypasses Cell and returns raw scalars with null padding
  const denseVals = s.rows({ dense: true, valuesOnly: true });
  assert.deepEqual(denseVals, [
    ["Item", "Qty", "Price"],
    ["Apple", 3, 1.5],
    [null, null, null],
    ["Banana", null, 0.75],
  ]);

  const sparseVals = s.rows({ dense: false, valuesOnly: true });
  assert.deepEqual(sparseVals, [
    ["Item", "Qty", "Price"],
    ["Apple", 3, 1.5],
    ["Banana", 0.75],
  ]);

  const denseCells = s.rows({ dense: true, valuesOnly: false, minRow: 1, maxRow: 3, minCol: 0, maxCol: 1 });
  assert.equal(denseCells.length, 3);
  assert.equal(denseCells[0][0].value, "Apple");
  assert.deepEqual(denseCells[1], [null, null]);
  assert.equal(denseCells[2][1], null);

  // Adversarial giant sparse grid fails closed in dense mode but succeeds in sparse mode
  const huge = rxls.createWorkbook().addSheet("Huge");
  huge.write(0, 0, "A");
  huge.write(1048575, 16383, "Z");
  assert.throws(
    () => huge.rows({ dense: true, valuesOnly: true }),
    (err) => err instanceof rxls.RxlsError && err.kind === "work_limit_exceeded"
  );
  assert.deepEqual(huge.rows({ dense: false, valuesOnly: true }), [["A"], ["Z"]]);

  // toObjects & toJson: blank headers, duplicate disambiguation, raw vs formatted, defval
  const dwb = rxls.createWorkbook();
  const ds = dwb.addSheet("Data");
  ds.write(0, 0, "Preamble");
  ds.write(1, 0, "name");
  ds.write(1, 1, "name");
  ds.write(1, 2, "name_2");
  // col 3 blank -> col_4
  ds.write(1, 4, 2025);
  ds.write(2, 0, "A");
  ds.write(2, 1, "B");
  ds.write(2, 2, "C");
  ds.write(2, 3, "D");
  ds.write(2, 4, 100);
  // row 3 blank
  ds.write(4, 0, "E");

  assert.deepEqual(ds.toObjects({ headerRow: 1 }), [
    { name: "A", name_2: "B", name_2_2: "C", col_4: "D", "2025": 100 },
    { name: "E", name_2: null, name_2_2: null, col_4: null, "2025": null },
  ]);
  assert.deepEqual(ds.toJson({ headerRow: 1, defval: "" }), [
    { name: "A", name_2: "B", name_2_2: "C", col_4: "D", "2025": 100 },
    { name: "E", name_2: "", name_2_2: "", col_4: "", "2025": "" },
  ]);
  assert.deepEqual(ds.toObjects({ headerRow: 1, raw: false })[0]["2025"], "100");
  assert.equal(ds.toObjects({ headerRow: 1, duplicateHeaders: "last" })[0].name, "B");

  assert.throws(
    () => ds.toObjects({ headerRow: 1, duplicateHeaders: "error" }),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );
  assert.throws(
    () => ds.toObjects({ duplicateHeaders: "invalid" }),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );
});

test("P1-5: Workbook/Sheet iterators, Sheet.cell(a1) overload, and Sheet.range(a1Range)", () => {
  const wb = rxls.createWorkbook();
  const s1 = wb.addSheet("First");
  s1.write(0, 0, "A1-val");
  s1.write(1, 1, "B2-val");
  const s2 = wb.addSheet("Second");
  s2.write(0, 0, "S2-val");

  const iteratedSheets = [...wb];
  assert.deepEqual(
    iteratedSheets.map((s) => s.name),
    ["First", "Second"]
  );

  const iteratedRows = [...s1];
  assert.equal(iteratedRows.length, 2);
  assert.equal(iteratedRows[0][0].value, "A1-val");
  assert.equal(iteratedRows[1][0].value, "B2-val");

  assert.equal(s1.cell("A1").value, "A1-val");
  assert.equal(s1.cell("$B$2").value, "B2-val");
  assert.equal(s1.cell("C3"), null);

  const grid = s1.range("A1:B2");
  assert.equal(grid.length, 2);
  assert.equal(grid[0][0].value, "A1-val");
  assert.equal(grid[0][1], null);
  assert.equal(grid[1][0], null);
  assert.equal(grid[1][1].value, "B2-val");

  for (const bad of ["", "A0", "XFE1", "A1:B2"]) {
    assert.throws(
      () => s1.cell(bad),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
  }
  assert.throws(
    () => s1.cell("A1", 0),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );
  assert.throws(
    () => s1.range("B2:A1"),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );
  assert.throws(
    () => s1.range("A1:XFD1048576"),
    (err) => err instanceof rxls.RxlsError && err.kind === "work_limit_exceeded"
  );
});

test("P1-6: Native Date I/O, Cell.asDate(), excelSerialToDatetime(), dateToExcelSerial()", async () => {
  const dt = new Date(Date.UTC(2024, 2, 15, 12, 30, 0));
  const serial1900 = rxls.dateToExcelSerial(dt);
  assert.ok(Math.abs(serial1900 - (45366 + 12.5 / 24)) < 1e-12);
  assert.equal(rxls.excelSerialToDatetime(serial1900).toISOString(), dt.toISOString());

  const serial1904 = rxls.dateToExcelSerial(dt, true);
  assert.ok(Math.abs(serial1904 - (43904 + 12.5 / 24)) < 1e-12);
  assert.equal(rxls.excelSerialToDatetime(serial1904, true).toISOString(), dt.toISOString());

  // 1900 phantom leap day boundary
  assert.equal(rxls.dateToExcelSerial(new Date(Date.UTC(1900, 0, 1))), 1);
  assert.equal(rxls.dateToExcelSerial(new Date(Date.UTC(1900, 1, 28))), 59);
  assert.equal(rxls.dateToExcelSerial(new Date(Date.UTC(1900, 2, 1))), 61);
  assert.equal(rxls.excelSerialToDatetime(Number.NaN), null);

  // Invalid Date rejected cleanly
  assert.throws(
    () => rxls.dateToExcelSerial(new Date(Number.NaN)),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );

  // Sheet.write accepts Date directly and Cell.asDate() decodes it
  const wb = rxls.createWorkbook();
  const s = wb.addSheet("Dates");
  s.write(0, 0, dt, { numFmt: "yyyy-mm-dd hh:mm:ss" });
  s.write(1, 0, "not-a-date");
  assert.throws(
    () => s.write(2, 0, new Date(Number.NaN)),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );

  const reopened = await rxls.open(await wb.toXlsxChecked());
  const c0 = reopened.sheet("Dates").cell("A1");
  assert.equal(c0.asDate().toISOString(), dt.toISOString());
  assert.equal(reopened.sheet("Dates").cell("A2").asDate(), null);
});

test("P1-7 & P1-8: extractTextPath(Sync), Sheet metadata readers, evaluateCells, and xlsm report without source_bytes", async () => {
  const src = path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx");
  const expectedText = await rxls.extractText(fs.readFileSync(src));
  assert.equal(await rxls.extractTextPath(src), expectedText);
  assert.equal(rxls.extractTextPathSync(src), expectedText);
  assert.equal(await rxls.extractTextPath(pathToFileURL(src)), expectedText);
  assert.equal(rxls.extractTextPathSync(pathToFileURL(src)), expectedText);

  // Styled sheet metadata readers
  const wb = rxls.createWorkbook();
  const s = wb.addSheet("Meta");
  s.write(0, 0, "A");
  s.write(0, 1, "B");
  s.write(1, 0, 1);
  s.write(1, 1, 2);
  s.setColumnWidth(0, 18.5);
  s.setRowHeight(0, 24.0);
  s.setAutofilter(0, 0, 1, 1);
  s.setTabColor("#1F4E78");

  const opened = await rxls.open(await wb.toXlsxChecked());
  const rs = opened.sheet("Meta");
  assert.ok(Math.abs(rs.columnWidths()[0] - 18.5) < 0.05);
  assert.ok(Math.abs(rs.rowHeights()[0] - 24.0) < 0.05);
  assert.deepEqual(rs.autofilterRange(), [0, 0, 1, 1]);
  assert.equal(rs.tabColor(), "#1F4E78");
  assert.deepEqual(rs.hiddenRows(), []);
  assert.deepEqual(rs.hiddenColumns(), []);
  assert.deepEqual(rs.comments(), []);
  assert.deepEqual(rs.tables(), []);
  assert.deepEqual(opened.tableNames(), []);

  // Batch formula evaluation parity
  const fwb = await rxls.openPath(path.join(FIXTURES_DIR, "formula", "formula-source.xlsx"));
  const fs0 = fwb.sheet(0);
  const fcells = fs0.cells().filter((c) => c.isFormula);
  assert.ok(fcells.length > 0);
  const targets = fcells.map((c) => [fs0.name, c.row, c.col]);
  const batch = fwb.evaluateCells(targets);
  assert.equal(batch.length, targets.length);
  for (let i = 0; i < targets.length; i += 1) {
    assert.deepEqual(batch[i], fwb.evaluateCell(targets[i][0], targets[i][1], targets[i][2]));
  }

  // P1-8: xlsm package inventory preserved in report() without keeping source_bytes
  const tmpDir = makeTempDir();
  try {
    const xlsmPath = materializeXlsmFixture(tmpDir);
    const xlsmWb = await rxls.openPath(xlsmPath);
    const rep = await xlsmWb.report();
    assert.equal(rep.format, "xlsm");
    assert.equal(rep.features.vba_project, true);
    assert.ok(rep.warnings.includes("MacrosPresentNotExecuted"));

    xlsmWb.addSheet("Mutated").write(0, 0, "x");
    const mutatedRep = xlsmWb.reportSync();
    assert.equal(mutatedRep.features.vba_project, false);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("B1, B2, B3, NB4, NB6: __proto__ header safety, O(N) duplicate headers, year-10000 rollover, strict A1, and pre-open is_file check", async () => {
  // B1: __proto__ header becomes safe own enumerable data property without mutating prototype
  const pwb = rxls.createWorkbook();
  const ps = pwb.addSheet("Proto");
  ps.write(0, 0, "__proto__");
  ps.write(0, 1, "normal");
  ps.write(1, 0, "val");
  ps.write(1, 1, 1);
  // Row 2 has null under __proto__ (missing cell) and "x" under normal
  ps.write(2, 1, "x");

  for (const rows of [ps.toObjects(), ps.toJson()]) {
    assert.equal(rows.length, 2);
    assert.equal(Object.hasOwn(rows[0], "__proto__"), true);
    assert.equal(Object.getPrototypeOf(rows[0]), Object.prototype);
    assert.equal(rows[0]["__proto__"], "val");
    assert.ok(Object.keys(rows[0]).includes("__proto__"));

    assert.equal(Object.hasOwn(rows[1], "__proto__"), true);
    assert.equal(Object.getPrototypeOf(rows[1]), Object.prototype);
    assert.equal(rows[1]["__proto__"], null);
    assert.ok(Object.keys(rows[1]).includes("__proto__"));
  }

  // B2: duplicate header collision order + O(N) performance on 6,000 identical headers
  const cwb = rxls.createWorkbook();
  const cs = cwb.addSheet("Collide");
  ["col", "col_2", "col", "col", "col_2"].forEach((h, idx) => {
    cs.write(0, idx, h);
    cs.write(1, idx, idx);
  });
  assert.deepEqual(cs.toObjects(), [
    { col: 0, col_2: 1, col_3: 2, col_4: 3, col_2_2: 4 },
  ]);

  const mwb = rxls.createWorkbook();
  const ms = mwb.addSheet("ManyDup");
  const dupCount = 6000;
  for (let c = 0; c < dupCount; c += 1) {
    ms.write(0, c, "dup");
    ms.write(1, c, c);
  }
  const t0 = performance.now();
  const dupRows = ms.toObjects();
  const elapsedMs = performance.now() - t0;
  assert.equal(dupRows.length, 1);
  assert.equal(Object.keys(dupRows[0]).length, dupCount);
  assert.equal(dupRows[0].dup, 0);
  assert.equal(dupRows[0].dup_2, 1);
  assert.equal(dupRows[0][`dup_${dupCount}`], dupCount - 1);
  assert.ok(
    elapsedMs < 500,
    `expected linear duplicate header resolution (<500ms), took ${elapsedMs.toFixed(1)}ms`
  );

  // B3: Year-10000 midnight rollover returns null across helpers and Cell methods
  assert.equal(rxls.excelSerialToDatetime(2958465.999999995, false), null);
  assert.equal(rxls.excelSerialToDatetime(2957003.999999995, true), null);

  const rwb = rxls.createWorkbook();
  const rs = rwb.addSheet("Rollover");
  rs.writeDate(0, 0, 2958465.999999995);
  const rc = rs.cell("A1");
  assert.equal(rc.asDatetimeTuple(), null);
  assert.equal(rc.asDate(), null);

  // NB4: Reject control whitespace and leading-zero row numbers in A1 cell/range
  for (const badA1 of ["A1\n", "\tA1", "A1\r\n", "A01"]) {
    assert.throws(
      () => rs.cell(badA1),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
  }
  for (const badRange of ["A1\n", "\tA1:B2", "A01:B2", "A1:B02", "A1:B2\r\n"]) {
    assert.throws(
      () => rs.range(badRange),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
  }

  // NB6: Pre-open metadata.is_file() rejects directories cleanly with invalid_argument
  const tmpDir = makeTempDir();
  try {
    for (const fn of [
      () => rxls.openPathSync(tmpDir),
      () => rxls.extractTextPathSync(tmpDir),
      () => rxls.openEditablePathSync(tmpDir),
      () => rxls.openReaderPathSync(tmpDir),
    ]) {
      assert.throws(
        fn,
        (err) =>
          err instanceof rxls.RxlsError &&
          err.kind === "invalid_argument" &&
          err.location === "path"
      );
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
