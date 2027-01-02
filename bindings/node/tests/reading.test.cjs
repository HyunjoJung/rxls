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
