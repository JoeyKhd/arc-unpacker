## What and why

<!-- What this changes, and why. Name the game or the problem it fixes. -->

## Evidence

<!-- Games, log lines and measurements that show the problem and the fix. No download links to repacks, torrents or game files. -->

## Tests run

<!-- CI runs cargo test, clippy and the 32-bit helpers' build on every pull request. Tick what you ran yourself. -->

- [ ] `cargo test --release`
- [ ] `cargo clippy --all-targets`, with no new warnings
- [ ] The i686 build (`.\build.ps1`, or `cargo build --release --target i686-pc-windows-msvc --bin cls-host --bin unarc-host`)
- [ ] If decoding changed: the comparison with FitGirl's unarc.dll (`cargo test --release --test synthetic unarc -- --ignored`, see CONTRIBUTING.md)

## Byte-identical check

<!-- Which repacks, and how: bench\golden.ps1 (every archive decoded and CRC-checked) or bench\compare.ps1 (a full install compared file by file with the repack's own installer). If the change can't affect what is installed, say why. -->

## Speed

<!-- Only if this claims to be faster: bench\compare.ps1 times on the same PC, for each game the repack's own installer, arc-unpack before and arc-unpack after. -->

Unless you explicitly state otherwise, this contribution is dual licensed as MIT OR Apache-2.0 (see the README's Licence section), without any additional terms or conditions.
