"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const { FIXTURES_DIR, loadRxls, makeTempDir, readZipParts } = require("./helpers.cjs");

const rxls = loadRxls();

test("CSV export supports sheet, sheetName, A1 range, custom options, and limits", async () => {
  const wb = rxls.createWorkbook();
  const s1 = wb.addSheet("Alpha");
  s1.write(0, 0, "ignored");
  const s2 = wb.addSheet("Beta");
  s2.write(0, 0, "name");
  s2.write(0, 1, "input");
  s2.write(2, 0, 'a,"b"');
  s2.write(2, 1, "=1+1");

  const reopened = await rxls.open(await wb.toXlsxChecked());

  const byIdx = await reopened.toCsv({ sheet: 1 });
  const byName = await reopened.toCsv({ sheetName: "Beta" });
  const byStr = await reopened.toCsv({ sheet: "Beta" });
  const bySheet = await reopened.sheet("Beta").toCsv();
  assert.equal(byIdx, byName);
  assert.equal(byStr, byName);
  assert.equal(bySheet, byName);

  // Passing both sheet and sheetName fails cleanly
  await assert.rejects(
    () => reopened.toCsv({ sheet: 0, sheetName: "Beta" }),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );

  // A1 range preserves blank row 1
  const rect = await reopened.toCsv({ sheetName: "Beta", range: "A1:B3" });
  assert.equal(rect, 'name,input\n,\n"a,""b""",=1+1');

  // Escape formula policy + custom delimiter + CRLF + BOM
  const escaped = await reopened.toCsv({
    sheetName: "Beta",
    range: "A1:B3",
    delimiter: ";",
    newline: "crlf",
    bom: true,
    formulaPolicy: "escape",
  });
  assert.equal(escaped, '\ufeffname;input\r\n;\r\n"a,""b""";"\'=1+1"');

  // Literal "\r\n" and "\n" CsvNewline values match "crlf" and "lf"
  assert.equal(
    await reopened.toCsv({ sheetName: "Beta", range: "A1:B3", newline: "\r\n" }),
    await reopened.toCsv({ sheetName: "Beta", range: "A1:B3", newline: "crlf" })
  );
  assert.equal(
    await reopened.toCsv({ sheetName: "Beta", range: "A1:B3", newline: "\n" }),
    await reopened.toCsv({ sheetName: "Beta", range: "A1:B3", newline: "lf" })
  );

  // Invalid range rejected
  await assert.rejects(
    () => reopened.toCsv({ sheetName: "Beta", range: "B3:A1" }),
    (err) => err instanceof rxls.RxlsError && err.kind === "invalid_argument"
  );

  // Invalid delimiter rejected
  await assert.rejects(
    () => reopened.toCsv({ sheet: 0, delimiter: '"' }),
    (err) =>
      err instanceof rxls.RxlsError &&
      err.kind === "invalid_export_delimiter" &&
      err.location === "output"
  );
});

test("enforces export maxOutputBytes across CSV, HTML, and Markdown", async () => {
  const wb = await rxls.openPath(
    path.join(FIXTURES_DIR, "xlsx", "reader-structural.xlsx")
  );

  for (const fn of [
    () => wb.toCsv({ sheet: 0, maxOutputBytes: 2 }),
    () => wb.toCsv({ sheet: 0, range: "A1:B2", maxOutputBytes: 2 }),
    () => wb.toHtml({ sheet: 0, maxOutputBytes: 2 }),
    () => wb.toMarkdown({ sheet: 0, maxOutputBytes: 2 }),
    () => wb.sheet(0).toCsv({ maxOutputBytes: 2 }),
    () => wb.sheet(0).toHtml({ maxOutputBytes: 2 }),
    () => wb.sheet(0).toMarkdown({ maxOutputBytes: 2 }),
  ]) {
    await assert.rejects(
      fn,
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "output_too_large" &&
        err.location === "output"
    );
  }

  const html = await wb.toHtml({ sheet: 0 });
  const md = await wb.toMarkdown({ sheet: 0 });
  assert.ok(html.startsWith("<table>"));
  assert.equal(html, await wb.sheet(0).toHtml());
  assert.equal(md, await wb.sheet(0).toMarkdown());
  assert.ok(md.length > 0);

  const reportJson = await wb.reportJson();
  const report = await wb.report();
  assert.deepEqual(report, JSON.parse(reportJson));
  assert.equal(report.schema_version, 2);
  assert.equal(report.format, "xlsx");
  assert.equal(report.stats.sheets, wb.sheetNames().length);
});

test("authors styled .xlsx workbooks with Format, rich text, URLs, merges, and saveXlsx", async () => {
  const tmpDir = makeTempDir();
  try {
    const wb = rxls.createWorkbook();
    wb.setProperties({
      title: "Budget 2027",
      subject: "Quarterly",
      creator: "Finance",
      keywords: "budget,q1",
      description: "Authored via rxls-node",
      lastModifiedBy: "Reviewer",
      company: "Example Corp",
      created: "2027-01-01T00:00:00Z",
    });
    wb.defineName("TaxRate", "Summary!$B$2");

    const headerFmt = new rxls.Format({
      fontName: "Calibri",
      size: 12,
      color: "#FFFFFF",
      bold: true,
      fill: [31, 78, 120],
      align: "center",
      valign: "center",
      borderBottom: "medium",
      wrap: true,
    });
    const moneyFmt = new rxls.Format({ numFmt: "#,##0.00" }).withAlign("right");
    const accentFmt = new rxls.Format({ bold: true, color: "#C00000" });

    const sheet = wb.addSheet("Summary");
    sheet.write(0, 0, "Category", headerFmt);
    sheet.write(0, 1, "Amount", headerFmt);
    sheet.write(1, 0, "Compute");
    sheet.write(1, 1, 1500.25, moneyFmt);
    sheet.write(2, 0, true);
    sheet.writeDate(2, 1, 46388.0, { numFmt: "yyyy-mm-dd" });
    sheet.writeFormula(3, 1, "=B2*1.1", 1650.275, moneyFmt);
    sheet.writeFormula(3, 2, "B2*2", moneyFmt);
    sheet.writeRichText(4, 0, [["Important: ", accentFmt], "review required"]);
    sheet.writeUrl(5, 0, "https://example.com/report", "External Report");
    sheet.writeUrl(5, 1, "https://example.org/formatted", accentFmt);
    sheet.mergeRange(6, 0, 6, 1, "Footer Note", headerFmt);
    sheet.setColumnWidth(0, 24.0);
    sheet.setRowHeight(0, 24.0);
    sheet.freezePanes(1, 0);
    sheet.setAutofilter(0, 0, 5, 1);
    sheet.setTabColor("#2E75B6");

    const hidden = wb.addSheet("Notes");
    hidden.write(0, 0, "Internal");
    hidden.hide();
    wb.defineLocalName("Summary", "LocalTax", "Summary!$B$2");
    wb.setActiveSheet(0);

    const xlsxBytes = await wb.toXlsxChecked();
    assert.ok(Buffer.isBuffer(xlsxBytes));
    assert.equal(xlsxBytes.subarray(0, 2).toString("ascii"), "PK");
    assert.deepEqual(xlsxBytes, await wb.toXlsx());

    const outPath = path.join(tmpDir, "authored.xlsx");
    await wb.saveXlsx(outPath);
    assert.deepEqual(fs.readFileSync(outPath), xlsxBytes);

    // Refuses overwrite by default; succeeds when overwrite: true
    await assert.rejects(
      () => wb.saveXlsx(outPath),
      (err) => err instanceof rxls.RxlsError && err.kind === "overwrite_refused"
    );
    await wb.saveXlsx(outPath, { overwrite: true });

    const reopened = await rxls.open(xlsxBytes);
    assert.equal(reopened.format, "xlsx");
    assert.deepEqual(reopened.sheetNames(), ["Summary", "Notes"]);
    assert.equal(reopened.properties().title, "Budget 2027");
    assert.equal(reopened.properties().company, "Example Corp");
    assert.deepEqual(reopened.definedNames(), [["TaxRate", "Summary!$B$2"]]);
    assert.deepEqual(reopened.localDefinedNames(), [
      ["Summary", "LocalTax", "Summary!$B$2"],
    ]);

    const rs = reopened.sheet("Summary");
    assert.equal(rs.cell(0, 0).value, "Category");
    assert.ok(Math.abs(rs.cell(1, 1).value - 1500.25) < 1e-9);
    assert.equal(rs.cell(2, 0).kind, "boolean");
    assert.equal(rs.cell(2, 0).value, true);
    assert.equal(rs.cell(2, 1).kind, "date");
    assert.deepEqual(rs.cell(2, 1).asDatetimeTuple(), [2027, 1, 1, 0, 0, 0]);
    const fcell = rs.cell(3, 1);
    assert.equal(fcell.isFormula, true);
    assert.equal(fcell.formula, "B2*1.1");
    assert.ok(Math.abs(fcell.cachedValue - 1650.275) < 1e-9);
    const fcell4 = rs.cell(3, 2);
    assert.equal(fcell4.isFormula, true);
    assert.equal(fcell4.formula, "B2*2");
    assert.equal(rs.cell(4, 0).value, "Important: review required");
    assert.deepEqual(rs.hyperlinks(), [
      [5, 0, "https://example.com/report"],
      [5, 1, "https://example.org/formatted"],
    ]);
    assert.deepEqual(rs.mergedRanges(), [[6, 0, 6, 1]]);
    assert.equal(reopened.sheet("Notes").isHidden, true);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("toXlsxChecked reports structured write errors with sheet/row/col", async () => {
  const wb1 = rxls.createWorkbook();
  wb1.addSheet("Bad:Name");
  await assert.rejects(
    () => wb1.toXlsxChecked(),
    (err) =>
      err instanceof rxls.RxlsError &&
      err.kind === "invalid_sheet_name" &&
      err.location === "write" &&
      err.sheet === "Bad:Name"
  );

  const wb2 = rxls.createWorkbook();
  wb2.addSheet("Data").write(2_000_000, 3, "overflow");
  await assert.rejects(
    () => wb2.toXlsxChecked(),
    (err) =>
      err instanceof rxls.RxlsError &&
      err.kind === "cell_out_of_grid" &&
      err.row === 2_000_000 &&
      err.col === 3
  );
});

test("Format.merge and withColor/withFill override hex <-> RGB colors without conflict (B3)", async () => {
  const hexToRgb = new rxls.Format({ color: "#FF0000", bold: true }).merge(
    new rxls.Format({ color: [0, 255, 0] })
  );
  const rgbToHex = new rxls.Format({ fill: [10, 20, 30] }).merge({
    fill: "#112233",
  });
  const hexFillToRgb = new rxls.Format({ fill: "#112233" }).merge(
    new rxls.Format({ fill: [40, 50, 60] })
  );
  const chained = new rxls.Format({ color: "#FF0000", fill: "#112233" })
    .withColor([0, 128, 255])
    .withFill([1, 2, 3])
    .withColor("#ABCDEF")
    .withFill("#654321");

  const wb = rxls.createWorkbook();
  const s = wb.addSheet("Colors");
  s.write(0, 0, "a", hexToRgb);
  s.write(0, 1, "b", rgbToHex);
  s.write(1, 0, "c", hexFillToRgb);
  s.write(1, 1, "d", chained);

  const bytes = await wb.toXlsxChecked();
  const stylesXml = readZipParts(bytes).get("xl/styles.xml").toString("utf-8");
  assert.ok(stylesXml.includes("00FF00"), "expected overridden RGB color 00FF00");
  assert.ok(stylesXml.includes("112233"), "expected overridden hex fill 112233");
  assert.ok(stylesXml.includes("28323C"), "expected overridden RGB fill 28323C");
  assert.ok(stylesXml.includes("ABCDEF"), "expected chained hex color ABCDEF");
  assert.ok(stylesXml.includes("654321"), "expected chained hex fill 654321");
});

test("rejects f32-overflow layout measures and unknown export/save options (NB4, NB6)", async () => {
  const tmpDir = makeTempDir();
  try {
    const wb = rxls.createWorkbook();
    const s = wb.addSheet("Data");
    s.write(0, 0, "hello");

    // NB4: finite f64 values overflowing f32::MAX must fail closed
    assert.throws(
      () => s.setColumnWidth(0, 1e308),
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "invalid_argument" &&
        err.location === "cell"
    );
    assert.throws(
      () => s.setRowHeight(0, 1e308),
      (err) =>
        err instanceof rxls.RxlsError &&
        err.kind === "invalid_argument" &&
        err.location === "cell"
    );

    // NB6: unknown keys rejected on export and saveXlsx options
    for (const fn of [
      () => wb.toCsv({ unknownOpt: true }),
      () => wb.toCsv({ cellRange: "A1:A1" }),
      () => s.toCsv({ sheet: 0 }),
      () => wb.toHtml({ bogus: 1 }),
      () => s.toHtml({ sheet: 0 }),
      () => wb.toMarkdown({ bogus: 1 }),
      () => wb.saveXlsx(path.join(tmpDir, "bad.xlsx"), { bogus: true }),
    ]) {
      await assert.rejects(
        fn,
        (err) =>
          err instanceof rxls.RxlsError && err.kind === "invalid_argument"
      );
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
