//! 깊게 중첩된 소스의 스택 안전 — 파일 하나가 프로세스를 SIGABRT(종료 134)로 죽이지 않는다.
//!
//! 재귀 하강 파서와 수확 방문자는 구문 중첩만큼 재귀한다. 방어는 두 겹이다: 바이너리는 분석을 깊은
//! 스택 스레드에서 돌리고, 중첩이 상한을 넘는 파일은 파싱하지 않고 limitation으로 센다. 두 겹 모두
//! 실제 바이너리로 확인한다 — 스택 오버플로는 프로세스를 죽이므로 테스트 프로세스 안에서 재현하지 않는다.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// 한쪽으로 깊어지는 구문 하나를 `n`겹(항)으로 만든 모듈 소스. 감사가 SIGABRT를 낸 네 모양(괄호,
/// 단항, 이항, else-if)과 같은 재귀를 만드는 다른 모양들이다.
fn deep_source(kind: &str, n: usize) -> String {
    match kind {
        "parens" => format!(
            "pub fn f() {{ let _ = {}1{}; }}",
            "(".repeat(n),
            ")".repeat(n)
        ),
        "unary" => format!("pub fn f() {{ let _ = {}true; }}", "!".repeat(n)),
        "binary" => format!("pub fn f() {{ let _ = {}1; }}", "1 + ".repeat(n)),
        "methods" => format!("pub fn f() {{ let _ = 1u8{}; }}", ".clone()".repeat(n)),
        "else_if" => format!(
            "pub fn f(x: u8) {{ if x == 0 {{}}{} }}",
            " else if x == 1 {}".repeat(n)
        ),
        "blocks" => format!("pub fn f() {{ {}{} }}", "{".repeat(n), "}".repeat(n)),
        "generics" => format!(
            "pub fn f() {{ let _: {}u8{} = None; }}",
            "Option<".repeat(n),
            ">".repeat(n)
        ),
        "mods" => format!(
            "{}pub fn f() {{}}{}",
            "pub mod m {".repeat(n),
            "}".repeat(n)
        ),
        other => panic!("unknown kind {other}"),
    }
}

/// `deep` 크레이트 — `kinds`마다 모듈 파일 하나, 그리고 평범한 `ok`.
fn deep_crate(tag: &str, kinds: &[(&str, usize)], deps: &[&str]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rustograph-stack-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let mut manifest = "[package]\nname = \"deep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n\n[dependencies]\n".to_string();
    for dep in deps {
        let stub = dir.join(format!("stub-{dep}"));
        std::fs::create_dir_all(stub.join("src")).unwrap();
        std::fs::write(
            stub.join("Cargo.toml"),
            format!("[package]\nname = \"{dep}\"\nversion = \"0.8.9\"\nedition = \"2021\"\n"),
        )
        .unwrap();
        std::fs::write(stub.join("src/lib.rs"), "").unwrap();
        manifest.push_str(&format!("{dep} = {{ path = \"stub-{dep}\" }}\n"));
    }
    std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    let mut root = "pub fn ok() {}\n".to_string();
    for (kind, n) in kinds {
        root.push_str(&format!("pub mod {kind};\n"));
        std::fs::write(dir.join(format!("src/{kind}.rs")), deep_source(kind, *n)).unwrap();
    }
    std::fs::write(dir.join("src/lib.rs"), root).unwrap();
    dir
}

fn rustograph(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rustograph"))
        .args(args)
        .arg("--dir")
        .arg(dir)
        .output()
        .expect("rustograph runs")
}

/// 종료 코드와 표준 출력 — 신호로 죽었으면(스택 오버플로의 SIGABRT) 종료 코드가 없다.
fn outcome(out: &Output) -> (Option<i32>, String) {
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

const TOO_DEEP: &str = "nest syntax deeper than the analysis limit";

/// 상한을 넘는 중첩은 파싱하지 않는다 — 모양마다 프로세스가 살아남고, 그 파일 수가 limitation에
/// 남고, 나머지 크레이트는 그대로 분석된다.
#[test]
fn runaway_nesting_is_a_limitation_instead_of_a_crash() {
    let kinds = [
        ("parens", 50_000),
        ("unary", 50_000),
        ("binary", 50_000),
        ("methods", 50_000),
        ("else_if", 50_000),
        ("blocks", 50_000),
        ("generics", 50_000),
        ("mods", 50_000),
    ];
    let dir = deep_crate("over", &kinds, &[]);
    let graph = outcome(&rustograph(
        &dir,
        &["graph", "--level", "symbol", "--format", "json"],
    ));
    let dead = outcome(&rustograph(&dir, &["dead"]));
    let cycles = outcome(&rustograph(&dir, &["cycles", "--level", "symbol"]));
    let schema = outcome(&rustograph(&dir, &["schema"]));
    let client = outcome(&rustograph(&dir, &["routes", "--role", "client"]));
    // 수확하지 못한 입력이 있으면 기존 산출물을 덮어쓰지 않는다 — 그 파일이 무엇을 include하는지 모른다.
    let out_file = dir.join("graph.json");
    let out_arg = out_file.to_str().unwrap();
    let first = rustograph(&dir, &["graph", "--format", "json", "--out", out_arg]);
    let second = rustograph(&dir, &["graph", "--format", "json", "--out", out_arg]);
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(graph.0, Some(0), "{}", graph.1);
    assert!(
        graph
            .1
            .contains(&format!("{} module files {TOO_DEEP}", kinds.len())),
        "{}",
        graph.1
    );
    assert!(graph.1.contains("\"deep::ok\""), "{}", graph.1);
    assert!(!graph.1.contains("\"deep::parens::f\""), "{}", graph.1);
    assert_eq!(dead.0, Some(0), "{}", dead.1);
    assert!(dead.1.contains(TOO_DEEP), "{}", dead.1);
    assert_eq!(cycles.0, Some(0), "{}", cycles.1);
    assert!(cycles.1.contains(TOO_DEEP), "{}", cycles.1);
    assert_eq!(schema.0, Some(0), "{}", schema.1);
    assert!(
        schema
            .1
            .contains(&format!("unparsed-sources: {} .rs file(s)", kinds.len())),
        "{}",
        schema.1
    );
    assert_eq!(client.0, Some(0), "{}", client.1);
    assert!(
        client.1.contains(&format!(
            "route-call-coverage: {} module file(s) were not parsed",
            kinds.len()
        )),
        "{}",
        client.1
    );
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(second.status.code(), Some(2));
}

/// 서버 라우트 문서도 파싱하지 않은 파일을 조용히 빠뜨리지 않는다 — 그 파일의 라우트 등록이 보이지 않는다.
#[test]
fn server_routes_report_files_that_were_not_parsed() {
    let dir = deep_crate("server", &[("parens", 50_000)], &["axum"]);
    let server = outcome(&rustograph(&dir, &["routes", "--role", "server"]));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(server.0, Some(0), "{}", server.1);
    assert!(
        server
            .1
            .contains("route-coverage: 1 module file(s) were not parsed"),
        "{}",
        server.1
    );
}

/// 상한 안의 깊은 중첩은 그대로 분석한다 — 기본 메인 스택(8 MiB)을 넘기던 깊이들이다(디버그 빌드에서
/// 괄호 1,000겹·단항 2,000개·이항과 메서드 사슬 8,000항·블록과 인라인 모듈 500겹·제네릭 200겹에서
/// SIGABRT였다). 바이너리가 분석을 깊은 스택 스레드에서 돌리므로 파일을 버리지 않고 정점을 낸다.
#[test]
fn deep_nesting_inside_the_limit_is_analyzed() {
    let kinds = [
        ("parens", 1_500),
        ("unary", 4_000),
        ("binary", 12_000),
        ("methods", 12_000),
        ("else_if", 4_000),
        ("blocks", 1_000),
        ("generics", 500),
        ("mods", 500),
    ];
    let dir = deep_crate("under", &kinds, &[]);
    let graph = outcome(&rustograph(
        &dir,
        &["graph", "--level", "symbol", "--format", "json"],
    ));
    let dead = outcome(&rustograph(&dir, &["dead"]));
    let schema = outcome(&rustograph(&dir, &["schema"]));
    let _ = std::fs::remove_dir_all(&dir);
    // 클라이언트 추출기는 메서드 사슬의 고리마다 수신자 타입을 뿌리부터 다시 풀어 사슬 길이의 제곱
    // 시간이 든다(12,000고리에 디버그 빌드로 100초 — 스택이 아니라 시간 문제다). 그래서 사슬만 뺀다.
    let without_chain: Vec<(&str, usize)> = kinds
        .iter()
        .copied()
        .filter(|(kind, _)| *kind != "methods")
        .collect();
    let dir = deep_crate("under-client", &without_chain, &[]);
    let client = outcome(&rustograph(&dir, &["routes", "--role", "client"]));
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(graph.0, Some(0), "{}", graph.1.len());
    assert!(!graph.1.contains(TOO_DEEP));
    for kind in [
        "parens", "unary", "binary", "methods", "else_if", "blocks", "generics",
    ] {
        assert!(graph.1.contains(&format!("\"deep::{kind}::f\"")), "{kind}");
    }
    assert!(graph.1.contains("::m::m::f\""));
    assert_eq!(dead.0, Some(0));
    assert!(!dead.1.contains(TOO_DEEP));
    assert_eq!(schema.0, Some(0));
    assert!(!schema.1.contains("unparsed-sources"), "{}", schema.1);
    assert_eq!(client.0, Some(0));
    assert!(!client.1.contains("were not parsed"), "{}", client.1);
}
