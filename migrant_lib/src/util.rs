/*!
Small shared helpers
*/
use std::path::Path;

use percent_encoding::{percent_encode, AsciiSet, NON_ALPHANUMERIC};

use crate::errors::*;

/// What RFC 3986 reserves in a URL, and everything that is not ASCII
const RESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Percent encode a component of a URL
pub(crate) fn encode(s: &str) -> String {
    percent_encode(s.as_bytes(), RESERVED).to_string()
}

/// Write the provided bytes to the specified path
pub(crate) fn write_to_path(path: &Path, content: &[u8]) -> Result<()> {
    std::fs::write(path, content)?;
    Ok(())
}
