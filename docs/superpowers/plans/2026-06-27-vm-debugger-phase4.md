# VM Debugger — Phase 4 Implementation Plan (VS Code integration)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make F5 in VS Code debug a `.wren` file — by adding a debugger contribution + adapter factory to the existing `wren-language` extension, wired to the `wren-dap` binary — verified by a TypeScript test that drives the real binary over stdio.

**Architecture:** All changes live in `editors/vscode`. `package.json` gains `breakpoints` + `debuggers` contributions and a `wren.dap.path` setting. `extension.ts` registers a `DebugAdapterDescriptorFactory` (spawns `wren-dap`, resolving its path like the existing LSP resolver) and a `DebugConfigurationProvider` (zero-config F5). A pure helper (`dapConfig.ts`) holds the config-synthesis logic so it's unit-testable. Verification: a hand-rolled TS DAP client spawns the real `wren-dap` and runs a full session; `tsc` type-checks; a manifest test asserts the contributions.

**Tech Stack:** TypeScript, Node `node:test`, `child_process`, esbuild (existing), VS Code extension API.

## Global Constraints

- All changes in `editors/vscode` (the existing `wren-language` extension). No new extension, no new Rust crate, no change to `wren-dap` behavior.
- Mirror existing patterns: `activate(context)` pushes registrations to `context.subscriptions`; binary resolution like `getServerPath` (setting → workspace `target/{release,debug}/<bin>[.exe]` → PATH).
- Tests run via `node --test` over TypeScript compiled with a dedicated `tsconfig.test.json` → `out-test/` (never clobbering esbuild's `out/extension.js`). No new runtime dependencies; tests use only Node built-ins.
- The subprocess test resolves `target/debug/wren-dap` relative to the workspace root (or `WREN_DAP_BIN`), and requires `cargo build -p wren-dap` first.
- Strict TypeScript (existing `tsconfig.json` has `"strict": true`).

---

## File Structure

- `editors/vscode/package.json` — add `breakpoints`, `debuggers`, `wren.dap.path`, `test`/`pretest` scripts.
- `editors/vscode/tsconfig.test.json` — **new**: compiles `src` → `out-test` for tests.
- `editors/vscode/.gitignore`, `.vscodeignore` — ignore `out-test`.
- `editors/vscode/src/dapConfig.ts` — **new**: pure `synthesizeDebugConfig` helper.
- `editors/vscode/src/extension.ts` — add `getDapPath`, register factory + config provider.
- `editors/vscode/src/test/manifest.test.ts` — **new**: manifest sanity.
- `editors/vscode/src/test/config.test.ts` — **new**: `synthesizeDebugConfig` unit test.
- `editors/vscode/src/test/session.test.ts` — **new**: subprocess DAP session test.
- `editors/vscode/README.md`, `crates/wren-lsp/README.md`, root `README.md` — docs.

---

## Task 1: Manifest contributions + test infra + manifest sanity test

**Files:**
- Modify: `editors/vscode/package.json`
- Create: `editors/vscode/tsconfig.test.json`, `editors/vscode/src/test/manifest.test.ts`
- Modify: `editors/vscode/.gitignore`, `editors/vscode/.vscodeignore`

**Interfaces:**
- Produces: `package.json` `contributes.debuggers[0].type === "wren"`, `contributes.breakpoints` includes `{language:"wren"}`, `contributes.configuration.properties["wren.dap.path"]`; an `npm test` that compiles `src`→`out-test` and runs `node --test out-test/test/`.

- [ ] **Step 1: Create the test tsconfig**

`editors/vscode/tsconfig.test.json`:

```json
{
  "extends": "./tsconfig.json",
  "compilerOptions": {
    "outDir": "out-test",
    "noEmit": false
  },
  "include": ["src"]
}
```

- [ ] **Step 2: Add the `test` script and ignore `out-test`**

In `editors/vscode/package.json` `scripts`, add:

```json
    "test": "tsc -p tsconfig.test.json && node --test out-test/test/"
```

Append `out-test` to `editors/vscode/.gitignore` and to `editors/vscode/.vscodeignore` (each on its own line, e.g. `out-test/**` for `.vscodeignore`).

- [ ] **Step 3: Write the failing manifest test**

`editors/vscode/src/test/manifest.test.ts`:

```ts
import { test } from 'node:test';
import assert from 'node:assert';
import * as fs from 'node:fs';
import * as path from 'node:path';

// out-test/test/manifest.test.js -> editors/vscode is two levels up.
const pkg = JSON.parse(
  fs.readFileSync(path.resolve(__dirname, '..', '..', 'package.json'), 'utf8')
);

test('contributes a wren debugger', () => {
  const debuggers = pkg.contributes.debuggers ?? [];
  assert.ok(debuggers.length > 0, 'expected a debuggers contribution');
  assert.strictEqual(debuggers[0].type, 'wren');
  assert.ok(debuggers[0].configurationAttributes.launch.properties.program);
});

test('contributes wren breakpoints', () => {
  const bps = pkg.contributes.breakpoints ?? [];
  assert.ok(bps.some((b: { language: string }) => b.language === 'wren'));
});

test('contributes the wren.dap.path setting', () => {
  assert.ok(pkg.contributes.configuration.properties['wren.dap.path']);
});
```

- [ ] **Step 4: Run to verify it fails**

Run: `cd editors/vscode && npm test`
Expected: FAIL — `debuggers`/`breakpoints`/`wren.dap.path` not present.

- [ ] **Step 5: Add the contributions to package.json**

In `editors/vscode/package.json` `contributes`, add `breakpoints` and `debuggers` (alongside the existing `languages`/`grammars`/`commands`/`configuration`):

```json
    "breakpoints": [
      { "language": "wren" }
    ],
    "debuggers": [
      {
        "type": "wren",
        "label": "Wren",
        "languages": ["wren"],
        "configurationAttributes": {
          "launch": {
            "required": ["program"],
            "properties": {
              "program": {
                "type": "string",
                "description": "Path to the .wren file to debug.",
                "default": "${file}"
              },
              "stopOnEntry": {
                "type": "boolean",
                "description": "Break on the first line (currently a no-op).",
                "default": false
              }
            }
          }
        },
        "initialConfigurations": [
          {
            "type": "wren",
            "request": "launch",
            "name": "Wren: Debug Current File",
            "program": "${file}"
          }
        ],
        "configurationSnippets": [
          {
            "label": "Wren: Debug Current File",
            "description": "Debug the active .wren file",
            "body": {
              "type": "wren",
              "request": "launch",
              "name": "Wren: Debug Current File",
              "program": "^\"\\${file}\""
            }
          }
        ]
      }
    ],
```

And add to `contributes.configuration.properties` (next to `wren.lsp.path` etc.):

```json
        "wren.dap.path": {
          "type": "string",
          "default": "",
          "description": "Path to the wren-dap debug adapter binary. If empty, searches the workspace's target directory and then PATH."
        }
```

- [ ] **Step 6: Run the test to verify it passes**

Run: `cd editors/vscode && npm test`
Expected: 3 manifest tests PASS.

- [ ] **Step 7: Commit**

```bash
git add editors/vscode/package.json editors/vscode/tsconfig.test.json \
        editors/vscode/src/test/manifest.test.ts \
        editors/vscode/.gitignore editors/vscode/.vscodeignore
git commit -m "feat(vscode): contribute wren debugger type + breakpoints + test infra"
```

---

## Task 2: Adapter factory + config provider (`extension.ts`)

**Files:**
- Create: `editors/vscode/src/dapConfig.ts`
- Modify: `editors/vscode/src/extension.ts`
- Create: `editors/vscode/src/test/config.test.ts`

**Interfaces:**
- Consumes: the `wren` debugger type + `wren.dap.path` setting (Task 1).
- Produces: `dapConfig.synthesizeDebugConfig(config, activeWrenFile) -> DebugConfiguration`; `extension.ts` `getDapPath(): string`; a registered `DebugAdapterDescriptorFactory` + `DebugConfigurationProvider` for `"wren"`.

- [ ] **Step 1: Write the failing config-helper test**

`editors/vscode/src/test/config.test.ts`:

```ts
import { test } from 'node:test';
import assert from 'node:assert';
import { synthesizeDebugConfig } from '../dapConfig';

test('synthesizes a launch config for F5 on a .wren file with no launch.json', () => {
  // Empty config (no type/request/program) + an active wren file.
  const out = synthesizeDebugConfig({} as never, '/path/to/foo.wren');
  assert.strictEqual(out.type, 'wren');
  assert.strictEqual(out.request, 'launch');
  assert.strictEqual(out.program, '${file}');
});

test('leaves a fully specified launch.json config untouched', () => {
  const input = { type: 'wren', request: 'launch', name: 'X', program: '/a.wren' };
  const out = synthesizeDebugConfig(input as never, '/path/to/foo.wren');
  assert.strictEqual(out.program, '/a.wren');
});

test('does not synthesize when there is no active wren file', () => {
  const out = synthesizeDebugConfig({} as never, undefined);
  // Returns the (empty) config unchanged → no type added.
  assert.strictEqual(out.type, undefined);
});
```

- [ ] **Step 2: Run to verify it fails**

Run: `cd editors/vscode && npm test`
Expected: FAIL — `../dapConfig` / `synthesizeDebugConfig` missing.

- [ ] **Step 3: Create the pure helper**

`editors/vscode/src/dapConfig.ts`:

```ts
import type { DebugConfiguration } from 'vscode';

/**
 * Decide the launch configuration for a debug session.
 *
 * - If `config` already specifies type/request/program (came from launch.json),
 *   return it untouched.
 * - Otherwise, if the active editor holds a `.wren` file, synthesize a default
 *   "launch the current file" config (zero-config F5).
 * - Otherwise return `config` unchanged (VS Code will report no configuration).
 *
 * Pure and free of the vscode runtime (the import is type-only and erased),
 * so it is unit-testable under `node --test`.
 */
export function synthesizeDebugConfig(
  config: DebugConfiguration,
  activeWrenFile: string | undefined
): DebugConfiguration {
  if (config.type && config.request && config.program) {
    return config;
  }
  if (activeWrenFile) {
    return {
      type: 'wren',
      request: 'launch',
      name: 'Wren: Debug Current File',
      program: '${file}',
    };
  }
  return config;
}
```

- [ ] **Step 4: Add `getDapPath` + registrations to `extension.ts`**

In `editors/vscode/src/extension.ts`, add the import near the top:

```ts
import { synthesizeDebugConfig } from './dapConfig';
```

Add `getDapPath` near `getServerPath` (mirrors it for `wren-dap`):

```ts
function getDapPath(): string {
  const config = vscode.workspace.getConfiguration('wren.dap');
  const configPath = config.get<string>('path', '');
  if (configPath) {
    return configPath;
  }
  const workspaceFolders = vscode.workspace.workspaceFolders;
  if (workspaceFolders) {
    const rootPath = workspaceFolders[0].uri.fsPath;
    const candidates = [
      path.join(rootPath, 'target', 'release', 'wren-dap'),
      path.join(rootPath, 'target', 'release', 'wren-dap.exe'),
      path.join(rootPath, 'target', 'debug', 'wren-dap'),
      path.join(rootPath, 'target', 'debug', 'wren-dap.exe'),
    ];
    for (const candidate of candidates) {
      try {
        const fs = require('fs');
        if (fs.existsSync(candidate)) {
          return candidate;
        }
      } catch {
        // continue
      }
    }
  }
  return 'wren-dap';
}
```

In `activate(context)`, after the existing command registrations, add:

```ts
  // Debug adapter: spawn wren-dap and speak DAP over its stdio.
  context.subscriptions.push(
    vscode.debug.registerDebugAdapterDescriptorFactory('wren', {
      createDebugAdapterDescriptor() {
        return new vscode.DebugAdapterExecutable(getDapPath(), []);
      },
    })
  );

  // Zero-config F5: synthesize a launch config for the active .wren file.
  context.subscriptions.push(
    vscode.debug.registerDebugConfigurationProvider('wren', {
      resolveDebugConfiguration(_folder, config) {
        const active = vscode.window.activeTextEditor?.document;
        const wrenFile =
          active?.languageId === 'wren' ? active.uri.fsPath : undefined;
        return synthesizeDebugConfig(config, wrenFile);
      },
    })
  );
```

- [ ] **Step 5: Run the config test + type-check**

Run: `cd editors/vscode && npm test`
Expected: the 3 config tests PASS (plus the manifest tests).
Run: `cd editors/vscode && npm run check`
Expected: `tsc --noEmit` clean (extension.ts type-checks with the new code).

- [ ] **Step 6: Commit**

```bash
git add editors/vscode/src/dapConfig.ts editors/vscode/src/extension.ts \
        editors/vscode/src/test/config.test.ts
git commit -m "feat(vscode): wren-dap adapter factory + zero-config F5 provider"
```

---

## Task 3: Subprocess DAP session test (real binary over stdio)

**Files:**
- Create: `editors/vscode/src/test/session.test.ts`
- Modify: `editors/vscode/package.json` (add `pretest` to build the binary)

**Interfaces:**
- Consumes: the built `target/debug/wren-dap` binary (Phase 3).
- Produces: an end-to-end test that spawns the binary and drives a full DAP session over real stdio.

- [ ] **Step 1: Add the `pretest` build step**

In `editors/vscode/package.json` `scripts`, add:

```json
    "pretest": "cargo build -p wren-dap --manifest-path ../../Cargo.toml"
```

(`npm test` runs `pretest` automatically first, building `target/debug/wren-dap`.)

- [ ] **Step 2: Write the failing session test**

`editors/vscode/src/test/session.test.ts`:

```ts
import { test } from 'node:test';
import assert from 'node:assert';
import { spawn, ChildProcessWithoutNullStreams } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';

function dapBinary(): string {
  if (process.env.WREN_DAP_BIN) {
    return process.env.WREN_DAP_BIN;
  }
  // out-test/test/session.test.js -> repo root is four levels up.
  const root = path.resolve(__dirname, '..', '..', '..', '..');
  const exe = process.platform === 'win32' ? 'wren-dap.exe' : 'wren-dap';
  return path.join(root, 'target', 'debug', exe);
}

/** Minimal DAP client over a child process's stdio (Content-Length framing). */
class Dap {
  private proc: ChildProcessWithoutNullStreams;
  private buf = Buffer.alloc(0);
  private queue: Record<string, unknown>[] = [];
  private waiters: ((m: Record<string, unknown>) => void)[] = [];
  private seq = 1;

  constructor(bin: string) {
    this.proc = spawn(bin, [], { stdio: ['pipe', 'pipe', 'inherit'] });
    this.proc.stdout.on('data', (d: Buffer) => this.onData(d));
  }

  private onData(d: Buffer) {
    this.buf = Buffer.concat([this.buf, d]);
    for (;;) {
      const sep = this.buf.indexOf('\r\n\r\n');
      if (sep < 0) return;
      const header = this.buf.subarray(0, sep).toString('utf8');
      const m = /Content-Length:\s*(\d+)/i.exec(header);
      const start = sep + 4;
      if (!m) {
        this.buf = this.buf.subarray(start);
        continue;
      }
      const len = parseInt(m[1], 10);
      if (this.buf.length < start + len) return;
      const body = this.buf.subarray(start, start + len).toString('utf8');
      this.buf = this.buf.subarray(start + len);
      const msg = JSON.parse(body);
      const w = this.waiters.shift();
      if (w) {
        w(msg);
      } else {
        this.queue.push(msg);
      }
    }
  }

  send(command: string, args?: unknown) {
    const msg = { seq: this.seq++, type: 'request', command, arguments: args };
    const body = Buffer.from(JSON.stringify(msg), 'utf8');
    this.proc.stdin.write(`Content-Length: ${body.length}\r\n\r\n`);
    this.proc.stdin.write(body);
  }

  private next(): Promise<Record<string, unknown>> {
    const m = this.queue.shift();
    if (m) return Promise.resolve(m);
    return new Promise((res) => this.waiters.push(res));
  }

  async waitFor(
    pred: (m: Record<string, unknown>) => boolean
  ): Promise<Record<string, unknown>> {
    for (;;) {
      const m = await this.next();
      if (pred(m)) return m;
    }
  }

  kill() {
    this.proc.kill();
  }
}

test('full DAP session over real stdio', { timeout: 30000 }, async () => {
  const bin = dapBinary();
  assert.ok(
    fs.existsSync(bin),
    `wren-dap binary not found at ${bin} (run: cargo build -p wren-dap)`
  );

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'wren-dap-'));
  const program = path.join(dir, 'sample.wren');
  fs.writeFileSync(program, '{\n  var a = 1\n  var b = 2\n  System.print(a)\n}\n');

  const dap = new Dap(bin);
  try {
    dap.send('initialize', { adapterID: 'wren' });
    const init = await dap.waitFor(
      (m) => m.type === 'response' && m.command === 'initialize'
    );
    assert.strictEqual((init as any).success, true);
    assert.strictEqual((init as any).body.supportsConfigurationDoneRequest, true);

    dap.send('setBreakpoints', {
      source: { path: program },
      breakpoints: [{ line: 4 }],
    });
    const bp = await dap.waitFor(
      (m) => m.command === 'setBreakpoints' && m.type === 'response'
    );
    assert.strictEqual((bp as any).body.breakpoints[0].verified, true);

    dap.send('configurationDone');
    dap.send('launch', { program });

    const stopped = await dap.waitFor(
      (m) => m.type === 'event' && m.event === 'stopped'
    );
    assert.strictEqual((stopped as any).body.reason, 'breakpoint');
    assert.strictEqual((stopped as any).body.line, 4);

    dap.send('stackTrace', { threadId: 1 });
    const stack = await dap.waitFor(
      (m) => m.command === 'stackTrace' && m.type === 'response'
    );
    const frameId = (stack as any).body.stackFrames[0].id;

    dap.send('scopes', { frameId });
    const scopes = await dap.waitFor(
      (m) => m.command === 'scopes' && m.type === 'response'
    );
    const varRef = (scopes as any).body.scopes[0].variablesReference;

    dap.send('variables', { variablesReference: varRef });
    const vars = await dap.waitFor(
      (m) => m.command === 'variables' && m.type === 'response'
    );
    const a = (vars as any).body.variables.find((v: any) => v.name === 'a');
    assert.ok(a, 'local `a` should be reported');
    assert.strictEqual(a.value, '1');

    dap.send('continue', { threadId: 1 });
    await dap.waitFor((m) => m.type === 'event' && m.event === 'terminated');
  } finally {
    dap.kill();
  }
});
```

- [ ] **Step 3: Run to verify it fails first (without the binary), then passes**

Run: `cd editors/vscode && npm test`
Expected: `pretest` builds `wren-dap`; the session test then PASSES (breakpoint at line 4, local `a` = `1`, clean terminate). If the build step is skipped and the binary is absent, the test fails with the clear "binary not found" assertion — build first.

(If the session hangs rather than failing, that is a real adapter-over-real-stdio bug — e.g. a missing stdout flush; report it rather than raising the timeout.)

- [ ] **Step 4: Run all extension tests + type-check**

Run: `cd editors/vscode && npm test` (manifest + config + session all pass)
Run: `cd editors/vscode && npm run check` (tsc clean)
Expected: all PASS / clean.

- [ ] **Step 5: Commit**

```bash
git add editors/vscode/src/test/session.test.ts editors/vscode/package.json
git commit -m "test(vscode): drive the real wren-dap binary through a full DAP session"
```

---

## Task 4: Docs

**Files:**
- Modify: `editors/vscode/README.md`, `crates/wren-lsp/README.md`, root `README.md`

**Interfaces:** none (documentation).

- [ ] **Step 1: Add a Debugging section to the extension README**

Append to `editors/vscode/README.md`:

```markdown
## Debugging

Debug a Wren script directly in VS Code:

1. Build the debug adapter: `cargo build -p wren-dap` (or set `wren.dap.path`
   to a `wren-dap` binary).
2. Open a `.wren` file, set breakpoints in the gutter, and press **F5**
   (zero-config: the active file is launched automatically).

Supported: line breakpoints, call stack, in-scope local variables, step
over/into/out, continue, and program output.

Current limitations (experimental): single-file `launch` only (no attach);
local-variable inspection covers in-scope stack locals, not module-level
top-level `var`s. Configure the adapter binary with the `wren.dap.path` setting.
```

- [ ] **Step 2: Note debugging in the LSP + root READMEs**

In `crates/wren-lsp/README.md`, in the "VS Code Extension" section, add a sentence: the companion extension now also provides **debugging** (breakpoints, stepping, variable inspection) via `wren-dap`.

In the root `README.md`, where the extension/toolchain is described, add a brief mention that VS Code debugging is supported (F5 a `.wren` file).

- [ ] **Step 3: Verify the docs build nothing and commit**

Run: `cd editors/vscode && npm run check`
Expected: clean (no code changed; sanity only).

```bash
git add editors/vscode/README.md crates/wren-lsp/README.md README.md
git commit -m "docs: document VS Code debugging support"
```

---

## Self-Review

**Spec coverage:**
- *package.json contributions (breakpoints, debuggers, wren.dap.path)* → Task 1.
- *getDapPath resolver (mirrors getServerPath)* → Task 2 Step 4.
- *DebugAdapterDescriptorFactory spawning wren-dap* → Task 2 Step 4.
- *Zero-config F5 via DebugConfigurationProvider + pure helper* → Task 2 (`dapConfig.ts` + provider).
- *TS subprocess DAP session test over real stdio* → Task 3.
- *tsc type-check + manifest sanity* → Task 1 (manifest), Task 2/3 (`npm run check`).
- *Coverage honesty (VS Code glue is tsc + manual F5)* → the factory/provider activation is compile-checked; only the pure helper is unit-tested; the subprocess test covers the protocol boundary — consistent with the spec.
- *Docs* → Task 4.
- *Deferred (bundling, test-electron, B/C/D)* → not in any task (correct).

**Placeholder scan:** No TBD/TODO. Each code step is complete. The `${file}` substitution is exercised only by manual F5 (the subprocess test passes a concrete temp path) — matching the spec's open-risk note.

**Type consistency:** `synthesizeDebugConfig(config, activeWrenFile)`, `getDapPath()`, the `wren` debugger type, `wren.dap.path` setting, `out-test` test dir, and the `test`/`pretest` scripts are used consistently across tasks. The session test's binary path (`target/debug/wren-dap`, four levels up from `out-test/test/`) and the `pretest` build target the same artifact.

**Ordering:** Task 1 (manifest + infra, testable immediately) → Task 2 (glue + pure-helper unit test) → Task 3 (real-binary session test, adds the cargo `pretest`) → Task 4 (docs). Each task ends green and independently reviewable.
