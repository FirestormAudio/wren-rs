import { test } from 'node:test';
import assert from 'node:assert';
import { spawn, ChildProcessByStdio } from 'node:child_process';
import { Writable, Readable } from 'node:stream';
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
  private proc: ChildProcessByStdio<Writable, Readable, null>;
  private buf = Buffer.alloc(0);
  private queue: Record<string, unknown>[] = [];
  private waiters: Array<{
    resolve: (m: Record<string, unknown>) => void;
    reject: (e: Error) => void;
  }> = [];
  private seq = 1;
  private dead: Error | null = null;

  constructor(bin: string) {
    this.proc = spawn(bin, [], { stdio: ['pipe', 'pipe', 'inherit'] }) as ChildProcessByStdio<Writable, Readable, null>;
    this.proc.stdout.on('data', (d: Buffer) => this.onData(d));
    this.proc.on('error', (err: Error) => this.onDead(err));
    this.proc.on('close', (code: number | null) => {
      this.onDead(
        new Error(`wren-dap exited (code ${code ?? 'null'}) before the expected message`)
      );
    });
  }

  private onDead(err: Error) {
    if (this.dead) return;
    this.dead = err;
    const pending = this.waiters.splice(0);
    for (const { reject } of pending) reject(err);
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
        w.resolve(msg);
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
    if (this.dead) return Promise.reject(this.dead);
    const m = this.queue.shift();
    if (m) return Promise.resolve(m);
    return new Promise((resolve, reject) => this.waiters.push({ resolve, reject }));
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
