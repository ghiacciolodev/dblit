//! SSH tunnels to databases that are reachable only from a bastion host.
//!
//! The tunnel listens on `127.0.0.1` at a random port, and every connection made there is carried
//! to the database through the bastion. It lives as long as the [`super::Database`] that uses it.
//!
//! The bastion's key is checked before anything else: against `~/.ssh/known_hosts`, then against
//! dblit's own file. A host in neither is refused with its fingerprint, for the user to confirm
//! (trust on first use); a key that differs from a recorded one is refused outright. dblit
//! writes only its own file, never the user's.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Keeps NAT and firewalls from dropping an idle tunnel between two queries.
const KEEPALIVE: Duration = Duration::from_secs(30);

/// How to reach the bastion. Saved with the connection; the password or key passphrase lives in
/// the system keychain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct SshSettings {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: SshAuth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SshAuth {
    /// The keys loaded in the SSH agent: Pageant or the OpenSSH agent on Windows, `ssh-agent`
    /// elsewhere.
    Agent,
    /// A private key file; its passphrase, if any, is the saved secret.
    KeyFile { path: String },
    /// A password, as a last resort.
    Password,
}

impl SshSettings {
    /// # Errors
    ///
    /// Returns what is missing or malformed, for the form.
    pub fn validate(&self) -> Result<(), String> {
        if self.host.trim().is_empty() {
            return Err("the SSH host is empty".into());
        }
        if self.user.trim().is_empty() {
            return Err("the SSH user is empty".into());
        }
        if self.port == 0 {
            return Err("the SSH port must be between 1 and 65535".into());
        }
        if let SshAuth::KeyFile { path } = &self.auth
            && path.trim().is_empty()
        {
            return Err("choose the private key file".into());
        }
        Ok(())
    }
}

/// Where host keys are looked up, and where a confirmed one is recorded.
#[derive(Debug, Clone)]
pub struct KnownHosts {
    /// The user's `~/.ssh/known_hosts`, read only.
    pub user: Option<PathBuf>,
    /// dblit's own file, in its data folder.
    pub app: PathBuf,
}

impl KnownHosts {
    #[must_use]
    pub fn in_folder(data_dir: &Path) -> Self {
        Self {
            user: directories::BaseDirs::new()
                .map(|b| b.home_dir().join(".ssh").join("known_hosts")),
            app: data_dir.join("known_hosts"),
        }
    }

    /// Records `key` for the host in dblit's file, after the user confirmed its fingerprint.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be written.
    pub fn trust(&self, host: &str, port: u16, key: &PublicKey) -> Result<(), SshError> {
        keys::known_hosts::learn_known_hosts_path(host, port, key, &self.app)
            .map_err(|e| SshError::Setup(e.to_string()))
    }
}

/// A host key that is not recorded yet, waiting for the user to accept its fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownHost {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub key: PublicKey,
}

#[derive(Debug, thiserror::Error)]
pub enum SshError {
    #[error("the SSH host {host} is not known; its key fingerprint is {fingerprint}")]
    UnknownHost {
        host: String,
        fingerprint: String,
        /// Boxed: the error travels far and the key is large.
        pending: Box<UnknownHost>,
    },
    #[error(
        "the SSH host key of {host} has changed since it was recorded: the connection is \
         blocked, as someone may be intercepting it. If the server was reinstalled, remove its \
         line from known_hosts."
    )]
    HostKeyChanged { host: String },
    #[error("the SSH server {host} refused the login: {reason}")]
    Refused { host: String, reason: String },
    #[error("the SSH server {host} cannot be reached: {reason}")]
    Unreachable { host: String, reason: String },
    #[error("{0}")]
    Setup(String),
}

/// An open tunnel. Dropping it stops listening and closes the SSH connection.
pub struct Tunnel {
    pub local_port: u16,
    accept: JoinHandle<()>,
    _session: Arc<Handle<Client>>,
}

impl std::fmt::Debug for Tunnel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tunnel")
            .field("local_port", &self.local_port)
            .finish_non_exhaustive()
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// What the key check found, kept for the error the connection returns.
#[derive(Debug, Clone)]
enum Verdict {
    Known,
    Unknown(PublicKey),
    Changed,
    Certificate,
}

pub(crate) struct Client {
    host: String,
    port: u16,
    known: KnownHosts,
    verdict: Arc<Mutex<Option<Verdict>>>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    // The trait's methods are async even where the check itself needs no waiting.
    #[allow(clippy::unused_async_trait_impl)]
    async fn check_server_key(
        &mut self,
        offered: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let verdict = match offered {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                check_key(&self.known, &self.host, self.port, key)
            }
            PublicKeyOrCertificate::Certificate(_) => Verdict::Certificate,
        };
        let accepted = matches!(verdict, Verdict::Known);
        *self
            .verdict
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(verdict);
        Ok(accepted)
    }
}

/// The user's file first, then dblit's: a key recorded in either is trusted, a different key
/// for the host in either is a change.
fn check_key(known: &KnownHosts, host: &str, port: u16, key: &PublicKey) -> Verdict {
    let files = known.user.iter().chain(std::iter::once(&known.app));
    let mut found = false;
    for file in files {
        match keys::known_hosts::check_known_hosts_path(host, port, key, file) {
            Ok(true) => found = true,
            Err(keys::Error::KeyChanged { .. }) => return Verdict::Changed,
            // Not recorded there; an unreadable line is no reason to trust the host either.
            Ok(false) | Err(_) => {}
        }
    }
    if found {
        Verdict::Known
    } else {
        Verdict::Unknown(key.clone())
    }
}

/// Opens a tunnel through `ssh` to `target_host:target_port`, as the bastion sees it.
///
/// # Errors
///
/// Fails when the bastion cannot be reached, its key is unknown or changed, or the login is
/// refused.
pub async fn open(
    ssh: &SshSettings,
    secret: Option<&SecretString>,
    known: &KnownHosts,
    target_host: &str,
    target_port: u16,
) -> Result<Tunnel, SshError> {
    ssh.validate().map_err(SshError::Setup)?;
    let host = ssh.host.trim().to_owned();
    let config = Arc::new(client::Config {
        keepalive_interval: Some(KEEPALIVE),
        ..client::Config::default()
    });
    let verdict = Arc::new(Mutex::new(None));
    let handler = Client {
        host: host.clone(),
        port: ssh.port,
        known: known.clone(),
        verdict: Arc::clone(&verdict),
    };
    let unreachable = |reason: String| SshError::Unreachable {
        host: host.clone(),
        reason,
    };
    let connected = tokio::time::timeout(
        CONNECT_TIMEOUT,
        client::connect(config, (host.as_str(), ssh.port), handler),
    )
    .await
    .map_err(|_| unreachable("no answer in time".into()))?;
    let mut session = match connected {
        Ok(session) => session,
        Err(error) => {
            let seen = verdict
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            return Err(match seen {
                Some(Verdict::Unknown(key)) => {
                    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
                    SshError::UnknownHost {
                        host: host.clone(),
                        fingerprint: fingerprint.clone(),
                        pending: Box::new(UnknownHost {
                            host: host.clone(),
                            port: ssh.port,
                            fingerprint,
                            key,
                        }),
                    }
                }
                Some(Verdict::Changed) => SshError::HostKeyChanged { host: host.clone() },
                Some(Verdict::Certificate) => {
                    SshError::Setup("SSH host certificates are not supported yet".into())
                }
                Some(Verdict::Known) | None => unreachable(error.to_string()),
            });
        }
    };
    authenticate(&mut session, ssh, secret).await?;

    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| SshError::Setup(format!("no local port for the tunnel: {e}")))?;
    let local_port = listener
        .local_addr()
        .map_err(|e| SshError::Setup(e.to_string()))?
        .port();
    let session = Arc::new(session);
    let forwarding = Arc::clone(&session);
    let target_host = target_host.to_owned();
    let accept = tokio::spawn(async move {
        while let Ok((mut socket, origin)) = listener.accept().await {
            let session = Arc::clone(&forwarding);
            let target = target_host.clone();
            tokio::spawn(async move {
                let channel = session
                    .channel_open_direct_tcpip(
                        target,
                        u32::from(target_port),
                        origin.ip().to_string(),
                        u32::from(origin.port()),
                    )
                    .await;
                // A refused channel closes the local socket, which the driver reports.
                if let Ok(channel) = channel {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                }
            });
        }
    });
    Ok(Tunnel {
        local_port,
        accept,
        _session: session,
    })
}

async fn authenticate(
    session: &mut Handle<Client>,
    ssh: &SshSettings,
    secret: Option<&SecretString>,
) -> Result<(), SshError> {
    let host = ssh.host.trim().to_owned();
    let user = ssh.user.trim().to_owned();
    let refused = |reason: String| SshError::Refused {
        host: host.clone(),
        reason,
    };
    let rsa_hash = session
        .best_supported_rsa_hash()
        .await
        .map_err(|e| refused(e.to_string()))?
        .flatten();
    let accepted = match &ssh.auth {
        SshAuth::Password => {
            let password = secret.ok_or_else(|| refused("no password is saved".into()))?;
            session
                .authenticate_password(user, password.expose_secret())
                .await
                .map_err(|e| refused(e.to_string()))?
                .success()
        }
        SshAuth::KeyFile { path } => {
            let key =
                keys::load_secret_key(path.trim(), secret.map(ExposeSecret::expose_secret))
                    .map_err(|e| SshError::Setup(format!("the key {path} cannot be read: {e}")))?;
            session
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), rsa_hash))
                .await
                .map_err(|e| refused(e.to_string()))?
                .success()
        }
        SshAuth::Agent => agent::authenticate(session, &user, rsa_hash)
            .await
            .map_err(&refused)?,
    };
    if accepted {
        Ok(())
    } else {
        Err(refused("no accepted key or password".into()))
    }
}

mod agent {
    //! The SSH agent: the keys it holds are tried one by one, the private keys never leave it.

    use russh::client::Handle;
    use russh::keys::HashAlg;
    use russh::keys::agent::AgentIdentity;
    use russh::keys::agent::client::AgentClient;

    use super::Client;

    pub(super) async fn authenticate(
        session: &mut Handle<Client>,
        user: &str,
        rsa_hash: Option<HashAlg>,
    ) -> Result<bool, String> {
        #[cfg(windows)]
        {
            // The OpenSSH agent built into Windows first, then Pageant.
            if let Ok(mut agent) =
                AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await
                && try_keys(session, user, rsa_hash, &mut agent).await?
            {
                return Ok(true);
            }
            let mut agent = AgentClient::connect_pageant()
                .await
                .map_err(|e| format!("no SSH agent is running: {e}"))?;
            try_keys(session, user, rsa_hash, &mut agent).await
        }
        #[cfg(not(windows))]
        {
            let mut agent = AgentClient::connect_env()
                .await
                .map_err(|e| format!("no SSH agent is running: {e}"))?;
            try_keys(session, user, rsa_hash, &mut agent).await
        }
    }

    async fn try_keys<S>(
        session: &mut Handle<Client>,
        user: &str,
        rsa_hash: Option<HashAlg>,
        agent: &mut AgentClient<S>,
    ) -> Result<bool, String>
    where
        S: russh::keys::agent::client::AgentStream + Send + Unpin + 'static,
    {
        let identities = agent
            .request_identities()
            .await
            .map_err(|e| format!("the SSH agent did not list its keys: {e}"))?;
        for identity in identities {
            let AgentIdentity::PublicKey { key, .. } = identity else {
                continue;
            };
            if let Ok(result) = session
                .authenticate_publickey_with(user, key, rsa_hash, agent)
                .await
                && result.success()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests;
