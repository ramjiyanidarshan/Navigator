// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Tests for cloud drives, with stand-ins for rclone and systemctl. Nothing here uses the internet or real settings.
use navigator::cloud::{Cloud, SERVICES, Service, Stop, cancelled};
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Asks what the real one asks, and notes the words it is started with.
const RCLONE: &str = r#"#!/bin/sh
here="$(dirname "$0")"; echo "$@" >> "$here/said"
[ "$1" = version ] && { echo "rclone v1.76.1"; exit; }
[ "$1" = obscure ] && { read -r word; echo "hidden-$(printf %s "$word" | wc -c)"; exit; }
file="$6"; state=; [ "$8" = --state ] && state="$9"; result="${11}"
ask() { echo "{\"State\":\"$1\",\"Option\":{\"Name\":\"$2\",\"Help\":\"$3\",\"DefaultStr\":\"$4\",\"Examples\":$5},\"Error\":\"\",\"Result\":\"\"}"; }
[ -e "$here/slow" ] && exec sleep 30
[ -e "$here/refuse" ] && { echo "2026/12/29 NOTICE: Fatal error: access denied" >&2; exit 1; }
case "$state" in
  '') if grep -q iclouddrive "$file"; then ask 2fa_do config_2fa "enter your code or type 'sms'" "" null; else ask '*oauth-islocal,x,,' config_is_local browser false null; fi ;;
  2fa_do) [ "$result" = 123456 ] || { echo "Error: wrong code" >&2; exit 1; }; echo "trust_token = t" >> "$file"; echo '{"State":"","Option":null,"Error":""}' ;;
  '*oauth'*) [ "$result" = true ] || exit 1; echo "token = secret" >> "$file"; ask pick config_driveid "which" "" '[{"Value":"b!1","Help":"x"},{"Value":"b!2","Help":"y"}]' ;;
  pick) echo "drive_id = $result" >> "$file"; echo '{"State":"","Option":null,"Error":""}' ;;
esac
"#;

/// Makes and removes the folder of the drive, as the real service would.
const SYSTEMCTL: &str = r#"#!/bin/sh
here="$(dirname "$0")"; echo "$@" >> "$here/services"
for unit; do :; done
folder="$(sed -n 's/^ExecStartPre=mkdir -p "\(.*\)"$/\1/p' "$here/units/$unit" 2>/dev/null)"
case "$2" in
  restart) [ -e "$here/offline" ] && { echo failed >&2; exit 1; }; mkdir -p "$folder" ;;
  stop|disable) [ -z "$folder" ] || rmdir "$folder" 2>/dev/null; true ;;
esac
"#;

static NEXT: AtomicU32 = AtomicU32::new(0);

struct World {
    at: PathBuf,
    cloud: Cloud,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.at);
    }
}

impl World {
    fn new() -> Self {
        let at = std::env::temp_dir().join(format!("navigator-cloud-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        fs::create_dir_all(at.join("Desktop")).unwrap();
        for (name, text) in [("rclone", RCLONE), ("systemctl", SYSTEMCTL)] {
            fs::write(at.join(name), text).unwrap();
            fs::set_permissions(at.join(name), Permissions::from_mode(0o755)).unwrap();
        }
        let cloud = Cloud {
            settings: at.join("settings"),
            units: at.join("units"),
            cache: at.join("cache"),
            drives: at.join("Cloud"),
            desktop: Some(at.join("Desktop")),
            rclone: Some(at.join("rclone")),
            systemctl: at.join("systemctl"),
            mounted: |p| p.is_dir(),
        };
        World { at, cloud }
    }

    fn add(&self, service: Service, fields: &[(&str, &str)], code: Option<&str>) -> Result<String, String> {
        self.cloud.add(service, fields, &Stop::default(), &|_| code.map(str::to_owned))
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.at.join(name)).unwrap_or_default()
    }

    /// Nothing may be left of a sign-in that did not work.
    fn clean(&self) {
        for folder in ["settings", "units", "Desktop", "Cloud"] {
            assert_eq!(fs::read_dir(self.at.join(folder)).map_or(0, Iterator::count), 0, "{folder}");
        }
    }
}

const GOOGLE: Service = SERVICES[0];
const APPLE: Service = SERVICES[2];
const MICROSOFT: Service = SERVICES[3];

#[test]
fn a_drive_is_connected_and_put_on_the_desktop() {
    let w = World::new();
    assert_eq!(w.add(MICROSOFT, &[], None).unwrap(), "OneDrive");
    assert_eq!(w.cloud.list(), ["OneDrive"]);
    assert!(w.cloud.connected("OneDrive"));
    assert_eq!(fs::read_link(w.at.join("Desktop/OneDrive")).unwrap(), w.at.join("Cloud/OneDrive"));
    assert_eq!(w.read("settings/OneDrive.conf"), "[drive]\ntype = onedrive\ntoken = secret\ndrive_id = b!1\n");
    let mode = |name: &str| fs::metadata(w.at.join(name)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("settings"), mode("settings/OneDrive.conf")), (0o700, 0o600)); // for the owner only
    assert!(w.read("services").contains("--user enable navigator-cloud-onedrive.service"));
    // A second account gets its own name, and nothing on the desktop is replaced.
    fs::write(w.at.join("Desktop/OneDrive 2"), "mine").unwrap();
    assert_eq!(w.add(MICROSOFT, &[], None).unwrap(), "OneDrive 2");
    assert_eq!((w.cloud.list().len(), w.read("Desktop/OneDrive 2")), (2, "mine".into()));
}

#[test]
fn google_can_use_an_own_id() {
    let w = World::new();
    w.add(GOOGLE, &[("client_id", "me"), ("client_secret", "s3")], None).unwrap();
    assert!(w.read("settings/Google Drive.conf").starts_with("[drive]\ntype = drive\nscope = drive\nclient_id = me\nclient_secret = s3\n"));
    assert!(!w.read("said").contains("s3"));
    assert!(w.add(GOOGLE, &[("client_id", "me\ntype = local")], None).is_err());
    assert_eq!(w.cloud.list(), ["Google Drive"]);
}

#[test]
fn apple_asks_for_a_code_and_the_password_is_never_shown() {
    let w = World::new();
    let fields = [("apple_id", "a@b.c"), ("password", "pass word")];
    assert_eq!(w.add(APPLE, &fields, Some("999999")).unwrap_err(), "wrong code");
    w.clean();
    assert!(cancelled(&w.add(APPLE, &fields, None).unwrap_err()));
    w.clean();
    w.add(APPLE, &fields, Some("123456")).unwrap();
    assert!(w.read("settings/iCloud Drive.conf").contains("password = hidden-9\n"));
    assert!(!w.read("said").contains("pass word") && !w.read("settings/iCloud Drive.conf").contains("pass word"));
}

#[test]
fn photos_use_the_sign_in_of_icloud_drive() {
    let w = World::new();
    let photos = SERVICES[4];
    assert!(w.cloud.shared(photos).is_none());
    w.add(APPLE, &[("apple_id", "a@b.c"), ("password", "p")], Some("123456")).unwrap();
    assert!(w.cloud.shared(APPLE).is_none());
    let drive = w.read("settings/iCloud Drive.conf");
    assert_eq!(w.add(photos, &[], None).unwrap(), "iCloud Photos"); // asks for no code
    assert_eq!(w.read("settings/iCloud Photos.conf"), drive.replace("iclouddrive\n", "iclouddrive\nservice = photos\n"));
    assert_eq!(w.read("settings/iCloud Drive.conf"), drive);
    assert!(w.read("units/navigator-cloud-icloud-photos.service").contains(" --read-only --dir-cache-time 1h\n"));
    assert!(!w.read("units/navigator-cloud-icloud-drive.service").contains("--read-only"));
}

#[test]
fn a_failed_sign_in_leaves_nothing_behind() {
    let w = World::new();
    for (problem, says) in [("refuse", "access denied"), ("offline", "Dropbox did not connect")] {
        fs::write(w.at.join(problem), "").unwrap();
        let why = w.add(SERVICES[1], &[], None).unwrap_err();
        assert!(why.contains(says), "{why}");
        w.clean();
        fs::remove_file(w.at.join(problem)).unwrap();
    }
}

#[test]
fn a_sign_in_can_be_stopped() {
    let w = World::new();
    fs::write(w.at.join("slow"), "").unwrap();
    let (stop, started) = (Arc::new(Stop::default()), Instant::now());
    let other = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        other.stop();
    });
    assert!(cancelled(&w.cloud.add(MICROSOFT, &[], &stop, &|_| None).unwrap_err()));
    assert!(started.elapsed() < Duration::from_secs(5));
    w.clean();
}

#[test]
fn signing_in_again_keeps_the_old_sign_in_until_it_works() {
    let w = World::new();
    w.add(MICROSOFT, &[], None).unwrap();
    let old = w.read("settings/OneDrive.conf");
    fs::write(w.at.join("refuse"), "").unwrap();
    assert!(w.cloud.renew("OneDrive", &Stop::default(), &|_| None).is_err());
    assert_eq!(w.read("settings/OneDrive.conf"), old);
    fs::remove_file(w.at.join("refuse")).unwrap();
    w.cloud.renew("OneDrive", &Stop::default(), &|_| None).unwrap();
    assert!(w.read("settings/OneDrive.conf").len() > old.len() && w.cloud.connected("OneDrive"));
    assert_eq!(w.cloud.list(), ["OneDrive"]);
}

#[test]
fn removing_a_drive_touches_nothing_else() {
    let w = World::new();
    w.add(MICROSOFT, &[], None).unwrap();
    fs::write(w.at.join("Desktop/letter"), "mine").unwrap();
    // Files on a drive that will not let go must survive.
    fs::write(w.at.join("Cloud/OneDrive/open"), "precious").unwrap();
    assert!(w.cloud.remove("OneDrive").unwrap_err().contains("still in use"));
    assert_eq!((w.read("Cloud/OneDrive/open"), w.cloud.list().len()), ("precious".into(), 1));
    fs::remove_file(w.at.join("Cloud/OneDrive/open")).unwrap();
    w.cloud.remove("OneDrive").unwrap();
    assert_eq!((w.cloud.list().len(), w.read("Desktop/letter")), (0, "mine".into()));
    assert!(fs::symlink_metadata(w.at.join("Desktop/OneDrive")).is_err());
    assert!(!w.at.join("units/navigator-cloud-onedrive.service").exists());
}

#[test]
fn files_that_still_wait_for_upload_are_counted() {
    let w = World::new();
    let meta = w.at.join("cache/OneDrive/vfsMeta/drive/sub");
    fs::create_dir_all(&meta).unwrap();
    fs::write(meta.join("a"), r#"{"Size": 1, "Dirty": true}"#).unwrap();
    fs::write(meta.join("b"), r#"{"Size": 1, "Dirty": false}"#).unwrap();
    assert_eq!((w.cloud.waiting("OneDrive"), w.cloud.waiting("Dropbox")), (1, 0));
}
