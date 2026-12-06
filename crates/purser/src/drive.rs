//! The driver: puts one client, one credential and one binding read from
//! local files, then points a harness at the proxy with a fresh client secret
//! and the proxy's CA, and takes the objects down again when it is done.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitStatus,
    time::{SystemTime, UNIX_EPOCH},
};

use purser_types::{Binding, Client, Control, Credential, Destination, Header, Material};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::{
    process::Command,
    signal::unix::{SignalKind, signal},
};

/// The driver's TOML file.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct DriveConfig {
    pub control_socket: PathBuf,
    /// The proxy's `host:port` as the harness reaches it, which inside a
    /// vessel is a name and port of the vessel's own.
    pub proxy: String,
    /// The CA certificate's path as the harness sees it.
    pub ca_certificate: PathBuf,
    pub client: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub lease_seconds: Option<u64>,
    #[serde(default)]
    pub private: Vec<String>,
    #[serde(rename = "destination")]
    pub destinations: Vec<Destination>,
    pub credential: CredentialFile,
    #[serde(default)]
    pub harness: Harness,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct CredentialFile {
    pub id: String,
    pub destinations: Vec<String>,
    pub header: Header,
    /// Read whole, less trailing whitespace.
    pub material_file: PathBuf,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Harness {
    /// Variables set as given, such as a placeholder for the token.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Variables set to the CA certificate's path.
    #[serde(default = "default_ca_env")]
    pub ca_env: Vec<String>,
}

impl Default for Harness {
    fn default() -> Self {
        Self { env: BTreeMap::new(), ca_env: default_ca_env() }
    }
}

fn default_ca_env() -> Vec<String> {
    vec!["NODE_EXTRA_CA_CERTS".into()]
}

impl DriveConfig {
    pub fn load(path: &Path) -> io::Result<Self> {
        toml::from_str(&fs::read_to_string(path)?).map_err(|error| io::Error::other(format!("{}: {error}", path.display())))
    }

    fn binding(&self) -> String {
        format!("{}.{}", self.client, self.credential.id)
    }
}

/// Puts the objects, runs `command` (or, without one, waits for a signal)
/// with the harness's variables set, then deletes the objects. Returns the
/// command's status.
pub async fn run(config: &DriveConfig, env_file: Option<&Path>, command: &[String]) -> io::Result<Option<ExitStatus>> {
    let control = Control::new(&config.control_socket).map_err(io::Error::other)?;
    let secret = secret()?;
    put_all(&control, config, &secret).await?;
    let env = harness_env(config, &secret);
    let result = async {
        if let Some(path) = env_file {
            write_env_file(path, &env)?;
        }
        if command.is_empty() {
            wait_for_signal().await?;
            return Ok(None);
        }
        let mut child = Command::new(&command[0]).args(&command[1..]).envs(&env).spawn()?;
        tokio::select! {
            status = child.wait() => status.map(Some),
            result = wait_for_signal() => {
                child.start_kill()?;
                child.wait().await?;
                result.map(|()| None)
            }
        }
    }
    .await;
    take_down(&control, config).await;
    result
}

async fn put_all(control: &Control, config: &DriveConfig, secret: &str) -> io::Result<()> {
    let client = Client {
        group: config.group.clone(),
        credential_sha256: hex(&Sha256::digest(secret.as_bytes())),
        destinations: config.destinations.clone(),
        private: config.private.clone(),
        lease_seconds: config.lease_seconds,
    };
    control.put_client(&config.client, &client).await.map_err(io::Error::other)?;
    control.put_credential(&config.credential.id, &credential(&config.credential)?).await.map_err(io::Error::other)?;
    let binding = Binding { client: config.client.clone(), credential: config.credential.id.clone() };
    control.put_binding(&config.binding(), &binding).await.map_err(io::Error::other)?;
    Ok(())
}

fn credential(file: &CredentialFile) -> io::Result<Credential> {
    let material = fs::read_to_string(&file.material_file)?.trim_end().to_owned();
    // Milliseconds since the epoch, so a restarted driver still puts a newer generation.
    let generation = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_millis() as u64;
    Ok(Credential {
        destinations: file.destinations.clone(),
        header: file.header.clone(),
        material: Material(material),
        generation,
        expires_at: file.expires_at,
    })
}

async fn take_down(control: &Control, config: &DriveConfig) {
    let _ = control.delete_binding(&config.binding()).await;
    let _ = control.delete_credential(&config.credential.id).await;
    let _ = control.delete_client(&config.client).await;
}

/// The variables a harness needs: the proxy with this run's client secret
/// in its userinfo, and the CA.
pub fn harness_env(config: &DriveConfig, secret: &str) -> BTreeMap<String, String> {
    let mut env = config.harness.env.clone();
    let proxy = format!("http://{}:{secret}@{}", config.client, config.proxy);
    env.insert("HTTPS_PROXY".into(), proxy.clone());
    env.insert("https_proxy".into(), proxy);
    for name in &config.harness.ca_env {
        env.insert(name.clone(), config.ca_certificate.display().to_string());
    }
    env
}

/// `NAME=value` lines, mode 0600.
fn write_env_file(path: &Path, env: &BTreeMap<String, String>) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    for (name, value) in env {
        writeln!(file, "{name}={value}")?;
    }
    Ok(())
}

async fn wait_for_signal() -> io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

fn secret() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(hex(&bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
