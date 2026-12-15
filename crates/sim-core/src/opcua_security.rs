//! OPC UA endpoint security configuration.
//!
//! A simulator that only ever speaks `None` + anonymous cannot be used to
//! integration-test a real client: production OPC UA consumers (SCADA, gateways,
//! rs-iot's own plugin) negotiate SignAndEncrypt and present credentials. This
//! turns the driver's `options` into the endpoint matrix the server should
//! advertise, and rejects the combinations that would silently weaken security.
//!
//! Parsing lives in sim-core so `simulator check` refuses a bad configuration
//! before any socket opens, rather than the server failing at start — the same
//! reasoning as [`crate::iec104_flow`].

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::error::{Error, Result, ValidationError};

/// Security policies the simulator can advertise, spelled as in a plant file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SecurityPolicyKind {
    /// No security: messages travel in clear, no signature.
    None,
    /// Legacy interop profile, still required by some older stacks.
    Basic128Rsa15,
    /// Legacy but wider deployed than Basic128Rsa15.
    Basic256,
    /// The current recommended profile; what a modern client asks for.
    Basic256Sha256,
}

impl SecurityPolicyKind {
    /// Name as it appears in a plant file.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Basic128Rsa15 => "basic128rsa15",
            Self::Basic256 => "basic256",
            Self::Basic256Sha256 => "basic256sha256",
        }
    }

    /// Whether this policy protects the channel.
    #[must_use]
    pub const fn is_secured(self) -> bool {
        !matches!(self, Self::None)
    }

    fn parse(value: &str, pointer: &str) -> Result<Self> {
        let parsed = match value {
            "none" => Self::None,
            "basic128rsa15" => Self::Basic128Rsa15,
            "basic256" => Self::Basic256,
            "basic256sha256" => Self::Basic256Sha256,
            other => {
                return Err(Error::Validation(ValidationError::new(
                    pointer,
                    format!(
                        "unknown OPC UA security policy {other:?}; expected none, basic128rsa15, basic256 or basic256sha256"
                    ),
                )));
            }
        };
        Ok(parsed)
    }
}

/// One username/password identity the server accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcuaUser {
    pub username: String,
    pub password: String,
}

/// Resolved OPC UA endpoint security for one driver instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcuaSecurity {
    /// Policies to advertise. Always non-empty; `[none]` is the default so an
    /// unchanged v1/v2 config keeps behaving exactly as before.
    pub policies: Vec<SecurityPolicyKind>,
    /// Whether the anonymous identity token is offered.
    pub anonymous: bool,
    /// Username/password identities.
    pub users: Vec<OpcuaUser>,
    /// Explicit own certificate/key pair. Absent means the server generates a
    /// self-signed sample pair on first use (development convenience).
    pub certificate: Option<PathBuf>,
    pub private_key: Option<PathBuf>,
    /// Accept any client certificate instead of requiring it in the trust store.
    /// Off by default: a simulator should not be the place where a broken
    /// certificate check hides.
    pub trust_client_certs: bool,
}

impl Default for OpcuaSecurity {
    fn default() -> Self {
        Self {
            policies: vec![SecurityPolicyKind::None],
            anonymous: true,
            users: Vec::new(),
            certificate: None,
            private_key: None,
            trust_client_certs: false,
        }
    }
}

impl OpcuaSecurity {
    /// Read the security keys out of a driver's option map and validate them.
    pub fn from_options(
        options: &BTreeMap<String, serde_yaml::Value>,
        pointer: &str,
    ) -> Result<Self> {
        let defaults = Self::default();

        let policies = match options.get("security_policies") {
            None => defaults.policies,
            Some(value) => {
                let entries = value.as_sequence().ok_or_else(|| {
                    Error::Validation(ValidationError::new(
                        format!("{pointer}/security_policies"),
                        "security_policies must be a list of policy names",
                    ))
                })?;
                if entries.is_empty() {
                    return Err(Error::Validation(ValidationError::new(
                        format!("{pointer}/security_policies"),
                        "security_policies must list at least one policy",
                    )));
                }
                let mut parsed = Vec::with_capacity(entries.len());
                for entry in entries {
                    let name = entry.as_str().ok_or_else(|| {
                        Error::Validation(ValidationError::new(
                            format!("{pointer}/security_policies"),
                            "each security policy must be a string",
                        ))
                    })?;
                    let policy = SecurityPolicyKind::parse(name, pointer)?;
                    // Duplicates would advertise the same endpoint twice and
                    // make GetEndpoints non-deterministic for the client.
                    if parsed.contains(&policy) {
                        return Err(Error::Validation(ValidationError::new(
                            format!("{pointer}/security_policies"),
                            format!("duplicate security policy {:?}", policy.as_str()),
                        )));
                    }
                    parsed.push(policy);
                }
                parsed
            }
        };

        let boolean = |key: &str, fallback: bool| -> Result<bool> {
            match options.get(key) {
                None => Ok(fallback),
                Some(value) => value.as_bool().ok_or_else(|| {
                    Error::Validation(ValidationError::new(
                        format!("{pointer}/{key}"),
                        format!("{key} must be true or false"),
                    ))
                }),
            }
        };
        let anonymous = boolean("anonymous", defaults.anonymous)?;
        let trust_client_certs = boolean("trust_client_certs", defaults.trust_client_certs)?;

        let users = match options.get("users") {
            None => Vec::new(),
            Some(value) => {
                let entries = value.as_sequence().ok_or_else(|| {
                    Error::Validation(ValidationError::new(
                        format!("{pointer}/users"),
                        "users must be a list of {username, password}",
                    ))
                })?;
                let mut users = Vec::with_capacity(entries.len());
                for (index, entry) in entries.iter().enumerate() {
                    let mapping = entry.as_mapping().ok_or_else(|| {
                        Error::Validation(ValidationError::new(
                            format!("{pointer}/users[{index}]"),
                            "each user needs username and password",
                        ))
                    })?;
                    let field = |key: &str| -> Result<String> {
                        mapping
                            .get(serde_yaml::Value::String(key.to_string()))
                            .and_then(serde_yaml::Value::as_str)
                            .map(str::to_string)
                            .ok_or_else(|| {
                                Error::Validation(ValidationError::new(
                                    format!("{pointer}/users[{index}]/{key}"),
                                    format!("users[{index}] must set a string {key}"),
                                ))
                            })
                    };
                    let username = field("username")?;
                    let password = field("password")?;
                    if username.trim().is_empty() {
                        return Err(Error::Validation(ValidationError::new(
                            format!("{pointer}/users[{index}]/username"),
                            "username must not be empty",
                        )));
                    }
                    if users.iter().any(|u: &OpcuaUser| u.username == username) {
                        return Err(Error::Validation(ValidationError::new(
                            format!("{pointer}/users[{index}]/username"),
                            format!("duplicate OPC UA username {username:?}"),
                        )));
                    }
                    users.push(OpcuaUser { username, password });
                }
                users
            }
        };

        let path = |key: &str| -> Result<Option<PathBuf>> {
            match options.get(key) {
                None => Ok(None),
                Some(value) => value
                    .as_str()
                    .map(str::to_string)
                    .map(PathBuf::from)
                    .map(Some)
                    .ok_or_else(|| {
                        Error::Validation(ValidationError::new(
                            format!("{pointer}/{key}"),
                            format!("{key} must be a filesystem path"),
                        ))
                    }),
            }
        };
        let certificate = path("certificate")?;
        let private_key = path("private_key")?;

        let config = Self {
            policies,
            anonymous,
            users,
            certificate,
            private_key,
            trust_client_certs,
        };
        config.validate(pointer)?;
        Ok(config)
    }

    /// True when clients must present a username/password.
    #[must_use]
    pub fn auth_required(&self) -> bool {
        !self.anonymous
    }

    /// Whether any advertised endpoint is secured.
    #[must_use]
    pub fn has_secured_policy(&self) -> bool {
        self.policies.iter().any(|policy| policy.is_secured())
    }

    /// Reject configurations that would weaken security while looking valid.
    pub fn validate(&self, pointer: &str) -> Result<()> {
        // Credentials over an unsecured endpoint travel in clear text. Refusing
        // the combination is the only safe default for a tool whose whole purpose
        // is standing in for a real server (same rule v1 enforces at load).
        if !self.users.is_empty() && !self.has_secured_policy() {
            return Err(Error::Validation(ValidationError::new(
                format!("{pointer}/users"),
                "OPC UA `users` with only the `none` security policy would send the \
                 username/password tokens in plaintext — add a secured policy \
                 (e.g. basic256sha256) alongside the accounts"
                    .to_string(),
            )));
        }
        // A server with no identity token at all could never be logged into.
        if !self.anonymous && self.users.is_empty() {
            return Err(Error::Validation(ValidationError::new(
                format!("{pointer}/anonymous"),
                "OPC UA security leaves no identity token enabled \
                 (allow anonymous or add users)",
            )));
        }
        match (&self.certificate, &self.private_key) {
            (Some(_), None) | (None, Some(_)) => {
                return Err(Error::Validation(ValidationError::new(
                    format!("{pointer}/certificate"),
                    "OPC UA `certificate` and `private_key` must be set together",
                )));
            }
            (Some(cert), Some(key)) => {
                // Existence is checked here so a typo names the config key
                // instead of surfacing as an opaque store error at startup.
                // Content validity is deliberately not parsed here: the server
                // crate does that, and it needs the private key to stay private.
                for (label, path) in [("certificate", cert), ("private_key", key)] {
                    if !path.exists() {
                        return Err(Error::Validation(ValidationError::new(
                            format!("{pointer}/{label}"),
                            format!("OPC UA {label} does not exist: {}", path.display()),
                        )));
                    }
                }
            }
            (None, None) => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Same shape as `transport::tests::options`: one YAML value per key, so a
    /// malformed entry is expressed exactly as it would appear in a plant file.
    fn options(pairs: &[(&str, &str)]) -> BTreeMap<String, serde_yaml::Value> {
        pairs
            .iter()
            .map(|(key, value)| {
                (
                    (*key).to_string(),
                    serde_yaml::from_str(value).expect("option value"),
                )
            })
            .collect()
    }

    const USERS: &str = "[{ username: admin, password: secret }]";

    #[test]
    fn no_security_keys_keeps_the_legacy_endpoint() {
        let config = OpcuaSecurity::from_options(&options(&[]), "/drivers/o/options").unwrap();
        assert_eq!(config, OpcuaSecurity::default());
        assert_eq!(config.policies, vec![SecurityPolicyKind::None]);
        assert!(config.anonymous);
        assert!(!config.auth_required());
        assert!(!config.has_secured_policy());
    }

    #[test]
    fn secured_policies_and_accounts_resolve() {
        let config = OpcuaSecurity::from_options(
            &options(&[
                ("security_policies", "[none, basic256sha256]"),
                ("anonymous", "false"),
                (
                    "users",
                    "[{ username: admin, password: s3cret }, { username: viewer, password: ro }]",
                ),
            ]),
            "/drivers/o/options",
        )
        .unwrap();
        assert_eq!(
            config.policies,
            vec![SecurityPolicyKind::None, SecurityPolicyKind::Basic256Sha256]
        );
        assert!(config.auth_required());
        assert_eq!(config.users.len(), 2);
        assert_eq!(config.users[0].username, "admin");
        assert_eq!(config.users[1].username, "viewer");
    }

    #[test]
    fn every_policy_name_maps_to_one_endpoint_kind() {
        for (name, kind) in [
            ("none", SecurityPolicyKind::None),
            ("basic128rsa15", SecurityPolicyKind::Basic128Rsa15),
            ("basic256", SecurityPolicyKind::Basic256),
            ("basic256sha256", SecurityPolicyKind::Basic256Sha256),
        ] {
            let config = OpcuaSecurity::from_options(
                &options(&[("security_policies", &format!("[{name}]"))]),
                "/drivers/o/options",
            )
            .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(config.policies, vec![kind]);
            assert_eq!(kind.is_secured(), name != "none");
        }
    }

    #[test]
    fn plaintext_credentials_are_refused() {
        // The whole point of the rule: none-only + users looks fine and is not.
        let error = OpcuaSecurity::from_options(
            &options(&[("security_policies", "[none]"), ("users", USERS)]),
            "/drivers/o/options",
        )
        .expect_err("users over none must be rejected");
        let text = error.to_string();
        assert!(text.contains("/drivers/o/options/users"), "{text}");
        assert!(text.contains("plaintext"), "{text}");

        // Users without naming a policy at all defaults to none: same refusal.
        OpcuaSecurity::from_options(&options(&[("users", USERS)]), "/drivers/o/options")
            .expect_err("default policy is none, so users are still plaintext");
    }

    #[test]
    fn no_identity_at_all_is_refused() {
        let error = OpcuaSecurity::from_options(
            &options(&[
                ("anonymous", "false"),
                ("security_policies", "[basic256sha256]"),
            ]),
            "/drivers/o/options",
        )
        .expect_err("anonymous:false with no users cannot be logged into");
        assert!(error.to_string().contains("no identity token"), "{error}");
    }

    #[test]
    fn unknown_policy_and_malformed_entries_are_named_by_pointer() {
        for (key, value, needle) in [
            (
                "security_policies",
                "[sha256]",
                "unknown OPC UA security policy",
            ),
            ("security_policies", "[]", "at least one policy"),
            ("security_policies", "basic256", "must be a list"),
            ("security_policies", "[123]", "must be a string"),
            (
                "security_policies",
                "[basic256, basic256]",
                "duplicate security policy",
            ),
            (
                "anonymous",
                "\"yes-please\"",
                "anonymous must be true or false",
            ),
            ("users", "{ username: a }", "users must be a list"),
            ("users", "[{ username: a }]", "must set a string password"),
            (
                "users",
                "[{ username: \"\" , password: x }]",
                "username must not be empty",
            ),
            (
                "users",
                "[{ username: a, password: x }, { username: a, password: y }]",
                "duplicate OPC UA username",
            ),
            ("certificate", "/tmp/only-cert", "must be set together"),
            (
                "trust_client_certs",
                "\"1\"",
                "trust_client_certs must be true or false",
            ),
        ] {
            let error = OpcuaSecurity::from_options(
                &options(&[("security_policies", "[basic256sha256]"), (key, value)]),
                "/drivers/o/options",
            )
            .expect_err("{key}={value} must be rejected");
            let text = error.to_string();
            assert!(text.contains(needle), "{key}={value}: {text}");
            assert!(
                text.contains("/drivers/o/options"),
                "{key}={value}: pointer missing from {text}"
            );
        }
    }

    #[test]
    fn missing_certificate_files_are_reported_at_load() {
        let error = OpcuaSecurity::from_options(
            &options(&[
                ("security_policies", "[basic256sha256]"),
                ("certificate", "/nonexistent/simulator-v2/cert.der"),
                ("private_key", "/nonexistent/simulator-v2/key.pem"),
            ]),
            "/drivers/o/options",
        )
        .expect_err("absent certificate must fail at check");
        let text = error.to_string();
        assert!(text.contains("/certificate"), "{text}");
        assert!(text.contains("does not exist"), "{text}");
    }

    #[test]
    fn existing_certificate_pair_is_accepted_without_reading_it() {
        let dir =
            std::env::temp_dir().join(format!("simulator-v2-opcua-sec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cert = dir.join("cert.der");
        let key = dir.join("key.pem");
        std::fs::write(&cert, b"placeholder").unwrap();
        std::fs::write(&key, b"placeholder").unwrap();
        let config = OpcuaSecurity::from_options(
            &options(&[
                ("security_policies", "[basic256sha256]"),
                ("anonymous", "false"),
                ("users", USERS),
                ("certificate", &format!("\"{}\"", cert.display())),
                ("private_key", &format!("\"{}\"", key.display())),
                ("trust_client_certs", "true"),
            ]),
            "/drivers/o/options",
        )
        .expect("a present pair must load");
        assert_eq!(config.certificate.as_deref(), Some(cert.as_path()));
        assert!(config.trust_client_certs);
        let _ = std::fs::remove_dir_all(dir);
    }
}
