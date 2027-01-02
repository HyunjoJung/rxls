import {
  VERSION,
  DEFAULT_EXPORT_MAX_BYTES,
  DEFAULT_SYNC_MAX_INPUT_BYTES,
  RxlsError,
  Format,
  createWorkbook,
  open,
  openSync,
  extractTextPath,
  extractTextPathSync,
  excelSerialToDatetime,
  dateToExcelSerial,
  openEditable,
  openReader,
  type CsvNewline,
  type RxlsErrorKind,
  type Workbook,
  type Spreadsheet,
  type WorkbookReader,
} from "@rxls/node";

async function main(): Promise<void> {
  if (typeof VERSION !== "string" || DEFAULT_EXPORT_MAX_BYTES <= 0 || DEFAULT_SYNC_MAX_INPUT_BYTES <= 0) {
    throw new Error("missing rxls constants");
  }
  const wb: Workbook = createWorkbook();
  const fmt = new Format({ color: "#FF0000" }).merge({ color: [0, 255, 0] });
  const sheet = wb.addSheet("CjsStrict");
  sheet.write(0, 0, "CJS-TS-OK", fmt);
  sheet.write(0, 3, new Date(Date.UTC(2024, 2, 15)));
  sheet.writeFormula(0, 1, "1+1", fmt);
  sheet.writeUrl(0, 2, "https://example.com", fmt);
  const serial: number = dateToExcelSerial(new Date(Date.UTC(2024, 2, 15)));
  const roundtripDate: Date | null = excelSerialToDatetime(serial);
  if (!roundtripDate) {
    throw new Error("expected roundtrip date");
  }
  void extractTextPath;
  void extractTextPathSync;
  const newline: CsvNewline = "\r\n";
  const csvOut: string = await wb.toCsv({ sheet: 0, newline });
  if (!csvOut.includes("CJS-TS-OK")) {
    throw new Error("unexpected CSV output in CJS TS runtime smoke");
  }
  const xlsxBuf: Buffer = await wb.toXlsxChecked();

  const opened: Workbook = await open(xlsxBuf);
  if (opened.sheet("CjsStrict").cell("A1")?.value !== "CJS-TS-OK") {
    throw new Error("unexpected cell value in CJS TS runtime smoke");
  }
  const denseVals = opened.sheet("CjsStrict").rows({ dense: true, valuesOnly: true });
  if (denseVals[0][0] !== "CJS-TS-OK") {
    throw new Error("unexpected dense valuesOnly output");
  }
  const objects = opened.sheet("CjsStrict").toObjects();
  void objects;
  for (const s of opened) {
    for (const row of s) {
      void row;
    }
  }
  const openedSync: Workbook = openSync(xlsxBuf);
  if (openedSync.sheetNames()[0] !== "CjsStrict") {
    throw new Error("unexpected sync sheet name");
  }

  const reader: WorkbookReader = await openReader(xlsxBuf);
  if (reader.sheetNames()[0] !== "CjsStrict") {
    throw new Error("unexpected reader sheet name");
  }
  reader.close();
  if (typeof Symbol.dispose === "symbol") {
    const reader2: WorkbookReader = await openReader(xlsxBuf);
    reader2[Symbol.dispose]();
  }

  const sp: Spreadsheet = await openEditable(xlsxBuf);
  await sp.transaction(async (tx) => {
    tx.setCell("CjsStrict", 0, 0, "CJS-TS-EDITED");
  });
  const saved: Buffer = await sp.save();
  const reopened: Workbook = await open(saved);
  if (reopened.sheet("CjsStrict").cell(0, 0)?.value !== "CJS-TS-EDITED") {
    throw new Error("unexpected edited cell value in CJS TS runtime smoke");
  }

  let caughtStructured = false;
  try {
    await open(Buffer.from("invalid"));
  } catch (err: unknown) {
    if (err instanceof Error && err instanceof RxlsError) {
      const kind: RxlsErrorKind = err.kind;
      if (kind === "not_ole2") {
        caughtStructured = true;
      }
    }
  }
  if (!caughtStructured) {
    throw new Error("expected structured RxlsError in CJS TS runtime smoke");
  }
}

main().catch((err: unknown) => {
  console.error(err);
  process.exit(1);
});
