import * as path from "node:path";
import * as vscode from "vscode";

import { parentUriPath } from "./protocol";

export type DocumentChangeKind = "changed" | "created" | "deleted";

export class RxlsPreviewDocument implements vscode.CustomDocument {
  private readonly changeEmitter = new vscode.EventEmitter<DocumentChangeKind>();
  private readonly disposables: vscode.Disposable[] = [];
  private debounce: NodeJS.Timeout | undefined;
  private disposed = false;

  public readonly onDidChange = this.changeEmitter.event;

  public constructor(public readonly uri: vscode.Uri) {
    this.watch();
  }

  public dispose(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    if (this.debounce) {
      clearTimeout(this.debounce);
      this.debounce = undefined;
    }
    for (const disposable of this.disposables) {
      disposable.dispose();
    }
    this.changeEmitter.dispose();
  }

  private watch(): void {
    const fileName = path.posix.basename(this.uri.path.replaceAll("\\", "/"));
    if (!fileName) {
      return;
    }
    const parent = this.uri.with({
      path: parentUriPath(this.uri.path),
      query: "",
      fragment: ""
    });
    try {
      // Watch the parent directory non-recursively and filter by exact URI so
      // filenames containing glob metacharacters never silently fail to match.
      const watcher = vscode.workspace.createFileSystemWatcher(
        new vscode.RelativePattern(parent, "*"),
        false,
        false,
        false
      );
      this.disposables.push(
        watcher,
        watcher.onDidChange((eventUri) => this.handleWatchEvent(eventUri, "changed")),
        watcher.onDidCreate((eventUri) => this.handleWatchEvent(eventUri, "created")),
        watcher.onDidDelete((eventUri) => this.handleWatchEvent(eventUri, "deleted"))
      );
    } catch {
      // Provider-backed resources may not expose watch support. Manual reload remains available.
    }
  }

  private handleWatchEvent(eventUri: vscode.Uri, kind: DocumentChangeKind): void {
    if (this.disposed || !this.matchesUri(eventUri)) {
      return;
    }
    this.schedule(kind);
  }

  private matchesUri(candidate: vscode.Uri): boolean {
    if (candidate.toString() === this.uri.toString()) {
      return true;
    }
    if (
      candidate.scheme.toLowerCase() !== this.uri.scheme.toLowerCase() ||
      (candidate.authority ?? "") !== (this.uri.authority ?? "") ||
      (candidate.query ?? "") !== (this.uri.query ?? "") ||
      (candidate.fragment ?? "") !== (this.uri.fragment ?? "")
    ) {
      return false;
    }
    const candidatePath = candidate.path.replaceAll("\\", "/");
    const targetPath = this.uri.path.replaceAll("\\", "/");
    if (candidatePath === targetPath) {
      return true;
    }
    const isWindowsFile =
      this.uri.scheme.toLowerCase() === "file" &&
      (process.platform === "win32" || /^\/[A-Za-z]:\//.test(targetPath));
    return isWindowsFile && candidatePath.toLowerCase() === targetPath.toLowerCase();
  }

  private schedule(kind: DocumentChangeKind): void {
    if (this.disposed) {
      return;
    }
    if (this.debounce) {
      clearTimeout(this.debounce);
    }
    this.debounce = setTimeout(() => {
      this.debounce = undefined;
      if (!this.disposed) {
        this.changeEmitter.fire(kind);
      }
    }, 120);
  }
}
