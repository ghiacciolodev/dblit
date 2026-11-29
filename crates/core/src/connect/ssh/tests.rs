//! The tunnel against an SSH server run in the test itself, which forwards to a local echo
//! service: the whole path, key check and login included, with no container.

// The server trait's methods are async even where these answers need no waiting.
#![allow(clippy::unused_async_trait_impl)]

use std::sync::Arc;

use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId};
use secrecy::SecretString;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

/// Test keys made with ssh-keygen for these tests only; they open nothing anywhere else.
const HOST_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACCJkR3bl13yJyHwq3uUQ19qhizS0jmpq2eGgQPVj9cl7gAAAJhYq7qEWKu6
hAAAAAtzc2gtZWQyNTUxOQAAACCJkR3bl13yJyHwq3uUQ19qhizS0jmpq2eGgQPVj9cl7g
AAAECgUL/F5UilXw6tU9MS9PWC7PK+rPpm/dPaj/cazlPvYomRHduXXfInIfCre5RDX2qG
LNLSOamrZ4aBA9WP1yXuAAAAD2RibGl0LXRlc3QtaG9zdAECAwQFBg==
-----END OPENSSH PRIVATE KEY-----
";
/// Encrypted with the passphrase "secret phrase".
const CLIENT_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABCi/cS2D8
7CoiaGy9D5e93hAAAAGAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIF10CHeyOwKf0YHa
ML5fI+Ab7zQ+TsePPS9UExlexax6AAAAoIuFwOFCwpIL3KXrVDbDJQrZHa/jEoYpwEgxFD
9plnhdK45P8/WhxzIVqSQB2YV60lpyjKG8BRoN3UgsdSPLkmeoETQrmWn1Pc+PFOjeFSZZ
ynfmZQyHJper0SpqqXvyJuYxXjeJhrRCGH8nRkEF4ISJm/a+Hz8m9p6PNjSHR7HPiR9p/L
xez3wwoN2oRtDbePFudNR1otHK6IcRreW+5dA=
-----END OPENSSH PRIVATE KEY-----
";
const CLIENT_PUBLIC: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIF10CHeyOwKf0YHaML5fI+Ab7zQ+TsePPS9UExlexax6";

#[derive(Clone)]
struct Bastion;

impl server::Handler for Bastion {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == "dev" && password == "letmein" {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        _key: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let expected = keys::parse_public_key_base64(CLIENT_PUBLIC).unwrap();
        Ok(if user == "dev" && *key.public_key == expected {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let target = format!("{host_to_connect}:{port_to_connect}");
        reply.accept().await;
        tokio::spawn(async move {
            let mut upstream = tokio::net::TcpStream::connect(target).await.unwrap();
            let mut stream = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
        });
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        _channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// An echo service standing in for the database behind the bastion.
async fn echo() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = socket.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    port
}

async fn bastion() -> u16 {
    let config = Arc::new(server::Config {
        keys: vec![keys::decode_secret_key(HOST_KEY, None).unwrap()],
        auth_rejection_time: std::time::Duration::from_millis(1),
        auth_rejection_time_initial: Some(std::time::Duration::from_millis(1)),
        ..server::Config::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let config = Arc::clone(&config);
            tokio::spawn(async move {
                if let Ok(session) = server::run_stream(config, socket, Bastion).await {
                    let _ = session.await;
                }
            });
        }
    });
    port
}

fn settings(port: u16, auth: SshAuth) -> SshSettings {
    SshSettings {
        host: "127.0.0.1".into(),
        port,
        user: "dev".into(),
        auth,
    }
}

fn known(dir: &Path) -> KnownHosts {
    KnownHosts {
        user: None,
        app: dir.join("known_hosts"),
    }
}

async fn round_trip(tunnel: &Tunnel) -> Vec<u8> {
    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", tunnel.local_port))
        .await
        .unwrap();
    socket.write_all(b"SELECT 1").await.unwrap();
    let mut buffer = vec![0u8; 8];
    socket.read_exact(&mut buffer).await.unwrap();
    buffer
}

#[tokio::test]
async fn an_unknown_host_is_refused_until_its_fingerprint_is_trusted() {
    let dir = tempfile::tempdir().unwrap();
    let (echo, port) = (echo().await, bastion().await);
    let ssh = settings(port, SshAuth::Password);
    let password = SecretString::from("letmein");
    let known = known(dir.path());

    let error = open(&ssh, Some(&password), &known, "127.0.0.1", echo)
        .await
        .unwrap_err();
    let SshError::UnknownHost {
        fingerprint,
        pending,
        ..
    } = error
    else {
        panic!("expected an unknown host, got {error}");
    };
    assert!(fingerprint.starts_with("SHA256:"), "{fingerprint}");

    known
        .trust(&pending.host, pending.port, &pending.key)
        .unwrap();
    let tunnel = open(&ssh, Some(&password), &known, "127.0.0.1", echo)
        .await
        .unwrap();
    assert_eq!(round_trip(&tunnel).await, b"SELECT 1");
}

#[tokio::test]
async fn a_changed_host_key_blocks_the_connection() {
    let dir = tempfile::tempdir().unwrap();
    let (echo, port) = (echo().await, bastion().await);
    let known = known(dir.path());
    // Another key recorded for the same host and port: what an interception would look like.
    let other = keys::parse_public_key_base64(CLIENT_PUBLIC).unwrap();
    known.trust("127.0.0.1", port, &other).unwrap();

    let error = open(
        &settings(port, SshAuth::Password),
        Some(&SecretString::from("letmein")),
        &known,
        "127.0.0.1",
        echo,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, SshError::HostKeyChanged { .. }), "{error}");
}

#[tokio::test]
async fn a_key_file_with_its_passphrase_logs_in_and_a_wrong_password_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let (echo, port) = (echo().await, bastion().await);
    let known = known(dir.path());
    let host_key = keys::decode_secret_key(HOST_KEY, None).unwrap();
    known
        .trust("127.0.0.1", port, host_key.public_key())
        .unwrap();
    let key_path = dir.path().join("id_ed25519");
    std::fs::write(&key_path, CLIENT_KEY).unwrap();

    let by_key = SshAuth::KeyFile {
        path: key_path.display().to_string(),
    };
    let tunnel = open(
        &settings(port, by_key),
        Some(&SecretString::from("secret phrase")),
        &known,
        "127.0.0.1",
        echo,
    )
    .await
    .unwrap();
    assert_eq!(round_trip(&tunnel).await, b"SELECT 1");

    let error = open(
        &settings(port, SshAuth::Password),
        Some(&SecretString::from("wrong")),
        &known,
        "127.0.0.1",
        echo,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, SshError::Refused { .. }), "{error}");
}

#[test]
fn settings_are_checked_before_connecting() {
    let mut ssh = settings(22, SshAuth::KeyFile { path: " ".into() });
    assert!(ssh.validate().is_err());
    ssh.auth = SshAuth::Agent;
    assert!(ssh.validate().is_ok());
    ssh.user = String::new();
    assert!(ssh.validate().is_err());
}
