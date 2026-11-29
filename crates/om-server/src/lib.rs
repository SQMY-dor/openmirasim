//! OpenMirasim central server library.
//!
//! Module ownership follows `docs/roadmap.md` §3:
//! - hark: `db`, `acp`, `orchestrator`, `sandbox`, `workspace`, `approval`, `auth`, `proxy`, `scheduler`
//! - Antigravity: `api`, `harness`, `pty`

pub mod acp;
pub mod api;
pub mod approval;
pub mod auth;
pub mod db;
pub mod harness;
pub mod orchestrator;
pub mod proxy;
pub mod pty;
pub mod sandbox;
pub mod scheduler;
pub mod stream;
mod team;
pub mod workspace;
