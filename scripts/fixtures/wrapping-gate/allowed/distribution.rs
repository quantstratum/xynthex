// Same directory as the allowlisted hash.rs, but not listed: the line after
// the marker is rejected.
// reject (next line)
fn scale(x: u64) -> u64 { x.wrapping_shl(3) }
