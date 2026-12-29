# Navigator

[![Tests](https://github.com/ramjiyanidarshan/Navigator/actions/workflows/tests.yml/badge.svg)](https://github.com/ramjiyanidarshan/Navigator/actions/workflows/tests.yml)

A light file manager for Linux, written in Rust with GTK 4 and libadwaita. It has icon, list and
column views, tabs, and a live speed graph while files are copied or moved.

![A copy in progress, with its speed graph](docs/transfers.png)

![Folders side by side in columns](docs/columns.png)

## Features

- Icon, list and side-by-side column views, with previews of images
- Expandable folders in the list, tabs, and search through sub-folders
- Transfers with a speed graph, time left, pause and cancel
- Copy and paste that also works with GNOME Files
- Undo for renames and for moves on the same disk

Files are copied under a temporary name first, so a cancelled copy or a full disk never
leaves a half-written file. When moving to another disk, each original is deleted only
after its copy is complete.

## Install

Navigator needs GTK 4.16 and libadwaita 1.6 or newer, and Rust 1.92 or newer to build it.
On Ubuntu and Debian:

```bash
sudo apt install cargo pkg-config libgtk-4-dev libadwaita-1-dev libgnome-desktop-4-dev
```

Then, from this folder:

```bash
./install.sh
```

This builds Navigator and installs it for your user only. The first build downloads its Rust
libraries and takes a few minutes. Use `./install.sh uninstall` to remove it. Quick Look (Space)
needs the `gnome-sushi` package.

To install it for everyone:

```bash
cargo build --release && sudo PREFIX=/usr/local ./install.sh
```

To make a `.deb` package in `dist`, install `dpkg-dev` and run `./package-deb.sh`.

## Shortcuts

| Action | Keys |
|---|---|
| Icons, list, columns | Ctrl+1, Ctrl+2, Ctrl+3 |
| New tab, close tab, reopen tab | Ctrl+T, Ctrl+W, Ctrl+Shift+T |
| Back, forward, up | Alt+Left, Alt+Right, Alt+Up |
| Search | Ctrl+F |
| Rename, new folder | F2, Ctrl+Shift+N |
| Get Info, Quick Look | Ctrl+I, Space |
| Hidden files | Ctrl+H |
| Undo | Ctrl+Z |

## Develop

Run it without installing:

```bash
cargo run
```

| File | Purpose |
|---|---|
| `src/engine.rs` | Copies and moves files. No interface code |
| `src/model.rs` | Reads folders and searches them |
| `src/thumbs.rs` | Small previews of images, videos and PDFs |
| `src/views.rs` | Icon, list and column views |
| `src/transfers.rs` | Transfer window and speed graph |
| `src/window.rs` | Windows, tabs and actions |
| `src/app.rs` | Settings and what all windows share |

Run the copy safety tests, which use only temporary folders:

```bash
cargo test
```

Run every test, with the interface tests in a hidden desktop (needs GNOME Shell 51):

```bash
tests/run-all.sh
```

## Known limits

- The graph covers transfers started in Navigator, not in other apps.
- Undo does not cover moves between disks.
- Dragging to and from other apps, ejecting real drives and emptying the Trash have no automated tests yet.

## Contributing

Bug reports, ideas and code are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to start, and
issues marked [good first issue](https://github.com/ramjiyanidarshan/Navigator/labels/good%20first%20issue)
are small and explained in detail.

## How it was made

Navigator is directed by Darshan Ramjiyani. Its Rust code, tests and documentation were written largely
by Claude, an AI assistant. The [tests](tests) check that copying and moving files is safe.

## License

Copyright 2026 Darshan Ramjiyani and Dwaidh Labs.

Licensed under the [Apache License 2.0](LICENSE).
