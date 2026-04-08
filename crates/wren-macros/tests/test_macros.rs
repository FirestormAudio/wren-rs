//! Compile-pass and compile-fail tests for wren-macros proc macros.
//!
//! Uses `trybuild` to verify that the macros produce valid code and
//! produce helpful errors for invalid input.

#[test]
fn test_macro_compile_pass() {
    let t = trybuild::TestCases::new();
    t.pass("tests/pass/*.rs");
}

#[test]
fn test_macro_compile_fail() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/fail/*.rs");
}
