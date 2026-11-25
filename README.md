# What

OneSearch is a fast, local code and session search tool for humans and agents
to start grokking on projects. It helps agents get the information they need
quickly, with less back and forth, so they spend less time and fewer tokens
completing a task.

**Curious?**  [Overview](docs/onesearch.html) · [Mental
model](docs/mental-model.md)

**Want to try?**
```bash
curl -fsSL https://raw.githubusercontent.com/oneness/OneSearch-dist/main/install.sh | bash
```

# Contributing

Run the checks CI runs before committing:

```sh
./check
```

It runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and
`cargo test`. See the [style guide](docs/style-guide.md) for conventions.

# License

MIT — see [LICENSE](LICENSE).
