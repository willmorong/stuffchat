use anyhow::{Context, bail};
use serde::{Deserialize, Deserializer, Serialize};
use std::io::{Read, Write};
use std::path::Path;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:23901";

fn default_listen() -> String {
    DEFAULT_LISTEN.to_string()
}

fn deserialize_channel_id<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ChannelIdValue {
        String(String),
        Int(u64),
    }

    match ChannelIdValue::deserialize(deserializer)? {
        ChannelIdValue::String(value) => Ok(value.trim().to_string()),
        ChannelIdValue::Int(value) => Ok(value.to_string()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default)]
    pub bridge_key: String,
    #[serde(default)]
    pub discord_token: String,
    #[serde(default, deserialize_with = "deserialize_channel_id")]
    pub discord_channel_id: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            bridge_key: String::new(),
            discord_token: String::new(),
            discord_channel_id: String::new(),
        }
    }
}

impl Config {
    pub fn load() -> anyhow::Result<Self> {
        Self::load_from_path(Path::new("config.toml"))
    }

    pub fn load_from_path(config_path: &Path) -> anyhow::Result<Self> {
        let mut config = if config_path.exists() {
            let mut file = std::fs::File::open(config_path)
                .with_context(|| format!("failed to open {}", config_path.display()))?;
            let mut contents = String::new();
            file.read_to_string(&mut contents)
                .with_context(|| format!("failed to read {}", config_path.display()))?;
            toml::from_str(&contents)
                .with_context(|| format!("failed to parse {}", config_path.display()))?
        } else {
            let default_config = Config::default();
            let toml_string = toml::to_string_pretty(&default_config)
                .context("failed to serialize default config")?;
            let mut file = std::fs::File::create(config_path)
                .with_context(|| format!("failed to create {}", config_path.display()))?;
            file.write_all(toml_string.as_bytes())
                .with_context(|| format!("failed to write {}", config_path.display()))?;
            default_config
        };

        config.apply_env_overrides();
        config.validate()?;
        Ok(config)
    }

    fn apply_env_overrides(&mut self) {
        if let Some(value) = non_empty_env("STUFFCHAT_BRIDGE_LISTEN") {
            self.listen = value;
        }
        if let Some(value) = non_empty_env("STUFFCHAT_BRIDGE_KEY") {
            self.bridge_key = value;
        }
        if let Some(value) = non_empty_env("DISCORD_TOKEN") {
            self.discord_token = value;
        }
        if let Some(value) = non_empty_env("DISCORD_CHANNEL_ID") {
            self.discord_channel_id = value;
        }
    }

    pub fn discord_channel_id_u64(&self) -> anyhow::Result<u64> {
        let parsed_id: u64 = self.discord_channel_id.parse().with_context(|| {
            format!(
                "discord_channel_id must be a positive integer snowflake, got {:?}",
                self.discord_channel_id
            )
        })?;
        if parsed_id == 0 {
            bail!("discord_channel_id must be a positive integer snowflake");
        }
        Ok(parsed_id)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        validate_listen_address(&self.listen)?;

        if self.bridge_key.trim().is_empty() {
            bail!("bridge_key is required (set in config.toml or STUFFCHAT_BRIDGE_KEY)");
        }
        if self.discord_token.trim().is_empty() {
            bail!("discord_token is required (set in config.toml or DISCORD_TOKEN)");
        }
        if self.discord_channel_id.trim().is_empty() {
            bail!("discord_channel_id is required (set in config.toml or DISCORD_CHANNEL_ID)");
        }
        self.discord_channel_id_u64()?;

        Ok(())
    }
}

pub fn validate_listen_address(value: &str) -> anyhow::Result<(&str, u16)> {
    let Some((host, port)) = value.rsplit_once(':') else {
        bail!("listen address must be in host:port format");
    };
    if host.is_empty() {
        bail!("listen address must be in host:port format");
    }
    let parsed_port: u16 = port
        .parse()
        .context("listen address port must be an integer between 1 and 65535")?;
    if parsed_port == 0 {
        bail!("listen address port must be between 1 and 65535");
    }
    Ok((host, parsed_port))
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_string_and_integer_channel_id() {
        let from_str: Config = toml::from_str(
            r#"
listen = "0.0.0.0:24000"
bridge_key = "secret"
discord_token = "token"
discord_channel_id = "123456789012345678"
"#,
        )
        .expect("parse string channel id");
        assert_eq!(from_str.discord_channel_id, "123456789012345678");
        assert!(from_str.validate().is_ok());

        let from_int: Config = toml::from_str(
            r#"
listen = "127.0.0.1:23901"
bridge_key = "secret"
discord_token = "token"
discord_channel_id = 123456789012345678
"#,
        )
        .expect("parse integer channel id");
        assert_eq!(from_int.discord_channel_id, "123456789012345678");
        assert!(from_int.validate().is_ok());
    }

    #[test]
    fn rejects_invalid_listen_addresses() {
        assert!(validate_listen_address("127.0.0.1").is_err());
        assert!(validate_listen_address(":23901").is_err());
        assert!(validate_listen_address("127.0.0.1:not-a-port").is_err());
        assert!(validate_listen_address("127.0.0.1:0").is_err());
        assert!(validate_listen_address("127.0.0.1:23901").is_ok());
    }

    #[test]
    fn rejects_missing_required_fields() {
        let config = Config::default();
        assert!(config.validate().is_err());
    }
}
