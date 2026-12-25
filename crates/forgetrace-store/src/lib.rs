use anyhow::{anyhow, Context, Result};
use chrono::{Duration, SecondsFormat, Utc};
use forgetrace_core::{
    ProviderKind, ReleaseAssetRow, ReleaseData, ReleaseDetail, RepoDailyRow, RepoDetail, RepoInfo,
    RepoSummary, SyncRun, SyncRunSummary, SyncStore, TrafficPath, TrafficReferrer,
};
pub use forgetrace_core::{RepoListFilter, RepoSort, SortOrder};
use rusqlite::{params, params_from_iter, types::Value, Connection, OptionalExtension, Row};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

const REPO_DEFINITION: &str = r#"(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    instance_id INTEGER NOT NULL REFERENCES instances(id) ON DELETE CASCADE,
    external_id TEXT NOT NULL,
    full_name TEXT NOT NULL,
    owner TEXT NOT NULL,
    name TEXT NOT NULL,
    html_url TEXT,
    description TEXT,
    language TEXT,
    license TEXT,
    topics_json TEXT NOT NULL DEFAULT '[]',
    is_private INTEGER NOT NULL DEFAULT 0,
    is_fork INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    created_at TEXT,
    pushed_at TEXT,
    updated_at TEXT,
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    UNIQUE(instance_id, external_id)
)"#;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS instances (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    name TEXT NOT NULL UNIQUE,
    base_url TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS repo_daily (
    repo_id INTEGER NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    day TEXT NOT NULL,
    stars INTEGER,
    forks INTEGER,
    watchers INTEGER,
    open_issues INTEGER,
    open_prs INTEGER,
    traffic_views INTEGER,
    traffic_unique_views INTEGER,
    traffic_clones INTEGER,
    traffic_unique_clones INTEGER,
    traffic_available INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(repo_id, day)
);

CREATE TABLE IF NOT EXISTS traffic_referrers (
    repo_id INTEGER NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    captured_on TEXT NOT NULL,
    referrer TEXT NOT NULL,
    count INTEGER NOT NULL,
    uniques INTEGER,
    PRIMARY KEY(repo_id, captured_on, referrer)
);

CREATE TABLE IF NOT EXISTS traffic_paths (
    repo_id INTEGER NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    captured_on TEXT NOT NULL,
    path TEXT NOT NULL,
    title TEXT,
    count INTEGER NOT NULL,
    uniques INTEGER,
    PRIMARY KEY(repo_id, captured_on, path)
);

CREATE TABLE IF NOT EXISTS releases (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo_id INTEGER NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
    external_id TEXT NOT NULL,
    tag TEXT NOT NULL,
    name TEXT,
    published_at TEXT,
    prerelease INTEGER NOT NULL DEFAULT 0,
    draft INTEGER NOT NULL DEFAULT 0,
    html_url TEXT,
    UNIQUE(repo_id, external_id)
);

CREATE TABLE IF NOT EXISTS release_assets (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    release_id INTEGER NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
    external_id TEXT NOT NULL,
    name TEXT NOT NULL,
    download_count INTEGER NOT NULL DEFAULT 0,
    size INTEGER NOT NULL DEFAULT 0,
    content_type TEXT,
    browser_download_url TEXT,
    UNIQUE(release_id, external_id)
);

CREATE TABLE IF NOT EXISTS release_asset_daily (
    asset_id INTEGER NOT NULL REFERENCES release_assets(id) ON DELETE CASCADE,
    day TEXT NOT NULL,
    downloads INTEGER NOT NULL,
    PRIMARY KEY(asset_id, day)
);

CREATE TABLE IF NOT EXISTS sync_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    instance_id INTEGER NOT NULL REFERENCES instances(id) ON DELETE CASCADE,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    status TEXT NOT NULL,
    error TEXT,
    repos_total INTEGER NOT NULL DEFAULT 0,
    repos_ok INTEGER NOT NULL DEFAULT 0,
    repos_failed INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_repo_daily_repo_day ON repo_daily(repo_id, day);
CREATE INDEX IF NOT EXISTS idx_releases_repo ON releases(repo_id);
CREATE INDEX IF NOT EXISTS idx_release_assets_release ON release_assets(release_id);
CREATE INDEX IF NOT EXISTS idx_sync_runs_instance_started ON sync_runs(instance_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_traffic_referrers_repo ON traffic_referrers(repo_id, captured_on DESC);
CREATE INDEX IF NOT EXISTS idx_traffic_paths_repo ON traffic_paths(repo_id, captured_on DESC);
"#;

#[derive(Clone)]
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create {}", parent.display()))?;
            }
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open SQLite database {}", path.display()))?;
        Self::configure(&conn)?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("failed to open in-memory SQLite")?;
        Self::configure(&conn)?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.migrate()?;
        Ok(store)
    }

    fn configure(conn: &Connection) -> Result<()> {
        conn.pragma_update(None, "journal_mode", "WAL")
            .context("failed to enable WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .context("failed to enable foreign keys")?;
        conn.busy_timeout(StdDuration::from_secs(5))
            .context("failed to set busy timeout")?;
        Ok(())
    }

    pub fn migrate(&self) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS repos {REPO_DEFINITION};\n{SCHEMA}"
        ))
        .context("failed to apply database migrations")?;
        let unique_name = conn
            .prepare(
                r#"SELECT 1 FROM pragma_index_list('repos') AS idx
               WHERE idx."unique" = 1 AND (
                   SELECT group_concat(name, ',' ORDER BY seqno) FROM pragma_index_info(idx.name)
               ) = 'instance_id,full_name'"#,
            )?
            .exists([])?;
        if unique_name {
            // SQLite cannot drop an inline UNIQUE constraint. Disable cascades only
            // for the rebuild, outside the transaction, and restore them on error too.
            conn.pragma_update(None, "foreign_keys", false)?;
            let result = Self::rebuild_repos(&mut conn);
            conn.pragma_update(None, "foreign_keys", true)?;
            result.context("failed to migrate repository identities")?;
        }
        Ok(())
    }

    fn rebuild_repos(conn: &mut Connection) -> Result<()> {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(&format!(
            "CREATE TABLE repos_new {REPO_DEFINITION};
             INSERT INTO repos_new SELECT id, instance_id, external_id, full_name, owner, name,
                 html_url, description, language, license, topics_json, is_private, is_fork,
                 archived, created_at, pushed_at, updated_at, first_seen_at, last_seen_at
             FROM repos;
             UPDATE sqlite_sequence SET seq = MAX(seq, COALESCE(
                 (SELECT seq FROM sqlite_sequence WHERE name = 'repos'), 0))
             WHERE name = 'repos_new';
             DROP TABLE repos;
             ALTER TABLE repos_new RENAME TO repos;"
        ))?;
        anyhow::ensure!(
            !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
            "foreign key violation after rebuilding repos"
        );
        tx.commit()?;
        Ok(())
    }

    pub fn list_repos(&self) -> Result<Vec<RepoSummary>> {
        self.list_repos_filtered(&RepoListFilter::default())
    }

    pub fn list_repos_filtered(&self, filter: &RepoListFilter) -> Result<Vec<RepoSummary>> {
        if let Some(limit) = filter.limit {
            if !(1..=500).contains(&limit) {
                return Err(anyhow!("limit must be between 1 and 500"));
            }
        }

        let mut sql = String::from(
            r#"
            WITH listed AS (
                SELECT r.id,
                       i.kind,
                       i.name AS instance_name,
                       r.full_name,
                       r.html_url,
                       r.description,
                       r.language,
                       r.license,
                       d.stars,
                       d.forks,
                       d.open_issues,
                       d.open_prs,
                       (SELECT t.traffic_available FROM repo_daily t WHERE t.repo_id = r.id
                         ORDER BY t.day DESC LIMIT 1) AS traffic_available,
                       (SELECT MAX(s.finished_at) FROM sync_runs s WHERE s.instance_id = i.id) AS last_sync,
                       (SELECT d2.stars FROM repo_daily d2
                         WHERE d2.repo_id = r.id AND d2.stars IS NOT NULL
                           AND d.day IS NOT NULL
                           AND d2.day <= date(d.day, '-30 days')
                         ORDER BY d2.day DESC LIMIT 1) AS baseline,
                       r.archived,
                       r.is_fork,
                       r.updated_at
                FROM repos r
                JOIN instances i ON i.id = r.instance_id
                LEFT JOIN repo_daily d ON d.repo_id = r.id
                    AND d.day = (SELECT MAX(day) FROM repo_daily WHERE repo_id = r.id AND stars IS NOT NULL)
            )
            SELECT id, kind, instance_name, full_name, html_url, description, language, license,
                   stars, forks, open_issues, open_prs, traffic_available, last_sync,
                   CASE WHEN stars IS NOT NULL AND baseline IS NOT NULL
                        THEN stars - baseline ELSE NULL END AS stars_30d_delta,
                   archived, is_fork, updated_at
            FROM listed
            "#,
        );
        let mut clauses: Vec<&str> = Vec::new();
        let mut values: Vec<Value> = Vec::new();

        if let Some(query) = filter
            .q
            .as_deref()
            .map(str::trim)
            .filter(|query| !query.is_empty())
        {
            clauses.push(
                "(instr(lower(full_name), lower(?)) > 0 OR instr(lower(COALESCE(description, '')), lower(?)) > 0)",
            );
            values.push(Value::Text(query.to_string()));
            values.push(Value::Text(query.to_string()));
        }
        if let Some(provider) = filter.provider {
            clauses.push("kind = ?");
            values.push(Value::Text(provider.as_str().to_string()));
        }
        if let Some(language) = filter
            .language
            .as_deref()
            .map(str::trim)
            .filter(|language| !language.is_empty())
        {
            clauses.push("lower(language) = lower(?)");
            values.push(Value::Text(language.to_string()));
        }
        if let Some(min_stars) = filter.min_stars {
            clauses.push("stars >= ?");
            values.push(Value::Integer(min_stars));
        }
        if let Some(min_forks) = filter.min_forks {
            clauses.push("forks >= ?");
            values.push(Value::Integer(min_forks));
        }
        if let Some(archived) = filter.archived {
            clauses.push("archived = ?");
            values.push(Value::Integer(archived as i64));
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }

        let direction = match filter.order {
            SortOrder::Asc => "ASC",
            SortOrder::Desc => "DESC",
        };
        let order_by = match filter.sort {
            RepoSort::Stars => format!(
                "(stars IS NULL) ASC, stars {direction}, full_name COLLATE NOCASE ASC, id ASC"
            ),
            RepoSort::Forks => format!(
                "(forks IS NULL) ASC, forks {direction}, full_name COLLATE NOCASE ASC, id ASC"
            ),
            RepoSort::Name => {
                format!("full_name COLLATE NOCASE {direction}, id {direction}")
            }
            RepoSort::Updated => format!(
                "(updated_at IS NULL) ASC, updated_at {direction}, full_name COLLATE NOCASE ASC, id ASC"
            ),
            RepoSort::Delta => format!(
                "(stars_30d_delta IS NULL) ASC, stars_30d_delta {direction}, full_name COLLATE NOCASE ASC, id ASC"
            ),
        };
        sql.push_str(" ORDER BY ");
        sql.push_str(&order_by);
        if let Some(limit) = filter.limit {
            sql.push_str(" LIMIT ?");
            values.push(Value::Integer(limit));
        }

        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let mut stmt = conn
            .prepare(&sql)
            .context("failed to prepare repo list query")?;
        let rows = stmt
            .query_map(params_from_iter(values.iter()), |row| {
                let kind: String = row.get(1)?;
                Ok((
                    row.get::<_, i64>(0)?,
                    kind,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, Option<i64>>(9)?,
                    row.get::<_, Option<i64>>(10)?,
                    row.get::<_, Option<i64>>(11)?,
                    row.get::<_, Option<i64>>(12)?.unwrap_or(0) != 0,
                    row.get::<_, Option<String>>(13)?,
                    row.get::<_, Option<i64>>(14)?,
                    row.get::<_, i64>(15)? != 0,
                    row.get::<_, i64>(16)? != 0,
                ))
            })
            .context("failed to query repos")?
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("failed to read repo rows")?;

        rows.into_iter()
            .map(
                |(
                    id,
                    kind,
                    instance_name,
                    full_name,
                    html_url,
                    description,
                    language,
                    license,
                    stars,
                    forks,
                    open_issues,
                    open_prs,
                    traffic_available,
                    last_sync,
                    stars_30d_delta,
                    archived,
                    fork,
                )| {
                    Ok(RepoSummary {
                        id,
                        provider: parse_kind(&kind)?,
                        instance_name,
                        full_name,
                        html_url,
                        description,
                        language,
                        license,
                        stars,
                        forks,
                        open_issues,
                        open_prs,
                        stars_30d_delta,
                        traffic_available,
                        archived,
                        fork,
                        last_sync,
                    })
                },
            )
            .collect()
    }

    pub fn get_repo(&self, id: i64) -> Result<Option<RepoDetail>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let row = conn
            .query_row(
                r#"
                SELECT r.id, i.kind, i.name, r.full_name, r.owner, r.name,
                       r.html_url, r.description, r.language, r.license, r.topics_json,
                       r.is_private, r.is_fork, r.archived, r.created_at, r.pushed_at
                FROM repos r
                JOIN instances i ON i.id = r.instance_id
                WHERE r.id = ?1
                "#,
                params![id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, Option<String>>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, i64>(11)? != 0,
                        row.get::<_, i64>(12)? != 0,
                        row.get::<_, i64>(13)? != 0,
                        row.get::<_, Option<String>>(14)?,
                        row.get::<_, Option<String>>(15)?,
                    ))
                },
            )
            .optional()
            .context("failed to query repo")?;
        let Some((
            id,
            kind,
            instance_name,
            full_name,
            owner,
            name,
            html_url,
            description,
            language,
            license,
            topics_json,
            private,
            fork,
            archived,
            created_at,
            pushed_at,
        )) = row
        else {
            return Ok(None);
        };

        let latest = conn
            .query_row(
                r#"
                SELECT day, stars, forks, watchers, open_issues, open_prs,
                       traffic_views, traffic_unique_views, traffic_clones,
                       traffic_unique_clones, traffic_available
                FROM repo_daily
                WHERE repo_id = ?1 AND stars IS NOT NULL
                ORDER BY day DESC LIMIT 1
                "#,
                params![id],
                row_to_daily,
            )
            .optional()
            .context("failed to query latest daily row")?;
        let stars_30d_delta = match &latest {
            Some(latest) if latest.stars.is_some() => {
                let baseline: Option<i64> = conn
                    .query_row(
                        r#"
                        SELECT stars FROM repo_daily
                        WHERE repo_id = ?1 AND stars IS NOT NULL
                          AND day <= date(?2, '-30 days')
                        ORDER BY day DESC LIMIT 1
                        "#,
                        params![id, latest.day],
                        |row| row.get(0),
                    )
                    .optional()?;
                match (latest.stars, baseline) {
                    (Some(current), Some(previous)) => Some(current - previous),
                    _ => None,
                }
            }
            _ => None,
        };
        let topics: Vec<String> = serde_json::from_str(&topics_json).unwrap_or_default();
        let traffic_available = conn.query_row(
            "SELECT traffic_available FROM repo_daily WHERE repo_id = ?1 ORDER BY day DESC LIMIT 1",
            [id], |row| row.get(0),
        ).optional()?.unwrap_or(false);

        Ok(Some(RepoDetail {
            id,
            provider: parse_kind(&kind)?,
            instance_name,
            full_name,
            owner,
            name,
            html_url,
            description,
            language,
            license,
            topics,
            private,
            fork,
            archived,
            created_at,
            pushed_at,
            latest,
            stars_30d_delta,
            traffic_available,
        }))
    }

    pub fn get_daily(&self, repo_id: i64, days: i64) -> Result<Vec<RepoDailyRow>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let rows = if days <= 0 {
            let mut stmt = conn
                .prepare(
                    r#"
                    SELECT day, stars, forks, watchers, open_issues, open_prs,
                           traffic_views, traffic_unique_views, traffic_clones,
                           traffic_unique_clones, traffic_available
                    FROM repo_daily WHERE repo_id = ?1 ORDER BY day ASC
                    "#,
                )
                .context("failed to prepare daily query")?;
            let rows = stmt
                .query_map(params![repo_id], row_to_daily)
                .context("failed to query daily rows")?
                .collect::<std::result::Result<Vec<_>, _>>()
                .context("failed to read daily rows")?;
            rows
        } else {
            let cutoff = Utc::now().date_naive() - Duration::days(days.saturating_sub(1));
            let cutoff = cutoff.format("%Y-%m-%d").to_string();
            let mut stmt = conn
                .prepare(
                    r#"
                    SELECT day, stars, forks, watchers, open_issues, open_prs,
                           traffic_views, traffic_unique_views, traffic_clones,
                           traffic_unique_clones, traffic_available
                    FROM repo_daily
                    WHERE repo_id = ?1 AND day >= ?2
                    ORDER BY day ASC
                    "#,
                )
                .context("failed to prepare daily query")?;
            let rows = stmt
                .query_map(params![repo_id, cutoff], row_to_daily)
                .context("failed to query daily rows")?
                .collect::<std::result::Result<Vec<_>, _>>()
                .context("failed to read daily rows")?;
            rows
        };
        Ok(rows)
    }

    pub fn get_referrers(&self, repo_id: i64) -> Result<Vec<TrafficReferrer>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let captured_on: Option<String> = conn
            .query_row(
                "SELECT captured_on FROM traffic_referrers WHERE repo_id = ?1 ORDER BY captured_on DESC LIMIT 1",
                params![repo_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(captured_on) = captured_on else {
            return Ok(Vec::new());
        };
        let mut stmt = conn.prepare(
            "SELECT referrer, count, uniques FROM traffic_referrers WHERE repo_id = ?1 AND captured_on = ?2 ORDER BY count DESC, referrer ASC",
        )?;
        let rows = stmt
            .query_map(params![repo_id, captured_on], |row| {
                Ok(TrafficReferrer {
                    referrer: row.get(0)?,
                    count: row.get(1)?,
                    uniques: row.get(2)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_paths(&self, repo_id: i64) -> Result<Vec<TrafficPath>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let captured_on: Option<String> = conn
            .query_row(
                "SELECT captured_on FROM traffic_paths WHERE repo_id = ?1 ORDER BY captured_on DESC LIMIT 1",
                params![repo_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(captured_on) = captured_on else {
            return Ok(Vec::new());
        };
        let mut stmt = conn.prepare(
            "SELECT path, title, count, uniques FROM traffic_paths WHERE repo_id = ?1 AND captured_on = ?2 ORDER BY count DESC, path ASC",
        )?;
        let rows = stmt
            .query_map(params![repo_id, captured_on], |row| {
                Ok(TrafficPath {
                    path: row.get(0)?,
                    title: row.get(1)?,
                    count: row.get(2)?,
                    uniques: row.get(3)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_releases(&self, repo_id: i64) -> Result<Vec<ReleaseDetail>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let mut stmt = conn
            .prepare(
                r#"
                SELECT id, external_id, tag, name, published_at, prerelease, html_url
                FROM releases WHERE repo_id = ?1
                ORDER BY COALESCE(published_at, '') DESC, id DESC
                "#,
            )
            .context("failed to prepare releases query")?;
        let releases = stmt
            .query_map(params![repo_id], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)? != 0,
                    row.get::<_, Option<String>>(6)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut assets_stmt = conn.prepare(
            r#"
            SELECT id, external_id, name, download_count, size, content_type, browser_download_url
            FROM release_assets WHERE release_id = ?1 ORDER BY name ASC, id ASC
            "#,
        )?;
        let mut out = Vec::with_capacity(releases.len());
        for (id, external_id, tag, name, published_at, prerelease, html_url) in releases {
            let assets = assets_stmt
                .query_map(params![id], |row| {
                    Ok(ReleaseAssetRow {
                        id: row.get(0)?,
                        external_id: row.get(1)?,
                        name: row.get(2)?,
                        download_count: row.get(3)?,
                        size: row.get(4)?,
                        content_type: row.get(5)?,
                        browser_download_url: row.get(6)?,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            out.push(ReleaseDetail {
                id,
                external_id,
                tag,
                name,
                published_at,
                prerelease,
                html_url,
                assets,
            });
        }
        Ok(out)
    }

    pub fn list_sync_runs(&self, limit: i64) -> Result<Vec<SyncRun>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let limit = if limit <= 0 { 50 } else { limit.min(1000) };
        let mut stmt = conn.prepare(
            r#"
            SELECT s.id, s.instance_id, i.name, s.started_at, s.finished_at,
                   s.status, s.error, s.repos_total, s.repos_ok, s.repos_failed
            FROM sync_runs s
            LEFT JOIN instances i ON i.id = s.instance_id
            ORDER BY s.started_at DESC, s.id DESC
            LIMIT ?1
            "#,
        )?;
        let rows = stmt
            .query_map(params![limit], |row| {
                Ok(SyncRun {
                    id: row.get(0)?,
                    instance_id: row.get(1)?,
                    instance_name: row.get(2)?,
                    started_at: row.get(3)?,
                    finished_at: row.get(4)?,
                    status: row.get(5)?,
                    error: row.get(6)?,
                    repos_total: row.get(7)?,
                    repos_ok: row.get(8)?,
                    repos_failed: row.get(9)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

impl SyncStore for SqliteStore {
    fn ensure_instance(&self, kind: ProviderKind, name: &str, base_url: &str) -> Result<i64> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let now = now_iso();
        conn.execute(
            r#"
            INSERT INTO instances(kind, name, base_url, created_at)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(name) DO UPDATE SET kind = excluded.kind, base_url = excluded.base_url
            "#,
            params![kind.as_str(), name, base_url, now],
        )
        .context("failed to upsert instance")?;
        conn.query_row(
            "SELECT id FROM instances WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )
        .context("failed to read instance id")
    }

    fn upsert_repo(&self, instance_id: i64, info: &RepoInfo, seen_at: &str) -> Result<i64> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let topics_json = serde_json::to_string(&info.topics).unwrap_or_else(|_| "[]".to_string());
        conn.execute(
            r#"
            INSERT INTO repos(
                instance_id, external_id, full_name, owner, name, html_url, description,
                language, license, topics_json, is_private, is_fork, archived,
                created_at, pushed_at, updated_at, first_seen_at, last_seen_at
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
            ON CONFLICT(instance_id, external_id) DO UPDATE SET
                full_name = excluded.full_name,
                owner = excluded.owner,
                name = excluded.name,
                html_url = excluded.html_url,
                description = excluded.description,
                language = excluded.language,
                license = excluded.license,
                topics_json = excluded.topics_json,
                is_private = excluded.is_private,
                is_fork = excluded.is_fork,
                archived = excluded.archived,
                created_at = excluded.created_at,
                pushed_at = excluded.pushed_at,
                updated_at = excluded.updated_at,
                last_seen_at = excluded.last_seen_at
            "#,
            params![
                instance_id,
                info.external_id,
                info.full_name,
                info.owner,
                info.name,
                info.html_url,
                info.description,
                info.language,
                info.license,
                topics_json,
                info.private as i64,
                info.fork as i64,
                info.archived as i64,
                info.created_at,
                info.pushed_at,
                info.updated_at,
                seen_at,
                seen_at,
            ],
        )
        .with_context(|| format!("failed to upsert repo {}", info.full_name))?;
        conn.query_row(
            "SELECT id FROM repos WHERE instance_id = ?1 AND external_id = ?2",
            params![instance_id, info.external_id],
            |row| row.get(0),
        )
        .context("failed to read repo id")
    }

    fn upsert_daily(&self, repo_id: i64, day: &str, metrics: &RepoDailyRow) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        conn.execute(
            r#"
            INSERT INTO repo_daily(
                repo_id, day, stars, forks, watchers, open_issues, open_prs,
                traffic_views, traffic_unique_views, traffic_clones,
                traffic_unique_clones, traffic_available
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT(repo_id, day) DO UPDATE SET
                stars = COALESCE(excluded.stars, repo_daily.stars),
                forks = COALESCE(excluded.forks, repo_daily.forks),
                watchers = COALESCE(excluded.watchers, repo_daily.watchers),
                open_issues = COALESCE(excluded.open_issues, repo_daily.open_issues),
                open_prs = COALESCE(excluded.open_prs, repo_daily.open_prs),
                traffic_views = COALESCE(excluded.traffic_views, repo_daily.traffic_views),
                traffic_unique_views = COALESCE(excluded.traffic_unique_views, repo_daily.traffic_unique_views),
                traffic_clones = COALESCE(excluded.traffic_clones, repo_daily.traffic_clones),
                traffic_unique_clones = COALESCE(excluded.traffic_unique_clones, repo_daily.traffic_unique_clones),
                traffic_available = CASE WHEN excluded.traffic_available = 1 THEN 1 ELSE repo_daily.traffic_available END
            "#,
            params![
                repo_id,
                day,
                metrics.stars,
                metrics.forks,
                metrics.watchers,
                metrics.open_issues,
                metrics.open_prs,
                metrics.traffic_views,
                metrics.traffic_unique_views,
                metrics.traffic_clones,
                metrics.traffic_unique_clones,
                metrics.traffic_available as i64,
            ],
        )
        .with_context(|| format!("failed to upsert daily row for repo {repo_id} day {day}"))?;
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
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        conn.execute(
            r#"
            INSERT INTO repo_daily(
                repo_id, day, traffic_views, traffic_unique_views,
                traffic_clones, traffic_unique_clones, traffic_available
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(repo_id, day) DO UPDATE SET
                traffic_views = COALESCE(excluded.traffic_views, repo_daily.traffic_views),
                traffic_unique_views = COALESCE(excluded.traffic_unique_views, repo_daily.traffic_unique_views),
                traffic_clones = COALESCE(excluded.traffic_clones, repo_daily.traffic_clones),
                traffic_unique_clones = COALESCE(excluded.traffic_unique_clones, repo_daily.traffic_unique_clones),
                traffic_available = CASE WHEN excluded.traffic_available = 1 THEN 1 ELSE repo_daily.traffic_available END
            "#,
            params![
                repo_id,
                day,
                views.map(|(count, _)| count),
                views.map(|(_, uniques)| uniques),
                clones.map(|(count, _)| count),
                clones.map(|(_, uniques)| uniques),
                available as i64,
            ],
        )
        .with_context(|| format!("failed to upsert traffic day for repo {repo_id} day {day}"))?;
        Ok(())
    }

    fn replace_referrers(
        &self,
        repo_id: i64,
        captured_on: &str,
        rows: &[TrafficReferrer],
    ) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM traffic_referrers WHERE repo_id = ?1 AND captured_on = ?2",
            params![repo_id, captured_on],
        )?;
        for row in rows {
            tx.execute(
                "INSERT INTO traffic_referrers(repo_id, captured_on, referrer, count, uniques) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![repo_id, captured_on, row.referrer, row.count, row.uniques],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn replace_paths(&self, repo_id: i64, captured_on: &str, rows: &[TrafficPath]) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM traffic_paths WHERE repo_id = ?1 AND captured_on = ?2",
            params![repo_id, captured_on],
        )?;
        for row in rows {
            tx.execute(
                "INSERT INTO traffic_paths(repo_id, captured_on, path, title, count, uniques) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![repo_id, captured_on, row.path, row.title, row.count, row.uniques],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn upsert_release(&self, repo_id: i64, release: &ReleaseData, day: &str) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let tx = conn.transaction()?;
        tx.execute(
            r#"
            INSERT INTO releases(repo_id, external_id, tag, name, published_at, prerelease, draft, html_url)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(repo_id, external_id) DO UPDATE SET
                tag = excluded.tag,
                name = excluded.name,
                published_at = excluded.published_at,
                prerelease = excluded.prerelease,
                draft = excluded.draft,
                html_url = excluded.html_url
            "#,
            params![
                repo_id,
                release.external_id,
                release.tag,
                release.name,
                release.published_at,
                release.prerelease as i64,
                release.draft as i64,
                release.html_url,
            ],
        )?;
        let release_id: i64 = tx.query_row(
            "SELECT id FROM releases WHERE repo_id = ?1 AND external_id = ?2",
            params![repo_id, release.external_id],
            |row| row.get(0),
        )?;
        for asset in &release.assets {
            tx.execute(
                r#"
                INSERT INTO release_assets(
                    release_id, external_id, name, download_count, size, content_type, browser_download_url
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                ON CONFLICT(release_id, external_id) DO UPDATE SET
                    name = excluded.name,
                    download_count = excluded.download_count,
                    size = excluded.size,
                    content_type = excluded.content_type,
                    browser_download_url = excluded.browser_download_url
                "#,
                params![
                    release_id,
                    asset.external_id,
                    asset.name,
                    asset.download_count,
                    asset.size,
                    asset.content_type,
                    asset.browser_download_url,
                ],
            )?;
            let asset_id: i64 = tx.query_row(
                "SELECT id FROM release_assets WHERE release_id = ?1 AND external_id = ?2",
                params![release_id, asset.external_id],
                |row| row.get(0),
            )?;
            tx.execute(
                r#"
                INSERT INTO release_asset_daily(asset_id, day, downloads)
                VALUES (?1, ?2, ?3)
                ON CONFLICT(asset_id, day) DO UPDATE SET downloads = excluded.downloads
                "#,
                params![asset_id, day, asset.download_count],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn start_sync_run(&self, instance_id: i64, started_at: &str) -> Result<i64> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        conn.execute(
            "INSERT INTO sync_runs(instance_id, started_at, status) VALUES (?1, ?2, 'running')",
            params![instance_id, started_at],
        )
        .context("failed to insert sync run")?;
        Ok(conn.last_insert_rowid())
    }

    fn finish_sync_run(&self, run_id: i64, summary: &SyncRunSummary) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database mutex poisoned"))?;
        let finished_at = now_iso();
        conn.execute(
            r#"
            UPDATE sync_runs
            SET finished_at = ?2, status = ?3, error = ?4,
                repos_total = ?5, repos_ok = ?6, repos_failed = ?7
            WHERE id = ?1
            "#,
            params![
                run_id,
                finished_at,
                summary.status,
                summary.error,
                summary.repos_total,
                summary.repos_ok,
                summary.repos_failed,
            ],
        )
        .context("failed to update sync run")?;
        Ok(())
    }
}

fn parse_kind(value: &str) -> Result<ProviderKind> {
    value.parse::<ProviderKind>().map_err(|err| anyhow!(err))
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn row_to_daily(row: &Row<'_>) -> rusqlite::Result<RepoDailyRow> {
    Ok(RepoDailyRow {
        day: row.get(0)?,
        stars: row.get(1)?,
        forks: row.get(2)?,
        watchers: row.get(3)?,
        open_issues: row.get(4)?,
        open_prs: row.get(5)?,
        traffic_views: row.get(6)?,
        traffic_unique_views: row.get(7)?,
        traffic_clones: row.get(8)?,
        traffic_unique_clones: row.get(9)?,
        traffic_available: row.get::<_, i64>(10)? != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use forgetrace_core::{ReleaseAsset, TrafficData};

    fn repo(name: &str) -> RepoInfo {
        RepoInfo {
            external_id: format!("ext-{name}"),
            owner: "acme".into(),
            name: name.into(),
            full_name: format!("acme/{name}"),
            stars: 10,
            forks: 2,
            watchers: 3,
            open_issues: 4,
            open_prs: Some(1),
            topics: vec!["cli".into()],
            ..Default::default()
        }
    }

    fn daily(day: &str, stars: i64, traffic: Option<(i64, i64)>) -> RepoDailyRow {
        RepoDailyRow {
            day: day.into(),
            stars: Some(stars),
            forks: Some(2),
            watchers: Some(3),
            open_issues: Some(4),
            open_prs: Some(1),
            traffic_views: traffic.map(|(count, _)| count),
            traffic_unique_views: traffic.map(|(_, uniques)| uniques),
            traffic_clones: None,
            traffic_unique_clones: None,
            traffic_available: traffic.is_some(),
        }
    }

    #[test]
    fn upsert_daily_is_idempotent_and_merges_traffic() {
        let store = SqliteStore::open_in_memory().unwrap();
        let instance = store
            .ensure_instance(ProviderKind::GitHub, "gh", "https://api.github.com")
            .unwrap();
        let repo_id = store
            .upsert_repo(instance, &repo("app"), "2026-12-21T00:00:00Z")
            .unwrap();
        store
            .upsert_daily(repo_id, "2026-12-21", &daily("2026-12-21", 10, None))
            .unwrap();
        store
            .upsert_daily(repo_id, "2026-12-21", &daily("2026-12-21", 11, None))
            .unwrap();
        let rows = store.get_daily(repo_id, 0).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].stars, Some(11));
        assert!(!rows[0].traffic_available);

        store
            .upsert_traffic_day(repo_id, "2026-12-21", Some((100, 50)), Some((7, 5)), true)
            .unwrap();
        let rows = store.get_daily(repo_id, 0).unwrap();
        assert_eq!(rows[0].stars, Some(11));
        assert_eq!(rows[0].traffic_views, Some(100));
        assert_eq!(rows[0].traffic_unique_views, Some(50));
        assert_eq!(rows[0].traffic_clones, Some(7));
        assert_eq!(rows[0].traffic_unique_clones, Some(5));
        assert!(rows[0].traffic_available);
    }

    #[test]
    fn calculates_30_day_delta_and_summary() {
        let store = SqliteStore::open_in_memory().unwrap();
        let instance = store
            .ensure_instance(ProviderKind::GitHub, "gh", "https://api.github.com")
            .unwrap();
        let repo_id = store
            .upsert_repo(instance, &repo("app"), "2026-12-21T00:00:00Z")
            .unwrap();
        store
            .upsert_daily(repo_id, "2026-11-01", &daily("2026-11-01", 5, None))
            .unwrap();
        store
            .upsert_daily(
                repo_id,
                "2026-12-21",
                &daily("2026-12-21", 15, Some((20, 10))),
            )
            .unwrap();

        let repos = store.list_repos().unwrap();
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].stars, Some(15));
        assert_eq!(repos[0].stars_30d_delta, Some(10));
        let detail = store.get_repo(repo_id).unwrap().unwrap();
        assert_eq!(detail.topics, vec!["cli"]);
        assert_eq!(detail.stars_30d_delta, Some(10));
        assert!(detail.traffic_available);
    }

    #[test]
    fn traffic_after_snapshot_does_not_move_counters_or_delta_baseline() {
        let store = filter_fixture();
        let id = store.list_repos().unwrap()[0].id;
        store
            .upsert_daily(id, "2026-11-22", &daily_values("2026-11-22", 90, 9))
            .unwrap();
        store
            .upsert_traffic_day(id, "2026-12-22", Some((50, 17)), None, true)
            .unwrap();
        let rows = store
            .list_repos_filtered(&RepoListFilter {
                min_stars: Some(100),
                min_forks: Some(10),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(repo_names(&rows), ["acme/alpha"]);
        assert_eq!(rows[0].stars_30d_delta, Some(20));
        assert!(rows[0].traffic_available);
        let detail = store.get_repo(id).unwrap().unwrap();
        assert_eq!(detail.latest.unwrap(), daily_values("2026-12-21", 100, 10));
        assert_eq!(detail.stars_30d_delta, Some(20));
        assert!(detail.traffic_available);
        let history = store.get_daily(id, 0).unwrap();
        let last = history.last().unwrap();
        assert_eq!(last.stars, None);
        assert_eq!(last.traffic_views, Some(50));
    }

    fn legacy_store() -> SqliteStore {
        let store = SqliteStore::open_in_memory().unwrap();
        store.conn.lock().unwrap().execute_batch(
            "DROP TABLE repos;
             CREATE TABLE repos (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                instance_id INTEGER NOT NULL REFERENCES instances(id) ON DELETE CASCADE,
                external_id TEXT NOT NULL, full_name TEXT NOT NULL, owner TEXT NOT NULL, name TEXT NOT NULL,
                html_url TEXT, description TEXT, language TEXT, license TEXT, topics_json TEXT NOT NULL DEFAULT '[]',
                is_private INTEGER NOT NULL DEFAULT 0, is_fork INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0,
                created_at TEXT, pushed_at TEXT, updated_at TEXT, first_seen_at TEXT NOT NULL, last_seen_at TEXT NOT NULL,
                UNIQUE(instance_id, external_id), UNIQUE(instance_id, full_name)
             );"
        ).unwrap();
        store
    }

    #[test]
    fn recreated_repository_keeps_separate_history_and_legacy_foreign_keys() {
        for store in [legacy_store(), SqliteStore::open_in_memory().unwrap()] {
            let instance = store
                .ensure_instance(ProviderKind::GitHub, "gh", "https://example.test")
                .unwrap();
            let day = "2026-12-21";
            let old = store.upsert_repo(instance, &repo("app"), day).unwrap();
            store
                .upsert_daily(old, day, &daily(day, 99, Some((22, 11))))
                .unwrap();
            store
                .replace_referrers(
                    old,
                    day,
                    &[TrafficReferrer {
                        referrer: "example.test".into(),
                        count: 5,
                        uniques: None,
                    }],
                )
                .unwrap();
            store
                .replace_paths(
                    old,
                    day,
                    &[TrafficPath {
                        path: "/app".into(),
                        count: 4,
                        ..Default::default()
                    }],
                )
                .unwrap();
            store
                .upsert_release(
                    old,
                    &ReleaseData {
                        external_id: "r1".into(),
                        tag: "v1".into(),
                        assets: vec![ReleaseAsset {
                            external_id: "a1".into(),
                            download_count: 42,
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    day,
                )
                .unwrap();
            let deleted = store.upsert_repo(instance, &repo("deleted"), day).unwrap();
            store
                .conn
                .lock()
                .unwrap()
                .execute("DELETE FROM repos WHERE id=?1", [deleted])
                .unwrap();
            store.migrate().unwrap();
            let mut replacement = repo("app");
            replacement.external_id = "new-app".into();
            let new = store.upsert_repo(instance, &replacement, day).unwrap();
            assert!(new > deleted);
            store.upsert_daily(new, day, &daily(day, 1, None)).unwrap();
            store.migrate().unwrap();
            assert_eq!(store.upsert_repo(instance, &replacement, day).unwrap(), new);
            let ids: Vec<_> = store
                .list_repos()
                .unwrap()
                .iter()
                .map(|row| row.id)
                .collect();
            assert_eq!(ids, [old, new]);
            assert_eq!(
                store.get_daily(old, 0).unwrap(),
                [daily(day, 99, Some((22, 11)))]
            );
            assert_eq!(store.get_daily(new, 0).unwrap(), [daily(day, 1, None)]);
            assert_eq!(store.get_referrers(old).unwrap()[0].count, 5);
            assert_eq!(store.get_paths(old).unwrap()[0].count, 4);
            assert!(store.get_releases(new).unwrap().is_empty());
            let asset = store.get_releases(old).unwrap()[0].assets[0].id;
            let mut renamed = repo("renamed");
            renamed.external_id = repo("app").external_id;
            assert_eq!(store.upsert_repo(instance, &renamed, day).unwrap(), old);
            assert_eq!(store.get_repo(new).unwrap().unwrap().full_name, "acme/app");
            let conn = store.conn.lock().unwrap();
            assert_eq!(
                conn.query_row(
                    "SELECT downloads FROM release_asset_daily WHERE asset_id=?1",
                    [asset],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                42
            );
            assert!(!conn
                .prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap());
            conn.execute("DELETE FROM repos WHERE id=?1", [old])
                .unwrap();
            assert!(!conn
                .prepare("SELECT 1 FROM release_asset_daily")
                .unwrap()
                .exists([])
                .unwrap());
        }
    }

    #[test]
    fn failed_legacy_migration_rolls_back_and_restores_fk_enforcement() {
        let store = legacy_store();
        store.conn.lock().unwrap().execute_batch(
            "PRAGMA foreign_keys=OFF; INSERT INTO repo_daily(repo_id, day) VALUES(77, '2026-12-21'); PRAGMA foreign_keys=ON;"
        ).unwrap();
        assert!(store.migrate().is_err());
        assert_eq!(store.get_daily(77, 0).unwrap().len(), 1);
        assert!(store
            .upsert_repo(99, &repo("invalid"), "2026-12-21")
            .is_err());
        store
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM repo_daily", [])
            .unwrap();
        store.migrate().unwrap();
    }

    #[test]
    fn composite_key_separates_instances() {
        let store = SqliteStore::open_in_memory().unwrap();
        let gh = store
            .ensure_instance(ProviderKind::GitHub, "gh", "https://api.github.com")
            .unwrap();
        let gitea = store
            .ensure_instance(ProviderKind::Gitea, "gitea", "https://gitea.example/api/v1")
            .unwrap();
        let a = store
            .upsert_repo(gh, &repo("app"), "2026-12-21T00:00:00Z")
            .unwrap();
        let b = store
            .upsert_repo(gitea, &repo("app"), "2026-12-21T00:00:00Z")
            .unwrap();
        assert_ne!(a, b);
        assert_eq!(store.list_repos().unwrap().len(), 2);
    }

    #[test]
    fn traffic_lists_and_releases_roundtrip() {
        let store = SqliteStore::open_in_memory().unwrap();
        let instance = store
            .ensure_instance(ProviderKind::GitHub, "gh", "https://api.github.com")
            .unwrap();
        let repo_id = store
            .upsert_repo(instance, &repo("app"), "2026-12-21T00:00:00Z")
            .unwrap();
        store
            .replace_referrers(
                repo_id,
                "2026-12-21",
                &[
                    TrafficReferrer {
                        referrer: "example.com".into(),
                        count: 5,
                        uniques: Some(4),
                    },
                    TrafficReferrer {
                        referrer: "other.test".into(),
                        count: 2,
                        uniques: None,
                    },
                ],
            )
            .unwrap();
        assert_eq!(
            store.get_referrers(repo_id).unwrap()[0].referrer,
            "example.com"
        );
        store
            .replace_paths(
                repo_id,
                "2026-12-21",
                &[TrafficPath {
                    path: "/acme/app".into(),
                    title: Some("App".into()),
                    count: 9,
                    uniques: Some(6),
                }],
            )
            .unwrap();
        assert_eq!(store.get_paths(repo_id).unwrap()[0].count, 9);

        let release = ReleaseData {
            external_id: "r1".into(),
            tag: "v1.0.0".into(),
            name: Some("First".into()),
            published_at: Some("2026-12-01T00:00:00Z".into()),
            assets: vec![ReleaseAsset {
                external_id: "a1".into(),
                name: "bin.tar.gz".into(),
                download_count: 42,
                size: 1234,
                ..Default::default()
            }],
            ..Default::default()
        };
        store
            .upsert_release(repo_id, &release, "2026-12-21")
            .unwrap();
        store
            .upsert_release(repo_id, &release, "2026-12-21")
            .unwrap();
        let releases = store.get_releases(repo_id).unwrap();
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].assets.len(), 1);
        assert_eq!(releases[0].assets[0].download_count, 42);
    }

    #[test]
    fn sync_runs_are_listed_with_instance_name() {
        let store = SqliteStore::open_in_memory().unwrap();
        let instance = store
            .ensure_instance(ProviderKind::GitHub, "gh", "https://api.github.com")
            .unwrap();
        let run = store
            .start_sync_run(instance, "2026-12-21T00:00:00Z")
            .unwrap();
        store
            .finish_sync_run(
                run,
                &SyncRunSummary {
                    status: "ok".into(),
                    repos_total: 2,
                    repos_ok: 2,
                    repos_failed: 0,
                    error: None,
                },
            )
            .unwrap();
        let runs = store.list_sync_runs(10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].instance_name.as_deref(), Some("gh"));
        assert_eq!(runs[0].status, "ok");
        assert_eq!(runs[0].repos_ok, 2);
    }

    struct FilterRepo<'a> {
        full_name: &'a str,
        language: Option<&'a str>,
        description: Option<&'a str>,
        stars: i64,
        forks: i64,
        archived: bool,
        fork: bool,
        updated_at: Option<&'a str>,
    }

    fn filter_repo(spec: FilterRepo<'_>) -> RepoInfo {
        let (owner, name) = spec.full_name.split_once('/').unwrap();
        RepoInfo {
            external_id: format!("ext-{}", spec.full_name),
            owner: owner.into(),
            name: name.into(),
            full_name: spec.full_name.into(),
            description: spec.description.map(str::to_string),
            language: spec.language.map(str::to_string),
            updated_at: spec.updated_at.map(str::to_string),
            stars: spec.stars,
            forks: spec.forks,
            watchers: 1,
            open_issues: 0,
            open_prs: Some(0),
            archived: spec.archived,
            fork: spec.fork,
            ..Default::default()
        }
    }

    fn daily_values(day: &str, stars: i64, forks: i64) -> RepoDailyRow {
        RepoDailyRow {
            day: day.into(),
            stars: Some(stars),
            forks: Some(forks),
            watchers: Some(1),
            open_issues: Some(0),
            open_prs: Some(0),
            ..Default::default()
        }
    }

    fn filter_fixture() -> SqliteStore {
        let store = SqliteStore::open_in_memory().unwrap();
        let github = store
            .ensure_instance(ProviderKind::GitHub, "gh", "https://api.github.com")
            .unwrap();
        let gitea = store
            .ensure_instance(ProviderKind::Gitea, "gitea", "https://gitea.example/api/v1")
            .unwrap();

        let alpha = store
            .upsert_repo(
                github,
                &filter_repo(FilterRepo {
                    full_name: "acme/alpha",
                    language: Some("Rust"),
                    description: Some("Fast search engine"),
                    stars: 100,
                    forks: 10,
                    archived: false,
                    fork: true,
                    updated_at: Some("2026-12-20T00:00:00Z"),
                }),
                "2026-12-21T00:00:00Z",
            )
            .unwrap();
        store
            .upsert_daily(alpha, "2026-11-01", &daily_values("2026-11-01", 80, 8))
            .unwrap();
        store
            .upsert_daily(alpha, "2026-12-21", &daily_values("2026-12-21", 100, 10))
            .unwrap();

        let beta = store
            .upsert_repo(
                github,
                &filter_repo(FilterRepo {
                    full_name: "acme/beta",
                    language: Some("Go"),
                    description: Some("Database tools"),
                    stars: 40,
                    forks: 3,
                    archived: true,
                    fork: false,
                    updated_at: Some("2026-12-10T00:00:00Z"),
                }),
                "2026-12-21T00:00:00Z",
            )
            .unwrap();
        store
            .upsert_daily(beta, "2026-11-01", &daily_values("2026-11-01", 50, 4))
            .unwrap();
        store
            .upsert_daily(beta, "2026-12-21", &daily_values("2026-12-21", 40, 3))
            .unwrap();

        let gamma = store
            .upsert_repo(
                gitea,
                &filter_repo(FilterRepo {
                    full_name: "other/gamma",
                    language: Some("Rusty"),
                    description: Some("Alpha plugin in Rusty"),
                    stars: 15,
                    forks: 1,
                    archived: false,
                    fork: false,
                    updated_at: Some("2026-12-25T00:00:00Z"),
                }),
                "2026-12-21T00:00:00Z",
            )
            .unwrap();
        store
            .upsert_daily(gamma, "2026-12-21", &daily_values("2026-12-21", 15, 1))
            .unwrap();

        store
            .upsert_repo(
                gitea,
                &filter_repo(FilterRepo {
                    full_name: "other/delta",
                    language: None,
                    description: None,
                    stars: 0,
                    forks: 0,
                    archived: false,
                    fork: false,
                    updated_at: None,
                }),
                "2026-12-21T00:00:00Z",
            )
            .unwrap();
        store
    }

    fn repo_names(repos: &[RepoSummary]) -> Vec<&str> {
        repos.iter().map(|repo| repo.full_name.as_str()).collect()
    }

    #[test]
    fn filters_by_query_provider_language_archived_and_thresholds() {
        let store = filter_fixture();

        let default_repos = store.list_repos().unwrap();
        let filtered_default = store
            .list_repos_filtered(&RepoListFilter::default())
            .unwrap();
        assert_eq!(repo_names(&default_repos), repo_names(&filtered_default));
        assert_eq!(
            repo_names(&default_repos),
            ["acme/alpha", "acme/beta", "other/gamma", "other/delta"]
        );
        assert!(default_repos[0].fork);
        assert!(!default_repos[0].archived);
        assert!(default_repos[1].archived);
        assert!(!default_repos[1].fork);

        let q = |value: &str| RepoListFilter {
            q: Some(value.into()),
            ..Default::default()
        };
        assert_eq!(
            repo_names(&store.list_repos_filtered(&q("ALPHA")).unwrap()),
            ["acme/alpha", "other/gamma"]
        );
        assert_eq!(
            repo_names(&store.list_repos_filtered(&q("SEARCH")).unwrap()),
            ["acme/alpha"]
        );
        assert!(store.list_repos_filtered(&q("%")).unwrap().is_empty());
        assert!(store
            .list_repos_filtered(&q("' OR 1=1 --"))
            .unwrap()
            .is_empty());

        let provider = |provider: ProviderKind| RepoListFilter {
            provider: Some(provider),
            ..Default::default()
        };
        assert_eq!(
            repo_names(
                &store
                    .list_repos_filtered(&provider(ProviderKind::Gitea))
                    .unwrap()
            ),
            ["other/gamma", "other/delta"]
        );
        assert!(store
            .list_repos_filtered(&provider(ProviderKind::Forgejo))
            .unwrap()
            .is_empty());

        let language = |value: &str| RepoListFilter {
            language: Some(value.into()),
            ..Default::default()
        };
        assert_eq!(
            repo_names(&store.list_repos_filtered(&language("rust")).unwrap()),
            ["acme/alpha"]
        );
        assert_eq!(
            repo_names(&store.list_repos_filtered(&language("RUSTY")).unwrap()),
            ["other/gamma"]
        );
        assert!(store
            .list_repos_filtered(&language("rus"))
            .unwrap()
            .is_empty());

        let min_stars = store
            .list_repos_filtered(&RepoListFilter {
                min_stars: Some(40),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(repo_names(&min_stars), ["acme/alpha", "acme/beta"]);

        let min_forks = store
            .list_repos_filtered(&RepoListFilter {
                min_forks: Some(3),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(repo_names(&min_forks), ["acme/alpha", "acme/beta"]);

        let archived = store
            .list_repos_filtered(&RepoListFilter {
                archived: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(repo_names(&archived), ["acme/beta"]);

        let active = store
            .list_repos_filtered(&RepoListFilter {
                archived: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            repo_names(&active),
            ["acme/alpha", "other/gamma", "other/delta"]
        );

        let combined = store
            .list_repos_filtered(&RepoListFilter {
                q: Some("acme".into()),
                provider: Some(ProviderKind::GitHub),
                language: Some("go".into()),
                min_stars: Some(30),
                min_forks: Some(2),
                archived: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(repo_names(&combined), ["acme/beta"]);
    }

    #[test]
    fn sorts_by_name_stars_forks_delta_updated_and_applies_limits() {
        let store = filter_fixture();

        let sorted = |sort: RepoSort, order: SortOrder| {
            store
                .list_repos_filtered(&RepoListFilter {
                    sort,
                    order,
                    ..Default::default()
                })
                .unwrap()
        };

        assert_eq!(
            repo_names(&sorted(RepoSort::Name, SortOrder::Asc)),
            ["acme/alpha", "acme/beta", "other/delta", "other/gamma"]
        );
        assert_eq!(
            repo_names(&sorted(RepoSort::Name, SortOrder::Desc)),
            ["other/gamma", "other/delta", "acme/beta", "acme/alpha"]
        );
        assert_eq!(
            repo_names(&sorted(RepoSort::Stars, SortOrder::Desc)),
            ["acme/alpha", "acme/beta", "other/gamma", "other/delta"]
        );
        assert_eq!(
            repo_names(&sorted(RepoSort::Stars, SortOrder::Asc)),
            ["other/gamma", "acme/beta", "acme/alpha", "other/delta"]
        );
        assert_eq!(
            repo_names(&sorted(RepoSort::Forks, SortOrder::Desc)),
            ["acme/alpha", "acme/beta", "other/gamma", "other/delta"]
        );
        assert_eq!(
            repo_names(&sorted(RepoSort::Updated, SortOrder::Desc)),
            ["other/gamma", "acme/alpha", "acme/beta", "other/delta"]
        );
        assert_eq!(
            repo_names(&sorted(RepoSort::Updated, SortOrder::Asc)),
            ["acme/beta", "acme/alpha", "other/gamma", "other/delta"]
        );

        let delta_desc = sorted(RepoSort::Delta, SortOrder::Desc);
        assert_eq!(
            repo_names(&delta_desc),
            ["acme/alpha", "acme/beta", "other/delta", "other/gamma"]
        );
        assert_eq!(delta_desc[0].stars_30d_delta, Some(20));
        assert_eq!(delta_desc[1].stars_30d_delta, Some(-10));
        assert_eq!(delta_desc[2].stars_30d_delta, None);
        assert_eq!(delta_desc[3].stars_30d_delta, None);

        let delta_asc = sorted(RepoSort::Delta, SortOrder::Asc);
        assert_eq!(
            repo_names(&delta_asc),
            ["acme/beta", "acme/alpha", "other/delta", "other/gamma"]
        );

        let limited = store
            .list_repos_filtered(&RepoListFilter {
                sort: RepoSort::Stars,
                order: SortOrder::Desc,
                limit: Some(2),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(repo_names(&limited), ["acme/alpha", "acme/beta"]);

        let filtered_limited = store
            .list_repos_filtered(&RepoListFilter {
                q: Some("acme".into()),
                sort: RepoSort::Name,
                order: SortOrder::Asc,
                limit: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(repo_names(&filtered_limited), ["acme/alpha"]);

        for invalid in [0, 501] {
            let result = store.list_repos_filtered(&RepoListFilter {
                limit: Some(invalid),
                ..Default::default()
            });
            assert!(result.is_err(), "limit {invalid} should be rejected");
        }
    }

    #[allow(dead_code)]
    fn _traffic_data_type_check(_: TrafficData) {}
}
