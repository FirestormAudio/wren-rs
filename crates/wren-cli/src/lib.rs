/// Parse an `--inspect` / `--inspect=PORT` flag from argv. Returns the port to
/// listen on (default 4711) when present, else None.
pub fn parse_inspect(args: &[String]) -> Option<u16> {
    for a in args.iter().skip(1) {
        if a == "--inspect" {
            return Some(4711);
        }
        if let Some(rest) = a.strip_prefix("--inspect=") {
            return rest.parse().ok().or(Some(4711));
        }
    }
    None
}
