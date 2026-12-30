use super::*;

#[test]
fn acquire_takeover_lock_serializes_access_and_releases_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let guard = acquire_takeover_lock(dir.path()).unwrap();
    // Second non-blocking exclusive lock on the same file must report contention.
    let lock_path = dir.path().join("locks").join("supervise-takeover.lock");
    let second = open_private_rw(&lock_path).unwrap();
    assert!(second.try_lock_exclusive().is_err());
    drop(guard);
    assert!(second.try_lock_exclusive().is_ok());
}

#[test]
fn prune_stale_logs_retains_latest_and_ten_newest_files() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..14 {
        let name = format!("start-mcp_2026-12-{:02}_00-00-00_UTC.log", i + 1);
        fs::write(dir.path().join(&name), b"log").unwrap();
    }
    let latest = "start-mcp_2026-12-14_00-00-00_UTC.log";
    fs::write(
        dir.path().join("start-mcp_2026-12-01_00-00-00_UTC.log.1"),
        b"old",
    )
    .unwrap();
    prune_stale_logs(dir.path(), latest).unwrap();
    assert!(dir.path().join(latest).exists());
    assert!(
        !dir.path()
            .join("start-mcp_2026-12-01_00-00-00_UTC.log")
            .exists()
    );
    assert!(
        !dir.path()
            .join("start-mcp_2026-12-01_00-00-00_UTC.log.1")
            .exists()
    );
    let remaining = fs::read_dir(dir.path()).unwrap().count();
    assert!(remaining <= MAX_RETAINED_LOGS + 1);
}

#[test]
fn create_private_new_refuses_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("once.log");
    drop(create_private_new(&path).unwrap());
    assert!(create_private_new(&path).is_err());
}

#[test]
fn prune_stale_logs_handles_missing_directory() {
    let dir = tempfile::tempdir().unwrap();
    prune_stale_logs(&dir.path().join("absent"), "latest.log").unwrap();
}
