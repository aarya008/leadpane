# Contributing

Bug reports, ideas and pull requests are welcome. For a larger change, open an issue first so that we can agree on it before you do the work.

## Before you open a pull request

```
cargo clippy --all-targets -- -D warnings
cargo test
```

GitHub runs the same two checks. The tests read made-up conversations in `tests/fixture` and need no Claude account.

- Test on Windows if you can. It is the only system that is checked automatically.
- Do not copy code from cmux. It is under the GPL, and Leadpane is under the MIT license.
- Use only symbols that the Consolas font has, so that nothing shows as an empty box.
- Never commit a real conversation. History files can hold private paths, code and names.
- After a change to `Cargo.lock`, run `python scripts/licenses.py`.

To try the app without using your Claude plan, set `LEADPANE_CLAUDE` to a program of your own. Leadpane then runs that instead of `claude`, also with the arguments `agents --json --all` and `auth status --json`.

## Making a release

1. Raise the version in `Cargo.toml`, run `cargo build`, and add a section to `CHANGELOG.md`.
2. Commit, then push a tag with the same number, such as `v0.9.1`.

GitHub then tests and builds the program and publishes it on the releases page.
