//! LSP server implementation using tower-lsp.

use std::sync::{Arc, RwLock};

use tower_lsp::jsonrpc::{Error, ErrorCode, Result};
use tower_lsp::lsp_types::request::{GotoImplementationParams, GotoImplementationResponse};
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer};

use crate::document::DocumentStore;
use crate::program::Program;
use crate::workspace_symbols;
use crate::{actions, call_hierarchy, code_lens, completion, definition, document_links, folding};
use crate::{formatter, highlights, hover, implementation, imports, inlay_hints, on_type_format};
use crate::{references, rename, selection_range, semantic_tokens, signature_help, symbols};

/// The error code for requests that are valid but cannot be done.
const REQUEST_FAILED: i64 = -32803;

/// The Wren language server.
pub struct WrenLanguageServer {
    client: Client,
    documents: Arc<DocumentStore>,
    workspace_roots: RwLock<Vec<Url>>,
}

impl WrenLanguageServer {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            documents: Arc::new(DocumentStore::new()),
            workspace_roots: RwLock::new(Vec::new()),
        }
    }

    async fn publish_diagnostics(&self, uri: Url, source: &str) {
        let doc = self.documents.open(&uri, source.to_string());

        let lsp_diags: Vec<Diagnostic> = doc
            .diagnostics
            .iter()
            .map(|d| {
                let range = symbols::span_to_range(d.span, source);
                let severity = Some(match d.severity {
                    wren_analyzer::Severity::Error => DiagnosticSeverity::ERROR,
                    wren_analyzer::Severity::Warning => DiagnosticSeverity::WARNING,
                    wren_analyzer::Severity::Info => DiagnosticSeverity::INFORMATION,
                    wren_analyzer::Severity::Hint => DiagnosticSeverity::HINT,
                });

                let related_information = d.related.as_ref().map(|r| {
                    vec![DiagnosticRelatedInformation {
                        location: Location {
                            uri: uri.clone(),
                            range: symbols::span_to_range(r.span, source),
                        },
                        message: r.message.clone(),
                    }]
                });

                Diagnostic {
                    range,
                    severity,
                    code: None,
                    code_description: None,
                    source: Some("wren".to_string()),
                    message: d.message.clone(),
                    related_information,
                    tags: if d.message.contains("is never used") {
                        Some(vec![DiagnosticTag::UNNECESSARY])
                    } else {
                        None
                    },
                    data: None,
                }
            })
            .collect();

        self.client.publish_diagnostics(uri, lsp_diags, None).await;
    }

    /// The program that the file belongs to, and the offset of a position in it.
    fn program_at(&self, at: &TextDocumentPositionParams) -> Option<(Program, usize)> {
        let program = self.program(&at.text_document.uri)?;
        let offset = Self::position_to_offset(&program.files[0].doc.source, at.position);
        Some((program, offset))
    }

    fn program(&self, uri: &Url) -> Option<Program> {
        let roots = self.workspace_roots.read().unwrap().clone();
        Program::new(&self.documents, &roots, uri)
    }

    /// Convert an LSP Position to a byte offset in the source.
    fn position_to_offset(source: &str, pos: Position) -> usize {
        let mut line = 0u32;
        let mut col = 0u32;
        for (i, ch) in source.char_indices() {
            if line == pos.line && col == pos.character {
                return i;
            }
            if ch == '\n' {
                if line == pos.line {
                    return i; // past end of line
                }
                line += 1;
                col = 0;
            } else {
                col += ch.len_utf16() as u32;
            }
        }
        source.len()
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for WrenLanguageServer {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        // Store workspace roots
        if let Some(folders) = params.workspace_folders {
            let mut roots = self.workspace_roots.write().unwrap();
            for folder in folders {
                roots.push(folder.uri);
            }
        }

        Ok(InitializeResult {
            server_info: Some(ServerInfo {
                name: "wren-lsp".to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                document_symbol_provider: Some(OneOf::Left(true)),
                definition_provider: Some(OneOf::Left(true)),
                implementation_provider: Some(ImplementationProviderCapability::Simple(true)),
                references_provider: Some(OneOf::Left(true)),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                })),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                completion_provider: Some(CompletionOptions {
                    trigger_characters: Some(vec![
                        ".".to_string(),
                        "_".to_string(),
                        "\"".to_string(),
                    ]),
                    resolve_provider: Some(false),
                    ..Default::default()
                }),
                signature_help_provider: Some(SignatureHelpOptions {
                    trigger_characters: Some(vec!["(".to_string(), ",".to_string()]),
                    retrigger_characters: None,
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                }),
                semantic_tokens_provider: Some(
                    SemanticTokensServerCapabilities::SemanticTokensOptions(
                        SemanticTokensOptions {
                            legend: semantic_tokens::legend(),
                            full: Some(SemanticTokensFullOptions::Bool(true)),
                            range: None,
                            work_done_progress_options: WorkDoneProgressOptions::default(),
                        },
                    ),
                ),
                document_highlight_provider: Some(OneOf::Left(true)),
                folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
                document_link_provider: Some(DocumentLinkOptions {
                    resolve_provider: Some(false),
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                }),
                inlay_hint_provider: Some(OneOf::Left(true)),
                document_formatting_provider: Some(OneOf::Left(true)),
                document_on_type_formatting_provider: Some(DocumentOnTypeFormattingOptions {
                    first_trigger_character: "\n".to_string(),
                    more_trigger_character: None,
                }),
                selection_range_provider: Some(SelectionRangeProviderCapability::Simple(true)),
                workspace_symbol_provider: Some(OneOf::Left(true)),
                code_lens_provider: Some(CodeLensOptions {
                    resolve_provider: Some(false),
                }),
                call_hierarchy_provider: Some(CallHierarchyServerCapability::Simple(true)),
                code_action_provider: Some(CodeActionProviderCapability::Options(
                    CodeActionOptions {
                        code_action_kinds: Some(vec![CodeActionKind::QUICKFIX]),
                        resolve_provider: Some(false),
                        work_done_progress_options: WorkDoneProgressOptions::default(),
                    },
                )),
                ..Default::default()
            },
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(MessageType::INFO, "Wren language server initialized")
            .await;

        // Register file watcher for .wren files
        let registration = Registration {
            id: "wren-file-watcher".to_string(),
            method: "workspace/didChangeWatchedFiles".to_string(),
            register_options: Some(
                serde_json::to_value(DidChangeWatchedFilesRegistrationOptions {
                    watchers: vec![FileSystemWatcher {
                        glob_pattern: GlobPattern::String("**/*.wren".to_string()),
                        kind: None, // all events: create, change, delete
                    }],
                })
                .unwrap(),
            ),
        };
        let _ = self.client.register_capability(vec![registration]).await;

        // Files that are not open can also use what the open ones define
        let documents = self.documents.clone();
        let roots = self.workspace_roots.read().unwrap().clone();
        let _ = tokio::task::spawn_blocking(move || {
            for root in roots {
                if let Ok(path) = root.to_file_path() {
                    documents.load_directory(&path);
                }
            }
        })
        .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    // ---- Document sync ----

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let text = params.text_document.text;
        self.publish_diagnostics(uri, &text).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        if let Some(change) = params.content_changes.into_iter().last() {
            self.publish_diagnostics(uri, &change.text).await;
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        // The file is still part of the workspace
        self.documents.close(&params.text_document.uri);
    }

    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        for event in params.changes {
            // Also forgets files that were deleted
            self.documents.load(&event.uri);
        }
    }

    // ---- Document symbols ----

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri;
        if let Some(doc) = self.documents.get(&uri) {
            let syms = symbols::document_symbols(&doc.module, &doc.source);
            Ok(Some(DocumentSymbolResponse::Nested(syms)))
        } else {
            Ok(None)
        }
    }

    // ---- Go to definition ----

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let at = params.text_document_position_params;
        let Some((program, offset)) = self.program_at(&at) else {
            return Ok(None);
        };

        // The name of a module is a link to its file
        let imports = &program.files[0].doc.index.imports;
        let import = imports
            .iter()
            .find(|import| import.module_span.start <= offset && offset < import.module_span.end);
        if let Some(import) = import {
            let roots = self.workspace_roots.read().unwrap().clone();
            let target =
                imports::resolve_module(&import.module_name, &at.text_document.uri, &roots);
            return Ok(target.map(|uri| {
                GotoDefinitionResponse::Scalar(Location {
                    uri,
                    range: Range::default(),
                })
            }));
        }
        Ok(definition::goto_definition(&program, offset))
    }

    // ---- Go to implementation ----

    async fn goto_implementation(
        &self,
        params: GotoImplementationParams,
    ) -> Result<Option<GotoImplementationResponse>> {
        let uri = params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;

        if let Some(doc) = self.documents.get(&uri) {
            let offset = Self::position_to_offset(&doc.source, pos);
            match implementation::goto_implementation(&self.documents, &doc.index, offset) {
                Some(locs) if locs.len() == 1 => Ok(Some(GotoImplementationResponse::Scalar(
                    locs.into_iter().next().unwrap(),
                ))),
                Some(locs) => Ok(Some(GotoImplementationResponse::Array(locs))),
                None => Ok(None),
            }
        } else {
            Ok(None)
        }
    }

    // ---- Find references ----

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let include_decl = params.context.include_declaration;
        let locations = self
            .program_at(&params.text_document_position)
            .map(|(program, offset)| references::find_references(&program, offset, include_decl));
        Ok(locations.filter(|locations| !locations.is_empty()))
    }

    // ---- Rename ----

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        Ok(self
            .program_at(&params)
            .and_then(|(program, offset)| rename::prepare_rename(&program, offset)))
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let Some((program, offset)) = self.program_at(&params.text_document_position) else {
            return Ok(None);
        };
        rename::rename(&program, offset, &params.new_name)
            .map(Some)
            .map_err(|message| Error {
                code: ErrorCode::ServerError(REQUEST_FAILED),
                message: message.into(),
                data: None,
            })
    }

    // ---- Hover ----

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;

        if let Some(doc) = self.documents.get(&uri) {
            let offset = Self::position_to_offset(&doc.source, pos);
            Ok(hover::hover(&doc.index, offset))
        } else {
            Ok(None)
        }
    }

    // ---- Completion ----

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let uri = params.text_document_position.text_document.uri;
        let pos = params.text_document_position.position;

        if let Some(doc) = self.documents.get(&uri) {
            let offset = Self::position_to_offset(&doc.source, pos);
            let items = completion::completions(&doc.index, offset);
            Ok(Some(CompletionResponse::Array(items)))
        } else {
            Ok(None)
        }
    }

    // ---- Signature help ----

    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        let uri = params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;

        if let Some(doc) = self.documents.get(&uri) {
            let offset = Self::position_to_offset(&doc.source, pos);
            Ok(signature_help::signature_help(&doc.index, offset))
        } else {
            Ok(None)
        }
    }

    // ---- Semantic tokens ----

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let uri = params.text_document.uri;

        if let Some(doc) = self.documents.get(&uri) {
            let tokens = semantic_tokens::semantic_tokens(&doc.index, &doc.module, &doc.source);
            Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
                result_id: None,
                data: tokens,
            })))
        } else {
            Ok(None)
        }
    }

    // ---- Formatting ----

    async fn formatting(&self, params: DocumentFormattingParams) -> Result<Option<Vec<TextEdit>>> {
        let uri = params.text_document.uri;
        let tab_size = params.options.tab_size;

        if let Some(doc) = self.documents.get(&uri) {
            let formatted = formatter::format(&doc.source, tab_size);
            if formatted == doc.source {
                return Ok(None);
            }

            let end_pos = symbols::offset_to_position(doc.source.len(), &doc.source);
            Ok(Some(vec![TextEdit {
                range: Range {
                    start: Position::new(0, 0),
                    end: end_pos,
                },
                new_text: formatted,
            }]))
        } else {
            Ok(None)
        }
    }

    // ---- Code actions ----

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri = params.text_document.uri;
        let range = params.range;

        if let Some(doc) = self.documents.get(&uri) {
            let result = actions::code_actions(&uri, &doc.diagnostics, &doc.source, range);
            if result.is_empty() {
                Ok(None)
            } else {
                Ok(Some(result))
            }
        } else {
            Ok(None)
        }
    }

    // ---- Document highlights ----

    async fn document_highlight(
        &self,
        params: DocumentHighlightParams,
    ) -> Result<Option<Vec<DocumentHighlight>>> {
        let uri = params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;

        if let Some(doc) = self.documents.get(&uri) {
            let offset = Self::position_to_offset(&doc.source, pos);
            let result = highlights::document_highlights(&doc.index, offset, &doc.source);
            if result.is_empty() {
                Ok(None)
            } else {
                Ok(Some(result))
            }
        } else {
            Ok(None)
        }
    }

    // ---- Folding ranges ----

    async fn folding_range(&self, params: FoldingRangeParams) -> Result<Option<Vec<FoldingRange>>> {
        let uri = params.text_document.uri;

        if let Some(doc) = self.documents.get(&uri) {
            let ranges = folding::folding_ranges(&doc.module, &doc.source);
            if ranges.is_empty() {
                Ok(None)
            } else {
                Ok(Some(ranges))
            }
        } else {
            Ok(None)
        }
    }

    // ---- Document links ----

    async fn document_link(&self, params: DocumentLinkParams) -> Result<Option<Vec<DocumentLink>>> {
        let uri = params.text_document.uri;

        if let Some(doc) = self.documents.get(&uri) {
            let roots = self.workspace_roots.read().unwrap().clone();
            let links = document_links::document_links(&doc.index, &doc.source, &uri, &roots);
            if links.is_empty() {
                Ok(None)
            } else {
                Ok(Some(links))
            }
        } else {
            Ok(None)
        }
    }

    // ---- Inlay hints ----

    async fn inlay_hint(&self, params: InlayHintParams) -> Result<Option<Vec<InlayHint>>> {
        let uri = params.text_document.uri;
        let range = params.range;

        if let Some(doc) = self.documents.get(&uri) {
            let hints = inlay_hints::inlay_hints(&doc.index, &doc.module, &doc.source, range);
            if hints.is_empty() {
                Ok(None)
            } else {
                Ok(Some(hints))
            }
        } else {
            Ok(None)
        }
    }

    // ---- Selection range ----

    async fn selection_range(
        &self,
        params: SelectionRangeParams,
    ) -> Result<Option<Vec<SelectionRange>>> {
        let uri = params.text_document.uri;

        if let Some(doc) = self.documents.get(&uri) {
            let offsets: Vec<usize> = params
                .positions
                .iter()
                .map(|pos| Self::position_to_offset(&doc.source, *pos))
                .collect();
            let ranges = selection_range::selection_ranges(&doc.module, &doc.source, &offsets);
            Ok(Some(ranges))
        } else {
            Ok(None)
        }
    }

    // ---- Workspace symbols ----

    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<Vec<SymbolInformation>>> {
        let results = workspace_symbols::workspace_symbols(&self.documents, &params.query);
        if results.is_empty() {
            Ok(None)
        } else {
            Ok(Some(results))
        }
    }

    // ---- Code lens ----

    async fn code_lens(&self, params: CodeLensParams) -> Result<Option<Vec<CodeLens>>> {
        let program = self.program(&params.text_document.uri);
        Ok(program.map(|program| code_lens::code_lenses(&program)))
    }

    // ---- On-type formatting ----

    async fn on_type_formatting(
        &self,
        params: DocumentOnTypeFormattingParams,
    ) -> Result<Option<Vec<TextEdit>>> {
        let uri = params.text_document_position.text_document.uri;
        let pos = params.text_document_position.position;
        let trigger = &params.ch;

        if let Some(doc) = self.documents.get(&uri) {
            Ok(on_type_format::on_type_formatting(
                &doc.source,
                pos,
                trigger,
                params.options.tab_size,
            ))
        } else {
            Ok(None)
        }
    }

    // ---- Call hierarchy ----

    async fn prepare_call_hierarchy(
        &self,
        params: CallHierarchyPrepareParams,
    ) -> Result<Option<Vec<CallHierarchyItem>>> {
        Ok(self
            .program_at(&params.text_document_position_params)
            .and_then(|(program, offset)| call_hierarchy::prepare(&program, offset)))
    }

    async fn incoming_calls(
        &self,
        params: CallHierarchyIncomingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
        let calls = self
            .program_at(&position_of(&params.item))
            .map(|(program, offset)| call_hierarchy::incoming_calls(&program, offset));
        Ok(calls.filter(|calls| !calls.is_empty()))
    }

    async fn outgoing_calls(
        &self,
        params: CallHierarchyOutgoingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        let calls = self
            .program_at(&position_of(&params.item))
            .map(|(program, offset)| call_hierarchy::outgoing_calls(&program, offset));
        Ok(calls.filter(|calls| !calls.is_empty()))
    }
}

/// Where the method of a call hierarchy item is defined.
fn position_of(item: &CallHierarchyItem) -> TextDocumentPositionParams {
    TextDocumentPositionParams {
        text_document: TextDocumentIdentifier {
            uri: item.uri.clone(),
        },
        position: item.selection_range.start,
    }
}
