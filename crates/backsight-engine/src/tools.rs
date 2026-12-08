//! The video downloader's tools (ADR 0024): yt-dlp and Deno (which yt-dlp needs for YouTube),
//! fetched from their own GitHub releases on **Get the downloader**, each checked against its
//! release's SHA-256, kept in `%APPDATA%\Backsight\tools` and kept current by Backsight. A new
//! copy replaces the old one only once it runs.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// How often Backsight asks GitHub for newer tools, when the downloader is used.
const CHECK_EVERY_MS: u64 = 24 * 3_600_000;

/// One tool and where its releases are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    pub name: &'static str,
    repo: &'static str,
    /// The release file Backsight downloads.
    asset: &'static str,
    /// The release file with its SHA-256.
    sums: &'static str,
    /// The program, in the tools folder.
    pub exe: &'static str,
}

pub const YT_DLP: Tool =
    Tool { name: "yt-dlp", repo: "yt-dlp/yt-dlp", asset: "yt-dlp.exe", sums: "SHA2-256SUMS", exe: "yt-dlp.exe" };
pub const DENO: Tool = Tool {
    name: "Deno",
    repo: "denoland/deno",
    asset: "deno-x86_64-pc-windows-msvc.zip",
    sums: "deno-x86_64-pc-windows-msvc.zip.sha256sum",
    exe: "deno.exe",
};
pub const TOOLS: [Tool; 2] = [YT_DLP, DENO];

/// The tools' folder.
pub fn dir() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("backsight-tools-{}", std::process::id())));
    }
    backsight_config::app_dir().ok().map(|d| d.join("tools"))
}

/// Whether both tools are there.
pub fn installed(dir: &Path) -> bool {
    TOOLS.iter().all(|t| dir.join(t.exe).is_file())
}

/// What is installed: each tool's release, and when GitHub was last asked.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Versions {
    #[serde(default)]
    pub yt_dlp: String,
    #[serde(default)]
    pub deno: String,
    #[serde(default)]
    pub checked_ms: u64,
    /// When each installed release was published (ms); kept for the record, versions decide.
    #[serde(default)]
    pub yt_dlp_ms: u64,
    #[serde(default)]
    pub deno_ms: u64,
}

impl Versions {
    fn of(&mut self, t: Tool) -> (&mut String, &mut u64) {
        if t == DENO { (&mut self.deno, &mut self.deno_ms) } else { (&mut self.yt_dlp, &mut self.yt_dlp_ms) }
    }
}

/// How long a release must have been out before Backsight takes it: a tampered or broken one is
/// usually found and pulled by then.
pub const MIN_AGE_MS: u64 = 2 * 24 * 3600 * 1000;

fn versions_file(dir: &Path) -> PathBuf {
    dir.join("versions.json")
}

pub fn versions(dir: &Path) -> Versions {
    fs::read(versions_file(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_versions(dir: &Path, v: &Versions) -> io::Result<()> {
    let tmp = dir.join("versions.json.part");
    fs::write(&tmp, serde_json::to_vec(v).map_err(io::Error::other)?)?;
    fs::rename(tmp, versions_file(dir))
}

/// The bytes the tools take in `dir`.
pub fn size(dir: &Path) -> u64 {
    TOOLS.iter().filter_map(|t| fs::metadata(dir.join(t.exe)).ok()).map(|m| m.len()).sum()
}

/// A release to download: its name (tag), the file's address and size, and when it came out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub url: String,
    pub sums_url: String,
    pub bytes: u64,
    pub published_ms: u64,
}

/// `tool`'s release in one release of GitHub's answer.
fn release_of(v: &Value, tool: Tool) -> Option<Release> {
    if v.get("draft").and_then(Value::as_bool) == Some(true)
        || v.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let tag = v.get("tag_name")?.as_str()?.to_owned();
    let published_ms = utc_ms(v.get("published_at")?.as_str()?)?;
    let assets = v.get("assets")?.as_array()?;
    // Only the file of that name in the tool's own release: the exact address, nothing that only
    // starts like it (`../` would lead elsewhere).
    let url_of = |name: &str| {
        let a = assets.iter().find(|a| a.get("name").and_then(Value::as_str) == Some(name))?;
        let url = a.get("browser_download_url")?.as_str()?;
        (url == format!("https://github.com/{}/releases/download/{tag}/{name}", tool.repo)).then(|| (url.to_owned(), a))
    };
    let (url, asset) = url_of(tool.asset)?;
    let (sums_url, _) = url_of(tool.sums)?;
    Some(Release { url, sums_url, bytes: asset.get("size")?.as_u64()?, published_ms, tag })
}

/// The highest version of `tool`'s releases in GitHub's answer `json` (`/releases`) that has been
/// out for [`MIN_AGE_MS`] at `now_ms`. By version, not list order: Deno puts out fixes for older
/// lines after newer versions.
pub fn release(json: &str, tool: Tool, now_ms: u64) -> Option<Release> {
    let v: Value = serde_json::from_str(json).ok()?;
    let old_enough =
        v.as_array()?.iter().filter_map(|r| release_of(r, tool)).filter(|r| r.published_ms + MIN_AGE_MS <= now_ms);
    old_enough.max_by_key(|r| version(&r.tag))
}

/// A tag's numbers in order ("v2.5.6" and "2026.12.06" both compare by them).
fn version(tag: &str) -> Vec<u64> {
    tag.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
}

/// Milliseconds since 1970 of a GitHub time like `2026-11-23T05:21:04Z`.
fn utc_ms(t: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<i64>().ok();
    if t.len() != 20 || !t.ends_with('Z') {
        return None;
    }
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let secs = days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?;
    u64::try_from(secs).ok().map(|s| s * 1000)
}

/// The SHA-256 (lowercase hex) of `name` in a checksum file: a `<hash>  <name>` list (yt-dlp's
/// SHA2-256SUMS), or a file for one file only, in any layout (Deno's PowerShell-style one).
pub fn sha256_in(text: &str, name: &str) -> Option<String> {
    let hex = |w: &str| w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit());
    let pairs: Vec<(&str, &str)> = text
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (h, n) = (w.next()?, w.next()?);
            hex(h).then_some((h, n.trim_start_matches('*')))
        })
        .collect();
    if !pairs.is_empty() {
        return pairs.iter().find(|(_, n)| *n == name).map(|(h, _)| h.to_lowercase());
    }
    let mut hashes = text.split(|c: char| !c.is_ascii_hexdigit()).filter(|w| hex(w));
    let one = hashes.next()?;
    hashes.next().is_none().then(|| one.to_lowercase())
}

/// Whether it is time to ask GitHub for newer tools.
pub fn check_due(v: &Versions, now_ms: u64) -> bool {
    now_ms.saturating_sub(v.checked_ms) >= CHECK_EVERY_MS || v.checked_ms > now_ms
}

/// What the Learn page says about the downloader.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Status {
    pub installed: bool,
    pub yt_dlp: String,
    pub deno: String,
    pub bytes: u64,
}

pub fn status() -> Status {
    let Some(dir) = dir() else {
        return Status { installed: false, yt_dlp: String::new(), deno: String::new(), bytes: 0 };
    };
    let v = versions(&dir);
    Status { installed: installed(&dir), yt_dlp: v.yt_dlp, deno: v.deno, bytes: size(&dir) }
}

const NO_NETWORK: &str = "Backsight couldn't download the downloader. Check your internet connection and try again.";

fn client() -> Result<reqwest::blocking::Client, String> {
    // The same TLS setup as the updater: rustls with ring (a second install is a harmless no-op).
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::blocking::Client::builder()
        .user_agent(concat!("Backsight/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| plain(NO_NETWORK, &e))
}

fn plain(message: &str, e: &dyn std::fmt::Display) -> String {
    tracing::warn!("downloader tools: {e}");
    message.into()
}

fn get(client: &reqwest::blocking::Client, url: &str) -> Result<reqwest::blocking::Response, String> {
    let r = client.get(url).send().map_err(|e| plain(NO_NETWORK, &e))?;
    if !r.status().is_success() {
        tracing::warn!("downloader tools: {url} answered {}", r.status());
        return Err("The downloader isn't available right now. Try again later.".into());
    }
    Ok(r)
}

fn latest(client: &reqwest::blocking::Client, tool: Tool) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{}/releases?per_page=10", tool.repo);
    let mut text = String::new();
    io::Read::take(get(client, &url)?, 8 << 20).read_to_string(&mut text).map_err(|e| plain(NO_NETWORK, &e))?;
    release(&text, tool, backsight_knowledge::now_ms()).ok_or_else(|| {
        tracing::warn!("downloader tools: no {} in the latest {} release", tool.asset, tool.repo);
        "The downloader isn't available right now. Try again later.".to_owned()
    })
}

/// Gets the tools that are missing or older than their latest release (all of them on **Get the
/// downloader**), calling `progress(done, total)` in bytes. A tool is replaced only once the new
/// copy runs; on any failure the old one stays. Stops with an error when `cancel` is set.
pub fn install(progress: &mut dyn FnMut(u64, u64), cancel: &AtomicBool) -> Result<(), String> {
    let dir = dir().ok_or("Backsight can't find its data folder.")?;
    let cant_save = |e: io::Error| {
        tracing::warn!("downloader tools: can't write in {}: {e}", dir.display());
        format!(
            "Backsight couldn't save the downloader in {}. Check that the drive has free space and try again.",
            dir.display()
        )
    };
    fs::create_dir_all(&dir).map_err(cant_save)?;
    let client = client()?;
    let mut v = versions(&dir);
    let mut wanted = Vec::new();
    for t in TOOLS {
        let r = latest(&client, t)?;
        let (tag, _) = v.of(t);
        // Never back to an older version (one taken down upstream, or a newer one too fresh to take).
        if !dir.join(t.exe).is_file() || version(&r.tag) > version(tag) {
            wanted.push((t, r));
        }
    }
    let total: u64 = wanted.iter().map(|(_, r)| r.bytes).sum();
    let mut done = 0;
    for (t, r) in wanted {
        let sums = get(&client, &r.sums_url)?.text().map_err(|e| plain(NO_NETWORK, &e))?;
        // shortcut: the sum comes from the same release, so it proves the file arrived whole, not
        // who made it; check yt-dlp's GPG signature of SHA2-256SUMS if a release is ever tampered with.
        let sha = sha256_in(&sums, t.asset).ok_or_else(|| {
            tracing::warn!("downloader tools: no SHA-256 of {} in {}", t.asset, r.sums_url);
            "The downloader isn't available right now. Try again later.".to_owned()
        })?;
        let part = dir.join(format!("{}.part", t.asset));
        let start = done;
        let fetched = fetch(get(&client, &r.url)?, &part, r.bytes, &sha, &mut |n| progress(start + n, total), cancel);
        if let Err(e) = fetched {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        let placed = place(&dir, t, &part);
        let _ = fs::remove_file(&part);
        placed?;
        *v.of(t).0 = r.tag;
        *v.of(t).1 = r.published_ms;
        save_versions(&dir, &v).map_err(cant_save)?;
        done += r.bytes;
    }
    v.checked_ms = backsight_knowledge::now_ms();
    save_versions(&dir, &v).map_err(cant_save)?;
    progress(total, total);
    Ok(())
}

/// When the last check is a day old: gets newer tools, quietly (a failed check keeps the tools
/// there and is tried again next time). `force` checks now (a failure an old yt-dlp causes).
pub fn update(force: bool, cancel: &AtomicBool) {
    let Some(dir) = dir() else { return };
    if !installed(&dir) || !force && !check_due(&versions(&dir), backsight_knowledge::now_ms()) {
        return;
    }
    if let Err(e) = install(&mut |_, _| {}, cancel) {
        tracing::warn!("downloader tools: no update: {e}");
    }
}

/// Writes `from` to `part`, checking its size and SHA-256.
fn fetch(
    mut from: impl Read,
    part: &Path,
    size: u64,
    sha: &str,
    progress: &mut dyn FnMut(u64),
    cancel: &AtomicBool,
) -> Result<(), String> {
    let cant_save = |e: io::Error| {
        tracing::warn!("downloader tools: can't write {}: {e}", part.display());
        "Backsight couldn't save the downloader. Check that the drive has free space and try again.".to_owned()
    };
    let mut out = fs::File::create(part).map_err(cant_save)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    let mut written = 0u64;
    loop {
        if cancel.load(Relaxed) {
            return Err("Getting the downloader was stopped.".into());
        }
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(plain(NO_NETWORK, &e)),
        };
        written += n as u64;
        if written > size {
            break; // not the file we expect; the check below says so
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(cant_save)?;
        progress(written);
    }
    out.sync_all().map_err(cant_save)?;
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if written != size || hex != sha {
        tracing::warn!("downloader tools: {} is {written} bytes, SHA-256 {hex}", part.display());
        return Err("The downloader arrived damaged. Try again.".into());
    }
    Ok(())
}

/// Makes the checked download `part` the tool `t`: unpacked when it is a zip, run once with
/// `--version`, then swapped in for the old copy.
fn place(dir: &Path, t: Tool, part: &Path) -> Result<(), String> {
    let broken = |e: &dyn std::fmt::Display| {
        tracing::warn!("downloader tools: the new {} doesn't work: {e}", t.name);
        "The downloader arrived but doesn't start on this PC. Try again later.".to_owned()
    };
    let new_dir = dir.join(format!("{}.new", t.name.to_lowercase()));
    let _ = fs::remove_dir_all(&new_dir);
    fs::create_dir_all(&new_dir).map_err(|e| broken(&e))?;
    let new = new_dir.join(t.exe);
    if t.asset.ends_with(".zip") {
        // shortcut: Windows' own tar.exe unpacks the zip (Backsight's zip reader has no deflate);
        // add the zip crate's deflate feature if tar.exe is ever missing (Windows 10 1803 and later have it).
        let tar = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let out = Command::new(tar.join(r"System32\tar.exe"))
            .arg("-xf")
            .arg(part)
            .arg("-C")
            .arg(&new_dir)
            .arg(t.exe)
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| broken(&e))?;
        if !out.status.success() || !new.is_file() {
            return Err(broken(&String::from_utf8_lossy(&out.stderr)));
        }
    } else {
        fs::copy(part, &new).map_err(|e| broken(&e))?;
    }
    // Within a minute: a copy that hangs (held by antivirus) would block getting the downloader.
    let mut child = Command::new(&new)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .env("PYTHONUTF8", "1")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| broken(&e))?;
    // The whole tree: yt-dlp's one-file exe runs a second process that would keep the copy open.
    let tree = crate::job::Tree::new(&child);
    // Read while it runs: a long error would fill the pipe and stall it.
    let stderr = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut err = Vec::new();
            let _ = std::io::Read::read_to_end(&mut e, &mut err);
            String::from_utf8_lossy(&err).into_owned()
        })
    });
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| broken(&e))? {
            break Some(status);
        }
        if started.elapsed() > std::time::Duration::from_secs(60) {
            tree.as_ref().inspect(|t| t.kill());
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    drop(tree);
    if !status.is_some_and(|s| s.success()) {
        let err = match status {
            None => "it didn't answer within a minute".to_owned(),
            Some(_) => stderr.and_then(|h| h.join().ok()).unwrap_or_default(),
        };
        let _ = fs::remove_dir_all(&new_dir);
        return Err(broken(&err));
    }
    // A running copy (a download now) can be renamed, not deleted: the old one goes next time.
    let target = dir.join(t.exe);
    let old = dir.join(format!("{}.old", t.exe));
    let _ = fs::remove_file(&old);
    if target.exists() {
        fs::rename(&target, &old).map_err(|e| broken(&e))?;
    }
    if let Err(e) = fs::rename(&new, &target) {
        let _ = fs::rename(&old, &target);
        return Err(broken(&e));
    }
    let _ = fs::remove_file(&old);
    let _ = fs::remove_dir_all(&new_dir);
    Ok(())
}

/// **Remove the downloader**: the tools folder goes (videos already downloaded stay).
pub fn remove() -> Result<(), String> {
    let Some(dir) = dir() else { return Ok(()) };
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            tracing::warn!("downloader tools: can't remove {}: {e}", dir.display());
            Err("Backsight couldn't remove the downloader while it is in use. Wait for the download to finish and try again.".into())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_release_is_read_from_githubs_answer() {
        let one = |tag: &str, at: &str| {
            format!(
                r#"{{"tag_name":"{tag}","published_at":"{at}","draft":false,"prerelease":false,"assets":[
                {{"name":"SHA2-256SUMS","size":1595,"browser_download_url":"https://github.com/yt-dlp/yt-dlp/releases/download/{tag}/SHA2-256SUMS"}},
                {{"name":"yt-dlp.exe","size":23627865,"browser_download_url":"https://github.com/yt-dlp/yt-dlp/releases/download/{tag}/yt-dlp.exe"}}]}}"#
            )
        };
        let old = one("2026.11.20", "2026-11-20T05:00:00Z");
        let new = one("2026.11.23", "2026-11-23T05:00:00Z");
        let json = format!("[{new},{old}]");
        let day = 24 * 3600 * 1000;
        let new_ms = utc_ms("2026-11-23T05:00:00Z").unwrap();
        let r = release(&json, YT_DLP, new_ms + 2 * day).unwrap();
        assert_eq!((r.tag.as_str(), r.bytes, r.published_ms), ("2026.11.23", 23_627_865, new_ms));
        assert!(r.sums_url.ends_with("/2026.11.23/SHA2-256SUMS"));
        assert_eq!(release(&json, YT_DLP, new_ms + day).unwrap().tag, "2026.11.20", "too new: the one before");
        assert_eq!(release(&json, YT_DLP, utc_ms("2026-11-21T05:00:00Z").unwrap()), None, "none old enough");
        assert_eq!(release(&json, DENO, new_ms + 9 * day), None, "no such file in it");
        let elsewhere = json.replace(
            "https://github.com/yt-dlp/yt-dlp/releases/download/2026.11.23/yt-dlp.exe",
            "https://github.com/yt-dlp/yt-dlp/releases/download/2026.11.23/../../../../evil/x/releases/download/a/yt-dlp.exe",
        );
        assert_eq!(release(&elsewhere, YT_DLP, new_ms + 2 * day).unwrap().tag, "2026.11.20", "only the exact address");
        let pre = json.replacen(r#""prerelease":false"#, r#""prerelease":true"#, 1);
        assert_eq!(release(&pre, YT_DLP, new_ms + 2 * day).unwrap().tag, "2026.11.20", "no prereleases");
        assert_eq!(release("nope", YT_DLP, new_ms), None);
        let json = format!("[{old},{new}]");
        assert_eq!(release(&json, YT_DLP, new_ms + 2 * day).unwrap().tag, "2026.11.23", "by version, not order");
        assert!(version("v2.10.0") > version("v2.9.8") && version("2026.12.06") > version("2026.11.30"));
        assert!(version("") < version("2026.01.01"), "nothing installed");
        assert_eq!(utc_ms("1970-01-02T00:00:01Z"), Some(86_401_000));
        assert_eq!(utc_ms("2000-03-01T00:00:00Z"), Some(951_868_800_000));
        assert_eq!(utc_ms("2026-11-23 05:00:00"), None);
    }

    #[test]
    fn checksums_are_found_in_both_layouts() {
        let ytdlp = "aaaa  yt-dlp\n622ed48023cac1daa52a3bf3a6ac38f03514de214b5f0fa069389fd0f6d17e5c  yt-dlp.exe\n\
                     1111111111111111111111111111111111111111111111111111111111111111  yt-dlp_x86.exe\n";
        assert_eq!(
            sha256_in(ytdlp, "yt-dlp.exe").as_deref(),
            Some("622ed48023cac1daa52a3bf3a6ac38f03514de214b5f0fa069389fd0f6d17e5c")
        );
        assert_eq!(sha256_in(ytdlp, "yt-dlp_arm64.exe"), None, "a list without the file");
        // Deno's real file (2.9.8).
        let deno = "\r\nAlgorithm : SHA256\r\nHash      : CBA84B26E0DF5AE7F74FC66B86A95B866872A86292EBD84FA1E959927EDD93BF\r\nPath      : C:\\a\\deno\\deno\\target\\release\\deno-x86_64-pc-windows-msvc.zip\r\n\r\n";
        assert_eq!(
            sha256_in(deno, DENO.asset).as_deref(),
            Some("cba84b26e0df5ae7f74fc66b86a95b866872a86292ebd84fa1e959927edd93bf")
        );
        assert_eq!(sha256_in("", "x"), None);
    }

    #[test]
    fn github_is_asked_once_a_day() {
        let v = |checked_ms| Versions { checked_ms, ..Versions::default() };
        let day = 24 * 3_600_000;
        assert!(check_due(&v(0), day));
        assert!(!check_due(&v(day), 2 * day - 1));
        assert!(check_due(&v(day), 2 * day));
        assert!(check_due(&v(5 * day), day), "a clock set back");
    }

    #[test]
    fn a_damaged_download_is_refused_and_a_good_one_kept() {
        let d = tempfile::tempdir().unwrap();
        let part = d.path().join("x.part");
        let no = AtomicBool::new(false);
        let hello = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        fetch(&b"hello"[..], &part, 5, hello, &mut |_| {}, &no).unwrap();
        assert_eq!(fs::read(&part).unwrap(), b"hello");
        for bad in [&b"hellO"[..], b"hell", b"hello world"] {
            assert!(fetch(bad, &part, 5, hello, &mut |_| {}, &no).unwrap_err().contains("damaged"));
        }
        let stop = AtomicBool::new(true);
        assert!(fetch(&b"hello"[..], &part, 5, hello, &mut |_| {}, &stop).unwrap_err().contains("stopped"));
    }

    #[test]
    fn a_new_copy_that_does_not_run_leaves_the_old_one() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("yt-dlp.exe"), b"old").unwrap();
        let part = d.path().join("yt-dlp.exe.part");
        fs::write(&part, b"not a program").unwrap();
        assert!(place(d.path(), YT_DLP, &part).is_err());
        assert_eq!(fs::read(d.path().join("yt-dlp.exe")).unwrap(), b"old");
        // A program that runs: cmd.exe ignores `--version`, and with no input it ends at once.
        let cmd = std::env::var_os("ComSpec").map(PathBuf::from).unwrap();
        fs::copy(&cmd, &part).unwrap();
        place(d.path(), YT_DLP, &part).unwrap();
        assert_eq!(fs::read(d.path().join("yt-dlp.exe")).unwrap(), fs::read(&cmd).unwrap());
        assert!(!d.path().join("yt-dlp.exe.old").exists() && !d.path().join("yt-dlp.new").exists());
    }

    /// The network tests share the tools' folder: one at a time.
    pub(crate) static NET: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The real thing: gets both tools from GitHub (about 66 MB). Run by hand.
    #[test]
    #[ignore = "downloads from GitHub"]
    fn the_tools_are_fetched_checked_and_run() {
        let _one = NET.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = fs::remove_dir_all(dir().unwrap());
        install(&mut |_, _| {}, &AtomicBool::new(false)).unwrap();
        let d = dir().unwrap();
        assert!(installed(&d));
        let v = versions(&d);
        assert!(!v.yt_dlp.is_empty() && v.deno.starts_with('v'), "{v:?}");
        remove().unwrap();
        assert!(!d.exists());
    }
}
