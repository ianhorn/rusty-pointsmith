# Contributing to Rusty Pointsmith

Bug reports and feature requests are welcome as
[issues](https://github.com/ianhorn/rusty-pointsmith/issues). For a larger change, please open an
issue first so we can agree on the approach.

## Set up

Install Rust with [rustup](https://rustup.rs). The version this project uses is set in
`rust-toolchain.toml`, and rustup installs it on your first build.

On Linux (Debian/Ubuntu) you also need:

```bash
sudo apt-get install libxkbcommon-dev libgtk-3-dev libwayland-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

Run the app with a tile:

```bash
cargo run --release -p pointsmith -- path/to/tile.las
```

## Before you open a pull request

All three must pass. CI runs the same ones.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`cargo fmt --all` fixes formatting for you.

## Guidelines

- **Keep pull requests focused:** one change each.
- **Add a test** when you change reading, saving, classification or export. A bug in those can
  damage someone's data.
- **Never commit point clouds or imagery.** `.las`, `.laz` and `.tif` files are ignored on purpose;
  tests make their own small files.
- **Show visible changes** with a screenshot. No automated check looks at the screen.
- **Say what you did not test**, for example macOS or Linux.

## Layout

| Folder | Contents |
| --- | --- |
| `core/` | LAS/LAZ reading and saving, classes, sections, surfaces and export. No GUI. |
| `imagery/` | Imagery sources and tile fetching. |
| `app/` | The desktop application: user interface and rendering. |

## License

Unless you say otherwise, your contribution is licensed under both MIT and Apache-2.0, like the
rest of the project, with no additional terms.
