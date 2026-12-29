// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Finds, checks and installs new versions from Navigator's releases on GitHub. No interface code.
//! Everything here can take long, so call it from a background thread.
use gtk::glib;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

pub const PAGE: &str = "https://github.com/ramjiyanidarshan/Navigator";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// No release comes near this size, so a larger one is refused.
const LARGEST: u64 = 100 << 20;

/// Where releases come from. Only tests use another place.
#[derive(Clone, Debug)]
pub struct Source {
    pub latest: String,
    /// Downloads must start with this.
    pub downloads: String,
    /// The only protocol allowed, also after a redirect.
    pub protocol: &'static str,
}

impl Default for Source {
    fn default() -> Self {
        Source {
            latest: "https://api.github.com/repos/ramjiyanidarshan/Navigator/releases/latest".into(),
            downloads: format!("{PAGE}/releases/download/"),
            protocol: "=https",
        }
    }
}

/// How this copy was installed, which decides how it can be updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// In a folder of the user's own, as install.sh does. The file can simply be replaced.
    Own(PathBuf),
    /// From the .deb package. Replacing it needs the administrator's password.
    Deb,
    /// Installed some other way. Navigator can only say that there is a new version.
    Manual,
    /// An app store or a developer's build, which Navigator leaves alone.
    Never,
}

impl Kind {
    pub fn detect() -> Self {
        let Ok(program) = std::env::current_exe() else { return Kind::Manual };
        if Path::new("/.flatpak-info").exists() || std::env::var_os("SNAP").is_some() {
            return Kind::Never;
        }
        Self::of(&program, &glib::home_dir())
    }

    pub fn of(program: &Path, home: &Path) -> Self {
        let folder = program.parent().unwrap_or(program);
        if folder.ends_with("target/debug") || folder.ends_with("target/release") || folder.ends_with("target/debug/examples") {
            Kind::Never
        } else if program.starts_with(home) && folder.ends_with("bin") && writable(folder) {
            Kind::Own(program.to_owned())
        } else if program == Path::new("/usr/bin/navigator") && Path::new("/var/lib/dpkg/info/navigator.list").exists() {
            Kind::Deb
        } else {
            Kind::Manual
        }
    }

    /// The file this kind of copy needs from a release.
    fn wants(&self, name: &str) -> bool {
        let arch = std::env::consts::ARCH;
        let deb = match arch {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            other => other,
        };
        match self {
            Kind::Own(_) => name == format!("navigator-{arch}"),
            Kind::Deb => name.starts_with("navigator_") && name.ends_with(&format!("_{deb}.deb")),
            _ => false,
        }
    }
}

fn writable(folder: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else { return false };
    // SAFETY: `path` is a valid C string for the whole call.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// What to download, if this copy can update itself.
    pub asset: Option<Asset>,
}

/// "1.2.3" or "v1.2.3". Anything else, such as a test version, is not offered.
fn parse(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.strip_prefix('v').unwrap_or(version).split('.').map(|p| p.parse().ok().filter(|_| p.bytes().all(|b| b.is_ascii_digit())));
    let found = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(found)
}

pub fn newer(version: &str, than: &str) -> bool {
    matches!((parse(version), parse(than)), (Some(a), Some(b)) if a > b)
}

fn curl(source: &Source) -> Command {
    let mut c = Command::new("curl");
    // -q comes first: it ignores the user's own curl settings.
    c.args(["-q", "--silent", "--show-error", "--location", "--max-redirs", "5", "--connect-timeout", "15"]);
    c.args(["--proto", source.protocol, "--proto-redir", source.protocol, "--user-agent", "Navigator"]);
    c.stdin(Stdio::null());
    c
}

fn run(command: &mut Command) -> Result<Output, String> {
    command.output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("Install “{}” to get updates", command.get_program().to_string_lossy()),
        _ => format!("The update could not start: {e}"),
    })
}

/// Asks GitHub for the newest release. Gives nothing when this version is the newest.
pub fn check(source: &Source, kind: &Kind, version: &str) -> Result<Option<Release>, String> {
    let out = run(curl(source).args(["--max-time", "30", "--max-filesize", "4000000", "--write-out", "\n%{http_code}"]).args(["--header", "Accept: application/vnd.github+json", &source.latest]))?;
    if !out.status.success() {
        return Err("GitHub could not be reached. Check your internet connection.".into());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    match code {
        "200" => (),
        "404" => return Ok(None), // nothing has been released yet
        "403" | "429" => return Err("GitHub is busy. Try again later.".into()),
        _ => return Err(format!("GitHub answered with error {code}. Try again later.")),
    }
    let json: serde_json::Value = serde_json::from_str(body).map_err(|_| "GitHub gave an answer that makes no sense")?;
    let found = json["tag_name"].as_str().unwrap_or_default();
    if !newer(found, version) {
        return Ok(None);
    }
    let asset = json["assets"].as_array().into_iter().flatten().find_map(|a| {
        let (url, size) = (a["browser_download_url"].as_str()?, a["size"].as_u64()?);
        let sha256 = a["digest"].as_str()?.strip_prefix("sha256:")?;
        let good = kind.wants(a["name"].as_str()?) && url.starts_with(&source.downloads) && (1..=LARGEST).contains(&size);
        (good && sha256.len() == 64).then(|| Asset { url: url.into(), size, sha256: sha256.to_lowercase() })
    });
    Ok(Some(Release { version: found.trim_start_matches('v').into(), asset }))
}

/// Where the download goes until it is checked.
pub fn part(kind: &Kind) -> Option<PathBuf> {
    match kind {
        // Beside the program, so that it can take its place in one step.
        Kind::Own(program) => Some(program.with_file_name(format!(".navigator-update-{}", std::process::id()))),
        Kind::Deb => Some(glib::user_cache_dir().join(format!("navigator/update/navigator-{}.deb", std::process::id()))),
        _ => None,
    }
}

/// Downloads a release, checks it and puts it in place. The old version stays if anything goes wrong.
pub fn install(source: &Source, kind: &Kind, release: &Release) -> Result<(), String> {
    let (Some(part), Some(asset)) = (part(kind), &release.asset) else { return Err("This copy cannot update itself".into()) };
    if let Some(folder) = part.parent() {
        fs::create_dir_all(folder).map_err(|e| format!("The update could not be saved: {e}"))?;
    }
    let done = fetch(source, asset, &part).and_then(|()| match kind {
        Kind::Own(program) => replace(&part, program, &release.version),
        _ => install_deb(&part),
    });
    let _ = fs::remove_file(&part); // already gone when it took the program's place
    done
}

fn fetch(source: &Source, asset: &Asset, part: &Path) -> Result<(), String> {
    let _ = fs::remove_file(part);
    let out = run(curl(source).args(["--fail", "--max-time", "900", "--max-filesize", &asset.size.to_string(), "--output"]).arg(part).arg(&asset.url))?;
    if !out.status.success() {
        return Err("The download did not finish. Try again later.".into());
    }
    let unread = |e: std::io::Error| format!("The update could not be read: {e}");
    let mut file = File::open(part).map_err(unread)?;
    let mut sum = glib::Checksum::new(glib::ChecksumType::Sha256).ok_or("The update could not be checked")?;
    let (mut size, mut buffer) = (0, vec![0; 1 << 16]);
    loop {
        match file.read(&mut buffer).map_err(unread)? {
            0 => break,
            n => {
                sum.update(&buffer[..n]);
                size += n as u64;
            }
        }
    }
    if size != asset.size || sum.string().as_deref() != Some(asset.sha256.as_str()) {
        return Err("The download was damaged, so it was not installed".into());
    }
    file.sync_all().map_err(unread)
}

/// Starts the new program once, to see that it runs on this computer, then swaps it in.
fn replace(part: &Path, program: &Path, version: &str) -> Result<(), String> {
    let unsaved = |e: std::io::Error| format!("The update could not be saved: {e}");
    fs::set_permissions(part, fs::Permissions::from_mode(0o755)).map_err(unsaved)?;
    if says(part, Duration::from_secs(10)).as_deref() != Some(&format!("navigator {version}")) {
        return Err("The new version does not run on this computer, so the old one was kept".into());
    }
    fs::rename(part, program).map_err(unsaved)
}

/// What a program answers to --version, if it answers in time.
fn says(program: &Path, limit: Duration) -> Option<String> {
    let mut child = Command::new(program).arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut text = String::new();
                child.stdout.take()?.take(200).read_to_string(&mut text).ok()?;
                return status.success().then(|| text.trim().to_owned());
            }
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn install_deb(part: &Path) -> Result<(), String> {
    let out = run(Command::new("pkexec").args([OsStr::new("apt-get"), OsStr::new("install"), OsStr::new("--yes"), part.as_os_str()]).stdin(Stdio::null()))?;
    match out.status.code() {
        Some(0) => Ok(()),
        Some(126 | 127) => Err("The update needs your password to be installed".into()),
        _ => Err(String::from_utf8_lossy(&out.stderr).lines().rev().find_map(|l| l.strip_prefix("E: ").map(str::to_owned)).unwrap_or("The package could not be installed".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_versions_count() {
        assert!(newer("v1.0.1", "1.0.0") && newer("1.10.0", "1.9.9") && newer("2.0.0", "1.99.99"));
        for other in ["1.0.0", "v0.9.9", "1.1", "1.1.0-beta", "1.1.0.1", "+1.1.0", "1.+1.0", "", "latest"] {
            assert!(!newer(other, "1.0.0"), "{other}");
        }
    }

    #[test]
    fn copies_are_told_apart() {
        let home = Path::new("/nowhere/home");
        assert_eq!(Kind::of(Path::new("/nowhere/home/Navigator/target/release/navigator"), home), Kind::Never);
        assert_eq!(Kind::of(Path::new("/usr/local/bin/navigator"), home), Kind::Manual);
        let mine = std::env::temp_dir().join(format!("navigator-kind-{}", std::process::id()));
        fs::create_dir_all(mine.join("bin")).unwrap();
        assert_eq!(Kind::of(&mine.join("bin/navigator"), &mine), Kind::Own(mine.join("bin/navigator")));
        fs::remove_dir_all(mine).unwrap();
    }
}
