# GWay Remote Rust

An incremental Rust implementation of the GWay Remote **control plane**:
authenticated transport, remote execution, typed receipts, dynamic MCP
federation and provider-owned deployment. Application implementations stay
outside the gateway and node runtime.

**Status:** foundation only. No production receiver, authentication service,
deployment or shell execution exists in this repository yet. Do not install
this version on a node or point it at Watchtower.

- [Architecture and boundaries](docs/architecture.md)
- [Contract ownership and corpus](docs/contract-map.md)
- [Vocabulary](docs/glossary.md)
- [Legacy compatibility baseline](docs/legacy-compatibility.md)
- [Incremental migration and work packages](docs/migration.md)
- [Epic #1](https://github.com/arthexis/gway-remote-rust/issues/1)

## Development

The workspace pins the Rust toolchain in `rust-toolchain.toml`.
Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`
and `cargo test --workspace --locked`. The CI workflow performs only hosted
checks/builds, never fleet or Watchtower deployment.

Independent review and test development are part of each increment. Source
and generated test fixtures must not include secrets, real credentials or
private provider data. The license is pending owner selection; no implementation
source from the previous repository is copied here.
