// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Cloud drives. The program rclone signs in and shows each drive as a folder; systemd keeps that running.
//!
//! Each drive has its own rclone settings file, which holds its sign-in and can be read by its owner only.
//! Files saved to a drive wait in a cache until rclone has uploaded them, also after a restart.
use crate::engine::free_name;
use serde_json::Value;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread::sleep;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Service {
    pub name: &'static str,
    /// What rclone calls it.
    pub kind: &'static str,
    /// One more line for its settings.
    pub extra: &'static str,
}

pub const SERVICES: [Service; 5] = [
    Service { name: "Google Drive", kind: "drive", extra: "scope = drive" },
    Service { name: "Dropbox", kind: "dropbox", extra: "" },
    Service { name: "iCloud Drive", kind: "iclouddrive", extra: "" },
    Service { name: "OneDrive", kind: "onedrive", extra: "" },
    // Apple keeps photos apart from iCloud Drive, and rclone can only read them.
    Service { name: "iCloud Photos", kind: "iclouddrive", extra: PHOTOS },
];

const PHOTOS: &str = "service = photos";

/// Apple changed its sign-in, which rclone follows since this version.
const APPLE: (u32, u32) = (1, 74);

pub fn cancelled(why: &str) -> bool {
    why == CANCELLED
}
const CANCELLED: &str = "Cancelled";

/// Where everything is kept, and the programs that are used.
#[derive(Clone, Debug)]
pub struct Cloud {
    pub settings: PathBuf,
    pub units: PathBuf,
    pub cache: PathBuf,
    /// Each drive appears as a folder in here.
    pub drives: PathBuf,
    pub desktop: Option<PathBuf>,
    pub rclone: Option<PathBuf>,
    pub systemctl: PathBuf,
    pub mounted: fn(&Path) -> bool,
}

/// Lets another thread stop a sign-in.
#[derive(Default)]
pub struct Stop {
    stopped: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Stop {
    pub fn stop(&self) {
        self.stopped.store(true, SeqCst);
        if let Some(child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = child.kill();
        }
    }
}

fn text(e: io::Error) -> String {
    crate::engine::describe(&e)
}

/// The folder that holds all cloud drives.
pub fn root() -> PathBuf {
    gtk::glib::home_dir().join("Cloud")
}

/// One word of a systemd command line.
fn word(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$"))
}

/// Whether something is mounted at exactly this path. Asks the system, not the drive, so it cannot hang.
fn mounted(path: &Path) -> bool {
    let all = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let path = path.to_string_lossy().replace('\\', "\\134").replace(' ', "\\040");
    all.lines().any(|l| l.split(' ').nth(4) == Some(&path))
}

/// What to answer rclone. None when only the user knows.
fn answer(state: &str, option: &Value) -> Option<String> {
    let name = option["Name"].as_str().unwrap_or_default();
    let usual = option["DefaultStr"].as_str().unwrap_or_default();
    match name {
        "config_is_local" | "config_refresh_token" => Some("true".into()),
        "config_2fa" | "config_2fa_sms" => None,
        _ if state.starts_with("client_id_warning") => Some("true".into()),
        _ if usual.is_empty() => Some(option["Examples"][0]["Value"].as_str().unwrap_or_default().into()),
        _ => Some(usual.into()),
    }
}

/// The useful end of what rclone complained about.
fn complaint(output: &str) -> String {
    let line = output.lines().rev().find(|l| l.contains("Error:") || l.contains("ERROR") || l.contains("CRITICAL")).or(output.lines().last()).unwrap_or_default();
    let line = line.rsplit_once("Fatal error: ").or(line.split_once("Error: ")).map_or(line, |(_, rest)| rest).trim();
    match line {
        "" => "The sign-in did not work".into(),
        _ if line.contains("find backend for type") => "This copy of rclone cannot use this service. Install the newest one from rclone.org".into(),
        _ if line.contains("address already in use") => "Another sign-in is still open. Finish or close it first".into(),
        _ if line.contains("no such host") || line.contains("network is unreachable") => "There is no internet connection".into(),
        _ => line.chars().take(300).collect(),
    }
}

impl Cloud {
    pub fn new() -> Self {
        use gtk::glib;
        Cloud {
            settings: glib::user_config_dir().join("navigator/cloud"),
            units: glib::user_config_dir().join("systemd/user"),
            cache: glib::user_cache_dir().join("navigator/cloud"),
            drives: root(),
            desktop: glib::user_special_dir(glib::UserDirectory::Desktop).filter(|d| *d != glib::home_dir()),
            rclone: glib::find_program_in_path("rclone"),
            systemctl: "systemctl".into(),
            mounted,
        }
    }

    pub fn list(&self) -> Vec<String> {
        let files = fs::read_dir(&self.settings).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
        let mut all: Vec<_> = files.filter(|n| !n.starts_with('.')).filter_map(|n| Some(n.strip_suffix(".conf")?.to_owned())).collect();
        all.sort();
        all
    }

    pub fn folder(&self, name: &str) -> PathBuf {
        self.drives.join(name)
    }

    pub fn connected(&self, name: &str) -> bool {
        (self.mounted)(&self.folder(name))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.settings.join(format!("{name}.conf"))
    }

    fn unit(name: &str) -> String {
        format!("navigator-cloud-{}.service", name.to_lowercase().replace(' ', "-"))
    }

    fn rclone(&self) -> Result<&Path, String> {
        self.rclone.as_deref().ok_or_else(|| "The program rclone is needed for cloud drives".to_owned())
    }

    fn version(&self) -> Option<(u32, u32)> {
        let said = Command::new(self.rclone().ok()?).arg("version").output().ok()?;
        let said = String::from_utf8_lossy(&said.stdout).into_owned();
        let mut numbers = said.lines().next()?.strip_prefix("rclone v")?.split(['.', '-']).map(|n| n.parse().ok());
        Some((numbers.next()??, numbers.next()??))
    }

    /// What must be installed before this service can be used.
    pub fn missing(&self, service: Service) -> Option<String> {
        if self.rclone.is_none() {
            return Some("Navigator uses the free program rclone to reach cloud drives. Install it, then try again.".into());
        }
        if gtk::glib::find_program_in_path("fusermount3").is_none() {
            return Some("Navigator needs the package fuse3 to show cloud drives as folders. Install it, then try again.".into());
        }
        if service.kind == "iclouddrive" && self.version().is_none_or(|v| v < APPLE) {
            return Some(format!("iCloud Drive needs rclone {}.{} or newer, from rclone.org. The one that comes with Ubuntu cannot use iCloud.", APPLE.0, APPLE.1));
        }
        None
    }

    /// Settings for this service made from the sign-in of its sister, such as iCloud Drive for iCloud Photos.
    pub fn shared(&self, service: Service) -> Option<String> {
        let all: Vec<_> = self.list().iter().filter_map(|n| fs::read_to_string(self.file(n)).ok()).filter(|s| s.lines().any(|l| l == format!("type = {}", service.kind))).collect();
        let photos = |s: &str| s.lines().any(|l| l == PHOTOS);
        if service.kind != "iclouddrive" || all.iter().any(|s| photos(s) == (service.extra == PHOTOS)) {
            return None; // there is one already, so this is for another account
        }
        let lines = all.first()?.lines().filter(|l| !l.starts_with("service = ")).flat_map(|l| if l.starts_with("type = ") { vec![l, service.extra] } else { vec![l] });
        Some(lines.filter(|l| !l.is_empty()).map(|l| format!("{l}\n")).collect())
    }

    /// Signs in to a new drive, connects it and returns its name. `fields` are rclone's own settings.
    /// `ask` gets a question that only the user can answer.
    pub fn add(&self, service: Service, fields: &[(&str, &str)], stop: &Stop, ask: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.settings).map_err(text)?;
        let again = if fields.is_empty() { self.shared(service) } else { None };
        let reused = again.is_some();
        let mut all = again.unwrap_or_else(|| format!("[drive]\ntype = {}\n{}\n", service.kind, service.extra).replace("\n\n", "\n"));
        for (key, value) in fields.iter().filter(|f| !f.1.is_empty()) {
            if value.contains(['\n', '\r']) {
                return Err("This cannot contain more than one line".into());
            }
            let value = if *key == "password" { self.hidden(value)? } else { (*value).to_owned() };
            all += &format!("{key} = {value}\n");
        }
        let draft = self.settings.join(format!(".{}.new", service.kind));
        let _ = fs::remove_file(&draft); // of a sign-in that never ended
        let done = write_private(&draft, &all).and_then(|()| if reused { Ok(()) } else { self.sign_in(&draft, stop, ask) }).and_then(|()| {
            let name = (1..).map(|n| if n == 1 { service.name.to_owned() } else { format!("{} {n}", service.name) });
            let name = name.into_iter().find(|n| !self.file(n).exists() && !self.folder(n).exists()).expect("numbers never end");
            fs::rename(&draft, self.file(&name)).map_err(text)?;
            Ok(name)
        });
        let _ = fs::remove_file(&draft);
        let name = done?;
        if let Err(e) = self.install(&name) {
            let _ = self.remove(&name);
            return Err(e);
        }
        Ok(name)
    }

    /// Signs in to a drive that is there already, for when the old sign-in has ended.
    pub fn renew(&self, name: &str, stop: &Stop, ask: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
        let draft = self.settings.join(".again.new");
        let _ = fs::remove_file(&draft);
        let old = fs::read_to_string(self.file(name)).map_err(text)?;
        let done = write_private(&draft, &old).and_then(|()| self.sign_in(&draft, stop, ask)).and_then(|()| {
            // rclone writes to its settings while it runs, which must not undo the new sign-in.
            let _ = self.systemctl(&["stop", &Self::unit(name)]);
            fs::rename(&draft, self.file(name)).map_err(text)
        });
        let _ = fs::remove_file(&draft);
        done?;
        self.connect(name)
    }

    /// rclone keeps passwords in a form that cannot be read at a glance. It gets this one through a pipe,
    /// as other users can see the words a program is started with.
    fn hidden(&self, password: &str) -> Result<String, String> {
        let mut child = Command::new(self.rclone()?).args(["obscure", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(text)?;
        child.stdin.take().expect("piped").write_all(password.as_bytes()).map_err(text)?;
        let said = child.wait_with_output().map_err(text)?;
        let hidden = String::from_utf8_lossy(&said.stdout).trim().to_owned();
        if said.status.success() && !hidden.is_empty() { Ok(hidden) } else { Err("The password could not be stored".into()) }
    }

    /// Goes through rclone's questions one by one. It opens the browser itself where that is needed.
    fn sign_in(&self, file: &Path, stop: &Stop, ask: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
        let mut more: Vec<String> = vec![];
        for _ in 0..40 {
            let said = self.step(file, &more, stop)?;
            let state = said["State"].as_str().unwrap_or_default();
            if let Some(why) = said["Error"].as_str().filter(|e| !e.is_empty()) {
                return Err(why.lines().next().unwrap_or_default().to_owned());
            }
            if state.is_empty() {
                return Ok(());
            }
            let option = &said["Option"];
            let result = match answer(state, option) {
                Some(result) => result,
                None => ask(option["Help"].as_str().unwrap_or_default()).ok_or(CANCELLED)?,
            };
            more = ["--continue", "--state", state, "--result", &result].map(str::to_owned).to_vec();
        }
        Err("The sign-in did not come to an end".into())
    }

    fn step(&self, file: &Path, more: &[String], stop: &Stop) -> Result<Value, String> {
        let mut child = Command::new(self.rclone()?)
            .args(["config", "update", "drive", "--non-interactive", "--config"])
            .arg(file)
            .args(more)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(text)?;
        let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        *stop.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        if stop.stopped.load(SeqCst) {
            stop.stop(); // it was asked just before there was anything to stop
        }
        let errors = std::thread::spawn(move || {
            let mut said = vec![];
            let _ = err.read_to_end(&mut said);
            String::from_utf8_lossy(&said).into_owned()
        });
        let mut said = vec![];
        let _ = out.read_to_end(&mut said);
        let errors = errors.join().unwrap_or_default();
        let child = stop.child.lock().unwrap_or_else(|e| e.into_inner()).take();
        let status = child.expect("put there above").wait().map_err(text)?;
        if stop.stopped.load(SeqCst) {
            return Err(CANCELLED.into());
        }
        if !status.success() {
            return Err(complaint(&errors));
        }
        serde_json::from_slice(&said).map_err(|_| "rclone gave an answer that Navigator does not understand".into())
    }

    fn unit_text(&self, name: &str) -> Result<String, String> {
        let (rclone, folder) = (self.rclone()?.to_string_lossy(), self.folder(name));
        let (folder, file, cache) = (folder.to_string_lossy(), self.file(name), self.cache.join(name));
        Ok(format!(
            "# Made by Navigator\n[Unit]\nDescription={name} in Navigator\nStartLimitIntervalSec=0\n\n[Service]\nType=notify\n\
             ExecStartPre=-fusermount3 -uz {at}\nExecStartPre=mkdir -p {at}\n\
             ExecStart={rclone} mount drive: {at} --config {file} --cache-dir {cache} --vfs-cache-mode full --vfs-cache-max-size 5G --devname {title}{only}\n\
             ExecStopPost=-fusermount3 -uz {at}\nExecStopPost=-rmdir {at}\nSuccessExitStatus=143\nRestart=on-failure\nRestartSec=30\n\n[Install]\nWantedBy=default.target\n",
            at = word(&folder),
            rclone = word(&rclone),
            file = word(&file.to_string_lossy()),
            cache = word(&cache.to_string_lossy()),
            title = word(name),
            only = if fs::read_to_string(&file).is_ok_and(|s| s.lines().any(|l| l == PHOTOS)) { " --read-only --dir-cache-time 1h" } else { "" },
        ))
    }

    fn systemctl(&self, args: &[&str]) -> Result<(), String> {
        let said = Command::new(&self.systemctl).arg("--user").args(args).output().map_err(text)?;
        if said.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&said.stderr).trim().to_owned()) }
    }

    /// Connects a drive now and at every login, and puts it on the desktop.
    fn install(&self, name: &str) -> Result<(), String> {
        fs::create_dir_all(&self.units).map_err(text)?;
        fs::write(self.units.join(Self::unit(name)), self.unit_text(name)?).map_err(text)?;
        self.systemctl(&["daemon-reload"])?;
        self.systemctl(&["enable", &Self::unit(name)])?;
        self.connect(name)?;
        if let Some(desktop) = self.desktop.as_ref().filter(|d| d.is_dir()) {
            // A drive works without this, so a problem here is no reason to stop.
            let _ = std::os::unix::fs::symlink(self.folder(name), free_name(&desktop.join(name), false));
        }
        Ok(())
    }

    /// Connects a drive and waits until its folder is there.
    pub fn connect(&self, name: &str) -> Result<(), String> {
        let started = self.systemctl(&["restart", &Self::unit(name)]);
        for _ in 0..20 {
            if self.connected(name) {
                return Ok(());
            }
            if started.is_err() {
                break;
            }
            sleep(Duration::from_millis(100));
        }
        Err(format!("{name} did not connect. Check the internet connection, or sign in again"))
    }

    /// How many files are still to be uploaded.
    pub fn waiting(&self, name: &str) -> usize {
        fn count(folder: &Path) -> usize {
            let entries = fs::read_dir(folder).into_iter().flatten().flatten();
            entries
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => count(&e.path()),
                    Ok(t) if t.is_file() => {
                        let about: Value = fs::read(e.path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
                        usize::from(about["Dirty"] == true)
                    }
                    _ => 0,
                })
                .sum()
        }
        count(&self.cache.join(name).join("vfsMeta"))
    }

    /// Forgets a drive. Nothing in the cloud is touched.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        let (unit, folder) = (Self::unit(name), self.folder(name));
        let _ = self.systemctl(&["disable", "--now", &unit]);
        if self.connected(name) {
            return Err(format!("{name} is still in use. Close the files that are open on it, then try again"));
        }
        for file in [self.units.join(&unit), self.file(name)] {
            match fs::remove_file(file) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(text(e)),
                _ => (),
            }
        }
        let _ = self.systemctl(&["daemon-reload"]);
        let _ = fs::remove_dir(&folder); // only if empty
        let _ = fs::remove_dir_all(self.cache.join(name));
        for link in self.desktop.iter().flat_map(fs::read_dir).flatten().flatten() {
            if fs::read_link(link.path()).is_ok_and(|to| to == folder) {
                let _ = fs::remove_file(link.path());
            }
        }
        Ok(())
    }
}

impl Default for Cloud {
    fn default() -> Self {
        Self::new()
    }
}

fn write_private(path: &Path, content: &str) -> Result<(), String> {
    let file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path);
    file.and_then(|mut f| f.write_all(content.as_bytes())).map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_codes_are_left_to_the_user() {
        let ask = |name: &str, usual: &str, first: &str| answer("s", &json!({"Name": name, "DefaultStr": usual, "Examples": [{"Value": first}]}));
        assert_eq!(ask("config_2fa", "", ""), None);
        assert_eq!(ask("config_2fa_sms", "", ""), None);
        assert_eq!(ask("config_is_local", "false", "").unwrap(), "true");
        assert_eq!(ask("config_change_team_drive", "false", "true").unwrap(), "false");
        assert_eq!(ask("config_type", "onedrive", "x").unwrap(), "onedrive");
        assert_eq!(ask("config_driveid", "", "b!123").unwrap(), "b!123");
        assert_eq!(answer("client_id_warning", &json!({"Name": "x", "DefaultStr": "false"})).unwrap(), "true");
        assert_eq!(answer("s", &Value::Null).unwrap(), "");
    }

    #[test]
    fn unit_words_stay_whole() {
        assert_eq!(word(r#"/a b/50%/$HOME/"x"\"#), r#""/a b/50%%/$$HOME/\"x\"\\""#);
    }

    #[test]
    fn complaints_are_short() {
        assert_eq!(complaint("Usage: x\n2026/12/29 NOTICE: Fatal error: bad password"), "bad password");
        assert!(complaint("CRITICAL: Fatal error: couldn't find backend for type \"iclouddrive\"").contains("newest"));
        assert_eq!(complaint(""), "The sign-in did not work");
    }
}
