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

/// Set the query of `url`. A space is `%20`, since `+` means one only to some
/// readers: the mysql driver, but not the postgres one or `psql`.
pub(crate) fn set_params<K: AsRef<str>, V: AsRef<str>>(
    url: &mut url::Url,
    params: impl IntoIterator<Item = (K, V)>,
) {
    let params = params.into_iter();
    let params = params.map(|(k, v)| format!("{}={}", encode(k.as_ref()), encode(v.as_ref())));
    let query = params.collect::<Vec<_>>().join("&");
    url.set_query(Some(query.as_str()).filter(|query| !query.is_empty()));
}

/// `error` with what failed and the path, which `std` leaves out
pub(crate) fn at_path(error: std::io::Error, what: &str, path: &Path) -> std::io::Error {
    let message = format!("cannot {} {}: {}", what, path.display(), error);
    std::io::Error::new(error.kind(), message)
}

/// Write the provided bytes to the specified path
pub(crate) fn write_to_path(path: &Path, content: &[u8]) -> Result<()> {
    Ok(std::fs::write(path, content).map_err(|e| at_path(e, "write", path))?)
}

/// Read the text file at `path`
pub(crate) fn read_from_path(path: &Path) -> std::io::Result<String> {
    std::fs::read_to_string(path).map_err(|e| at_path(e, "read", path))
}
