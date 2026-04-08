use tower_lsp::{LspService, Server};
use wren_lsp::WrenLanguageServer;

#[tokio::main]
async fn main() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(WrenLanguageServer::new);
    Server::new(stdin, stdout, socket).serve(service).await;
}
