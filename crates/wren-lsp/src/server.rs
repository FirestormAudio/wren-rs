//! LSP server implementation using tower-lsp.

use std::sync::RwLock;

use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::request::{GotoImplementationParams, GotoImplementationResponse};
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer};

use crate::document::DocumentStore;
use crate::workspace_symbols;
use crate::{actions, call_hierarchy, code_lens, completion, definition, document_links, folding};
use crate::{formatter, highlights, hover, implementation, imports, inlay_hints, on_type_format};
use crate::{references, rename, selection_range, semantic_tokens, signature_help, symbols};

/// The Wren language server.
pub struct WrenLanguageServer {
    client: Client,
    documents: DocumentStore,
    workspace_roots: RwLock<Vec<Url>>,
}

impl WrenLanguageServer {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            documents: DocumentStore::new(),
            workspace_roots: RwLock::new(Vec::new()),
        }
    }

    async fn publish_diagnostics(&self, uri: Url, source: &str) {
        let diags = self.documents.update(uri.to_string(), source.to_string());

        let lsp_diags: Vec<Diagnostic> = diags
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
        let uri = params.text_document.uri.to_string();
        self.documents.remove(&uri);
    }

    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        for event in params.changes {
            let uri = event.uri;
            let uri_str = uri.to_string();

            if event.typ == FileChangeType::DELETED {
                // Remove deleted files from the index
                self.documents.remove(&uri_str);
                continue;
            }

            // Skip if the file is already open (managed by didOpen/didChange)
            if self.documents.get(&uri_str).is_some() {
                continue;
            }

            // For created/changed files, read from disk and index them
            if let Ok(path) = uri.to_file_path() {
                if let Ok(content) = std::fs::read_to_string(&path) {
                    self.documents.update(uri_str, content);
                }
            }
        }
    }

    // ---- Document symbols ----

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri.to_string();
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
        let uri = params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let uri_str = uri.to_string();

        if let Some(doc) = self.documents.get(&uri_str) {
            let offset = Self::position_to_offset(&doc.source, pos);

            // Try within-file definition first
            if let Some(response) =
                definition::goto_definition(&doc.index, offset, &uri, &doc.source)
            {
                return Ok(Some(response));
            }

            // Try cross-file import resolution
            for imp in &doc.index.imports {
                if imp.module_span.start <= offset && offset < imp.module_span.end {
                    let roots = self.workspace_roots.read().unwrap().clone();
                    if let Some(target_uri) =
                        imports::resolve_module(&imp.module_name, &uri, &roots)
                    {
                        return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                            uri: target_uri,
                            range: Range::default(),
                        })));
                    }
                }
            }
        }
        Ok(None)
    }

    // ---- Go to implementation ----

    async fn goto_implementation(
        &self,
        params: GotoImplementationParams,
    ) -> Result<Option<GotoImplementationResponse>> {
        let uri = params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let uri_str = uri.to_string();

        if let Some(doc) = self.documents.get(&uri_str) {
            let offset = Self::position_to_offset(&doc.source, pos);
            match implementation::goto_implementation(
                &self.documents,
                &uri_str,
                &doc.index,
                offset,
                &doc.source,
            ) {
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
        let uri = params.text_document_position.text_document.uri;
        let pos = params.text_document_position.position;
        let include_decl = params.context.include_declaration;
        let uri_str = uri.to_string();

        if let Some(doc) = self.documents.get(&uri_str) {
            let offset = Self::position_to_offset(&doc.source, pos);
            let locs =
                references::find_references(&doc.index, offset, &uri, &doc.source, include_decl);
            if locs.is_empty() {
                Ok(None)
            } else {
                Ok(Some(locs))
            }
        } else {
            Ok(None)
        }
    }

    // ---- Rename ----

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        let uri = params.text_document.uri.to_string();
        let pos = params.position;

        if let Some(doc) = self.documents.get(&uri) {
            let offset = Self::position_to_offset(&doc.source, pos);
            Ok(rename::prepare_rename(&doc.index, offset, &doc.source))
        } else {
            Ok(None)
        }
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let uri = params.text_document_position.text_document.uri;
        let pos = params.text_document_position.position;
        let new_name = params.new_name;
        let uri_str = uri.to_string();

        if let Some(doc) = self.documents.get(&uri_str) {
            let offset = Self::position_to_offset(&doc.source, pos);
            Ok(rename::rename(
                &doc.index,
                offset,
                &new_name,
                &uri,
                &doc.source,
            ))
        } else {
            Ok(None)
        }
    }

    // ---- Hover ----

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = params
            .text_document_position_params
            .text_document
            .uri
            .to_string();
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
        let uri = params.text_document_position.text_document.uri.to_string();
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
        let uri = params
            .text_document_position_params
            .text_document
            .uri
            .to_string();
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
        let uri = params.text_document.uri.to_string();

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
        let uri = params.text_document.uri.to_string();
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
        let uri_str = uri.to_string();
        let range = params.range;

        if let Some(doc) = self.documents.get(&uri_str) {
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
        let uri = params
            .text_document_position_params
            .text_document
            .uri
            .to_string();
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
        let uri = params.text_document.uri.to_string();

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
        let uri_str = uri.to_string();

        if let Some(doc) = self.documents.get(&uri_str) {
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
        let uri = params.text_document.uri.to_string();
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
        let uri = params.text_document.uri.to_string();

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
        let uri = params.text_document.uri;
        let uri_str = uri.to_string();

        if let Some(doc) = self.documents.get(&uri_str) {
            let lenses = code_lens::code_lenses(&uri, &doc.index, &doc.source);
            if lenses.is_empty() {
                Ok(None)
            } else {
                Ok(Some(lenses))
            }
        } else {
            Ok(None)
        }
    }

    // ---- On-type formatting ----

    async fn on_type_formatting(
        &self,
        params: DocumentOnTypeFormattingParams,
    ) -> Result<Option<Vec<TextEdit>>> {
        let uri = params.text_document_position.text_document.uri.to_string();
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
        let uri = params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let uri_str = uri.to_string();

        if let Some(doc) = self.documents.get(&uri_str) {
            let offset = Self::position_to_offset(&doc.source, pos);
            Ok(call_hierarchy::prepare(
                &doc.index,
                offset,
                &uri,
                &doc.source,
            ))
        } else {
            Ok(None)
        }
    }

    async fn incoming_calls(
        &self,
        params: CallHierarchyIncomingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
        let item = &params.item;
        let uri_str = item.uri.to_string();

        if let Some(doc) = self.documents.get(&uri_str) {
            let calls =
                call_hierarchy::incoming_calls(&doc.index, &item.name, &item.uri, &doc.source);
            if calls.is_empty() {
                Ok(None)
            } else {
                Ok(Some(calls))
            }
        } else {
            Ok(None)
        }
    }

    async fn outgoing_calls(
        &self,
        params: CallHierarchyOutgoingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        let item = &params.item;
        let uri_str = item.uri.to_string();

        if let Some(doc) = self.documents.get(&uri_str) {
            let calls =
                call_hierarchy::outgoing_calls(&doc.index, &item.name, &item.uri, &doc.source);
            if calls.is_empty() {
                Ok(None)
            } else {
                Ok(Some(calls))
            }
        } else {
            Ok(None)
        }
    }
}
