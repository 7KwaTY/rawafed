# Contributing

Bug reports are the most useful thing right now, above all from PCs with networks unlike the ones this was tried on. Settings, **Copy log** gives what is needed.

For code:

- `cargo test`, `cargo clippy` and `cargo fmt` should be clean.
- `sudo tests/lab.sh target/release/Rawafed` (Linux) builds a small internet with two shaped lines and runs the whole program in it. A change to how connections are placed or moved needs a check there.
- `tests/smoke.ps1` (Windows, as administrator) starts, merges, downloads and removes the program.
- After changing dependencies: `python3 tests/licenses.py`.

Translations need no code: see "Translate" in the [README](README.md).

`src/core.rs` picks the network for each connection, `src/engine.rs` is the virtual adapter, `src/monitor.rs` checks the networks, `src/download.rs` is the link downloader, `src/win.rs` and `src/window.rs` are Windows and the window, and `ui/index.html` is the page in it.

What you contribute is published under the same license as the rest: the GPL-3.0 with the [additional terms](ADDITIONAL-TERMS.md).
