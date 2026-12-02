# Contributing

Bug reports and pull requests are welcome.

## Building

Install the GStreamer, fontconfig and libxkbcommon development packages for your distro (see [docs/installing.md](docs/installing.md)), then:

```sh
cargo build --release
cargo test
cargo fmt --check
```

`clip-recorder --test-source` records a test pattern instead of the screen, which is handy when you have no portal available.

## Scope

The app is Linux and x86_64 only for now. The OS-specific code lives in `src/platform/linux/`.

## Reporting bugs

Please include your distro, desktop/compositor, GPU, GStreamer version (`gst-inspect-1.0 --version`) and the output of `clip-recorder status`. Run with `GST_DEBUG=3` if the problem is capture or encoding.

## Releasing (maintainer)

Bump `version` in `Cargo.toml`, merge, then push a matching tag (`git tag v0.2.4 && git push origin v0.2.4`). The Release workflow builds and uploads the tarball and AppImage with checksums.
