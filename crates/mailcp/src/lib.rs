//! Mail over IMAP and SMTP: the library half of rust-mailcp (https://github.com/ortic/rust-mailcp),
//! taken into Agora for people's mail connectors. Agora builds a [`config::Config`] per person,
//! calls the tools of [`tools::all`] in-process and reads new-mail events from [`watch::Hub`].
//! The command line, the setup wizard and the MCP transports of the original aren't part of it.
//!
//! Differences from upstream, because this runs on a server for many people: secrets are always
//! literal (no `env:`, `file:` or `cmd:` references), and [`net::forbid_private`] keeps
//! connections away from loopback and private addresses. `watch::start` returns its tasks, and
//! IDLE is refreshed every 2 minutes (see `watch::IDLE_REFRESH`).
#![allow(clippy::all, dead_code)]

pub mod app;
pub mod config;
pub mod delivery;
pub mod ics;
pub mod imap;
pub mod index;
pub mod mail;
pub mod mcp;
pub mod mutf7;
pub mod net;
pub mod oauth;
pub mod oscal;
pub mod otp;
pub mod prompts;
pub mod queue;
pub mod smtp;
pub mod tools;
pub mod watch;
