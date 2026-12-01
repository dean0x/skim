//! Model-free comparison harness, separate from the search quality gate.

#[cfg(unix)]
pub mod arms;
#[cfg(unix)]
pub mod fetch;
#[cfg(unix)]
pub mod parse;
#[cfg(unix)]
pub mod pipeline;
#[cfg(unix)]
pub mod report;
#[cfg(unix)]
mod rg_scope;
pub mod sandbox;
#[cfg(unix)]
pub mod score;
pub mod tasks;
#[cfg(unix)]
pub mod tools;

#[cfg(unix)]
pub mod tokens;
