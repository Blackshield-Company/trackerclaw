use crate::store::Store;
use crate::time_parse::{default_sync_window, parse_date};
use anyhow::{bail, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use chrono::{DateTime, Utc};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Serialize, Deserialize)]
pub struct TogglEntry {
    pub description: String,
    pub start: String,
    pub duration: i64,
    pub tags: Vec<String>,
}

pub struct TogglClient {
    api_token: String,
    client: reqwest::Client,
}

impl TogglClient {
    pub fn new(api_token: String) -> Self {
        Self {
            api_token,
            client: reqwest::Client::new(),
        }
    }

    pub async fn get_time_entries(
        &self,
        start_date: &str,
        end_date: &str,
    ) -> Result<Vec<TogglEntry>> {
        let auth = format!("{}:api_token", self.api_token);
        let encoded = BASE64.encode(&auth);
        let url = format!(
            "https://api.track.toggl.com/api/v9/me/time_entries?start_date={}&end_date={}",
            start_date, end_date
        );
        let resp = self
            .client
            .get(&url)
            .header(AUTHORIZATION, format!("Basic {}", encoded))
            .header(CONTENT_TYPE, "application/json")
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("Toggl API error: {}", resp.status());
        }
        let entries: Vec<TogglEntry> = resp.json().await?;
        Ok(entries)
    }

    pub async fn create_time_entry(&self, entry: &TogglEntry, workspace_id: i64) -> Result<()> {
        let auth = format!("{}:api_token", self.api_token);
        let encoded = BASE64.encode(&auth);
        let url = format!(
            "https://api.track.toggl.com/api/v9/workspaces/{}/time_entries",
            workspace_id
        );
        let resp = self
            .client
            .post(&url)
            .header(AUTHORIZATION, format!("Basic {}", encoded))
            .header(CONTENT_TYPE, "application/json")
            .json(&json!({
                "description": entry.description,
                "start": entry.start,
                "duration": entry.duration,
                "tags": entry.tags,
                "created_with": "trackerclaw"
            }))
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("Toggl API error: {}", resp.status());
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClockifyEntry {
    pub description: String,
    pub start: String,
    pub end: String,
    pub project_id: Option<String>,
    pub tag_ids: Vec<String>,
}

pub struct ClockifyClient {
    api_key: String,
    workspace_id: String,
    client: reqwest::Client,
}

impl ClockifyClient {
    pub fn new(api_key: String, workspace_id: String) -> Self {
        Self {
            api_key,
            workspace_id,
            client: reqwest::Client::new(),
        }
    }

    pub async fn get_time_entries(&self, start: &str, end: &str) -> Result<Vec<ClockifyEntry>> {
        let url = format!(
            "https://api.clockify.me/api/v1/workspaces/{}/user/me/time-entries?start={}&end={}&page-size=5000",
            self.workspace_id, start, end
        );
        let resp = self
            .client
            .get(&url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("Clockify API error: {}", resp.status());
        }
        let entries: Vec<ClockifyEntry> = resp.json().await?;
        Ok(entries)
    }

    pub async fn get_projects(&self) -> Result<Vec<(String, String)>> {
        let url = format!(
            "https://api.clockify.me/api/v1/workspaces/{}/projects",
            self.workspace_id
        );
        let resp = self
            .client
            .get(&url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("Clockify API error: {}", resp.status());
        }
        let projects: Vec<serde_json::Value> = resp.json().await?;
        let result = projects
            .iter()
            .filter_map(|p| {
                let id = p.get("id")?.as_str()?;
                let name = p.get("name")?.as_str()?;
                Some((id.to_string(), name.to_string()))
            })
            .collect();
        Ok(result)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ImportKey {
    description: String,
    started_at: String,
    ended_at: Option<String>,
    duration_seconds: Option<i64>,
    tags: Option<String>,
    project_id: Option<i64>,
    user_id: Option<i64>,
}

impl ImportKey {
    fn new(
        description: &str,
        started: &DateTime<Utc>,
        ended: &DateTime<Utc>,
        duration: i64,
        tags: Option<String>,
        project_id: Option<i64>,
        user_id: i64,
    ) -> Self {
        Self {
            description: description.to_string(),
            started_at: started.to_rfc3339(),
            ended_at: Some(ended.to_rfc3339()),
            duration_seconds: Some(duration.max(0)),
            tags,
            project_id,
            user_id: Some(user_id),
        }
    }
}

fn load_existing_keys(
    store: &Store,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<HashSet<ImportKey>> {
    let entries = store.entries_for_date_range(start, end)?;
    Ok(entries
        .into_iter()
        .map(|e| ImportKey {
            description: e.name,
            started_at: e.started_at,
            ended_at: e.ended_at,
            duration_seconds: e.duration_seconds,
            tags: e.tags,
            project_id: e.project_id,
            user_id: e.user_id,
        })
        .collect())
}

fn claim_import_key(existing: &mut HashSet<ImportKey>, key: ImportKey) -> bool {
    existing.insert(key)
}

fn import_toggl_entry(
    store: &Store,
    existing: &mut HashSet<ImportKey>,
    e: &TogglEntry,
    user_id: i64,
) -> Result<bool> {
    let started = DateTime::parse_from_rfc3339(&e.start)?.with_timezone(&Utc);
    let ended = started + chrono::Duration::seconds(e.duration);
    let duration = e.duration.max(0);
    let tags = if e.tags.is_empty() {
        None
    } else {
        Some(e.tags.join(","))
    };
    let key = ImportKey::new(
        &e.description,
        &started,
        &ended,
        duration,
        tags.clone(),
        None,
        user_id,
    );

    if !claim_import_key(existing, key) {
        return Ok(false);
    }

    store.insert_completed_entry(
        &e.description,
        tags.as_deref(),
        None,
        started,
        ended,
        duration,
        user_id,
    )?;
    Ok(true)
}

pub async fn import_toggl(db: &str, api_token: &str, start: &str, end: &str) -> Result<()> {
    let start_dt = parse_date(start)?;
    let end_dt = parse_date(end)?;
    let (user_id, _, _) = crate::auth::resolve_current_user(db, None)?;
    let client = TogglClient::new(api_token.to_string());
    let entries = client
        .get_time_entries(&start_dt.to_rfc3339(), &end_dt.to_rfc3339())
        .await?;

    let store = Store::open(Path::new(db))?;
    let mut existing = load_existing_keys(&store, start_dt, end_dt)?;

    let mut imported = 0;
    let mut skipped = 0;
    for e in entries {
        if import_toggl_entry(&store, &mut existing, &e, user_id)? {
            imported += 1;
        } else {
            skipped += 1;
        }
    }

    println!(
        "Toggl import complete: fetched {}, imported {}, skipped {} duplicates.",
        imported + skipped,
        imported,
        skipped
    );
    Ok(())
}

pub async fn export_toggl(
    db: &str,
    api_token: &str,
    workspace_id: i64,
    start: Option<&str>,
    end: Option<&str>,
) -> Result<()> {
    let (start_dt, end_dt) = match (start, end) {
        (Some(s), Some(e)) => (parse_date(s)?, parse_date(e)?),
        _ => default_sync_window(7),
    };

    let store = Store::open(Path::new(db))?;
    let entries = store.entries_for_date_range(start_dt, end_dt)?;

    let client = TogglClient::new(api_token.to_string());
    let mut exported = 0;
    for e in entries {
        let started = e.started_at;
        let duration = e.duration_seconds.unwrap_or(0);
        let tags: Vec<String> = e
            .tags
            .as_deref()
            .unwrap_or("")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let toggl_entry = TogglEntry {
            description: e.name,
            start: started,
            duration,
            tags,
        };
        client.create_time_entry(&toggl_entry, workspace_id).await?;
        exported += 1;
    }

    println!(
        "Exported {} entries to Toggl workspace {}.",
        exported, workspace_id
    );
    Ok(())
}

fn import_clockify_entry(
    store: &Store,
    existing: &mut HashSet<ImportKey>,
    e: &ClockifyEntry,
    project_map: &HashMap<String, String>,
    user_id: i64,
) -> Result<bool> {
    let started = DateTime::parse_from_rfc3339(&e.start)?.with_timezone(&Utc);
    let ended = DateTime::parse_from_rfc3339(&e.end)?.with_timezone(&Utc);
    let duration = (ended - started).num_seconds().max(0);

    let mut tags: Vec<String> = Vec::new();
    if let Some(pid) = &e.project_id {
        if let Some(name) = project_map.get(pid) {
            tags.push(name.clone());
        }
    }
    for tid in &e.tag_ids {
        tags.push(tid.clone());
    }
    let tags = if tags.is_empty() {
        None
    } else {
        Some(tags.join(","))
    };
    let key = ImportKey::new(
        &e.description,
        &started,
        &ended,
        duration,
        tags.clone(),
        None,
        user_id,
    );

    if !claim_import_key(existing, key) {
        return Ok(false);
    }

    store.insert_completed_entry(
        &e.description,
        tags.as_deref(),
        None,
        started,
        ended,
        duration,
        user_id,
    )?;
    Ok(true)
}

pub async fn import_clockify(
    db: &str,
    api_key: &str,
    workspace_id: &str,
    start: &str,
    end: &str,
) -> Result<()> {
    let start_dt = parse_date(start)?;
    let end_dt = parse_date(end)?;
    let (user_id, _, _) = crate::auth::resolve_current_user(db, None)?;
    let client = ClockifyClient::new(api_key.to_string(), workspace_id.to_string());

    let projects = client.get_projects().await?;
    let project_map: HashMap<String, String> = projects.into_iter().collect();

    let entries = client
        .get_time_entries(&start_dt.to_rfc3339(), &end_dt.to_rfc3339())
        .await?;

    let store = Store::open(Path::new(db))?;
    let mut existing = load_existing_keys(&store, start_dt, end_dt)?;

    let mut imported = 0;
    let mut skipped = 0;
    for e in entries {
        if import_clockify_entry(&store, &mut existing, &e, &project_map, user_id)? {
            imported += 1;
        } else {
            skipped += 1;
        }
    }

    println!(
        "Clockify import complete: fetched {}, imported {}, skipped {} duplicates.",
        imported + skipped,
        imported,
        skipped
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_db() -> std::path::PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "trackerclaw_int_test_{}_{}.db",
            std::process::id(),
            n
        ))
    }

    fn clean_db(db: &std::path::Path) {
        let _ = std::fs::remove_file(db);
        let _ = std::fs::remove_file(db.with_extension("db-wal"));
        let _ = std::fs::remove_file(db.with_extension("db-shm"));
    }

    fn test_time(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn test_range() -> (DateTime<Utc>, DateTime<Utc>) {
        (
            test_time("2026-06-01T00:00:00Z"),
            test_time("2026-06-02T00:00:00Z"),
        )
    }

    fn seed_entry(
        store: &Store,
        description: &str,
        ended: &str,
        duration: i64,
        tags: Option<&str>,
        project_id: Option<i64>,
        user_id: i64,
    ) {
        store
            .insert_completed_entry(
                description,
                tags,
                project_id,
                test_time("2026-06-01T10:00:00Z"),
                test_time(ended),
                duration,
                user_id,
            )
            .unwrap();
    }

    fn toggl_entry(description: &str, duration: i64, tags: &[&str]) -> TogglEntry {
        TogglEntry {
            description: description.to_string(),
            start: "2026-06-01T10:00:00Z".to_string(),
            duration,
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
        }
    }

    fn clockify_entry(description: &str, ended: &str, tags: &[&str]) -> ClockifyEntry {
        ClockifyEntry {
            description: description.to_string(),
            start: "2026-06-01T10:00:00Z".to_string(),
            end: ended.to_string(),
            project_id: Some("p1".to_string()),
            tag_ids: tags.iter().map(|tag| tag.to_string()).collect(),
        }
    }

    fn project_map() -> HashMap<String, String> {
        HashMap::from([("p1".to_string(), "Project".to_string())])
    }

    #[test]
    fn toggl_entry_deserializes_api_shape() {
        let json = r#"{"description":"Fix bug","start":"2026-06-01T10:00:00+00:00","duration":3600,"tags":["rust","backend"]}"#;
        let e: TogglEntry = serde_json::from_str(json).unwrap();
        assert_eq!(e.description, "Fix bug");
        assert_eq!(e.duration, 3600);
        assert_eq!(e.tags, vec!["rust", "backend"]);
    }

    #[test]
    fn clockify_entry_deserializes_api_shape() {
        let json = r#"{"description":"Design","start":"2026-06-01T10:00:00Z","end":"2026-06-01T11:30:00Z","projectId":"abc123","tagIds":["t1"]}"#;
        let e: ClockifyEntry = serde_json::from_str(json).unwrap();
        assert_eq!(e.description, "Design");
        assert_eq!(e.project_id.as_deref(), Some("abc123"));
    }

    #[test]
    fn import_keys_compare_all_meaningful_fields() {
        let started = test_time("2026-06-01T10:00:00Z");
        let ended = test_time("2026-06-01T11:00:00Z");
        let base = ImportKey::new(
            "entry",
            &started,
            &ended,
            3600,
            Some("rust".to_string()),
            None,
            1,
        );
        let changed = [
            ImportKey {
                duration_seconds: Some(1800),
                ..base.clone()
            },
            ImportKey {
                ended_at: Some(test_time("2026-06-01T10:30:00Z").to_rfc3339()),
                ..base.clone()
            },
            ImportKey {
                tags: Some("other".to_string()),
                ..base.clone()
            },
            ImportKey {
                project_id: Some(7),
                ..base.clone()
            },
            ImportKey {
                user_id: Some(2),
                ..base.clone()
            },
        ];
        let mut existing = HashSet::new();

        assert!(claim_import_key(&mut existing, base.clone()));
        assert!(!claim_import_key(&mut existing, base));
        for key in changed {
            assert!(
                claim_import_key(&mut existing, key.clone()),
                "entry differing only in a meaningful field was rejected: {key:?}"
            );
        }
        assert_eq!(existing.len(), 6);
    }

    #[test]
    fn toggl_import_deduplicates_using_all_stored_fields() {
        let db = temp_db();
        clean_db(&db);
        let store = Store::open(&db).unwrap();
        seed_entry(
            &store,
            "exact",
            "2026-06-01T11:00:00Z",
            3600,
            Some("rust"),
            None,
            1,
        );
        seed_entry(
            &store,
            "duration",
            "2026-06-01T11:00:00Z",
            1800,
            Some("rust"),
            None,
            1,
        );
        seed_entry(
            &store,
            "end",
            "2026-06-01T10:30:00Z",
            3600,
            Some("rust"),
            None,
            1,
        );
        seed_entry(
            &store,
            "tags",
            "2026-06-01T11:00:00Z",
            3600,
            Some("other"),
            None,
            1,
        );
        seed_entry(
            &store,
            "project",
            "2026-06-01T11:00:00Z",
            3600,
            Some("rust"),
            Some(7),
            1,
        );
        seed_entry(
            &store,
            "user",
            "2026-06-01T11:00:00Z",
            3600,
            Some("rust"),
            None,
            2,
        );
        let (start, end) = test_range();
        let mut existing = load_existing_keys(&store, start, end).unwrap();

        assert!(!import_toggl_entry(
            &store,
            &mut existing,
            &toggl_entry("exact", 3600, &["rust"]),
            1,
        )
        .unwrap());
        for description in ["duration", "end", "tags", "project", "user"] {
            assert!(
                import_toggl_entry(
                    &store,
                    &mut existing,
                    &toggl_entry(description, 3600, &["rust"]),
                    1,
                )
                .unwrap(),
                "Toggl skipped an existing entry with a different {description}"
            );
        }

        let batch_exact = toggl_entry("batch exact", 3600, &["rust"]);
        assert!(import_toggl_entry(&store, &mut existing, &batch_exact, 1).unwrap());
        assert!(!import_toggl_entry(&store, &mut existing, &batch_exact, 1).unwrap());
        for (first, second) in [
            (
                toggl_entry("batch duration", 1800, &["rust"]),
                toggl_entry("batch duration", 3600, &["rust"]),
            ),
            (
                toggl_entry("batch tags", 3600, &["other"]),
                toggl_entry("batch tags", 3600, &["rust"]),
            ),
        ] {
            assert!(import_toggl_entry(&store, &mut existing, &first, 1).unwrap());
            assert!(import_toggl_entry(&store, &mut existing, &second, 1).unwrap());
        }

        assert_eq!(store.entries_for_date_range(start, end).unwrap().len(), 16);
        drop(store);
        clean_db(&db);
    }

    #[test]
    fn clockify_import_deduplicates_using_all_stored_fields() {
        let db = temp_db();
        clean_db(&db);
        let store = Store::open(&db).unwrap();
        seed_entry(
            &store,
            "exact",
            "2026-06-01T11:00:00Z",
            3600,
            Some("Project,t1"),
            None,
            1,
        );
        seed_entry(
            &store,
            "duration",
            "2026-06-01T11:00:00Z",
            1800,
            Some("Project,t1"),
            None,
            1,
        );
        seed_entry(
            &store,
            "end",
            "2026-06-01T10:30:00Z",
            3600,
            Some("Project,t1"),
            None,
            1,
        );
        seed_entry(
            &store,
            "tags",
            "2026-06-01T11:00:00Z",
            3600,
            Some("Project,other"),
            None,
            1,
        );
        seed_entry(
            &store,
            "project",
            "2026-06-01T11:00:00Z",
            3600,
            Some("Project,t1"),
            Some(7),
            1,
        );
        seed_entry(
            &store,
            "user",
            "2026-06-01T11:00:00Z",
            3600,
            Some("Project,t1"),
            None,
            2,
        );
        let (start, end) = test_range();
        let mut existing = load_existing_keys(&store, start, end).unwrap();
        let projects = project_map();

        assert!(!import_clockify_entry(
            &store,
            &mut existing,
            &clockify_entry("exact", "2026-06-01T11:00:00Z", &["t1"]),
            &projects,
            1,
        )
        .unwrap());
        for description in ["duration", "end", "tags", "project", "user"] {
            assert!(
                import_clockify_entry(
                    &store,
                    &mut existing,
                    &clockify_entry(description, "2026-06-01T11:00:00Z", &["t1"]),
                    &projects,
                    1,
                )
                .unwrap(),
                "Clockify skipped an existing entry with a different {description}"
            );
        }

        let batch_exact = clockify_entry("batch exact", "2026-06-01T11:00:00Z", &["t1"]);
        assert!(import_clockify_entry(&store, &mut existing, &batch_exact, &projects, 1).unwrap());
        assert!(!import_clockify_entry(&store, &mut existing, &batch_exact, &projects, 1).unwrap());
        for (first, second) in [
            (
                clockify_entry("batch duration", "2026-06-01T10:30:00Z", &["t1"]),
                clockify_entry("batch duration", "2026-06-01T11:00:00Z", &["t1"]),
            ),
            (
                clockify_entry("batch tags", "2026-06-01T11:00:00Z", &["other"]),
                clockify_entry("batch tags", "2026-06-01T11:00:00Z", &["t1"]),
            ),
        ] {
            assert!(import_clockify_entry(&store, &mut existing, &first, &projects, 1).unwrap());
            assert!(import_clockify_entry(&store, &mut existing, &second, &projects, 1).unwrap());
        }

        assert_eq!(store.entries_for_date_range(start, end).unwrap().len(), 16);
        drop(store);
        clean_db(&db);
    }
}
