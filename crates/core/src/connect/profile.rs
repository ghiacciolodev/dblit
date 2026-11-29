//! Connection profiles: everything needed to reach a server except the password, which lives in
//! the system keychain.

use serde::{Deserialize, Serialize};

const MAX_TEXT: usize = 255;
const MAX_PATH: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ConnectionProfile {
    /// Random id: the key for the store and the keychain. Empty for a profile not saved yet.
    pub id: String,
    pub name: String,
    pub engine: ServerEngine,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub tls: TlsSettings,
    /// Reach the server through an SSH bastion; host and port are then as the bastion sees them.
    #[serde(default)]
    pub ssh: Option<super::ssh::SshSettings>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum ServerEngine {
    Postgres,
    Mysql,
}

impl ServerEngine {
    #[must_use]
    pub fn default_port(self) -> u16 {
        match self {
            Self::Postgres => 5432,
            Self::Mysql => 3306,
        }
    }

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct TlsSettings {
    pub mode: TlsMode,
    /// A CA certificate (PEM) to trust besides the system ones, for private CAs.
    pub ca_file: Option<String>,
    /// Client certificate and key (PEM) for servers that require mutual TLS.
    pub client_cert_file: Option<String>,
    pub client_key_file: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum TlsMode {
    /// Remote hosts: TLS required, certificate and host name verified. This machine: TLS if the
    /// server offers it, plain otherwise, since the traffic never leaves the computer.
    #[default]
    Auto,
    /// TLS required and verified, local hosts included.
    Verify,
    /// Encrypted but the certificate is not checked: protects from eavesdropping, not from a
    /// server pretending to be another. Shown with a permanent warning.
    NoVerify,
    /// No encryption. Shown with a permanent warning for remote hosts.
    Disabled,
}

impl ConnectionProfile {
    /// Whether the server is on this machine, where unencrypted traffic never leaves it.
    #[must_use]
    pub fn is_local(&self) -> bool {
        let host = self
            .host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
    }

    /// Whether the certificate is verified with the current settings.
    #[must_use]
    pub fn verifies_certificate(&self) -> bool {
        match self.tls.mode {
            TlsMode::Verify => true,
            TlsMode::Auto => !self.is_local(),
            TlsMode::NoVerify | TlsMode::Disabled => false,
        }
    }

    /// Checks the fields that come from the interface before anything reaches a driver.
    ///
    /// # Errors
    ///
    /// Returns a message naming the first invalid field.
    pub fn validate(&self) -> Result<(), String> {
        let text = |name: &str, value: &str, required: bool| {
            if required && value.trim().is_empty() {
                Err(format!("{name} is required"))
            } else if value.len() > MAX_TEXT {
                Err(format!("{name} is too long"))
            } else if value.chars().any(char::is_control) {
                Err(format!("{name} contains control characters"))
            } else {
                Ok(())
            }
        };
        text("name", &self.name, true)?;
        text("host", &self.host, true)?;
        text("database", &self.database, true)?;
        text("user", &self.username, true)?;
        if self.host.chars().any(char::is_whitespace) {
            return Err("host cannot contain spaces".into());
        }
        if self.port == 0 {
            return Err("port must be between 1 and 65535".into());
        }
        if let Some(ssh) = &self.ssh {
            text("SSH host", &ssh.host, true)?;
            text("SSH user", &ssh.user, true)?;
            ssh.validate()?;
        }
        for (name, path) in [
            ("CA certificate", &self.tls.ca_file),
            ("client certificate", &self.tls.client_cert_file),
            ("client key", &self.tls.client_key_file),
        ] {
            if let Some(path) = path
                && (path.len() > MAX_PATH || !std::path::Path::new(path).is_file())
            {
                return Err(format!("{name}: file not found"));
            }
        }
        if self.tls.client_cert_file.is_some() != self.tls.client_key_file.is_some() {
            return Err("a client certificate needs its key, and the other way round".into());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn sample(host: &str) -> ConnectionProfile {
    ConnectionProfile {
        id: String::new(),
        name: "test".into(),
        engine: ServerEngine::Postgres,
        host: host.into(),
        port: 5432,
        database: "shop".into(),
        username: "dblit_ro".into(),
        tls: TlsSettings::default(),
        ssh: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_hosts_skip_verification_only_in_auto_mode() {
        assert!(!sample("localhost").verifies_certificate());
        assert!(!sample("[::1]").verifies_certificate());
        assert!(sample("db.example.com").verifies_certificate());
        let mut forced = sample("127.0.0.1");
        forced.tls.mode = TlsMode::Verify;
        assert!(forced.verifies_certificate());
    }

    #[test]
    fn validation_catches_bad_input() {
        assert!(sample("db").validate().is_ok());
        assert!(sample("").validate().is_err());
        assert!(sample("db host").validate().is_err());
        let mut p = sample("db");
        p.port = 0;
        assert!(p.validate().is_err());
        let mut p = sample("db");
        p.tls.ca_file = Some("/definitely/not/here.pem".into());
        assert!(p.validate().is_err());
        let mut p = sample("db");
        p.username = "a\u{0}b".into();
        assert!(p.validate().is_err());
    }
}
