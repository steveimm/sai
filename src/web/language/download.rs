use std::env::consts::{ARCH, OS};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use aws_lc_rs::digest::{self, Algorithm, SHA256, SHA512};
use base64::prelude::{BASE64_STANDARD, Engine};
use flate2::read::MultiGzDecoder;
use reqwest::{Client, Response};
use serde_json::Value;
use tar::{Archive, EntryType};
use zip::ZipArchive;

use crate::http;

/// How long a server can send nothing.
const MAX_SILENCE: Duration = Duration::from_secs(30);
/// More than any of these programs needs.
const MAX_SIZE: u64 = 1 << 30;

/// Where the official program of a language server comes from. In these texts, `{system}` and `{version}` stand for what they name.
pub struct Download {
    pub source: Source,
    pub file: &'static str,
    /// What the source calls each system and processor. The others have no program.
    pub systems: &'static [(&'static str, &'static str, &'static str)],
    /// Its place below the only folder at the top of the archive.
    pub program: &'static str,
}

pub enum Source {
    /// The releases of a repository.
    GitHub(&'static str),
    /// A package of the npm registry.
    Npm(&'static str),
}

/// The latest version of a program for this system.
pub struct Release {
    pub version: String,
    address: String,
    algorithm: &'static Algorithm,
    checksum: Vec<u8>,
}

/// Nothing comes over a connection that others can change, also after a redirect.
static CLIENT: LazyLock<Client> = LazyLock::new(|| {
    // The checksum is that of the file as it is, so nothing may be unpacked on the way.
    http::build(|builder| builder.https_only(test_server().is_none()).no_gzip().read_timeout(MAX_SILENCE))
});

/// In debug builds, a server of a test can take the place of the real ones.
fn test_server() -> Option<String> {
    if cfg!(debug_assertions) { std::env::var("SAI_TEST_DOWNLOADS").ok() } else { None }
}

fn address(host: &str, path: &str) -> String {
    format!("{}/{path}", test_server().unwrap_or_else(|| format!("https://{host}")))
}

async fn get(address: &str) -> Result<Response> {
    let response = CLIENT.get(address).send().await.map_err(|error| anyhow!(http::describe(&error)))?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let server = response.url().host_str().unwrap_or_default().to_string();
    let body = response.text().await.unwrap_or_default();
    bail!("{server}: {}", http::error_text(Some(status.as_u16()), &body, 300))
}

impl Download {
    fn system(&self) -> Option<&'static str> {
        self.systems.iter().find(|(system, processor, _)| (*system, *processor) == (OS, ARCH)).map(|(_, _, name)| *name)
    }

    pub fn is_for_this_system(&self) -> bool {
        self.system().is_some()
    }

    /// Asks for the latest version. All addresses are made here, so no answer can lead to another place.
    pub async fn latest(&self) -> Result<Release> {
        let system = self.system().context("There is no download for this system.")?;
        let question = match self.source {
            Source::GitHub(repository) => address("api.github.com", &format!("repos/{repository}/releases/latest")),
            Source::Npm(package) => address("registry.npmjs.org", &format!("{}/latest", package.replace("{system}", system))),
        };
        let answer = get(&question).await?.json().await.map_err(|error| anyhow!(http::describe(&error)))?;
        self.read(&answer, system)
    }

    fn read(&self, answer: &Value, system: &str) -> Result<Release> {
        let name = if matches!(self.source, Source::GitHub(_)) { "tag_name" } else { "version" };
        // It gets a part of an address and the name of a folder.
        let is_allowed = |c: char| c.is_ascii_alphanumeric() || ".-+".contains(c);
        let is_plain = |version: &&str| version.starts_with(char::is_alphanumeric) && version.chars().all(is_allowed);
        let version = answer[name].as_str().filter(is_plain).context("The answer about the latest version has none.")?;
        let file = self.file.replace("{system}", system).replace("{version}", version);

        let (address, algorithm, checksum) = match self.source {
            Source::GitHub(repository) => {
                let asset = answer["assets"].as_array().into_iter().flatten().find(|asset| asset["name"] == file.as_str());
                let asset = asset.with_context(|| format!("The release {version} has no {file}."))?;
                let checksum = asset["digest"].as_str().and_then(|digest| read_hex(digest.strip_prefix("sha256:")?));
                (address("github.com", &format!("{repository}/releases/download/{version}/{file}")), &SHA256, checksum)
            }
            Source::Npm(package) => {
                let checksums = answer["dist"]["integrity"].as_str().unwrap_or_default().split_whitespace();
                let checksum =
                    checksums.filter_map(|checksum| checksum.strip_prefix("sha512-")).find_map(|text| BASE64_STANDARD.decode(text).ok());
                (address("registry.npmjs.org", &format!("{}/-/{file}", package.replace("{system}", system))), &SHA512, checksum)
            }
        };
        let checksum = checksum.filter(|checksum| checksum.len() == algorithm.output_len());
        let checksum = checksum.with_context(|| format!("There is no checksum for {file}, so it was not downloaded."))?;
        Ok(Release { version: version.into(), address, algorithm, checksum })
    }

    /// Unpacks what `Release::save` has checked into an empty folder.
    pub fn unpack(&self, archive: File, folder: &Path) -> Result<()> {
        match self.file {
            file if file.ends_with(".zip") => unpack_zip(archive, folder),
            file if file.ends_with(".tar.gz") || file.ends_with(".tgz") => unpack_tar(archive, folder),
            // Only the program.
            _ => write(folder, Path::new(self.program), true, &mut MultiGzDecoder::new(archive)),
        }
    }
}

fn read_hex(text: &str) -> Option<Vec<u8>> {
    let is_hex = text.len().is_multiple_of(2) && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    text.as_bytes().chunks(2).filter(|_| is_hex).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
}

fn unpack_zip(archive: File, folder: &Path) -> Result<()> {
    let mut archive = ZipArchive::new(archive)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let path = entry.name()?.into_owned();
        ensure!(!entry.is_symlink(), "{path} in the archive is not a file.");
        if !entry.is_dir() {
            let can_run = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0);
            write(folder, below_top(Path::new(&path))?, can_run, &mut entry)?;
        }
    }
    Ok(())
}

fn unpack_tar(archive: File, folder: &Path) -> Result<()> {
    for entry in Archive::new(MultiGzDecoder::new(archive)).entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        match entry.header().entry_type() {
            EntryType::Directory | EntryType::XGlobalHeader => {}
            EntryType::Regular => {
                let can_run = entry.header().mode()? & 0o111 != 0;
                write(folder, below_top(&path)?, can_run, &mut entry)?;
            }
            _ => bail!("{} in the archive is not a file.", path.display()),
        }
    }
    Ok(())
}

/// The path of a file without the folder at the top. One that could lead out of the archive is an error.
fn below_top(path: &Path) -> Result<&Path> {
    let mut parts = path.components();
    let is_inside = path.components().all(|part| matches!(part, Component::Normal(_)));
    parts.next();
    let path = Some(parts.as_path()).filter(|rest| is_inside && !rest.as_os_str().is_empty());
    path.context("The archive has a file at a place that is not allowed.")
}

/// The folder has no links, because none is ever unpacked, so the file cannot be anywhere else.
fn write(folder: &Path, path: &Path, can_run: bool, content: &mut impl Read) -> Result<()> {
    let place = folder.join(path);
    let mut write = || {
        place.parent().map_or(Ok(()), fs::create_dir_all)?;
        let mode = if can_run { 0o755 } else { 0o644 };
        io::copy(content, &mut File::options().write(true).create_new(true).mode(mode).open(&place)?)
    };
    write().map(drop).with_context(|| format!("Cannot unpack {}", path.display()))
}

fn describe_break(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() { anyhow!(http::describe(&error)) } else { anyhow!("The download has ended too early.") }
}

impl Release {
    /// Downloads the archive. An error means that the file cannot be used. `tell` gets how much has arrived, and of how much.
    pub async fn save(&self, file: &mut File, tell: impl Fn(u64, Option<u64>)) -> Result<()> {
        let mut response = get(&self.address).await?;
        let size = response.content_length();
        let (mut digest, mut done) = (digest::Context::new(self.algorithm), 0);
        while let Some(part) = response.chunk().await.map_err(describe_break)? {
            done += part.len() as u64;
            ensure!(done <= MAX_SIZE, "The download is larger than 1 GB.");
            digest.update(&part);
            file.write_all(&part).context("Cannot save the download")?;
            tell(done, size);
        }
        ensure!(digest.finish().as_ref() == self.checksum, "The checksum of the download is wrong, so it was not installed.");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use flate2::{Compression, write::GzEncoder};
    use serde_json::json;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;
    use crate::files::TemporaryFolder;

    const TAR: Download = Download { source: Source::GitHub("owner/name"), file: "{system}.tar.gz", systems: &[], program: "bin/name" };
    const ZIP: Download = Download { file: "{system}-{version}.zip", ..TAR };
    const NPM: Download = Download { source: Source::Npm("@owner/name-{system}"), file: "name-{system}-{version}.tgz", ..TAR };

    /// The name goes into the archive as it is.
    fn tar(name: &str, kind: EntryType) -> Vec<u8> {
        let mut header = tar::Header::new_gnu();
        header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(0o755);
        header.set_size(if kind == EntryType::Regular { 4 } else { 0 });
        header.set_link_name("/etc").unwrap();
        header.set_cksum();
        let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        archive.append(&header, if kind == EntryType::Regular { &b"text"[..] } else { b"" }).unwrap();
        archive.into_inner().unwrap().finish().unwrap()
    }

    fn zip(name: &str, is_link: bool) -> Vec<u8> {
        let mut archive = ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().unix_permissions(0o755);
        if is_link {
            archive.add_symlink(name, "/etc", options).unwrap();
        } else {
            archive.start_file(name, options).unwrap();
            archive.write_all(b"text").unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    #[test]
    fn nothing_in_an_archive_leads_out_of_its_folder() {
        let root = TemporaryFolder::new(&std::env::temp_dir()).unwrap();
        let folder = root.path().join("a/b");
        let unpack = |download: &Download, archive: Vec<u8>| {
            let _ = fs::remove_dir_all(root.path().join("a"));
            fs::create_dir_all(&folder).unwrap();
            fs::write(root.path().join("archive"), archive).unwrap();
            download.unpack(File::open(root.path().join("archive")).unwrap(), &folder)
        };
        for name in ["top/../../out", "../out", "/tmp/sai-out/out", "top/a/../../../out", "top", "top/.."] {
            assert!(unpack(&TAR, tar(name, EntryType::Regular)).is_err(), "{name}");
            assert!(unpack(&ZIP, zip(name, false)).is_err(), "{name}");
            let entries = fs::read_dir(&folder).unwrap().count() + fs::read_dir(root.path().join("a")).unwrap().count();
            assert_eq!(entries, 1, "{name}");
        }
        for kind in [EntryType::Symlink, EntryType::Link, EntryType::Fifo] {
            assert!(unpack(&TAR, tar("top/bin", kind)).is_err());
        }
        assert!(unpack(&ZIP, zip("top/bin", true)).is_err());

        for (download, archive) in [(TAR, tar("top/bin/name", EntryType::Regular)), (ZIP, zip("top/bin/name", false))] {
            unpack(&download, archive).unwrap();
            let program = folder.join("bin/name");
            assert_eq!(fs::read(&program).unwrap(), b"text");
            assert_eq!(program.metadata().unwrap().permissions().mode() & 0o111, 0o111);
        }
    }

    #[test]
    fn the_answer_decides_only_about_the_version_and_the_checksum() {
        let github = |version: &str, digest: &str| {
            let asset = json!({ "name": format!("linux-{version}.zip"), "digest": digest, "browser_download_url": "http://other" });
            ZIP.read(&json!({ "tag_name": version, "assets": [{ "name": "other" }, asset] }), "linux")
        };
        let checksum = format!("sha256:{}", "0f".repeat(32));
        let release = github("1.2.0", &checksum).unwrap();
        assert_eq!(release.address, "https://github.com/owner/name/releases/download/1.2.0/linux-1.2.0.zip");
        assert_eq!(release.checksum, [15; 32]);
        for version in ["", ".", "..", "../1", "1/2", "1?a", "1_2", "-1", "1 2"] {
            assert!(github(version, &checksum).is_err(), "{version}");
        }
        for checksum in ["", "sha256:", "sha256:0f", "md5:0f", &checksum[..70], &checksum.replace("0f", "xy")] {
            assert!(github("1", checksum).is_err(), "{checksum}");
        }

        let npm = |integrity: String| {
            NPM.read(&json!({ "version": "7.0.1", "dist": { "integrity": integrity, "tarball": "http://other" } }), "linux-x64")
        };
        let release = npm(format!("sha1-aa== sha512-{}", BASE64_STANDARD.encode([7; 64]))).unwrap();
        assert_eq!(release.address, "https://registry.npmjs.org/@owner/name-linux-x64/-/name-linux-x64-7.0.1.tgz");
        assert_eq!(release.checksum, [7; 64]);
        assert!(npm("sha1-aa==".into()).is_err());
    }
}
