import {
  VERSION,
  DEFAULT_EXPORT_MAX_BYTES,
  DEFAULT_SYNC_MAX_INPUT_BYTES,
  RxlsError,
  Format,
  createWorkbook,
  open,
  openSync,
  openEditable,
  type Workbook,
  type Spreadsheet,
} from "@rxls/node";

async function main(): Promise<void> {
  if (typeof VERSION !== "string" || DEFAULT_EXPORT_MAX_BYTES <= 0 || DEFAULT_SYNC_MAX_INPUT_BYTES <= 0) {
    throw new Error("missing rxls constants");
  }
  const wb: Workbook = createWorkbook();
  const fmt = new Format({ color: "#FF0000" }).merge({ color: [0, 255, 0] });
  const sheet = wb.addSheet("CjsStrict");
  sheet.write(0, 0, "CJS-TS-OK", fmt);
  const xlsxBuf: Buffer = await wb.toXlsxChecked();

  const opened: Workbook = await open(xlsxBuf);
  if (opened.sheet("CjsStrict").cell(0, 0)?.value !== "CJS-TS-OK") {
    throw new Error("unexpected cell value in CJS TS runtime smoke");
  }
  const openedSync: Workbook = openSync(xlsxBuf);
  if (openedSync.sheetNames()[0] !== "CjsStrict") {
    throw new Error("unexpected sync sheet name");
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
    if (err instanceof Error && err instanceof RxlsError && err.kind === "not_ole2") {
      caughtStructured = true;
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
