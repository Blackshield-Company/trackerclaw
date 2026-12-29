use crate::store::Store;
use anyhow::{bail, Result};
use std::path::Path;

pub fn user_file_path() -> String {
    shellexpand::tilde("~/.config/trackerclaw/.user").to_string()
}

pub fn current_user_name() -> String {
    let path = user_file_path();
    std::fs::read_to_string(&path)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "default".to_string())
}

pub fn set_current_user(name: &str) -> Result<()> {
    let path = user_file_path();
    if let Some(parent) = Path::new(&path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, name)?;
    Ok(())
}

pub fn resolve_current_user(
    db: &str,
    override_user: Option<&str>,
) -> Result<(i64, String, String)> {
    let name = override_user
        .map(|s| s.to_string())
        .unwrap_or_else(current_user_name);
    let store = Store::open(Path::new(db))?;
    match store.get_user(&name)? {
        Some((id, _, role)) => Ok((id, name, role)),
        None => bail!(
            "User '{}' not found. Add them with 'trackerclaw team add {}'",
            name,
            name
        ),
    }
}

pub fn ensure_default_user(db: &str) -> Result<()> {
    if let Some(parent) = Path::new(db).parent() {
        std::fs::create_dir_all(parent)?;
    }
    let store = Store::open(Path::new(db))?;
    if store.list_users()?.is_empty() {
        store.add_user("default", "admin")?;
    }
    Ok(())
}

pub fn require_admin(role: &str) -> Result<()> {
    if role != "admin" {
        bail!("Admin role required.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "trackerclaw_auth_test_{}_{}",
                std::process::id(),
                n
            ));
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }

        fn db(&self) -> PathBuf {
            self.0.join("nested").join("tracker.db")
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn ensure_default_user_creates_parents_and_is_idempotent() {
        let dir = TestDir::new();
        let db = dir.db();
        let db = db.to_str().unwrap();

        ensure_default_user(db).unwrap();
        ensure_default_user(db).unwrap();

        let store = Store::open(Path::new(db)).unwrap();
        assert_eq!(
            store.list_users().unwrap(),
            vec![(1, "default".to_string(), "admin".to_string())]
        );
    }

    #[test]
    fn resolve_current_user_uses_override_and_rejects_unknown_users() {
        let dir = TestDir::new();
        let db = dir.db();
        let db = db.to_str().unwrap();
        ensure_default_user(db).unwrap();
        let alice_id = {
            let store = Store::open(Path::new(db)).unwrap();
            store.add_user("alice", "member").unwrap()
        };

        assert_eq!(
            resolve_current_user(db, Some("alice")).unwrap(),
            (alice_id, "alice".to_string(), "member".to_string())
        );
        let error = resolve_current_user(db, Some("missing"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("User 'missing' not found"));
        assert!(error.contains("trackerclaw team add missing"));
    }

    #[test]
    fn admin_check_rejects_non_admin_roles() {
        assert!(require_admin("admin").is_ok());
        for role in ["member", "Admin", ""] {
            assert_eq!(
                require_admin(role).unwrap_err().to_string(),
                "Admin role required."
            );
        }
    }
}
