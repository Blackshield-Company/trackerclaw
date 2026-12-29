use crate::store::{Entry, Store};
use anyhow::Result;
use std::path::Path;

pub async fn send_webhook(db: &str, entry: &Entry) -> Result<()> {
    let store = Store::open(Path::new(db))?;
    if let Some((url, enabled, headers)) = store.get_webhook()? {
        if !enabled {
            return Ok(());
        }

        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()?;
        let mut req = client.post(&url).json(&entry);

        if let Some(h) = headers {
            for line in h.lines() {
                if let Some((key, value)) = line.split_once(':') {
                    req = req.header(key.trim(), value.trim());
                }
            }
        }

        req.send().await?;
    }
    Ok(())
}

pub fn set_webhook(db: &str, url: &str, enabled: bool, headers: Option<&str>) -> Result<()> {
    let store = Store::open(Path::new(db))?;
    store.set_webhook(url, enabled, headers)?;
    println!("Webhook configured: {}", url);
    Ok(())
}

pub fn show_webhook(db: &str) -> Result<()> {
    let store = Store::open(Path::new(db))?;
    match store.get_webhook()? {
        Some((url, enabled, _)) => {
            let status = if enabled { "enabled" } else { "disabled" };
            println!("Webhook URL: {} ({})", url, status);
        }
        None => println!("No webhook configured."),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDb(PathBuf);

    impl TestDb {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "trackerclaw_webhook_test_{}_{}.db",
                std::process::id(),
                n
            ));
            Self(path)
        }

        fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }
    }

    impl Drop for TestDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(self.0.with_extension("db-wal"));
            let _ = std::fs::remove_file(self.0.with_extension("db-shm"));
        }
    }

    fn entry() -> Entry {
        Entry {
            id: 1,
            name: "task".to_string(),
            tags: None,
            project_id: None,
            user_id: Some(1),
            started_at: "2026-06-01T10:00:00+00:00".to_string(),
            ended_at: Some("2026-06-01T11:00:00+00:00".to_string()),
            duration_seconds: Some(3600),
        }
    }

    #[tokio::test]
    async fn webhook_round_trip_and_offline_no_op_paths() {
        let db = TestDb::new();
        Store::open(Path::new(db.path())).unwrap();

        send_webhook(db.path(), &entry()).await.unwrap();
        set_webhook(
            db.path(),
            "not a valid URL",
            false,
            Some("Authorization: Bearer token\nX-Mode: test"),
        )
        .unwrap();

        let store = Store::open(Path::new(db.path())).unwrap();
        assert_eq!(
            store.get_webhook().unwrap(),
            Some((
                "not a valid URL".to_string(),
                false,
                Some("Authorization: Bearer token\nX-Mode: test".to_string())
            ))
        );
        drop(store);
        send_webhook(db.path(), &entry()).await.unwrap();

        set_webhook(db.path(), "https://example.invalid/hook", true, None).unwrap();
        let store = Store::open(Path::new(db.path())).unwrap();
        assert_eq!(
            store.get_webhook().unwrap(),
            Some(("https://example.invalid/hook".to_string(), true, None))
        );
    }
}
