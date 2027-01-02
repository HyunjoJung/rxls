import rxls, {
  VERSION,
  DEFAULT_EXPORT_MAX_BYTES,
  DEFAULT_SYNC_MAX_INPUT_BYTES,
  RxlsError,
  Format,
  createWorkbook,
  open,
  openSync,
  openPath,
  openPathSync,
  extractText,
  extractTextSync,
  openEditable,
  openEditableSync,
  openEditablePath,
  openEditablePathSync,
  openReader,
  openReaderSync,
  openReaderPath,
  openReaderPathSync,
  type OpenOptions,
  type RxlsErrorKind,
  type CsvNewline,
  type Workbook,
  type Spreadsheet,
  type WorkbookReader,
  type Cell,
  type Sheet,
  type WorkbookReport,
  type DocumentProperties,
  type FormatOptions,
} from "@rxls/node";

async function checkStrictTypes(samplePath: string, sampleBytes: Uint8Array): Promise<void> {
  const ver: string = VERSION;
  const maxExport: number = DEFAULT_EXPORT_MAX_BYTES;
  const maxSync: number = DEFAULT_SYNC_MAX_INPUT_BYTES;
  void ver;
  void maxExport;
  void maxSync;
  void rxls.open;

  const opts: OpenOptions = {
    maxInflatedBytes: 64 * 1024 * 1024,
    maxRetainedBytes: 32 * 1024 * 1024,
    maxSheets: 128,
    sheetNames: ["Sheet1"],
    codepage: 949,
  };

  const wb: Workbook = await open(sampleBytes, opts);
  const wbSync: Workbook = openSync(sampleBytes);
  const wbPath: Workbook = await openPath(samplePath);
  const wbPathSync: Workbook = openPathSync(samplePath);
  const text: string = await extractText(sampleBytes);
  const textSync: string = extractTextSync(sampleBytes);
  void wbSync;
  void wbPath;
  void wbPathSync;
  void text;
  void textSync;

  const fmtOpts: FormatOptions = {
    bold: true,
    color: "#FFFFFF",
    fill: [31, 78, 120],
    align: "center",
    valign: "middle",
    borderBottom: "medium",
    numFmt: "#,##0.00",
  };
  const fmt = new Format(fmtOpts).withItalic().withWrap();

  const authored: Workbook = createWorkbook();
  authored.setProperties({ title: "Strict TS", creator: "TypeCheck" });
  const sheet: Sheet = authored.addSheet("Data");
  sheet.write(0, 0, "Metric", fmt);
  sheet.write(0, 1, 100.5, { numFmt: "0.00" });
  sheet.writeFormula(1, 1, "B1*2", 201, fmt);
  sheet.writeFormula(1, 2, "B1*3", fmt);
  sheet.writeFormula(1, 3, "B1*4", { bold: true });
  sheet.writeRichText(2, 0, [["Bold: ", fmt], "plain"]);
  sheet.writeUrl(3, 0, "https://example.com", "Example", fmt);
  sheet.writeUrl(3, 1, "https://example.org", fmt);
  sheet.writeUrl(3, 2, "https://example.net", { underline: true });
  sheet.mergeRange(4, 0, 4, 1, "Footer", fmt);
  sheet.setColumnWidth(0, 20);
  sheet.setRowHeight(0, 18);
  sheet.freezePanes(1, 0);
  sheet.setAutofilter(0, 0, 3, 1);
  sheet.setTabColor("#1F4E78");

  const crlfNewline: CsvNewline = "\r\n";
  const csv: string = await authored.toCsv({
    sheetName: "Data",
    range: "A1:B2",
    delimiter: ",",
    newline: crlfNewline,
    bom: false,
    formulaPolicy: "escape",
    maxOutputBytes: 4096,
  });
  const html: string = await authored.toHtml({ sheet: 0, maxOutputBytes: 4096 });
  const md: string = await authored.toMarkdown({ sheet: 0, maxOutputBytes: 4096 });
  const report: WorkbookReport = await authored.report();
  const props: DocumentProperties = authored.properties();
  const xlsxBuf: Buffer = await authored.toXlsxChecked();
  const rawXlsx: Buffer = await authored.toXlsx();
  await authored.saveXlsx(samplePath, { overwrite: false });
  void csv;
  void html;
  void md;
  void report;
  void props;
  void rawXlsx;

  const cell: Cell | null = wb.sheet(0).cell(0, 0);
  if (cell !== null) {
    const k = cell.kind;
    const v = cell.value;
    const cv = cell.cachedValue;
    const dt = cell.asDatetimeTuple();
    void k;
    void v;
    void cv;
    void dt;
  }

  const sp: Spreadsheet = await openEditable(xlsxBuf);
  const spSync: Spreadsheet = openEditableSync(xlsxBuf);
  const spPath: Spreadsheet = await openEditablePath(samplePath);
  const spPathSync: Spreadsheet = openEditablePathSync(samplePath);
  void spSync;
  void spPath;
  void spPathSync;

  if (sp.canEdit) {
    const committed: number = await sp.transaction(async (tx) => {
      tx.setCell("Data", 0, 0, "Updated");
      tx.setFormula("Data", 1, 1, "B1*3", 301.5);
      tx.setFormulaCachedValues([["Data", 1, 1, 301.5]]);
      tx.clearCell("Data", 2, 0);
      tx.setDocumentProperties({ title: "Updated" });
      return 1;
    });
    void committed;
    const saved: Buffer = await sp.save();
    await sp.saveTo(samplePath, { overwrite: false });
    void saved;
  }

  const reader: WorkbookReader = await openReader(xlsxBuf);
  const readerSync: WorkbookReader = openReaderSync(xlsxBuf);
  const readerPath: WorkbookReader = await openReaderPath(samplePath);
  const readerPathSync: WorkbookReader = openReaderPathSync(samplePath);
  const streamed: Cell[] = await reader.readWorksheetCells({ sheet: 0, limit: 10 });
  reader.close();
  readerSync[Symbol.dispose]();
  void readerPath;
  void readerPathSync;
  void streamed;

  try {
    await open(new Uint8Array());
  } catch (err: unknown) {
    if (err instanceof RxlsError) {
      const errKind: RxlsErrorKind = err.kind;
      const info: [RxlsErrorKind, string, string | null, string | null, number | null, number | null] = [
        errKind,
        err.location,
        err.cause,
        err.sheet,
        err.row,
        err.col,
      ];
      void info;
    }
  }
}

void checkStrictTypes;
