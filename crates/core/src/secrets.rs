//! Passwords live in the operating system's credential store (Windows Credential Manager, macOS
//! Keychain, Secret Service on Linux), never in dblit's own files.
//!
//! In memory they are `SecretString`: not printed by `Debug`, not logged, wiped when dropped.

use std::collections::HashMap;
use std::sync::Mutex;

use secrecy::{ExposeSecret, SecretString};

const SERVICE: &str = "dblit";

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("the system keychain is not available: {0}")]
    Unavailable(String),
    #[error("the system keychain refused the operation: {0}")]
    Failed(String),
}

/// Where connection passwords are kept. A trait so tests and machines without a keychain can use
/// an in-memory store instead.
pub trait SecretStore: Send + Sync {
    /// # Errors
    ///
    /// Fails when the store cannot be reached or refuses the write.
    fn set(&self, key: &str, secret: &SecretString) -> Result<(), SecretError>;

    /// `None` when nothing is stored under `key`.
    ///
    /// # Errors
    ///
    /// Fails when the store cannot be reached.
    fn get(&self, key: &str) -> Result<Option<SecretString>, SecretError>;

    /// Deleting a key that does not exist is not an error.
    ///
    /// # Errors
    ///
    /// Fails when the store cannot be reached.
    fn delete(&self, key: &str) -> Result<(), SecretError>;
}

/// The key a connection's password is stored under.
#[must_use]
pub fn connection_key(id: &str) -> String {
    format!("connection:{id}")
}

/// The key a service's API key is stored under: one per service, so switching between them
/// keeps every key.
#[must_use]
pub fn api_key_entry(service: crate::config::ApiService) -> String {
    format!("llm:api_key:{}", service.id())
}

/// The key for `service`: `DBLIT_API_KEY` when set, otherwise the one saved in the store.
#[must_use]
pub fn api_key(
    store: &dyn SecretStore,
    service: crate::config::ApiService,
) -> Option<SecretString> {
    if let Ok(key) = std::env::var(crate::config::API_KEY_ENV)
        && !key.trim().is_empty()
    {
        return Some(SecretString::from(key.trim().to_owned()));
    }
    store.get(&api_key_entry(service)).ok().flatten()
}

pub struct KeychainStore;

impl KeychainStore {
    fn entry(key: &str) -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(SERVICE, key).map_err(|e| SecretError::Unavailable(e.to_string()))
    }
}

impl SecretStore for KeychainStore {
    fn set(&self, key: &str, secret: &SecretString) -> Result<(), SecretError> {
        Self::entry(key)?
            .set_password(secret.expose_secret())
            .map_err(|e| SecretError::Failed(e.to_string()))
    }

    fn get(&self, key: &str) -> Result<Option<SecretString>, SecretError> {
        match Self::entry(key)?.get_password() {
            Ok(password) => Ok(Some(SecretString::from(password))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(SecretError::Failed(e.to_string())),
        }
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(SecretError::Failed(e.to_string())),
        }
    }
}

/// Keeps secrets for the lifetime of the process only.
#[derive(Default)]
pub struct MemoryStore {
    secrets: Mutex<HashMap<String, SecretString>>,
}

impl SecretStore for MemoryStore {
    fn set(&self, key: &str, secret: &SecretString) -> Result<(), SecretError> {
        self.secrets
            .lock()
            .map_err(|_| SecretError::Failed("poisoned lock".into()))?
            .insert(key.to_owned(), secret.clone());
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<SecretString>, SecretError> {
        Ok(self
            .secrets
            .lock()
            .map_err(|_| SecretError::Failed("poisoned lock".into()))?
            .get(key)
            .cloned())
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.secrets
            .lock()
            .map_err(|_| SecretError::Failed("poisoned lock".into()))?
            .remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_round_trip() {
        let store = MemoryStore::default();
        let key = connection_key("abc");
        assert!(store.get(&key).unwrap().is_none());
        store.set(&key, &SecretString::from("pw")).unwrap();
        assert_eq!(store.get(&key).unwrap().unwrap().expose_secret(), "pw");
        store.delete(&key).unwrap();
        store.delete(&key).unwrap();
        assert!(store.get(&key).unwrap().is_none());
    }

    #[test]
    fn secrets_do_not_print() {
        let secret = SecretString::from("hunter2");
        assert!(!format!("{secret:?}").contains("hunter2"));
    }
}
