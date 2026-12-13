/*!
Small shared helpers
*/
use std::io::{self, Write};
use std::path::Path;

use percent_encoding::{percent_encode, NON_ALPHANUMERIC};

use crate::errors::*;

/// Percent encode a string
pub(crate) fn encode(s: &str) -> String {
    percent_encode(s.as_bytes(), NON_ALPHANUMERIC).to_string()
}

/// Write the provided bytes to the specified path
pub(crate) fn write_to_path(path: &Path, content: &[u8]) -> Result<()> {
    std::fs::write(path, content)?;
    Ok(())
}

/// Print and flush stdout, for partial-line progress output
pub(crate) fn print_flush(s: &str) {
    print!("{}", s);
    let _ = io::stdout().flush();
}
