//! Agora: an internal AI platform. Chat with Claude, OpenAI-compatible and local models, with
//! single sign-on, usage tracking and budgets, tracked web search and a tamper-evident audit log.

pub mod agents;
pub mod app;
pub mod audit;
pub mod auth;
pub mod catalog;
pub mod chat;
pub mod cloud;
pub mod config;
pub mod connectors;
pub mod crypto;
pub mod desktop;
pub mod error;
pub mod gate;
pub mod llm;
pub mod maintenance;
pub mod mcp;
pub mod mcp_auth;
pub mod queue;
pub mod routes;
pub mod schedule;
pub mod settings;
pub mod sso;
pub mod usage;
pub mod user_connectors;
pub mod web;
pub mod web_assets;
