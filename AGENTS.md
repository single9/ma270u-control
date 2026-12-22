# ma270u-control

Linux control tool for the BenQ MA270U. See `README.md` for program structure and known limitations.

## Hardware safety

`cargo test` does not touch the monitor; `ma270u set`, `profile apply` and `tray` change the screen the user is looking at.

- When testing the UI or command flows, set `MA270U_DRY_RUN=1`, which only prints the values that would be written.
- When a real hardware write is needed, first save all values with `ma270u get`, restore them one by one afterwards, then compare the output before and after. With Brightness Intelligence (`bi`) on, brightness drifts by itself, so a different brightness does not mean the restore failed.
- `input` and `usbc-config` can blank the screen or disconnect USB devices; get the user's consent before writing them.
- Point `XDG_CONFIG_HOME` at a temporary directory to protect the user's profiles and automation rules. Only one `tray` can run, so first make sure the user is not using it.

The UI flow test needs a desktop and a monitor and is skipped by default. After changing `src/gui.rs`, run:

```bash
XDG_CONFIG_HOME=$(mktemp -d) MA270U_DRY_RUN=1 cargo test gui_flow -- --ignored --nocapture
```

## Adding monitor settings

VCP codes need a source (verified on real hardware, or the DDC/CI specification); mark guessed values as such in the label and in `README.md`. The monitor silently drops writes it does not accept, so always write through `Monitor::write`, which reads the value back to confirm it.

## Rust

Lints already forbid `unsafe` and panicking code. What they do not cover:

- Make exceptions with `#[expect(clippy::<lint>, reason = "...")]`, scoped to a single function.
- Use `anyhow` for errors, with `.context()` saying what was being done when it failed. Comment why when a `Result` is deliberately ignored.
- Keep functions to about 40 lines; write Rustdoc for public items.
- Behaviour changes need unit tests, including error paths. Wait for a definite condition, not a fixed time; pass environment details such as paths in as parameters.
- When adding a dependency, explain why in the commit.

When reviewing code, or for cases not covered above, follow the Rust API Guidelines and the conventions of the surrounding code.

## Languages

Code comments, Rustdoc and `README.md` are in English; `README.zh-TW.md` and `po/zh_TW.po` are in Traditional Chinese as used in Taiwan. When you change one README, update the other.

Every user-visible UI, command line and error string in Rust code is an English `msgid` passed through `tr` or `tf`, with its Traditional Chinese translation in `po/zh_TW.po`. When you add or change a string, update both `po/ma270u.pot` and `po/zh_TW.po`.

Typography rules for Chinese content, including translations:

- Use half-width parentheses, with a space before the opening one and none inside: `背光控制 (HDR)`.
- Put a space between Chinese and Latin letters, digits or inline code; use full-width punctuation, and 「」 for quotation marks.
- In Markdown documents, wrap file names, paths, commands and identifiers in backticks. This does not apply to plain-text CLI messages such as stderr output.
- 「項目」 means a setting (item); write 「專案」 for a project; the monitor's setting numbers are called 「VCP 碼」.

When writing whole passages or unsure of a term, use the technical vocabulary common in Taiwan and avoid Mainland China usage.

## Commits

Commit only when all of these pass; write commit messages in English as Conventional Commits.

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

## Releases

Pushing to `main` can publish a release, so get the user's consent before pushing. After the checks pass, `release.yml` has `git-cliff` pick the version from the commits since the last tag, updates `Cargo.toml`, `Cargo.lock` and `CHANGELOG.md`, commits them back to `main`, and creates the tag and GitHub Release. Do not edit the versions or changelog in these files by hand; after a release, `git pull` before continuing.

The commit type decides whether a release happens, and the subject goes straight into the changelog:

- `feat`: bumps the minor version (0.2.0 → 0.3.0).
- `fix`, `perf`, `revert`: bump the patch version (0.2.0 → 0.2.1).
- Breaking changes (`!` or `BREAKING CHANGE`): any type releases; bumps the minor version.
- Other types (`docs`, `ci`, `chore`, `refactor`, etc.): no release and no changelog entry. Do not use `fix` for fixes that only affect developers.

Going to 1.0.0 is manual, and the one case where you edit these files yourself: set the version in `Cargo.toml` and `Cargo.lock`, run `git-cliff --tag v1.0.0 --output CHANGELOG.md`, commit as `chore(release): v1.0.0`, tag that commit `v1.0.0`, and run `git push --atomic origin main v1.0.0`. `release.yml` releases a pushed `v*` tag as it is, after checking that it matches `Cargo.toml`.

The archive name `ma270u-x86_64-linux` appears in both `release.yml` and `install.sh`; change them together.
