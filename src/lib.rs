//! trammel 4.0. Standard library only.

pub mod attempt_fail;
pub mod attempt_tools;
pub mod benchstat;
pub mod canon;
pub mod capsule;
pub mod catalogue;
pub mod cli;
pub mod commit_gate;
pub mod compact_io;
pub mod config;
pub mod contract;
pub mod doctor;
pub mod export;
pub mod git_meta;
pub mod gitref;
pub mod goal;
pub mod groups;
pub mod harness;
#[allow(clippy::chunks_exact_to_as_chunks)]
pub mod hash;
pub mod host_oracle;
pub mod implicit;
pub mod jobs;
pub mod json;
pub mod killtree;
pub mod lang;
pub mod ledger;
pub mod mcp;
pub mod mcp_frame;
pub mod migrate;
pub mod pathlen;
pub mod planner;
pub mod present;
pub mod ready;
pub mod receipts;
pub mod root;
pub mod score;
pub mod seam;
pub mod similarity;
pub mod snapshot;
pub mod snapshot_git;
pub mod snapshot_rollback;
pub mod spec_lock;
pub mod store;
pub mod strategies;
#[allow(clippy::items_after_test_module, clippy::manual_is_multiple_of)]
pub mod syntax;
pub mod testcounts;
pub mod testfail;
pub mod testskip;
pub mod tools;
pub mod topo;
pub mod trust_exec;
#[allow(clippy::chunks_exact_to_as_chunks, clippy::manual_is_multiple_of)]
pub mod velum;
pub mod verify_fix;
pub mod verify_fix_checks;
pub mod walk;
pub mod workspace;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SCHEMA_VERSION: &str = "4.0.0";
