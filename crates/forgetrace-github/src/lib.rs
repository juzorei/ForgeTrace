use anyhow::{Context, Result};
use async_trait::async_trait;
use forgetrace_core::{
    day_from_rfc3339, Capabilities, ForgeProvider, ProviderKind, ReleaseAsset, ReleaseData,
    RepoInfo, RepoRef, SyncOptions, TrafficData, TrafficPath, TrafficPoint, TrafficReferrer,
};
use serde_json::Value;

const PER_PAGE: usize = 100;

struct RepoMetadata {
    info: RepoInfo,
    combined: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct GitHubProvider {
    #[allow(dead_code)]
    name: String,
    base_url: String,
    token: String,
    owners: Vec<String>,
    client: reqwest::Client,
}

impl GitHubProvider {
    pub fn new(name: String, base_url: String, token: String, owners: Vec<String>) -> Result<Self> {
        let base_url = base_url.trim_end_matches('/').to_string();
        let client = reqwest::Client::builder()
            .user_agent(concat!("forgetrace/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .context("failed to build HTTP client")?;
        Ok(Self {
            name,
            base_url,
            token,
            owners,
            client,
        })
    }

    fn api(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn request(&self, url: &str) -> reqwest::RequestBuilder {
        self.client
            .get(url)
            .header("Authorization", format!("Bearer {}", self.token))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    async fn get_json(&self, url: &str) -> Result<Value> {
        self.get_response(url)
            .await?
            .json::<Value>()
            .await
            .with_context(|| format!("invalid JSON from {url}"))
    }

    async fn get_response(&self, url: &str) -> Result<reqwest::Response> {
        let response = self
            .request(url)
            .send()
            .await
            .with_context(|| format!("request to {url} failed"))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            let snippet: String = body.chars().take(500).collect();
            anyhow::bail!("GitHub API error {status} for {url}: {snippet}");
        }
        anyhow::ensure!(
            status == reqwest::StatusCode::OK,
            "unexpected GitHub status {status} for {url}"
        );
        Ok(response)
    }

    async fn get_json_optional(&self, url: &str) -> Result<Option<Value>> {
        let response = self
            .request(url)
            .send()
            .await
            .with_context(|| format!("request to {url} failed"))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || (status == reqwest::StatusCode::FORBIDDEN
                && response.headers().contains_key("retry-after"))
        {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!("GitHub rate limit exceeded for {url}: {body}");
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            let remaining = response
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            if remaining.as_deref() == Some("0") {
                let body = response.text().await.unwrap_or_default();
                anyhow::bail!("GitHub rate limit exceeded for {url}: {body}");
            }
            return Ok(None);
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            let snippet: String = body.chars().take(500).collect();
            anyhow::bail!("GitHub API error {status} for {url}: {snippet}");
        }
        Ok(Some(
            response
                .json::<Value>()
                .await
                .with_context(|| format!("invalid JSON from {url}"))?,
        ))
    }

    /// Like `get_json_optional`, but only treats 404 as "not found" and
    /// propagates 403/429 errors (important for org → user fallback).
    async fn get_json_allow_404(&self, url: &str) -> Result<Option<Value>> {
        let response = self
            .request(url)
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
            anyhow::bail!("GitHub API error {status} for {url}: {snippet}");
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
            let separator = if endpoint.contains('?') { '&' } else { '?' };
            let url = self.api(&format!(
                "{endpoint}{separator}per_page={PER_PAGE}&page={page}"
            ));
            let value = self.get_json(&url).await?;
            let items = value
                .as_array()
                .with_context(|| format!("expected array from {url}"))?;
            for item in items {
                if let Some(repo) = parse_repo_ref(item) {
                    out.push(repo);
                }
            }
            if items.len() < PER_PAGE {
                break;
            }
        }
        Ok(())
    }

    async fn resolve_owner_endpoint(&self, owner: &str) -> Result<String> {
        let org = format!("/orgs/{owner}/repos");
        let url = self.api(&format!("{org}?per_page=1&page=1"));
        if self.get_json_allow_404(&url).await?.is_some() {
            return Ok(org);
        }
        Ok(format!("/users/{owner}/repos"))
    }

    async fn fetch_metadata(&self, repo: &RepoRef) -> Result<RepoMetadata> {
        let url = self.api(&format!("/repos/{}/{}", repo.owner, repo.name));
        let value = self.get_json(&url).await?;
        let info = parse_repo_metadata(&value)
            .with_context(|| format!("failed to parse repo {}", repo.full_name))?;
        Ok(RepoMetadata {
            info,
            combined: value.get("open_issues_count").and_then(Value::as_i64),
        })
    }

    async fn with_open_counts(&self, repo: &RepoRef, metadata: RepoMetadata) -> Result<RepoInfo> {
        // GitHub's total includes PRs. Never store it as issues if the split is unknown.
        let combined = metadata
            .combined
            .filter(|n| *n >= 0)
            .context("missing or invalid open_issues_count")?;
        let prs = if combined == 0 {
            0
        } else {
            self.count_open_prs(repo, combined)
                .await
                .context("failed to count open PRs")?
        };
        Ok(RepoInfo {
            open_issues: combined - prs,
            open_prs: Some(prs),
            ..metadata.info
        })
    }

    async fn count_open_prs(&self, repo: &RepoRef, combined: i64) -> Result<i64> {
        let mut ids = std::collections::HashSet::new();
        let mut advertised_by_previous_page = false;
        for page in 1..=1000usize {
            let url = self.api(&format!(
                "/repos/{}/{}/pulls?state=open&per_page={PER_PAGE}&page={page}",
                repo.owner, repo.name
            ));
            let response = self.get_response(&url).await?;
            // A short page is not terminal if GitHub advertises another one.
            // Build subsequent URLs ourselves, never send credentials to a Link URL.
            let mut has_next = false;
            for link in response.headers().get_all(reqwest::header::LINK) {
                let link = link.to_str().context("invalid PR pagination header")?;
                has_next |= link.contains("rel=\"next\"") || link.contains("rel=next");
            }
            let items = response
                .json::<Vec<Value>>()
                .await
                .context("expected an array of open PRs")?;
            anyhow::ensure!(items.len() <= PER_PAGE, "oversized open PR page");
            // A probe after a full page without a next link may be empty.
            if items.is_empty() {
                anyhow::ensure!(
                    !advertised_by_previous_page && !has_next,
                    "empty PR page conflicts with a next link"
                );
            }
            for item in &items {
                let id = item
                    .get("id")
                    .and_then(Value::as_u64)
                    .filter(|id| *id > 0)
                    .context("invalid open PR id")?;
                anyhow::ensure!(ids.insert(id), "duplicate open PR id {id}");
                if let Some(state) = item.get("state") {
                    anyhow::ensure!(state == "open", "unexpected PR state");
                }
            }
            let total = ids.len() as i64;
            anyhow::ensure!(total <= combined, "open PR count exceeds open_issues_count");
            if items.len() < PER_PAGE && !has_next {
                return Ok(total);
            }
            advertised_by_previous_page = has_next;
        }
        anyhow::bail!("open PR pagination limit reached before the last page")
    }
}

#[async_trait]
impl ForgeProvider for GitHubProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::GitHub
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            traffic: true,
            open_prs: true,
            release_assets: true,
            star_history: false,
        }
    }

    async fn list_repos(&self) -> Result<Vec<RepoRef>> {
        let mut repos = Vec::new();
        if self.owners.is_empty() {
            self.list_from_endpoint(
                "/user/repos?visibility=all&affiliation=owner,collaborator,organization_member",
                &mut repos,
            )
            .await?;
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
        let metadata = self.fetch_metadata(repo).await?;
        self.with_open_counts(repo, metadata).await
    }

    async fn fetch_repo_for_sync(
        &self,
        repo: &RepoRef,
        opts: &SyncOptions,
    ) -> Result<Option<RepoInfo>> {
        let metadata = self.fetch_metadata(repo).await?;
        if !opts.should_include(&metadata.info) {
            return Ok(None);
        }
        self.with_open_counts(repo, metadata).await.map(Some)
    }

    async fn fetch_traffic(&self, repo: &RepoRef) -> Result<Option<TrafficData>> {
        let views_url = self.api(&format!(
            "/repos/{}/{}/traffic/views?per=day",
            repo.owner, repo.name
        ));
        let Some(views_value) = self.get_json_optional(&views_url).await? else {
            return Ok(None);
        };
        let clones_url = self.api(&format!(
            "/repos/{}/{}/traffic/clones?per=day",
            repo.owner, repo.name
        ));
        let Some(clones_value) = self.get_json_optional(&clones_url).await? else {
            return Ok(None);
        };

        let views = parse_traffic_points(views_value.get("views"));
        let clones = parse_traffic_points(clones_value.get("clones"));

        let referrers_url = self.api(&format!(
            "/repos/{}/{}/traffic/popular/referrers",
            repo.owner, repo.name
        ));
        let referrers = match self.get_json_optional(&referrers_url).await? {
            Some(value) => parse_referrers(&value),
            None => Vec::new(),
        };

        let paths_url = self.api(&format!(
            "/repos/{}/{}/traffic/popular/paths",
            repo.owner, repo.name
        ));
        let paths = match self.get_json_optional(&paths_url).await? {
            Some(value) => parse_paths(&value),
            None => Vec::new(),
        };

        Ok(Some(TrafficData {
            views,
            clones,
            referrers,
            paths,
        }))
    }

    async fn fetch_releases(&self, repo: &RepoRef) -> Result<Vec<ReleaseData>> {
        let mut releases = Vec::new();
        for page in 1..=1000usize {
            let url = self.api(&format!(
                "/repos/{}/{}/releases?per_page={PER_PAGE}&page={page}",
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
            if items.len() < PER_PAGE {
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

fn parse_license(value: &Value) -> Option<String> {
    let license = value.get("license")?;
    if license.is_null() {
        return None;
    }
    if let Some(s) = license.as_str() {
        return (!s.trim().is_empty()).then(|| s.to_string());
    }
    for key in ["spdx_id", "key", "name"] {
        if let Some(found) = license.get(key).and_then(Value::as_str) {
            if !found.trim().is_empty() && found != "NOASSERTION" {
                return Some(found.to_string());
            }
        }
    }
    None
}

fn parse_repo_ref(value: &Value) -> Option<RepoRef> {
    let full_name = value.get("full_name").and_then(Value::as_str)?.to_string();
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| full_name.split_once('/').map(|(_, name)| name.to_string()))?;
    let owner = value
        .get("owner")
        .and_then(|owner| {
            owner
                .get("login")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            full_name
                .split_once('/')
                .map(|(owner, _)| owner.to_string())
        })?;
    Some(RepoRef {
        owner,
        name,
        full_name,
        external_id: value_i64(value.get("id")).map(|id| id.to_string()),
    })
}

fn parse_repo_metadata(value: &Value) -> Result<RepoInfo> {
    let full_name = value
        .get("full_name")
        .and_then(Value::as_str)
        .context("repo has no full_name")?
        .to_string();
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| full_name.split_once('/').map(|(_, name)| name.to_string()))
        .context("repo has no name")?;
    let owner = value
        .get("owner")
        .and_then(|owner| owner.get("login").and_then(Value::as_str))
        .map(str::to_string)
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
    let watchers = value_i64(value.get("subscribers_count"))
        .or_else(|| value_i64(value.get("watchers_count")))
        .unwrap_or(0);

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
        private: value
            .get("private")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        fork: value.get("fork").and_then(Value::as_bool).unwrap_or(false),
        archived: value
            .get("archived")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        created_at: value_string(value.get("created_at")),
        pushed_at: value_string(value.get("pushed_at")),
        updated_at: value_string(value.get("updated_at")),
        stars: value_i64(value.get("stargazers_count")).unwrap_or(0),
        forks: value_i64(value.get("forks_count")).unwrap_or(0),
        watchers,
        ..RepoInfo::default()
    })
}

fn parse_traffic_points(value: Option<&Value>) -> Vec<TrafficPoint> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let timestamp = item.get("timestamp").and_then(Value::as_str)?;
                    let day = day_from_rfc3339(timestamp)?;
                    Some(TrafficPoint {
                        day,
                        count: value_i64(item.get("count")).unwrap_or(0),
                        uniques: value_i64(item.get("uniques")).unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_referrers(value: &Value) -> Vec<TrafficReferrer> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(TrafficReferrer {
                        referrer: item.get("referrer").and_then(Value::as_str)?.to_string(),
                        count: value_i64(item.get("count")).unwrap_or(0),
                        uniques: value_i64(item.get("uniques")),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_paths(value: &Value) -> Vec<TrafficPath> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(TrafficPath {
                        path: item.get("path").and_then(Value::as_str)?.to_string(),
                        title: value_string(item.get("title")),
                        count: value_i64(item.get("count")).unwrap_or(0),
                        uniques: value_i64(item.get("uniques")),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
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
        prerelease: value
            .get("prerelease")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        draft: value.get("draft").and_then(Value::as_bool).unwrap_or(false),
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
        content_type: value_string(value.get("content_type")),
        browser_download_url: value_string(value.get("browser_download_url")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn provider(server: &MockServer) -> GitHubProvider {
        GitHubProvider::new("github".into(), server.uri(), "secret".into(), vec![]).unwrap()
    }

    fn repo_json(id: i64, name: &str) -> Value {
        json!({
            "id": id,
            "name": name,
            "full_name": format!("acme/{name}"),
            "owner": {"login": "acme"},
            "html_url": format!("https://github.com/acme/{name}"),
            "description": "desc",
            "language": "Rust",
            "license": {"spdx_id": "MIT"},
            "topics": ["cli"],
            "private": false,
            "fork": false,
            "archived": false,
            "created_at": "2025-01-01T00:00:00Z",
            "pushed_at": "2025-02-01T00:00:00Z",
            "updated_at": "2025-02-01T00:00:00Z",
            "stargazers_count": 10,
            "forks_count": 2,
            "subscribers_count": 3,
            "open_issues_count": 4
        })
    }

    #[tokio::test]
    async fn lists_repos_with_pagination() {
        let server = MockServer::start().await;
        let page1: Vec<Value> = (0..100)
            .map(|i| repo_json(i + 1, &format!("r{i}")))
            .collect();
        let page2 = vec![repo_json(101, "r100")];
        Mock::given(method("GET"))
            .and(path("/user/repos"))
            .and(query_param("per_page", "100"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(page1)))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/user/repos"))
            .and(query_param("per_page", "100"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(page2)))
            .mount(&server)
            .await;

        let repos = provider(&server).list_repos().await.unwrap();
        assert_eq!(repos.len(), 101);
        assert_eq!(repos[100].full_name, "acme/r100");
    }

    #[tokio::test]
    async fn fetches_repo_and_counts_open_prs() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/app"))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo_json(7, "app")))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/app/pulls"))
            .and(query_param("state", "open"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id": 1}, {"id": 2}])))
            .mount(&server)
            .await;

        let info = provider(&server)
            .fetch_repo(&RepoRef::new("acme", "app"))
            .await
            .unwrap();
        assert_eq!(info.external_id, "7");
        assert_eq!(info.stars, 10);
        assert_eq!(info.watchers, 3);
        assert_eq!(info.open_prs, Some(2));
        assert_eq!(info.open_issues, 2);
        assert_eq!(info.license.as_deref(), Some("MIT"));
    }

    #[tokio::test]
    async fn sync_filters_archived_repos_before_counting_prs() {
        use forgetrace_core::{build_globset, sync_instance, SyncStore};
        use forgetrace_store::SqliteStore;

        let server = MockServer::start().await;
        let mut archived = repo_json(7, "legacy");
        archived["archived"] = json!(true);
        Mock::given(path("/user/repos"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!([{"full_name": "acme/legacy"}])),
            )
            .mount(&server)
            .await;
        Mock::given(path("/repos/acme/legacy"))
            .respond_with(ResponseTemplate::new(200).set_body_json(archived))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(path("/repos/acme/legacy/pulls"))
            .respond_with(ResponseTemplate::new(429))
            .expect(1)
            .mount(&server)
            .await;

        let store = SqliteStore::open_in_memory().unwrap();
        let id = store
            .ensure_instance(ProviderKind::GitHub, "github", &server.uri())
            .unwrap();
        let github = provider(&server);
        let mut opts = SyncOptions {
            day: None,
            include_forks: false,
            include_archived: false,
            include: build_globset(&[]).unwrap(),
            exclude: build_globset(&[]).unwrap(),
        };
        let skipped = sync_instance(&github, &store, id, "github", &opts).await;
        assert_eq!(skipped.status(), "ok", "{skipped:?}");
        assert_eq!(skipped.repos_ok, 1);
        assert!(store.list_repos().unwrap().is_empty());

        opts.include_archived = true;
        let included = sync_instance(&github, &store, id, "github", &opts).await;
        assert_eq!(included.repos_failed, 1);
        assert!(included.errors[0].contains("429"));
        assert!(store.list_repos().unwrap().is_empty());
    }

    #[tokio::test]
    async fn rejects_failed_or_unreliable_pr_counts_instead_of_reporting_combined_issues() {
        for response in [
            ResponseTemplate::new(429),
            ResponseTemplate::new(206).set_body_json(json!([{"id": 1}])),
            ResponseTemplate::new(200).set_body_json(json!({"message": "not a list"})),
            ResponseTemplate::new(200).set_body_json(json!([null])),
            ResponseTemplate::new(200).set_body_json(json!([{"id": 1}, {"id": 1}])),
            ResponseTemplate::new(200).set_body_json(json!([{"id": 1, "state": "closed"}])),
            ResponseTemplate::new(200).set_body_json(json!([
                {"id": 1}, {"id": 2}, {"id": 3}, {"id": 4}, {"id": 5}
            ])),
        ] {
            let server = MockServer::start().await;
            Mock::given(path("/repos/acme/app"))
                .respond_with(ResponseTemplate::new(200).set_body_json(repo_json(7, "app")))
                .mount(&server)
                .await;
            Mock::given(path("/repos/acme/app/pulls"))
                .respond_with(response)
                .mount(&server)
                .await;
            let result = provider(&server)
                .fetch_repo(&RepoRef::new("acme", "app"))
                .await;
            assert!(result.is_err(), "unreliable count returned {result:?}");
        }
    }

    #[tokio::test]
    async fn short_page_with_next_link_is_not_a_complete_pr_count() {
        let server = MockServer::start().await;
        Mock::given(path("/repos/acme/app"))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo_json(7, "app")))
            .mount(&server)
            .await;
        Mock::given(path("/repos/acme/app/pulls"))
            .and(query_param("page", "1"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("Link", "</repos/acme/app/pulls?page=2>; rel=\"next\"")
                    .set_body_json(json!([{"id": 1}])),
            )
            .mount(&server)
            .await;
        Mock::given(path("/repos/acme/app/pulls"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id": 2}])))
            .mount(&server)
            .await;
        let info = provider(&server)
            .fetch_repo(&RepoRef::new("acme", "app"))
            .await
            .unwrap();
        assert_eq!((info.open_issues, info.open_prs), (2, Some(2)));
    }

    async fn count_with_empty_second_page(first_len: usize, has_next: bool) -> Result<i64> {
        let server = MockServer::start().await;
        let page: Vec<_> = (1..=first_len).map(|id| json!({"id": id})).collect();
        let mut response = ResponseTemplate::new(200).set_body_json(page);
        if has_next {
            response =
                response.insert_header("Link", "</repos/acme/app/pulls?page=2>; rel=\"next\"");
        }
        Mock::given(path("/repos/acme/app/pulls"))
            .and(query_param("page", "1"))
            .respond_with(response)
            .mount(&server)
            .await;
        Mock::given(path("/repos/acme/app/pulls"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
        provider(&server)
            .count_open_prs(&RepoRef::new("acme", "app"), first_len as i64 + 1)
            .await
    }

    #[tokio::test]
    async fn rejects_empty_pr_page_advertised_by_next_link() {
        for len in [1, PER_PAGE] {
            assert!(count_with_empty_second_page(len, true).await.is_err());
        }
    }

    #[tokio::test]
    async fn accepts_empty_pr_probe_after_full_page_without_next_link() {
        let count = count_with_empty_second_page(PER_PAGE, false).await.unwrap();
        assert_eq!(count, PER_PAGE as i64);
    }

    #[tokio::test]
    async fn rejects_invalid_issue_totals_and_incomplete_pagination() {
        for total in [json!(null), json!(-1), json!(2.5), json!(101)] {
            let server = MockServer::start().await;
            let mut repo = repo_json(7, "app");
            repo["open_issues_count"] = total;
            Mock::given(path("/repos/acme/app"))
                .respond_with(ResponseTemplate::new(200).set_body_json(repo))
                .mount(&server)
                .await;
            let page: Vec<_> = (1..=100).map(|id| json!({"id": id})).collect();
            Mock::given(path("/repos/acme/app/pulls"))
                .and(query_param("page", "1"))
                .respond_with(ResponseTemplate::new(200).set_body_json(page))
                .mount(&server)
                .await;
            assert!(provider(&server)
                .fetch_repo(&RepoRef::new("acme", "app"))
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn traffic_parses_points_and_handles_forbidden() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/app/traffic/views"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "count": 15,
                "uniques": 9,
                "views": [{"timestamp": "2026-12-20T00:00:00Z", "count": 10, "uniques": 6}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/app/traffic/clones"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "count": 3,
                "uniques": 2,
                "clones": [{"timestamp": "2026-12-20T00:00:00Z", "count": 3, "uniques": 2}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/app/traffic/popular/referrers"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"referrer": "example.com", "count": 4, "uniques": 2}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/app/traffic/popular/paths"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"path": "/acme/app", "title": "App", "count": 5, "uniques": 3}
            ])))
            .mount(&server)
            .await;

        let traffic = provider(&server)
            .fetch_traffic(&RepoRef::new("acme", "app"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(traffic.views[0].day, "2026-12-20");
        assert_eq!(traffic.views[0].count, 10);
        assert_eq!(traffic.clones[0].count, 3);
        assert_eq!(traffic.referrers[0].referrer, "example.com");
        assert_eq!(traffic.paths[0].path, "/acme/app");

        let denied = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/app/traffic/views"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&denied)
            .await;
        let p = provider(&denied);
        assert!(p
            .fetch_traffic(&RepoRef::new("acme", "app"))
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn fetches_releases_with_assets() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/app/releases"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "id": 100,
                "tag_name": "v1.0.0",
                "name": "First",
                "published_at": "2025-03-01T10:00:00Z",
                "prerelease": false,
                "draft": false,
                "html_url": "https://github.com/acme/app/releases/tag/v1.0.0",
                "assets": [{
                    "id": 9,
                    "name": "app.tar.gz",
                    "size": 1234,
                    "content_type": "application/gzip",
                    "browser_download_url": "https://github.com/app.tar.gz",
                    "download_count": 42
                }]
            }])))
            .mount(&server)
            .await;

        let releases = provider(&server)
            .fetch_releases(&RepoRef::new("acme", "app"))
            .await
            .unwrap();
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].tag, "v1.0.0");
        assert_eq!(releases[0].assets[0].download_count, 42);
    }
}
