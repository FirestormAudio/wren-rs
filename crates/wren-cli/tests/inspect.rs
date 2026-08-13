// The inspect server binds a TCP port and waits for a client; this test only
// verifies the flag parser selects an inspect port (the full editor flow is
// covered by wren-dap's attach_over_tcp e2e).
#[test]
fn inspect_flag_parses_port() {
    assert_eq!(
        wren_cli::parse_inspect(&["wren".into(), "--inspect=5005".into(), "x.wren".into()]),
        Some(5005)
    );
    assert_eq!(
        wren_cli::parse_inspect(&["wren".into(), "--inspect".into(), "x.wren".into()]),
        Some(4711)
    );
    assert_eq!(
        wren_cli::parse_inspect(&["wren".into(), "x.wren".into()]),
        None
    );
    // A malformed port falls back to the default rather than panicking.
    assert_eq!(
        wren_cli::parse_inspect(&["wren".into(), "--inspect=nope".into(), "x.wren".into()]),
        Some(4711)
    );
}
