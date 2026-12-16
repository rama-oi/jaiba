use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::util::expand_tilde;

const SAMPLE_CONFIG: &str = include_str!("../jaiba_config.toml.sample");

#[derive(Clone)]
pub struct Config {
    pub backup_directory: Option<String>,
    pub backup_keep: Option<usize>,
    pub lock_on_disconnect: Option<bool>,
    pub auto_backup: Option<bool>,
    pub default_database: Option<PathBuf>,
    pub keyfile: Option<PathBuf>,
    pub auto_lock: Duration,
    pub clipboard_timeout: Duration,
    pub theme: Option<String>,
    pub authentication: Authentication,
    pub yubikey: YubiKeyConfig,
    pub vaults: Vec<VaultConfig>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VaultConfig {
    pub backup_directory: Option<String>,
    pub backup_keep: Option<usize>,
    pub lock_on_disconnect: Option<bool>,
    pub auto_backup: Option<bool>,
    pub name: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyfile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authentication: Option<AuthenticationMethod>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yubikey_slot: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yubikey_serial: Option<u32>,
    pub yubikey_backup_serials: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yubikey_touch_timeout_seconds: Option<u64>,
}

impl Config {
    pub fn select_configured_vault(&mut self, index: usize) -> anyhow::Result<()> {
        let vault = self
            .vaults
            .get(index)
            .ok_or_else(|| anyhow::anyhow!("unknown vault"))?;
        self.lock_on_disconnect = vault.lock_on_disconnect;
        self.auto_backup = vault.auto_backup;
        self.backup_keep = vault.backup_keep;
        self.backup_directory = vault.backup_directory.clone();
        self.default_database = Some(expand_tilde(&vault.path));
        self.keyfile = vault.keyfile.as_deref().map(expand_tilde);
        self.authentication.method = vault.authentication.clone().unwrap_or_default();
        self.yubikey = YubiKeyConfig {
            slot: vault.yubikey_slot.unwrap_or(2),
            serial: vault.yubikey_serial,
            backup_serials: vault.yubikey_backup_serials.clone().unwrap_or_default(),
            touch_timeout_seconds: vault.yubikey_touch_timeout_seconds.unwrap_or(30),
        };
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthenticationMethod {
    #[default]
    Password,
    Yubikey,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Authentication {
    #[serde(default)]
    pub method: AuthenticationMethod,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct YubiKeyConfig {
    #[serde(default = "default_slot")]
    pub slot: u8,
    pub serial: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backup_serials: Vec<u32>,
    #[serde(default = "default_timeout")]
    pub touch_timeout_seconds: u64,
}
fn validate_keys(primary: Option<u32>, backups: &[u32]) -> anyhow::Result<()> {
    anyhow::ensure!(
        backups.is_empty() || primary.is_some(),
        "backup keys require a primary serial"
    );
    let mut seen = std::collections::HashSet::new();
    for serial in primary.into_iter().chain(backups.iter().copied()) {
        anyhow::ensure!(
            serial != 0 && seen.insert(serial),
            "YubiKey serials must be nonzero and unique"
        );
    }
    Ok(())
}
#[cfg(feature = "yubikey")]
impl YubiKeyConfig {
    pub fn permits(&self, serial: u32) -> bool {
        serial != 0
            && (self.serial.is_none_or(|s| s == serial) || self.backup_serials.contains(&serial))
    }
    pub fn label(&self, serial: u32) -> String {
        let role = if self.backup_serials.contains(&serial) {
            "Backup"
        } else {
            "Primary"
        };
        format!("{role} {serial} · slot {}", self.slot)
    }
}
fn default_slot() -> u8 {
    2
}
fn default_timeout() -> u64 {
    30
}
impl Default for YubiKeyConfig {
    fn default() -> Self {
        Self {
            slot: 2,
            serial: None,
            backup_serials: Vec::new(),
            touch_timeout_seconds: 30,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_database: None,
            keyfile: None,
            auto_lock: Duration::from_secs(300),
            clipboard_timeout: Duration::from_secs(15),
            theme: None,
            lock_on_disconnect: None,
            auto_backup: None,
            backup_keep: None,
            backup_directory: None,
            authentication: Authentication::default(),
            yubikey: YubiKeyConfig::default(),
            vaults: Vec::new(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    backup_directory: Option<String>,
    backup_keep: Option<usize>,
    lock_on_disconnect: Option<bool>,
    auto_backup: Option<bool>,
    default_database: Option<String>,
    keyfile: Option<String>,
    auto_lock: Option<u64>,
    clipboard_timeout: Option<u64>,
    theme: Option<String>,
    authentication: Option<Authentication>,
    yubikey: Option<YubiKeyConfig>,
    databases: Option<toml::Value>,
    vaults: Option<Vec<VaultConfig>>,
}

fn config_path() -> PathBuf {
    std::env::var_os("JAIBA_CONFIG_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| expand_tilde("~/.config/rama/jaiba_config.toml"))
}

pub fn load_config() -> anyhow::Result<Config> {
    let path = config_path();

    load_config_from(&path, std::env::var_os("JAIBA_CONFIG_PATH").is_none())
}

fn load_config_from(path: &std::path::Path, allow_create: bool) -> anyhow::Result<Config> {
    if !path.is_file() {
        if !allow_create {
            anyhow::bail!(
                "explicit configuration file does not exist: {}",
                path.display()
            );
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("couldn't create {}", parent.display()))?;
        }

        fs::write(path, SAMPLE_CONFIG)
            .with_context(|| format!("couldn't write {}", path.display()))?;
    }

    let text =
        fs::read_to_string(path).with_context(|| format!("couldn't read {}", path.display()))?;
    parse_config(&text)
}

fn validate_backup(
    enabled: Option<bool>,
    keep: Option<usize>,
    directory: Option<&str>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !(enabled == Some(false) && (keep.is_some() || directory.is_some())),
        "disabled backup has conflicting settings"
    );
    anyhow::ensure!(
        (1..=1000).contains(&keep.unwrap_or(10)),
        "backup_keep must be 1..1000"
    );
    if let Some(dir) = directory {
        let path = expand_tilde(dir);
        anyhow::ensure!(
            path.is_absolute()
                && path.parent().is_some()
                && !path
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
            "invalid backup_directory"
        );
    }
    Ok(())
}

fn parse_config(text: &str) -> anyhow::Result<Config> {
    let raw: ConfigFile = toml::from_str(text)?;
    if raw.databases.is_some() {
        anyhow::bail!("database profiles are not supported");
    }

    validate_backup(
        raw.auto_backup,
        raw.backup_keep,
        raw.backup_directory.as_deref(),
    )?;
    let has_vaults = raw.vaults.is_some();
    let vaults = raw.vaults.unwrap_or_default();
    if has_vaults && vaults.is_empty() {
        anyhow::bail!("vault list cannot be empty");
    }
    if !vaults.is_empty()
        && (raw.default_database.is_some()
            || raw.keyfile.is_some()
            || raw.lock_on_disconnect.is_some()
            || raw.auto_backup.is_some()
            || raw.backup_keep.is_some()
            || raw.backup_directory.is_some()
            || raw.authentication.is_some()
            || raw.yubikey.is_some())
    {
        anyhow::bail!("cannot combine [[vaults]] with global database or authentication settings");
    }
    let mut names = std::collections::HashSet::new();
    for vault in &vaults {
        validate_backup(
            vault.auto_backup,
            vault.backup_keep,
            vault.backup_directory.as_deref(),
        )?;
        if vault.name.trim().is_empty()
            || vault.path.trim().is_empty()
            || vault
                .keyfile
                .as_ref()
                .is_some_and(|path| path.trim().is_empty())
            || !names.insert(&vault.name)
        {
            anyhow::bail!("vault names must be nonempty and unique, and paths must be nonempty");
        }
        let method = vault.authentication.clone().unwrap_or_default();
        if method == AuthenticationMethod::Yubikey {
            if !cfg!(feature = "yubikey") {
                anyhow::bail!("YubiKey authentication requires a build with --features yubikey");
            }
            validate_keys(
                vault.yubikey_serial,
                vault.yubikey_backup_serials.as_deref().unwrap_or_default(),
            )?;
            if vault.keyfile.is_some()
                || !matches!(vault.yubikey_slot.unwrap_or(2), 1 | 2)
                || vault.yubikey_serial == Some(0)
                || !(1..=300).contains(&vault.yubikey_touch_timeout_seconds.unwrap_or(30))
            {
                anyhow::bail!(
                    "invalid or conflicting YubiKey settings for vault {}",
                    vault.name
                );
            }
        } else if vault.yubikey_backup_serials.is_some()
            || vault.lock_on_disconnect.is_some()
            || vault.yubikey_slot.is_some()
            || vault.yubikey_serial.is_some()
            || vault.yubikey_touch_timeout_seconds.is_some()
        {
            anyhow::bail!(
                "YubiKey settings require YubiKey authentication for vault {}",
                vault.name
            );
        }
    }

    let authentication = raw.authentication.unwrap_or_default();
    let yubikey = raw.yubikey.clone().unwrap_or_default();
    validate_keys(yubikey.serial, &yubikey.backup_serials)?;
    if !matches!(yubikey.slot, 1 | 2)
        || !(1..=300).contains(&yubikey.touch_timeout_seconds)
        || yubikey.serial == Some(0)
    {
        anyhow::bail!("invalid YubiKey slot, serial, or timeout");
    }
    if authentication.method == AuthenticationMethod::Yubikey {
        if !cfg!(feature = "yubikey") {
            anyhow::bail!("YubiKey authentication requires a build with --features yubikey");
        }
        if raw.keyfile.is_some() {
            anyhow::bail!("keyfile is not supported with YubiKey-only authentication");
        }
    } else if raw.lock_on_disconnect.is_some() || raw.yubikey.is_some() {
        anyhow::bail!("YubiKey settings require YubiKey authentication");
    }

    let defaults = Config::default();

    let mut config = Config {
        backup_directory: raw.backup_directory,
        backup_keep: raw.backup_keep,
        lock_on_disconnect: raw.lock_on_disconnect,
        auto_backup: raw.auto_backup,
        default_database: raw.default_database.map(|s| expand_tilde(&s)),
        keyfile: raw.keyfile.map(|s| expand_tilde(&s)),
        auto_lock: raw
            .auto_lock
            .map(Duration::from_secs)
            .unwrap_or(defaults.auto_lock),
        clipboard_timeout: raw
            .clipboard_timeout
            .map(Duration::from_secs)
            .unwrap_or(defaults.clipboard_timeout),
        theme: raw.theme,
        authentication,
        yubikey,
        vaults,
    };
    if !config.vaults.is_empty() {
        config.select_configured_vault(0)?;
    }
    Ok(config)
}

#[derive(Serialize)]
struct ConfigFileOut<'a> {
    backup_directory: Option<String>,
    backup_keep: Option<usize>,
    lock_on_disconnect: Option<bool>,
    auto_backup: Option<bool>,
    default_database: Option<String>,
    keyfile: Option<String>,
    auto_lock: u64,
    clipboard_timeout: u64,
    theme: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    authentication: Option<&'a Authentication>,
    #[serde(skip_serializing_if = "Option::is_none")]
    yubikey: Option<&'a YubiKeyConfig>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    vaults: &'a [VaultConfig],
}
fn slice_is_empty<T>(slice: &&[T]) -> bool {
    slice.is_empty()
}

pub fn save_config(config: &Config) -> anyhow::Result<()> {
    let path = config_path();

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("couldn't create {}", parent.display()))?;
    }

    let text = serialize_config(config)?;

    fs::write(&path, text).with_context(|| format!("couldn't write {}", path.display()))?;

    Ok(())
}

fn serialize_config(config: &Config) -> anyhow::Result<String> {
    let out = ConfigFileOut {
        backup_directory: if config.vaults.is_empty() {
            config.backup_directory.clone()
        } else {
            None
        },
        backup_keep: if config.vaults.is_empty() {
            config.backup_keep
        } else {
            None
        },
        lock_on_disconnect: if config.vaults.is_empty() {
            config.lock_on_disconnect
        } else {
            None
        },
        auto_backup: if config.vaults.is_empty() {
            config.auto_backup
        } else {
            None
        },
        default_database: if config.vaults.is_empty() {
            config
                .default_database
                .as_ref()
                .map(|p| p.display().to_string())
        } else {
            None
        },
        keyfile: if config.vaults.is_empty() {
            config.keyfile.as_ref().map(|p| p.display().to_string())
        } else {
            None
        },
        auto_lock: config.auto_lock.as_secs(),
        clipboard_timeout: config.clipboard_timeout.as_secs(),
        theme: config.theme.as_deref(),
        authentication: (config.vaults.is_empty()
            && config.authentication.method == AuthenticationMethod::Yubikey)
            .then_some(&config.authentication),
        yubikey: (config.vaults.is_empty()
            && config.authentication.method == AuthenticationMethod::Yubikey)
            .then_some(&config.yubikey),
        vaults: &config.vaults,
    };

    toml::to_string_pretty(&out).context("couldn't serialize config")
}

#[cfg(test)]
mod tests {
    use super::{Config, parse_config, serialize_config};
    use std::path::PathBuf;

    #[test]
    fn password_vaults_validate_and_survive_serialization() {
        let text = "[[vaults]]\nname='personal'\npath='/tmp/personal.kdbx'\nkeyfile='/tmp/random.key'\n[[vaults]]\nname='work'\npath='/tmp/work.kdbx'\nauthentication='password'";
        let mut config = parse_config(text).unwrap();
        assert_eq!(config.vaults.len(), 2);
        assert_eq!(config.keyfile, Some(PathBuf::from("/tmp/random.key")));
        config.select_configured_vault(1).unwrap();
        assert_eq!(
            config.default_database,
            Some(PathBuf::from("/tmp/work.kdbx"))
        );
        assert!(config.keyfile.is_none());
        let again = parse_config(&serialize_config(&config).unwrap()).unwrap();
        assert_eq!(again.vaults.len(), 2);
        assert_eq!(again.keyfile, Some(PathBuf::from("/tmp/random.key")));
        for invalid in [
            "[[vaults]]\nname='a'\npath='/a'\n[[vaults]]\nname='a'\npath='/b'",
            "[[vaults]]\nname='a'\npath=''",
            "[[vaults]]\nname='a'\npath='/a'\nauthentication='bad'",
            "[[vaults]]\nname='a'\npath='/a'\nyubikey_slot=2",
            "default_database='/a'\n[[vaults]]\nname='a'\npath='/b'",
        ] {
            assert!(
                parse_config(invalid).is_err(),
                "invalid vault configuration accepted"
            );
        }
    }

    #[test]
    fn hardware_vault_rejected_without_feature() {
        let text = "[[vaults]]\nname='yk'\npath='/tmp/test.kdbx'\nauthentication='yubikey'";
        if !cfg!(feature = "yubikey") {
            assert!(parse_config(text).is_err());
        }
    }

    #[cfg(feature = "yubikey")]
    #[test]
    fn mixed_vault_authentication_is_resolved_and_validated() {
        let text = "[[vaults]]\nname='personal'\npath='/tmp/p.kdbx'\nkeyfile='/tmp/key'\n[[vaults]]\nname='yk'\npath='/tmp/y.kdbx'\nauthentication='yubikey'\nyubikey_slot=1\nyubikey_serial=123\nyubikey_touch_timeout_seconds=45";
        let mut config = parse_config(text).unwrap();
        assert_eq!(
            config.authentication.method,
            super::AuthenticationMethod::Password
        );
        config.select_configured_vault(1).unwrap();
        assert_eq!(
            config.authentication.method,
            super::AuthenticationMethod::Yubikey
        );
        assert_eq!(
            (
                config.yubikey.slot,
                config.yubikey.serial,
                config.yubikey.touch_timeout_seconds
            ),
            (1, Some(123), 45)
        );
        assert!(config.keyfile.is_none());
        for suffix in [
            "yubikey_slot=3",
            "yubikey_serial=0",
            "yubikey_touch_timeout_seconds=0",
            "keyfile='/tmp/key'",
        ] {
            let invalid = format!(
                "[[vaults]]\nname='yk'\npath='/tmp/y.kdbx'\nauthentication='yubikey'\n{suffix}"
            );
            assert!(parse_config(&invalid).is_err());
        }
    }

    #[test]
    fn unsupported_hardware_configuration_fails_closed() {
        if !cfg!(feature = "yubikey") {
            assert!(
                parse_config("[authentication]\nmethod = 'yubikey'\n[yubikey]\nslot = 2").is_err()
            );
        }
        assert!(parse_config("[yubikey]\nslot = 2").is_err());
        assert!(parse_config("[databases.personal]\npath = '/tmp/test.kdbx'").is_err());
        assert!(parse_config("[authentication]\nmethod = 'yubikey'\n[yubikey]\nslot = 3").is_err());
        assert!(
            parse_config(
                "[authentication]\nmethod = 'yubikey'\n[yubikey]\nlock_on_disconnect = true"
            )
            .is_err()
        );
    }

    #[test]
    fn missing_explicit_config_fails_without_creating_defaults() {
        let path = std::env::temp_dir().join(format!(
            "jaiba-missing-configuration-{}",
            std::process::id()
        ));
        assert!(super::load_config_from(&path, false).is_err());
        assert!(!path.exists());
    }

    #[cfg(feature = "yubikey")]
    #[test]
    fn yubikey_configuration_defaults_and_roundtrips() {
        let config = parse_config("[authentication]\nmethod = 'yubikey'").unwrap();
        assert_eq!(config.yubikey.slot, 2);
        assert_eq!(config.yubikey.touch_timeout_seconds, 30);
        let serialized = serialize_config(&config).unwrap();
        assert_eq!(
            parse_config(&serialized).unwrap().authentication.method,
            super::AuthenticationMethod::Yubikey
        );
        assert!(parse_config("[authentication]\nmethod='unknown'").is_err());
        assert!(
            parse_config("[authentication]\nmethod='yubikey'\n[yubikey]\ntouch_timeout_seconds=0")
                .is_err()
        );
        assert!(parse_config("keyfile='/tmp/key'\n[authentication]\nmethod='yubikey'").is_err());
    }

    #[test]
    fn parses_optional_keyfile_path() {
        let config = parse_config(
            r#"
                default_database = "/tmp/passwords.kdbx"
                keyfile = "/tmp/passwords.keyx"
            "#,
        )
        .expect("config should parse");

        assert_eq!(
            config.default_database,
            Some(PathBuf::from("/tmp/passwords.kdbx"))
        );
        assert_eq!(config.keyfile, Some(PathBuf::from("/tmp/passwords.keyx")));
    }

    #[test]
    fn backup_serial_validation() {
        let base = "[[vaults]]\nname='v'\npath='/v'\n";
        assert!(parse_config(&format!("{base}yubikey_backup_serials=[]")).is_err());
        for bad in [
            "yubikey_backup_serials=[2]",
            "yubikey_serial=1\nyubikey_backup_serials=[1]",
            "yubikey_serial=1\nyubikey_backup_serials=[2,2]",
            "yubikey_serial=1\nyubikey_backup_serials=[0]",
            "yubikey_serial=1\nyubikey_backup_serials=[-2]",
            "yubikey_serial=1\nyubikey_backup_serials=[4294967296]",
        ] {
            assert!(parse_config(&format!("{base}authentication='yubikey'\n{bad}")).is_err());
        }
    }
    #[cfg(feature = "yubikey")]
    #[test]
    fn backup_serial_roundtrip() {
        for text in [
            "[[vaults]]\nname='v'\npath='/v'\nauthentication='yubikey'\nyubikey_serial=1\nyubikey_backup_serials=[2,3]",
            "[authentication]\nmethod='yubikey'\n[yubikey]\nserial=1\nbackup_serials=[2,3]",
        ] {
            let c = parse_config(text).unwrap();
            assert_eq!(
                parse_config(&serialize_config(&c).unwrap())
                    .unwrap()
                    .yubikey
                    .backup_serials,
                [2, 3]
            );
        }
    }
    #[test]
    fn password_vault_rejects_disconnect_policy() {
        assert!(parse_config("lock_on_disconnect=true").is_err());
        assert!(
            parse_config("[[vaults]]\nname='one'\npath='/one'\nlock_on_disconnect=false").is_err()
        );
    }
    #[cfg(feature = "yubikey")]
    #[test]
    fn disconnect_config_round_trip() {
        let config=parse_config("[[vaults]]\nname='yk'\npath='/one'\nauthentication='yubikey'\nyubikey_serial=12345678\nlock_on_disconnect=true\nauto_backup=true\nbackup_keep=10\nbackup_directory='~/.local/share/jaiba/backups'").unwrap();
        assert_eq!(
            parse_config(&serialize_config(&config).unwrap())
                .unwrap()
                .lock_on_disconnect,
            Some(true)
        );
    }
    #[test]
    fn backup_options_are_per_vault() {
        for bad in [
            "backup_keep=0",
            "backup_directory='relative'",
            "auto_backup=false\nbackup_keep=2",
            "auto_backpu=true",
        ] {
            assert!(parse_config(bad).is_err());
        }
        let mut c=parse_config("[[vaults]]\nname='one'\npath='/one'\nbackup_keep=2\n[[vaults]]\nname='two'\npath='/two'\nauto_backup=false").unwrap();
        assert_eq!(c.backup_keep, Some(2));
        c.select_configured_vault(1).unwrap();
        assert_eq!(c.auto_backup, Some(false));
        assert_eq!(
            parse_config(&serialize_config(&c).unwrap())
                .unwrap()
                .backup_keep,
            Some(2)
        );
    }
    #[test]
    fn keyfile_remains_optional() {
        let config = parse_config("default_database = \"/tmp/passwords.kdbx\"")
            .expect("config should parse");

        assert_eq!(config.keyfile, None);

        let text = serialize_config(&config).expect("config should serialize");
        assert!(!text.contains("keyfile"));
    }

    #[test]
    fn serializes_keyfile_path() {
        let config = Config {
            keyfile: Some(PathBuf::from("/tmp/passwords.keyx")),
            ..Config::default()
        };

        let text = serialize_config(&config).expect("config should serialize");
        assert!(text.contains("keyfile = \"/tmp/passwords.keyx\""));
    }
}
