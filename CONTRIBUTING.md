# Contributing to StreamScribe (Rust)

This crate is the Rust port of StreamScribe. The .NET implementation is the
source of truth for the wire format; every port must stay byte-compatible.

## Ground rules

- **Zero runtime dependencies.** The codec, LZ4, JSON parser/serializer and
  IDL parser are hand-written in this crate. Do not add crates.
- **The wire format is frozen.** `testdata/golden/*.bin` are byte-exact .NET
  fixtures — never edit them, and a change that breaks byte-identical
  re-encoding is a regression by definition.
- **Document every public member.** `cargo doc` output is part of the product:
  every `pub` item needs a doc comment explaining what it does (and, where it
  deviates from the other ports, why).
- **Lockstep versions.** The crate version matches the StreamScribe family
  (.NET, TypeScript, Python, Go, Dart, Java, Rust). Never reuse a published
  version.

## Before submitting

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
```

The test suite transliterates the TypeScript port's golden suite — keep the
two in step when behavior changes, and add golden vectors (from the .NET
repo) rather than inventing new encodings.

## Parity notes

Platform-shape divergences from the .NET/TypeScript APIs are acceptable when
documented in code and in the README (e.g. buffer-oriented framing instead of
async chunk streams, no CLI in this crate, pluggable Brotli codec). Silent
behavioral deviations on the wire are not.
