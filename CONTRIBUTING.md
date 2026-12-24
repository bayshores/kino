# Contributing

Bug reports, ideas and pull requests are welcome. You do not need to ask before opening an issue.

## Report a bug or suggest an idea

[Open an issue](https://github.com/bayshores/kino/issues/new/choose) and pick a form. For a security
problem, follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

Issues are public. Leave out private names, emails, keys and file paths.

## Change the code

1. **Find or open an issue.** Comment that you are starting, with your branch and the files you will
   touch. If someone is on it already, agree with them first, so nobody builds the same thing twice.
   New here? Look for
   [good first issue](https://github.com/bayshores/kino/labels/good%20first%20issue).
2. **Build it.** You need macOS 14 or newer on Apple silicon, a current Rust toolchain and the Xcode
   command-line tools.

   ```sh
   brew install ffmpeg gifski
   cargo run --release -p kino-app
   ```

3. **Make one small change**, with one small test for it. A bug fix starts with a test that fails for
   that bug.
4. **Check it.** CI runs all of these on your pull request too.

   ```sh
   cargo test --locked -p <crate>
   cargo fmt --all -- --check
   cargo clippy --locked --no-deps --workspace --all-targets -- -D warnings
   python3 scripts/code-health.py
   python3 scripts/neutral-names.py
   ```

5. **Open a pull request** that names the issue, for example `Fixes #12`. It lands on main as
   one commit with the pull request's title, so keep that to 72 characters and say what changed.

## Working with a coding agent

You can use one. Have it read [AGENTS.md](AGENTS.md) first: that file has the rules for code, layout
and tests. Read the change yourself before you open the pull request, and say what you tested.

## Where things are

- Which crate does what: [docs/code-map.md](docs/code-map.md)
- How the layers fit together: [docs/rust-architecture.md](docs/rust-architecture.md)
- Tests: [docs/testing.md](docs/testing.md)

## License

By contributing, you agree that your work is released under this project's [license](LICENSE)
(AGPL-3.0). Copy code only from Apache-2.0 or MIT projects, and credit them.
