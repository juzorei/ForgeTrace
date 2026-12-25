use crate::config::Config;
use crate::models::{
    ProviderKind, ReleaseData, RepoDailyRow, RepoInfo, RepoRef, SyncRunSummary, SyncSummary,
    TrafficData, TrafficPath, TrafficReferrer,
};
use crate::provider::ForgeProvider;
use anyhow::{Context, Result};
use chrono::{SecondsFormat, Utc};
use globset::GlobSet;
use std::time::Duration;
use tracing::{info, warn};

pub trait SyncStore: Send + Sync {
    fn ensure_instance(&self, kind: ProviderKind, name: &str, base_url: &str) -> Result<i64>;
    fn upsert_repo(&self, instance_id: i64, info: &RepoInfo, seen_at: &str) -> Result<i64>;
    fn upsert_daily(&self, repo_id: i64, day: &str, metrics: &RepoDailyRow) -> Result<()>;
    fn upsert_traffic_day(
        &self,
        repo_id: i64,
        day: &str,
        views: Option<(i64, i64)>,
        clones: Option<(i64, i64)>,
        available: bool,
    ) -> Result<()>;
    fn replace_referrers(
        &self,
        repo_id: i64,
        captured_on: &str,
        rows: &[TrafficReferrer],
    ) -> Result<()>;
    fn replace_paths(&self, repo_id: i64, captured_on: &str, rows: &[TrafficPath]) -> Result<()>;
    fn upsert_release(&self, repo_id: i64, release: &ReleaseData, day: &str) -> Result<()>;
    fn start_sync_run(&self, instance_id: i64, started_at: &str) -> Result<i64>;
    fn finish_sync_run(&self, run_id: i64, summary: &SyncRunSummary) -> Result<()>;
}

#[derive(Debug, Clone)]
pub struct SyncOptions {
    pub day: Option<String>,
    pub include_forks: bool,
    pub include_archived: bool,
    pub include: GlobSet,
    pub exclude: GlobSet,
}

impl SyncOptions {
    pub fn from_config(config: &Config, day: Option<String>) -> Result<Self> {
        Ok(Self {
            day,
            include_forks: config.include_forks,
            include_archived: config.include_archived,
            include: config.include_set()?,
            exclude: config.exclude_set()?,
        })
    }

    /// Resolve the snapshot day at the time of capture unless explicitly pinned.
    pub fn day(&self) -> String {
        self.day_at(Utc::now())
    }

    fn day_at(&self, captured: chrono::DateTime<Utc>) -> String {
        self.day
            .clone()
            .unwrap_or_else(|| captured.date_naive().to_string())
    }

    pub fn should_include(&self, info: &RepoInfo) -> bool {
        if !self.include_forks && info.fork {
            return false;
        }
        if !self.include_archived && info.archived {
            return false;
        }
        if !self.include.is_empty() && !self.include.is_match(&info.full_name) {
            return false;
        }
        if self.exclude.is_match(&info.full_name) {
            return false;
        }
        true
    }
}

pub fn today_utc() -> String {
    Utc::now().format("%Y-%m-%d").to_string()
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub async fn sync_instance(
    provider: &dyn ForgeProvider,
    store: &dyn SyncStore,
    instance_id: i64,
    instance_name: &str,
    opts: &SyncOptions,
) -> SyncSummary {
    sync_instance_with_clock(provider, store, instance_id, instance_name, opts, Utc::now).await
}

async fn sync_instance_with_clock(
    provider: &dyn ForgeProvider,
    store: &dyn SyncStore,
    instance_id: i64,
    instance_name: &str,
    opts: &SyncOptions,
    mut clock: impl FnMut() -> chrono::DateTime<Utc>,
) -> SyncSummary {
    let mut summary = SyncSummary {
        instance_id,
        instance_name: instance_name.to_string(),
        repos_total: 0,
        repos_ok: 0,
        repos_failed: 0,
        errors: Vec::new(),
    };
    let started_at = now_iso();
    let run_id = match store.start_sync_run(instance_id, &started_at) {
        Ok(id) => id,
        Err(err) => {
            summary.repos_failed = 1;
            summary.errors.push(format!("start sync run: {err:#}"));
            return summary;
        }
    };

    let repos = match provider.list_repos().await {
        Ok(repos) => repos,
        Err(err) => {
            let msg = format!("list repos: {err:#}");
            warn!(instance = %instance_name, "{msg}");
            summary.repos_total = 1;
            summary.repos_failed = 1;
            summary.errors.push(msg);
            let run = SyncRunSummary {
                status: "failed".to_string(),
                repos_total: 0,
                repos_ok: 0,
                repos_failed: 0,
                error: summary.error_text(),
            };
            if let Err(err) = store.finish_sync_run(run_id, &run) {
                warn!(instance = %instance_name, "failed to finish sync run: {err:#}");
            }
            return summary;
        }
    };

    for repo in repos {
        summary.repos_total += 1;
        match sync_repo(provider, store, instance_id, &repo, opts, &mut clock).await {
            Ok(()) => summary.repos_ok += 1,
            Err(err) => {
                summary.repos_failed += 1;
                let msg = format!("{}: {err:#}", repo.full_name);
                warn!(instance = %instance_name, "{msg}");
                summary.errors.push(msg);
            }
        }
    }

    let run = SyncRunSummary {
        status: summary.status().to_string(),
        repos_total: summary.repos_total,
        repos_ok: summary.repos_ok,
        repos_failed: summary.repos_failed,
        error: summary.error_text(),
    };
    if let Err(err) = store.finish_sync_run(run_id, &run) {
        warn!(instance = %instance_name, "failed to finish sync run: {err:#}");
    }
    info!(
        instance = %instance_name,
        total = summary.repos_total,
        ok = summary.repos_ok,
        failed = summary.repos_failed,
        "sync finished"
    );
    summary
}

async fn sync_repo(
    provider: &dyn ForgeProvider,
    store: &dyn SyncStore,
    instance_id: i64,
    repo: &RepoRef,
    opts: &SyncOptions,
    clock: &mut impl FnMut() -> chrono::DateTime<Utc>,
) -> Result<()> {
    let Some(info) = provider
        .fetch_repo_for_sync(repo, opts)
        .await
        .with_context(|| format!("fetch repo {}", repo.full_name))?
    else {
        return Ok(());
    };
    let captured = clock();
    let seen_at = captured.to_rfc3339_opts(SecondsFormat::Secs, true);
    let snapshot_day = opts.day_at(captured);
    let day = snapshot_day.as_str();
    let repo_id = store
        .upsert_repo(instance_id, &info, &seen_at)
        .with_context(|| "upsert repo")?;

    let traffic = match provider.fetch_traffic(repo).await {
        Ok(traffic) => traffic,
        Err(err) => {
            warn!(repo = %info.full_name, "traffic fetch failed: {err:#}");
            None
        }
    };
    let traffic_available = traffic.is_some();
    let today_views = traffic
        .as_ref()
        .and_then(|t| t.views.iter().find(|p| p.day == day));
    let today_clones = traffic
        .as_ref()
        .and_then(|t| t.clones.iter().find(|p| p.day == day));

    let metrics = RepoDailyRow {
        day: day.to_string(),
        stars: Some(info.stars),
        forks: Some(info.forks),
        watchers: Some(info.watchers),
        open_issues: Some(info.open_issues),
        open_prs: info.open_prs,
        traffic_views: today_views.map(|p| p.count),
        traffic_unique_views: today_views.map(|p| p.uniques),
        traffic_clones: today_clones.map(|p| p.count),
        traffic_unique_clones: today_clones.map(|p| p.uniques),
        traffic_available,
    };
    store
        .upsert_daily(repo_id, day, &metrics)
        .with_context(|| "upsert daily metrics")?;

    if let Some(traffic) = traffic {
        persist_traffic(store, repo_id, day, &traffic)?;
    }

    let releases = provider.fetch_releases(repo).await.unwrap_or_else(|err| {
        warn!(repo = %info.full_name, "releases fetch failed: {err:#}");
        Vec::new()
    });
    for release in &releases {
        store
            .upsert_release(repo_id, release, day)
            .with_context(|| format!("upsert release {:?}", release.tag))?;
    }
    Ok(())
}

fn persist_traffic(
    store: &dyn SyncStore,
    repo_id: i64,
    captured_on: &str,
    traffic: &TrafficData,
) -> Result<()> {
    for point in &traffic.views {
        store.upsert_traffic_day(
            repo_id,
            &point.day,
            Some((point.count, point.uniques)),
            None,
            true,
        )?;
    }
    for point in &traffic.clones {
        store.upsert_traffic_day(
            repo_id,
            &point.day,
            None,
            Some((point.count, point.uniques)),
            true,
        )?;
    }
    if !traffic.referrers.is_empty() {
        store.replace_referrers(repo_id, captured_on, &traffic.referrers)?;
    }
    if !traffic.paths.is_empty() {
        store.replace_paths(repo_id, captured_on, &traffic.paths)?;
    }
    Ok(())
}

/// Helper for provider crates: parse an RFC3339 timestamp into a UTC day.
pub fn day_from_rfc3339(value: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc).format("%Y-%m-%d").to_string())
}

/// Helper for provider crates: normalize a GitHub/Gitea timestamp string.
pub fn normalize_timestamp(value: Option<&str>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn sleep_interval(duration: Duration) {
    let _ = duration;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::models::TrafficPoint;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeStore {
        inner: Mutex<FakeStoreInner>,
    }

    type TrafficDayRow = (i64, String, Option<(i64, i64)>, Option<(i64, i64)>, bool);

    #[derive(Default)]
    struct FakeStoreInner {
        next_repo_id: i64,
        repos: Vec<(i64, RepoInfo)>,
        daily: Vec<(i64, RepoDailyRow)>,
        traffic_days: Vec<TrafficDayRow>,
        referrers: Vec<(i64, String, Vec<TrafficReferrer>)>,
        paths: Vec<(i64, String, Vec<TrafficPath>)>,
        releases: Vec<(i64, ReleaseData, String)>,
        runs: Vec<SyncRunSummary>,
    }

    impl SyncStore for FakeStore {
        fn ensure_instance(&self, _: ProviderKind, _: &str, _: &str) -> Result<i64> {
            Ok(1)
        }
        fn upsert_repo(&self, _: i64, info: &RepoInfo, _: &str) -> Result<i64> {
            let mut inner = self.inner.lock().unwrap();
            inner.next_repo_id += 1;
            let id = inner.next_repo_id;
            inner.repos.push((id, info.clone()));
            Ok(id)
        }
        fn upsert_daily(&self, repo_id: i64, _: &str, metrics: &RepoDailyRow) -> Result<()> {
            self.inner
                .lock()
                .unwrap()
                .daily
                .push((repo_id, metrics.clone()));
            Ok(())
        }
        fn upsert_traffic_day(
            &self,
            repo_id: i64,
            day: &str,
            views: Option<(i64, i64)>,
            clones: Option<(i64, i64)>,
            available: bool,
        ) -> Result<()> {
            self.inner.lock().unwrap().traffic_days.push((
                repo_id,
                day.to_string(),
                views,
                clones,
                available,
            ));
            Ok(())
        }
        fn replace_referrers(
            &self,
            repo_id: i64,
            captured_on: &str,
            rows: &[TrafficReferrer],
        ) -> Result<()> {
            self.inner.lock().unwrap().referrers.push((
                repo_id,
                captured_on.to_string(),
                rows.to_vec(),
            ));
            Ok(())
        }
        fn replace_paths(
            &self,
            repo_id: i64,
            captured_on: &str,
            rows: &[TrafficPath],
        ) -> Result<()> {
            self.inner.lock().unwrap().paths.push((
                repo_id,
                captured_on.to_string(),
                rows.to_vec(),
            ));
            Ok(())
        }
        fn upsert_release(&self, repo_id: i64, release: &ReleaseData, day: &str) -> Result<()> {
            self.inner
                .lock()
                .unwrap()
                .releases
                .push((repo_id, release.clone(), day.to_string()));
            Ok(())
        }
        fn start_sync_run(&self, _: i64, _: &str) -> Result<i64> {
            Ok(42)
        }
        fn finish_sync_run(&self, _: i64, summary: &SyncRunSummary) -> Result<()> {
            self.inner.lock().unwrap().runs.push(summary.clone());
            Ok(())
        }
    }

    struct FakeProvider {
        repos: Vec<RepoRef>,
        info: Vec<RepoInfo>,
        traffic: Option<TrafficData>,
        fail: Option<&'static str>,
    }

    #[async_trait::async_trait]
    impl ForgeProvider for FakeProvider {
        fn kind(&self) -> ProviderKind {
            ProviderKind::GitHub
        }
        fn capabilities(&self) -> crate::models::Capabilities {
            crate::models::Capabilities {
                traffic: true,
                open_prs: true,
                release_assets: true,
                star_history: false,
            }
        }
        async fn list_repos(&self) -> Result<Vec<RepoRef>> {
            Ok(self.repos.clone())
        }
        async fn fetch_repo(&self, repo: &RepoRef) -> Result<RepoInfo> {
            if let Some(msg) = self.fail {
                anyhow::bail!("{msg}");
            }
            self.info
                .iter()
                .find(|info| info.full_name == repo.full_name)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("not found"))
        }
        async fn fetch_traffic(&self, _: &RepoRef) -> Result<Option<TrafficData>> {
            Ok(self.traffic.clone())
        }
        async fn fetch_releases(&self, _: &RepoRef) -> Result<Vec<ReleaseData>> {
            Ok(vec![])
        }
    }

    fn config() -> Config {
        Config::from_toml(
            r#"
            include_forks = false
            include_archived = false
            [[instances]]
            name = "gh"
            kind = "github"
            base_url = "https://api.github.com"
            token = "t"
            "#,
        )
        .unwrap()
    }

    fn repo_info(name: &str) -> RepoInfo {
        RepoInfo {
            external_id: "1".into(),
            owner: "acme".into(),
            name: name.into(),
            full_name: format!("acme/{name}"),
            stars: 10,
            forks: 2,
            watchers: 3,
            open_issues: 4,
            open_prs: Some(1),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn sync_records_repo_daily_traffic_and_releases() {
        let provider = FakeProvider {
            repos: vec![RepoRef::new("acme", "app")],
            info: vec![repo_info("app")],
            traffic: Some(TrafficData {
                views: vec![TrafficPoint {
                    day: "2026-12-21".into(),
                    count: 100,
                    uniques: 50,
                }],
                clones: vec![TrafficPoint {
                    day: "2026-12-21".into(),
                    count: 7,
                    uniques: 5,
                }],
                referrers: vec![TrafficReferrer {
                    referrer: "news.ycombinator.com".into(),
                    count: 10,
                    uniques: Some(8),
                }],
                paths: vec![TrafficPath {
                    path: "/acme/app".into(),
                    title: Some("App".into()),
                    count: 20,
                    uniques: Some(15),
                }],
            }),
            fail: None,
        };
        let store = FakeStore::default();
        let opts = SyncOptions::from_config(&config(), Some("2026-12-21".into())).unwrap();
        let summary = sync_instance(&provider, &store, 1, "gh", &opts).await;
        assert_eq!(summary.repos_total, 1);
        assert_eq!(summary.repos_ok, 1);
        assert_eq!(summary.repos_failed, 0);
        let inner = store.inner.lock().unwrap();
        assert_eq!(inner.daily.len(), 1);
        assert_eq!(inner.daily[0].1.stars, Some(10));
        assert_eq!(inner.daily[0].1.traffic_views, Some(100));
        assert_eq!(inner.daily[0].1.traffic_clones, Some(7));
        assert!(inner.daily[0].1.traffic_available);
        assert_eq!(inner.traffic_days.len(), 2);
        assert_eq!(inner.referrers.len(), 1);
        assert_eq!(inner.paths.len(), 1);
        assert_eq!(inner.runs.len(), 1);
        assert_eq!(inner.runs[0].status, "ok");
    }

    #[tokio::test]
    async fn sync_dates_each_repository_at_capture_unless_day_is_pinned() {
        let provider = FakeProvider {
            repos: vec![RepoRef::new("acme", "app"), RepoRef::new("acme", "other")],
            info: vec![repo_info("app"), repo_info("other")],
            traffic: Some(TrafficData {
                views: vec![TrafficPoint {
                    day: "2026-12-22".into(),
                    count: 8,
                    uniques: 4,
                }],
                paths: vec![TrafficPath {
                    path: "/app".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            fail: None,
        };
        for pinned in [None, Some("2026-12-19")] {
            let store = FakeStore::default();
            let opts = SyncOptions::from_config(&config(), pinned.map(str::to_owned)).unwrap();
            let mut times = ["2026-12-21T23:59:59Z", "2026-12-22T00:00:01Z"].into_iter();
            let summary = sync_instance_with_clock(&provider, &store, 1, "gh", &opts, || {
                times
                    .next()
                    .unwrap()
                    .parse::<chrono::DateTime<Utc>>()
                    .unwrap()
            })
            .await;
            assert_eq!(summary.repos_ok, 2);
            let inner = store.inner.lock().unwrap();
            assert_eq!(inner.daily[0].1.day, pinned.unwrap_or("2026-12-21"));
            assert_eq!(inner.daily[1].1.day, pinned.unwrap_or("2026-12-22"));
            assert_eq!(
                inner.daily[1].1.traffic_views,
                pinned.is_none().then_some(8)
            );
            assert_eq!(inner.paths[1].1, pinned.unwrap_or("2026-12-22"));
        }
    }

    #[tokio::test]
    async fn sync_skips_forks_and_records_partial_failure() {
        let mut fork = repo_info("forked");
        fork.fork = true;
        let provider = FakeProvider {
            repos: vec![RepoRef::new("acme", "forked")],
            info: vec![fork],
            traffic: None,
            fail: None,
        };
        let store = FakeStore::default();
        let opts = SyncOptions::from_config(&config(), Some("2026-12-21".into())).unwrap();
        let summary = sync_instance(&provider, &store, 1, "gh", &opts).await;
        assert_eq!(summary.repos_ok, 1);
        assert!(store.inner.lock().unwrap().repos.is_empty());

        let provider = FakeProvider {
            repos: vec![RepoRef::new("acme", "app"), RepoRef::new("acme", "other")],
            info: vec![repo_info("app")],
            traffic: None,
            fail: Some("boom"),
        };
        let store = FakeStore::default();
        let summary = sync_instance(&provider, &store, 1, "gh", &opts).await;
        assert_eq!(summary.repos_total, 2);
        assert_eq!(summary.repos_ok, 0);
        assert_eq!(summary.repos_failed, 2);
        assert_eq!(summary.status(), "failed");
        let inner = store.inner.lock().unwrap();
        assert_eq!(inner.runs[0].status, "failed");
    }
}
