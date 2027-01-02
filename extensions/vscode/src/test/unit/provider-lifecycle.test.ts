import assert from "node:assert/strict";
import * as path from "node:path";
import test from "node:test";
import type * as vscode from "vscode";

import type { DocumentChangeKind, RxlsPreviewDocument } from "../../document";
import { MAX_OPEN_PREVIEWS, MAX_WORKBOOK_BYTES } from "../../protocol";
import type { PreviewEvent, RxlsPreviewProvider } from "../../provider";

const SVG = new TextEncoder().encode("<svg></svg>");
const VALID_HTML = new TextEncoder().encode(
  '<head><meta http-equiv="Content-Security-Policy" content="default-src none" /></head>'
);

class TestUri {
  public constructor(
    public readonly path: string,
    public readonly scheme = "file",
    public readonly authority = "",
    public readonly query = "",
    public readonly fragment = ""
  ) {}

  public with(change: {
    scheme?: string;
    authority?: string;
    path?: string;
    query?: string;
    fragment?: string;
  }): TestUri {
    return new TestUri(
      change.path ?? this.path,
      change.scheme ?? this.scheme,
      change.authority ?? this.authority,
      change.query ?? this.query,
      change.fragment ?? this.fragment
    );
  }

  public toString(): string {
    const auth = this.authority ? `//${this.authority}` : "";
    const q = this.query ? `?${this.query}` : "";
    const f = this.fragment ? `#${this.fragment}` : "";
    return `${this.scheme}:${auth}${this.path}${q}${f}`;
  }

  public static joinPath(base: TestUri, ...segments: string[]): TestUri {
    return new TestUri(
      path.posix.join(base.path, ...segments),
      base.scheme,
      base.authority,
      base.query,
      base.fragment
    );
  }
}

class MockEmitter<T> {
  private readonly listeners = new Set<(value: T) => void>();
  public readonly event = (listener: (value: T) => void) => {
    this.listeners.add(listener);
    return { dispose: () => this.listeners.delete(listener) };
  };
  public get listenerCount(): number {
    return this.listeners.size;
  }
  public fire(value: T): void {
    for (const listener of [...this.listeners]) {
      listener(value);
    }
  }
  public dispose(): void {
    this.listeners.clear();
  }
}

class MockFileSystemError extends Error {
  public constructor(public readonly code: string, message = code) {
    super(message);
  }
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve(value: T): void;
  reject(error: unknown): void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

interface HostEnv {
  workspaceFolders: { uri: TestUri }[] | undefined;
  infoMessages: string[];
  dialogs: Record<string, unknown>[];
  writes: { uri: TestUri; bytes: Uint8Array }[];
  dialogResult: TestUri | undefined;
  statHandler: (uri: TestUri) => Promise<{ type: number; size: number }>;
  readFileHandler: (uri: TestUri) => Promise<Uint8Array>;
  isWritableFileSystem: (scheme: string) => boolean | undefined;
}

let env: HostEnv;

function resetEnv(): HostEnv {
  env = {
    workspaceFolders: [{ uri: new TestUri("/workspace", "file") }],
    infoMessages: [],
    dialogs: [],
    writes: [],
    dialogResult: undefined,
    statHandler: async () => ({ type: 1, size: 1024 }),
    readFileHandler: async (uri: TestUri) =>
      uri.path.endsWith("index.html") ? VALID_HTML : new Uint8Array(1024),
    isWritableFileSystem: (scheme: string) => {
      if (scheme === "file" || scheme === "vscode-remote" || scheme === "rxls-writable") {
        return true;
      }
      if (scheme === "git" || scheme === "vscode-vfs" || scheme === "zip" || scheme === "readonly") {
        return false;
      }
      return undefined;
    }
  };
  return env;
}

resetEnv();

const mockVscode = {
  Uri: TestUri,
  EventEmitter: MockEmitter,
  ExtensionMode: { Test: 3 },
  FileType: { File: 1, Directory: 2 },
  RelativePattern: class {
    public constructor(
      public readonly baseUri: TestUri,
      public readonly pattern: string
    ) {}
  },
  CancellationError: class extends Error {},
  FileSystemError: MockFileSystemError,
  window: {
    showInformationMessage(message: string) {
      env.infoMessages.push(message);
      return Promise.resolve(undefined);
    },
    async showSaveDialog(options: Record<string, unknown>): Promise<TestUri | undefined> {
      env.dialogs.push(options);
      return env.dialogResult;
    }
  },
  workspace: {
    get workspaceFolders() {
      return env.workspaceFolders;
    },
    createFileSystemWatcher() {
      const noop = () => ({ dispose() {} });
      return { dispose() {}, onDidChange: noop, onDidCreate: noop, onDidDelete: noop };
    },
    fs: {
      isWritableFileSystem(scheme: string) {
        return env.isWritableFileSystem(scheme);
      },
      stat(uri: TestUri) {
        return env.statHandler(uri);
      },
      readFile(uri: TestUri) {
        return env.readFileHandler(uri);
      },
      async writeFile(uri: TestUri, bytes: Uint8Array): Promise<void> {
        env.writes.push({ uri, bytes: Uint8Array.from(bytes) });
      }
    }
  }
};

const loader = require("node:module") as {
  _load(request: string, parent: unknown, isMain: boolean): unknown;
};
const originalLoad = loader._load;
let Provider: typeof RxlsPreviewProvider;
try {
  loader._load = function (request, parent, isMain) {
    return request === "vscode" ? mockVscode : originalLoad.call(this, request, parent, isMain);
  };
  const docResolved = require.resolve("../../document");
  const providerResolved = require.resolve("../../provider");
  delete require.cache[docResolved];
  delete require.cache[providerResolved];
  Provider = (require("../../provider") as typeof import("../../provider")).RxlsPreviewProvider;
} finally {
  loader._load = originalLoad;
}

interface MockPanelHandle {
  panel: vscode.WebviewPanel;
  document: RxlsPreviewDocument;
  docChangeEmitter: MockEmitter<DocumentChangeKind>;
  messages: Record<string, unknown>[];
  active: boolean;
  visible: boolean;
  postMessageImpl: (value: Record<string, unknown>) => Promise<boolean>;
  receive(value: unknown): Promise<void>;
  fireDispose(): void;
  fireViewState(state: { active: boolean; visible: boolean }): void;
}

function createMockPanel(uri: TestUri, options?: { active?: boolean; visible?: boolean }): MockPanelHandle {
  const messages: Record<string, unknown>[] = [];
  const disposeEmitter = new MockEmitter<void>();
  const viewStateEmitter = new MockEmitter<{ webviewPanel: vscode.WebviewPanel }>();
  const docChangeEmitter = new MockEmitter<DocumentChangeKind>();
  let receiver: ((value: unknown) => unknown) | undefined;

  const handle: MockPanelHandle = {
    active: options?.active ?? true,
    visible: options?.visible ?? true,
    messages,
    docChangeEmitter,
    postMessageImpl: async (value: Record<string, unknown>) => {
      messages.push(value);
      return true;
    },
    panel: null as unknown as vscode.WebviewPanel,
    document: {
      uri: uri as unknown as vscode.Uri,
      onDidChange: docChangeEmitter.event,
      dispose() {
        docChangeEmitter.dispose();
      }
    } as unknown as RxlsPreviewDocument,
    async receive(value: unknown): Promise<void> {
      assert.ok(receiver, "message listener was not registered");
      await receiver(value);
    },
    fireDispose(): void {
      disposeEmitter.fire();
    },
    fireViewState(state: { active: boolean; visible: boolean }): void {
      handle.active = state.active;
      handle.visible = state.visible;
      viewStateEmitter.fire({ webviewPanel: handle.panel });
    }
  };

  handle.panel = {
    get active() {
      return handle.active;
    },
    get visible() {
      return handle.visible;
    },
    webview: {
      options: {},
      html: "",
      cspSource: "vscode-webview:",
      asWebviewUri: (value: TestUri) => value,
      onDidReceiveMessage(callback: (value: unknown) => unknown) {
        receiver = callback;
        return {
          dispose() {
            if (receiver === callback) {
              receiver = undefined;
            }
          }
        };
      },
      postMessage(value: Record<string, unknown>) {
        return handle.postMessageImpl(value);
      }
    },
    onDidDispose: disposeEmitter.event,
    onDidChangeViewState: viewStateEmitter.event
  } as unknown as vscode.WebviewPanel;

  return handle;
}

function createProvider() {
  const context = {
    extensionUri: new TestUri("/extension", "file"),
    extensionMode: 3
  } as unknown as vscode.ExtensionContext;
  const provider = new Provider(context);
  const events: PreviewEvent[] = [];
  const sub = provider.api.onDidChangePreview((event) => events.push(event));
  return {
    provider,
    events,
    dispose() {
      sub.dispose();
      provider.dispose();
    }
  };
}

async function openAndReady(
  provider: RxlsPreviewProvider,
  uri: TestUri,
  options?: { active?: boolean; visible?: boolean }
): Promise<MockPanelHandle> {
  const handle = createMockPanel(uri, options);
  const token = { isCancellationRequested: false } as vscode.CancellationToken;
  await provider.resolveCustomEditor(handle.document, handle.panel, token);
  await handle.receive({ type: "ready" });
  return handle;
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 6; i += 1) {
    await Promise.resolve();
  }
  await new Promise((resolve) => setTimeout(resolve, 10));
}

test("four corrupt files reporting preview-error release quota and do not block a fifth valid workbook", async () => {
  resetEnv();
  const size = MAX_WORKBOOK_BYTES;
  const payload = new Uint8Array(size);
  env.statHandler = async () => ({ type: 1, size });
  env.readFileHandler = async (uri) => (uri.path.endsWith("index.html") ? VALID_HTML : payload);

  const { provider, events, dispose } = createProvider();
  try {
    const handles: MockPanelHandle[] = [];
    for (let i = 0; i < MAX_OPEN_PREVIEWS; i += 1) {
      const handle = await openAndReady(provider, new TestUri(`/workspace/corrupt-${i}.xlsx`));
      handles.push(handle);
      const loadMessage = handle.messages.find((m) => m.type === "load");
      assert.ok(loadMessage, `corrupt-${i} should receive load message`);
      await handle.receive({
        type: "preview-error",
        generation: loadMessage.generation,
        code: "invalid_workbook",
        message: "Workbook could not be parsed."
      });
    }

    // All four corrupt tabs remain open, yet a fifth 32 MiB valid workbook loads cleanly.
    const fifth = await openAndReady(provider, new TestUri("/workspace/valid-5.xlsx"));
    const fifthLoad = fifth.messages.find((m) => m.type === "load");
    assert.ok(fifthLoad, "fifth workbook should not be blocked by failed previews");
    const fifthErrors = fifth.messages.filter((m) => m.type === "host-error");
    assert.deepEqual(fifthErrors, []);
    assert.equal(
      events.filter((e) => e.status === "error" && e.code === "invalid_workbook").length,
      MAX_OPEN_PREVIEWS
    );
  } finally {
    dispose();
  }
});

test("stale preview-error from a superseded generation does not release active retainedBytes", async () => {
  resetEnv();
  const size = MAX_WORKBOOK_BYTES;
  const payload = new Uint8Array(size);
  env.statHandler = async () => ({ type: 1, size });
  env.readFileHandler = async (uri) => (uri.path.endsWith("index.html") ? VALID_HTML : payload);

  const { provider, events, dispose } = createProvider();
  try {
    const first = await openAndReady(provider, new TestUri("/workspace/book-0.xlsx"));
    const firstLoad = first.messages.find((m) => m.type === "load");
    assert.equal(firstLoad?.generation, 1);

    // Reload produces generation 2; then a stale preview-error for generation 1 arrives.
    await first.receive({ type: "reload" });
    const secondLoad = first.messages.filter((m) => m.type === "load").at(-1);
    assert.equal(secondLoad?.generation, 2);

    await first.receive({
      type: "preview-error",
      generation: 1,
      code: "stale_error",
      message: "Late error from superseded generation."
    });
    assert.equal(
      events.some((e) => e.code === "stale_error"),
      false,
      "stale preview-error must not emit an error event"
    );

    // Open 3 more 32 MiB workbooks (total 4 active = 128 MiB).
    for (let i = 1; i < MAX_OPEN_PREVIEWS; i += 1) {
      const handle = await openAndReady(provider, new TestUri(`/workspace/book-${i}.xlsx`));
      assert.ok(handle.messages.some((m) => m.type === "load"));
    }

    // A 5th workbook must still be rejected by session_limit, proving gen 2 retained its slot/bytes.
    const fifth = await openAndReady(provider, new TestUri("/workspace/book-4.xlsx"));
    const fifthError = fifth.messages.find((m) => m.type === "host-error");
    assert.equal(fifthError?.code, "session_limit");
  } finally {
    dispose();
  }
});

test("file deletion (watcher event and FileNotFound reload) releases retainedBytes and slot", async () => {
  resetEnv();
  const size = MAX_WORKBOOK_BYTES;
  const payload = new Uint8Array(size);
  let missingPath: string | undefined;
  env.statHandler = async (uri) => {
    if (uri.path === missingPath) {
      throw new MockFileSystemError("FileNotFound");
    }
    return { type: 1, size };
  };
  env.readFileHandler = async (uri) => (uri.path.endsWith("index.html") ? VALID_HTML : payload);

  const { provider, dispose } = createProvider();
  try {
    const handles: MockPanelHandle[] = [];
    for (let i = 0; i < MAX_OPEN_PREVIEWS; i += 1) {
      handles.push(await openAndReady(provider, new TestUri(`/workspace/live-${i}.xlsx`)));
    }

    // Delete via watcher event releases both slot and 32 MiB.
    handles[0]!.docChangeEmitter.fire("deleted");
    await flushMicrotasks();
    assert.ok(
      handles[0]!.messages.some((m) => m.type === "host-error" && m.code === "file_deleted")
    );

    const replacement = await openAndReady(provider, new TestUri("/workspace/replacement-1.xlsx"));
    assert.ok(replacement.messages.some((m) => m.type === "load"));

    // Delete via FileNotFound during reload also releases slot and 32 MiB.
    missingPath = "/workspace/live-1.xlsx";
    await handles[1]!.receive({ type: "reload" });
    assert.ok(
      handles[1]!.messages.some((m) => m.type === "host-error" && m.code === "file_deleted")
    );

    const replacement2 = await openAndReady(provider, new TestUri("/workspace/replacement-2.xlsx"));
    assert.ok(replacement2.messages.some((m) => m.type === "load"));
  } finally {
    dispose();
  }
});

test("panel disposal races and resolveCustomEditor cancellation never leak sessions or unhandled rejections", async () => {
  resetEnv();
  const rejections: unknown[] = [];
  const onRejection = (reason: unknown) => {
    rejections.push(reason);
  };
  process.on("unhandledRejection", onRejection);

  const { provider, dispose } = createProvider();
  try {
    // 1. sendError / onDocumentChange when postMessage rejects mid-disposal.
    const racing = await openAndReady(provider, new TestUri("/workspace/race.xlsx"));
    racing.postMessageImpl = async () => {
      throw new Error("Webview is disposed");
    };
    racing.docChangeEmitter.fire("deleted");
    await flushMicrotasks();
    assert.deepEqual(rejections, []);

    // 2. resolveCustomEditor fails while reading webview HTML -> zero leaked session/listeners.
    const htmlFailure = deferred<Uint8Array>();
    env.readFileHandler = async (uri) =>
      uri.path.endsWith("index.html") ? htmlFailure.promise : new Uint8Array(16);
    const failedUri = new TestUri("/workspace/failed-init.xlsx");
    const failedPanel = createMockPanel(failedUri);
    const failedPromise = provider.resolveCustomEditor(
      failedPanel.document,
      failedPanel.panel,
      { isCancellationRequested: false } as vscode.CancellationToken
    );
    htmlFailure.reject(new Error("index.html unreadable"));
    await assert.rejects(failedPromise, /index\.html unreadable/);
    assert.equal(failedPanel.docChangeEmitter.listenerCount, 0);
    await assert.rejects(
      provider.api.reload(failedUri as unknown as vscode.Uri),
      /not open/
    );

    // 3. Cancellation requested while awaiting webviewHtml -> zero leaked session/listeners.
    const cancelledHtml = deferred<Uint8Array>();
    env.readFileHandler = async (uri) =>
      uri.path.endsWith("index.html") ? cancelledHtml.promise : new Uint8Array(16);
    const cancelledUri = new TestUri("/workspace/cancelled-init.xlsx");
    const cancelledPanel = createMockPanel(cancelledUri);
    const token = { isCancellationRequested: false };
    const cancelledPromise = provider.resolveCustomEditor(
      cancelledPanel.document,
      cancelledPanel.panel,
      token as vscode.CancellationToken
    );
    token.isCancellationRequested = true;
    cancelledHtml.resolve(VALID_HTML);
    await cancelledPromise;
    assert.equal(cancelledPanel.docChangeEmitter.listenerCount, 0);
    await assert.rejects(
      provider.api.reload(cancelledUri as unknown as vscode.Uri),
      /not open/
    );

    // 4. Panel disposed while awaiting webviewHtml -> zero leaked session/listeners.
    const disposedHtml = deferred<Uint8Array>();
    env.readFileHandler = async (uri) =>
      uri.path.endsWith("index.html") ? disposedHtml.promise : new Uint8Array(16);
    const disposedUri = new TestUri("/workspace/disposed-init.xlsx");
    const disposedPanel = createMockPanel(disposedUri);
    const disposedPromise = provider.resolveCustomEditor(
      disposedPanel.document,
      disposedPanel.panel,
      { isCancellationRequested: false } as vscode.CancellationToken
    );
    disposedPanel.fireDispose();
    disposedHtml.resolve(VALID_HTML);
    await disposedPromise;
    assert.equal(disposedPanel.docChangeEmitter.listenerCount, 0);
    await assert.rejects(
      provider.api.reload(disposedUri as unknown as vscode.Uri),
      /not open/
    );

    await flushMicrotasks();
    assert.deepEqual(rejections, []);
  } finally {
    process.off("unhandledRejection", onRejection);
    dispose();
  }
});

test("showSaveDialog falls back for non-writable schemes and query/fragment URIs", async () => {
  const nonWritableCases = [
    new TestUri("/repo/report.xlsx", "git"),
    new TestUri("/github/org/repo/report.xlsx", "vscode-vfs"),
    new TestUri("/archive.zip/report.xlsx", "zip"),
    new TestUri("Untitled-1.xlsx", "untitled"),
    new TestUri("/custom/report.xlsx", "readonly"),
    new TestUri("/workspace/report.xlsx", "file", "", "ref=HEAD", ""),
    new TestUri("/workspace/report.xlsx", "file", "", "", "Sheet1")
  ];

  for (const uri of nonWritableCases) {
    resetEnv();
    env.workspaceFolders = [{ uri: new TestUri("/fallback-ws", "file") }];
    const { provider, dispose } = createProvider();
    try {
      const handle = await openAndReady(provider, uri);
      await handle.receive({
        type: "export",
        requestId: null,
        kind: "svg",
        fileName: "report.svg",
        bytes: SVG
      });
      assert.equal(env.dialogs.length, 1);
      const defaultUri = env.dialogs[0]?.defaultUri as TestUri | undefined;
      assert.ok(defaultUri, `expected workspace fallback defaultUri for ${uri.toString()}`);
      assert.equal(defaultUri.scheme, "file");
      assert.equal(defaultUri.path, "/fallback-ws/report.svg");
      assert.equal(defaultUri.query, "");
      assert.equal(defaultUri.fragment, "");
    } finally {
      dispose();
    }
  }

  // Without any writable workspace folder, defaultUri falls back to undefined.
  resetEnv();
  env.workspaceFolders = [{ uri: new TestUri("/virtual-only", "vscode-vfs") }];
  const { provider, dispose } = createProvider();
  try {
    const handle = await openAndReady(provider, new TestUri("/repo/report.xlsx", "git"));
    await handle.receive({
      type: "export",
      requestId: null,
      kind: "svg",
      fileName: "report.svg",
      bytes: SVG
    });
    assert.equal(env.dialogs.length, 1);
    assert.equal(env.dialogs[0]?.defaultUri, undefined);
  } finally {
    dispose();
  }

  // Writable Windows drive root preserves the root slash in defaultUri.
  resetEnv();
  const winRootBook = new TestUri(["", "c:", "report.xlsx"].join("/"), "file");
  const winProvider = createProvider();
  try {
    const handle = await openAndReady(winProvider.provider, winRootBook);
    await handle.receive({
      type: "export",
      requestId: null,
      kind: "svg",
      fileName: "report.svg",
      bytes: SVG
    });
    assert.equal(env.dialogs.length, 1);
    const defaultUri = env.dialogs[0]?.defaultUri as TestUri | undefined;
    assert.equal(defaultUri?.path, ["", "c:", "report.svg"].join("/"));
  } finally {
    winProvider.dispose();
  }
});

test("blocked readFile on panel A does not block panel B, and concurrent quota checks remain atomic", async () => {
  resetEnv();
  const slowRead = deferred<Uint8Array>();
  env.statHandler = async () => ({ type: 1, size: 1024 });
  env.readFileHandler = async (uri) => {
    if (uri.path.endsWith("index.html")) {
      return VALID_HTML;
    }
    if (uri.path === "/workspace/slow-a.xlsx") {
      return slowRead.promise;
    }
    return new Uint8Array(1024);
  };

  const { provider, dispose } = createProvider();
  try {
    const panelA = createMockPanel(new TestUri("/workspace/slow-a.xlsx"));
    const panelB = createMockPanel(new TestUri("/workspace/fast-b.xlsx"));
    const token = { isCancellationRequested: false } as vscode.CancellationToken;
    await provider.resolveCustomEditor(panelA.document, panelA.panel, token);
    await provider.resolveCustomEditor(panelB.document, panelB.panel, token);

    const loadA = panelA.receive({ type: "ready" });
    await flushMicrotasks();
    // Panel A is blocked in readFile; Panel B must load completely before A resolves.
    await panelB.receive({ type: "ready" });
    assert.equal(panelB.messages.filter((m) => m.type === "load").length, 1);
    assert.equal(panelA.messages.filter((m) => m.type === "load").length, 0);

    slowRead.resolve(new Uint8Array(1024));
    await loadA;
    assert.equal(panelA.messages.filter((m) => m.type === "load").length, 1);
  } finally {
    dispose();
  }

  // Concurrent race for the 4th preview slot must still enforce MAX_OPEN_PREVIEWS atomically.
  resetEnv();
  const gate4 = deferred<Uint8Array>();
  const gate5 = deferred<Uint8Array>();
  env.readFileHandler = async (uri) => {
    if (uri.path.endsWith("index.html")) return VALID_HTML;
    if (uri.path === "/workspace/race-4.xlsx") return gate4.promise;
    if (uri.path === "/workspace/race-5.xlsx") return gate5.promise;
    return new Uint8Array(1024);
  };
  const raced = createProvider();
  try {
    for (let i = 1; i <= 3; i += 1) {
      await openAndReady(raced.provider, new TestUri(`/workspace/base-${i}.xlsx`));
    }
    const p4 = createMockPanel(new TestUri("/workspace/race-4.xlsx"));
    const p5 = createMockPanel(new TestUri("/workspace/race-5.xlsx"));
    const token = { isCancellationRequested: false } as vscode.CancellationToken;
    await raced.provider.resolveCustomEditor(p4.document, p4.panel, token);
    await raced.provider.resolveCustomEditor(p5.document, p5.panel, token);

    const l4 = p4.receive({ type: "ready" });
    const l5 = p5.receive({ type: "ready" });
    await flushMicrotasks();

    gate4.resolve(new Uint8Array(1024));
    gate5.resolve(new Uint8Array(1024));
    await Promise.all([l4, l5]);

    const loads4 = p4.messages.filter((m) => m.type === "load").length;
    const loads5 = p5.messages.filter((m) => m.type === "load").length;
    assert.equal(loads4 + loads5, 1, "only one racing panel may claim the final preview slot");
    const loser = loads4 === 0 ? p4 : p5;
    assert.ok(loser.messages.some((m) => m.type === "host-error" && m.code === "session_limit"));
  } finally {
    raced.dispose();
  }
});

test("view state changes clear activeSession on blur, reset ready on hide, and resume cleanly on re-ready", async () => {
  resetEnv();
  const slowReload = deferred<Uint8Array>();
  let blockNextRead = false;
  env.readFileHandler = async (uri) => {
    if (uri.path.endsWith("index.html")) return VALID_HTML;
    if (blockNextRead) {
      blockNextRead = false;
      return slowReload.promise;
    }
    return new Uint8Array(1024);
  };

  const { provider, dispose } = createProvider();
  try {
    const uri = new TestUri("/workspace/view-state.xlsx");
    const handle = await openAndReady(provider, uri);
    assert.equal(handle.messages.filter((m) => m.type === "load").length, 1);

    // Losing focus clears activeSession so reloadActive does not touch the blurred panel.
    handle.fireViewState({ active: false, visible: true });
    await provider.reloadActive();
    assert.deepEqual(env.infoMessages, ["No active rxls spreadsheet preview."]);
    assert.equal(handle.messages.filter((m) => m.type === "load").length, 1);

    // Hiding the panel resets session.ready = false (matching retainContextWhenHidden: false)
    // and rejects any in-flight export immediately instead of hanging until timeout.
    const pendingExport = provider.api.requestExport(uri as unknown as vscode.Uri, "svg");
    const observedExport = pendingExport.then(
      () => undefined,
      (error: Error) => error
    );
    handle.fireViewState({ active: false, visible: false });
    const exportError = await observedExport;
    assert.ok(exportError instanceof Error);
    assert.match(exportError.message, /hidden/);
    await assert.rejects(
      provider.api.requestExport(uri as unknown as vscode.Uri, "svg"),
      /not ready/
    );
    const countBeforeHiddenChange = handle.messages.length;
    handle.docChangeEmitter.fire("changed");
    await flushMicrotasks();
    assert.equal(handle.messages.length, countBeforeHiddenChange, "hidden panel must not receive load messages");

    // Becoming visible again and emitting ready reloads seamlessly.
    handle.fireViewState({ active: true, visible: true });
    await handle.receive({ type: "ready" });
    assert.equal(handle.messages.filter((m) => m.type === "load").length, 2);

    // Reload via command works again while active.
    await provider.reloadActive();
    assert.equal(handle.messages.filter((m) => m.type === "load").length, 3);

    // If a panel hides while readFile is in flight, the resolved read must not post to it.
    blockNextRead = true;
    const inflight = provider.reloadActive();
    await flushMicrotasks();
    handle.fireViewState({ active: false, visible: false });
    slowReload.resolve(new Uint8Array(1024));
    await inflight;
    assert.equal(handle.messages.filter((m) => m.type === "load").length, 3);

    // Deleting the document while hidden releases quota without posting to the destroyed webview.
    const countBeforeHiddenDelete = handle.messages.length;
    handle.docChangeEmitter.fire("deleted");
    await flushMicrotasks();
    assert.equal(handle.messages.length, countBeforeHiddenDelete);
  } finally {
    dispose();
  }
});

test("B1: hiding or disposing a panel while requestExport postMessage is pending emits zero unhandled rejections", async () => {
  for (const mode of ["hide", "dispose"] as const) {
    resetEnv();
    const rejections: unknown[] = [];
    const onRejection = (reason: unknown) => {
      rejections.push(reason);
    };
    process.on("unhandledRejection", onRejection);

    const { provider, dispose } = createProvider();
    try {
      const uri = new TestUri(`/workspace/export-race-${mode}.xlsx`);
      const handle = await openAndReady(provider, uri);
      const pendingPost = deferred<boolean>();
      handle.postMessageImpl = () => pendingPost.promise;

      const exportPromise = provider.api.requestExport(uri as unknown as vscode.Uri, "svg");
      // Wait a turn so requestExport is suspended inside await postMessage(...),
      // then trigger hide/dispose before attaching the caller's rejection handler.
      await flushMicrotasks();
      if (mode === "hide") {
        handle.fireViewState({ active: false, visible: false });
      } else {
        handle.fireDispose();
      }
      await flushMicrotasks();
      pendingPost.resolve(false);

      await assert.rejects(exportPromise, mode === "hide" ? /hidden/ : /closed/);
      await flushMicrotasks();
      assert.deepEqual(rejections, [], `expected zero unhandledRejection events on ${mode}`);
    } finally {
      process.off("unhandledRejection", onRejection);
      dispose();
    }
  }
});

test("B2: post-loaded non-fatal preview-error keeps retainedBytes while worker_crashed and failed reloads adjust quota accurately", async () => {
  resetEnv();
  const size = MAX_WORKBOOK_BYTES;
  const payload = new Uint8Array(size);
  env.statHandler = async () => ({ type: 1, size });
  env.readFileHandler = async (uri) => (uri.path.endsWith("index.html") ? VALID_HTML : payload);

  const loadedPreview = {
    fileName: "live.xlsx",
    format: "xlsx",
    sheetCount: 1,
    sheetIndex: 0,
    mode: "sheet",
    pageIndex: 0,
    rendered: true,
    host: "vscode"
  };

  const { provider, dispose } = createProvider();
  try {
    const handles: MockPanelHandle[] = [];
    for (let i = 0; i < MAX_OPEN_PREVIEWS; i += 1) {
      const handle = await openAndReady(provider, new TestUri(`/workspace/live-b2-${i}.xlsx`));
      handles.push(handle);
      await handle.receive({ type: "loaded", generation: 1, preview: loadedPreview });
      // Non-fatal post-loaded error (e.g. tiled export unavailable) must NOT zero retainedBytes.
      await handle.receive({
        type: "preview-error",
        generation: 1,
        code: "tiled_export_unavailable",
        message: "Tiled export is unavailable."
      });
    }

    // All 4 live tabs still hold their slots/bytes, so a 5th workbook must be rejected.
    const blocked = await openAndReady(provider, new TestUri("/workspace/live-b2-blocked.xlsx"));
    assert.ok(blocked.messages.some((m) => m.type === "host-error" && m.code === "session_limit"));

    // Reloading a corrupt 32 MiB file over an already-loaded live workbook restores the prior loaded bytes.
    await handles[0]!.receive({ type: "reload" });
    await handles[0]!.receive({
      type: "preview-error",
      generation: 2,
      code: "invalid_workbook",
      message: "Reload failed while prior worker stayed live."
    });
    const stillBlocked = await openAndReady(
      provider,
      new TestUri("/workspace/live-b2-still-blocked.xlsx")
    );
    assert.ok(
      stillBlocked.messages.some((m) => m.type === "host-error" && m.code === "session_limit")
    );

    // worker_crashed terminates the live worker and MUST release retainedBytes and slot.
    await handles[0]!.receive({
      type: "preview-error",
      generation: 1,
      code: "worker_crashed",
      message: "The isolated renderer stopped unexpectedly."
    });
    const allowed = await openAndReady(provider, new TestUri("/workspace/live-b2-allowed.xlsx"));
    assert.ok(allowed.messages.some((m) => m.type === "load"));
  } finally {
    dispose();
  }
});

test("B3: retainedGeneration tracks quota ownership across superseded stat failures and mid-postMessage hide", async () => {
  const size = MAX_WORKBOOK_BYTES;
  const payload = new Uint8Array(size);

  // PoC 1: Gen 1 postMessage fails after Gen 2 fails in stat -> Gen 1's quota is restored to 0.
  {
    resetEnv();
    let failNextStat = false;
    env.statHandler = async () => {
      if (failNextStat) {
        failNextStat = false;
        throw new Error("transient stat failure");
      }
      return { type: 1, size };
    };
    env.readFileHandler = async (uri) => (uri.path.endsWith("index.html") ? VALID_HTML : payload);

    const { provider, dispose } = createProvider();
    try {
      const first = createMockPanel(new TestUri("/workspace/b3-poc1-0.xlsx"));
      const gen1Post = deferred<boolean>();
      first.postMessageImpl = (msg) => {
        if (msg.type === "load" && msg.generation === 1) {
          return gen1Post.promise;
        }
        first.messages.push(msg);
        return Promise.resolve(true);
      };
      await provider.resolveCustomEditor(
        first.document,
        first.panel,
        { isCancellationRequested: false } as vscode.CancellationToken
      );

      const load1 = first.receive({ type: "ready" });
      await flushMicrotasks();

      // Gen 2 starts and fails in stat before reserving quota.
      failNextStat = true;
      await first.receive({ type: "reload" });

      // Gen 1's postMessage now fails (returns false) -> must still roll back Gen 1's 32 MiB.
      gen1Post.resolve(false);
      await load1;

      // Prove 0 bytes / 0 slots leaked by opening 4 full 32 MiB workbooks.
      for (let i = 1; i <= MAX_OPEN_PREVIEWS; i += 1) {
        const other = await openAndReady(provider, new TestUri(`/workspace/b3-poc1-${i}.xlsx`));
        assert.ok(other.messages.some((m) => m.type === "load"));
      }
    } finally {
      dispose();
    }
  }

  // PoC 2: Gen 1 corrupt file preview-error arrives after Gen 2 fails in stat -> quota released to 0.
  {
    resetEnv();
    let failNextStat = false;
    env.statHandler = async () => {
      if (failNextStat) {
        failNextStat = false;
        throw new Error("transient stat failure");
      }
      return { type: 1, size };
    };
    env.readFileHandler = async (uri) => (uri.path.endsWith("index.html") ? VALID_HTML : payload);

    const { provider, dispose } = createProvider();
    try {
      const first = await openAndReady(provider, new TestUri("/workspace/b3-poc2-0.xlsx"));
      assert.ok(first.messages.some((m) => m.type === "load" && m.generation === 1));

      failNextStat = true;
      await first.receive({ type: "reload" });

      // Late Gen 1 preview-error matches retainedGeneration === 1 and must release quota.
      await first.receive({
        type: "preview-error",
        generation: 1,
        code: "invalid_workbook",
        message: "Corrupt workbook."
      });

      for (let i = 1; i <= MAX_OPEN_PREVIEWS; i += 1) {
        const other = await openAndReady(provider, new TestUri(`/workspace/b3-poc2-${i}.xlsx`));
        assert.ok(other.messages.some((m) => m.type === "load"));
      }
    } finally {
      dispose();
    }
  }

  // PoC 3: Panel hides (!visible) while postMessage is awaiting and resolves true -> quota restored to 0.
  {
    resetEnv();
    env.statHandler = async () => ({ type: 1, size });
    env.readFileHandler = async (uri) => (uri.path.endsWith("index.html") ? VALID_HTML : payload);

    const { provider, dispose } = createProvider();
    try {
      const first = createMockPanel(new TestUri("/workspace/b3-poc3-0.xlsx"));
      const gen1Post = deferred<boolean>();
      first.postMessageImpl = (msg) => {
        if (msg.type === "load") {
          return gen1Post.promise;
        }
        first.messages.push(msg);
        return Promise.resolve(true);
      };
      await provider.resolveCustomEditor(
        first.document,
        first.panel,
        { isCancellationRequested: false } as vscode.CancellationToken
      );

      const load1 = first.receive({ type: "ready" });
      await flushMicrotasks();
      first.fireViewState({ active: false, visible: false });
      gen1Post.resolve(true);
      await load1;

      for (let i = 1; i <= MAX_OPEN_PREVIEWS; i += 1) {
        const other = await openAndReady(provider, new TestUri(`/workspace/b3-poc3-${i}.xlsx`));
        assert.ok(other.messages.some((m) => m.type === "load"));
      }
    } finally {
      dispose();
    }
  }
});

test("NB3 & NB4: isWritableFileSystem receives lowercase scheme and provider disposal aborts in-flight resolveCustomEditor", async () => {
  // NB3: uppercase scheme is normalized to lowercase before checking isWritableFileSystem.
  resetEnv();
  const checkedSchemes: string[] = [];
  env.isWritableFileSystem = (scheme: string) => {
    checkedSchemes.push(scheme);
    return scheme === "rxls-custom";
  };
  const schemeHost = createProvider();
  try {
    const handle = await openAndReady(
      schemeHost.provider,
      new TestUri("/workspace/report.xlsx", "RXLS-CUSTOM")
    );
    await handle.receive({
      type: "export",
      requestId: null,
      kind: "svg",
      fileName: "report.svg",
      bytes: SVG
    });
    assert.deepEqual(checkedSchemes, ["rxls-custom"]);
    const defaultUri = env.dialogs[0]?.defaultUri as TestUri | undefined;
    assert.equal(defaultUri?.path, "/workspace/report.svg");
  } finally {
    schemeHost.dispose();
  }

  // NB4: disposing provider while resolveCustomEditor awaits webviewHtml leaks no session/listeners.
  resetEnv();
  const pendingHtml = deferred<Uint8Array>();
  env.readFileHandler = async (uri) =>
    uri.path.endsWith("index.html") ? pendingHtml.promise : new Uint8Array(16);
  const { provider, dispose } = createProvider();
  const uri = new TestUri("/workspace/provider-disposed.xlsx");
  const panel = createMockPanel(uri);
  const resolving = provider.resolveCustomEditor(
    panel.document,
    panel.panel,
    { isCancellationRequested: false } as vscode.CancellationToken
  );
  dispose();
  pendingHtml.resolve(VALID_HTML);
  await resolving;
  assert.equal(panel.docChangeEmitter.listenerCount, 0);
  await assert.rejects(provider.api.reload(uri as unknown as vscode.Uri), /not open/);

  // Calling resolveCustomEditor after provider disposal also no-ops cleanly.
  const afterUri = new TestUri("/workspace/after-dispose.xlsx");
  const afterPanel = createMockPanel(afterUri);
  await provider.resolveCustomEditor(
    afterPanel.document,
    afterPanel.panel,
    { isCancellationRequested: false } as vscode.CancellationToken
  );
  assert.equal(afterPanel.docChangeEmitter.listenerCount, 0);
});

test("B4: worker_crashed with latest host generation after a failed reload releases retainedBytes and slot", async () => {
  const size = MAX_WORKBOOK_BYTES;
  const payload = new Uint8Array(size);
  const loadedPreview = {
    fileName: "live.xlsx",
    format: "xlsx",
    sheetCount: 1,
    sheetIndex: 0,
    mode: "sheet",
    pageIndex: 0,
    rendered: true,
    host: "vscode"
  };

  for (const reloadFailure of ["corrupt-reload", "host-error-reload"] as const) {
    resetEnv();
    let failNextStat = false;
    env.statHandler = async () => {
      if (failNextStat) {
        failNextStat = false;
        throw new Error("transient stat failure");
      }
      return { type: 1, size };
    };
    env.readFileHandler = async (uri) => (uri.path.endsWith("index.html") ? VALID_HTML : payload);

    const { provider, dispose } = createProvider();
    try {
      const handles: MockPanelHandle[] = [];
      for (let i = 0; i < MAX_OPEN_PREVIEWS; i += 1) {
        const handle = await openAndReady(
          provider,
          new TestUri(`/workspace/b4-${reloadFailure}-${i}.xlsx`)
        );
        handles.push(handle);
        await handle.receive({ type: "loaded", generation: 1, preview: loadedPreview });
      }

      if (reloadFailure === "corrupt-reload") {
        // Gen 2 loads and fails in viewer, restoring retainedGeneration = 1 while hostGeneration is 2.
        await handles[0]!.receive({ type: "reload" });
        await handles[0]!.receive({
          type: "preview-error",
          generation: 2,
          code: "invalid_workbook",
          message: "Reload failed while prior worker stayed live."
        });
      } else {
        // Gen 2 fails in stat (host-error generation 2), advancing viewer hostGeneration to 2.
        failNextStat = true;
        await handles[0]!.receive({ type: "reload" });
      }

      // Live Gen 1 worker later crashes and reports state.hostGeneration === 2.
      await handles[0]!.receive({
        type: "preview-error",
        generation: 2,
        code: "worker_crashed",
        message: "The isolated renderer stopped unexpectedly."
      });

      // Slot and 32 MiB must be freed so a 5th 32 MiB workbook loads cleanly.
      const replacement = await openAndReady(
        provider,
        new TestUri(`/workspace/b4-${reloadFailure}-replacement.xlsx`)
      );
      assert.ok(
        replacement.messages.some((m) => m.type === "load"),
        `expected replacement to load after worker_crashed (${reloadFailure})`
      );
    } finally {
      dispose();
    }
  }
});

test("NB1: zero-byte reload over a live workbook restores loadedBytes when parse fails", async () => {
  resetEnv();
  const size = MAX_WORKBOOK_BYTES;
  const payload = new Uint8Array(size);
  let zeroNext = false;
  env.statHandler = async (uri) =>
    zeroNext && uri.path === "/workspace/nb1-0.xlsx" ? { type: 1, size: 0 } : { type: 1, size };
  env.readFileHandler = async (uri) => {
    if (uri.path.endsWith("index.html")) return VALID_HTML;
    if (zeroNext && uri.path === "/workspace/nb1-0.xlsx") {
      zeroNext = false;
      return new Uint8Array(0);
    }
    return payload;
  };
  const loadedPreview = {
    fileName: "nb1-0.xlsx",
    format: "xlsx",
    sheetCount: 1,
    sheetIndex: 0,
    mode: "sheet",
    pageIndex: 0,
    rendered: true,
    host: "vscode"
  };

  const { provider, dispose } = createProvider();
  try {
    const first = await openAndReady(provider, new TestUri("/workspace/nb1-0.xlsx"));
    await first.receive({ type: "loaded", generation: 1, preview: loadedPreview });
    for (let i = 1; i < MAX_OPEN_PREVIEWS; i += 1) {
      const handle = await openAndReady(provider, new TestUri(`/workspace/nb1-${i}.xlsx`));
      await handle.receive({ type: "loaded", generation: 1, preview: loadedPreview });
    }

    // Truncate nb1-0.xlsx to 0 bytes and reload -> viewer fails to parse and keeps Gen 1 worker live.
    zeroNext = true;
    await first.receive({ type: "reload" });
    await first.receive({
      type: "preview-error",
      generation: 2,
      code: "invalid_workbook",
      message: "Empty file could not be parsed."
    });

    // All 4 live 32 MiB workbooks remain accounted for, so a 5th workbook must still be rejected.
    const blocked = await openAndReady(provider, new TestUri("/workspace/nb1-blocked.xlsx"));
    assert.ok(blocked.messages.some((m) => m.type === "host-error" && m.code === "session_limit"));
  } finally {
    dispose();
  }
});
