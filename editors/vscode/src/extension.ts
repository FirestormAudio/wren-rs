import * as path from 'path';
import * as vscode from 'vscode';
import { synthesizeDebugConfig } from './dapConfig';
import {
    LanguageClient,
    LanguageClientOptions,
    ServerOptions,
    TransportKind,
} from 'vscode-languageclient/node';

let client: LanguageClient | undefined;
let statusBarItem: vscode.StatusBarItem;
let outputChannel: vscode.OutputChannel;

export function activate(context: vscode.ExtensionContext) {
    outputChannel = vscode.window.createOutputChannel('Wren Language Server');
    context.subscriptions.push(outputChannel);

    statusBarItem = vscode.window.createStatusBarItem(
        vscode.StatusBarAlignment.Left,
        0
    );
    statusBarItem.name = 'Wren LSP';
    statusBarItem.command = 'wren.showOutputChannel';
    context.subscriptions.push(statusBarItem);

    // Register commands
    context.subscriptions.push(
        vscode.commands.registerCommand('wren.restartServer', async () => {
            outputChannel.appendLine('Restarting Wren language server...');
            if (client) {
                await client.stop();
                client = undefined;
            }
            await startServer(context);
        }),
        vscode.commands.registerCommand('wren.showOutputChannel', () => {
            outputChannel.show();
        }),
        vscode.commands.registerCommand('wren.runFile', (uriString?: string) => {
            let filePath: string | undefined;
            if (uriString) {
                try {
                    filePath = vscode.Uri.parse(uriString).fsPath;
                } catch {
                    filePath = uriString;
                }
            }
            if (!filePath) {
                const editor = vscode.window.activeTextEditor;
                if (editor && editor.document.languageId === 'wren') {
                    filePath = editor.document.uri.fsPath;
                }
            }
            if (!filePath) {
                vscode.window.showWarningMessage('No Wren file to run.');
                return;
            }
            const runtimePath = getRuntimePath();
            const terminal = vscode.window.createTerminal('Wren');
            terminal.show();
            terminal.sendText(`${runtimePath} "${filePath}"`);
        })
    );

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

    const config = vscode.workspace.getConfiguration('wren.lsp');
    const enabled = config.get<boolean>('enabled', true);

    if (!enabled) {
        statusBarItem.text = '$(circle-slash) Wren LSP';
        statusBarItem.tooltip = 'Wren language server is disabled';
        statusBarItem.show();
        return;
    }

    startServer(context);
}

async function startServer(context: vscode.ExtensionContext) {
    const config = vscode.workspace.getConfiguration('wren.lsp');
    const serverPath = getServerPath(config);
    if (!serverPath) {
        statusBarItem.text = '$(warning) Wren LSP';
        statusBarItem.tooltip =
            'Wren LSP server not found. Set "wren.lsp.path" in settings or add wren-lsp to your PATH.';
        statusBarItem.show();
        vscode.window.showWarningMessage(
            'Wren LSP server not found. Set "wren.lsp.path" in settings or add wren-lsp to your PATH.'
        );
        return;
    }

    outputChannel.appendLine(`Starting Wren LSP server: ${serverPath}`);

    const serverOptions: ServerOptions = {
        run: { command: serverPath, transport: TransportKind.stdio },
        debug: { command: serverPath, transport: TransportKind.stdio },
    };

    const clientOptions: LanguageClientOptions = {
        documentSelector: [{ scheme: 'file', language: 'wren' }],
        synchronize: {
            fileEvents: vscode.workspace.createFileSystemWatcher('**/*.wren'),
        },
        outputChannel,
        middleware: {
            // Support toggling inlay hints via settings
            async provideInlayHints(document, range, token, next) {
                const cfg = vscode.workspace.getConfiguration('wren');
                if (!cfg.get<boolean>('inlayHints.enabled', true)) {
                    return [];
                }
                return next(document, range, token);
            },
        },
    };

    client = new LanguageClient(
        'wrenLanguageServer',
        'Wren Language Server',
        serverOptions,
        clientOptions
    );

    statusBarItem.text = '$(loading~spin) Wren LSP';
    statusBarItem.tooltip = 'Wren language server starting...';
    statusBarItem.show();

    try {
        await client.start();
        statusBarItem.text = '$(check) Wren LSP';
        statusBarItem.tooltip = 'Wren language server running';
        outputChannel.appendLine('Wren LSP server started successfully.');
    } catch (err) {
        statusBarItem.text = '$(error) Wren LSP';
        statusBarItem.tooltip = `Wren language server failed to start: ${err}`;
        outputChannel.appendLine(`Failed to start Wren LSP server: ${err}`);
        vscode.window.showErrorMessage(
            `Wren LSP server failed to start: ${err}`
        );
    }

    context.subscriptions.push({
        dispose: () => {
            if (client) {
                client.stop();
            }
        },
    });
}

export function deactivate(): Thenable<void> | undefined {
    if (!client) {
        return undefined;
    }
    return client.stop();
}

function getServerPath(
    config: vscode.WorkspaceConfiguration
): string | undefined {
    // 1. Check explicit config
    const configPath = config.get<string>('path', '');
    if (configPath) {
        return configPath;
    }

    // 2. Check common locations relative to workspace
    const workspaceFolders = vscode.workspace.workspaceFolders;
    if (workspaceFolders) {
        const rootPath = workspaceFolders[0].uri.fsPath;
        const candidates = [
            path.join(rootPath, 'target', 'release', 'wren-lsp'),
            path.join(rootPath, 'target', 'release', 'wren-lsp.exe'),
            path.join(rootPath, 'target', 'debug', 'wren-lsp'),
            path.join(rootPath, 'target', 'debug', 'wren-lsp.exe'),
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

    // 3. Fall back to PATH
    return 'wren-lsp';
}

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

function getRuntimePath(): string {
    const config = vscode.workspace.getConfiguration('wren.runtime');
    const configPath = config.get<string>('path', '');
    if (configPath) {
        return configPath;
    }

    // Check workspace target directories
    const workspaceFolders = vscode.workspace.workspaceFolders;
    if (workspaceFolders) {
        const fs = require('fs');
        const rootPath = workspaceFolders[0].uri.fsPath;
        const candidates = [
            path.join(rootPath, 'target', 'release', 'wren'),
            path.join(rootPath, 'target', 'release', 'wren.exe'),
            path.join(rootPath, 'target', 'debug', 'wren'),
            path.join(rootPath, 'target', 'debug', 'wren.exe'),
        ];
        for (const candidate of candidates) {
            try {
                if (fs.existsSync(candidate)) {
                    return candidate;
                }
            } catch {
                // continue
            }
        }
    }

    // Fall back to PATH
    return 'wren';
}
