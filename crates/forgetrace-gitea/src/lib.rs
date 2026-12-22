use anyhow::{Context, Result};
use async_trait::async_trait;
use forgetrace_core::{
    Capabilities, ForgeProvider, ProviderKind, ReleaseAsset, ReleaseData, RepoInfo, RepoRef,
    TrafficData,
};
use serde_json::Value;

const PAGE_LIMIT: usize = 50;

#[derive(Debug, Clone)]
pub struct GiteaProvider {
    #[allow(dead_code)]
    name: String,
    kind: ProviderKind,
    base_url: String,
    token: String,
    owners: Vec<String>,
    client: reqwest::Client,
}

impl GiteaProvider {
    pub fn new(
        name: String,
        kind: ProviderKind,
        base_url: String,
        token: String,
        owners: Vec<String>,
    ) -> Result<Self> {
        if !matches!(kind, ProviderKind::Gitea | ProviderKind::Forgejo) {
            anyhow::bail!("GiteaProvider requires kind gitea or forgejo, got {kind}");
        }
        let base = base_url.trim_end_matches('/').to_string();
        let base_url = if base.ends_with("/api/v1") {
            base
        } else {
            format!("{base}/api/v1")
        };
        let client = reqwest::Client::builder()
            .user_agent(concat!("forgetrace/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .context("failed to build HTTP client")?;
        Ok(Self {
            name,
            kind,
            base_url,
            token,
            owners,
            client,
        })
    }

    fn api(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn get_json(&self, url: &str) -> Result<Value> {
        let response = self
            .client
            .get(url)
            .header("Authorization", format!("token {}", self.token))
            .header("Accept", "application/json")
            .send()
            .await
            .with_context(|| format!("request to {url} failed"))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            let snippet: String = body.chars().take(500).collect();
            anyhow::bail!("Gitea API error {status} for {url}: {snippet}");
        }
        response
            .json::<Value>()
            .await
            .with_context(|| format!("invalid JSON from {url}"))
    }

    /// Returns `Ok(None)` for 404, an error for any other non-success status.
    async fn get_json_optional(&self, url: &str) -> Result<Option<Value>> {
        let response = self
            .client
            .get(url)
            .header("Authorization", format!("token {}", self.token))
            .header("Accept", "application/json")
            .send()
            .await
            .with_context(|| format!("request to {url} failed"))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            let snippet: String = body.chars().take(500).collect();
            anyhow::bail!("Gitea API error {status} for {url}: {snippet}");
        }
        Ok(Some(
            response
                .json::<Value>()
                .await
                .with_context(|| format!("invalid JSON from {url}"))?,
        ))
    }

    async fn list_from_endpoint(&self, endpoint: &str, out: &mut Vec<RepoRef>) -> Result<()> {
        for page in 1..=1000usize {
            let url = self.api(&format!("{endpoint}?page={page}&limit={PAGE_LIMIT}"));
            let value = self.get_json(&url).await?;
            let items = value
                .as_array()
                .with_context(|| format!("expected array from {url}"))?;
            for item in items {
                if let Some(repo) = parse_repo_ref(item) {
                    out.push(repo);
                }
            }
            if items.len() < PAGE_LIMIT {
                break;
            }
        }
        Ok(())
    }

    async fn resolve_owner_endpoint(&self, owner: &str) -> Result<String> {
        let org = format!("/orgs/{owner}/repos");
        let url = self.api(&format!("{org}?page=1&limit={PAGE_LIMIT}"));
        if self.get_json_optional(&url).await?.is_some() {
            return Ok(org);
        }
        Ok(format!("/users/{owner}/repos"))
    }
}

#[async_trait]
impl ForgeProvider for GiteaProvider {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            traffic: false,
            open_prs: true,
            release_assets: true,
            star_history: false,
        }
    }

    async fn list_repos(&self) -> Result<Vec<RepoRef>> {
        let mut repos = Vec::new();
        if self.owners.is_empty() {
            self.list_from_endpoint("/user/repos", &mut repos).await?;
        } else {
            for owner in &self.owners {
                let endpoint = self.resolve_owner_endpoint(owner).await?;
                self.list_from_endpoint(&endpoint, &mut repos).await?;
            }
        }
        let mut seen = std::collections::HashSet::new();
        repos.retain(|repo| seen.insert(repo.full_name.clone()));
        Ok(repos)
    }

    async fn fetch_repo(&self, repo: &RepoRef) -> Result<RepoInfo> {
        let url = self.api(&format!("/repos/{}/{}", repo.owner, repo.name));
        let value = self.get_json(&url).await?;
        parse_repo_info(&value).with_context(|| format!("failed to parse repo {}", repo.full_name))
    }

    async fn fetch_traffic(&self, _repo: &RepoRef) -> Result<Option<TrafficData>> {
        Ok(None)
    }

    async fn fetch_releases(&self, repo: &RepoRef) -> Result<Vec<ReleaseData>> {
        let mut releases = Vec::new();
        for page in 1..=1000usize {
            let url = self.api(&format!(
                "/repos/{}/{}/releases?draft=false&page={page}&limit={PAGE_LIMIT}",
                repo.owner, repo.name
            ));
            let value = self.get_json(&url).await?;
            let items = value
                .as_array()
                .with_context(|| format!("expected array from {url}"))?;
            for item in items {
                if let Some(release) = parse_release(item) {
                    releases.push(release);
                }
            }
            if items.len() < PAGE_LIMIT {
                break;
            }
        }
        Ok(releases)
    }
}

fn value_string(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    }
}

fn value_i64(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|v| v as i64)),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

fn value_bool(value: Option<&Value>, default: bool) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.as_str(), "true" | "1" | "yes"),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => default,
    }
}

fn parse_license(value: &Value) -> Option<String> {
    fn from_value(value: &Value) -> Option<String> {
        match value {
            Value::String(s) => (!s.trim().is_empty()).then(|| s.clone()),
            Value::Object(obj) => {
                for key in ["spdx_id", "name", "key"] {
                    if let Some(found) = obj.get(key).and_then(Value::as_str) {
                        if !found.trim().is_empty() && found != "NOASSERTION" {
                            return Some(found.to_string());
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    if let Some(license) = value.get("license").and_then(from_value) {
        return Some(license);
    }
    value
        .get("licenses")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find_map(from_value))
}

fn owner_from(value: &Value, full_name: &str) -> Option<String> {
    let owner = value.get("owner").and_then(|owner| {
        owner
            .get("login")
            .and_then(Value::as_str)
            .or_else(|| owner.get("username").and_then(Value::as_str))
            .map(str::to_string)
    });
    owner.or_else(|| {
        full_name
            .split_once('/')
            .map(|(owner, _)| owner.to_string())
    })
}

fn parse_repo_ref(value: &Value) -> Option<RepoRef> {
    let full_name = value.get("full_name").and_then(Value::as_str)?.to_string();
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| full_name.split_once('/').map(|(_, name)| name.to_string()))?;
    let owner = owner_from(value, &full_name)?;
    Some(RepoRef {
        owner,
        name,
        full_name,
        external_id: value_i64(value.get("id")).map(|id| id.to_string()),
    })
}

fn parse_repo_info(value: &Value) -> Result<RepoInfo> {
    let full_name = value
        .get("full_name")
        .and_then(Value::as_str)
        .or_else(|| {
            let name = value.get("name").and_then(Value::as_str)?;
            Some(name)
        })
        .context("repo has no full_name/name")?
        .to_string();
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| full_name.split_once('/').map(|(_, name)| name.to_string()))
        .context("repo has no name")?;
    let owner = owner_from(value, &full_name)
        .or_else(|| {
            full_name
                .split_once('/')
                .map(|(owner, _)| owner.to_string())
        })
        .context("repo has no owner")?;
    let external_id = value
        .get("id")
        .and_then(|id| value_i64(Some(id)))
        .map(|id| id.to_string())
        .unwrap_or_else(|| full_name.clone());
    let updated_at = value_string(value.get("updated_at"));
    let pushed_at = value_string(value.get("pushed_at")).or_else(|| updated_at.clone());
    let topics = value
        .get("topics")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let full_name = if full_name.contains('/') {
        full_name
    } else {
        format!("{owner}/{name}")
    };

    Ok(RepoInfo {
        external_id,
        owner,
        name,
        full_name,
        html_url: value_string(value.get("html_url")),
        description: value_string(value.get("description")),
        language: value_string(value.get("language")),
        license: parse_license(value),
        topics,
        private: value_bool(value.get("private"), false),
        fork: value_bool(value.get("fork"), false),
        archived: value_bool(value.get("archived"), false),
        created_at: value_string(value.get("created_at")),
        pushed_at,
        updated_at,
        stars: value_i64(value.get("stars_count"))
            .or_else(|| value_i64(value.get("stargazers_count")))
            .unwrap_or(0),
        forks: value_i64(value.get("forks_count")).unwrap_or(0),
        watchers: value_i64(value.get("watchers_count")).unwrap_or(0),
        open_issues: value_i64(value.get("open_issues_count")).unwrap_or(0),
        open_prs: value_i64(value.get("open_pr_counter")),
    })
}

fn parse_release(value: &Value) -> Option<ReleaseData> {
    let external_id = value_i64(value.get("id"))?.to_string();
    let tag = value.get("tag_name").and_then(Value::as_str)?.to_string();
    let assets = value
        .get("assets")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_asset).collect())
        .unwrap_or_default();
    Some(ReleaseData {
        external_id,
        tag,
        name: value_string(value.get("name")),
        published_at: value_string(value.get("published_at")),
        prerelease: value_bool(value.get("prerelease"), false),
        draft: value_bool(value.get("draft"), false),
        html_url: value_string(value.get("html_url")),
        assets,
    })
}

fn parse_asset(value: &Value) -> Option<ReleaseAsset> {
    let external_id = value_i64(value.get("id"))?.to_string();
    let name = value.get("name").and_then(Value::as_str)?.to_string();
    Some(ReleaseAsset {
        external_id,
        name,
        download_count: value_i64(value.get("download_count")).unwrap_or(0),
        size: value_i64(value.get("size")).unwrap_or(0),
        content_type: value_string(value.get("content_type"))
            .or_else(|| value_string(value.get("mime_type"))),
        browser_download_url: value_string(value.get("browser_download_url"))
            .or_else(|| value_string(value.get("download_url"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn provider(server: &MockServer, owners: Vec<String>) -> GiteaProvider {
        GiteaProvider::new(
            "codeberg".into(),
            ProviderKind::Forgejo,
            server.uri(),
            "secret".into(),
            owners,
        )
        .unwrap()
    }

    fn repo_json(id: i64, owner: &str, name: &str) -> Value {
        json!({
            "id": id,
            "name": name,
            "full_name": format!("{owner}/{name}"),
            "owner": {"login": owner},
            "html_url": format!("https://example.test/{owner}/{name}"),
            "description": "desc",
            "language": "Rust",
            "license": {"spdx_id": "MIT"},
            "topics": ["test"],
            "private": false,
            "fork": false,
            "archived": false,
            "created_at": "2025-01-01T00:00:00Z",
            "updated_at": "2025-02-01T00:00:00Z",
            "stars_count": 10,
            "forks_count": 2,
            "watchers_count": 3,
            "open_issues_count": 4,
            "open_pr_counter": 1
        })
    }

    #[test]
    fn normalizes_base_url() {
        let p = GiteaProvider::new(
            "x".into(),
            ProviderKind::Gitea,
            "https://gitea.example/".into(),
            "t".into(),
            vec![],
        )
        .unwrap();
        assert_eq!(p.base_url, "https://gitea.example/api/v1");
        let p = GiteaProvider::new(
            "x".into(),
            ProviderKind::Gitea,
            "https://gitea.example/api/v1/".into(),
            "t".into(),
            vec![],
        )
        .unwrap();
        assert_eq!(p.base_url, "https://gitea.example/api/v1");
    }

    #[tokio::test]
    async fn lists_repos_with_pagination() {
        let server = MockServer::start().await;
        let mut page1 = Vec::new();
        for i in 0..50 {
            page1.push(repo_json(i + 1, "acme", &format!("repo-{i}")));
        }
        let mut page2 = Vec::new();
        for i in 50..70 {
            page2.push(repo_json(i + 1, "acme", &format!("repo-{i}")));
        }
        Mock::given(method("GET"))
            .and(path("/api/v1/user/repos"))
            .and(query_param("page", "1"))
            .and(query_param("limit", "50"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(page1)))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user/repos"))
            .and(query_param("page", "2"))
            .and(query_param("limit", "50"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(page2)))
            .mount(&server)
            .await;

        let repos = provider(&server, vec![]).await.list_repos().await.unwrap();
        assert_eq!(repos.len(), 70);
        assert_eq!(repos[0].full_name, "acme/repo-0");
        assert!(repos[0].external_id.is_some());
    }

    #[tokio::test]
    async fn falls_back_from_org_to_user_endpoint() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/acme/repos"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/users/acme/repos"))
            .and(query_param("page", "1"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!([repo_json(1, "acme", "one")])),
            )
            .mount(&server)
            .await;

        let repos = provider(&server, vec!["acme".into()])
            .await
            .list_repos()
            .await
            .unwrap();
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].full_name, "acme/one");
    }

    #[tokio::test]
    async fn fetches_repo_and_handles_license_shapes() {
        let server = MockServer::start().await;
        let mut repo = repo_json(7, "acme", "app");
        repo["license"] = Value::Null;
        repo["licenses"] = json!([{"name": "Apache-2.0"}]);
        repo["owner"] = json!({"username": "acme"});
        repo["open_pr_counter"] = json!(5);
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/acme/app"))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo))
            .mount(&server)
            .await;

        let p = provider(&server, vec![]).await;
        let info = p.fetch_repo(&RepoRef::new("acme", "app")).await.unwrap();
        assert_eq!(info.external_id, "7");
        assert_eq!(info.license.as_deref(), Some("Apache-2.0"));
        assert_eq!(info.open_prs, Some(5));
        assert_eq!(info.stars, 10);
    }

    #[tokio::test]
    async fn traffic_is_unavailable() {
        let p = GiteaProvider::new(
            "x".into(),
            ProviderKind::Gitea,
            "https://gitea.example".into(),
            "t".into(),
            vec![],
        )
        .unwrap();
        assert!(p
            .fetch_traffic(&RepoRef::new("a", "b"))
            .await
            .unwrap()
            .is_none());
        assert!(!p.capabilities().traffic);
    }

    #[tokio::test]
    async fn fetches_releases_with_assets() {
        let server = MockServer::start().await;
        let releases = json!([{
            "id": 100,
            "tag_name": "v1.0.0",
            "name": "First",
            "published_at": "2025-03-01T10:00:00Z",
            "prerelease": false,
            "draft": false,
            "html_url": "https://example.test/acme/app/releases/tag/v1.0.0",
            "assets": [{
                "id": 9,
                "name": "app.tar.gz",
                "size": 1234,
                "content_type": "application/gzip",
                "browser_download_url": "https://example.test/app.tar.gz",
                "download_count": 42
            }]
        }]);
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/acme/app/releases"))
            .and(query_param("draft", "false"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(releases))
            .mount(&server)
            .await;

        let p = provider(&server, vec![]).await;
        let releases = p
            .fetch_releases(&RepoRef::new("acme", "app"))
            .await
            .unwrap();
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].tag, "v1.0.0");
        assert_eq!(releases[0].assets[0].download_count, 42);
    }
}
