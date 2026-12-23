//! Talks to the server like an editor does.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};
use tower_lsp::lsp_types::Url;

struct Editor {
    server: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    last_id: u64,
}

impl Editor {
    fn new() -> Self {
        let mut server = Command::new(env!("CARGO_BIN_EXE_wren-lsp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: server.stdin.take().unwrap(),
            output: BufReader::new(server.stdout.take().unwrap()),
            server,
            last_id: 0,
        }
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        write!(self.input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.input.flush().unwrap();
    }

    fn receive(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(self.output.read_line(&mut line).unwrap(), 0, "server ended");
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = value.trim().parse().unwrap();
            }
            if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let message = self.receive();
            if message.get("method").is_some() {
                // The server asks for something. Agree to it.
                if let Some(id) = message.get("id") {
                    self.send(&json!({"jsonrpc": "2.0", "id": id, "result": null}));
                }
            } else if message["id"] == id {
                return message;
            }
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[test]
fn features_use_all_files_of_the_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let a = "class Foo {\n  construct new() {}\n  bar() {}\n}\n";
    let b = "import \"./a\" for Foo\nclass Baz {\n  baz() { Foo.new().bar() }\n}\n";
    std::fs::write(path.join("a.wren"), a).unwrap();
    std::fs::write(path.join("b.wren"), b).unwrap();
    let uri = |name: &str| Url::from_file_path(path.join(name)).unwrap();
    let at = |line: u32, character: u32| {
        json!({
            "textDocument": {"uri": uri("a.wren")},
            "position": {"line": line, "character": character},
        })
    };

    let mut editor = Editor::new();
    let root = Url::from_directory_path(path).unwrap();
    editor.request(
        "initialize",
        json!({"capabilities": {}, "workspaceFolders": [{"uri": root, "name": "test"}]}),
    );
    editor.notify("initialized", json!({}));

    // The workspace is read in the background.
    let open = json!({"textDocument":
        {"uri": uri("a.wren"), "languageId": "wren", "version": 1, "text": a}});
    editor.notify("textDocument/didOpen", open);
    let mut lens = String::new();
    for _ in 0..200 {
        let params = json!({"textDocument": {"uri": uri("a.wren")}});
        let lenses = editor.request("textDocument/codeLens", params);
        lens = lenses["result"][1]["command"]["title"].to_string();
        if lens.contains('2') {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(lens, "\"2 references\"");

    // Everything keeps working after closing the file.
    let closed = json!({"textDocument": {"uri": uri("a.wren")}});
    editor.notify("textDocument/didClose", closed);

    let mut params = at(0, 6);
    params["newName"] = json!("Qux");
    let response = editor.request("textDocument/rename", params.clone());
    let changes = &response["result"]["changes"];
    assert_eq!(changes[uri("a.wren").as_str()].as_array().unwrap().len(), 1);
    assert_eq!(changes[uri("b.wren").as_str()].as_array().unwrap().len(), 2);

    params["newName"] = json!("not a name");
    let response = editor.request("textDocument/rename", params);
    assert!(response["error"]["message"].is_string(), "{response}");

    let mut params = at(2, 2);
    params["context"] = json!({"includeDeclaration": false});
    let response = editor.request("textDocument/references", params);
    assert_eq!(response["result"][0]["uri"], uri("b.wren").as_str());

    let response = editor.request("textDocument/prepareCallHierarchy", at(2, 2));
    let item = response["result"][0].clone();
    let response = editor.request("callHierarchy/incomingCalls", json!({"item": item}));
    assert_eq!(response["result"][0]["from"]["name"], "baz");

    let definition = json!({
        "textDocument": {"uri": uri("b.wren")},
        "position": {"line": 2, "character": 11},
    });
    let response = editor.request("textDocument/definition", definition);
    assert_eq!(response["result"][0]["uri"], uri("a.wren").as_str());
    let hover = json!({
        "textDocument": {"uri": uri("b.wren")},
        "position": {"line": 1, "character": 7},
    });
    let response = editor.request("textDocument/hover", hover);
    assert!(response["result"].to_string().contains("class Baz"));
}
