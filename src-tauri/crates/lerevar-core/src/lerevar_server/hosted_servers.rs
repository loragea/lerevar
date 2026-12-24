//! The servers behind one address.

use std::sync::Arc;

use axum::Router;

use super::routes;
use super::state::ServerContext;

/// Every server this process hosts, each with a [`ServerContext`] of its own.
pub struct HostedServers {
    first: Arc<ServerContext>,
}

impl HostedServers {
    /// `first` is the server at the bare address.
    pub fn new(first: Arc<ServerContext>) -> Self {
        Self { first }
    }

    /// The routes of all of them.
    pub fn router(self) -> Router {
        routes::router(self.first)
    }
}
