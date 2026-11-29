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

/// The key a connection's SSH password or key passphrase is stored under.
#[must_use]
pub fn ssh_key(id: &str) -> String {
    format!("ssh:{id}")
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

/// Where the host a saved key was entered for is kept, next to the key.
#[must_use]
pub fn api_key_host_entry(service: crate::config::ApiService) -> String {
    format!("llm:api_key_host:{}", service.id())
}

/// The host and port of a URL, lower-case: what a key is bound to.
#[must_use]
pub fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or_default().to_lowercase()
}

/// Saves `key` for `service`, bound to the host of `url`.
///
/// # Errors
///
/// Fails when the store refuses the write.
pub fn save_api_key(
    store: &dyn SecretStore,
    service: crate::config::ApiService,
    url: &str,
    key: &SecretString,
) -> Result<(), SecretError> {
    store.set(&api_key_entry(service), key)?;
    store.set(
        &api_key_host_entry(service),
        &SecretString::from(url_host(url)),
    )
}

/// Removes the saved key of `service` and its host.
///
/// # Errors
///
/// Fails when the store cannot be reached.
pub fn forget_api_key(
    store: &dyn SecretStore,
    service: crate::config::ApiService,
) -> Result<(), SecretError> {
    store.delete(&api_key_entry(service))?;
    store.delete(&api_key_host_entry(service))
}

/// The key to send to `url` for `service`: `DBLIT_API_KEY` when set, otherwise the saved one,
/// but only if it was saved for this very host. A changed address, typed in the page or written
/// into `config.toml`, gets no key until the user enters it again, so a saved key never travels
/// to a host it was not given for.
#[must_use]
pub fn api_key(
    store: &dyn SecretStore,
    service: crate::config::ApiService,
    url: &str,
) -> Option<SecretString> {
    if let Ok(key) = std::env::var(crate::config::API_KEY_ENV)
        && !key.trim().is_empty()
    {
        return Some(SecretString::from(key.trim().to_owned()));
    }
    let host = store.get(&api_key_host_entry(service)).ok().flatten()?;
    if host.expose_secret() != url_host(url) {
        return None;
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
    fn a_saved_key_goes_only_to_the_host_it_was_saved_for() {
        use crate::config::ApiService;
        let store = MemoryStore::default();
        let key = SecretString::from("gsk_test".to_owned());
        save_api_key(
            &store,
            ApiService::Groq,
            "https://api.groq.com/openai/v1",
            &key,
        )
        .unwrap();

        let groq = api_key(&store, ApiService::Groq, "https://API.groq.com/openai/v2");
        assert_eq!(
            groq.map(|k| k.expose_secret().to_owned()).as_deref(),
            Some("gsk_test")
        );
        assert!(api_key(&store, ApiService::Groq, "https://evil.example/openai/v1").is_none());
        assert!(api_key(&store, ApiService::Groq, "https://api.groq.com:8443/v1").is_none());
        assert!(api_key(&store, ApiService::Openai, "https://api.groq.com/openai/v1").is_none());

        forget_api_key(&store, ApiService::Groq).unwrap();
        assert!(api_key(&store, ApiService::Groq, "https://api.groq.com/openai/v1").is_none());
    }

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
