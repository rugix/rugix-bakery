//! Verified and cached downloads of source files.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reportify::{bail, whatever, Report, ResultExt};
use reqwest::blocking::{Client, Response};
use reqwest::StatusCode;
use url::Url;

use crate::config::inputs::InputKind;
use crate::inputs::{helper, Store};
use crate::{BakeryError, BakeryResult};

use super::control::join_url;

/// Attempts to download a file before giving up on a failing server.
const ATTEMPTS: u32 = 5;

/// A file with a known digest.
#[derive(Clone)]
pub struct RemoteFile {
    pub name: String,
    pub url: Url,
    /// Lowercase hexadecimal digest.
    pub sha256: String,
}

impl RemoteFile {
    /// Describe a file in a remote directory.
    pub fn new(directory: &Url, name: &str, sha256: &str) -> BakeryResult<Self> {
        let url = join_url(directory, name)?;
        Self::with_url(name, url, sha256)
    }

    /// Describe a file whose URL does not end with its name.
    pub fn with_url(name: &str, url: Url, sha256: &str) -> BakeryResult<Self> {
        // Both values originate from remote indexes and become path components.
        if name.is_empty() || name.starts_with('.') || name.contains('/') {
            bail!("invalid source file name {name:?}");
        }
        let sha256 = sha256.to_ascii_lowercase();
        if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            bail!("invalid SHA-256 digest of source file {name:?}");
        }
        Ok(Self {
            name: name.to_owned(),
            url,
            sha256,
        })
    }

    fn matches(&self, path: &Path) -> BakeryResult<bool> {
        Ok(hex::encode(super::super::file_digest(path)?) == self.sha256)
    }
}

/// Format a URL without its credentials, which must not end up in archives or logs.
pub fn public_url(url: &Url) -> String {
    let mut url = url.clone();
    // These only fail for URLs that cannot have credentials.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.into()
}

/// Remove the credentials and queries of all URLs in an error message.
pub fn redact_urls(message: &str) -> String {
    message
        .split_inclusive(char::is_whitespace)
        .map(|word| {
            let Some((scheme, rest)) = word.split_once("://") else {
                return word.to_owned();
            };
            let url = rest.trim_end();
            let whitespace = &rest[url.len()..];
            let authority = url.split('/').next().unwrap_or_default();
            let start = authority.rfind('@').map_or(0, |index| index + 1);
            let public = url[start..].split('?').next().unwrap_or_default();
            format!("{scheme}://{public}{whitespace}")
        })
        .collect()
}

/// HTTP client with a cache of files by digest.
pub struct Downloader {
    /// Client for files with known digests.
    client: Client,
    /// Client for documents that only their transport authenticates.
    https_client: Client,
    cache: PathBuf,
    inputs: Option<Store>,
}

impl Downloader {
    pub fn new() -> BakeryResult<Self> {
        let cache = std::env::var_os("RUGIX_CACHE_DIR")
            .map(PathBuf::from)
            .ok_or_else(|| whatever!("the rule has no cache directory"))?
            .join("sources");
        fs::create_dir_all(&cache).whatever("unable to create source cache")?;
        let client = |https_only| {
            Client::builder()
                .https_only(https_only)
                // Some servers declare compressed tarballs as encoded responses.
                .no_gzip()
                .no_deflate()
                .connect_timeout(Duration::from_secs(30))
                .timeout(Duration::from_secs(60 * 60))
                .build()
                .whatever("unable to create HTTP client")
        };
        Ok(Self {
            client: client(false)?,
            https_client: client(true)?,
            cache,
            inputs: std::env::var_os("RUGIX_INPUTS").map(|path| Store(path.into())),
        })
    }

    /// Request a document over HTTPS. Returns `None` if it does not exist.
    pub fn get(&self, url: &Url) -> BakeryResult<Option<Vec<u8>>> {
        let Some(store) = &self.inputs else {
            return self.document(url);
        };
        // Debian's snapshot API requires this fixed query to return filenames.
        let mut endpoint = url.clone();
        if endpoint.host_str() == Some("snapshot.debian.org")
            && endpoint.query() == Some("fileinfo=1")
        {
            endpoint.set_query(None);
        }
        helper::validate_lockable_url(endpoint.as_str())?;
        let entry = store.resolve("source-index", InputKind::File, url.as_str(), |_, path| {
            if let Some(bytes) = self.document(url)? {
                fs::write(path, bytes).whatever("unable to retain source index")?;
                Ok(None)
            } else {
                Ok(Some("404".into()))
            }
        })?;
        match entry.value.as_deref() {
            Some("404") => return Ok(None),
            Some(_) => reportify::bail!("invalid locked source index for {url}"),
            None => (),
        }
        Ok(Some(
            fs::read(store.file(&entry)?).whatever("unable to read locked index")?,
        ))
    }

    fn document(&self, url: &Url) -> BakeryResult<Option<Vec<u8>>> {
        retry(&self.https_client, url, |response| {
            Ok(response.bytes().map_err(network_error)?.to_vec())
        })
    }

    /// Download a file unless it is cached and return its verified path in the cache.
    pub fn fetch(&self, file: &RemoteFile) -> BakeryResult<PathBuf> {
        let Some(store) = &self.inputs else {
            return self.download(file);
        };
        helper::validate_lockable_url(file.url.as_str())?;
        let entry = store.resolve("source", InputKind::File, file.url.as_str(), |_, path| {
            fs::copy(self.download(file)?, path).whatever("unable to retain source")?;
            Ok(None)
        })?;
        if entry.sha256.as_deref() != Some(&file.sha256) {
            bail!("source digest does not match the index");
        }
        store.file(&entry)
    }

    fn download(&self, file: &RemoteFile) -> BakeryResult<PathBuf> {
        let cached = self.cache.join(&file.sha256);
        if cached.exists() && file.matches(&cached)? {
            return Ok(cached);
        }
        let url = public_url(&file.url);
        let download = retry(&self.client, &file.url, |mut response| {
            let mut download = tempfile::NamedTempFile::new_in(&self.cache)
                .whatever("unable to create source download")?;
            response.copy_to(&mut download).map_err(network_error)?;
            Ok(download)
        })?
        .ok_or_else(|| whatever!("source file {url} does not exist"))?;
        if !file.matches(download.path())? {
            bail!(
                "source file {url} does not have SHA-256 digest {}",
                file.sha256
            );
        }
        download
            .persist(&cached)
            .whatever("unable to cache source file")?;
        Ok(cached)
    }
}

/// Repeat a request until it succeeds or repeating it cannot help.
fn retry<T>(
    client: &Client,
    url: &Url,
    read: impl Fn(Response) -> BakeryResult<T>,
) -> BakeryResult<Option<T>> {
    let mut attempt = 1;
    loop {
        let mut permanent = false;
        let result = match client.get(url.clone()).send() {
            Ok(response) if response.status() == StatusCode::NOT_FOUND => return Ok(None),
            Ok(response) if response.status().is_success() => read(response),
            Ok(response) => {
                let status = response.status();
                permanent = status.is_client_error() && status != StatusCode::TOO_MANY_REQUESTS;
                Err(whatever!("server responded with {status}"))
            }
            Err(error) => Err(network_error(error)),
        };
        let url = public_url(url);
        match result {
            Ok(value) => return Ok(Some(value)),
            Err(error) if permanent || attempt == ATTEMPTS => {
                return Err(error).whatever_with(|_| format!("unable to download {url}"));
            }
            Err(error) => {
                tracing::warn!(url, attempt, ?error, "download failed, retrying");
                std::thread::sleep(Duration::from_secs(1 << attempt));
                attempt += 1;
            }
        }
    }
}

/// Describe a network error without the secrets of URLs, including those of redirects.
fn network_error(error: reqwest::Error) -> Report<BakeryError> {
    let error = error.without_url();
    let mut description = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        description.push_str(&format!(": {error}"));
        source = error.source();
    }
    whatever!("{}", redact_urls(&description))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only secrets disappear, also with several URLs and `@` or `?` in other places.
    #[test]
    fn redact_credentials() {
        assert_eq!(
            redact_urls(
                "http://user:p@ss@host/a@b\ntor+https://token@host (https://host/a?b=c://d&e) x@y?"
            ),
            "http://host/a@b\ntor+https://host (https://host/a x@y?"
        );
    }
}
