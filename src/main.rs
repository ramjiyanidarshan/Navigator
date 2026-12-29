// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
use gtk::glib::ExitCode;
use gtk::prelude::ApplicationExtManual;
use std::os::unix::process::CommandExt;

fn main() -> ExitCode {
    // The updater asks a new version this before it trusts it.
    if std::env::args_os().nth(1).is_some_and(|a| a == "--version") {
        println!("navigator {}", navigator::update::VERSION);
        return ExitCode::SUCCESS;
    }
    let app = navigator::app::App::new();
    let code = app.run();
    if let Some((program, folders)) = app.restart_with() {
        eprintln!("Could not restart: {}", std::process::Command::new(program).args(folders).exec());
    }
    code
}
