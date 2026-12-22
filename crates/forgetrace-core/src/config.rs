use crate::models::ProviderKind;
use anyhow::{bail, Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_database")]
    pub database: String,
    #[serde(default = "default_sync_interval")]
    pub sync_interval: String,
    #[serde(default)]
    pub api_token_env: Option<String>,
    #[serde(default)]
    pub include_forks: bool,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default)]
    pub include_globs: Vec<String>,
    #[serde(default)]
    pub exclude_globs: Vec<String>,
    #[serde(default)]
    pub instances: Vec<InstanceConfig>,
}

fn default_listen() -> String {
    "0.0.0.0:8080".to_string()
}

fn default_database() -> String {
    "data/forgetrace.db".to_string()
}

fn default_sync_interval() -> String {
    "1h".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct InstanceConfig {
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    #[serde(default)]
    pub token_env: Option<String>,
    #[serde(default)]
    pub owners: Vec<String>,
    #[serde(default)]
    pub token: Option<String>,
}

impl Config {
    pub fn from_path(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config {}", path.display()))?;
        Self::from_toml(&text)
    }

    pub fn from_toml(text: &str) -> Result<Self> {
        let config: Config = toml::from_str(text).context("failed to parse config TOML")?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if self.instances.is_empty() {
            bail!("config must contain at least one [[instances]] entry");
        }
        let mut names = std::collections::HashSet::new();
        for instance in &self.instances {
            if instance.name.trim().is_empty() {
                bail!("instance name must not be empty");
            }
            if !names.insert(instance.name.clone()) {
                bail!("duplicate instance name {:?}", instance.name);
            }
            if instance.base_url.trim().is_empty() {
                bail!("instance {:?} has empty base_url", instance.name);
            }
            if instance.token.is_none()
                && instance
                    .token_env
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
            {
                bail!(
                    "instance {:?} must define token_env or token",
                    instance.name
                );
            }
        }
        if let Some(name) = self.api_token_env.as_deref() {
            if name.trim().is_empty() {
                bail!("api_token_env must not be empty");
            }
            let token = std::env::var(name)
                .with_context(|| format!("api_token_env {name:?} is not set in the environment"))?;
            if token.trim().is_empty() {
                bail!("environment variable {name:?} referenced by api_token_env is empty");
            }
        }
        Ok(())
    }

    pub fn sync_interval_duration(&self) -> Result<Duration> {
        parse_duration(&self.sync_interval)
    }

    pub fn api_token(&self) -> Option<String> {
        self.api_token_env
            .as_deref()
            .and_then(|name| std::env::var(name).ok())
            .filter(|value| !value.trim().is_empty())
    }

    pub fn resolved_instances(&self) -> Result<Vec<ResolvedInstance>> {
        self.instances
            .iter()
            .map(|instance| {
                let token = instance
                    .token
                    .clone()
                    .filter(|value| !value.trim().is_empty())
                    .or_else(|| {
                        instance
                            .token_env
                            .as_deref()
                            .and_then(|name| std::env::var(name).ok())
                            .filter(|value| !value.trim().is_empty())
                    })
                    .with_context(|| {
                        format!(
                            "token for instance {:?} is missing; set {} or token in config",
                            instance.name,
                            instance.token_env.as_deref().unwrap_or("<token_env>")
                        )
                    })?;
                Ok(ResolvedInstance {
                    name: instance.name.clone(),
                    kind: instance.kind,
                    base_url: instance.base_url.clone(),
                    token,
                    owners: instance.owners.clone(),
                })
            })
            .collect()
    }

    pub fn include_set(&self) -> Result<GlobSet> {
        build_globset(&self.include_globs)
    }

    pub fn exclude_set(&self) -> Result<GlobSet> {
        build_globset(&self.exclude_globs)
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedInstance {
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    pub token: String,
    pub owners: Vec<String>,
}

pub fn build_globset(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(Glob::new(pattern).with_context(|| format!("invalid glob {pattern:?}"))?);
    }
    builder.build().context("failed to build glob set")
}

pub fn parse_duration(value: &str) -> Result<Duration> {
    let value = value.trim();
    if value.is_empty() {
        bail!("sync_interval must not be empty");
    }
    if let Ok(seconds) = value.parse::<u64>() {
        if seconds == 0 {
            bail!("duration must be greater than zero");
        }
        return Ok(Duration::from_secs(seconds));
    }
    let (number, unit) = value.split_at(
        value
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(value.len()),
    );
    if number.is_empty() {
        bail!("invalid duration {value:?}");
    }
    let amount: u64 = number
        .parse()
        .with_context(|| format!("invalid duration number in {value:?}"))?;
    let multiplier = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 60 * 60,
        "d" | "day" | "days" => 24 * 60 * 60,
        other => bail!("unsupported duration unit {other:?} in {value:?}"),
    };
    if amount == 0 {
        bail!("duration must be greater than zero");
    }
    Ok(Duration::from_secs(amount.saturating_mul(multiplier)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_duration_units() {
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_duration("15m").unwrap(), Duration::from_secs(900));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(parse_duration("3600").unwrap(), Duration::from_secs(3600));
        assert!(parse_duration("0m").is_err());
        assert!(parse_duration("0").is_err());
        assert!(parse_duration("nonsense").is_err());
    }

    #[test]
    fn config_requires_instances() {
        let err = Config::from_toml("listen = \"127.0.0.1:0\"").unwrap_err();
        assert!(err.to_string().contains("at least one"));
    }

    #[test]
    fn config_parses_instances_and_globs() {
        let config = Config::from_toml(
            r#"
            include_globs = ["acme/*"]
            exclude_globs = ["acme/legacy-*"]

            [[instances]]
            name = "gh"
            kind = "github"
            base_url = "https://api.github.com"
            token = "test-token"
            "#,
        )
        .unwrap();
        assert_eq!(config.instances.len(), 1);
        assert_eq!(config.instances[0].kind, ProviderKind::GitHub);
        assert!(config.include_set().unwrap().is_match("acme/app"));
        assert!(!config.exclude_set().unwrap().is_match("acme/app"));
        assert!(config.exclude_set().unwrap().is_match("acme/legacy-api"));
    }

    #[test]
    fn duplicate_instance_names_are_rejected() {
        let err = Config::from_toml(
            r#"
            [[instances]]
            name = "x"
            kind = "github"
            base_url = "https://api.github.com"
            token = "a"

            [[instances]]
            name = "x"
            kind = "gitea"
            base_url = "https://gitea.example/api/v1"
            token = "b"
            "#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("duplicate"));
    }
}
