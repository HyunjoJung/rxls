import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const entrySpec =
  process.env.RXLS_PACKAGE_SPEC || path.resolve(__dirname, "..", "index.mjs");

const mod = await import(
  entrySpec === "@rxls/node" || entrySpec.startsWith("@rxls/node/")
    ? entrySpec
    : pathToFileURL(entrySpec).href
);

test("ESM named and default imports expose the full rxls API", async () => {
  assert.equal(typeof mod.VERSION, "string");
  assert.equal(typeof mod.open, "function");
  assert.equal(typeof mod.openPath, "function");
  assert.equal(typeof mod.extractTextPath, "function");
  assert.equal(typeof mod.extractTextPathSync, "function");
  assert.equal(typeof mod.excelSerialToDatetime, "function");
  assert.equal(typeof mod.dateToExcelSerial, "function");
  assert.equal(typeof mod.createWorkbook, "function");
  assert.equal(typeof mod.RxlsError, "function");
  assert.equal(mod.default.open, mod.open);
  assert.equal(mod.default.extractTextPath, mod.extractTextPath);
  assert.equal(mod.default.excelSerialToDatetime, mod.excelSerialToDatetime);
  assert.equal(mod.default.dateToExcelSerial, mod.dateToExcelSerial);
  assert.equal(mod.default.RxlsError, mod.RxlsError);

  const wb = mod.createWorkbook();
  const sheet = wb.addSheet("EsmSheet");
  sheet.write(0, 0, "ESM Hello", new mod.Format({ bold: true, color: "#1F4E78" }));
  sheet.write(0, 1, 42);
  const bytes = await wb.toXlsxChecked();

  const reopened = await mod.open(bytes);
  assert.equal(reopened.format, "xlsx");
  assert.equal(reopened.sheet("EsmSheet").cell(0, 0).value, "ESM Hello");
  assert.equal(reopened.sheet("EsmSheet").cell(0, 1).value, 42);

  await assert.rejects(
    () => mod.open(Buffer.from("invalid")),
    (err) => err instanceof Error && err instanceof mod.RxlsError && err.kind === "not_ole2"
  );
});
