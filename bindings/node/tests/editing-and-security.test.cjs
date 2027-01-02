"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const {
  FIXTURES_DIR,
  loadRxls,
  materializeXlsmFixture,
  makeTempDir,
  readZipParts,
} = require("./helpers.cjs");

const rxls = loadRxls();

test("lossless .xlsx edit preserves untouched ZIP parts byte-for-byte", async () => {
  const tmpDir = makeTempDir();
  try {
    const src = path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx");
    const origBytes = fs.readFileSync(src);
    const origParts = readZipParts(origBytes);

    const sp = await rxls.openEditable(origBytes);
    assert.equal(sp.canEdit, true);
    assert.equal(sp.editCapability(), "read_write");
    assert.equal(sp.readOnlyReason, null);

    const sheetName = sp.workbook().sheetNames()[0];
    sp.setCell(sheetName, 0, 0, "Preserved Edit");
    const editedParts = new Set(sp.editedParts());
    assert.ok(editedParts.size >= 1);

    const savedBytes = await sp.save();
    const savedParts = readZipParts(savedBytes);

    for (const [name, origPayload] of origParts.entries()) {
      if (editedParts.has(name) || name === "xl/calcChain.xml") continue;
      assert.ok(savedParts.has(name), `missing preserved part ${name}`);
      assert.deepEqual(
        savedParts.get(name),
        origPayload,
        `untouched part ${name} changed`
      );
    }

    const reopened = await rxls.open(savedBytes);
    assert.equal(reopened.sheet(sheetName).cell(0, 0).value, "Preserved Edit");

    const outPath = path.join(tmpDir, "edited.xlsx");
    await sp.saveTo(outPath);
    assert.deepEqual(fs.readFileSync(outPath), savedBytes);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("lossless .xlsm edit preserves xl/vbaProject.bin byte-for-byte", async () => {
  const tmpDir = makeTempDir();
  try {
    const xlsmPath = materializeXlsmFixture(tmpDir);
    const origParts = readZipParts(fs.readFileSync(xlsmPath));
    assert.ok(origParts.has("xl/vbaProject.bin"));

    const sp = await rxls.openEditablePath(xlsmPath);
    assert.equal(sp.format, "xlsm");
    assert.equal(sp.canEdit, true);

    const sheetName = sp.workbook().sheetNames()[0];
    sp.setCell(sheetName, 0, 0, "Macro Workbook Edited");
    const savedBytes = await sp.save();
    const savedParts = readZipParts(savedBytes);

    assert.deepEqual(
      savedParts.get("xl/vbaProject.bin"),
      origParts.get("xl/vbaProject.bin")
    );

    const reopened = await rxls.open(savedBytes);
    const report = await reopened.report();
    assert.equal(report.features.vba_project, true);
    assert.equal(
      reopened.sheet(sheetName).cell(0, 0).value,
      "Macro Workbook Edited"
    );
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("transaction rollback, save-during-tx refusal, nesting refusal, and partial setDocumentProperties", async () => {
  const tmpDir = makeTempDir();
  try {
    const wb = rxls.createWorkbook();
    wb.setProperties({
      title: "Initial Title",
      creator: "Alice",
      company: "Acme",
    });
    const s = wb.addSheet("Data");
    s.write(0, 0, "Item");
    s.write(0, 1, "Qty");
    s.write(1, 0, "Bolt");
    s.write(1, 1, 10);
    s.writeFormula(2, 1, "B2*2", 20.0);

    const sp = await rxls.openEditable(await wb.toXlsxChecked());

    // Async rejection rolls back mutations & document properties
    await assert.rejects(
      () =>
        sp.transaction(async (tx) => {
          tx.setCell("Data", 1, 0, "Temporary");
          tx.setDocumentProperties({ title: "Rolled Back" });
          assert.ok(tx.editedParts().length > 0);
          await new Promise((resolve) => setTimeout(resolve, 10));
          throw new Error("abort-async");
        }),
      /abort-async/
    );
    assert.deepEqual(sp.editedParts(), []);
    const afterRollback = await rxls.open(await sp.save());
    assert.equal(afterRollback.sheet("Data").cell(1, 0).value, "Bolt");
    assert.equal(afterRollback.properties().title, "Initial Title");

    // Save/saveTo refused while transaction is active; nested transaction refused
    await sp.transaction(async (tx) => {
      tx.setCellRange("Data", 1, 0, [["Nut", 15]]);
      tx.setFormulaCachedValues([["Data", 2, 1, 30.0]]);
      const appendedRow = tx.appendRow("Data", ["Washer", 5]);
      assert.equal(appendedRow, 3);
      tx.setFormula("Data", 0, 2, "B2+1"); // optional cached omitted
      tx.setDocumentProperties({ title: "Updated Title" }); // partial patch

      await assert.rejects(
        () => tx.save(),
        (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
      );
      await assert.rejects(
        () => tx.saveTo(path.join(tmpDir, "dirty.xlsx")),
        (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
      );
      assert.throws(
        () => tx.saveSync(),
        (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
      );
      await assert.rejects(
        () => tx.transaction(() => {}),
        (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
      );
    });
    assert.equal(fs.existsSync(path.join(tmpDir, "dirty.xlsx")), false);

    // Sync transaction rejects returning a Promise and rolls back
    assert.throws(
      () =>
        sp.transactionSync((tx) => {
          tx.setCell("Data", 1, 0, "ShouldRollback");
          return Promise.resolve();
        }),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );

    const committed = await rxls.open(await sp.save());
    const ds = committed.sheet("Data");
    assert.equal(ds.cell(1, 0).value, "Nut");
    assert.equal(ds.cell(1, 1).value, 15);
    assert.equal(ds.cell(2, 1).formula, "B2*2");
    assert.equal(ds.cell(2, 1).cachedValue, 30);
    assert.equal(ds.cell(3, 0).value, "Washer");
    assert.equal(ds.cell(0, 2).formula, "B2+1");

    // Partial setDocumentProperties preserved creator & company!
    const props = committed.properties();
    assert.equal(props.title, "Updated Title");
    assert.equal(props.creator, "Alice");
    assert.equal(props.company, "Acme");
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("source overwrite guard survives process.chdir() and refuses broken symlinks", async () => {
  const tmpDir = makeTempDir();
  const prevCwd = process.cwd();
  try {
    const d1 = path.join(tmpDir, "dir1");
    const d2 = path.join(tmpDir, "dir2");
    fs.mkdirSync(d1);
    fs.mkdirSync(d2);

    const wb = rxls.createWorkbook();
    wb.addSheet("S").write(0, 0, "original");
    const src = path.join(d1, "source.xlsx");
    await wb.saveXlsx(src);

    process.chdir(d1);
    const sp = await rxls.openEditablePath("source.xlsx");
    sp.setCell("S", 0, 0, "MUTATED");
    process.chdir(d2);

    for (const overwrite of [false, true]) {
      await assert.rejects(
        () => sp.saveTo(src, { overwrite }),
        (err) =>
          err instanceof rxls.RxlsError &&
          err.kind === "overwrite_refused" &&
          err.location === "path"
      );
    }

    assert.equal(
      (await rxls.openPath(src)).sheet("S").cell(0, 0).value,
      "original"
    );

    // Non-source copy works; overwriting existing non-source requires overwrite: true
    const dest = path.join(d2, "copy.xlsx");
    await sp.saveTo(dest);
    await assert.rejects(
      () => sp.saveTo(dest),
      (err) => err instanceof rxls.RxlsError && err.kind === "overwrite_refused"
    );
    await sp.saveTo(dest, { overwrite: true });
    assert.equal(
      (await rxls.openPath(dest)).sheet("S").cell(0, 0).value,
      "MUTATED"
    );

    // Broken symlink must not be overwritten when overwrite: false
    const broken = path.join(d2, "broken.xlsx");
    let symlinkCreated = false;
    try {
      fs.symlinkSync(path.join(d2, "nonexistent-target.xlsx"), broken);
      symlinkCreated = true;
    } catch {
      // Unprivileged Windows environments may disallow symlinks.
    }
    if (symlinkCreated) {
      await assert.rejects(
        () => sp.saveTo(broken, { overwrite: false }),
        (err) =>
          err instanceof rxls.RxlsError && err.kind === "overwrite_refused"
      );
      await assert.rejects(
        () => wb.saveXlsx(broken, { overwrite: false }),
        (err) =>
          err instanceof rxls.RxlsError && err.kind === "overwrite_refused"
      );
    }
  } finally {
    process.chdir(prevCwd);
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("read-only formats (.xls, .xlsb, .ods) reject edits, transactions, and saves", async () => {
  const tmpDir = makeTempDir();
  try {
    const cases = [
      [path.join(FIXTURES_DIR, "xls", "reader-basic.xls"), "legacy_biff"],
      [path.join(FIXTURES_DIR, "xlsb", "reader-basic.xlsb"), "binary_package"],
      [path.join(FIXTURES_DIR, "ods", "repeated-hidden.ods"), "open_document"],
    ];

    for (const [filePath, expectedReason] of cases) {
      const sp = await rxls.openEditablePath(filePath);
      assert.equal(sp.canEdit, false);
      assert.equal(sp.readOnlyReason, expectedReason);
      assert.equal(sp.editCapability(), `read_only:${expectedReason}`);

      const sheetName = sp.workbook().sheetNames()[0];
      assert.throws(
        () => sp.setCell(sheetName, 0, 0, "nope"),
        (err) =>
          err instanceof rxls.RxlsError &&
          err.kind === "read_only" &&
          err.location === "edit" &&
          err.cause === expectedReason
      );

      await assert.rejects(
        () => sp.transaction(() => {}),
        (err) => err instanceof rxls.RxlsError && err.kind === "read_only"
      );

      await assert.rejects(
        () => sp.save(),
        (err) => err instanceof rxls.RxlsError && err.kind === "read_only"
      );

      await assert.rejects(
        () => sp.saveTo(path.join(tmpDir, `out-${expectedReason}.xlsx`)),
        (err) => err instanceof rxls.RxlsError && err.kind === "read_only"
      );
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("openEditable fails closed on unsupported OpenOptions and enforces tighter limits", async () => {
  const wb = rxls.createWorkbook();
  const s = wb.addSheet("Data");
  for (let r = 0; r < 100; r += 1) {
    s.write(r, 0, `row-${r}-payload`);
  }
  const raw = await wb.toXlsxChecked();

  for (const opts of [
    { maxRetainedBytes: 100 },
    { maxRetainedBytes: 256 * 1024 * 1024 },
    { maxStyleBytes: 100 },
    { maxStyleBytes: 64 * 1024 * 1024 },
    { maxImageBytes: 100 },
    { maxImageBytes: 256 * 1024 * 1024 },
    { codepage: 949 },
    { sheetNames: ["Data"] },
    { maxInflatedBytes: 1024 * 1024 * 1024 },
    { maxSheets: 5000 },
  ]) {
    await assert.rejects(
      () => rxls.openEditable(raw, opts),
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "invalid_argument" &&
        err.location === "options"
    );
  }

  await assert.rejects(
    () => rxls.openEditable(raw, { maxInflatedBytes: 16 }),
    (err) =>
      err instanceof rxls.RxlsError &&
      ["input_too_large", "zip"].includes(err.kind)
  );

  await assert.rejects(
    () => rxls.openEditable(raw, { maxSheets: 0 }),
    (err) => err instanceof rxls.RxlsError && err.kind === "zip"
  );
});

test("security regressions: UTF-8 colors, strict sheet selectors, and corrupt payloads never panic", async () => {
  // Malformed and multi-byte UTF-8 hex colors
  const wb = rxls.createWorkbook();
  const sheet = wb.addSheet("S");
  for (const badColor of [
    "🔥abcd",
    "가a나b",
    "####FF0000",
    "#+00001",
    "#-00001",
    "ZZZZZZ",
    "#12345",
  ]) {
    for (const fn of [
      () => new rxls.Format({ color: badColor }),
      () => new rxls.Format({ fill: badColor }),
      () => new rxls.Format().withColor(badColor),
      () => new rxls.Format().withFill(badColor),
      () => sheet.setTabColor(badColor),
    ]) {
      assert.throws(
        fn,
        (err) =>
          err instanceof Error &&
          err instanceof rxls.RxlsError &&
          err.kind === "invalid_argument" &&
          err.location === "format"
      );
    }
  }

  // Strict sheet selectors: boolean, NaN, Infinity, non-integer, negative
  const loaded = await rxls.openPath(
    path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx")
  );
  const reader = await rxls.openReaderPath(
    path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx")
  );

  for (const bad of [true, false, NaN, Infinity, -Infinity, 1.5, {}]) {
    assert.throws(
      () => loaded.sheet(bad),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
    await assert.rejects(
      () => loaded.toCsv({ sheet: bad }),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
    await assert.rejects(
      () => reader.readWorksheetCells({ sheet: bad }),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
  }

  for (const outOfRange of [-1, 999, Number.MAX_SAFE_INTEGER]) {
    assert.throws(
      () => loaded.sheet(outOfRange),
      (err) =>
        err instanceof rxls.RxlsError && err.kind === "sheet_out_of_range"
    );
  }

  // Corrupt payloads return typed RxlsError without panicking
  const corruptCases = [
    [Buffer.alloc(0), ["not_ole2"]],
    [Buffer.from("not a spreadsheet"), ["not_ole2"]],
    [
      Buffer.concat([
        Buffer.from([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]),
        Buffer.from("truncated"),
      ]),
      ["invalid_cfb", "cfb"],
    ],
    [Buffer.from("PK\x03\x04truncated zip"), ["zip", "not_ole2"]],
  ];
  for (const [payload, expectedKinds] of corruptCases) {
    for (const fn of [
      () => rxls.open(payload),
      () => rxls.extractText(payload),
      () => rxls.openEditable(payload),
    ]) {
      await assert.rejects(fn, (err) => {
        assert.ok(err instanceof Error);
        assert.ok(err instanceof rxls.RxlsError);
        assert.ok(
          expectedKinds.includes(err.kind),
          `unexpected kind ${err.kind}`
        );
        assert.ok(typeof err.message === "string" && err.message.length > 0);
        return true;
      });
    }
  }
});

test("async APIs run on libuv threadpool without blocking the Node.js event loop", async () => {
  // Build a non-trivial workbook (~2,500 rows) so async serialization/parsing does real CPU work
  const wb = rxls.createWorkbook();
  const s = wb.addSheet("Load");
  for (let r = 0; r < 2500; r += 1) {
    s.write(r, 0, `row-label-${r}`);
    s.write(r, 1, r * 1.25);
    s.write(r, 2, r % 2 === 0);
  }
  const payload = await wb.toXlsxChecked();

  let ticks = 0;
  const timer = setInterval(() => {
    ticks += 1;
  }, 5);

  try {
    // Launch 8 concurrent heavy async parse + CSV export + editable roundtrip pipelines
    const jobs = Array.from({ length: 8 }, async (_, idx) => {
      const opened = await rxls.open(payload);
      const csv = await opened.toCsv({ sheet: 0 });
      const sp = await rxls.openEditable(payload);
      sp.setCell("Load", 0, 0, `updated-${idx}`);
      const saved = await sp.save();
      assert.ok(csv.length > 1000);
      assert.ok(saved.length > 1000);
      return idx;
    });

    const results = await Promise.all(jobs);
    assert.deepEqual(results, [0, 1, 2, 3, 4, 5, 6, 7]);
  } finally {
    clearInterval(timer);
  }

  // Timers must have progressed on the event loop while libuv worker threads executed Rust code.
  assert.ok(
    ticks >= 1,
    `expected Node.js event-loop timer ticks during concurrent async work, got ${ticks}`
  );
});

test("transaction blocks external concurrent edits on sp and invalidates leaked tx handles (B4)", async () => {
  const wb = rxls.createWorkbook();
  const s = wb.addSheet("S");
  s.write(0, 0, "orig0");
  s.write(1, 0, "orig1");
  const sp = await rxls.openEditable(await wb.toXlsxChecked());

  let leakedRollbackTx = null;
  let externalBlocked = false;
  let externalDocPropBlocked = false;

  const txPromise = sp.transaction(async (tx) => {
    leakedRollbackTx = tx;
    tx.setCell("S", 0, 0, "from-tx");
    await new Promise((resolve) => setTimeout(resolve, 25));
    throw new Error("tx-abort");
  });

  // Immediately while async transaction is awaiting, external edits on sp must fail closed
  try {
    sp.setCell("S", 1, 0, "external-edit");
  } catch (err) {
    externalBlocked =
      err instanceof rxls.RxlsError &&
      err.kind === "invalid_argument" &&
      err.location === "edit";
  }
  try {
    sp.setDocumentProperties({ title: "external-prop" });
  } catch (err) {
    externalDocPropBlocked =
      err instanceof rxls.RxlsError &&
      err.kind === "invalid_argument" &&
      err.location === "edit";
  }

  await assert.rejects(() => txPromise, /tx-abort/);
  assert.equal(externalBlocked, true, "external sp.setCell must be rejected during active transaction");
  assert.equal(
    externalDocPropBlocked,
    true,
    "external sp.setDocumentProperties must be rejected during active transaction"
  );

  // Rollback restored both cells cleanly
  const afterAbort = await rxls.open(await sp.save());
  assert.equal(afterAbort.sheet("S").cell(0, 0).value, "orig0");
  assert.equal(afterAbort.sheet("S").cell(1, 0).value, "orig1");

  // Leaked tx handle from rolled-back transaction must fail closed on every call
  assert.ok(leakedRollbackTx !== null);
  for (const fn of [
    () => leakedRollbackTx.setCell("S", 0, 0, "stale"),
    () => leakedRollbackTx.setDocumentProperties({ title: "stale" }),
    () => leakedRollbackTx.workbook(),
    () => leakedRollbackTx.editedParts(),
    () => leakedRollbackTx.saveSync(),
  ]) {
    assert.throws(
      fn,
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "invalid_argument" &&
        err.location === "edit"
    );
  }
  await assert.rejects(
    () => leakedRollbackTx.save(),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );
  await assert.rejects(
    () => leakedRollbackTx.transaction(() => {}),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );

  // Leaked tx handle from a committed transaction must also fail closed even during a new tx
  let leakedCommittedTx = null;
  await sp.transaction((tx) => {
    leakedCommittedTx = tx;
    tx.setCell("S", 0, 0, "committed-v1");
  });
  assert.throws(
    () => leakedCommittedTx.setCell("S", 0, 0, "post-commit-mutation"),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );
  await sp.transaction((tx2) => {
    assert.throws(
      () => leakedCommittedTx.setCell("S", 0, 0, "cross-tx-mutation"),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
    tx2.setCell("S", 1, 0, "committed-v2");
  });

  const finalWb = await rxls.open(await sp.save());
  assert.equal(finalWb.sheet("S").cell(0, 0).value, "committed-v1");
  assert.equal(finalWb.sheet("S").cell(1, 0).value, "committed-v2");
});

test("async path APIs snapshot relative path before process.chdir() and reject f32 overflow / unknown options (NB3, NB4, NB6)", async () => {
  const tmpDir = makeTempDir();
  const prevCwd = process.cwd();
  try {
    const d1 = path.join(tmpDir, "d1");
    const d2 = path.join(tmpDir, "d2");
    fs.mkdirSync(d1);
    fs.mkdirSync(d2);

    const wb = rxls.createWorkbook();
    wb.addSheet("S").write(0, 0, "before-chdir");
    const src = path.join(d1, "rel.xlsx");
    await wb.saveXlsx(src);

    // NB3: call openEditablePath with relative path, then chdir IMMEDIATELY before awaiting
    process.chdir(d1);
    const pendingSp = rxls.openEditablePath("rel.xlsx");
    process.chdir(d2);
    const sp = await pendingSp;
    assert.equal(sp.workbook().sheet("S").cell(0, 0).value, "before-chdir");
    await assert.rejects(
      () => sp.saveTo(src, { overwrite: true }),
      (err) => err instanceof rxls.RxlsError && err.kind === "overwrite_refused"
    );

    // NB4: Spreadsheet layout setters reject f32 overflow
    assert.throws(
      () => sp.setColumnWidth("S", 0, 1e308),
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "invalid_argument" &&
        err.location === "edit"
    );
    assert.throws(
      () => sp.setRowHeight("S", 0, 1e308),
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "invalid_argument" &&
        err.location === "edit"
    );

    // NB6: unknown keys rejected on saveTo and WorkbookReader.readWorksheetCells
    await assert.rejects(
      () => sp.saveTo(path.join(d2, "out.xlsx"), { unknownOpt: true }),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
    const reader = await rxls.openReaderPath(src);
    await assert.rejects(
      () => reader.readWorksheetCells({ unknownOpt: true }),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
    await assert.rejects(
      () => reader.readWorksheetCells(0, { unknownOpt: true }),
      (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
    );
    reader.close();
  } finally {
    process.chdir(prevCwd);
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("fromNativeError maps unexpected native errors to internal_error and preserves structured errors", () => {
  const pkgDir = process.env.RXLS_PACKAGE_SPEC || path.resolve(__dirname, "..");
  const { fromNativeError, RxlsError } = require(path.join(pkgDir, "lib", "errors.cjs"));

  const unexpected = fromNativeError(new Error("unexpected napi crash"));
  assert.ok(unexpected instanceof RxlsError);
  assert.equal(unexpected.kind, "internal_error");
  assert.equal(unexpected.location, "binding");
  assert.equal(unexpected.message, "unexpected napi crash");

  const structured = fromNativeError(
    new Error(
      '__RXLS_ERR__:{"kind":"zip","message":"bad zip","location":"container","cause":"truncated","sheet":"S1","row":1,"col":2}'
    )
  );
  assert.ok(structured instanceof RxlsError);
  assert.equal(structured.kind, "zip");
  assert.equal(structured.location, "container");
  assert.equal(structured.cause, "truncated");
  assert.equal(structured.sheet, "S1");
  assert.equal(structured.row, 1);
  assert.equal(structured.col, 2);
});

test("index.d.cts and index.d.mts stay structurally synchronized and Spreadsheet.workbook() is pre-edit snapshot", async () => {
  const pkgDir = process.env.RXLS_PACKAGE_SPEC || path.resolve(__dirname, "..");
  const dCts = fs.readFileSync(path.join(pkgDir, "index.d.cts"), "utf-8").replace(/\r\n/g, "\n");
  const dMts = fs.readFileSync(path.join(pkgDir, "index.d.mts"), "utf-8").replace(/\r\n/g, "\n");

  const marker = "\ndeclare const rxls: {\n";
  const markerIdx = dMts.indexOf(marker);
  assert.ok(markerIdx > 0, "expected ESM default export block in index.d.mts");
  assert.equal(
    dMts.slice(0, markerIdx).trimEnd(),
    dCts.trimEnd(),
    "index.d.cts and index.d.mts declarations diverged"
  );
  assert.ok(dMts.includes("export default rxls;"));

  // Spreadsheet.workbook() returns the pre-edit snapshot from open time
  const wb = rxls.createWorkbook();
  wb.addSheet("Snap").write(0, 0, "before-edit");
  const sp = await rxls.openEditable(await wb.toXlsxChecked());
  sp.setCell("Snap", 0, 0, "after-edit");
  assert.equal(sp.workbook().sheet("Snap").cell(0, 0).value, "before-edit");
  const reopened = await rxls.open(await sp.save());
  assert.equal(reopened.sheet("Snap").cell(0, 0).value, "after-edit");
});

test("P1-6 & P1-7 Wave 1: Spreadsheet Date writes, comments, hyperlinks, tabColor, printArea, tableRange, and rollback", async () => {
  const wb = rxls.createWorkbook();
  const s1 = wb.addSheet("Main");
  s1.write(0, 0, "Name");
  s1.write(0, 1, "Date");
  s1.write(1, 0, "Alice");
  wb.addSheet("Target").write(0, 0, "Landing");
  const baseBytes = await wb.toXlsxChecked();

  const dt = new Date(Date.UTC(2025, 5, 1, 8, 15, 0));
  const sp = await rxls.openEditable(baseBytes);
  sp.setCell("Main", 1, 1, dt);
  assert.throws(
    () => sp.setCell("Main", 1, 1, new Date(Number.NaN)),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );
  sp.setComment("Main", 0, 0, "Header note", "Reviewer");
  sp.setExternalHyperlink("Main", 1, 0, "https://example.com");
  sp.setInternalHyperlink("Main", 0, 1, "Target!A1");
  sp.setSheetTabColor("Main", "#228B22");
  sp.setPrintArea("Main", "A1:B2");

  const saved1 = await sp.save();
  const r1 = await rxls.open(saved1);
  const m1 = r1.sheet("Main");
  assert.equal(m1.cell(1, 1).asDate().toISOString(), dt.toISOString());
  assert.deepEqual(m1.comments(), [
    { row: 0, col: 0, text: "Header note", author: "Reviewer" },
  ]);
  assert.ok(
    m1.hyperlinks().some(([r, c, url]) => r === 1 && c === 0 && url === "https://example.com")
  );
  assert.equal(m1.tabColor(), "#228B22");
  assert.equal((await r1.report()).features.page_setup, 1);
  assert.ok(
    readZipParts(saved1).get("xl/workbook.xml").toString("utf-8").includes("_xlnm.Print_Area")
  );

  // Delete comment, delete hyperlink, clear print area, and verify transaction rollback
  const sp2 = await rxls.openEditable(saved1);
  await sp2.transaction(async (tx) => {
    tx.deleteComment("Main", 0, 0);
    tx.deleteHyperlink("Main", 1, 0);
    tx.setPrintArea("Main", null);
  });

  await assert.rejects(
    () =>
      sp2.transaction(async (tx) => {
        tx.setSheetTabColor("Main", "#FF0000");
        throw new Error("rollback-test");
      }),
    /rollback-test/
  );

  const saved2 = await sp2.save();
  const r2 = await rxls.open(saved2);
  const m2 = r2.sheet("Main");
  assert.deepEqual(m2.comments(), []);
  assert.ok(!m2.hyperlinks().some(([, , url]) => url === "https://example.com"));
  assert.equal(m2.tabColor(), "#228B22");
  assert.equal((await r2.report()).features.page_setup, 0);
  assert.ok(
    !readZipParts(saved2).get("xl/workbook.xml").toString("utf-8").includes("_xlnm.Print_Area")
  );

  // setTableRange unconditionally on reader-structural.xlsx (contains table1.xml)
  const structSrc = path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx");
  const structWb = await rxls.openPath(structSrc);
  assert.ok(structWb.tableNames().length > 0);
  let tableHit = null;
  for (const s of structWb) {
    for (const t of s.tables()) {
      tableHit = { sheetName: s.name, table: t };
      break;
    }
    if (tableHit) break;
  }
  assert.ok(tableHit !== null, "expected table in reader-structural.xlsx");
  const [tr0, tc0, tr1, tc1] = tableHit.table.range;
  const spTbl = await rxls.openEditablePath(structSrc);
  spTbl.setTableRange(tableHit.sheetName, tableHit.table.name, [tr0, tc0, tr1 + 1, tc1]);
  const reopenedTbl = await rxls.open(await spTbl.save());
  const updatedTbl = reopenedTbl
    .sheet(tableHit.sheetName)
    .tables()
    .find((t) => t.name === tableHit.table.name);
  assert.deepEqual(updatedTbl.range, [tr0, tc0, tr1 + 1, tc1]);

  // Read-only .xls rejects new edit methods
  const spRo = await rxls.openEditablePath(
    path.join(FIXTURES_DIR, "xls", "reader-basic.xls")
  );
  assert.throws(
    () => spRo.setComment(spRo.workbook().sheetNames()[0], 0, 0, "nope"),
    (err) => err instanceof rxls.RxlsError && err.kind === "read_only"
  );
});
