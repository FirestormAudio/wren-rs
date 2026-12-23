//! Both VMs show the same.

use serde_json::{json, Value};
use wren_dap::server::{run, ServerMode};
use wren_dap::VmKind;

use super::{fixture, frame, Pipe};
use std::io::{BufReader, Write};

struct Client {
    to_server: Pipe,
    from_server: BufReader<Pipe>,
    /// What the server sends that differs between programs.
    log: Vec<String>,
}

impl Client {
    fn send(&mut self, command: &str, arguments: Value) {
        let request =
            json!({"seq": 1, "type": "request", "command": command, "arguments": arguments});
        self.to_server.write_all(&frame(request)).unwrap();
    }

    fn read(&mut self) -> Value {
        let message = wren_dap::codec::read_message(&mut self.from_server);
        message.unwrap().expect("the server is running")
    }

    /// The body of the response to a request.
    fn request(&mut self, command: &str, arguments: Value) -> Value {
        self.send(command, arguments);
        loop {
            let message = self.read();
            if message["type"] == "response" && message["command"] == command {
                return message["body"].clone();
            }
            self.log(&message);
        }
    }

    fn log(&mut self, message: &Value) {
        if message["type"] == "event" {
            self.log
                .push(format!("{} {}", message["event"], message["body"]));
        }
    }

    /// Whether the program stopped before its end.
    fn wait_for_stop(&mut self) -> bool {
        loop {
            let message = self.read();
            self.log(&message);
            if message["event"] == "stopped" {
                return true;
            }
            if message["event"] == "terminated" {
                return false;
            }
        }
    }

    fn show_variables(&mut self, reference: &Value, depth: usize) {
        let body = self.request("variables", json!({"variablesReference": reference}));
        for variable in body["variables"].as_array().unwrap() {
            let name = variable["name"].as_str().unwrap();
            // The C VM does not know the names of inherited fields.
            let name = match name {
                "_name" => "field 0",
                "_tags" => "field 1",
                _ => name,
            };
            let value = variable["value"].as_str().unwrap();
            self.log
                .push(format!("{}{name} = {value}", "  ".repeat(depth)));
            let children = &variable["variablesReference"];
            if *children != 0 && depth < 4 {
                self.show_variables(children, depth + 1);
            }
        }
    }

    /// Everything that an editor can show at a stop.
    fn show_all(&mut self) {
        let threads = self.request("threads", json!({}));
        for thread in threads["threads"].as_array().unwrap() {
            self.log.push(format!("thread {}", thread["name"]));
            let stack = self.request("stackTrace", json!({"threadId": thread["id"]}));
            for frame in stack["stackFrames"].as_array().unwrap() {
                let source = &frame["source"]["name"];
                self.log
                    .push(format!("{} {} {source}", frame["name"], frame["line"]));
                let scopes = self.request("scopes", json!({"frameId": frame["id"]}));
                for scope in scopes["scopes"].as_array().unwrap() {
                    self.log.push(format!("{}", scope["name"]));
                    self.show_variables(&scope["variablesReference"], 1);
                }
                for expression in ["this", "count + 1", "_side", "map[\"one\"]", "text == 1"] {
                    let arguments = json!({"frameId": frame["id"], "expression": expression});
                    let result = self.request("evaluate", arguments);
                    self.log
                        .push(format!("{expression} -> {}", result["result"]));
                }
            }
        }
    }
}

/// Runs a program and looks at everything at each stop.
fn session(vm: VmKind, program: &str, breakpoints: &[u32], step: &str) -> Vec<String> {
    let (to_server, from_server) = (Pipe::new(), Pipe::new());
    let (input, output) = (to_server.clone(), from_server.clone());
    let server =
        std::thread::spawn(move || run(BufReader::new(input), output, ServerMode::Launch, vm));
    let mut client = Client {
        to_server: to_server.clone(),
        from_server: BufReader::new(from_server),
        log: Vec::new(),
    };
    let program = fixture(program);
    client.request("initialize", json!({}));
    let lines: Vec<_> = breakpoints
        .iter()
        .map(|line| json!({"line": line}))
        .collect();
    let source = json!({"source": {"path": program}, "breakpoints": lines});
    client.request("setBreakpoints", source);
    client.request("setExceptionBreakpoints", json!({"filters": ["all"]}));
    client.request("launch", json!({"program": program}));
    while client.wait_for_stop() {
        client.show_all();
        let error = client.request("exceptionInfo", json!({}));
        client.log.push(error["description"].to_string());
        client.request(step, json!({"threadId": 1}));
    }
    to_server.close();
    server.join().unwrap();
    client.log
}

#[test]
fn both_vms_show_the_same_at_each_stop() {
    let every_line: Vec<u32> = (1..90).collect();
    for (breakpoints, step) in [
        (&[1][..], "stepIn"),
        (&[1], "next"),
        (&[10, 30, 37], "stepOut"),
        (&[30, 51, 53], "next"),
        (&every_line, "continue"),
    ] {
        let c = session(VmKind::C, "tour.wren", breakpoints, step);
        let rust = session(VmKind::Rust, "tour.wren", breakpoints, step);
        for (line, (c, rust)) in c.iter().zip(&rust).enumerate() {
            assert_eq!(c, rust, "{step} {breakpoints:?}, entry {line}");
        }
        assert_eq!(c.len(), rust.len());
        assert!(c.len() > 100, "{step} {breakpoints:?}");
    }
}
