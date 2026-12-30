# Contributing to Navigator

Thank you for helping. Bug reports, ideas, testing on other systems and code are all welcome.

## Report a problem

[Open an issue](https://github.com/ramjiyanidarshan/Navigator/issues/new/choose). If a file was lost or
damaged, say so first: nothing matters more in a file manager.

## Change the code

1. Install the packages listed in the [README](README.md#install).
2. Pick an issue marked [good first issue](https://github.com/ramjiyanidarshan/Navigator/labels/good%20first%20issue),
   and leave a comment so that nobody else starts on it. For something larger, open an issue before you write code.
3. Fork the repository and make a branch.
4. Run Navigator with `cargo run`, and test it with `cargo test`.
5. Open a pull request that does one thing. Add a picture if it changes how something looks.

The README says what each file in `src` is for.

## Tests

| Command | What it checks | What it needs |
|---|---|---|
| `cargo test` | Copying and moving never lose files, and a bad update is refused | `~/.cache` and `/dev/shm` on different disks, as is usual |
| `tests/run-all.sh` | That, and the app itself with a real mouse and keyboard | GNOME Shell 51 |

The interface tests run in a hidden desktop with its own home folder, so they do not touch your files.
GitHub runs only `cargo test`, so say in your pull request whether you could run the rest.

## Rules for copying files

`src/engine.rs` handles people's files. These rules have no exceptions:

- A file is written under a temporary name, and takes its real name only once it is complete.
- When replacing, the old file stays until the new one is complete.
- When moving to a cloud drive, the original is kept: the upload happens later and may fail.
- Nothing in an archive may be written outside the new folder it is unpacked in, and nothing is replaced.
- When copying from Google Drive through GNOME, a file that does not arrive completely is not kept, and nothing is replaced.
- When moving to another disk, the original is deleted only after its copy is safely on that disk.
- Every change here comes with a test in `tests/engine.rs`, in `tests/extract.rs` for archives or in `tests/fetch.rs` for Google Drive through GNOME.

## Style

- Keep it small. Navigator should stay light, so a new dependency needs a good reason.
- Never read or write files on the main thread if it could take long. The window must not freeze.
- Write messages in plain words: what happened, and what the user can do.
- Match the code around you. It uses long lines, so please do not reformat whole files.

## Using AI

Much of Navigator was written with an AI assistant, and you may use one too. Say which parts it wrote,
test them yourself, and be ready to explain every line. Please write issues and replies in your own words.

## License

By contributing, you agree that your work is shared under the [Apache License 2.0](LICENSE), like the
rest of Navigator.
