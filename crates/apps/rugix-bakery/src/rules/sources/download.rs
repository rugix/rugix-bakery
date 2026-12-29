//! Verified and cached downloads of source files.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reportify::{bail, whatever, ResultExt};
use reqwest::blocking::{Client, Response};
use reqwest::StatusCode;
use url::Url;

use crate::BakeryResult;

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

/// HTTP client with a cache of files by digest.
pub struct Downloader {
    /// Client for files with known digests.
    client: Client,
    /// Client for documents that only their transport authenticates.
    https_client: Client,
    cache: PathBuf,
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
        })
    }

    /// Request a document over HTTPS. Returns `None` if it does not exist.
    pub fn get(&self, url: &Url) -> BakeryResult<Option<Vec<u8>>> {
        retry(&self.https_client, url, |response| {
            Ok(response
                .bytes()
                .whatever("unable to read HTTP response")?
                .to_vec())
        })
    }

    /// Place a verified file at the destination and return its size.
    pub fn fetch(&self, file: &RemoteFile, destination: &Path) -> BakeryResult<u64> {
        let cached = self
            .cache(file)?
            .ok_or_else(|| whatever!("source file {} does not exist", public_url(&file.url)))?;
        let mut source = File::open(cached).whatever("unable to open cached source file")?;
        let mut target = File::create_new(destination).whatever("unable to create source file")?;
        std::io::copy(&mut source, &mut target).whatever("unable to copy source file")
    }

    /// Verify and cache a file. Returns `None` if it does not exist.
    pub fn cache(&self, file: &RemoteFile) -> BakeryResult<Option<PathBuf>> {
        let cached = self.cache.join(&file.sha256);
        if cached.exists() && file.matches(&cached)? {
            return Ok(Some(cached));
        }
        let download = retry(&self.client, &file.url, |mut response| {
            let mut download = tempfile::NamedTempFile::new_in(&self.cache)
                .whatever("unable to create source download")?;
            response
                .copy_to(&mut download)
                .whatever("unable to download source file")?;
            Ok(download)
        })?;
        let Some(download) = download else {
            return Ok(None);
        };
        if !file.matches(download.path())? {
            bail!(
                "source file {} does not have SHA-256 digest {}",
                public_url(&file.url),
                file.sha256
            );
        }
        download
            .persist(&cached)
            .whatever("unable to cache source file")?;
        Ok(Some(cached))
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
            Err(error) => Err(error).whatever("unable to send HTTP request"),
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
