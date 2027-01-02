import assert from "node:assert/strict";
import test from "node:test";
import type * as vscode from "vscode";

import type { DocumentChangeKind, RxlsPreviewDocument } from "../../document";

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
}

class MockEmitter<T> {
  private readonly listeners = new Set<(value: T) => void>();
  public readonly event = (listener: (value: T) => void) => {
    this.listeners.add(listener);
    return { dispose: () => this.listeners.delete(listener) };
  };
  public fire(value: T): void {
    for (const listener of [...this.listeners]) {
      listener(value);
    }
  }
  public dispose(): void {
    this.listeners.clear();
  }
}

class MockRelativePattern {
  public constructor(
    public readonly baseUri: TestUri,
    public readonly pattern: string
  ) {}
}

interface WatcherRecord {
  pattern: MockRelativePattern;
  disposed: boolean;
  onChange: MockEmitter<TestUri>;
  onCreate: MockEmitter<TestUri>;
  onDelete: MockEmitter<TestUri>;
}

const watchers: WatcherRecord[] = [];

const mockVscode = {
  Uri: TestUri,
  EventEmitter: MockEmitter,
  RelativePattern: MockRelativePattern,
  workspace: {
    createFileSystemWatcher(pattern: MockRelativePattern) {
      const record: WatcherRecord = {
        pattern,
        disposed: false,
        onChange: new MockEmitter<TestUri>(),
        onCreate: new MockEmitter<TestUri>(),
        onDelete: new MockEmitter<TestUri>()
      };
      watchers.push(record);
      return {
        dispose() {
          record.disposed = true;
          record.onChange.dispose();
          record.onCreate.dispose();
          record.onDelete.dispose();
        },
        onDidChange: record.onChange.event,
        onDidCreate: record.onCreate.event,
        onDidDelete: record.onDelete.event
      };
    }
  }
};

const loader = require("node:module") as {
  _load(request: string, parent: unknown, isMain: boolean): unknown;
};
const originalLoad = loader._load;
let DocumentClass: typeof RxlsPreviewDocument;
try {
  loader._load = function (request, parent, isMain) {
    return request === "vscode" ? mockVscode : originalLoad.call(this, request, parent, isMain);
  };
  const resolved = require.resolve("../../document");
  delete require.cache[resolved];
  DocumentClass = (require("../../document") as typeof import("../../document")).RxlsPreviewDocument;
} finally {
  loader._load = originalLoad;
}

function wait(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

test("watches parent directory with non-recursive wildcard and matches metacharacter filenames", async () => {
  const names = ["[2026] Final.xlsx", "Plan {v2}.xlsx", "Budget [Q1] (Draft).xlsx", "a?b*c.xlsx"];
  for (const name of names) {
    watchers.length = 0;
    const target = new TestUri(`/workspace/${name}`, "file");
    const doc = new DocumentClass(target as unknown as vscode.Uri);
    const events: DocumentChangeKind[] = [];
    const sub = doc.onDidChange((kind) => events.push(kind));
    try {
      assert.equal(watchers.length, 1);
      const watcher = watchers[0]!;
      assert.equal(watcher.pattern.baseUri.path, "/workspace");
      assert.equal(watcher.pattern.pattern, "*");

      // Unrelated sibling files must be ignored.
      watcher.onChange.fire(new TestUri("/workspace/other.xlsx", "file"));
      watcher.onDelete.fire(new TestUri("/workspace/2026 Final.xlsx", "file"));
      await wait(160);
      assert.deepEqual(events, []);

      // Exact file change fires after debounce.
      watcher.onChange.fire(new TestUri(`/workspace/${name}`, "file"));
      await wait(160);
      assert.deepEqual(events, ["changed"]);

      // Exact file delete fires after debounce.
      watcher.onDelete.fire(new TestUri(`/workspace/${name}`, "file"));
      await wait(160);
      assert.deepEqual(events, ["changed", "deleted"]);
    } finally {
      sub.dispose();
      doc.dispose();
    }
  }
});

test("normalizes Windows drive root parent and strips query and fragment", async () => {
  watchers.length = 0;
  const rootFilePath = ["", "c:", "report.xlsx"].join("/");
  const expectedParentPath = ["", "c:", ""].join("/");
  const target = new TestUri(rootFilePath, "file", "", "rev=1", "sheet1");
  const doc = new DocumentClass(target as unknown as vscode.Uri);
  try {
    assert.equal(watchers.length, 1);
    const watcher = watchers[0]!;
    assert.equal(watcher.pattern.baseUri.path, expectedParentPath);
    assert.equal(watcher.pattern.baseUri.query, "");
    assert.equal(watcher.pattern.baseUri.fragment, "");
    assert.equal(watcher.pattern.pattern, "*");
  } finally {
    doc.dispose();
  }
});

test("matches Windows drive file URIs case-insensitively while keeping non-file schemes exact", async () => {
  watchers.length = 0;
  const winLower = new TestUri(["", "c:", "Work", "[2026] Final.xlsx"].join("/"), "file");
  const winUpper = new TestUri(["", "C:", "work", "[2026] final.xlsx"].join("/"), "file");
  const doc = new DocumentClass(winLower as unknown as vscode.Uri);
  const events: DocumentChangeKind[] = [];
  const sub = doc.onDidChange((kind) => events.push(kind));
  try {
    watchers[0]!.onCreate.fire(winUpper);
    await wait(160);
    assert.deepEqual(events, ["created"]);
  } finally {
    sub.dispose();
    doc.dispose();
  }

  watchers.length = 0;
  const virtualTarget = new TestUri("/workspace/Report.xlsx", "rxls-memory");
  const virtualDoc = new DocumentClass(virtualTarget as unknown as vscode.Uri);
  const virtualEvents: DocumentChangeKind[] = [];
  const virtualSub = virtualDoc.onDidChange((kind) => virtualEvents.push(kind));
  try {
    watchers[0]!.onChange.fire(new TestUri("/workspace/report.xlsx", "rxls-memory"));
    await wait(160);
    assert.deepEqual(virtualEvents, []);
    watchers[0]!.onChange.fire(new TestUri("/workspace/Report.xlsx", "rxls-memory"));
    await wait(160);
    assert.deepEqual(virtualEvents, ["changed"]);
  } finally {
    virtualSub.dispose();
    virtualDoc.dispose();
  }
});

test("matches Windows UNC authorities case-insensitively and preserves POSIX backslash filenames", async () => {
  watchers.length = 0;
  const uncTarget = new TestUri("/share/Reports/Q1.xlsx", "file", "FILESERVER");
  const uncEvent = new TestUri("/share/reports/q1.xlsx", "file", "fileserver");
  const uncDoc = new DocumentClass(uncTarget as unknown as vscode.Uri);
  const uncEvents: DocumentChangeKind[] = [];
  const uncSub = uncDoc.onDidChange((kind) => uncEvents.push(kind));
  try {
    watchers[0]!.onChange.fire(uncEvent);
    await wait(160);
    assert.deepEqual(uncEvents, ["changed"]);
  } finally {
    uncSub.dispose();
    uncDoc.dispose();
  }

  watchers.length = 0;
  const posixTarget = new TestUri("/workspace/budget\\2026.xlsx", "file");
  const posixDoc = new DocumentClass(posixTarget as unknown as vscode.Uri);
  const posixEvents: DocumentChangeKind[] = [];
  const posixSub = posixDoc.onDidChange((kind) => posixEvents.push(kind));
  try {
    assert.equal(watchers.length, 1);
    assert.equal(watchers[0]!.pattern.baseUri.path, "/workspace");
    assert.equal(watchers[0]!.pattern.pattern, "*");
    watchers[0]!.onChange.fire(new TestUri("/workspace/budget\\2026.xlsx", "file"));
    await wait(160);
    assert.deepEqual(posixEvents, ["changed"]);
  } finally {
    posixSub.dispose();
    posixDoc.dispose();
  }
});

test("dispose cancels pending debounced notifications and disposes the watcher", async () => {
  watchers.length = 0;
  const target = new TestUri("/workspace/report.xlsx", "file");
  const doc = new DocumentClass(target as unknown as vscode.Uri);
  const events: DocumentChangeKind[] = [];
  const sub = doc.onDidChange((kind) => events.push(kind));
  try {
    const watcher = watchers[0]!;
    watcher.onChange.fire(target);
    doc.dispose();
    assert.equal(watcher.disposed, true);
    await wait(160);
    assert.deepEqual(events, []);
  } finally {
    sub.dispose();
  }
});
