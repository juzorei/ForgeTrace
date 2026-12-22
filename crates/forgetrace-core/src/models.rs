use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    GitHub,
    Gitea,
    Forgejo,
}

impl ProviderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::Gitea => "gitea",
            Self::Forgejo => "forgejo",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::Gitea => "Gitea",
            Self::Forgejo => "Forgejo",
        }
    }

    pub fn supports_traffic(&self) -> bool {
        matches!(self, Self::GitHub)
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProviderKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "github" => Ok(Self::GitHub),
            "gitea" => Ok(Self::Gitea),
            "forgejo" => Ok(Self::Forgejo),
            other => Err(format!(
                "unsupported provider kind {other:?}; expected github, gitea or forgejo"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RepoSort {
    #[default]
    Stars,
    Forks,
    Name,
    Updated,
    Delta,
}

impl RepoSort {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stars => "stars",
            Self::Forks => "forks",
            Self::Name => "name",
            Self::Updated => "updated",
            Self::Delta => "delta",
        }
    }
}

impl fmt::Display for RepoSort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RepoSort {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "stars" => Ok(Self::Stars),
            "forks" => Ok(Self::Forks),
            "name" => Ok(Self::Name),
            "updated" => Ok(Self::Updated),
            "delta" => Ok(Self::Delta),
            other => Err(format!(
                "unsupported sort {other:?}; expected stars, forks, name, updated or delta"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SortOrder {
    Asc,
    #[default]
    Desc,
}

impl SortOrder {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }
}

impl fmt::Display for SortOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SortOrder {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "asc" => Ok(Self::Asc),
            "desc" => Ok(Self::Desc),
            other => Err(format!(
                "unsupported sort order {other:?}; expected asc or desc"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RepoListFilter {
    pub q: Option<String>,
    pub provider: Option<ProviderKind>,
    pub language: Option<String>,
    pub min_stars: Option<i64>,
    pub min_forks: Option<i64>,
    pub archived: Option<bool>,
    pub sort: RepoSort,
    pub order: SortOrder,
    pub limit: Option<i64>,
}

impl RepoListFilter {
    pub fn is_filtered(&self) -> bool {
        self.q
            .as_deref()
            .is_some_and(|query| !query.trim().is_empty())
            || self.provider.is_some()
            || self
                .language
                .as_deref()
                .is_some_and(|language| !language.trim().is_empty())
            || self.min_stars.is_some()
            || self.min_forks.is_some()
            || self.archived.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Capabilities {
    pub traffic: bool,
    pub open_prs: bool,
    pub release_assets: bool,
    pub star_history: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoRef {
    pub owner: String,
    pub name: String,
    pub full_name: String,
    #[serde(default)]
    pub external_id: Option<String>,
}

impl RepoRef {
    pub fn new(owner: impl Into<String>, name: impl Into<String>) -> Self {
        let owner = owner.into();
        let name = name.into();
        let full_name = format!("{owner}/{name}");
        Self {
            owner,
            name,
            full_name,
            external_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct RepoInfo {
    pub external_id: String,
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub html_url: Option<String>,
    pub description: Option<String>,
    pub language: Option<String>,
    pub license: Option<String>,
    pub topics: Vec<String>,
    pub private: bool,
    pub fork: bool,
    pub archived: bool,
    pub created_at: Option<String>,
    pub pushed_at: Option<String>,
    pub updated_at: Option<String>,
    pub stars: i64,
    pub forks: i64,
    pub watchers: i64,
    pub open_issues: i64,
    pub open_prs: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct TrafficPoint {
    pub day: String,
    pub count: i64,
    pub uniques: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct TrafficReferrer {
    pub referrer: String,
    pub count: i64,
    pub uniques: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct TrafficPath {
    pub path: String,
    pub title: Option<String>,
    pub count: i64,
    pub uniques: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct TrafficData {
    pub views: Vec<TrafficPoint>,
    pub clones: Vec<TrafficPoint>,
    pub referrers: Vec<TrafficReferrer>,
    pub paths: Vec<TrafficPath>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub external_id: String,
    pub name: String,
    pub download_count: i64,
    pub size: i64,
    pub content_type: Option<String>,
    pub browser_download_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ReleaseData {
    pub external_id: String,
    pub tag: String,
    pub name: Option<String>,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub draft: bool,
    pub html_url: Option<String>,
    pub assets: Vec<ReleaseAsset>,
}

/// A row of the daily history table.
///
/// Current counter columns are `Some` for a snapshot row. Traffic-only rows for
/// historical days may have `None` counters. Traffic columns are `None` when the
/// provider does not expose traffic (Gitea/Forgejo).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct RepoDailyRow {
    pub day: String,
    pub stars: Option<i64>,
    pub forks: Option<i64>,
    pub watchers: Option<i64>,
    pub open_issues: Option<i64>,
    pub open_prs: Option<i64>,
    pub traffic_views: Option<i64>,
    pub traffic_unique_views: Option<i64>,
    pub traffic_clones: Option<i64>,
    pub traffic_unique_clones: Option<i64>,
    pub traffic_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncRunSummary {
    pub status: String,
    pub repos_total: i64,
    pub repos_ok: i64,
    pub repos_failed: i64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncSummary {
    pub instance_id: i64,
    pub instance_name: String,
    pub repos_total: i64,
    pub repos_ok: i64,
    pub repos_failed: i64,
    pub errors: Vec<String>,
}

impl SyncSummary {
    pub fn status(&self) -> &'static str {
        if self.repos_failed == 0 && self.errors.is_empty() {
            "ok"
        } else if self.repos_ok == 0 {
            "failed"
        } else {
            "partial"
        }
    }

    pub fn error_text(&self) -> Option<String> {
        if self.errors.is_empty() {
            None
        } else {
            let mut text: String = self.errors.join("; ").chars().take(4000).collect();
            if self.errors.join("; ").chars().count() > 4000 {
                text.push_str("...");
            }
            Some(text)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoSummary {
    pub id: i64,
    pub provider: ProviderKind,
    pub instance_name: String,
    pub full_name: String,
    pub html_url: Option<String>,
    pub description: Option<String>,
    pub language: Option<String>,
    pub license: Option<String>,
    pub stars: Option<i64>,
    pub forks: Option<i64>,
    pub open_issues: Option<i64>,
    pub open_prs: Option<i64>,
    pub stars_30d_delta: Option<i64>,
    pub traffic_available: bool,
    pub archived: bool,
    pub fork: bool,
    pub last_sync: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoDetail {
    pub id: i64,
    pub provider: ProviderKind,
    pub instance_name: String,
    pub full_name: String,
    pub owner: String,
    pub name: String,
    pub html_url: Option<String>,
    pub description: Option<String>,
    pub language: Option<String>,
    pub license: Option<String>,
    pub topics: Vec<String>,
    pub private: bool,
    pub fork: bool,
    pub archived: bool,
    pub created_at: Option<String>,
    pub pushed_at: Option<String>,
    pub latest: Option<RepoDailyRow>,
    pub stars_30d_delta: Option<i64>,
    pub traffic_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncRun {
    pub id: i64,
    pub instance_id: i64,
    pub instance_name: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub repos_total: i64,
    pub repos_ok: i64,
    pub repos_failed: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseWithAssets {
    pub release: ReleaseData,
    pub assets: Vec<ReleaseAssetRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseAssetRow {
    pub id: i64,
    pub external_id: String,
    pub name: String,
    pub download_count: i64,
    pub size: i64,
    pub content_type: Option<String>,
    pub browser_download_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseDetail {
    pub id: i64,
    pub external_id: String,
    pub tag: String,
    pub name: Option<String>,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub html_url: Option<String>,
    pub assets: Vec<ReleaseAssetRow>,
}
