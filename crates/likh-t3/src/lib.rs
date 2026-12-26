//! Likh's native connection to the T3 Code server on this computer.
//!
//! T3 documents one way for an app it didn't start to work with its threads:
//! its MCP server at `/mcp`, signed in through T3's own OAuth
//! (docs/user/outside-agents.md). This crate is that client, in Rust:
//!
//! 1. [`locate::local_origin`] finds the server (loopback).
//! 2. [`SignIn::start`] registers Likh and gives a URL; the person opens it,
//!    approves Likh in T3's page (a pairing code from T3's Settings →
//!    Connections, or one click in a signed-in T3 browser) and picks the
//!    access. [`SignIn::finish`] takes the loopback redirect and trades the
//!    code, with PKCE, for a 30-day [`Credential`].
//! 3. Keep it in a [`TokenStore`] ([`KeyringStore`] is the OS credential store).
//! 4. [`T3Client::connect`] and the typed operations: projects, threads
//!    across projects, read, create an idle thread, group, organize, steer,
//!    interrupt.
//!
//! There is no generic tool call and no shell: every write takes checked
//! values and re-reads the thread first. Asking the person before a write is
//! the caller's job.

mod client;
mod error;
mod http;
pub mod locate;
mod mcp;
mod oauth;
mod store;
mod valid;

pub use client::{
    CreatedThread, Environment, GROUP_COLORS, Group, GroupChange, GroupIcon, InterruptOutcome, Message, ModelChoice,
    NewThread, Organize, Project, STATUSES, SteerOutcome, T3Client, ThreadDetail, ThreadList, ThreadQuery, ThreadScope,
    ThreadSummary, Workspace,
};
pub use error::{Result, T3Error};
pub use oauth::{Credential, SignIn, revoke};
pub use store::{KeyringStore, MemoryStore, TokenStore};
pub use valid::{GroupId, Origin, ProjectId, RunId, ThreadId};

/// Connects with the saved sign-in for `origin`. A sign-in T3 no longer
/// accepts is forgotten, and the error says to connect again.
pub fn connect_saved(store: &dyn TokenStore, origin: &Origin) -> Result<T3Client> {
    let credential = store.load(origin)?.ok_or(T3Error::NotSignedIn)?;
    match T3Client::connect(&credential) {
        Err(T3Error::Expired) => {
            store.forget(origin)?;
            Err(T3Error::Expired)
        }
        other => other,
    }
}

/// Ends the sign-in on T3's side and forgets it here.
pub fn disconnect(store: &dyn TokenStore, origin: &Origin) -> Result<()> {
    if let Some(credential) = store.load(origin)? {
        // Forget it even if T3 is unreachable: the person asked to disconnect.
        let revoked = revoke(&credential);
        store.forget(origin)?;
        revoked?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
