//! Shared application state handed to every tool.

use crate::config::{Account, Config};
use crate::imap::Imap;
use crate::index::Index;
use crate::queue::Queue;
use crate::smtp::Smtp;
use anyhow::Result;
use std::collections::BTreeMap;
use std::sync::Arc;

pub struct AccountCtx {
    pub cfg: Arc<Account>,
    pub imap: Imap,
    pub smtp: Smtp,
}

pub struct App {
    pub config: Config,
    pub accounts: BTreeMap<String, AccountCtx>,
    pub queue: Queue,
    /// Local full-text index, when configured and openable.
    pub index: Option<Arc<Index>>,
    /// New-mail events from watchers.
    pub hub: crate::watch::Hub,
}

impl App {
    pub fn new(config: Config) -> Self {
        let rate = config.server.send_rate_per_minute.unwrap_or(20);
        let state_dir = config.server.state_dir();
        let accounts = config
            .accounts
            .iter()
            .map(|a| {
                let cfg = Arc::new(a.clone());
                let imap = Imap::new(cfg.clone(), &state_dir);
                let smtp = Smtp::new(cfg.clone(), imap.tokens(), rate);
                (a.id.clone(), AccountCtx { imap, smtp, cfg })
            })
            .collect();
        let queue = Queue::new(config.server.state_dir().join("queue"));
        let index = config
            .server
            .index
            .clone()
            .and_then(|c| match Index::open(c) {
                Ok(ix) => Some(Arc::new(ix)),
                Err(e) => {
                    tracing::error!("local index disabled: {e:#}");
                    None
                }
            });
        App {
            config,
            accounts,
            queue,
            index,
            hub: Default::default(),
        }
    }

    pub fn account(&self, id: &str) -> Result<&AccountCtx> {
        self.config.account(id)?;
        Ok(&self.accounts[id])
    }

    /// The account to use when the caller omitted it: fine only if there is exactly one.
    pub fn account_or_default(&self, id: Option<&str>) -> Result<&AccountCtx> {
        match id {
            Some(id) => self.account(id),
            None if self.accounts.len() == 1 => {
                Ok(self.accounts.values().next().expect("one account"))
            }
            None => anyhow::bail!(
                "several accounts are configured ({}); pass `account`",
                self.accounts.keys().cloned().collect::<Vec<_>>().join(", ")
            ),
        }
    }
}
