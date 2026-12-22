use crate::models::{Capabilities, ProviderKind, ReleaseData, RepoInfo, RepoRef, TrafficData};
use anyhow::Result;

#[async_trait::async_trait]
pub trait ForgeProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn capabilities(&self) -> Capabilities;
    async fn list_repos(&self) -> Result<Vec<RepoRef>>;
    async fn fetch_repo(&self, repo: &RepoRef) -> Result<RepoInfo>;
    async fn fetch_traffic(&self, repo: &RepoRef) -> Result<Option<TrafficData>>;
    async fn fetch_releases(&self, repo: &RepoRef) -> Result<Vec<ReleaseData>>;
}
