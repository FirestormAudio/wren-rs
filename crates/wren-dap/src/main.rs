use std::io::{stdin, stdout, BufReader};

fn main() {
    let reader = BufReader::new(stdin().lock());
    wren_dap::server::run(reader, stdout());
}
