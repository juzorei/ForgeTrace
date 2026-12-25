use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
    Json, Router,
};
use forgetrace_core::{
    sync_instance, ForgeProvider, ProviderKind, ReleaseDetail, RepoDailyRow, RepoDetail,
    RepoListFilter, RepoSort, RepoSummary, SortOrder, SyncOptions, TrafficPath, TrafficReferrer,
};
use forgetrace_store::SqliteStore;
use maud::{html, Html as MaudHtml, DOCTYPE};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tower_http::trace::TraceLayer;

const VALID_METRICS: &[&str] = &[
    "stars",
    "forks",
    "open_issues",
    "open_prs",
    "traffic_views",
    "traffic_unique_views",
    "traffic_clones",
    "traffic_unique_clones",
];

const CSS: &str = r#"
:root { color-scheme: light dark; --bg: #f7f8fa; --panel: #ffffff; --text: #111827; --muted: #6b7280; --border: #e5e7eb; --accent: #2563eb; }
@media (prefers-color-scheme: dark) { :root { --bg: #0b1020; --panel: #121a2e; --text: #e5edff; --muted: #93a4c3; --border: #22304d; --accent: #60a5fa; } }
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--text); font: 15px/1.5 ui-sans-serif, system-ui, -apple-system, Segoe UI, Roboto, sans-serif; }
header { padding: 18px 24px; border-bottom: 1px solid var(--border); background: var(--panel); display: flex; justify-content: space-between; align-items: center; gap: 16px; }
header a.brand { color: var(--text); font-weight: 700; font-size: 20px; text-decoration: none; letter-spacing: -0.02em; }
header nav a { color: var(--muted); text-decoration: none; margin-left: 14px; }
main { max-width: 1180px; margin: 0 auto; padding: 24px; }
h1 { font-size: 26px; margin: 0 0 6px; letter-spacing: -0.02em; }
h2 { font-size: 18px; margin: 26px 0 10px; }
.muted { color: var(--muted); font-size: 13px; }
.filters { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 10px; background: var(--panel); border: 1px solid var(--border); border-radius: 12px; padding: 14px; margin: 16px 0 4px; }
.filters .field { display: flex; flex-direction: column; gap: 4px; flex: 1 1 130px; min-width: 110px; }
.filters label { color: var(--muted); font-size: 12px; text-transform: uppercase; letter-spacing: .05em; }
.filters input, .filters select { background: var(--bg); color: var(--text); border: 1px solid var(--border); border-radius: 8px; padding: 7px 9px; font: inherit; width: 100%; }
.filters .actions { display: flex; align-items: center; gap: 8px; padding-bottom: 1px; }
.filters button { background: var(--accent); color: #ffffff; border: 0; border-radius: 8px; padding: 8px 14px; font: inherit; cursor: pointer; }
.filters a.reset { color: var(--muted); text-decoration: none; padding: 8px 4px; }
.cards { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 12px; margin: 18px 0; }
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 12px; padding: 14px 16px; }
.card .label { color: var(--muted); font-size: 12px; text-transform: uppercase; letter-spacing: .06em; }
.card .value { font-size: 24px; font-weight: 700; margin-top: 4px; }
.panel { background: var(--panel); border: 1px solid var(--border); border-radius: 12px; padding: 16px; margin: 12px 0; overflow-x: auto; }
table { border-collapse: collapse; width: 100%; }
th, td { text-align: left; padding: 10px 8px; border-bottom: 1px solid var(--border); vertical-align: top; }
th { color: var(--muted); font-size: 12px; text-transform: uppercase; letter-spacing: .05em; }
th a { color: inherit; text-decoration: none; }
th a:hover { color: var(--accent); }
table tr:last-child td { border-bottom: 0; }
a { color: var(--accent); }
.pos { color: #16a34a; } .neg { color: #dc2626; }
.chart { width: 100%; height: auto; display: block; }
.grid2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(300px, 1fr)); gap: 12px; }
code { background: rgba(127,127,127,.15); padding: 1px 5px; border-radius: 4px; }
@media (max-width: 700px) { main { padding: 14px; } header { padding: 14px; } table { font-size: 13px; } }
"#;

#[derive(Clone)]
pub struct ProviderHandle {
    pub instance_id: i64,
    pub name: String,
    pub provider: Arc<dyn ForgeProvider>,
}

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<SqliteStore>,
    pub providers: Arc<Vec<ProviderHandle>>,
    pub sync_options: Arc<SyncOptions>,
    pub api_token: Option<String>,
    pub sync_lock: Arc<tokio::sync::Mutex<()>>,
}

impl AppState {
    pub async fn sync_all(&self) -> Vec<forgetrace_core::SyncSummary> {
        let _guard = self.sync_lock.lock().await;
        let mut results = Vec::with_capacity(self.providers.len());
        for handle in self.providers.iter() {
            let summary = sync_instance(
                handle.provider.as_ref(),
                self.store.as_ref(),
                handle.instance_id,
                &handle.name,
                &self.sync_options,
            )
            .await;
            results.push(summary);
        }
        results
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(dashboard))
        .route("/repos/{id}", get(repo_page))
        .route("/api/repos", get(api_repos))
        .route("/api/repos/{id}", get(api_repo))
        .route("/api/repos/{id}/series", get(api_series))
        .route("/api/sync", get(api_sync).post(api_sync_post))
        .route("/health", get(health))
        .route("/badge/{id}/stars.svg", get(badge_stars))
        .route("/badge/{id}/views.svg", get(badge_views))
        .route("/badge/{id}/downloads.svg", get(badge_downloads))
        .route("/card/{id}/card.svg", get(card_svg))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

enum WebError {
    NotFound(String),
    BadRequest(String),
    Unauthorized,
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for WebError {
    fn from(value: anyhow::Error) -> Self {
        Self::Internal(value)
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound(message) => {
                (StatusCode::NOT_FOUND, Json(json!({ "error": message }))).into_response()
            }
            Self::BadRequest(message) => {
                (StatusCode::BAD_REQUEST, Json(json!({ "error": message }))).into_response()
            }
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "missing or invalid X-API-Token" })),
            )
                .into_response(),
            Self::Internal(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response(),
        }
    }
}

async fn dashboard(Query(query): Query<RepoListQuery>, State(state): State<AppState>) -> Response {
    let filter = match parse_repo_list_query(query) {
        Ok(filter) => filter,
        Err(message) => return html_error(StatusCode::BAD_REQUEST, &message),
    };
    match state.store.list_repos_filtered(&filter) {
        Ok(repos) => Html(render_dashboard(&repos, &filter).into_string()).into_response(),
        Err(err) => html_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

async fn repo_page(Path(id): Path<i64>, State(state): State<AppState>) -> Response {
    let detail = match state.store.get_repo(id) {
        Ok(Some(detail)) => detail,
        Ok(None) => return html_error(StatusCode::NOT_FOUND, "Repository not found"),
        Err(err) => return html_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    let daily = match state.store.get_daily(id, 90) {
        Ok(rows) => rows,
        Err(err) => return html_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    let referrers = match state.store.get_referrers(id) {
        Ok(rows) => rows,
        Err(err) => return html_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    let paths = match state.store.get_paths(id) {
        Ok(rows) => rows,
        Err(err) => return html_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    let releases = match state.store.get_releases(id) {
        Ok(rows) => rows,
        Err(err) => return html_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    Html(render_repo_page(&detail, &daily, &referrers, &paths, &releases).into_string())
        .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct RepoListQuery {
    q: Option<String>,
    provider: Option<String>,
    language: Option<String>,
    min_stars: Option<String>,
    min_forks: Option<String>,
    archived: Option<String>,
    sort: Option<String>,
    order: Option<String>,
    limit: Option<String>,
}

fn parse_repo_list_query(query: RepoListQuery) -> Result<RepoListFilter, String> {
    let provider = match clean_query_value(query.provider) {
        Some(value) => Some(value.parse::<ProviderKind>().map_err(|_| {
            format!("invalid provider {value:?}; expected github, gitea or forgejo")
        })?),
        None => None,
    };
    let sort = match clean_query_value(query.sort) {
        Some(value) => value.parse::<RepoSort>()?,
        None => RepoSort::Stars,
    };
    let order = match clean_query_value(query.order) {
        Some(value) => value.parse::<SortOrder>()?,
        None => SortOrder::Desc,
    };
    let archived = match clean_query_value(query.archived) {
        Some(value) => match value.to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => {
                return Err(format!(
                    "invalid archived {value:?}; expected true or false"
                ))
            }
        },
        None => None,
    };
    let min_stars = parse_optional_i64("min_stars", query.min_stars)?;
    let min_forks = parse_optional_i64("min_forks", query.min_forks)?;
    let limit = parse_optional_i64("limit", query.limit)?;
    if let Some(limit) = limit {
        if !(1..=500).contains(&limit) {
            return Err(format!(
                "invalid limit {limit}; expected an integer between 1 and 500"
            ));
        }
    }
    Ok(RepoListFilter {
        q: clean_query_value(query.q),
        provider,
        language: clean_query_value(query.language),
        min_stars,
        min_forks,
        archived,
        sort,
        order,
        limit,
    })
}

fn clean_query_value(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn parse_optional_i64(name: &str, value: Option<String>) -> Result<Option<i64>, String> {
    match clean_query_value(value) {
        Some(raw) => raw
            .parse::<i64>()
            .map(Some)
            .map_err(|_| format!("invalid {name} {raw:?}; expected an integer")),
        None => Ok(None),
    }
}

async fn api_repos(
    Query(query): Query<RepoListQuery>,
    State(state): State<AppState>,
) -> Result<Json<Vec<RepoSummary>>, WebError> {
    let filter = parse_repo_list_query(query).map_err(WebError::BadRequest)?;
    Ok(Json(state.store.list_repos_filtered(&filter)?))
}

async fn api_repo(
    Path(id): Path<i64>,
    State(state): State<AppState>,
) -> Result<Json<Value>, WebError> {
    let repo = state
        .store
        .get_repo(id)?
        .ok_or_else(|| WebError::NotFound("repository not found".into()))?;
    let daily = state.store.get_daily(id, 0)?;
    let referrers = state.store.get_referrers(id)?;
    let paths = state.store.get_paths(id)?;
    let releases = state.store.get_releases(id)?;
    Ok(Json(json!({
        "repo": repo,
        "daily": daily,
        "referrers": referrers,
        "paths": paths,
        "releases": releases,
    })))
}

#[derive(Debug, Deserialize)]
struct SeriesQuery {
    metric: Option<String>,
    days: Option<i64>,
}

async fn api_series(
    Path(id): Path<i64>,
    Query(query): Query<SeriesQuery>,
    State(state): State<AppState>,
) -> Result<Json<Value>, WebError> {
    if state.store.get_repo(id)?.is_none() {
        return Err(WebError::NotFound("repository not found".into()));
    }
    let metric = query.metric.unwrap_or_else(|| "stars".to_string());
    if !VALID_METRICS.contains(&metric.as_str()) {
        return Err(WebError::BadRequest(format!(
            "unknown metric {metric:?}; expected one of {}",
            VALID_METRICS.join(", ")
        )));
    }
    let days = query.days.unwrap_or(90).clamp(1, 3650);
    let daily = state.store.get_daily(id, days)?;
    let points: Vec<Value> = daily
        .iter()
        .map(|row| {
            json!({
                "day": row.day,
                "value": metric_value(row, &metric),
            })
        })
        .collect();
    Ok(Json(json!({
        "repo_id": id,
        "metric": metric,
        "days": days,
        "points": points,
    })))
}

async fn api_sync(State(state): State<AppState>) -> Result<Json<Value>, WebError> {
    let runs = state.store.list_sync_runs(50)?;
    Ok(Json(json!({ "runs": runs })))
}

async fn api_sync_post(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, WebError> {
    if let Some(expected) = &state.api_token {
        let provided = headers
            .get("x-api-token")
            .and_then(|value| value.to_str().ok());
        let matches = provided
            .map(|value| constant_time_eq(value, expected))
            .unwrap_or(false);
        if !matches {
            return Err(WebError::Unauthorized);
        }
    }
    let results = state.sync_all().await;
    Ok(Json(json!({ "results": results })))
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in a.iter().zip(b) {
        diff |= left ^ right;
    }
    diff == 0
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

#[derive(Debug, Deserialize)]
struct DaysQuery {
    days: Option<i64>,
}

async fn badge_stars(Path(id): Path<i64>, State(state): State<AppState>) -> Response {
    match state.store.get_repo(id) {
        Ok(Some(detail)) => {
            let value = detail
                .latest
                .as_ref()
                .and_then(|row| row.stars)
                .map(format_count)
                .unwrap_or_else(|| "n/a".into());
            svg_response(badge_svg("stars", &value, "#2563eb"))
        }
        Ok(None) => svg_not_found(),
        Err(_) => svg_not_found(),
    }
}

async fn badge_views(
    Path(id): Path<i64>,
    Query(query): Query<DaysQuery>,
    State(state): State<AppState>,
) -> Response {
    let detail = match state.store.get_repo(id) {
        Ok(Some(detail)) => detail,
        _ => return svg_not_found(),
    };
    let value = if !detail.traffic_available {
        "N/A".to_string()
    } else {
        let days = query.days.unwrap_or(30).clamp(1, 3650);
        match state.store.get_daily(id, days) {
            Ok(rows) => {
                let total: i64 = rows.iter().filter_map(|row| row.traffic_views).sum();
                if rows.iter().any(|row| row.traffic_views.is_some()) {
                    format_count(total)
                } else {
                    "N/A".to_string()
                }
            }
            Err(_) => "N/A".to_string(),
        }
    };
    svg_response(badge_svg("views", &value, "#059669"))
}

async fn badge_downloads(Path(id): Path<i64>, State(state): State<AppState>) -> Response {
    match state.store.get_repo(id) {
        Ok(Some(_)) => match state.store.get_releases(id) {
            Ok(releases) => {
                let total: i64 = releases
                    .iter()
                    .flat_map(|release| release.assets.iter())
                    .map(|asset| asset.download_count)
                    .sum();
                svg_response(badge_svg("downloads", &format_count(total), "#7c3aed"))
            }
            Err(_) => svg_not_found(),
        },
        _ => svg_not_found(),
    }
}

async fn card_svg(Path(id): Path<i64>, State(state): State<AppState>) -> Response {
    match state.store.get_repo(id) {
        Ok(Some(detail)) => svg_response(render_card_svg(&detail)),
        _ => svg_not_found(),
    }
}

fn render_dashboard(repos: &[RepoSummary], filter: &RepoListFilter) -> MaudHtml {
    let total_stars: i64 = repos.iter().filter_map(|repo| repo.stars).sum();
    let traffic_count = repos.iter().filter(|repo| repo.traffic_available).count();
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { "ForgeTrace" }
                style { (MaudHtml::from_already_escaped(CSS.to_string())) }
            }
            body {
                header {
                    a class="brand" href="/" { "ForgeTrace" }
                    nav {
                        a href="/api/repos" { "JSON API" }
                        a href="/api/sync" { "Sync runs" }
                    }
                }
                main {
                    h1 {
                        @if let Some(q) = &filter.q {
                            "Repositories matching \"" (q) "\""
                        } @else {
                            "Repositories"
                        }
                    }
                    div class="muted" { "Multi-forge analytics for GitHub, Gitea and Forgejo." }
                    form class="filters" method="get" action="/" {
                        div class="field" {
                            label for="filter-q" { "Search" }
                            input id="filter-q" type="search" name="q" placeholder="Name or description" value=(filter.q.as_deref().unwrap_or(""));
                        }
                        div class="field" {
                            label for="filter-provider" { "Provider" }
                            select id="filter-provider" name="provider" {
                                option value="" selected[filter.provider.is_none()] { "All providers" }
                                option value="github" selected[filter.provider == Some(ProviderKind::GitHub)] { "GitHub" }
                                option value="gitea" selected[filter.provider == Some(ProviderKind::Gitea)] { "Gitea" }
                                option value="forgejo" selected[filter.provider == Some(ProviderKind::Forgejo)] { "Forgejo" }
                            }
                        }
                        div class="field" {
                            label for="filter-language" { "Language" }
                            input id="filter-language" type="text" name="language" placeholder="Exact match" value=(filter.language.as_deref().unwrap_or(""));
                        }
                        div class="field" {
                            label for="filter-min-stars" { "Min stars" }
                            input id="filter-min-stars" type="number" name="min_stars" min="0" step="1" value=(filter.min_stars.map(|value| value.to_string()).unwrap_or_default());
                        }
                        div class="field" {
                            label for="filter-min-forks" { "Min forks" }
                            input id="filter-min-forks" type="number" name="min_forks" min="0" step="1" value=(filter.min_forks.map(|value| value.to_string()).unwrap_or_default());
                        }
                        div class="field" {
                            label for="filter-archived" { "Status" }
                            select id="filter-archived" name="archived" {
                                option value="" selected[filter.archived.is_none()] { "Any" }
                                option value="true" selected[filter.archived == Some(true)] { "Archived" }
                                option value="false" selected[filter.archived == Some(false)] { "Active" }
                            }
                        }
                        div class="field" {
                            label for="filter-sort" { "Sort by" }
                            select id="filter-sort" name="sort" {
                                option value="stars" selected[filter.sort == RepoSort::Stars] { "Stars" }
                                option value="forks" selected[filter.sort == RepoSort::Forks] { "Forks" }
                                option value="name" selected[filter.sort == RepoSort::Name] { "Name" }
                                option value="updated" selected[filter.sort == RepoSort::Updated] { "Updated" }
                                option value="delta" selected[filter.sort == RepoSort::Delta] { "30d stars delta" }
                            }
                        }
                        div class="field" {
                            label for="filter-order" { "Order" }
                            select id="filter-order" name="order" {
                                option value="desc" selected[filter.order == SortOrder::Desc] { "Descending" }
                                option value="asc" selected[filter.order == SortOrder::Asc] { "Ascending" }
                            }
                        }
                        div class="field" {
                            label for="filter-limit" { "Limit" }
                            input id="filter-limit" type="number" name="limit" min="1" max="500" step="1" placeholder="All" value=(filter.limit.map(|value| value.to_string()).unwrap_or_default());
                        }
                        div class="actions" {
                            button type="submit" { "Apply" }
                            a class="reset" href="/" { "Reset" }
                        }
                    }
                    div class="cards" {
                        div class="card" { div class="label" { "Repositories" } div class="value" { (repos.len()) } }
                        div class="card" { div class="label" { "Total stars" } div class="value" { (total_stars) } }
                        div class="card" { div class="label" { "Traffic enabled" } div class="value" { (traffic_count) } }
                    }
                    @if repos.is_empty() {
                        div class="panel" {
                            @if filter.is_filtered() || filter.limit.is_some() {
                                p { "No repositories match your search or filters." }
                                p class="muted" { "Try broader criteria or " a href="/" { "clear all filters" } "." }
                            } @else {
                                p { "No repositories yet. Run " code { "forgetrace sync" } " or wait for the scheduled sync." }
                            }
                        }
                    } @else {
                        div class="panel" {
                            table {
                                thead {
                                    tr {
                                        th { a href=(sort_link(filter, RepoSort::Name)) { "Repository" (sort_indicator(filter, RepoSort::Name)) } }
                                        th { a href=(sort_link(filter, RepoSort::Stars)) { "Stars" (sort_indicator(filter, RepoSort::Stars)) } }
                                        th { a href=(sort_link(filter, RepoSort::Delta)) { "30d" (sort_indicator(filter, RepoSort::Delta)) } }
                                        th { a href=(sort_link(filter, RepoSort::Forks)) { "Forks" (sort_indicator(filter, RepoSort::Forks)) } }
                                        th { "Issues" }
                                        th { "PRs" }
                                        th { "Traffic" }
                                        th { "Last sync" }
                                    }
                                }
                                tbody {
                                    @for repo in repos {
                                        tr {
                                            td {
                                                a href=(format!("/repos/{}", repo.id)) { (repo.full_name) }
                                                div class="muted" { (repo.provider.label()) " · " (repo.instance_name) " · #" (repo.id) }
                                                @if let Some(desc) = &repo.description {
                                                    div class="muted" { (desc) }
                                                }
                                                @if repo.archived {
                                                    div class="muted" { "archived" }
                                                }
                                            }
                                            td { (fmt_opt(repo.stars)) }
                                            td {
                                                @match repo.stars_30d_delta {
                                                    Some(delta) => {
                                                        span class=(if delta > 0 { "pos" } else if delta < 0 { "neg" } else { "" }) {
                                                            (fmt_delta(delta))
                                                        }
                                                    }
                                                    None => { "—" }
                                                }
                                            }
                                            td { (fmt_opt(repo.forks)) }
                                            td { (fmt_opt(repo.open_issues)) }
                                            td { (fmt_opt(repo.open_prs)) }
                                            td { @if repo.traffic_available { "Yes" } @else { span class="muted" { "N/A" } } }
                                            td class="muted" { (repo.last_sync.clone().unwrap_or_else(|| "—".into())) }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn sort_link(filter: &RepoListFilter, sort: RepoSort) -> String {
    let order = if filter.sort == sort {
        match filter.order {
            SortOrder::Asc => SortOrder::Desc,
            SortOrder::Desc => SortOrder::Asc,
        }
    } else if sort == RepoSort::Name {
        SortOrder::Asc
    } else {
        SortOrder::Desc
    };

    let mut params: Vec<(&str, String)> = Vec::new();
    if let Some(q) = &filter.q {
        params.push(("q", q.clone()));
    }
    if let Some(provider) = filter.provider {
        params.push(("provider", provider.as_str().to_string()));
    }
    if let Some(language) = &filter.language {
        params.push(("language", language.clone()));
    }
    if let Some(min_stars) = filter.min_stars {
        params.push(("min_stars", min_stars.to_string()));
    }
    if let Some(min_forks) = filter.min_forks {
        params.push(("min_forks", min_forks.to_string()));
    }
    if let Some(archived) = filter.archived {
        params.push(("archived", archived.to_string()));
    }
    params.push(("sort", sort.as_str().to_string()));
    params.push(("order", order.as_str().to_string()));
    if let Some(limit) = filter.limit {
        params.push(("limit", limit.to_string()));
    }

    let query = params
        .into_iter()
        .map(|(key, value)| format!("{key}={}", percent_encode(&value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("/?{query}")
}

fn sort_indicator(filter: &RepoListFilter, sort: RepoSort) -> &'static str {
    if filter.sort != sort {
        return "";
    }
    match filter.order {
        SortOrder::Asc => " ↑",
        SortOrder::Desc => " ↓",
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn render_repo_page(
    detail: &RepoDetail,
    daily: &[RepoDailyRow],
    referrers: &[TrafficReferrer],
    paths: &[TrafficPath],
    releases: &[ReleaseDetail],
) -> MaudHtml {
    let stars_points: Vec<(String, Option<i64>)> = daily
        .iter()
        .map(|row| (row.day.clone(), row.stars))
        .collect();
    let forks_points: Vec<(String, Option<i64>)> = daily
        .iter()
        .map(|row| (row.day.clone(), row.forks))
        .collect();
    let issues_points: Vec<(String, Option<i64>)> = daily
        .iter()
        .map(|row| (row.day.clone(), row.open_issues))
        .collect();
    let prs_points: Vec<(String, Option<i64>)> = daily
        .iter()
        .map(|row| (row.day.clone(), row.open_prs))
        .collect();
    let views_points: Vec<(String, Option<i64>)> = daily
        .iter()
        .map(|row| (row.day.clone(), row.traffic_views))
        .collect();
    let clones_points: Vec<(String, Option<i64>)> = daily
        .iter()
        .map(|row| (row.day.clone(), row.traffic_clones))
        .collect();

    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (detail.full_name) " · ForgeTrace" }
                style { (MaudHtml::from_already_escaped(CSS.to_string())) }
            }
            body {
                header {
                    a class="brand" href="/" { "ForgeTrace" }
                    nav { a href="/" { "← Repositories" } }
                }
                main {
                    h1 { (detail.full_name) }
                    div class="muted" {
                        (detail.provider.label()) " · " (detail.instance_name) " · #" (detail.id)
                        @if detail.private { " · private" }
                        @if detail.fork { " · fork" }
                        @if detail.archived { " · archived" }
                    }
                    @if let Some(desc) = &detail.description {
                        p { (desc) }
                    }
                    @if let Some(url) = &detail.html_url {
                        p { a href=(url) target="_blank" rel="noopener" { (url) } }
                    }
                    div class="cards" {
                        div class="card" { div class="label" { "Stars" } div class="value" { (fmt_opt(detail.latest.as_ref().and_then(|r| r.stars))) } }
                        div class="card" { div class="label" { "Forks" } div class="value" { (fmt_opt(detail.latest.as_ref().and_then(|r| r.forks))) } }
                        div class="card" { div class="label" { "Open issues" } div class="value" { (fmt_opt(detail.latest.as_ref().and_then(|r| r.open_issues))) } }
                        div class="card" { div class="label" { "Open PRs" } div class="value" { (fmt_opt(detail.latest.as_ref().and_then(|r| r.open_prs))) } }
                        div class="card" { div class="label" { "30d stars" } div class="value" { (detail.stars_30d_delta.map(fmt_delta).unwrap_or_else(|| "—".into())) } }
                    }

                    h2 { "Stars (90 days)" }
                    div class="panel" { (MaudHtml::from_already_escaped(sparkline_svg(&stars_points, 1000, 160, "#2563eb"))) }
                    div class="grid2" {
                        div {
                            h2 { "Forks" }
                            div class="panel" { (MaudHtml::from_already_escaped(sparkline_svg(&forks_points, 500, 120, "#7c3aed"))) }
                        }
                        div {
                            h2 { "Open issues" }
                            div class="panel" { (MaudHtml::from_already_escaped(sparkline_svg(&issues_points, 500, 120, "#d97706"))) }
                        }
                        div {
                            h2 { "Open PRs" }
                            div class="panel" { (MaudHtml::from_already_escaped(sparkline_svg(&prs_points, 500, 120, "#2563eb"))) }
                        }
                    }
                    @if detail.traffic_available {
                        h2 { "GitHub traffic" }
                        div class="grid2" {
                            div { div class="panel" { (MaudHtml::from_already_escaped(sparkline_svg(&views_points, 500, 120, "#059669"))) } }
                            div { div class="panel" { (MaudHtml::from_already_escaped(sparkline_svg(&clones_points, 500, 120, "#0891b2"))) } }
                        }
                        @if !referrers.is_empty() {
                            div class="panel" {
                                table {
                                    thead { tr { th { "Referrer" } th { "Count" } } }
                                    tbody {
                                        @for item in referrers {
                                            tr { td { (item.referrer) } td { (item.count) } }
                                        }
                                    }
                                }
                            }
                        }
                        @if !paths.is_empty() {
                            div class="panel" {
                                table {
                                    thead { tr { th { "Path" } th { "Title" } th { "Count" } } }
                                    tbody {
                                        @for item in paths {
                                            tr { td { (item.path) } td { (item.title.clone().unwrap_or_default()) } td { (item.count) } }
                                        }
                                    }
                                }
                            }
                        }
                    } @else {
                        p class="muted" { "Traffic metrics are not available for this provider." }
                    }

                    h2 { "Releases" }
                    @if releases.is_empty() {
                        p class="muted" { "No releases recorded." }
                    } @else {
                        div class="panel" {
                            table {
                                thead { tr { th { "Tag" } th { "Name" } th { "Published" } th { "Downloads" } } }
                                tbody {
                                    @for release in releases {
                                        tr {
                                            td { (release.tag) }
                                            td { (release.name.clone().unwrap_or_default()) }
                                            td class="muted" { (release.published_at.clone().unwrap_or_default()) }
                                            td {
                                                @for asset in &release.assets {
                                                    div {
                                                        (asset.name) " — " (asset.download_count)
                                                        @if let Some(url) = &asset.browser_download_url {
                                                            " " a href=(url) target="_blank" rel="noopener" { "download" }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div class="panel" {
                        div class="muted" { "API: " code { (format!("/api/repos/{}/series?metric=stars&days=90", detail.id)) } }
                        div class="muted" { "Badges: " code { (format!("/badge/{}/stars.svg", detail.id)) } " · " code { (format!("/badge/{}/views.svg?days=30", detail.id)) } " · " code { (format!("/badge/{}/downloads.svg", detail.id)) } }
                    }
                }
            }
        }
    }
}

fn html_error(status: StatusCode, message: &str) -> Response {
    let body = html! {
        (DOCTYPE)
        html lang="en" {
            head { meta charset="utf-8"; title { "ForgeTrace error" }; style { (MaudHtml::from_already_escaped(CSS.to_string())) } }
            body { main { h1 { "Error" } div class="panel" { (message) } a href="/" { "← Back" } } }
        }
    }
    .into_string();
    (status, Html(body)).into_response()
}

fn svg_response(svg: String) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")
        .body(axum::body::Body::from(svg))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn svg_not_found() -> Response {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")
        .body(axum::body::Body::from(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"120\" height=\"20\"><text x=\"6\" y=\"14\" font-family=\"sans-serif\" font-size=\"11\">not found</text></svg>",
        ))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn metric_value(row: &RepoDailyRow, metric: &str) -> Option<i64> {
    match metric {
        "stars" => row.stars,
        "forks" => row.forks,
        "open_issues" => row.open_issues,
        "open_prs" => row.open_prs,
        "traffic_views" => row.traffic_views,
        "traffic_unique_views" => row.traffic_unique_views,
        "traffic_clones" => row.traffic_clones,
        "traffic_unique_clones" => row.traffic_unique_clones,
        _ => None,
    }
}

fn fmt_opt(value: Option<i64>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn fmt_delta(delta: i64) -> String {
    if delta > 0 {
        format!("+{delta}")
    } else {
        delta.to_string()
    }
}

fn format_count(value: i64) -> String {
    let abs = value.abs();
    if abs >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    } else if abs >= 1_000 {
        format!("{:.1}k", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn badge_svg(label: &str, value: &str, color: &str) -> String {
    let label = xml_escape(label);
    let value = xml_escape(value);
    let label_width = (label.chars().count() as u32 * 7 + 14).max(44);
    let value_width = (value.chars().count() as u32 * 7 + 14).max(36);
    let width = label_width + value_width;
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="20" role="img" aria-label="{label}: {value}">
<rect width="{width}" height="20" rx="4" fill="#1f2937"/>
<rect x="{label_width}" width="{value_width}" height="20" rx="4" fill="{color}"/>
<rect x="{label_width}" width="6" height="20" fill="{color}"/>
<text x="{lx}" y="14" text-anchor="middle" fill="#ffffff" font-family="Verdana,sans-serif" font-size="11">{label}</text>
<text x="{vx}" y="14" text-anchor="middle" fill="#ffffff" font-family="Verdana,sans-serif" font-size="11">{value}</text>
</svg>"##,
        lx = label_width / 2,
        vx = label_width + value_width / 2,
    )
}

fn sparkline_svg(points: &[(String, Option<i64>)], width: u32, height: u32, color: &str) -> String {
    let values: Vec<(usize, i64)> = points
        .iter()
        .enumerate()
        .filter_map(|(index, (_, value))| value.map(|value| (index, value)))
        .collect();
    if values.is_empty() {
        return format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" class="chart"><text x="12" y="24" fill="#6b7280" font-family="sans-serif" font-size="12">no data</text></svg>"##
        );
    }
    let min = values.iter().map(|(_, value)| *value).min().unwrap_or(0);
    let max = values.iter().map(|(_, value)| *value).max().unwrap_or(0);
    let span = (max - min).max(1) as f64;
    let pad = 8.0;
    let inner_w = width as f64 - pad * 2.0;
    let inner_h = height as f64 - pad * 2.0;
    let last_index = points.len().saturating_sub(1).max(1) as f64;
    let coords: Vec<String> = values
        .iter()
        .map(|(index, value)| {
            let x = pad + (*index as f64 / last_index) * inner_w;
            let y = pad + inner_h - (((*value - min) as f64) / span) * inner_h;
            format!("{x:.1},{y:.1}")
        })
        .collect();
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" class="chart" role="img">
<line x1="{pad}" y1="{y_bottom}" x2="{x_right}" y2="{y_bottom}" stroke="#9ca3af" stroke-opacity="0.3" stroke-width="1"/>
<polyline fill="none" stroke="{color}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" points="{points}"/>
</svg>"##,
        y_bottom = height as f64 - pad,
        x_right = width as f64 - pad,
        points = coords.join(" "),
    )
}

fn render_card_svg(detail: &RepoDetail) -> String {
    let name = xml_escape(&detail.full_name);
    let stars = detail
        .latest
        .as_ref()
        .and_then(|row| row.stars)
        .unwrap_or(0);
    let forks = detail
        .latest
        .as_ref()
        .and_then(|row| row.forks)
        .unwrap_or(0);
    let issues = detail
        .latest
        .as_ref()
        .and_then(|row| row.open_issues)
        .unwrap_or(0);
    let prs = detail
        .latest
        .as_ref()
        .and_then(|row| row.open_prs)
        .unwrap_or(0);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="460" height="112" viewBox="0 0 460 112" role="img" aria-label="{name}">
<rect width="460" height="112" rx="10" fill="#111827"/>
<text x="18" y="30" fill="#ffffff" font-family="Verdana,sans-serif" font-size="15" font-weight="bold">{name}</text>
<text x="18" y="84" fill="#93c5fd" font-family="Verdana,sans-serif" font-size="13">stars {stars}</text>
<text x="116" y="84" fill="#c4b5fd" font-family="Verdana,sans-serif" font-size="13">forks {forks}</text>
<text x="214" y="84" fill="#fcd34d" font-family="Verdana,sans-serif" font-size="13">issues {issues}</text>
<text x="330" y="84" fill="#86efac" font-family="Verdana,sans-serif" font-size="13">PRs {prs}</text>
</svg>"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use forgetrace_core::{Config, ProviderKind, RepoInfo, SyncStore};
    use tower::ServiceExt;

    fn test_state() -> (Router, i64) {
        let today = forgetrace_core::today_utc();
        let store = SqliteStore::open_in_memory().unwrap();
        let instance = store
            .ensure_instance(ProviderKind::GitHub, "github", "https://api.github.com")
            .unwrap();
        let info = RepoInfo {
            external_id: "1".into(),
            owner: "acme".into(),
            name: "app".into(),
            full_name: "acme/app".into(),
            html_url: Some("https://github.com/acme/app".into()),
            description: Some("Test repo".into()),
            language: Some("Rust".into()),
            license: Some("MIT".into()),
            topics: vec!["cli".into()],
            stars: 100,
            forks: 7,
            watchers: 5,
            open_issues: 3,
            open_prs: Some(2),
            ..Default::default()
        };
        let repo_id = store
            .upsert_repo(instance, &info, &format!("{today}T00:00:00Z"))
            .unwrap();
        store
            .upsert_daily(
                repo_id,
                &today,
                &RepoDailyRow {
                    day: today.clone(),
                    stars: Some(100),
                    forks: Some(7),
                    watchers: Some(5),
                    open_issues: Some(3),
                    open_prs: Some(2),
                    traffic_views: Some(120),
                    traffic_unique_views: Some(80),
                    traffic_clones: Some(9),
                    traffic_unique_clones: Some(6),
                    traffic_available: true,
                },
            )
            .unwrap();

        (router_for_store(store), repo_id)
    }

    fn router_for_store(store: SqliteStore) -> Router {
        router(state_for_store(store))
    }

    fn state_for_store(store: SqliteStore) -> AppState {
        let today = forgetrace_core::today_utc();
        let config = Config::from_toml(
            r#"
            [[instances]]
            name = "github"
            kind = "github"
            base_url = "https://api.github.com"
            token = "t"
            "#,
        )
        .unwrap();
        let options = SyncOptions::from_config(&config, Some(today)).unwrap();
        AppState {
            store: Arc::new(store),
            providers: Arc::new(Vec::new()),
            sync_options: Arc::new(options),
            api_token: Some("secret".into()),
            sync_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    #[tokio::test]
    async fn scheduled_and_manual_passes_wait_for_the_same_lock() {
        let state = state_for_store(SqliteStore::open_in_memory().unwrap());
        let guard = state.sync_lock.lock().await;
        let scheduled = state.sync_all();
        let manual = post(router(state.clone()), "/api/sync", Some("secret"));
        tokio::pin!(scheduled, manual);
        tokio::select! {
            biased;
            _ = &mut scheduled => panic!("scheduled pass bypassed the lock"),
            _ = &mut manual => panic!("manual pass bypassed the lock"),
            _ = std::future::ready(()) => {},
        }
        drop(guard);
        let (results, response) = tokio::join!(scheduled, manual);
        assert!(results.is_empty());
        assert_eq!(response.status(), StatusCode::OK);
    }

    fn filter_state() -> Router {
        let today = forgetrace_core::today_utc();
        let store = SqliteStore::open_in_memory().unwrap();
        let github = store
            .ensure_instance(ProviderKind::GitHub, "github", "https://api.github.com")
            .unwrap();
        let gitea = store
            .ensure_instance(ProviderKind::Gitea, "gitea", "https://gitea.example/api/v1")
            .unwrap();
        let entries = [
            (
                github,
                "acme/app",
                "Fast search service",
                "Rust",
                100,
                7,
                false,
                "2026-12-20T00:00:00Z",
            ),
            (
                github,
                "acme/legacy",
                "Old database tool",
                "Go",
                5,
                1,
                true,
                "2026-12-01T00:00:00Z",
            ),
            (
                gitea,
                "other/tool",
                "Deployment tool",
                "Rust",
                40,
                4,
                false,
                "2026-12-10T00:00:00Z",
            ),
        ];
        for (instance, full_name, description, language, stars, forks, archived, updated_at) in
            entries
        {
            let (owner, name) = full_name.split_once('/').unwrap();
            let info = RepoInfo {
                external_id: full_name.into(),
                owner: owner.into(),
                name: name.into(),
                full_name: full_name.into(),
                description: Some(description.into()),
                language: Some(language.into()),
                stars,
                forks,
                archived,
                updated_at: Some(updated_at.into()),
                ..Default::default()
            };
            let repo_id = store
                .upsert_repo(instance, &info, &format!("{today}T00:00:00Z"))
                .unwrap();
            store
                .upsert_daily(
                    repo_id,
                    &today,
                    &RepoDailyRow {
                        day: today.clone(),
                        stars: Some(stars),
                        forks: Some(forks),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        router_for_store(store)
    }

    async fn get_json(app: Router, uri: &str) -> (StatusCode, Value) {
        let response = get(app, uri).await;
        let status = response.status();
        let body = body_text(response).await;
        let value = serde_json::from_str(&body).unwrap();
        (status, value)
    }

    fn names(value: &Value) -> Vec<&str> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["full_name"].as_str().unwrap())
            .collect()
    }

    async fn get(app: Router, uri: &str) -> Response {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        app.oneshot(request).await.unwrap()
    }

    async fn post(app: Router, uri: &str, token: Option<&str>) -> Response {
        let mut builder = Request::builder().method("POST").uri(uri);
        if let Some(token) = token {
            builder = builder.header("X-API-Token", token);
        }
        app.oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn body_text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), 10_000_000)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn reused_repository_names_show_the_local_ids_on_both_pages() {
        let store = SqliteStore::open_in_memory().unwrap();
        let instance = store
            .ensure_instance(ProviderKind::GitHub, "gh", "https://example.test")
            .unwrap();
        let mut ids = Vec::new();
        for external_id in ["first", "second"] {
            let info = RepoInfo {
                external_id: external_id.into(),
                owner: "acme".into(),
                name: "app".into(),
                full_name: "acme/app".into(),
                ..Default::default()
            };
            ids.push(
                store
                    .upsert_repo(instance, &info, "2026-12-21T12:00:00Z")
                    .unwrap(),
            );
        }
        let app = router_for_store(store);
        let list = body_text(get(app.clone(), "/?q=app").await).await;
        for id in ids {
            let label = format!("gh · #{id}");
            assert!(list.contains(&label));
            let detail = body_text(get(app.clone(), &format!("/repos/{id}")).await).await;
            assert!(detail.contains(&label));
        }
    }

    #[tokio::test]
    async fn dashboard_and_api_repos_work() {
        let (app, _) = test_state();
        let response = get(app.clone(), "/").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_text(response).await;
        assert!(body.contains("acme/app"));

        let response = get(app, "/api/repos").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_text(response).await;
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value.as_array().unwrap().len(), 1);
        assert_eq!(value[0]["full_name"], "acme/app");
    }

    #[tokio::test]
    async fn repo_detail_and_series_work() {
        let (app, repo_id) = test_state();
        let response = get(app.clone(), &format!("/api/repos/{repo_id}")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(body["repo"]["full_name"], "acme/app");
        assert_eq!(body["daily"].as_array().unwrap().len(), 1);

        let response = get(
            app.clone(),
            &format!("/api/repos/{repo_id}/series?metric=stars&days=90"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(body["points"][0]["value"], 100);

        let response = get(
            app.clone(),
            &format!("/api/repos/{repo_id}/series?metric=nope"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = get(app, "/api/repos/99999").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn badges_and_card_render_svg() {
        let (app, repo_id) = test_state();
        let response = get(app.clone(), &format!("/badge/{repo_id}/stars.svg")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("image/svg+xml"));
        let body = body_text(response).await;
        assert!(body.contains("<svg"));
        assert!(body.contains("stars"));

        let response = get(app.clone(), &format!("/badge/{repo_id}/views.svg?days=30")).await;
        let body = body_text(response).await;
        assert!(body.contains("120"));

        let response = get(app.clone(), &format!("/card/{repo_id}/card.svg")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response).await.contains("acme/app"));

        let response = get(app, "/badge/99999/stars.svg").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn sync_requires_token_and_health_works() {
        let (app, _) = test_state();
        let response = get(app.clone(), "/health").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response).await.contains("\"ok\""));

        let response = get(app.clone(), "/api/sync").await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = post(app.clone(), "/api/sync", None).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = post(app, "/api/sync", Some("secret")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(body["results"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn api_repos_supports_filters_sort_and_limit() {
        let app = filter_state();

        let (status, value) = get_json(app.clone(), "/api/repos").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["acme/app", "other/tool", "acme/legacy"]);
        assert_eq!(value[0]["archived"], false);
        assert!(value[0]["fork"].is_boolean());

        let (status, value) = get_json(app.clone(), "/api/repos?q=SEARCH").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["acme/app"]);

        let (status, value) = get_json(app.clone(), "/api/repos?q=ACME").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["acme/app", "acme/legacy"]);

        let (status, value) = get_json(app.clone(), "/api/repos?provider=gitea").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["other/tool"]);

        let (status, value) = get_json(app.clone(), "/api/repos?provider=forgejo").await;
        assert_eq!(status, StatusCode::OK);
        assert!(names(&value).is_empty());

        let (status, value) = get_json(app.clone(), "/api/repos?language=rust").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["acme/app", "other/tool"]);

        let (status, value) =
            get_json(app.clone(), "/api/repos?min_stars=40&sort=stars&order=asc").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["other/tool", "acme/app"]);

        let (status, value) = get_json(app.clone(), "/api/repos?min_forks=7").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["acme/app"]);

        let (status, value) = get_json(app.clone(), "/api/repos?archived=true").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["acme/legacy"]);
        assert_eq!(value[0]["archived"], true);

        let (status, value) = get_json(
            app.clone(),
            "/api/repos?q=TOOL&min_stars=10&sort=name&order=asc",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["other/tool"]);

        let (status, value) = get_json(app.clone(), "/api/repos?sort=name&order=asc").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["acme/app", "acme/legacy", "other/tool"]);

        let (status, value) = get_json(app.clone(), "/api/repos?sort=name&order=desc").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["other/tool", "acme/legacy", "acme/app"]);

        let (status, value) = get_json(app.clone(), "/api/repos?sort=updated&order=asc").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["acme/legacy", "other/tool", "acme/app"]);

        let (status, value) = get_json(app.clone(), "/api/repos?limit=2").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&value), ["acme/app", "other/tool"]);

        let (status, value) =
            get_json(app, "/api/repos?min_stars=&sort=&order=&limit=&archived=").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value.as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn api_repos_rejects_invalid_parameters_as_json_400() {
        let app = filter_state();
        let cases = [
            "/api/repos?provider=gitlab",
            "/api/repos?sort=size",
            "/api/repos?order=sideways",
            "/api/repos?archived=maybe",
            "/api/repos?min_stars=abc",
            "/api/repos?min_forks=1.5",
            "/api/repos?limit=0",
            "/api/repos?limit=501",
            "/api/repos?limit=abc",
        ];
        for uri in cases {
            let response = get(app.clone(), uri).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
            assert!(
                response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .contains("application/json"),
                "{uri}"
            );
            let body = body_text(response).await;
            let value: Value = serde_json::from_str(&body).unwrap();
            assert!(
                value["error"].as_str().is_some_and(|text| !text.is_empty()),
                "{uri}: {body}"
            );
        }
    }

    #[tokio::test]
    async fn dashboard_filters_preserve_form_values_and_show_empty_state() {
        let app = filter_state();
        let response = get(
            app.clone(),
            "/?q=TOOL&min_stars=10&sort=name&order=asc&archived=false",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_text(response).await;
        assert!(body.contains("other/tool"));
        assert!(!body.contains("acme/legacy"));
        assert!(!body.contains("acme/app"));
        assert!(body.contains("name=\"q\""));
        assert!(body.contains("value=\"TOOL\""));
        assert!(body.contains("name=\"min_stars\""));
        assert!(body.contains("value=\"10\""));
        assert!(body.contains(
            "href=\"/?q=TOOL&amp;min_stars=10&amp;archived=false&amp;sort=stars&amp;order=desc\""
        ));
        assert!(body.contains("value=\"name\" selected"));

        let response = get(app.clone(), "/?q=missing-repo").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_text(response).await;
        assert!(body.contains("No repositories match"));
        assert!(body.contains("value=\"missing-repo\""));
        assert!(body.contains("href=\"/\""));
        for field in [
            "q",
            "provider",
            "language",
            "min_stars",
            "min_forks",
            "archived",
            "sort",
            "order",
            "limit",
        ] {
            assert!(
                body.contains(&format!("name=\"{field}\"")),
                "missing form field {field}"
            );
        }
    }
}
