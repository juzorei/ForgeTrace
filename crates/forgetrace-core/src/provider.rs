use crate::models::{Capabilities, ProviderKind, ReleaseData, RepoInfo, RepoRef, TrafficData};
use anyhow::Result;

#[async_trait::async_trait]
pub trait ForgeProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn capabilities(&self) -> Capabilities;
    async fn list_repos(&self) -> Result<Vec<RepoRef>>;
    async fn fetch_repo(&self, repo: &RepoRef) -> Result<RepoInfo>;

    /// Return complete counters for included repositories only. Providers that
    /// need extra requests for counters can apply the filters before making them.
    async fn fetch_repo_for_sync(
        &self,
        repo: &RepoRef,
        opts: &crate::sync::SyncOptions,
    ) -> Result<Option<RepoInfo>> {
        let info = self.fetch_repo(repo).await?;
        Ok(opts.should_include(&info).then_some(info))
    }

    async fn fetch_traffic(&self, repo: &RepoRef) -> Result<Option<TrafficData>>;
    async fn fetch_releases(&self, repo: &RepoRef) -> Result<Vec<ReleaseData>>;
}
