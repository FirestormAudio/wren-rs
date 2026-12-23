//! Talks to the server like an editor does. All tests run with both VMs.

use std::collections::VecDeque;
use std::io::{BufReader, Read, Write};
use std::sync::{Arc, Condvar, Mutex};

fn fixture(name: &str) -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// The buffered bytes plus a closed flag, guarded together and paired with the
/// condvar readers wait on.
type PipeInner = Arc<(Mutex<(VecDeque<u8>, bool)>, Condvar)>;

/// A blocking in-memory pipe: `Read` blocks until bytes or close; `Write` appends.
#[derive(Clone)]
struct Pipe {
    inner: PipeInner,
}

impl Pipe {
    fn new() -> Self {
        Pipe {
            inner: Arc::new((Mutex::new((VecDeque::new(), false)), Condvar::new())),
        }
    }
    fn close(&self) {
        let mut g = self.inner.0.lock().unwrap();
        g.1 = true;
        self.inner.1.notify_all();
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut g = self.inner.0.lock().unwrap();
        g.0.extend(buf.iter().copied());
        self.inner.1.notify_all();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut g = self.inner.0.lock().unwrap();
        loop {
            if !g.0.is_empty() {
                let n = g.0.len().min(buf.len());
                for slot in buf.iter_mut().take(n) {
                    *slot = g.0.pop_front().unwrap();
                }
                return Ok(n);
            }
            if g.1 {
                return Ok(0); // EOF
            }
            g = self.inner.1.wait(g).unwrap();
        }
    }
}

fn frame(msg: serde_json::Value) -> Vec<u8> {
    let body = serde_json::to_vec(&msg).unwrap();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(&body);
    out
}

/// Read framed messages from `pipe` until `count` are collected.
fn read_n(pipe: &Pipe, count: usize) -> Vec<serde_json::Value> {
    let mut reader = BufReader::new(pipe.clone());
    let mut out = Vec::new();
    while out.len() < count {
        match wren_dap::codec::read_message(&mut reader).unwrap() {
            Some(v) => out.push(v),
            None => break,
        }
    }
    out
}

mod same;

mod c_vm {
    const VM: wren_dap::VmKind = wren_dap::VmKind::C;
    include!("tests.rs");
}

mod rust_vm {
    const VM: wren_dap::VmKind = wren_dap::VmKind::Rust;
    include!("tests.rs");
}
