/*!
The `embed_migrations!` macro for `migrant_lib`.

Use it as `migrant_lib::embed_migrations!` with `migrant_lib`'s `embed` feature;
the expansion names `::migrant_lib` items. See that macro's documentation.
*/
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use proc_macro::TokenStream;
use quote::quote;
use syn::{parse_macro_input, LitStr};

/// Embed a directory of `migrant` CLI migrations at compile time.
///
/// Takes a directory relative to the calling crate's `Cargo.toml` and expands
/// to a `Vec<Box<dyn Migratable>>` of `EmbeddedMigration`s, one per migration
/// directory (`<14-digit timestamp>_<name>` holding an `up.sql` and an optional
/// `down.sql`, at any depth), ordered by tag like `discover_migrations`. The SQL
/// is embedded with `include_str!`, and `-- migrant:no-transaction` and
/// `-- migrant:repeatable` directives in it apply as they do for files read at
/// runtime. A missing directory, a misnamed migration directory, or a missing
/// `up.sql` is a compile error.
///
/// ```rust,ignore
/// let config = migrant_lib::Config::with_settings(settings)
///     .use_migrations(&migrant_lib::embed_migrations!("migrations"))?;
/// ```
///
/// Editing an embedded file rebuilds the crate, but adding a migration
/// directory does not. Add a build script so it does:
///
/// ```rust,ignore
/// // build.rs
/// fn main() {
///     println!("cargo:rerun-if-changed=migrations");
/// }
/// ```
#[proc_macro]
pub fn embed_migrations(input: TokenStream) -> TokenStream {
    let dir = parse_macro_input!(input as LitStr);
    let Some(manifest_dir) = std::env::var_os("CARGO_MANIFEST_DIR") else {
        return error(
            &dir,
            "`CARGO_MANIFEST_DIR` is not set; build with cargo".into(),
        );
    };
    let root = PathBuf::from(manifest_dir).join(dir.value());
    let found = match scan(&root) {
        Ok(found) => found,
        Err(msg) => return error(&dir, msg),
    };
    let migrations = found.iter().map(|m| {
        let tag = &m.tag;
        let up = &m.up;
        let down = m
            .down
            .as_ref()
            .map(|down| quote!(.down(::core::include_str!(#down))));
        quote! {
            ::migrant_lib::EmbeddedMigration::with_tag(#tag)
                .up(::core::include_str!(#up))
                #down
                .boxed()
        }
    });
    quote! {{
        let migrations: ::std::vec::Vec<::std::boxed::Box<dyn ::migrant_lib::Migratable>> =
            ::std::vec![#(#migrations),*];
        migrations
    }}
    .into()
}

fn error(dir: &LitStr, msg: String) -> TokenStream {
    syn::Error::new(dir.span(), msg).to_compile_error().into()
}

/// One migration directory: its tag and absolute file paths
#[derive(Debug, PartialEq)]
struct Found {
    tag: String,
    up: String,
    down: Option<String>,
}

/// Find the migrations under `root` the way `migrant_lib::discover_migrations`
/// does: every directory holding `.sql` files is a migration named
/// `<14-digit timestamp>_<name>` with an `up.sql` and an optional `down.sql`.
/// Sorted by tag, which is chronological.
fn scan(root: &Path) -> Result<Vec<Found>, String> {
    if !root.is_dir() {
        return Err(format!(
            "migration directory `{}` does not exist",
            root.display()
        ));
    }
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries =
            fs::read_dir(&dir).map_err(|e| format!("cannot read `{}`: {}", dir.display(), e))?;
        let mut up = None;
        let mut down = None;
        let mut has_sql = false;
        for entry in entries {
            let path = entry
                .map_err(|e| format!("cannot read `{}`: {}", dir.display(), e))?
                .path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension() == Some(OsStr::new("sql")) {
                has_sql = true;
                match path.file_stem().and_then(OsStr::to_str) {
                    Some("up") => up = Some(path),
                    Some("down") => down = Some(path),
                    _ => {}
                }
            }
        }
        if !has_sql {
            continue;
        }
        let tag = dir
            .file_name()
            .and_then(OsStr::to_str)
            .filter(|name| is_valid_full_tag(name))
            .ok_or_else(|| {
                format!(
                    "migration directory `{}` must be named `[0-9]{{14}}_[a-z0-9_-]+`",
                    dir.display()
                )
            })?
            .to_owned();
        let up =
            up.ok_or_else(|| format!("migration directory `{}` has no up.sql", dir.display()))?;
        found.push(Found {
            tag,
            up: utf8(up)?,
            down: down.map(utf8).transpose()?,
        });
    }
    found.sort_by(|a, b| a.tag.cmp(&b.tag));
    if let Some(dup) = found.windows(2).find(|w| w[0].tag == w[1].tag) {
        return Err(format!(
            "migration tag `{}` is used by more than one directory",
            dup[0].tag
        ));
    }
    Ok(found)
}

fn utf8(path: PathBuf) -> Result<String, String> {
    path.into_os_string().into_string().map_err(|p| {
        format!(
            "migration path `{}` is not valid UTF-8",
            Path::new(&p).display()
        )
    })
}

/// `[0-9]{14}_[a-z0-9_-]+`, as `migrant_lib` validates a full tag
fn is_valid_full_tag(tag: &str) -> bool {
    match tag.split_once('_') {
        Some((stamp, name)) => {
            stamp.len() == 14
                && stamp.bytes().all(|b| b.is_ascii_digit())
                && !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, contents: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn scan_finds_nested_migrations_in_tag_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "20240102000000_second/up.sql", "select 2;");
        write(root, "20240102000000_second/down.sql", "select -2;");
        write(root, "nested/20240101000000_first/up.sql", "select 1;");
        write(
            root,
            "20240103000000_seed_roles/up.sql",
            "-- migrant:repeatable",
        );
        write(root, "20240103000000_seed_roles/notes.sql", "ignored");
        write(root, "README.md", "not a migration");

        let found = scan(root).unwrap();
        let tags: Vec<&str> = found.iter().map(|f| f.tag.as_str()).collect();
        assert_eq!(
            tags,
            [
                "20240101000000_first",
                "20240102000000_second",
                "20240103000000_seed_roles"
            ]
        );
        assert!(found[0].up.ends_with("up.sql"));
        assert_eq!(found[0].down, None);
        assert!(found[1].down.as_deref().unwrap().ends_with("down.sql"));
        assert!(Path::new(&found[1].up).is_absolute());
    }

    #[test]
    fn scan_rejects_bad_layouts() {
        let dir = tempfile::tempdir().unwrap();
        let err = scan(&dir.path().join("missing")).unwrap_err();
        assert!(err.contains("does not exist"), "{err}");

        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "create-users/up.sql", "select 1;");
        let err = scan(dir.path()).unwrap_err();
        assert!(err.contains("must be named"), "{err}");

        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "20240101000000_first/down.sql", "select 1;");
        let err = scan(dir.path()).unwrap_err();
        assert!(err.contains("has no up.sql"), "{err}");

        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a/20240101000000_first/up.sql", "select 1;");
        write(dir.path(), "b/20240101000000_first/up.sql", "select 1;");
        let err = scan(dir.path()).unwrap_err();
        assert!(err.contains("more than one directory"), "{err}");
    }

    #[test]
    fn scan_accepts_an_empty_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(scan(dir.path()).unwrap(), []);
    }
}
