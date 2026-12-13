//! trammel 4.0. Standard library only.

pub mod benchstat;
pub mod canon;
pub mod capsule;
pub mod catalogue;
pub mod cli;
pub mod config;
pub mod contract;
pub mod doctor;
pub mod export;
pub mod goal;
pub mod groups;
pub mod harness;
#[allow(clippy::chunks_exact_to_as_chunks)]
pub mod hash;
pub mod implicit;
pub mod ledger;
pub mod mcp;
pub mod migrate;
pub mod planner;
pub mod json;
pub mod lang;
pub mod root;
pub mod score;
pub mod seam;
pub mod similarity;
pub mod strategies;
pub mod store;
#[allow(clippy::items_after_test_module, clippy::manual_is_multiple_of)]
pub mod syntax;
pub mod tools;
pub mod topo;
pub mod verify_fix;
pub mod walk;
pub mod workspace;
pub mod jobs;
pub mod gitref;
pub mod pathlen;
pub mod testfail;
pub mod killtree;
pub mod receipts;
pub mod present;
pub mod ready;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SCHEMA_VERSION: &str = "4.0.0";

