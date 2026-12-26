//! Where Likh keeps its T3 sign-in. Never a plain file.

use crate::error::{Result, T3Error};
use crate::oauth::Credential;
use crate::valid::Origin;
use std::collections::HashMap;
use std::sync::Mutex;

pub trait TokenStore: Send + Sync {
    fn load(&self, origin: &Origin) -> Result<Option<Credential>>;
    fn save(&self, credential: &Credential) -> Result<()>;
    fn forget(&self, origin: &Origin) -> Result<()>;
}

/// The OS credential store (Windows Credential Manager, the macOS login
/// keychain), one entry per T3 origin under `service`. The same crate and
/// features likh uses for the Groq key.
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    pub fn new(service: &str) -> Self {
        KeyringStore { service: service.to_string() }
    }

    fn entry(&self, origin: &Origin) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, origin.as_str()).map_err(store_error)
    }
}

impl TokenStore for KeyringStore {
    fn load(&self, origin: &Origin) -> Result<Option<Credential>> {
        match self.entry(origin)?.get_password() {
            Ok(text) => {
                let credential = Credential::from_json(&text)?;
                Ok((credential.origin() == origin).then_some(credential))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(store_error(e)),
        }
    }

    fn save(&self, credential: &Credential) -> Result<()> {
        self.entry(credential.origin())?.set_password(&credential.to_json()).map_err(store_error)
    }

    fn forget(&self, origin: &Origin) -> Result<()> {
        match self.entry(origin)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(store_error(e)),
        }
    }
}

fn store_error(e: keyring::Error) -> T3Error {
    // keyring's messages describe the store, never the secret.
    T3Error::Store(e.to_string())
}

/// For tests, and for a parent that wants the sign-in to last one run only.
#[derive(Default)]
pub struct MemoryStore {
    entries: Mutex<HashMap<String, Credential>>,
}

impl TokenStore for MemoryStore {
    fn load(&self, origin: &Origin) -> Result<Option<Credential>> {
        let entries = self.entries.lock().map_err(|_| T3Error::Store("poisoned".into()))?;
        Ok(entries.get(origin.as_str()).cloned())
    }

    fn save(&self, credential: &Credential) -> Result<()> {
        self.entries
            .lock()
            .map_err(|_| T3Error::Store("poisoned".into()))?
            .insert(credential.origin().as_str().to_string(), credential.clone());
        Ok(())
    }

    fn forget(&self, origin: &Origin) -> Result<()> {
        self.entries.lock().map_err(|_| T3Error::Store("poisoned".into()))?.remove(origin.as_str());
        Ok(())
    }
}
