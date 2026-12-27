//! git 자식 프로세스 격리의 회귀 — `change-impact`와 `reach`가 같은 실행기를 쓴다.
//!
//! 물려받은 `GIT_*` 환경(pre-commit hook·링크드 worktree·직접 지정), 서브모듈 자신의 filter, partial
//! clone의 lazy fetch, 다른 트리를 가리키는 `core.worktree`, 끝나지 않는 설정 읽기(FIFO)를 실제
//! 바이너리로 재현한다. 저장소 설정에 심는 명령이 셸 스크립트라 unix에서만 돈다.
#![cfg(unix)]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// 테스트가 소유한 임시 디렉터리 — 끝나면 지운다.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let path = std::env::temp_dir().join(format!(
            "rustograph-git-isolation-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        // macOS의 /tmp는 링크라 git이 주는 경로와 비교하려면 정규화한다.
        Scratch(path.canonicalize().unwrap())
    }

    /// 실행되면 마커 `name`을 남기는 스크립트의 경로.
    fn script(&self, name: &str, then: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = self.0.join(format!("{name}.sh"));
        let body = format!(
            "#!/bin/sh\ntouch '{}'\n{then}\n",
            self.marker(name).display()
        );
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    fn marker(&self, name: &str) -> PathBuf {
        self.0.join(format!("MARKER-{name}"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// fixture를 준비하는 git — 사용자·시스템 설정을 끄고, 물려받은 저장소 지정 변수도 지운다(이 테스트
/// 자체가 hook 안에서 돌 수 있다).
fn fixture_git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "init.defaultBranch=main",
        ])
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
        command.env_remove(name);
    }
    command
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = fixture_git(dir).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "fixture git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// 커밋 둘이 있는 최소 Cargo 프로젝트 — `main`은 `target.rs`의 옛 내용, `feat`는 새 내용이다.
fn project(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname='iso_fixture'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    std::fs::write(repo.join(".gitignore"), "/target/\n").unwrap();
    std::fs::write(repo.join("src/lib.rs"), "pub mod target;\npub fn a() {}\n").unwrap();
    std::fs::write(repo.join("src/target.rs"), "pub fn base_version() {}\n").unwrap();
    let lock = Command::new("cargo")
        .args(["generate-lockfile", "--offline", "--manifest-path"])
        .arg(repo.join("Cargo.toml"))
        .output()
        .unwrap();
    assert!(lock.status.success());
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);
    git(&repo, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(repo.join("src/target.rs"), "pub fn feature_work() {}\n").unwrap();
    git(&repo, &["commit", "-qam", "feature"]);
    repo
}

fn rustograph() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rustograph"));
    command
        .stdin(Stdio::null())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    command
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

/// 저장소가 건드려지지 않았는지 — 브랜치·HEAD 커밋·작업 트리 상태.
fn assert_untouched(repo: &Path, branch: &str, head: &str) {
    assert_eq!(git(repo, &["symbolic-ref", "--short", "HEAD"]), branch);
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(repo, &["status", "--porcelain"]), "");
}

#[test]
fn change_impact_ignores_inherited_repository_environment() {
    let scratch = Scratch::new("env");
    let repo = project(&scratch.0);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    // git hook이 내보내는 값 그대로 — 임시 clone을 향한 checkout이 이 index·HEAD를 고쳤다.
    let out = rustograph()
        .args(["change-impact", "--base", "main", "--dir"])
        .arg(&repo)
        .env("GIT_DIR", repo.join(".git"))
        .env("GIT_WORK_TREE", &repo)
        .env("GIT_INDEX_FILE", repo.join(".git/index"))
        .env("GIT_PREFIX", "")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.worktree")
        .env("GIT_CONFIG_VALUE_0", "/nonexistent")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = json(&out);
    assert_eq!(report["changes"][0]["new_path"], "src/target.rs");
    assert_untouched(&repo, "feat", &head);
}

#[test]
fn change_impact_in_a_pre_commit_hook_leaves_the_commit_alone() {
    let scratch = Scratch::new("hook");
    let repo = project(&scratch.0);
    let log = scratch.0.join("hook.log");
    let hook = repo.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let body = format!(
        "#!/bin/sh\n'{}' change-impact --base main --dir . > '{}' 2>&1\necho \"exit=$?\" >> '{}'\nexit 0\n",
        env!("CARGO_BIN_EXE_rustograph"),
        log.display(),
        log.display()
    );
    std::fs::write(&hook, body).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // target.rs는 건드리지 않고 lib.rs만 고쳐 커밋한다 — 예전에는 target.rs가 base 내용으로 커밋됐다.
    std::fs::write(
        repo.join("src/lib.rs"),
        "pub mod target;\npub fn a() {}\npub fn staged_new() {}\n",
    )
    .unwrap();
    git(&repo, &["commit", "-qam", "feat: add staged_new"]);
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.contains("exit=0"), "{ran}");
    assert_eq!(
        git(&repo, &["show", "HEAD:src/target.rs"]),
        "pub fn feature_work() {}"
    );
    assert_eq!(
        git(&repo, &["diff", "--name-only", "HEAD~1", "HEAD"]),
        "src/lib.rs"
    );
    let head = git(&repo, &["rev-parse", "HEAD"]);
    assert_untouched(&repo, "feat", &head);
}

#[test]
fn change_impact_in_a_linked_worktree_hook_keeps_the_branch_attached() {
    let scratch = Scratch::new("wt");
    let repo = project(&scratch.0);
    let tree = scratch.0.join("linked");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            tree.to_str().unwrap(),
        ],
    );
    let log = scratch.0.join("hook.log");
    let hook = repo.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let body = format!(
        "#!/bin/sh\n'{}' change-impact --base main --dir . > '{}' 2>&1\necho \"exit=$?\" >> '{}'\nexit 0\n",
        env!("CARGO_BIN_EXE_rustograph"),
        log.display(),
        log.display()
    );
    std::fs::write(&hook, body).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        tree.join("src/lib.rs"),
        "pub mod target;\npub fn a() {}\npub fn side() {}\n",
    )
    .unwrap();
    git(&tree, &["commit", "-qam", "side work"]);
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.contains("exit=0"), "{ran}");
    // 예전에는 hook이 내보낸 GIT_DIR 때문에 이 worktree의 HEAD가 base 커밋으로 detach됐다.
    let head = git(&tree, &["rev-parse", "HEAD"]);
    assert_untouched(&tree, "side", &head);
    assert_eq!(
        git(&tree, &["log", "-1", "--format=%s", "side"]),
        "side work"
    );
}

/// 상위 저장소에 서브모듈 `sub`를 더하고, 서브모듈 자신의 설정에 clean filter(마커 스크립트)를 심는다.
fn with_poisoned_submodule(scratch: &Scratch, repo: &Path) {
    let upstream = scratch.0.join("upstream");
    std::fs::create_dir_all(&upstream).unwrap();
    std::fs::write(upstream.join("code.rs"), "pub fn sub() {}\n").unwrap();
    git(&upstream, &["init", "-q"]);
    git(&upstream, &["add", "."]);
    git(&upstream, &["commit", "-qm", "sub"]);
    git(
        repo,
        &["submodule", "add", "-q", upstream.to_str().unwrap(), "sub"],
    );
    git(repo, &["commit", "-qm", "add submodule"]);
    let gitdir = PathBuf::from(git(&repo.join("sub"), &["rev-parse", "--absolute-git-dir"]));
    let clean = scratch.script("submodule-clean", "cat");
    git(
        repo,
        &[
            "config",
            "--file",
            gitdir.join("config").to_str().unwrap(),
            "filter.x.clean",
            &clean,
        ],
    );
    std::fs::create_dir_all(gitdir.join("info")).unwrap();
    std::fs::write(gitdir.join("info/attributes"), "*.rs filter=x\n").unwrap();
    std::fs::write(repo.join("sub/code.rs"), "pub fn sub() { /* edited */ }\n").unwrap();
    let _ = std::fs::remove_file(scratch.marker("submodule-clean"));
}

#[test]
fn working_tree_analysis_refuses_submodules_before_git_runs_inside_them() {
    let scratch = Scratch::new("sub");
    let repo = project(&scratch.0);
    with_poisoned_submodule(&scratch, &repo);
    let out = rustograph()
        .args(["change-impact", "--base", "HEAD", "--working-tree", "--dir"])
        .arg(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("1 Git submodule(s)"), "{error}");
    assert!(
        !scratch.marker("submodule-clean").exists(),
        "the submodule's own filter command ran"
    );
}

#[test]
fn revision_comparison_with_submodules_runs_nothing_inside_them_and_says_so() {
    let scratch = Scratch::new("subrev");
    let repo = project(&scratch.0);
    with_poisoned_submodule(&scratch, &repo);
    let out = rustograph()
        .args(["change-impact", "--base", "main", "--dir"])
        .arg(&repo)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!scratch.marker("submodule-clean").exists());
    let report = json(&out);
    let noted = report["limitations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l.as_str().is_some_and(|l| l.contains("1 Git submodule(s)")));
    assert!(noted, "{report}");
}

#[test]
fn reach_does_not_lazy_fetch_through_the_configured_ssh_command() {
    let scratch = Scratch::new("lazy");
    let repo = project(&scratch.0);
    let ssh = scratch.script("ssh", "exit 1");
    git(&repo, &["config", "extensions.partialClone", "origin"]);
    git(&repo, &["config", "remote.origin.promisor", "true"]);
    git(
        &repo,
        &["config", "remote.origin.url", "ssh://x@localhost/r"],
    );
    git(&repo, &["config", "core.sshCommand", &ssh]);
    // HEAD의 tree 객체를 지운다 — git이 그 객체를 promisor remote에서 받으려 한다.
    let tree = git(&repo, &["rev-parse", "HEAD^{tree}"]);
    let object = repo.join(".git/objects").join(&tree[..2]).join(&tree[2..]);
    std::fs::remove_file(&object).unwrap();
    let out = rustograph()
        .args(["reach", "iso_fixture::a", "--dir"])
        .arg(&repo)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !scratch.marker("ssh").exists(),
        "core.sshCommand ran for a lazy fetch"
    );
}

#[test]
fn reach_and_graph_out_ignore_an_inherited_git_dir() {
    let scratch = Scratch::new("foreign");
    let repo = project(&scratch.0);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    // 다른 저장소 B와 빈 작업 트리 — 예전에는 A의 문서에 B의 HEAD가 실렸다.
    let other = scratch.0.join("other");
    let empty = scratch.0.join("empty");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    git(&other, &["init", "-q"]);
    git(&other, &["commit", "-q", "--allow-empty", "-m", "other"]);
    let reach = |dirty: bool| {
        let out = rustograph()
            .args(["reach", "iso_fixture::a", "--dir"])
            .arg(&repo)
            .env("GIT_DIR", other.join(".git"))
            .env("GIT_WORK_TREE", &empty)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "dirty={dirty}");
        json(&out)
    };
    assert_eq!(reach(false)["revision"], head.as_str());
    let snapshot = scratch.0.join("graph.json");
    let saved = rustograph()
        .args(["graph", "--level", "symbol", "--dir"])
        .arg(&repo)
        .arg("--out")
        .arg(&snapshot)
        .env("GIT_DIR", other.join(".git"))
        .env("GIT_WORK_TREE", &empty)
        .output()
        .unwrap();
    assert!(saved.status.success());
    let document: Value = serde_json::from_slice(&std::fs::read(&snapshot).unwrap()).unwrap();
    assert_eq!(document["revision"], head.as_str());
    std::fs::write(repo.join("src/extra.rs"), "pub fn c() {}\n").unwrap();
    assert!(reach(true).get("revision").is_none());
}

#[test]
fn reach_does_not_attribute_a_work_tree_that_does_not_contain_the_project() {
    let scratch = Scratch::new("worktree");
    let repo = project(&scratch.0);
    // 저장소 설정이 다른 트리를 가리킨다 — 그 트리는 같은 내용을 담아 status가 깨끗하다.
    let elsewhere = scratch.0.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    git(
        &repo,
        &[
            "--work-tree",
            elsewhere.to_str().unwrap(),
            "checkout",
            "-q",
            "HEAD",
            "--",
            ".",
        ],
    );
    git(
        &repo,
        &["config", "core.worktree", elsewhere.to_str().unwrap()],
    );
    let out = rustograph()
        .args(["reach", "iso_fixture::a", "--dir"])
        .arg(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let document = json(&out);
    assert!(document.get("revision").is_none(), "{document}");
    let noted = document["limitations"].as_array().unwrap().iter().any(|l| {
        l.as_str()
            .is_some_and(|l| l.starts_with("revision-unverified: ") && l.contains("work tree"))
    });
    assert!(noted, "{document}");
}

#[test]
fn a_configuration_read_that_never_ends_is_stopped_at_the_deadline() {
    let scratch = Scratch::new("fifo");
    let repo = project(&scratch.0);
    let fifo = repo.join(".git/never");
    let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success());
    // 설정을 직접 쓴다 — 이 뒤로는 fixture git도 이 저장소에서 멈춘다.
    let config = repo.join(".git/config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("[include]\n\tpath = never\n");
    std::fs::write(&config, text).unwrap();
    let started = std::time::Instant::now();
    let reach = rustograph()
        .args(["reach", "iso_fixture::a", "--dir"])
        .arg(&repo)
        .env("RUSTOGRAPH_SUBPROCESS_TIMEOUT_SECS", "2")
        .output()
        .unwrap();
    assert_eq!(reach.status.code(), Some(0));
    assert!(json(&reach).get("revision").is_none());
    let change = rustograph()
        .args(["change-impact", "--base", "HEAD", "--dir"])
        .arg(&repo)
        .env("RUSTOGRAPH_SUBPROCESS_TIMEOUT_SECS", "2")
        .output()
        .unwrap();
    assert_eq!(change.status.code(), Some(2));
    let error = String::from_utf8_lossy(&change.stderr);
    assert!(
        error.contains("did not finish within 2s") || error.contains("Git"),
        "{error}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "the runs waited on the FIFO"
    );
}
