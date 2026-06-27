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
