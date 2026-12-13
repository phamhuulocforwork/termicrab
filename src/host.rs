use crate::secret::SecretString;
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

/// How we authenticate to a host. Both variants' secrets live only inside
/// the encrypted vault file -- never written to disk in plaintext.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AuthMethod {
    Password(SecretString),
    PrivateKey {
        /// Path to the key file on disk (the key itself is NOT copied into
        /// the vault, only the path + optional passphrase).
        path: String,
        passphrase: Option<SecretString>,
    },
}

/// Fixed badge palette for host tags (e.g. red for PROD, green for DEV).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TagColor {
    #[default]
    Gray,
    Red,
    Orange,
    Amber,
    Green,
    Teal,
    Blue,
    Indigo,
    Purple,
    Pink,
}

impl TagColor {
    pub const ALL: [TagColor; 10] = [
        TagColor::Gray,
        TagColor::Red,
        TagColor::Orange,
        TagColor::Amber,
        TagColor::Green,
        TagColor::Teal,
        TagColor::Blue,
        TagColor::Indigo,
        TagColor::Purple,
        TagColor::Pink,
    ];

    /// `0xRRGGBB` badge color.
    pub fn rgb(self) -> u32 {
        match self {
            TagColor::Gray => 0x6b7280,
            TagColor::Red => 0xef4444,
            TagColor::Orange => 0xf97316,
            TagColor::Amber => 0xf59e0b,
            TagColor::Green => 0x22c55e,
            TagColor::Teal => 0x14b8a6,
            TagColor::Blue => 0x3b82f6,
            TagColor::Indigo => 0x6366f1,
            TagColor::Purple => 0xa855f7,
            TagColor::Pink => 0xec4899,
        }
    }

    /// Badge color as GPUI `Rgba`.
    pub fn rgba(self) -> gpui_kit::gpui::Rgba {
        gpui_kit::gpui::rgb(self.rgb())
    }

    pub fn label(self) -> &'static str {
        match self {
            TagColor::Gray => "Gray",
            TagColor::Red => "Red",
            TagColor::Orange => "Orange",
            TagColor::Amber => "Amber",
            TagColor::Green => "Green",
            TagColor::Teal => "Teal",
            TagColor::Blue => "Blue",
            TagColor::Indigo => "Indigo",
            TagColor::Purple => "Purple",
            TagColor::Pink => "Pink",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostTag {
    pub name: String,
    #[serde(default)]
    pub color: TagColor,
}

impl HostTag {
    pub fn new(name: impl Into<String>, color: TagColor) -> Self {
        Self {
            name: name.into(),
            color,
        }
    }
}

/// One step of a host macro.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MacroStep {
    TypeCommand {
        command: String,
    },
    /// Wait for `prompt` to appear in terminal output, then send `secret`.
    /// `SecretString`'s `Debug` is redacted, so derived `Debug` cannot leak it.
    WaitPassword {
        prompt: String,
        secret: SecretString,
    },
}

/// Where a macro can be used. `Global` covers every host, including hosts
/// created later; `Hosts` lists the hosts it was explicitly applied to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacroScope {
    #[default]
    Global,
    Hosts(Vec<Uuid>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Macro {
    /// Stable identity; palette entries and host links refer to this, not to
    /// the (non-unique) macro name.
    #[serde(default)]
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub steps: Vec<MacroStep>,
    #[serde(default)]
    pub scope: MacroScope,
}

impl Macro {
    pub fn new(name: impl Into<String>, steps: Vec<MacroStep>) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            description: String::new(),
            steps,
            scope: MacroScope::Global,
        }
    }

    pub fn applies_to(&self, host_id: Uuid) -> bool {
        match &self.scope {
            MacroScope::Global => true,
            MacroScope::Hosts(hosts) => hosts.contains(&host_id),
        }
    }

    /// Same name and same executable content. Used by the vault migration to
    /// merge duplicates without ever rewriting commands or secrets.
    pub fn same_definition(&self, other: &Self) -> bool {
        self.name == other.name && self.steps == other.steps
    }
}

/// Legacy vaults stored tags as plain strings; accept either form per element.
fn deserialize_tags<'de, D>(deserializer: D) -> Result<Vec<HostTag>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum TagRepr {
        Legacy(String),
        Tag(HostTag),
    }

    let raw = Vec::<TagRepr>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .map(|t| match t {
            TagRepr::Legacy(name) => HostTag::new(name, TagColor::default()),
            TagRepr::Tag(tag) => tag,
        })
        .collect())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Host {
    pub id: Uuid,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
    #[serde(default, deserialize_with = "deserialize_tags")]
    pub tags: Vec<HostTag>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub terminal_cwd: Option<String>,
    #[serde(default)]
    pub sftp_cwd: Option<String>,
    /// Show the terminal action for this host.
    #[serde(default = "terminal_enabled_by_default")]
    pub terminal_enabled: bool,
    /// Show the SFTP action for this host.
    #[serde(default = "sftp_enabled_by_default")]
    pub sftp_enabled: bool,
    /// Legacy per-host macros. The vault migration moves these into the
    /// single macro list and clears this field; it is kept only so older
    /// vaults still deserialize.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<Macro>,
}

fn terminal_enabled_by_default() -> bool {
    true
}

fn sftp_enabled_by_default() -> bool {
    true
}

impl Host {
    pub fn new(
        name: impl Into<String>,
        address: impl Into<String>,
        port: u16,
        username: impl Into<String>,
        auth: AuthMethod,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            address: address.into(),
            port,
            username: username.into(),
            auth,
            tags: Vec::new(),
            read_only: true,
            terminal_cwd: None,
            sftp_cwd: None,
            terminal_enabled: false,
            sftp_enabled: true,
            macros: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_json(tags: &str) -> String {
        format!(
            r#"{{"id":"550e8400-e29b-41d4-a716-446655440000","name":"b","address":"a","port":22,
            "username":"u","auth":{{"Password":"p"}},"tags":{tags}}}"#
        )
    }

    #[test]
    fn legacy_string_tags_get_default_color() {
        let host: Host = serde_json::from_str(&host_json(r#"["prod","web"]"#)).unwrap();
        assert_eq!(
            host.tags,
            vec![
                HostTag::new("prod", TagColor::Gray),
                HostTag::new("web", TagColor::Gray)
            ]
        );
        assert!(!host.read_only);
        assert!(host.terminal_cwd.is_none() && host.sftp_cwd.is_none());
        assert!(host.terminal_enabled);
        assert!(host.sftp_enabled);
        assert!(host.macros.is_empty());
    }

    #[test]
    fn missing_terminal_enabled_deserializes_true() {
        let host: Host = serde_json::from_str(&host_json("[]")).unwrap();
        assert!(host.terminal_enabled);
    }

    #[test]
    fn explicit_terminal_disabled_deserializes_false() {
        let mut host: Host = serde_json::from_str(&host_json("[]")).unwrap();
        host.terminal_enabled = false;
        let json = serde_json::to_string(&host).unwrap();
        let back: Host = serde_json::from_str(&json).unwrap();
        assert!(!back.terminal_enabled);
    }

    #[test]
    fn new_host_is_read_only_by_default() {
        let host = Host::new(
            "b",
            "a",
            22,
            "u",
            AuthMethod::Password(SecretString::new("p")),
        );
        assert!(host.read_only);
        assert!(!host.terminal_enabled);
        assert!(host.sftp_enabled);
    }

    #[test]
    fn struct_tags_round_trip() {
        let mut host: Host = serde_json::from_str(&host_json("[]")).unwrap();
        host.tags.push(HostTag::new("PROD", TagColor::Red));
        let json = serde_json::to_string(&host).unwrap();
        let back: Host = serde_json::from_str(&json).unwrap();
        assert_eq!(back.tags, vec![HostTag::new("PROD", TagColor::Red)]);
    }

    #[test]
    fn macro_debug_does_not_leak_secret() {
        let step = MacroStep::WaitPassword {
            prompt: "Password:".into(),
            secret: SecretString::new("hunter2"),
        };
        let m = Macro::new("sudo", vec![step]);
        assert!(!format!("{m:?}").contains("hunter2"));
    }

    #[test]
    fn macros_round_trip() {
        let mut host: Host = serde_json::from_str(&host_json("[]")).unwrap();
        host.macros.push(Macro::new(
            "m",
            vec![
                MacroStep::TypeCommand {
                    command: "sudo -i".into(),
                },
                MacroStep::WaitPassword {
                    prompt: "password".into(),
                    secret: SecretString::new("s3"),
                },
            ],
        ));
        let back: Host = serde_json::from_str(&serde_json::to_string(&host).unwrap()).unwrap();
        assert_eq!(back.macros.len(), 1);
        match &back.macros[0].steps[1] {
            MacroStep::WaitPassword { secret, .. } => assert_eq!(&**secret, "s3"),
            _ => panic!("wrong step"),
        }
    }
}
