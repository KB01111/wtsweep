use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git failed to spawn");
    assert!(
        out.status.success(),
        "git {:?} in {} failed:\nstdout: {}\nstderr: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn wtsweep_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wtsweep")
}

#[test]
fn end_to_end_tiers_and_secret_guarded_checkpoint() {
    let tmp = TempDir::new().unwrap();
    let bare = tmp.path().join("remote.git");
    let main_repo = tmp.path().join("main-repo");
    let wt_root = tmp.path().join("worktrees");
    fs::create_dir_all(&bare).unwrap();
    fs::create_dir_all(&main_repo).unwrap();
    fs::create_dir_all(&wt_root).unwrap();

    // 1. Setup bare remote + main repo with initial commit
    git(&bare, &["init", "--bare"]);
    git(&main_repo, &["init"]);
    git(&main_repo, &["config", "user.email", "test@example.com"]);
    git(&main_repo, &["config", "user.name", "Test User"]);
    fs::write(main_repo.join("README.md"), "# hello\n").unwrap();
    git(&main_repo, &["add", "."]);
    git(&main_repo, &["commit", "-m", "initial"]);
    git(&main_repo, &["branch", "-M", "main"]);
    git(&main_repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&main_repo, &["push", "-u", "origin", "main"]);

    // 2. Create 3 linked worktrees:
    //    - wt-clean: synced to origin/main -> Tier 1 SafeToRemove
    //    - wt-dirty: modified file + .env secret + target/ build dir -> Tier 2 StripArtifacts & Tier 3 Checkpoint
    //    - wt-locked: synced, but locked -> Protected
    let wt_clean = wt_root.join("wt-clean");
    let wt_dirty = wt_root.join("wt-dirty");
    let wt_locked = wt_root.join("wt-locked");

    git(&main_repo, &["worktree", "add", "-b", "feat/clean", wt_clean.to_str().unwrap(), "origin/main"]);
    git(&main_repo, &["worktree", "add", "-b", "feat/dirty", wt_dirty.to_str().unwrap(), "origin/main"]);
    git(&main_repo, &["worktree", "add", "-b", "feat/locked", wt_locked.to_str().unwrap(), "origin/main"]);
    git(&main_repo, &["worktree", "lock", wt_locked.to_str().unwrap()]);

    // Populate wt-dirty with a real edit, a secret .env, and a regenerable target/ dir
    fs::write(wt_dirty.join("README.md"), "# hello modified\n").unwrap();
    fs::write(wt_dirty.join(".env"), "API_KEY=super-secret\n").unwrap();
    fs::create_dir_all(wt_dirty.join("target")).unwrap();
    fs::write(wt_dirty.join("target").join("fake.rlib"), vec![0u8; 4096]).unwrap();

    // 3. Scan JSON
    let scan_out = Command::new(wtsweep_bin())
        .args(["--json", "scan", "--root", wt_root.to_str().unwrap(), "--stale", "0d", "--artifact-stale", "0d"])
        .output()
        .unwrap();
    assert!(scan_out.status.success(), "{}", String::from_utf8_lossy(&scan_out.stderr));
    let scan_json: serde_json::Value = serde_json::from_slice(&scan_out.stdout).unwrap();
    assert_eq!(scan_json["tier1_count"], 1);
    assert_eq!(scan_json["tier2_count"], 1);
    assert_eq!(scan_json["protected_count"], 1);

    // 4. Clean --apply: should remove wt-clean, strip wt-dirty/target (keeping README.md), and keep wt-locked
    let clean_out = Command::new(wtsweep_bin())
        .args(["--json", "clean", "--root", wt_root.to_str().unwrap(), "--stale", "0d", "--artifact-stale", "0d", "--apply"])
        .output()
        .unwrap();
    assert!(clean_out.status.success(), "{}", String::from_utf8_lossy(&clean_out.stderr));
    assert!(!wt_clean.exists(), "wt-clean should have been removed");
    assert!(wt_locked.exists(), "wt-locked must remain protected");
    assert!(wt_dirty.exists(), "wt-dirty must remain intact");
    assert!(!wt_dirty.join("target").exists(), "wt-dirty/target should have been stripped");
    assert_eq!(fs::read_to_string(wt_dirty.join("README.md")).unwrap(), "# hello modified\n");

    // 5. Checkpoint --apply: creates local refs/wip/wtsweep/*, skips .env, does not touch HEAD
    let head_before = Command::new("git")
        .args(["-C", wt_dirty.to_str().unwrap(), "rev-parse", "HEAD"])
        .output()
        .unwrap();
    let ckpt_out = Command::new(wtsweep_bin())
        .args(["--json", "checkpoint", "--root", wt_root.to_str().unwrap(), "--stale", "0d", "--apply"])
        .output()
        .unwrap();
    assert!(ckpt_out.status.success(), "{}", String::from_utf8_lossy(&ckpt_out.stderr));
    let ckpt_json: serde_json::Value = serde_json::from_slice(&ckpt_out.stdout).unwrap();
    let detail = ckpt_json[0]["detail"].as_str().unwrap();
    assert!(detail.contains("refs/wip/wtsweep/"), "expected wip ref in {detail}");
    assert!(detail.contains("secrets=1"), "expected .env to be skipped: {detail}");

    let head_after = Command::new("git")
        .args(["-C", wt_dirty.to_str().unwrap(), "rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert_eq!(head_before.stdout, head_after.stdout, "HEAD must not move on checkpoint");
}
