# What

[![License: MITNC-1.0](https://img.shields.io/badge/License-MITNC--1.0-red.svg)](https://github.com/the-shop/mitnc/blob/main/LICENSE)

OneSearch is a fast, local code and session search tool for humans and agents
to start grokking on projects. It helps agents get the information they need
quickly, with less back and forth, so they spend less time and fewer tokens
completing a task.

**Curious?**  [Overview](https://www.birkey.co/OneSearch/) · [Mental
model](docs/mental-model.md)

**Want to try?**
```bash
curl -fsSL https://raw.githubusercontent.com/oneness/OneSearch/main/install.sh | bash
```

# Contributing

Run the checks CI runs before committing:

```sh
./check
```

It runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and
`cargo test`. See the [style guide](docs/style-guide.md) for conventions.

# License

MITNC-1.0 — see [LICENSE](LICENSE).
