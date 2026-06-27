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
