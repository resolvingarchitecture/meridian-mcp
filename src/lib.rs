//! The Meridian tools as a library: the host (`platform-mcp`) mounts `MeridianTools` beside the other apps' tools, and the
//! `meridian-mcp` binary serves them alone. The tools are an rmcp `ServerHandler`, so a host lists and calls them through
//! that interface and needs no other type from here. The folder-to-context choice is a shared file (`contexts::Choices`),
//! which the host writes and the tools read.

pub mod backend;
pub mod change;
pub mod config;
pub mod contexts;
pub mod design_docs;
pub mod install;
pub mod review_report;
pub mod review_sync;
pub mod secrets;
pub mod session;
pub mod setup;
pub mod store;
pub mod tools;
