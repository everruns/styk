//! styk-server — the Cloudflare Worker. Routing, storage and HTTP only; the
//! board's rules live in `styk-core`.

mod admit;
mod agent_join;
mod agents_watch;
mod app;
mod binding;
mod clients;
mod coordination;
mod db;
mod drive;
mod events;
mod http;
mod idp;
mod mcp_http;
mod oauth_endpoints;
mod pages;
mod people;
mod people_pages;
mod review;
mod review_events;
mod review_files;
mod review_pages;
mod tools;
mod webhooks;
mod workspace_tools;
