//! Domain core of the single-model runner: the task loop, its state on disk,
//! the watchdog rules, the lease over one resident engine, and the ports the
//! adapters implement. No process, network or git code lives here.

pub mod agent_host;
pub mod backlog;
pub mod briefing;
pub mod cache_report;
pub mod child_env;
pub mod conflict;
pub mod doctor;
pub mod effort;
pub mod endpoints;
pub mod job;
pub mod lease;
pub mod ledger;
pub mod leftover;
pub mod mcp_servers;
pub mod memory;
pub mod mesh;
pub mod metrics;
pub mod novelty;
pub mod orchestrator;
pub(crate) mod output_limit;
pub mod ownership;
pub mod params;
pub mod ports;
pub mod project;
pub mod quota;
pub mod rfc3339;
pub mod role;
pub mod role_harnesses;
pub mod role_models;
pub mod role_repin;
pub mod session;
pub mod sign_in;
pub mod spec;
pub mod task;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod trail;
pub mod util;
pub mod verify;
pub mod watchdog;
pub mod write_scope;
