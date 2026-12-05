use serde::{Deserialize, Serialize};

/// Authentication and addressing for a graphical session's SSH carrier.
/// A separate credential store holds the password or key passphrase.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TunnelAuth {
    #[default]
    Stored,
    KeyFile,
    Agent,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TunnelSettings {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: TunnelAuth,
    pub key_path: Option<String>,
}

impl Default for TunnelSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 22,
            user: String::new(),
            auth: TunnelAuth::Stored,
            key_path: None,
        }
    }
}

impl TunnelSettings {
    pub fn parse(raw: Option<&str>) -> serde_json::Result<Option<Self>> {
        raw.map(str::trim)
            .filter(|value| !value.is_empty() && *value != "null")
            .map(serde_json::from_str)
            .transpose()
    }
}
