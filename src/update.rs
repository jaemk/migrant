//! `self update`: replace the running binary with the latest GitHub release.

use self_update::backends::github;
use self_update::version::bump_is_greater;

use crate::Result;

const REPO_OWNER: &str = "jaemk";
const REPO_NAME: &str = "migrant";
const API_URL: &str = "https://api.github.com";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// CLI release tags are prefixed (`cli-v<version>`) to distinguish them from
/// library releases (`lib-v<version>`), so the latest CLI release is resolved
/// here instead of relying on self_update's plain-semver tag handling.
const TAG_PREFIX: &str = "cli-v";

/// Where the binary is in a release archive: the release workflow packs a
/// directory named after the archive. `{{ version }}` is the release's tag.
const PATH_IN_ARCHIVE: &str = "migrant-{{ version }}-{{ target }}/{{ bin }}";

/// Find the release to update to among a set of release tags, returning the
/// version with the tag prefix stripped.
///
/// A prerelease is only considered when `current` is one itself.
///
/// GitHub releases are normally listed newest-first, but a backport (e.g.
/// `cli-v0.14.1`) published after a newer release (e.g. `cli-v0.15.0`) can
/// still appear first in the list. Rather than relying on list order, every
/// `cli-v*` entry is compared and the maximum is returned. Tags without the
/// prefix (such as `lib-v*` library releases) are ignored.
fn latest_cli_release<'a, I>(tags: I, current: &str) -> Result<Option<&'a str>>
where
    I: IntoIterator<Item = &'a str>,
{
    let is_prerelease = |version: &str| version.contains('-');
    let mut max: Option<&'a str> = None;
    for tag in tags {
        let Some(version) = tag.strip_prefix(TAG_PREFIX) else {
            continue;
        };
        if is_prerelease(version) && !is_prerelease(current) {
            continue;
        }
        max = Some(match max {
            Some(max) if !bump_is_greater(max, version)? => max,
            _ => version,
        });
    }
    Ok(max)
}

/// Update to the latest release
pub fn update(no_confirm: bool, quiet: bool) -> Result<()> {
    let mut builder = github::Update::configure();
    builder
        .no_confirm(no_confirm)
        .show_output(!quiet)
        .show_download_progress(!quiet);
    update_from(API_URL, APP_VERSION, &mut builder)
}

/// Update from the GitHub API at `api_url`, as if this were version `current`
fn update_from(api_url: &str, current: &str, builder: &mut github::UpdateBuilder) -> Result<()> {
    let releases = github::ReleaseList::configure()
        .repo_owner(REPO_OWNER)
        .repo_name(REPO_NAME)
        .with_url(api_url)
        .build()?
        .fetch()?;
    let Some(latest) = latest_cli_release(releases.iter().map(|r| r.version.as_str()), current)?
    else {
        println!("No `{}*` releases available", TAG_PREFIX);
        return Ok(());
    };
    if !bump_is_greater(current, latest)? {
        println!("Already up to date [v{}]!", current);
        return Ok(());
    }
    builder
        .repo_owner(REPO_OWNER)
        .repo_name(REPO_NAME)
        .with_url(api_url)
        .bin_name("migrant")
        .bin_path_in_archive(PATH_IN_ARCHIVE)
        .target_version_tag(&format!("{}{}", TAG_PREFIX, latest))
        .current_version(current)
        .build()?
        .update()?;
    println!("Updated to {}!", latest);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::env::consts::EXE_SUFFIX;
    use std::io::{BufRead, BufReader, Cursor, Write};
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn the_greatest_cli_release_is_picked_in_any_order() {
        for (tags, latest) in [
            // A backport published after the newer release can be listed first.
            (&["cli-v0.14.1", "cli-v0.15.0"][..], Some("0.15.0")),
            (&["cli-v0.15.0", "cli-v0.14.1"], Some("0.15.0")),
            (
                &["lib-v2.0.0", "cli-v0.14.0", "cli-v0.13.0"],
                Some("0.14.0"),
            ),
            (&["lib-v1.0.0", "v0.13.0"], None),
            (&[], None),
        ] {
            let found = latest_cli_release(tags.iter().copied(), "0.14.0").unwrap();
            assert_eq!(found, latest, "{tags:?}");
        }
    }

    #[test]
    fn a_prerelease_is_only_offered_to_a_prerelease() {
        let tags = ["cli-v1.1.0-rc.2", "cli-v1.1.0-rc.1", "cli-v1.0.1"];
        let latest = |current| latest_cli_release(tags, current).unwrap();
        assert_eq!(latest("1.0.0"), Some("1.0.1"));
        assert_eq!(latest("1.1.0-rc.1"), Some("1.1.0-rc.2"));
        assert_eq!(
            latest_cli_release(["cli-v1.0.0-rc.9", "cli-v1.0.0"], "1.0.0-rc.8").unwrap(),
            Some("1.0.0")
        );
    }

    /// A release archive holding `binary`, laid out as the release workflow
    /// does it
    fn archive(dir: &str, extension: &str, binary: &[u8]) -> Vec<u8> {
        let files = [
            (format!("{dir}/README.md"), &b"readme"[..]),
            (format!("{dir}/migrant{EXE_SUFFIX}"), binary),
        ];
        if extension == "zip" {
            let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
            for (path, content) in files {
                let options = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated);
                zip.start_file(path, options).unwrap();
                zip.write_all(content).unwrap();
            }
            return zip.finish().unwrap().into_inner();
        }
        let gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        for (path, content) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            tar.append_data(&mut header, path, content).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    /// Serve the parts of the GitHub API that an update to `tag` requests,
    /// returning its url
    fn serve_release(tag: &'static str, extension: &str, binary: &[u8]) -> String {
        let name = format!("migrant-{tag}-{}", self_update::get_target());
        let archive = archive(&name, extension, binary);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let release = serde_json::json!({
            "tag_name": tag,
            "created_at": "2026-01-01T00:00:00Z",
            "assets": [
                { "name": "SHA256SUMS", "url": format!("{url}/sums") },
                { "name": format!("{name}.{extension}"), "url": format!("{url}/archive") },
            ],
        });
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
                let path = request.split(' ').nth(1).unwrap();
                let body = match path.split('?').next().unwrap() {
                    "/repos/jaemk/migrant/releases" => {
                        serde_json::json!([release]).to_string().into_bytes()
                    }
                    "/archive" => archive.clone(),
                    path if path == format!("/repos/jaemk/migrant/releases/tags/{tag}") => {
                        release.to_string().into_bytes()
                    }
                    path => panic!("unexpected request: {path}"),
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        url
    }

    #[test]
    fn an_update_installs_the_binary_from_the_release_archive() {
        for extension in ["tar.gz", "zip"] {
            let url = serve_release("cli-v1.2.0", extension, b"new binary");
            // Next to the download, which is moved into place here instead of
            // replacing the running executable.
            let dir = tempfile::tempdir().unwrap();
            let installed = dir.path().join("installed");
            std::fs::write(&installed, "old binary").unwrap();
            let update_as = |current| {
                let mut builder = github::Update::configure();
                builder
                    .no_confirm(true)
                    .show_output(false)
                    .bin_install_path(&installed);
                update_from(&url, current, &mut builder).unwrap();
                std::fs::read_to_string(&installed).unwrap()
            };
            assert_eq!(update_as("1.2.0"), "old binary", "{extension}");
            assert_eq!(update_as("1.1.0"), "new binary", "{extension}");
        }
    }
}
