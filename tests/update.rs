// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Updates from a pretend GitHub on this computer. A bad update must never replace a working program.
use navigator::update::{Kind, Source, check, install, part};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const NEW: &str = "#!/bin/sh\necho navigator 1.1.0\n";
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct World {
    folder: PathBuf,
    source: Source,
    kind: Kind,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn sha256(data: &str) -> String {
    gtk::glib::compute_checksum_for_string(gtk::glib::ChecksumType::Sha256, data).unwrap().to_string()
}

impl World {
    /// `sent` is what the server sends; `promised` is what the release says it is.
    fn new(tag: &str, sent: &str, promised: &str, elsewhere: bool) -> Self {
        let folder = std::env::temp_dir().join(format!("navigator-update-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        fs::create_dir_all(folder.join("bin")).unwrap();
        let program = folder.join("bin/navigator");
        fs::write(&program, "old").unwrap();
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let name = format!("navigator-{}", std::env::consts::ARCH);
        let release = serde_json::json!({"tag_name": tag, "assets": [
            {"name": "navigator_1.1.0_other.deb", "browser_download_url": format!("{base}/get/wrong"), "size": 3, "digest": format!("sha256:{}", sha256("bad"))},
            {"name": name, "browser_download_url": format!("{base}/{}/new", if elsewhere { "other" } else { "get" }), "size": promised.len(), "digest": format!("sha256:{}", sha256(promised))},
        ]});
        let pages = HashMap::from([("/latest".to_owned(), release.to_string()), ("/get/new".to_owned(), sent.to_owned())]);
        std::thread::spawn(move || {
            for stream in server.incoming().flatten() {
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let path = lines.next().unwrap_or_default().split(' ').nth(1).unwrap_or_default().to_owned();
                lines.take_while(|l| !l.is_empty()).for_each(drop);
                let (code, body) = pages.get(&path).map_or(("404 Not Found", ""), |b| ("200 OK", b.as_str()));
                let _ = write!(&stream, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let source = Source { latest: format!("{base}/latest"), downloads: format!("{base}/get/"), protocol: "=http" };
        World { folder, source, kind: Kind::Own(program) }
    }

    fn update(&self) -> Result<(), String> {
        let release = check(&self.source, &self.kind, "1.0.0")?.expect("a new version");
        install(&self.source, &self.kind, &release)
    }

    fn program(&self) -> String {
        fs::read_to_string(self.folder.join("bin/navigator")).unwrap()
    }

    /// The old program is still there, and nothing else.
    fn untouched(&self) {
        assert_eq!(self.program(), "old");
        assert_eq!(fs::read_dir(self.folder.join("bin")).unwrap().count(), 1);
    }
}

#[test]
fn a_good_update_takes_the_place_of_the_program() {
    let w = World::new("v1.1.0", NEW, NEW, false);
    w.update().unwrap();
    assert_eq!(w.program(), NEW);
    assert_eq!(fs::metadata(w.folder.join("bin/navigator")).unwrap().permissions().mode() & 0o777, 0o755);
    assert!(!part(&w.kind).unwrap().exists());
}

#[test]
fn the_same_or_an_older_version_is_not_an_update() {
    for tag in ["v1.0.0", "v0.9.0", "nightly"] {
        let w = World::new(tag, NEW, NEW, false);
        assert_eq!(check(&w.source, &w.kind, "1.0.0"), Ok(None), "{tag}");
    }
}

#[test]
fn no_release_yet_is_not_an_error() {
    let mut w = World::new("v1.1.0", NEW, NEW, false);
    w.source.latest += "-missing";
    assert_eq!(check(&w.source, &w.kind, "1.0.0"), Ok(None));
}

#[test]
fn a_changed_download_is_refused() {
    let w = World::new("v1.1.0", &NEW.replace("echo", "ECHO"), NEW, false);
    assert!(w.update().unwrap_err().contains("damaged"));
    w.untouched();
}

#[test]
fn a_program_that_does_not_run_is_refused() {
    for bad in ["not a program", "#!/bin/sh\nexit 1\n", "#!/bin/sh\necho navigator 1.0.5\n"] {
        let w = World::new("v1.1.0", bad, bad, false);
        assert!(w.update().unwrap_err().contains("does not run"), "{bad}");
        w.untouched();
    }
}

#[test]
fn a_download_from_elsewhere_is_ignored() {
    let w = World::new("v1.1.0", NEW, NEW, true);
    assert_eq!(check(&w.source, &w.kind, "1.0.0").unwrap().unwrap().asset, None);
    assert!(w.update().is_err());
    w.untouched();
}

#[test]
fn plain_http_is_refused_for_real_updates() {
    let mut w = World::new("v1.1.0", NEW, NEW, false);
    w.source.protocol = Source::default().protocol;
    assert!(check(&w.source, &w.kind, "1.0.0").is_err());
    w.untouched();
}

#[test]
fn a_copy_installed_another_way_is_only_told() {
    let w = World::new("v1.1.0", NEW, NEW, false);
    let found = check(&w.source, &Kind::Manual, "1.0.0").unwrap().unwrap();
    assert_eq!((found.version.as_str(), found.asset), ("1.1.0", None));
}
