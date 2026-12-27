//! 격리한 git 실행기 — `change-impact`와 `reach`·`graph --out`이 같은 방어를 쓴다.
//!
//! 예전에는 두 명령이 `git_command`를 따로 가져 구멍도 따로였다: 한쪽은 lazy fetch를, 다른 쪽은
//! 서브모듈을 막지 않았고, 둘 다 git hook이 내보내는 `GIT_DIR`·`GIT_INDEX_FILE`을 물려받아 임시
//! clone을 향한 `checkout`이 사용자의 index와 HEAD를 고쳤다. 여기서 만든 명령만 git을 띄운다.

use crate::subprocess::{self, Failure, Limits, Output};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// git이 `-C`/작업 디렉터리보다 먼저 따르는 환경 변수 — 저장소·index·객체 저장소·설정을 바깥에서
/// 고른다. `git rev-parse --local-env-vars` 목록에 탐색 범위·diff·속성 변수를 더했다. git hook과
/// `git rebase --exec`가 이 값들을 내보내므로, 물려받으면 임시 clone이나 `--dir`이 아니라 호출한
/// 저장소를 대상으로 돈다.
pub(crate) const STEERING_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_SUPER_PREFIX",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_QUARANTINE_PATH",
    "GIT_EXTERNAL_DIFF",
    "GIT_ATTR_SOURCE",
];

/// `GIT_CONFIG_COUNT`가 가리키는 번호 붙은 변수의 접두사 — 개수를 지워도 값이 남지 않게 함께 지운다.
const NUMBERED_CONFIG_ENV: &[&str] = &["GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"];

/// PATH가 없을 때 git을 찾는 디렉터리 — 이름만 넘긴 `Command::new("git")`은 libc의 기본 탐색 경로를
/// 썼다(macOS `_PATH_DEFPATH`는 `/usr/bin:/bin`). 같은 두 디렉터리를 계열 kartograph·pythograph와 같은
/// 순서로 본다. Windows에는 기본값이 없다.
#[cfg(unix)]
const DEFAULT_SEARCH_PATH: Option<&str> = Some("/bin:/usr/bin");
#[cfg(not(unix))]
const DEFAULT_SEARCH_PATH: Option<&str> = None;

/// 실행할 git의 절대 경로 — PATH(없으면 `DEFAULT_SEARCH_PATH`)의 절대 경로 항목에서 처음 찾은 실행
/// 파일이다. 찾지 못하면 None이다(git이 없는 것과 같다).
pub(crate) fn program() -> Option<PathBuf> {
    find(std::env::var_os("PATH").as_deref(), is_executable_file)
}

/// PATH 값(`None`은 PATH 없음)에서 git 실행 파일을 찾는다 — 셸처럼 앞 항목이 이긴다. 빈 항목과 `.`·`bin`
/// 같은 상대 항목은 건너뛴다. git을 분석 대상 디렉터리에서 띄우므로, 이름만 넘기면 unix std는 자식이
/// 작업 디렉터리를 옮긴 뒤 PATH를 찾아 그런 항목이 분석 대상 디렉터리 기준으로 풀린다 — 저장소에 심은
/// `git`이 실행된다(macOS에서 빈 항목·`.`·`bin`으로 확인했다). Windows std는 부모의 현재 디렉터리
/// 기준으로 풀어 체크아웃 안에서 띄우면 같은 일이 생긴다. 그래서 찾은 절대 경로로 띄운다.
/// `is_executable`은 후보 검사다(테스트가 파일 시스템 대신 주입한다).
pub(crate) fn find(path: Option<&OsStr>, is_executable: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let path = path.or(DEFAULT_SEARCH_PATH.map(OsStr::new))?;
    let file = format!("git{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&file))
        .find(|candidate| is_executable(candidate))
}

/// 실행할 수 있는 일반 파일인가(링크는 따라간다) — unix는 실행 비트까지 본다. 없거나 읽을 수 없거나
/// 실행할 수 없는 후보는 execvp처럼 건너뛴다(오류가 아니라 다음 PATH 항목을 볼 이유다).
pub(crate) fn is_executable_file(candidate: &Path) -> bool {
    let Ok(found) = std::fs::metadata(candidate) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        found.is_file() && found.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        found.is_file()
    }
}

/// 모든 git 호출의 공통 부분. 분석 대상 설정과 물려받은 환경이 명령을 실행하거나, 다른 저장소를
/// 고르거나, 네트워크에 닿지 못하게 한다:
/// - 저장소를 고르는 환경 변수([`STEERING_ENV`])와 번호 붙은 설정 변수를 지운다.
/// - 시스템·사용자 설정을 읽지 않는다(그 설정의 filter·include·alias가 분석을 바꾸지 않게).
/// - fsmonitor 훅, hook 디렉터리, untracked cache 기록, 서명 확인(gpg)을 끈다. 선택 잠금을 꺼 index를
///   다시 쓰지 않는다(그래서 `post-index-change` 훅도 돌지 않는다).
/// - 모든 전송 프로토콜과 partial clone의 lazy fetch를 막는다 — 빠진 객체를 받으려 `core.sshCommand`를
///   실행하지 않는다. 로컬 clone이 필요한 호출만 [`allow_local_clone`]으로 `file`을 연다.
/// - 프롬프트를 막고 메시지를 C 로캘로 고정한다. 표준 입력은 실행기([`run`])가 닫는다.
///
/// `program`은 [`program`]이 찾은 절대 경로다. 대상 저장소는 호출자가 `current_dir`·`-C`·
/// [`explicit_repository`]로 정한다.
pub(crate) fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=",
        "-c",
        "core.untrackedCache=false",
        "-c",
        "log.showSignature=false",
        "-c",
        "protocol.allow=never",
    ]);
    for name in STEERING_ENV {
        command.env_remove(name);
    }
    for name in numbered_config_names(std::env::vars_os().map(|(name, _)| name)) {
        command.env_remove(name);
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null());
    command
}

/// 환경 변수 이름 가운데 `GIT_CONFIG_KEY_<n>`·`GIT_CONFIG_VALUE_<n>` 꼴만 고른다.
fn numbered_config_names(names: impl Iterator<Item = OsString>) -> Vec<OsString> {
    names
        .filter(|name| {
            name.to_str().is_some_and(|text| {
                NUMBERED_CONFIG_ENV
                    .iter()
                    .any(|prefix| text.starts_with(prefix))
            })
        })
        .collect()
}

/// 로컬 경로 clone 한 번에만 `file` 전송을 연다 — 다른 프로토콜은 계속 막힌다. `GIT_ALLOW_PROTOCOL`이
/// 설정보다 우선하므로 저장소 설정의 `protocol.*.allow`가 범위를 넓히지 못한다.
pub(crate) fn allow_local_clone(command: &mut Command) {
    command.env("GIT_ALLOW_PROTOCOL", "file");
}

/// 탐색 없이 저장소와 작업 트리를 직접 지정한다 — 임시 clone을 향한 명령이 다른 저장소를 고칠 수 없게
/// 한다. 환경 변수를 지운 것과 겹치는 방어다(`.git` 파일·`core.worktree`가 가리키는 곳도 따르지 않는다).
pub(crate) fn explicit_repository(command: &mut Command, work_tree: &Path) {
    let mut git_dir = OsString::from("--git-dir=");
    git_dir.push(work_tree.join(".git"));
    let mut tree = OsString::from("--work-tree=");
    tree.push(work_tree);
    command.arg(git_dir).arg(tree);
}

/// 드라이버마다 명령 세 키를 빈 값으로, required를 false로 덮는다. 빈 명령은 git이 실행하지 않고
/// (filter 없이 원문을 쓴다), required=false라야 "filter 실패"로 끝나지 않는다. `--attr-source`는
/// `.git/info/attributes`를 막지 못해 쓰지 않는다.
pub(crate) fn override_filters(command: &mut Command, drivers: &[String]) {
    for name in drivers {
        for setting in ["clean=", "smudge=", "process=", "required=false"] {
            command.arg("-c").arg(format!("filter.{name}.{setting}"));
        }
    }
}

/// `-c`로 덮을 수 없는 filter 드라이버 이름이 설정에 있다 — 그 드라이버는 실행될 수 있어 작업 트리를
/// 읽는 명령을 돌리지 않는다. 이름 원문은 싣지 않는다(신뢰하지 않는 설정 값이다).
#[derive(Debug)]
pub(crate) struct UnsupportedDriver;

/// 이 저장소에서 git이 읽는 설정에 정의된 filter 드라이버 이름을 모은다 — [`command`]가 시스템·사용자
/// 설정을 끄므로 저장소·worktree·include 설정이다. `Ok(None)`은 조회 실패다(저장소가 아님, 설정 오류,
/// 기한 초과 — 그때는 분석용 git도 이 저장소에서 돌지 않는다). D1 문구의 `--get-regexp` 대신 이름 목록
/// 전체를 바이트로 읽는다: UTF-8 로캘의 git 정규식은 깨진 UTF-8 이름을 결과에서 빼지만 속성 대조는
/// 바이트로 해 그 드라이버를 실행한다(계열 isthmus 실험).
pub(crate) fn filter_drivers(
    mut listing: Command,
) -> Result<Option<Vec<String>>, UnsupportedDriver> {
    listing.args(["config", "-z", "--includes", "--name-only", "--list"]);
    match run(&mut listing) {
        Ok(out) if out.status.success() => parse_filter_driver_names(&out.stdout).map(Some),
        Ok(_) | Err(_) => Ok(None),
    }
}

/// `git config -z --name-only --list` 출력(키마다 NUL로 끝난다)에서 드라이버 이름을 정렬·중복 제거해
/// 뽑는다 — 정렬은 `-c` 인자 순서를 결정적으로 만든다. 덮을 수 없는 이름이 있으면 `Err`다.
pub(crate) fn parse_filter_driver_names(keys: &[u8]) -> Result<Vec<String>, UnsupportedDriver> {
    let mut drivers = BTreeSet::new();
    for key in keys.split(|&b| b == 0) {
        let Some(name) = filter_driver_name(key) else {
            continue;
        };
        let name = std::str::from_utf8(name)
            .ok()
            .filter(|n| can_override(n))
            .ok_or(UnsupportedDriver)?;
        drivers.insert(name.to_string());
    }
    Ok(drivers.into_iter().collect())
}

/// 설정 키가 filter 드라이버의 명령 키(`filter.<이름>.clean|smudge|process`)면 그 이름(바이트)이다.
/// 이름은 `filter.`과 마지막 `.<키>` 사이 전체다 — 점이 들어갈 수 있고 빈 이름(`[filter ""]`)도 git이
/// 쓴다. git은 섹션·변수 이름을 소문자로 주지만 둘 다 대소문자를 가리지 않는 이름이라 그렇게 비교한다.
/// 이름(subsection)은 대소문자를 가린다. subsection 없는 `filter.clean`은 드라이버가 아니다.
fn filter_driver_name(key: &[u8]) -> Option<&[u8]> {
    const SECTION: &[u8] = b"filter.";
    if !key.get(..SECTION.len())?.eq_ignore_ascii_case(SECTION) {
        return None;
    }
    let rest = &key[SECTION.len()..];
    let dot = rest.iter().rposition(|&b| b == b'.')?;
    let variable = &rest[dot + 1..];
    ["clean", "smudge", "process"]
        .iter()
        .any(|command| variable.eq_ignore_ascii_case(command.as_bytes()))
        .then_some(&rest[..dot])
}

/// 이름을 `-c filter.<이름>.<키>=`로 덮을 수 있는가 — git은 `-c`를 첫 `=`에서 키와 값으로 나누므로
/// `=`가 든 이름은 다른 키가 된다. 제어 문자(와 U+2028/2029)가 든 이름은 정상 설정에서 나오지 않아
/// 인자로 옮기지 않는다.
fn can_override(name: &str) -> bool {
    !name.contains('=')
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

/// `git ls-files --stage -z` 출력에서 gitlink(mode 160000, 서브모듈) 경로 수를 센다. 레코드는
/// `<mode> <object> <stage>\t<path>`이고, 충돌 중인 gitlink는 stage마다 한 줄이라 경로로 센다.
pub(crate) fn count_gitlinks(entries: &[u8]) -> usize {
    entries
        .split(|&b| b == 0)
        .filter(|entry| entry.starts_with(b"160000 "))
        .filter_map(|entry| {
            let tab = entry.iter().position(|&b| b == b'\t')?;
            Some(&entry[tab + 1..])
        })
        .collect::<BTreeSet<&[u8]>>()
        .len()
}

/// 격리한 명령을 git 기한·출력 상한 안에서 돌린다 — 모든 git 호출이 이 함수를 지난다.
pub(crate) fn run(command: &mut Command) -> Result<Output, Failure> {
    subprocess::run(command, &Limits::git())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn commands_drop_repository_steering_environment_and_block_transports() {
        let program = Path::new("/opt/git/bin/git");
        let command = command(program);
        // 이름 `git`이 아니라 `program`이 고른 절대 경로를 띄운다.
        assert_eq!(command.get_program(), program.as_os_str());
        let args: Vec<&str> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "log.showSignature=false",
                "-c",
                "protocol.allow=never",
            ]
        );
        let envs: BTreeMap<_, _> = command.get_envs().collect();
        let value = |k: &str| envs.get(OsStr::new(k)).copied();
        for removed in STEERING_ENV {
            assert_eq!(value(removed), Some(None), "{removed} must be removed");
        }
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_COMMON_DIR",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
            "GIT_SUPER_PREFIX",
            "GIT_CEILING_DIRECTORIES",
            "GIT_DISCOVERY_ACROSS_FILESYSTEM",
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_SHALLOW_FILE",
            "GIT_GRAFT_FILE",
            "GIT_REPLACE_REF_BASE",
            "GIT_QUARANTINE_PATH",
            "GIT_EXTERNAL_DIFF",
            "GIT_ATTR_SOURCE",
        ] {
            assert!(STEERING_ENV.contains(&name), "{name}");
        }
        let set = |k: &str, v: &str| assert_eq!(value(k), Some(Some(OsStr::new(v))), "{k}");
        set("GIT_CONFIG_NOSYSTEM", "1");
        set(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
        set("GIT_NO_LAZY_FETCH", "1");
        set("GIT_ALLOW_PROTOCOL", "");
        set("GIT_OPTIONAL_LOCKS", "0");
        set("GIT_TERMINAL_PROMPT", "0");
        set("LC_ALL", "C");
    }

    #[test]
    fn numbered_configuration_variables_are_recognized_by_prefix() {
        let names = [
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_12",
            "GIT_CONFIG_KEYS",
            "GIT_CONFIG_GLOBAL",
            "PATH",
        ];
        let picked = numbered_config_names(names.iter().map(OsString::from));
        assert_eq!(picked, ["GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_12"]);
    }

    #[test]
    fn local_clones_open_only_the_file_transport_and_explicit_targets_name_both_paths() {
        let mut command = command(Path::new("/opt/git/bin/git"));
        allow_local_clone(&mut command);
        explicit_repository(&mut command, Path::new("/tmp/snapshot"));
        let envs: BTreeMap<_, _> = command.get_envs().collect();
        assert_eq!(
            envs.get(OsStr::new("GIT_ALLOW_PROTOCOL")).copied(),
            Some(Some(OsStr::new("file")))
        );
        let args: Vec<String> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let git_dir = format!(
            "--git-dir={}",
            Path::new("/tmp/snapshot").join(".git").display()
        );
        assert!(args.contains(&git_dir), "{args:?}");
        assert!(args.contains(&"--work-tree=/tmp/snapshot".to_string()));
    }

    #[test]
    fn filter_driver_names_come_from_every_command_key() {
        // git이 주는 키 목록 그대로 — 점이 든 이름, 대소문자를 가리는 이름, 빈 이름, 같은 드라이버의
        // 여러 키를 모은다. subsection 없는 `filter.clean`, 명령 키가 아닌 `required`·`cleanup`,
        // 다른 섹션은 드라이버가 아니다.
        let keys = b"core.bare\0filter.lfs.clean\0filter.lfs.smudge\0filter.lfs.process\0\
filter.lfs.required\0filter.evil.name.clean\0filter.Evil.process\0filter..smudge\0\
filter.clean\0filter.x.cleanup\0myfilter.y.clean\0FILTER.Up.CLEAN\0";
        let drivers = parse_filter_driver_names(keys).unwrap();
        assert_eq!(drivers, ["", "Evil", "Up", "evil.name", "lfs"]);
        assert_eq!(
            parse_filter_driver_names(b"").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn filter_driver_names_git_cannot_override_are_refused() {
        // `=`는 -c가 키를 가르는 자리이고, 깨진 UTF-8·제어 문자(NEL 포함)는 인자로 옮기지 않는다.
        for keys in [
            &b"filter.ok.clean\0filter.a=b.clean\0"[..],
            b"filter.\xff\xfe.smudge\0",
            b"filter.a\tb.process\0",
            b"filter.a\xc2\x85b.clean\0",
        ] {
            assert!(
                parse_filter_driver_names(keys).is_err(),
                "{keys:?} must be refused"
            );
        }
        // 명령 키가 아니면 이름이 이상해도 드라이버가 아니다.
        assert!(parse_filter_driver_names(b"filter.a=b.required\0").is_ok());
    }

    #[test]
    fn filter_overrides_blank_every_listed_driver() {
        let drivers = ["evil.name".to_string(), String::new()];
        let mut command = Command::new("git");
        override_filters(&mut command, &drivers);
        let args: Vec<&str> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        let mut expected = Vec::new();
        for setting in [
            "filter.evil.name.clean=",
            "filter.evil.name.smudge=",
            "filter.evil.name.process=",
            "filter.evil.name.required=false",
            "filter..clean=",
            "filter..smudge=",
            "filter..process=",
            "filter..required=false",
        ] {
            expected.extend(["-c", setting]);
        }
        assert_eq!(args, expected);
    }

    #[test]
    fn git_is_found_only_in_absolute_path_entries() {
        // 상대 항목이 분석 대상 디렉터리 기준으로 풀리는 실제 실행은 tests/traversal.rs가 본다. 여기서는
        // 어떤 후보를 어떤 순서로 보는지만 본다 — 파일 검사를 주입해 본 후보를 적는다.
        let base = std::env::temp_dir();
        let (first, second) = (base.join("first"), base.join("second"));
        let exe_in = |dir: &Path| dir.join(format!("git{}", std::env::consts::EXE_SUFFIX));
        let entries = [
            Path::new(""),
            Path::new("."),
            Path::new("bin"),
            &first,
            &second,
        ];
        let path = std::env::join_paths(entries).unwrap();
        let checked = std::cell::RefCell::new(Vec::new());
        let found = find(Some(&path), |candidate| {
            checked.borrow_mut().push(candidate.to_path_buf());
            candidate == exe_in(&second)
        });
        // 빈 항목·`.`·`bin`은 후보로 보지도 않고, 앞 항목이 이긴다.
        assert_eq!(found, Some(exe_in(&second)));
        assert_eq!(checked.into_inner(), [exe_in(&first), exe_in(&second)]);
        let relative_only = std::env::join_paths([Path::new("."), Path::new("bin")]).unwrap();
        assert_eq!(find(Some(&relative_only), |_| true), None);
        // PATH가 있지만 비어 있으면 빈 항목 하나다 — 기본 디렉터리로 돌아가지 않는다.
        assert_eq!(find(Some(OsStr::new("")), |_| true), None);
    }

    #[cfg(unix)]
    #[test]
    fn git_search_without_path_uses_the_libc_default_directories() {
        let checked = std::cell::RefCell::new(Vec::new());
        let found = find(None, |candidate| {
            checked.borrow_mut().push(candidate.to_path_buf());
            false
        });
        assert_eq!(found, None);
        let defaults = [PathBuf::from("/bin/git"), PathBuf::from("/usr/bin/git")];
        assert_eq!(checked.into_inner(), defaults);
    }

    #[cfg(unix)]
    #[test]
    fn git_candidates_are_executable_regular_files() {
        use std::os::unix::fs::PermissionsExt;
        let base =
            std::env::temp_dir().join(format!("rustograph-git-candidate-{}", std::process::id()));
        if base.exists() {
            // 같은 pid로 중단된 이전 실행의 잔재 — 링크를 다시 만들 수 있게 비운다.
            std::fs::remove_dir_all(&base).unwrap();
        }
        std::fs::create_dir_all(base.join("dir/git")).unwrap();
        let program = base.join("git");
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable_file(&program), "no execute bit");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable_file(&program));
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&program, &alias).unwrap();
        assert!(is_executable_file(&alias), "links are followed");
        assert!(!is_executable_file(&base.join("dir/git")), "a directory");
        assert!(!is_executable_file(&base.join("missing")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn gitlinks_are_counted_once_per_path() {
        // 충돌 중인 gitlink는 stage마다 한 줄이다. 경로가 숫자로 시작하는 일반 파일은 gitlink가 아니다.
        let records = [
            "100644 aaaa 0\tsrc/lib.rs",
            "160000 bbbb 0\tvendored",
            "160000 cccc 1\tclash",
            "160000 dddd 3\tclash",
            "100644 eeee 0\t160000 x",
        ];
        let entries: Vec<u8> = records.iter().flat_map(|r| r.bytes().chain([0])).collect();
        assert_eq!(count_gitlinks(&entries), 2);
        assert_eq!(count_gitlinks(b""), 0);
    }
}
