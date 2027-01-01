"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

const {
  FIXTURES_DIR,
  loadRxls,
  getNativeParityBin,
  materializeXlsmFixture,
  makeTempDir,
  readZipParts,
} = require("./helpers.cjs");

const rxls = loadRxls();
const oracleBin = getNativeParityBin();

test("native Rust parity: 5 formats + .xlsm read/export/report match 1:1", async () => {
  assert.ok(
    fs.existsSync(oracleBin),
    `native_parity oracle binary not found at ${oracleBin}`
  );
  const tmpDir = makeTempDir();
  try {
    const xlsmPath = materializeXlsmFixture(tmpDir);
    const cases = [
      ["xls-basic", "xls", path.join(FIXTURES_DIR, "xls", "reader-basic.xls")],
      [
        "xls-cp949",
        "xls",
        path.join(FIXTURES_DIR, "xls", "korean-cp949-biff5.xls"),
      ],
      [
        "xlsx-structural",
        "xlsx",
        path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx"),
      ],
      ["xlsm-vba", "xlsm", xlsmPath],
      [
        "xlsb-basic",
        "xlsb",
        path.join(FIXTURES_DIR, "xlsb", "reader-basic.xlsb"),
      ],
      [
        "ods-basic",
        "ods",
        path.join(FIXTURES_DIR, "ods", "repeated-hidden.ods"),
      ],
    ];

    for (const [id, fmt, srcPath] of cases) {
      const outDir = path.join(tmpDir, id);
      execFileSync(oracleBin, ["inspect", outDir, fmt, srcPath], {
        stdio: "inherit",
      });

      const wb = await rxls.openPath(srcPath);
      assert.equal(wb.format, fmt);
      assert.equal(
        await rxls.extractText(fs.readFileSync(srcPath)),
        fs.readFileSync(path.join(outDir, "text.txt"), "utf-8")
      );
      assert.equal(
        await wb.toCsv({ sheet: 0 }),
        fs.readFileSync(path.join(outDir, "sheet0.csv"), "utf-8")
      );
      assert.equal(
        await wb.toHtml({ sheet: 0 }),
        fs.readFileSync(path.join(outDir, "sheet0.html"), "utf-8")
      );
      assert.equal(
        await wb.toMarkdown({ sheet: 0 }),
        fs.readFileSync(path.join(outDir, "sheet0.md"), "utf-8")
      );
      assert.deepEqual(
        JSON.parse(await wb.reportJson()),
        JSON.parse(fs.readFileSync(path.join(outDir, "report.json"), "utf-8"))
      );
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("native Rust parity: authored .xlsx ZIP parts match byte-for-byte", async () => {
  const tmpDir = makeTempDir();
  try {
    const nativeXlsx = path.join(tmpDir, "native-authored.xlsx");
    execFileSync(oracleBin, ["author", nativeXlsx], { stdio: "inherit" });

    const wb = rxls.createWorkbook();
    wb.setProperties({ title: "Parity Report", creator: "rxls-oracle" });
    const header = new rxls.Format({ bold: true, numFmt: "@" });
    const sheet = wb.addSheet("Summary");
    sheet.write(0, 0, "Metric", header);
    sheet.write(0, 1, "Value", header);
    sheet.write(1, 0, "Revenue");
    sheet.write(1, 1, 1250.5);
    sheet.writeFormula(2, 1, "B2*2", 2501.0);
    sheet.merge(3, 0, 3, 1);
    sheet.write(3, 0, "Merged Note");
    sheet.setColumnWidth(0, 18.0);
    sheet.setRowHeight(0, 22.0);
    sheet.freezePanes(1, 0);
    sheet.setAutofilter(0, 0, 2, 1);
    const nodeBytes = await wb.toXlsxChecked();

    const nativeParts = readZipParts(fs.readFileSync(nativeXlsx));
    const nodeParts = readZipParts(nodeBytes);
    assert.deepEqual([...nodeParts.keys()].sort(), [...nativeParts.keys()].sort());
    for (const [name, expected] of nativeParts.entries()) {
      assert.deepEqual(
        nodeParts.get(name),
        expected,
        `authored part ${name} diverged from native Rust`
      );
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("native Rust parity: edited .xlsx and .xlsm ZIP parts match byte-for-byte", async () => {
  const tmpDir = makeTempDir();
  try {
    const xlsmPath = materializeXlsmFixture(tmpDir);
    const cases = [
      ["xlsx", path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx")],
      ["xlsm", xlsmPath],
    ];

    for (const [kind, src] of cases) {
      const origParts = readZipParts(fs.readFileSync(src));
      const sheetName = (await rxls.openPath(src)).sheetNames()[0];
      const newValue = `NativeParity-${kind}`;
      const nativeEdited = path.join(tmpDir, `native-edited.${kind}`);
      execFileSync(
        oracleBin,
        ["edit-cell", src, sheetName, "0", "0", newValue, nativeEdited],
        { stdio: "inherit" }
      );

      const sp = await rxls.openEditablePath(src);
      sp.setCell(sheetName, 0, 0, newValue);
      const nodeSaved = await sp.save();

      const nativeParts = readZipParts(fs.readFileSync(nativeEdited));
      const nodeParts = readZipParts(nodeSaved);
      assert.deepEqual(
        [...nodeParts.keys()].sort(),
        [...nativeParts.keys()].sort()
      );
      for (const [name, expected] of nativeParts.entries()) {
        assert.deepEqual(
          nodeParts.get(name),
          expected,
          `edited ${kind} part ${name} diverged from native Rust`
        );
      }

      const editedSet = new Set(sp.editedParts());
      for (const [name, origPayload] of origParts.entries()) {
        if (editedSet.has(name) || name === "xl/calcChain.xml") continue;
        assert.deepEqual(
          nodeParts.get(name),
          origPayload,
          `untouched ${kind} part ${name} drifted`
        );
      }
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("native Rust parity: CSV options (sheetName, delimiter, crlf, bom, escape)", async () => {
  const tmpDir = makeTempDir();
  try {
    const src = path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx");
    const wb = await rxls.openPath(src);
    const sheetName = wb.sheetNames()[0];
    const nativeCsv = path.join(tmpDir, "native-options.csv");
    execFileSync(oracleBin, ["csv-sheet-options", src, sheetName, nativeCsv], {
      stdio: "inherit",
    });

    const nodeCsv = await wb.toCsv({
      sheetName,
      delimiter: ";",
      newline: "crlf",
      bom: true,
      formulaPolicy: "escape",
    });
    assert.deepEqual(Buffer.from(nodeCsv, "utf-8"), fs.readFileSync(nativeCsv));
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
