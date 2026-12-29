// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
use gtk::prelude::ApplicationExtManual;

fn main() -> gtk::glib::ExitCode {
    navigator::app::App::new().run()
}
