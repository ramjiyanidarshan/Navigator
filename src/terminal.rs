// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Opens a terminal in a folder.
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::ffi::{OsStr, OsString};
use std::path::Path;

/// Each program, with what comes before the folder. One that ends in "=" is joined to it.
/// The first is the desktop's own way to find the terminal the user chose.
const TERMINALS: [(&str, &[&str]); 11] = [
    ("xdg-terminal-exec", &["--dir="]),
    ("ptyxis", &["--new-window", "--working-directory="]),
    ("gnome-terminal", &["--working-directory="]),
    ("kgx", &["--working-directory="]),
    ("konsole", &["--workdir"]),
    ("xfce4-terminal", &["--working-directory="]),
    ("kitty", &["--directory="]),
    ("alacritty", &["--working-directory"]),
    ("foot", &["--working-directory="]),
    ("x-terminal-emulator", &[]),
    ("xterm", &[]),
];

fn command(program: &str, before: &[&str], folder: &Path) -> Vec<OsString> {
    let mut all: Vec<OsString> = [program].iter().chain(before).map(Into::into).collect();
    match before.last() {
        Some(last) if last.ends_with('=') => all.last_mut().expect("just added").push(folder),
        Some(_) => all.push(folder.into()),
        None => (), // it starts in the folder it is started from
    }
    all
}

pub fn open(display: &gdk::Display, folder: &Path) -> Result<(), String> {
    let found = TERMINALS.iter().find(|t| glib::find_program_in_path(t.0).is_some());
    let (program, before) = found.ok_or("No terminal app was found")?;
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
    launcher.set_cwd(folder);
    // Lets the new window come to the front.
    if let Some(token) = display.app_launch_context().startup_notify_id(gio::AppInfo::NONE, &[]) {
        launcher.setenv("XDG_ACTIVATION_TOKEN", token.as_str(), true);
        launcher.setenv("DESKTOP_STARTUP_ID", token.as_str(), true);
    }
    let command = command(program, before, folder);
    launcher.spawn(&command.iter().map(OsString::as_os_str).collect::<Vec<&OsStr>>()).map(drop).map_err(|e| format!("The terminal did not open: {}", e.message()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_stays_one_word() {
        let folder = Path::new("/a b/$(c)");
        assert_eq!(command("t", &["--new", "--dir="], folder), ["t", "--new", "--dir=/a b/$(c)"]);
        assert_eq!(command("t", &["--dir"], folder), ["t", "--dir", "/a b/$(c)"]);
        assert_eq!(command("t", &[], folder), ["t"]);
    }
}
