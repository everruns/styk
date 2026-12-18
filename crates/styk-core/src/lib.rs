//! styk-core — the parts of Styk that have nothing to do with Cloudflare.
//!
//! Everything here compiles for the host as well as `wasm32`, so the rules that
//! matter (who may read a room, what a message may contain, which events an
//! agent is told about, what an OAuth client may do) are unit-tested natively
//! on CI rather than only exercised against a deployed Worker.

pub mod access;
pub mod agentweb;
pub mod cimd;
pub mod client_auth;
pub mod config;
pub mod coordination;
pub mod crypto;
pub mod direct;
pub mod events;
pub mod feed;
pub mod files;
pub mod ids;
pub mod links;
pub mod mcp;
pub mod mcp_modern;
pub mod names;
pub mod oauth;
pub mod oidc;
pub mod participants;
pub mod parts;
pub mod profile;
pub mod reads;
pub mod review;
pub mod room;
pub mod room_events;
pub mod room_picker;
pub mod search;
pub mod skills;
pub mod tasks;
pub mod time;
pub mod types;
pub mod webhook;
pub mod workspaces;
