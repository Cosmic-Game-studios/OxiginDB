# Contributing to OxiginDB

A good first contribution can be a smaller SQL example, a test for a confusing error or a fix for a keyboard shortcut. For changes to the file format or public API, start with an [issue](https://github.com/Cosmic-Game-studios/OxiginDB/issues/new/choose) so the compatibility trade-offs are clear.

## Run the project

Fork the repository, clone your fork and create a branch. Use a current stable Rust toolchain. The [README](README.md#build-from-source) lists the commands for each app.

```sh
git switch -c improve-import-errors
cargo test --locked --no-default-features
cargo run --locked --no-default-features -- --memory --file examples/quickstart.sql
```

The first command creates an example branch. Pick a name that describes your change. For the browser app, run `cargo test --locked --no-default-features --features web`. The full build includes the native desktop dependencies.

## Make the change easy to review

- Keep the patch focused. Explain the behavior before and after the change.
- Add a small regression test. Use in-memory or temporary databases with invented data.
- For storage changes, verify reopen, rollback, unsupported files and interruption during writes. Explain what happens to files created by earlier builds.
- For UI changes, show the result and describe keyboard behavior. Keep the English and German Studio controls consistent.
- For performance changes, include the workload, build profile and repeated measurements using the [benchmark guide](BENCHMARK.md).

## Check your branch

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked
git diff --check
```

Open a pull request against `main`. List the checks you ran and anything you could not verify. Keep tokens, personal paths, real customer records and local database files out of logs, screenshots and commits.

By contributing, you agree to make your contribution available under the project's [MIT License](LICENSE). For sensitive reports use the [security policy](SECURITY.md).
