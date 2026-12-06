//! Goose dev-mode experiment (PuPu#522): tool environments, workers, the shared
//! invocation core and the Goose gateway. Used only when the Host is started in
//! a `--goose-dev-*` mode; no normal route reaches this module.
//!
//! Design: docs/goose-architecture.md sections 5-7, docs/goose-522-implementation-plan.md.
//! Contracts: BC-049 (environments, worker protocol), BC-050 (invocation core).

pub mod adapter;
pub mod canon;
pub mod core;
pub mod devapi;
pub mod env;
pub mod gateway;
pub mod probe;
pub mod projection;
#[cfg(test)]
mod tests;
pub mod worker;
