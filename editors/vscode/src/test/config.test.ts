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
