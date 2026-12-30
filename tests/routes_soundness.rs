//! `rustograph routes --role server` — 병렬 리뷰가 찾은 건전성 반례의 회귀 테스트.
//!
//! 공통 원칙은 둘이다. 실제로 등록되지 않은 경로·동사·핸들러를 `dynamic: false`
//! 사실로 내지 않는다. 평가하지 못한 등록은 조용히 버리지 않고 한계로 남긴다.

use rustograph::source::routes::{self, RouteOptions};
use serde_json::Value;
use std::path::PathBuf;

fn temp_crate(tag: &str, deps: &[(&str, &str)], src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rg-sound-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app/src")).unwrap();
    let mut dep_lines = String::new();
    for (name, version) in deps {
        let stub = dir.join(format!("stub-{name}"));
        std::fs::create_dir_all(stub.join("src")).unwrap();
        std::fs::write(
            stub.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n"),
        )
        .unwrap();
        std::fs::write(stub.join("src/lib.rs"), "").unwrap();
        dep_lines.push_str(&format!("{name} = {{ path = \"../stub-{name}\" }}\n"));
    }
    std::fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("app/Cargo.toml"),
        format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dep_lines}"),
    )
    .unwrap();
    std::fs::write(dir.join("app/src/lib.rs"), src).unwrap();
    dir
}

fn axum(tag: &str, src: &str) -> Value {
    let dir = temp_crate(tag, &[("axum", "0.8.9")], src);
    let d = routes::routes(&dir, "test", &RouteOptions { framework: None }).expect("routes");
    let _ = std::fs::remove_dir_all(&dir);
    serde_json::to_value(&d).expect("serializes")
}

fn actix(tag: &str, src: &str) -> Value {
    let dir = temp_crate(tag, &[("actix-web", "4.15.0")], src);
    let d = routes::routes(&dir, "test", &RouteOptions { framework: None }).expect("routes");
    let _ = std::fs::remove_dir_all(&dir);
    serde_json::to_value(&d).expect("serializes")
}

/// 사실의 `METHOD 채널 앵커 끝슬래시[ dynamic][ usr]` 요약.
fn rows(doc: &Value) -> Vec<String> {
    doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            format!(
                "{} {} {} {}{}{}",
                f["method"].as_str().unwrap(),
                f["channel"].as_str().unwrap_or("null"),
                f["pathAnchor"].as_str().unwrap(),
                f["trailingSlash"].as_str().unwrap_or("-"),
                if f["dynamic"] == true { " dynamic" } else { "" },
                f.pointer("/symbol/usr")
                    .and_then(Value::as_str)
                    .map(|u| format!(" {u}"))
                    .unwrap_or_default()
            )
        })
        .collect()
}

fn limitations(doc: &Value) -> Vec<String> {
    doc["limitations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .collect()
}

#[track_caller]
fn has(doc: &Value, want: &str) {
    let r = rows(doc);
    assert!(r.iter().any(|x| x == want), "missing {want:?} in {r:#?}");
}

#[track_caller]
fn lacks_channel(doc: &Value, channel: &str) {
    let r = rows(doc);
    assert!(
        !r.iter().any(|x| x.split(' ').nth(1) == Some(channel)),
        "unexpected {channel:?} in {r:#?}"
    );
}

#[track_caller]
fn limited(doc: &Value, needle: &str) {
    let l = limitations(doc);
    assert!(
        l.iter().any(|x| x.contains(needle)),
        "no {needle:?} in {l:#?}"
    );
}

const AXUM_HEAD: &str = "use axum::{routing::get, Router};\nasync fn h() {}\nfn listener() {}\n";

// ── axum: 서빙 시점의 값 ───────────────────────────────────

/// 서빙 뒤에 같은 이름으로 다시 묶은 라우터는 서빙된 라우터가 아니다(Astra H10).
#[test]
fn axum_serves_the_router_bound_at_the_serve_point() {
    let d = axum(
        "servepoint",
        &format!(
            r#"{AXUM_HEAD}
pub fn run() {{
    let app: Router = Router::new().route("/served", get(h));
    let _svc = app.into_make_service();
    let app: Router = Router::new().route("/late", get(h));
    drop(app);
}}
"#
        ),
    );
    has(&d, "GET /served root strict app::h");
    lacks_channel(&d, "/late");
}

/// 같은 이름을 두 번 서빙하면 둘 다 서빙된 라우터다(Opus H3).
#[test]
fn axum_two_serves_of_one_name_keep_both_routers() {
    let d = axum(
        "twoserves",
        &format!(
            r#"{AXUM_HEAD}
fn public() -> Router {{ Router::new().route("/public", get(h)) }}
fn admin() -> Router {{ Router::new().route("/admin", get(h)) }}
pub async fn run() {{
    let app = public();
    axum::serve(listener(), app).await;
    let app = admin();
    axum::serve(listener(), app).await;
}}
"#
        ),
    );
    has(&d, "GET /public root strict app::h");
    has(&d, "GET /admin root strict app::h");
}

/// 클로저 안에서 다시 선언한 라우터를 서빙하면 그 라우터가 서빙된다. 호출하지 않은
/// 클로저의 `return`은 바깥 함수의 반환이 아니다(Astra H10).
#[test]
fn axum_closure_scopes_are_separate() {
    let d = axum(
        "closure",
        &format!(
            r#"{AXUM_HEAD}
pub fn run() {{
    let app: Router = Router::new().route("/outer", get(h));
    let start = move || {{
        let app: Router = Router::new().route("/inner", get(h));
        let _svc = app.into_make_service();
    }};
    drop(app);
    start();
}}
pub fn built() -> Router {{
    let _unused = || {{ return 1; }};
    Router::new().route("/kept", get(h))
}}
pub async fn serve_built() {{ axum::serve(listener(), built()).await; }}
"#
        ),
    );
    has(&d, "GET /inner root strict app::h");
    lacks_channel(&d, "/outer");
    has(&d, "GET /kept root strict app::h");
}

/// 조건·반복 안의 등록과 가지마다 다른 라우터는 남기고 한계를 낸다(Astra H10, Opus H3).
#[test]
fn axum_conditional_and_repeated_registrations_are_kept_with_limitations() {
    let d = axum(
        "cond",
        &format!(
            r#"{AXUM_HEAD}
pub async fn run(debug: bool, extra: Vec<String>) {{
    let mut app = Router::new().route("/first", get(h));
    if debug {{
        app = app.route("/debug", get(h));
    }}
    for p in &extra {{
        app = app.route(p, get(h));
    }}
    unsafe {{
        app = app.route("/unsafe", get(h));
    }}
    axum::serve(listener(), app).await;
}}
pub async fn pick(x: bool) {{
    let app = if x {{
        Router::new().route("/left", get(h))
    }} else {{
        Router::new().route("/right", get(h))
    }};
    axum::serve(listener(), app).await;
}}
pub async fn replace(flag: bool) {{
    let mut app = Router::new().route("/before", get(h));
    if flag {{
        app = Router::new().route("/after", get(h));
    }}
    axum::serve(listener(), app).await;
}}
"#
        ),
    );
    for want in [
        "GET /first root strict app::h",
        "GET /debug root strict app::h",
        "GET /unsafe root strict app::h",
        "GET /left root strict app::h",
        "GET /right root strict app::h",
        "GET /before root strict app::h",
        "GET /after root strict app::h",
    ] {
        has(&d, want);
    }
    limited(&d, "route-coverage: a conditional router registration");
    limited(&d, "route-coverage: a repeated router registration");
    // 반복 안의 비리터럴 경로는 dynamic 사실이다.
    assert!(
        rows(&d).iter().any(|r| r.contains(" dynamic")),
        "{:#?}",
        rows(&d)
    );
}

/// `Router::default()`, 크레이트 별칭, 함수 안의 `use`, `tokio::spawn(async move {..})`,
/// `tokio::select!` 안의 서빙을 읽는다(Opus H3).
#[test]
fn axum_common_shapes_are_evaluated() {
    let d = axum(
        "shapes",
        r#"
use axum as web;
async fn h() {}
fn listener() {}
pub async fn by_default() {
    let app = web::Router::default().route("/default", web::routing::get(h));
    web::serve(listener(), app).await;
}
pub async fn local_use() {
    use axum::routing::post;
    use axum::Router as R;
    let app = R::new().route("/local-use", post(h));
    axum::serve(listener(), app).await;
}
pub fn spawned() {
    let app = web::Router::new().route("/spawned", web::routing::get(h));
    tokio::spawn(async move {
        axum::serve(listener(), app).await;
    });
}
pub async fn selected() {
    let app = web::Router::new().route("/selected", web::routing::get(h));
    tokio::select! {
        _ = axum::serve(listener(), app) => {}
        _ = shutdown() => {}
    }
}
"#,
    );
    has(&d, "GET /default root strict app::h");
    has(&d, "POST /local-use root strict app::h");
    has(&d, "GET /spawned root strict app::h");
    has(&d, "GET /selected root strict app::h");
}

/// 라우터를 매개변수로 받아 등록을 더하거나 서빙하는 함수는 호출 지점의 인자로 푼다(Opus H3).
#[test]
fn axum_router_parameters_are_substituted_at_the_call() {
    let d = axum(
        "params",
        &format!(
            r#"{AXUM_HEAD}
fn add(r: Router) -> Router {{ r.route("/added", get(h)) }}
async fn run(app: Router) {{ axum::serve(listener(), app).await; }}
pub async fn main_like() {{
    let app = add(Router::new().route("/base", get(h)));
    run(app).await;
}}
"#
        ),
    );
    has(&d, "GET /base root strict app::h");
    has(&d, "GET /added root strict app::h");
}

/// 평가하지 못한 서빙 식과 어디에도 닿지 않는 라우터는 한계다(Opus H3).
#[test]
fn axum_unresolved_serve_and_lost_router_are_limitations() {
    let d = axum(
        "unresolved",
        &format!(
            r#"{AXUM_HEAD}
pub async fn external() {{
    axum::serve(listener(), other_crate::router()).await;
}}
pub fn lost() {{
    let app = Router::new().route("/lost", get(h));
    let (_a, _b) = (app, 1);
}}
"#
        ),
    );
    limited(&d, "could not be evaluated");
    limited(&d, "neither returned nor served");
    lacks_channel(&d, "/lost");
}

// ── axum: 어휘 스코프 ─────────────────────────────────────

/// 함수 안의 `const`·`let`이 모듈의 동명 상수·핸들러를 가린다(Astra H11, Opus H6·L3).
#[test]
fn axum_local_names_shadow_module_items() {
    let d = axum(
        "shadow",
        &format!(
            r#"{AXUM_HEAD}
const P: &str = "/outer";
async fn actual() {{}}
pub fn run() {{
    const P: &str = "/inner";
    let h = actual;
    let app: Router = Router::new().route(P, get(h));
    let _svc = app.into_make_service();
}}
pub fn by_param(P: &str, h: fn()) {{
    let app: Router = Router::new().route(P, get(h));
    let _svc = app.into_make_service();
}}
pub fn by_closure() {{
    let h = || async {{}};
    let app: Router = Router::new().route("/closure", get(h));
    let _svc = app.into_make_service();
}}
"#
        ),
    );
    has(&d, "GET /inner root strict app::actual");
    lacks_channel(&d, "/outer");
    // 매개변수가 가린 경로는 dynamic이고 핸들러는 정점으로 확정하지 않는다.
    let r = rows(&d);
    assert!(
        r.iter()
            .any(|x| x.starts_with("GET P ") && x.contains(" dynamic")),
        "{r:#?}"
    );
    assert!(r.iter().any(|x| x == "GET /closure root strict"), "{r:#?}");
    limited(&d, "missing-route-usrs:");
}

/// 가린 지역 `get`은 axum의 `get`이 아니다.
#[test]
fn axum_shadowed_api_name_is_not_the_api() {
    let d = axum(
        "shadowapi",
        &format!(
            r#"{AXUM_HEAD}
pub fn run() {{
    let get = |_h: ()| 1;
    let app: Router = Router::new().route("/x", get(()));
    let _svc = app.into_make_service();
}}
"#
        ),
    );
    assert!(
        !rows(&d).iter().any(|r| r.starts_with("GET /x")),
        "{:#?}",
        rows(&d)
    );
    limited(&d, "a method router at");
}

// ── 테스트 제외와 cfg로 갈린 상수 ──────────────────────────

/// `#[cfg(not(test))]`는 운영 코드다. `#[cfg(test)]` 상수는 고르지 않는다(Astra H12,
/// Devin RG-02, Fable H3, Opus M4).
#[test]
fn cfg_not_test_is_production_and_cfg_test_constants_are_ignored() {
    for flipped in [false, true] {
        let consts = if flipped {
            "#[cfg(test)] const P: &str = \"/fixtures\";\n#[cfg(not(test))] const P: &str = \"/prod\";"
        } else {
            "#[cfg(not(test))] const P: &str = \"/prod\";\n#[cfg(test)] const P: &str = \"/fixtures\";"
        };
        let d = axum(
            "cfgtest",
            &format!(
                r#"{AXUM_HEAD}
{consts}
pub async fn run() {{
    let app = Router::new().route(P, get(h));
    axum::serve(listener(), app).await;
}}
#[cfg(not(test))]
pub async fn only_prod() {{
    let app = Router::new().route("/two", get(h));
    axum::serve(listener(), app).await;
}}
#[cfg(all(test, unix))]
pub async fn only_test() {{
    let app = Router::new().route("/test-only", get(h));
    axum::serve(listener(), app).await;
}}
"#
            ),
        );
        has(&d, "GET /prod root strict app::h");
        has(&d, "GET /two root strict app::h");
        lacks_channel(&d, "/fixtures");
        lacks_channel(&d, "/test-only");
    }
}

/// 테스트가 아닌 조건으로 갈린 동명 상수는 값을 확정하지 않는다 — 선언 순서와 무관하다. 값이 같아도 조건들이 모든
/// 빌드를 나눠 가질 때(`unix`·`not(unix)`)만 확정한다 — `unix`·`windows` 두 선언(`GAP`)은 나머지 빌드를 남긴다.
#[test]
fn conflicting_cfg_constants_are_dynamic() {
    for flipped in [false, true] {
        let (a, b) = if flipped {
            ("windows", "unix")
        } else {
            ("unix", "windows")
        };
        let d = axum(
            "cfgconflict",
            &format!(
                r#"{AXUM_HEAD}
#[cfg({a})] const P: &str = "/{a}";
#[cfg({b})] const P: &str = "/{b}";
#[cfg(unix)] const SAME: &str = "/same";
#[cfg(not(unix))] const SAME: &str = "/same";
#[cfg({a})] const GAP: &str = "/gap";
#[cfg({b})] const GAP: &str = "/gap";
pub async fn run() {{
    let app = Router::new().route(P, get(h)).route(SAME, get(h)).route(GAP, get(h));
    axum::serve(listener(), app).await;
}}
"#
            ),
        );
        lacks_channel(&d, "/unix");
        lacks_channel(&d, "/windows");
        lacks_channel(&d, "/gap");
        has(&d, "GET /same root strict app::h");
        let r = rows(&d);
        assert!(
            r.iter()
                .any(|x| x.starts_with("GET P ") && x.contains(" dynamic")),
            "{r:#?}"
        );
        assert!(
            r.iter()
                .any(|x| x.starts_with("GET GAP ") && x.contains(" dynamic")),
            "{r:#?}"
        );
        limited(&d, "route-coverage: a route path at");
    }
}

/// 함수 안의 `#[cfg]` 상수도 같다 — 갈린 선언은 물론, 하나뿐인 `#[cfg(unix)]` 선언도 unix가 아닌 빌드에서는
/// 모듈의 같은 이름에 자리를 내주므로 값을 확정하지 않는다. `#[cfg(not(test))]`는 테스트 밖에서 늘 참이다.
#[test]
fn local_cfg_constants_are_not_folded_without_proof() {
    for (first, second) in [("unix", "windows"), ("windows", "unix")] {
        let d = axum(
            "localcfg",
            &format!(
                r#"{AXUM_HEAD}
const P: &str = "/outer";
pub async fn split() {{
    #[cfg({first})] const P: &str = "/{first}";
    #[cfg({second})] const P: &str = "/{second}";
    axum::serve(listener(), Router::new().route(P, get(h))).await;
}}
pub async fn single() {{
    #[cfg(unix)] const P: &str = "/single-unix";
    axum::serve(listener(), Router::new().route(P, get(h))).await;
}}
pub async fn proven() {{
    #[cfg(not(test))] const P: &str = "/proven";
    #[cfg(test)] const P: &str = "/mock";
    axum::serve(listener(), Router::new().route(P, get(h))).await;
}}
"#
            ),
        );
        for channel in ["/unix", "/windows", "/single-unix", "/outer", "/mock"] {
            lacks_channel(&d, channel);
        }
        has(&d, "GET /proven root strict app::h");
        let r = rows(&d);
        assert_eq!(
            r.iter()
                .filter(|x| x.starts_with("GET P ") && x.contains(" dynamic"))
                .count(),
            2,
            "{r:#?}"
        );
        limited(&d, "route-coverage: a route path at");
    }
}

/// 블록 `use`의 `#[cfg]`는 감싸는 함수·문장의 조건과 함께 본다 — `#[cfg(not(windows))] fn` 안의
/// `#[cfg(windows)] use crate::win::PATH as path;`는 어느 빌드에도 없는 선언이라 지역 `path`를 가리지 않는다.
/// 일부 빌드에만 있는 `use`는 어느 경로도 확정하지 않는다. `use`를 등록 뒤에 적어도 같다.
#[test]
fn conditional_block_imports_are_intersected_with_the_enclosing_cfg() {
    let import = "        #[cfg(windows)] use crate::win::PATH as path;\n";
    for first in [true, false] {
        let block = |tail: &str| {
            let route = format!("        let app = Router::new().route(path, get(h));\n{tail}");
            if first {
                format!("{import}{route}")
            } else {
                // 꼬리식 앞에 둔다 — 블록의 항목은 적힌 자리와 무관하게 블록 전체에서 보인다.
                route.replacen(tail, &format!("{import}{tail}"), 1)
            }
        };
        let d = axum(
            "blockusecfg",
            &format!(
                r#"{AXUM_HEAD}
mod win {{ pub const PATH: &str = "/win"; }}
#[cfg(not(windows))]
pub async fn dead() {{
    let path = "/live";
    {{
{dead}    }}
}}
pub async fn in_statement() {{
    let path = "/statement";
    #[cfg(not(windows))]
    {{
{statement}    }}
}}
#[cfg(windows)]
pub async fn implied() {{
    let path = "/never";
    {{
{implied}    }}
}}
pub async fn sometimes() {{
    let path = "/maybe";
    {{
{sometimes}    }}
}}
"#,
                dead = block("        axum::serve(listener(), app).await;\n"),
                statement = block("        axum::serve(listener(), app).await;\n"),
                implied = block("        axum::serve(listener(), app).await;\n"),
                sometimes = block("        axum::serve(listener(), app).await;\n"),
            ),
        );
        has(&d, "GET /live root strict app::h");
        has(&d, "GET /statement root strict app::h");
        has(&d, "GET /win root strict app::h");
        for channel in ["/never", "/maybe"] {
            lacks_channel(&d, channel);
        }
        let r = rows(&d);
        assert_eq!(r.len(), 4, "use first: {first}: {r:#?}");
        assert_eq!(
            r.iter().filter(|x| x.contains(" dynamic")).count(),
            1,
            "use first: {first}: {r:#?}"
        );
        limited(&d, "route-coverage: a route path at");
    }
}

/// `#[cfg]`로 갈린 동명 함수는 둘 다 평가한다 — 마지막 정의만 남기지 않는다.
#[test]
fn cfg_split_functions_are_all_evaluated() {
    let d = axum(
        "cfgfns",
        &format!(
            r#"{AXUM_HEAD}
#[cfg(feature = "a")]
fn app() -> Router {{ Router::new().route("/with-a", get(h)) }}
#[cfg(not(feature = "a"))]
fn app() -> Router {{ Router::new().route("/without-a", get(h)) }}
pub async fn run() {{ axum::serve(listener(), app()).await; }}
"#
        ),
    );
    has(&d, "GET /with-a root strict app::h");
    has(&d, "GET /without-a root strict app::h");
    limited(&d, "cfg-dependent definitions");
}

/// 같은 이름의 `#[cfg(not(test))] mod api`와 `#[cfg(test)] mod api`는 한 모듈로 합쳐지고 모듈 정점의 조건이
/// 빈다 — 선언(묶음)마다의 조건을 보지 않으면 테스트 선언의 라우트·상수·임포트가 `tests: excluded`인 문서에
/// 실린다. 테스트 선언에만 있는 하위 모듈도 같다. 선언 순서와 무관하다.
#[test]
fn cfg_split_modules_drop_the_test_declaration() {
    let prod = r#"
#[cfg(not(test))]
mod api {
    use axum::{routing::get, Router};
    const P: &str = "/live";
    async fn h() {}
    pub fn app() -> Router { Router::new().route(P, get(h)) }
}
"#;
    let test = r#"
#[cfg(test)]
mod api {
    use axum::{routing::post as get, Router};
    const P: &str = "/fixture";
    async fn h() {}
    pub fn app() -> Router { Router::new().route(P, get(h)).merge(deep::more()) }
    pub mod deep {
        use axum::{routing::get, Router};
        async fn h() {}
        pub fn more() -> Router { Router::new().route("/deep-fixture", get(h)) }
        pub async fn run() { axum::serve(super::super::listener(), more()).await; }
    }
}
"#;
    let rest =
        "fn listener() {}\npub async fn run() { axum::serve(listener(), api::app()).await; }\n";
    for (tag, first, second) in [("cfgmod", prod, test), ("cfgmodrev", test, prod)] {
        let d = axum(tag, &format!("{first}{second}{rest}"));
        lacks_channel(&d, "/fixture");
        lacks_channel(&d, "/deep-fixture");
        let r = rows(&d);
        assert_eq!(r.len(), 1, "{tag}: {r:#?}");
        // 갈린 모듈의 정점 ID는 선언마다 따로다(`api::@..::h`) — 운영 선언의 핸들러 하나로 정해진다.
        assert!(
            r[0].starts_with("GET /live root strict app::api::@") && r[0].ends_with("::h"),
            "{tag}: {r:#?}"
        );
        assert!(
            !r.iter().any(|x| x.contains(" dynamic")),
            "{tag}: the production constant and import are the only ones: {r:#?}"
        );
    }
}

/// 같은 파일을 두 모듈로 실으면 그 파일의 클로저 핸들러는 모듈마다의 함수가 감싼다 — 자리만으로 고르면 두
/// 등록이 모두 `a::app`의 것이 된다.
#[test]
fn one_file_mounted_as_two_modules_keeps_both_closure_owners() {
    let dir = temp_crate(
        "samefile",
        &[("axum", "0.8.9")],
        "#[path = \"same.rs\"]\npub mod a;\n#[path = \"same.rs\"]\npub mod b;\n",
    );
    std::fs::write(
        dir.join("app/src/same.rs"),
        "use axum::{routing::get, Router};\nfn listener() {}\npub async fn app() {\n    let r = Router::new().route(\"/shared\", get(|| async {}));\n    axum::serve(listener(), r).await;\n}\n",
    )
    .unwrap();
    let d = routes::routes(&dir, "test", &RouteOptions { framework: None }).expect("routes");
    let _ = std::fs::remove_dir_all(&dir);
    let d = serde_json::to_value(&d).expect("serializes");
    has(&d, "GET /shared root strict app::a::app");
    has(&d, "GET /shared root strict app::b::app");
}

// ── 동사 ───────────────────────────────────────────────

/// 메서드 필터는 이름의 철자가 아니라 가리키는 상수로 정한다(Astra H15).
#[test]
fn axum_method_filter_follows_the_constant() {
    let d = axum(
        "filter",
        r#"
use axum::{routing::{on, MethodFilter}, Router};
async fn h() {}
const GET: MethodFilter = MethodFilter::POST;
const BOTH: MethodFilter = MethodFilter::PUT.or(MethodFilter::DELETE);
pub fn run(runtime: MethodFilter) {
    let app: Router = Router::new()
        .route("/x", on(GET, h))
        .route("/both", on(BOTH, h))
        .route("/direct", on(MethodFilter::PATCH, h))
        .route("/runtime", on(runtime, h));
    let _svc = app.into_make_service();
}
"#,
    );
    has(&d, "POST /x root strict app::h");
    assert!(!rows(&d).iter().any(|r| r.starts_with("GET /x")));
    has(&d, "PUT /both root strict app::h");
    has(&d, "DELETE /both root strict app::h");
    has(&d, "PATCH /direct root strict app::h");
    // 읽지 못한 필터는 동사를 지어내지 않는다.
    has(&d, "ANY /runtime root strict app::h");
    limited(&d, "its methods are unknown");
}

/// 메서드 필터 상수도 경로 상수와 같은 증명 규칙이다 — `const`와 `static`을 한 이름의 선언으로 함께 본다.
/// `#[cfg(windows)] const FILTER = GET` 옆 `#[cfg(not(windows))] static FILTER = POST`에서 `const`만 세면
/// unix에서 POST로 등록되는 라우트가 GET으로 확정됐다. 갈린 값·하나뿐인 조건부 선언·임포트 대안·`static mut`는
/// 동사를 모르는 등록이고, 모든 빌드를 나눠 가진 선언들(`windows`·`not(windows)`)의 같은 값과 테스트 밖에서 늘 있는
/// 선언은 확정한다. 선언 순서와 무관하다.
#[test]
fn axum_method_filter_constants_are_not_folded_without_proof() {
    let konst = "#[cfg(windows)]\nconst FILTER: MethodFilter = MethodFilter::GET;\n#[cfg(windows)]\nconst ALT: MethodFilter = MethodFilter::GET;\n#[cfg(not(windows))]\nconst SAME: MethodFilter = MethodFilter::PUT;\n";
    let other = "#[cfg(not(windows))]\nstatic FILTER: MethodFilter = MethodFilter::POST;\n#[cfg(not(windows))]\nuse defaults::ALT;\n#[cfg(windows)]\nstatic SAME: MethodFilter = MethodFilter::PUT;\n";
    for (tag, first, second) in [("filtercfg", konst, other), ("filtercfgrev", other, konst)] {
        let d = axum(
            tag,
            &format!(
                r#"
use axum::{{routing::{{on, MethodFilter}}, Router}};
async fn h() {{}}
{first}{second}
mod defaults {{ pub const ALT: axum::routing::MethodFilter = axum::routing::MethodFilter::DELETE; }}
#[cfg(unix)]
const SINGLE: MethodFilter = MethodFilter::PATCH;
#[cfg(not(test))]
static PROVEN: MethodFilter = MethodFilter::DELETE;
static mut MUTABLE: MethodFilter = MethodFilter::HEAD;
static PLAIN: MethodFilter = MethodFilter::OPTIONS;
pub fn run() {{
    let app: Router = Router::new()
        .route("/split", on(FILTER, h))
        .route("/alt", on(ALT, h))
        .route("/single", on(SINGLE, h))
        .route("/mutable", on(unsafe {{ MUTABLE }}, h))
        .route("/same", on(SAME, h))
        .route("/proven", on(PROVEN, h))
        .route("/plain", on(PLAIN, h));
    let _svc = app.into_make_service();
}}
"#
            ),
        );
        for channel in ["/split", "/alt", "/single", "/mutable"] {
            has(&d, &format!("ANY {channel} root strict app::h"));
        }
        has(&d, "PUT /same root strict app::h");
        has(&d, "DELETE /proven root strict app::h");
        has(&d, "OPTIONS /plain root strict app::h");
        let r = rows(&d);
        assert_eq!(r.len(), 7, "{tag}: {r:#?}");
        limited(&d, "its methods are unknown");
    }
}

/// 조건부 선언이 둘이어도 모든 빌드를 덮는다는 증명은 아니다. `#[cfg(windows)] const FILTER = GET`과
/// `#[cfg(target_os = "android")] const FILTER = GET`은 linux에 없고, 그 빌드의 `FILTER`는 `use defaults::*;`가
/// 들인 POST다 — 두 선언의 값이 같다고 GET으로 확정하면 linux의 라우트가 틀린 메서드로 나갔다. 글롭이 없어도, 경로
/// 상수여도, `unix`·`windows`처럼 함께 참일 수 없을 뿐 나머지 빌드를 남기는 쌍이어도 확정하지 않는다. 서로 여집합인
/// 쌍(`cfg(X)`·`cfg(not(X))`)과 그것을 더 쪼갠 분할은 확정한다. 선언 순서와 무관하다.
#[test]
fn axum_cfg_constants_need_an_exhaustive_set_of_declarations() {
    let windows = "#[cfg(windows)]\nconst FILTER: MethodFilter = MethodFilter::GET;\n#[cfg(windows)]\nconst BARE: MethodFilter = MethodFilter::GET;\n#[cfg(windows)]\nconst PATH: &str = \"/path-gap\";\n#[cfg(windows)]\nconst FULL: MethodFilter = MethodFilter::PUT;\n#[cfg(all(unix , feature = \"a\"))]\nconst PARTS: &str = \"/parts\";\n#[cfg(unix)]\nconst FAMILY: MethodFilter = MethodFilter::GET;\n";
    let android = "#[cfg(target_os = \"android\")]\nconst FILTER: MethodFilter = MethodFilter::GET;\n#[cfg(target_os = \"android\")]\nconst BARE: MethodFilter = MethodFilter::GET;\n#[cfg(target_os = \"android\")]\nconst PATH: &str = \"/path-gap\";\n#[cfg(not(windows))]\nconst FULL: MethodFilter = MethodFilter::PUT;\n#[cfg(not(unix))]\nconst PARTS: &str = \"/parts\";\n#[cfg(all(unix , not(feature = \"a\")))]\nconst PARTS: &str = \"/parts\";\n#[cfg(windows)]\nconst FAMILY: MethodFilter = MethodFilter::GET;\n";
    for (tag, first, second) in [
        ("cfgsets", windows, android),
        ("cfgsetsrev", android, windows),
    ] {
        let d = axum(
            tag,
            &format!(
                r#"
use axum::{{routing::{{get, on, MethodFilter}}, Router}};
async fn h() {{}}
mod defaults {{
    pub const FILTER: axum::routing::MethodFilter = axum::routing::MethodFilter::POST;
    pub const PATH: &str = "/path-default";
}}
use defaults::*;
{first}{second}
pub fn run() {{
    let app: Router = Router::new()
        .route("/verb", on(FILTER, h))
        .route("/bare", on(BARE, h))
        .route("/family", on(FAMILY, h))
        .route("/full", on(FULL, h))
        .route(PATH, get(h))
        .route(PARTS, get(h));
    let _svc = app.into_make_service();
}}
"#
            ),
        );
        for channel in ["/verb", "/bare", "/family"] {
            has(&d, &format!("ANY {channel} root strict app::h"));
        }
        has(&d, "PUT /full root strict app::h");
        has(&d, "GET /parts root strict app::h");
        lacks_channel(&d, "/path-gap");
        lacks_channel(&d, "/path-default");
        let r = rows(&d);
        assert!(
            r.iter()
                .any(|x| x.starts_with("GET PATH ") && x.contains(" dynamic")),
            "{tag}: {r:#?}"
        );
        assert_eq!(r.len(), 6, "{tag}: {r:#?}");
        limited(&d, "its methods are unknown");
        let l = limitations(&d);
        assert!(
            l.iter().any(|x| x.starts_with("route-coverage:")),
            "{tag}: {l:#?}"
        );
    }
}

/// 인라인으로 갈린 모듈의 자식 파일도 제 선언의 디렉터리에서 읽는다 — `#[cfg(test)] #[path = "fake"] mod api {
/// pub mod child; }` 옆 일반 빌드의 `#[path = "real"]` 선언이 있으면 서버가 올리는 것은 `real/child.rs`의
/// `/live`다. 두 본문이 먼저 적힌 선언의 파일을 읽으면 선언 순서에 따라 테스트용 `/mock`이 사실로 나갔다.
#[test]
fn cfg_split_inline_modules_read_their_own_child_files() {
    let fake = "#[cfg(test)]\n#[path = \"fake\"]\nmod api { pub mod child; }\n";
    let real = "#[cfg(not(test))]\n#[path = \"real\"]\nmod api { pub mod child; }\n";
    let child = |path: &str| {
        format!(
            "use axum::{{routing::get, Router}};\nasync fn h() {{}}\npub fn app() -> Router {{ Router::new().route(\"{path}\", get(h)) }}\n"
        )
    };
    for (tag, first, second) in [("inlinesplit", fake, real), ("inlinesplitrev", real, fake)] {
        let src = format!(
            "{first}{second}pub fn run() {{ let _svc = api::child::app().into_make_service(); }}\n"
        );
        let dir = temp_crate(tag, &[("axum", "0.8.9")], &src);
        for (file, path) in [("fake", "/mock"), ("real", "/live")] {
            let at = dir.join("app/src").join(file);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("child.rs"), child(path)).unwrap();
        }
        let d = routes::routes(&dir, "test", &RouteOptions { framework: None }).expect("routes");
        let _ = std::fs::remove_dir_all(&dir);
        let d = serde_json::to_value(&d).expect("serializes");
        let r = rows(&d);
        assert_eq!(r.len(), 1, "{tag}: {r:#?}");
        assert!(r[0].starts_with("GET /live root"), "{tag}: {r:#?}");
        lacks_channel(&d, "/mock");
    }
}

/// `match` 팔의 `#[cfg(test)]`도 문장의 것과 같다 — 운영 빌드에 없는 팔의 등록은 읽지 않는다. 읽으면 테스트용
/// `/mock`이 운영 라우트로 나갔다. 남은 팔의 등록은 그대로다.
#[test]
fn test_only_match_arms_are_not_evaluated() {
    for (tag, src) in [
        (
            "armaxum",
            r#"
use axum::{routing::get, Router};
async fn h() {}
pub fn run(flag: bool) {
    let app: Router = match flag {
        #[cfg(test)]
        true => Router::new().route("/mock", get(h)),
        _ => Router::new().route("/live", get(h)),
    };
    let _svc = app.into_make_service();
}
"#,
        ),
        (
            "armactix",
            r#"
use actix_web::{web, App, HttpResponse, HttpServer};
async fn h() -> HttpResponse { HttpResponse::Ok().finish() }
pub fn run(flag: bool) {
    let _ = HttpServer::new(move || match flag {
        #[cfg(test)]
        true => App::new().route("/mock", web::get().to(h)),
        _ => App::new().route("/live", web::get().to(h)),
    });
}
"#,
        ),
    ] {
        let d = if tag == "armaxum" {
            axum(tag, src)
        } else {
            actix(tag, src)
        };
        let r = rows(&d);
        assert_eq!(r.len(), 1, "{tag}: {r:#?}");
        assert!(r[0].starts_with("GET /live root"), "{tag}: {r:#?}");
        lacks_channel(&d, "/mock");
    }
}

// ── 정규화 ─────────────────────────────────────────────

/// 한 라우터를 감싼 경로 정규화는 다른 라우터의 끝 슬래시 규칙을 바꾸지 않는다(Astra M06).
#[test]
fn axum_normalize_path_applies_to_the_wrapped_router_only() {
    let d = axum(
        "normscope",
        &format!(
            r#"{AXUM_HEAD}
use tower_http::normalize_path::NormalizePath;
pub fn plain() {{
    let app: Router = Router::new().route("/plain", get(h));
    let _svc = app.into_make_service();
}}
pub fn wrapped() {{
    let other: Router = Router::new().route("/wrapped", get(h));
    let svc = NormalizePath::trim_trailing_slash(other);
    let _svc = axum::ServiceExt::<axum::extract::Request>::into_make_service(svc);
}}
"#
        ),
    );
    has(&d, "GET /plain root strict app::h");
    has(&d, "GET /wrapped root optional app::h");
}

// ── 평탄화 예산 ──────────────────────────────────────────

/// 같은 하위 라우터를 두 번씩 nest하는 사슬은 지수로 커진다 — 값은 공유하고 평탄화는
/// 예산에서 멈춰 한계를 낸다(Opus M3, Astra M12).
#[test]
fn axum_repeated_nesting_is_shared_and_capped() {
    let mut src = String::from(AXUM_HEAD);
    src.push_str("fn r0() -> Router { Router::new().route(\"/leaf\", get(h)) }\n");
    src.push_str("fn e0() -> Router { Router::new() }\n");
    for n in 1..=40 {
        src.push_str(&format!(
            "fn r{n}() -> Router {{ Router::new().nest(\"/a\", r{p}()).nest(\"/b\", r{p}()) }}\n",
            p = n - 1
        ));
        src.push_str(&format!(
            "fn e{n}() -> Router {{ Router::new().nest(\"/a\", e{p}()).nest(\"/b\", e{p}()) }}\n",
            p = n - 1
        ));
    }
    src.push_str("pub async fn run() { axum::serve(listener(), r40()).await; }\n");
    src.push_str("pub async fn empty() { axum::serve(listener(), e40()).await; }\n");
    let started = std::time::Instant::now();
    let d = axum("nesting", &src);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "took {:?}",
        started.elapsed()
    );
    limited(
        &d,
        "route-template-expansion-capped: router flattening stopped",
    );
    assert!(d["facts"].as_array().unwrap().len() <= 60_000);
}

// ── actix ──────────────────────────────────────────────

const ACTIX_HEAD: &str = "use actix_web::{web, App};\nasync fn h() -> &'static str { \"\" }\n";

fn group_of(doc: &Value, channel: &str) -> Option<Value> {
    doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["channel"] == channel)
        .and_then(|f| f.pointer("/order/group").cloned())
}

fn index_of(doc: &Value, channel: &str) -> Option<Value> {
    doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["channel"] == channel)
        .and_then(|f| f.pointer("/order/index").cloned())
}

/// 옮겨 간 App의 과거 상태는 서버가 아니다. 같은 이름으로 만든 두 App은 둘 다 남는다
/// (Astra M05, Opus H4).
#[test]
fn actix_apps_are_tracked_by_constructor() {
    let d = actix(
        "appid",
        &format!(
            r#"{ACTIX_HEAD}
pub fn moved() {{
    let a = App::new().route("/a", web::get().to(h));
    let b = a.route("/b", web::post().to(h));
    drop(b);
}}
pub fn same_name() {{
    let app = App::new().route("/first", web::get().to(h));
    drop(app);
    let app = App::new().route("/second", web::get().to(h));
    drop(app);
}}
"#
        ),
    );
    assert_eq!(
        d["facts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["channel"] == "/a")
            .count(),
        1,
        "{:#?}",
        rows(&d)
    );
    assert_eq!(group_of(&d, "/a"), group_of(&d, "/b"));
    assert_eq!(index_of(&d, "/a"), Some(Value::from(0)));
    assert_eq!(index_of(&d, "/b"), Some(Value::from(1)));
    has(&d, "GET /first root strict app::h");
    has(&d, "GET /second root strict app::h");
    assert_ne!(group_of(&d, "/first"), group_of(&d, "/second"));
}

/// 조건부 등록, App 팩토리, 앞쪽 `return`은 남기거나 한계로 낸다(Opus H4).
#[test]
fn actix_conditional_factory_and_early_return() {
    let d = actix(
        "actixcond",
        &format!(
            r#"{ACTIX_HEAD}
pub fn conditional(debug: bool) {{
    let mut app = App::new().route("/always", web::get().to(h));
    if debug {{
        app = app.route("/dbg", web::get().to(h));
    }}
    drop(app);
}}
fn mk() -> App<()> {{ App::new().route("/made", web::get().to(h)) }}
pub fn factory() {{
    let app = mk().route("/kk", web::get().to(h));
    drop(app);
}}
fn pick(y: bool) -> actix_web::Scope {{
    if y {{
        return web::scope("/one").route("/x", web::get().to(h));
    }}
    web::scope("/two").route("/x", web::get().to(h))
}}
pub fn early() {{
    let app = App::new().service(pick(true));
    drop(app);
}}
pub fn assigned() {{
    let mut s = web::scope("/s");
    s = s.route("/x", web::get().to(h));
    let app = App::new().service(s);
    drop(app);
}}
"#
        ),
    );
    has(&d, "GET /always root strict app::h");
    has(&d, "GET /dbg root strict app::h");
    limited(&d, "a conditional or repeated registration");
    has(&d, "GET /made root strict app::h");
    has(&d, "GET /kk root strict app::h");
    assert_eq!(group_of(&d, "/made"), group_of(&d, "/kk"));
    // 가지마다 다른 스코프를 돌려주는 함수는 하나를 고르지 않는다.
    limited(&d, "a service the analyzer could not evaluate");
    has(&d, "GET /s/x root strict app::h");
}

/// 가지마다 다른 App이어도 뒤따르는 공통 등록은 어느 쪽에든 붙는다 — 예전에는 서로 다른 App을 합치지 못해
/// `/always`가 사실도 한계도 없이 사라졌다. 가지 안의 등록은 조건부로 남고, 선언 순서(대입·식)와 무관하다.
#[test]
fn actix_conditional_app_values_keep_later_registrations() {
    let d = actix(
        "actixapps",
        &format!(
            r#"{ACTIX_HEAD}
pub fn reassigned(debug: bool) {{
    let mut app = App::new();
    if debug {{
        app = App::new().route("/dbg", web::get().to(h));
    }}
    let app = app.route("/always", web::get().to(h));
    drop(app);
}}
pub fn chosen(debug: bool) {{
    let app = if debug {{
        App::new().route("/left", web::get().to(h))
    }} else {{
        App::new().route("/right", web::get().to(h))
    }};
    let app = app.route("/both", web::get().to(h));
    drop(app);
}}
"#
        ),
    );
    has(&d, "GET /always root strict app::h");
    has(&d, "GET /dbg root strict app::h");
    assert_eq!(group_of(&d, "/always"), group_of(&d, "/dbg"));
    for channel in ["/left", "/right", "/both"] {
        has(&d, &format!("GET {channel} root strict app::h"));
    }
    assert_eq!(group_of(&d, "/left"), group_of(&d, "/both"));
    assert_eq!(group_of(&d, "/right"), group_of(&d, "/both"));
    assert_ne!(group_of(&d, "/always"), group_of(&d, "/both"));
    assert_eq!(rows(&d).len(), 5, "{:#?}", rows(&d));
    limited(&d, "a conditional or repeated registration");
}

/// 분기가 이어져도 합친 App은 하나다 — 분기마다 지금까지의 등록을 새 App으로 복사해 견주지 않는다. 등록은
/// 한 번씩만 나오고 모두 같은 order group이다.
#[test]
fn actix_repeated_branch_reassignments_share_one_app() {
    const BRANCHES: usize = 400;
    let mut src = String::from(ACTIX_HEAD);
    src.push_str(
        "pub fn build(flags: &[bool]) {\n    let mut app = App::new().route(\"/base\", web::get().to(h));\n",
    );
    for n in 0..BRANCHES {
        src.push_str(&format!(
            "    if flags[{n}] {{ app = App::new().route(\"/r{n}\", web::get().to(h)); }}\n"
        ));
    }
    src.push_str("    let app = app.route(\"/always\", web::get().to(h));\n    drop(app);\n}\n");
    let started = std::time::Instant::now();
    let d = actix("actixbranches", &src);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "took {:?}",
        started.elapsed()
    );
    let r = rows(&d);
    assert_eq!(r.len(), BRANCHES + 2, "{r:#?}");
    let group = group_of(&d, "/always");
    for channel in ["/base", "/r0", "/r199", "/r399"] {
        has(&d, &format!("GET {channel} root strict app::h"));
        assert_eq!(group_of(&d, channel), group, "{channel}");
    }
    limited(&d, "a conditional or repeated registration");
}

/// 가지 안에서 맞바꾼 두 App은 합친 뒤에도 App 둘이다 — 한 이름의 결과를 다른 이름도 가리키는 누적기에 그대로
/// 이으면 두 이름이 서로를 후보로 삼아 둘 다 "따로 내지 않는다"가 되고, `/first`와 `/second`가 사실도 한계도 없이
/// 사라졌다. 두 등록은 서로 다른 order group으로 남는다. 선언 순서와 무관하다.
#[test]
fn actix_swapped_apps_keep_both_registration_groups() {
    let a = "    let mut a = App::new();\n    if x { a = App::new(); }\n";
    let b = "    let mut b = App::new();\n    if y { b = App::new(); }\n";
    for (tag, first, second) in [("actixswap", a, b), ("actixswaprev", b, a)] {
        let d = actix(
            tag,
            &format!(
                r#"{ACTIX_HEAD}
pub fn build(x: bool, y: bool, z: bool) {{
{first}{second}    if z {{ let tmp = a; a = b; b = tmp; }}
    let _a = a.route("/first", web::get().to(h));
    let _b = b.route("/second", web::get().to(h));
}}
pub fn three(z: bool) {{
    let mut p = App::new().route("/p", web::get().to(h));
    if z {{ p = App::new().route("/p2", web::get().to(h)); }}
    let mut q = App::new().route("/q", web::get().to(h));
    if z {{ q = App::new().route("/q2", web::get().to(h)); }}
    let mut r = App::new().route("/r", web::get().to(h));
    if z {{ r = App::new().route("/r2", web::get().to(h)); }}
    if z {{ let tmp = p; p = q; q = r; r = tmp; }}
    let _p = p.route("/p-after", web::get().to(h));
    let _q = q.route("/q-after", web::get().to(h));
    let _r = r.route("/r-after", web::get().to(h));
}}
pub fn asymmetric(x: bool, z: bool) {{
    let mut c = App::new();
    if x {{ c = App::new(); }}
    let mut d = App::new();
    if z {{ let tmp = c; c = d; d = tmp; }}
    let _c = c.route("/c-after", web::get().to(h));
    let _d = d.route("/d-after", web::get().to(h));
}}
"#
            ),
        );
        has(&d, "GET /first root strict app::h");
        has(&d, "GET /second root strict app::h");
        assert_ne!(group_of(&d, "/first"), group_of(&d, "/second"), "{tag}");
        // 세 App을 돌려 묶어도 뒤의 등록은 저마다의 App에 남고, 앞의 등록은 그 이름이 될 수 있는 App마다 남는다.
        let after = ["/p-after", "/q-after", "/r-after"].map(|c| group_of(&d, c));
        assert!(
            after[0] != after[1] && after[1] != after[2] && after[0] != after[2],
            "{tag}: {after:?}"
        );
        // 한쪽만 이미 합친 App이어도 두 이름이 그 누적기 하나로 모이지 않는다.
        has(&d, "GET /c-after root strict app::h");
        has(&d, "GET /d-after root strict app::h");
        assert_ne!(group_of(&d, "/c-after"), group_of(&d, "/d-after"), "{tag}");
        let r = rows(&d);
        for channel in ["/p", "/p2", "/q", "/q2", "/r", "/r2"] {
            assert!(
                r.iter().any(|x| x.starts_with(&format!("GET {channel} "))),
                "{tag}: {channel} is kept: {r:#?}"
            );
        }
        limited(&d, "a conditional or repeated registration");
    }
}

/// 합친 App으로 이어진 누적기라도 그 뒤에 다시 쓰이면 살아 있는 App이다. 안쪽 식(`a = if y { a } else {
/// App::new() }`)이 한 가지에서 `a`의 누적기를 소비해도 다른 가지는 그 누적기를 그대로 들고 있어, 바깥 합류점이
/// 그것을 결과로 다시 쓴다 — 소비 표시를 그대로 두면 함수의 App이 하나도 남지 않아 `/early`와 `/always`가 사실도
/// 한계도 없이 사라졌다. 가지 순서(`if z`·`if !z`), `else if`·중첩 `if` 안의 맞바꿈, `match`, 빠져나가는 가지가
/// 소비한 App에 이어지는 등록도 같다.
#[test]
fn actix_apps_consumed_in_one_branch_stay_live_in_the_others() {
    let a = "    let mut a = App::new();\n    if x { a = App::new(); }\n";
    let b = "    let mut b = App::new();\n    if y { b = App::new(); }\n";
    for (tag, first, second) in [("actixnest", a, b), ("actixnestrev", b, a)] {
        let d = actix(
            tag,
            &format!(
                r#"{ACTIX_HEAD}
pub fn nested(x: bool, y: bool, z: bool) {{
    let mut a = App::new();
    if x {{ a = App::new(); }}
    if z {{ a = a.route("/early", web::get().to(h)); }}
    else {{ a = if y {{ a }} else {{ App::new() }}; }}
    let _a = a.route("/always", web::get().to(h));
}}
pub fn nested_flipped(x: bool, y: bool, z: bool) {{
    let mut a = App::new();
    if x {{ a = App::new(); }}
    if !z {{ a = if y {{ a }} else {{ App::new() }}; }}
    else {{ a = a.route("/early-flipped", web::get().to(h)); }}
    let _a = a.route("/always-flipped", web::get().to(h));
}}
pub fn matched(n: u8, x: bool, y: bool) {{
    let mut a = App::new();
    if x {{ a = App::new(); }}
    match n {{
        0 => {{ a = a.route("/early-match", web::get().to(h)); }}
        1 => {{ a = if y {{ a }} else {{ App::new() }}; }}
        _ => {{}}
    }}
    let _a = a.route("/always-match", web::get().to(h));
}}
pub fn else_if_swap(x: bool, y: bool, z: bool) {{
{first}{second}    if z {{}} else if x {{ let tmp = a; a = b; b = tmp; }}
    let _a = a.route("/first", web::get().to(h));
    let _b = b.route("/second", web::get().to(h));
}}
pub fn inner_swap(x: bool, y: bool, z: bool) {{
{first}{second}    if z {{ if x {{ let tmp = a; a = b; b = tmp; }} }} else {{}}
    let _a = a.route("/first-inner", web::get().to(h));
    let _b = b.route("/second-inner", web::get().to(h));
}}
pub fn plain_swap(x: bool, z: bool) {{
    let mut a = App::new();
    let mut b = App::new();
    if z {{}} else if x {{ let tmp = a; a = b; b = tmp; }}
    let _a = a.route("/first-plain", web::get().to(h));
    let _b = b.route("/second-plain", web::get().to(h));
}}
pub fn leaves(y: bool, z: bool) {{
    let a = App::new().route("/kept", web::get().to(h));
    if z {{
        let moved = if y {{ a }} else {{ App::new() }};
        let _served = moved.route("/moved", web::get().to(h));
        return;
    }}
    let _a = a.route("/after-return", web::get().to(h));
}}
"#
            ),
        );
        for channel in [
            "/early",
            "/always",
            "/early-flipped",
            "/always-flipped",
            "/early-match",
            "/always-match",
            "/first",
            "/second",
            "/first-inner",
            "/second-inner",
            "/first-plain",
            "/second-plain",
            "/kept",
            "/moved",
            "/after-return",
        ] {
            has(&d, &format!("GET {channel} root strict app::h"));
        }
        // 조건부 등록과 그 뒤의 공통 등록은 같은 App이고, 맞바꾼 두 App은 여전히 둘이다.
        for (early, always) in [
            ("/early", "/always"),
            ("/early-flipped", "/always-flipped"),
            ("/early-match", "/always-match"),
        ] {
            assert_eq!(group_of(&d, early), group_of(&d, always), "{tag}: {early}");
        }
        assert_ne!(group_of(&d, "/first"), group_of(&d, "/second"), "{tag}");
        assert_ne!(
            group_of(&d, "/first-inner"),
            group_of(&d, "/second-inner"),
            "{tag}"
        );
        assert_ne!(
            group_of(&d, "/first-plain"),
            group_of(&d, "/second-plain"),
            "{tag}"
        );
        // 빠져나가는 가지가 가져간 App과 이어지는 App은 따로 남고, 앞의 등록은 이어지는 App에 있다.
        assert_ne!(
            group_of(&d, "/moved"),
            group_of(&d, "/after-return"),
            "{tag}"
        );
        let r = rows(&d);
        assert!(
            r.iter().filter(|x| x.starts_with("GET /kept ")).count() >= 1,
            "{tag}: {r:#?}"
        );
        limited(&d, "a conditional or repeated registration");
    }
}

/// App은 `Copy`가 아니다 — `let mut b = a;` 뒤로 그 App을 든 이름은 `b`뿐이다. `a`가 그 누적기를 여전히 든다고
/// 보면, `b`의 갈린 대입이 그것을 소비한 뒤에도 다음 합류점이 `a`의 것으로 되살려 `NormalizePath`도 뒤의 등록도
/// 없는 App이 서버 하나로 더 나왔다(같은 자리의 `/before`가 `strict`와 `optional` 두 사실). 대입(`b = a;`)과 메서드
/// 수신자(`let mut b = a.route(..);`)로 옮긴 이름도 같다.
#[test]
fn actix_moved_apps_leave_their_old_names() {
    let tail = r#"    if x { b = App::new(); }
    if y { b = b.route("/second", web::get().to(h)); }
    let _app = b.route("/always", web::get().to(h)).wrap(NormalizePath::trim());
"#;
    let flipped = r#"    if !x {} else { b = App::new(); }
    if !y {} else { b = b.route("/second", web::get().to(h)); }
    let _app = b.route("/always", web::get().to(h)).wrap(NormalizePath::trim());
"#;
    for (tag, moved, tail) in [
        (
            "actixmovelet",
            "    let a = App::new().route(\"/before\", web::get().to(h));\n    let mut b = a;\n",
            tail,
        ),
        (
            "actixmoveletflip",
            "    let a = App::new().route(\"/before\", web::get().to(h));\n    let mut b = a;\n",
            flipped,
        ),
        (
            "actixmoveassign",
            "    let a = App::new().route(\"/before\", web::get().to(h));\n    let mut b;\n    b = a;\n",
            tail,
        ),
        (
            "actixmoveparen",
            "    let a = App::new().route(\"/before\", web::get().to(h));\n    let mut b = (a);\n",
            tail,
        ),
        (
            "actixmovemethod",
            "    let a = App::new();\n    let mut b = a.route(\"/before\", web::get().to(h));\n",
            tail,
        ),
        (
            "actixmovechain",
            "    let a = App::new().route(\"/before\", web::get().to(h));\n    let c = a;\n    let mut b = c;\n",
            tail,
        ),
        // 가지의 값으로 옮긴 이름 — 한 가지만 옮겨도 그 뒤로는 쓸 수 없는 이름이다.
        (
            "actixmovevalue",
            "    let a = App::new().route(\"/before\", web::get().to(h));\n    let mut b = if x { a } else { App::new() };\n",
            tail,
        ),
        (
            "actixmovearm",
            "    let a = App::new().route(\"/before\", web::get().to(h));\n    let mut b = match y { true => { a } _ => App::new() };\n",
            tail,
        ),
        (
            "actixmovevaluemethod",
            "    let a = App::new();\n    let mut b = if x { a.route(\"/before\", web::get().to(h)) } else { a };\n",
            tail,
        ),
    ] {
        let d = actix(
            tag,
            &format!(
                "use actix_web::middleware::NormalizePath;\n{ACTIX_HEAD}\
                 pub fn serve(x: bool, y: bool) {{\n{moved}{tail}}}\n"
            ),
        );
        let r = rows(&d);
        // 등록마다 사실 하나고, 모두 미들웨어를 단 한 App의 것이다.
        for channel in ["/before", "/second", "/always"] {
            let of: Vec<&String> = r
                .iter()
                .filter(|x| x.split(' ').nth(1) == Some(channel))
                .collect();
            assert_eq!(
                of,
                [&format!("GET {channel} root optional app::h")],
                "{tag}: {r:#?}"
            );
        }
        assert_eq!(
            group_of(&d, "/before"),
            group_of(&d, "/always"),
            "{tag}: {r:#?}"
        );
        assert_eq!(
            group_of(&d, "/second"),
            group_of(&d, "/always"),
            "{tag}: {r:#?}"
        );
        limited(&d, "a conditional or repeated registration");
    }

    // 옮기지 않은 이름은 그대로다 — 가지 안에서만 옮긴 App은 그 가지 밖에서 여전히 그 이름의 것이다.
    let d = actix(
        "actixmovebranch",
        &format!(
            r#"{ACTIX_HEAD}
pub fn serve(x: bool) {{
    let a = App::new().route("/kept", web::get().to(h));
    if x {{
        let b = a;
        let _served = b.route("/inside", web::get().to(h));
        return;
    }}
    let _a = a.route("/after", web::get().to(h));
}}
"#
        ),
    );
    for channel in ["/kept", "/inside", "/after"] {
        has(&d, &format!("GET {channel} root strict app::h"));
    }
    assert_eq!(group_of(&d, "/kept"), group_of(&d, "/after"));

    // 식 안에서 묶은 같은 이름은 바깥 이름이 아니다 — 블록·팔이 제 `a`를 옮겨도 바깥 `a`의 등록은 이어진다.
    let d = actix(
        "actixmoveshadow",
        &format!(
            r#"{ACTIX_HEAD}
pub fn block(x: bool) {{
    let a = App::new().route("/outer", web::get().to(h));
    let _b = {{ let a = App::new(); a.route("/inner", web::get().to(h)) }};
    if x {{}}
    let _a = a.route("/later", web::get().to(h));
}}
pub fn arm(x: Option<App<()>>) {{
    let a = App::new().route("/outer-arm", web::get().to(h));
    let _b = match x {{ Some(a) => a, None => App::new() }};
    if true {{}}
    let _a = a.route("/later-arm", web::get().to(h));
}}
pub fn test_arm(x: bool) {{
    let a = App::new().route("/outer-test", web::get().to(h));
    let _b = match x {{ #[cfg(test)] true => a, _ => App::new() }};
    if x {{}}
    let _a = a.route("/later-test", web::get().to(h));
}}
"#
        ),
    );
    for (outer, later) in [
        ("/outer", "/later"),
        ("/outer-arm", "/later-arm"),
        ("/outer-test", "/later-test"),
    ] {
        has(&d, &format!("GET {outer} root strict app::h"));
        has(&d, &format!("GET {later} root strict app::h"));
        assert_eq!(group_of(&d, outer), group_of(&d, later), "{outer}");
    }
    has(&d, "GET /inner root strict app::h");
    assert_ne!(group_of(&d, "/inner"), group_of(&d, "/outer"));
}

/// 자리 식을 옮기지 않는 문장은 App을 그 이름에 그대로 둔다 — `let _ = a;`·`_ = a;`·`let ref r = a;`·`&a`와
/// 수신자를 빌려 보기만 하는 메서드(`a.type_id()`)다. 옮겼다고 보면 뒤의 `a.route("/after", ..).wrap(..)`가 모르는
/// 이름의 것이 돼, `/after`와 감싼 미들웨어가 사실도 한계도 없이 사라지고 `/before`만 `strict`로 남았다.
#[test]
fn actix_borrowed_or_ignored_apps_stay_usable() {
    for (tag, kept) in [
        ("actixkeepwild", "let _ = a;"),
        ("actixkeeptyped", "let _: &App<_> = &a;"),
        ("actixkeepinfer", "_ = a;"),
        ("actixkeepparen", "let _ = (a);"),
        ("actixkeepref", "let ref borrowed = a; let _ = borrowed;"),
        ("actixkeepborrow", "let _r = &a;"),
        ("actixkeepmethod", "let _id = a.type_id();"),
        ("actixkeepcall", "a.type_id();"),
    ] {
        let d = actix(
            tag,
            &format!(
                r#"use actix_web::middleware::NormalizePath;
use std::any::Any;
{ACTIX_HEAD}
pub fn serve() {{
    let a = App::new().route("/before", web::get().to(h));
    {kept}
    let _app = a.route("/after", web::get().to(h)).wrap(NormalizePath::trim());
}}
"#
            ),
        );
        let r = rows(&d);
        assert_eq!(
            r,
            [
                "GET /after root optional app::h",
                "GET /before root optional app::h"
            ],
            "{tag}"
        );
        assert_eq!(group_of(&d, "/before"), group_of(&d, "/after"), "{tag}");
    }

    // 값 식은 여전히 옮긴다 — 빌더 메서드의 결과를 버리면 그 App은 `a`에 남지 않는다.
    let d = actix(
        "actixkeepmoved",
        &format!(
            r#"use actix_web::middleware::NormalizePath;
{ACTIX_HEAD}
pub fn serve(x: bool, y: bool) {{
    let a = App::new().route("/before", web::get().to(h));
    let mut b = {{ a }};
    if x {{ b = App::new(); }}
    if y {{ b = b.route("/second", web::get().to(h)); }}
    let _app = b.route("/always", web::get().to(h)).wrap(NormalizePath::trim());
}}
"#
        ),
    );
    let r = rows(&d);
    let before: Vec<&String> = r.iter().filter(|x| x.contains(" /before ")).collect();
    assert_eq!(before, ["GET /before root optional app::h"], "{r:#?}");
}

/// 한 가지에서만 다른 이름으로 옮긴 App은 그 뒤로 옮겨 간 이름이다 — `if x { b = App::new(); } else { b = a; }`
/// 뒤의 `a`는 다시 쓸 수 없고, 그 등록은 합친 `b`의 조건부 등록으로만 남는다. `a`가 여전히 그 App을 든다고 보면
/// 다음 합류점이 되살려, 미들웨어도 뒤의 등록도 없는 App이 서버 하나로 더 나왔다(같은 자리의 `/before`가
/// `strict`와 `optional` 두 사실).
#[test]
fn actix_apps_moved_in_one_branch_are_not_a_second_server() {
    let second = "    if y { b = b.route(\"/second\", web::get().to(h)); }\n";
    for (tag, fork, tail) in [
        (
            "actixonearm",
            "if x { b = App::new(); } else { b = a; }",
            second,
        ),
        (
            "actixonearmrev",
            "if x { b = a; } else { b = App::new(); }",
            second,
        ),
        (
            "actixonearmmatch",
            "match x { true => { b = App::new(); } false => { b = a; } }",
            second,
        ),
        (
            "actixonearmnested",
            "if x { b = App::new(); } else if y { b = a; } else { b = App::new(); }",
            second,
        ),
        (
            "actixonearmtwice",
            "if x { b = App::new(); } else { b = a; }",
            "    if y { b = b.route(\"/second\", web::get().to(h)); }\n    if x {}\n    if y {}\n",
        ),
    ] {
        let d = actix(
            tag,
            &format!(
                r#"use actix_web::middleware::NormalizePath;
{ACTIX_HEAD}
pub fn serve(x: bool, y: bool) {{
    let a = App::new().route("/before", web::get().to(h));
    let mut b;
    {fork}
{tail}    let _app = b.route("/always", web::get().to(h)).wrap(NormalizePath::trim());
}}
"#
            ),
        );
        let r = rows(&d);
        for channel in ["/before", "/second", "/always"] {
            let of: Vec<&String> = r
                .iter()
                .filter(|x| x.split(' ').nth(1) == Some(channel))
                .collect();
            assert_eq!(
                of,
                [&format!("GET {channel} root optional app::h")],
                "{tag}: {r:#?}"
            );
        }
        assert_eq!(
            group_of(&d, "/before"),
            group_of(&d, "/always"),
            "{tag}: {r:#?}"
        );
        limited(&d, "a conditional or repeated registration");
    }

    // 다른 가지가 제 App으로 쓴 `a`는 따로 남는다 — 그 경로에서는 `a`가 서버 하나고, 아닌 경로에서만 `b`로 이어진다.
    for (tag, used) in [
        ("actixonearmserved", "keep(move || a);"),
        ("actixonearmborrowed", "keep(&a);"),
        (
            "actixonearmchained",
            "let _own = a.route(\"/own\", web::get().to(h));",
        ),
    ] {
        for (order, fork) in [
            (
                "",
                format!("if x {{ b = App::new(); {used} }} else {{ b = a; }}"),
            ),
            (
                "rev",
                format!("if x {{ b = a; }} else {{ b = App::new(); {used} }}"),
            ),
        ] {
            let tag = format!("{tag}{order}");
            let d = actix(
                &tag,
                &format!(
                    r#"use actix_web::middleware::NormalizePath;
{ACTIX_HEAD}
fn keep<T>(_: T) {{}}
pub fn serve(x: bool, y: bool) {{
    let a = App::new().route("/before", web::get().to(h));
    let mut b;
    {fork}
    if y {{ b = b.route("/second", web::get().to(h)); }}
    let _app = b.route("/always", web::get().to(h)).wrap(NormalizePath::trim());
}}
"#
                ),
            );
            let r = rows(&d);
            let mut before: Vec<&String> = r
                .iter()
                .filter(|x| x.split(' ').nth(1) == Some("/before"))
                .collect();
            before.sort();
            assert_eq!(
                before,
                [
                    "GET /before root optional app::h",
                    "GET /before root strict app::h"
                ],
                "{tag}: {r:#?}"
            );
            has(&d, "GET /always root optional app::h");
            assert_eq!(
                r.iter().filter(|x| x.contains(" /always ")).count(),
                1,
                "{tag}: {r:#?}"
            );
        }
    }
}

/// `ServiceConfig`는 넘긴 인자 위치의 매개변수로 따라가고, 설정 함수 본문의 `let`·
/// `unsafe`·`loop`·별칭을 읽는다(Astra M04, Opus H4).
#[test]
fn actix_service_config_delegation_and_statements() {
    let d = actix(
        "actixcfg",
        &format!(
            r#"{ACTIX_HEAD}
fn install(version: u8, cfg: &mut web::ServiceConfig) {{
    let _ = version;
    cfg.route("/v", web::get().to(h));
}}
fn config(cfg: &mut web::ServiceConfig) {{
    install(1, cfg);
    let _ = cfg.route("/let", web::get().to(h));
    unsafe {{
        cfg.route("/unsafe", web::get().to(h));
    }}
    let r = cfg;
    r.route("/alias", web::get().to(h));
    loop {{
        r.route("/loop", web::get().to(h));
        break;
    }}
    external::setup(r);
}}
pub fn build() {{
    let app = App::new().configure(config);
    drop(app);
}}
"#
        ),
    );
    for want in [
        "GET /v root strict app::h",
        "GET /let root strict app::h",
        "GET /unsafe root strict app::h",
        "GET /alias root strict app::h",
        "GET /loop root strict app::h",
    ] {
        has(&d, want);
    }
    limited(&d, "a conditional or repeated registration");
    limited(&d, "a configuration call the analyzer could not resolve");
}

/// 가드 생성자는 `use`로 펼친 원래 이름으로 읽는다(Astra H15).
#[test]
fn actix_guard_follows_the_import() {
    let d = actix(
        "guardalias",
        r#"
use actix_web::guard::Post as Get;
use actix_web::{guard, web, App};
async fn h() -> &'static str { "" }
fn custom() -> impl guard::Guard { guard::Header("x", "y") }
pub fn build() {
    let Put = custom;
    let app = App::new()
        .service(web::resource("/write").guard(Get()).to(h))
        .service(web::resource("/read").guard(guard::Get()).to(h))
        .service(web::resource("/local").guard(Put()).to(h));
    drop(app);
}
"#,
    );
    has(&d, "POST /write root strict app::h");
    assert!(!rows(&d).iter().any(|r| r.starts_with("GET /write")));
    has(&d, "GET /read root strict app::h");
    // 지역 이름 `Put`은 actix의 가드가 아니다 — 동사를 정하지 않는다.
    assert!(!rows(&d).iter().any(|r| r.starts_with("PUT /local")));
    assert!(
        d["facts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["channel"] == "/local" && f["method"] == "ANY" && f["narrowed"] == true),
        "{:#?}",
        d["facts"]
    );
}

/// actix도 지역 이름이 모듈 항목을 가리고, `web::resource(vec![..])`를 읽는다(Opus L2).
#[test]
fn actix_local_shadowing_and_vec_paths() {
    let d = actix(
        "actixshadow",
        &format!(
            r#"{ACTIX_HEAD}
const P: &str = "/outer";
async fn actual() -> &'static str {{ "" }}
pub fn build() {{
    const P: &str = "/inner";
    let h = actual;
    let app = App::new()
        .route(P, web::get().to(h))
        .service(web::resource(vec!["/v1", "/v2"]).to(actual));
    drop(app);
}}
"#
        ),
    );
    has(&d, "GET /inner root strict app::actual");
    lacks_channel(&d, "/outer");
    has(&d, "ANY /v1 root strict app::actual");
    has(&d, "ANY /v2 root strict app::actual");
}

/// 같은 스코프를 두 번씩 등록하는 사슬도 예산에서 멈춘다(Opus M3).
#[test]
fn actix_repeated_scopes_are_capped() {
    let mut src = String::from(ACTIX_HEAD);
    src.push_str(
        "fn s0() -> actix_web::Scope { web::scope(\"/l\").route(\"/leaf\", web::get().to(h)) }\n",
    );
    for n in 1..=40 {
        src.push_str(&format!(
            "fn s{n}() -> actix_web::Scope {{ web::scope(\"/a\").service(s{p}()).service(s{p}()) }}\n",
            p = n - 1
        ));
    }
    src.push_str("pub fn build() { let app = App::new().service(s40()); drop(app); }\n");
    let started = std::time::Instant::now();
    let d = actix("scopes", &src);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "took {:?}",
        started.elapsed()
    );
    limited(
        &d,
        "route-template-expansion-capped: service expansion stopped",
    );
}

/// 스코프가 1,000개를 넘거나 원소 합계가 10,000개를 넘는 문서는 isthmus가 문서째
/// 거부한다 — 넘는 스코프는 싣지 않고(그 한계는 문서 전체에 걸린다) 그 수를 적는다.
#[test]
fn limitation_scopes_stay_within_the_exchange_caps() {
    let mut src = String::from("use axum::{routing::get, Router};\nasync fn h() {}\n");
    for i in 0..1_100 {
        src.push_str(&format!(
            "pub fn r{i}() -> Router {{ Router::new().route(\"/한글{i}\", get(h)) }}\n"
        ));
    }
    let doc = axum("scope-cap", &src);
    let lines = doc["limitations"].as_array().unwrap().len();
    let scopes = doc["limitationScopes"].as_array().unwrap();
    assert_eq!(scopes.len(), 1_000, "{lines} limitation lines");
    let items: usize = scopes
        .iter()
        .map(|s| {
            [
                "templates",
                "templatePrefixes",
                "templateSuffixes",
                "methods",
            ]
            .iter()
            .map(|k| s[*k].as_array().map_or(0, Vec::len))
            .sum::<usize>()
        })
        .sum();
    assert!(items <= 10_000, "{items}");
    // 스코프의 한계 번호는 여전히 실제 한계 문장을 가리킨다.
    for s in scopes {
        assert!((s["limitationIndex"].as_u64().unwrap() as usize) < lines);
    }
    limited(
        &doc,
        "route-limitation-scopes-capped: 100 limitation scope(s)",
    );
}

/// 공백뿐이거나 제어 문자·줄 구분자(U+2028·U+2029)가 든 `--service`는 isthmus가 문서째 거부한다
/// (`isSafeNonEmptyString`) — 내기 전에 사용 오류(2)로 막는다. BOM은 ECMAScript `trim()`이 공백으로 본다.
#[test]
fn blank_client_service_is_a_usage_error() {
    let dir = temp_crate("blank-service", &[("reqwest", "0.13.5")], "pub fn f() {}\n");
    for blank in [
        "   ",
        "\u{a0}",
        "",
        "a\u{2028}b",
        "a\u{2029}b",
        "a\u{85}b",
        "a\u{7f}",
        "tab\there",
        "\u{feff}",
    ] {
        let argv: Vec<String> = [
            "routes",
            "--role",
            "client",
            "--service",
            blank,
            "--dir",
            dir.to_str().unwrap(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = rustograph::cli::run(&argv, &mut out, &mut err);
        assert_eq!(code, 2, "{blank:?}");
        assert!(out.is_empty(), "{blank:?}");
        assert!(
            String::from_utf8_lossy(&err).contains("--service must be a non-blank name"),
            "{blank:?}: {}",
            String::from_utf8_lossy(&err)
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 모듈 수준 상수도 조건을 증명할 때만 경로가 된다 — 함수 안의 상수와 같은 규칙이다. `#[cfg(windows)] const
/// PATH` 옆 `#[cfg(not(windows))] use defaults::PATH;`에서 상수 표에 있는 쪽만 고르면 unix에서 `/prod`로
/// 등록되는 라우트가 `/win`으로 확정됐고, 하나뿐인 `#[cfg(unix)]` 선언도 모듈에 두면 확정됐다. 모든 빌드를 나눠
/// 가진 선언들(`unix`·`not(unix)`)의 같은 리터럴과 `#[cfg(not(test))]`는 확정한다. 선언 순서와 무관하다.
#[test]
fn module_cfg_constants_are_not_folded_without_proof() {
    let konst = "#[cfg(windows)]\nconst PATH: &str = \"/win\";\n#[cfg(windows)]\nconst EXT: &str = \"/win-ext\";\n";
    let uses = "#[cfg(not(windows))]\nuse defaults::PATH;\n#[cfg(not(windows))]\nuse axum::EXT;\n";
    for (tag, first, second) in [("modcfg", konst, uses), ("modcfgrev", uses, konst)] {
        let d = axum(
            tag,
            &format!(
                r#"{AXUM_HEAD}
{first}{second}
mod defaults {{ pub const PATH: &str = "/prod"; }}
#[cfg(unix)]
const SINGLE: &str = "/single-unix";
#[cfg(unix)]
const SAME: &str = "/same";
#[cfg(not(unix))]
const SAME: &str = "/same";
#[cfg(not(test))]
const PROVEN: &str = "/proven";
pub async fn run() {{
    let app = Router::new()
        .route(PATH, get(h))
        .route(EXT, get(h))
        .route(SINGLE, get(h))
        .route(SAME, get(h))
        .route(PROVEN, get(h));
    axum::serve(listener(), app).await;
}}
"#
            ),
        );
        for channel in ["/win", "/win-ext", "/prod", "/single-unix"] {
            lacks_channel(&d, channel);
        }
        has(&d, "GET /same root strict app::h");
        has(&d, "GET /proven root strict app::h");
        let r = rows(&d);
        assert_eq!(
            r.iter().filter(|x| x.contains(" dynamic")).count(),
            3,
            "{tag}: {r:#?}"
        );
        limited(&d, "route-coverage: a route path at");
    }
}

/// 사실의 `symbol.usr`은 그래프에 실제로 있는 정점이다. `#[cfg]`로 갈린 같은 이름의 모듈에서는 정점 ID가 선언마다
/// 따로라(`api::@..::h`) 매크로 핸들러의 논리 이름 `app::api::h`를 그대로 내면 `reach --roots-from`이 루트를 찾지
/// 못하고 종료 64로 끝났다. 운영 선언의 `/live`만 남고 그 usr은 수확한 그래프의 정점이다. 선언 순서와 무관하다.
#[test]
fn actix_macro_handlers_in_cfg_split_modules_name_a_real_vertex() {
    let prod = "#[cfg(not(test))]\nmod api {\n    #[actix_web::get(\"/live\")]\n    pub async fn h() -> &'static str { \"\" }\n}\n";
    let test = "#[cfg(test)]\nmod api {\n    #[actix_web::get(\"/fixture\")]\n    pub async fn h() -> &'static str { \"\" }\n}\n";
    let rest = "pub fn app() { let _ = actix_web::App::new().service(api::h); }\n";
    for (tag, first, second) in [("actixsplit", prod, test), ("actixsplitrev", test, prod)] {
        let dir = temp_crate(
            tag,
            &[("actix-web", "4.15.0")],
            &format!("{first}{second}{rest}"),
        );
        // 서빙 문서에서 reach까지 CLI 그대로 잇는다 — 문서를 만든 쪽과 읽는 쪽이 같은 ID를 써야 한다.
        let cli = |args: &[&str]| {
            let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = rustograph::cli::run(&argv, &mut out, &mut err);
            (
                code,
                String::from_utf8(out).unwrap(),
                String::from_utf8(err).unwrap(),
            )
        };
        let at = dir.to_str().unwrap();
        let (code, served, err) = cli(&["routes", "--role", "server", "--dir", at]);
        assert_eq!(code, 0, "{tag}: {err}");
        let facts_path = dir.join("server.json");
        std::fs::write(&facts_path, &served).unwrap();
        let (reach_code, reached, reach_err) = cli(&[
            "reach",
            "--dir",
            at,
            "--roots-from",
            facts_path.to_str().unwrap(),
        ]);
        let graph = rustograph::source::load(
            &dir,
            &rustograph::source::Options {
                symbol_level: true,
                ..Default::default()
            },
        );
        let _ = std::fs::remove_dir_all(&dir);
        let d: Value = serde_json::from_str(&served).expect("routes document is JSON");
        let graph = graph.expect("graph");
        lacks_channel(&d, "/fixture");
        let facts = d["facts"].as_array().unwrap();
        assert_eq!(facts.len(), 1, "{tag}: {:#?}", rows(&d));
        assert_eq!(facts[0]["channel"], "/live", "{tag}");
        let usr = facts[0]
            .pointer("/symbol/usr")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{tag}: the handler has a symbol: {:#?}", rows(&d)));
        assert!(
            usr.starts_with("app::api::@") && usr.ends_with("::h"),
            "{tag}: {usr}"
        );
        let vertex = graph
            .vertices
            .iter()
            .find(|v| v.id == usr)
            .unwrap_or_else(|| panic!("{tag}: {usr} is a vertex of the harvested graph"));
        assert_eq!(vertex.cfg.as_deref(), Some("not (test)"), "{tag}");
        assert_eq!(reach_code, 0, "{tag}: {reach_err}");
        let reached: Value = serde_json::from_str(&reached).expect("traversal document is JSON");
        assert_eq!(reached["roots"][0]["id"], usr, "{tag}: {reached:#}");
        assert!(
            reached["roots"][0].get("symbol").is_some(),
            "{tag}: {reached:#}"
        );
        assert_eq!(reached["truncated"], false, "{tag}: {reached:#}");
    }
}

/// 라우터·설정을 받는 매크로는 인자가 식이어도 본문에서 등록할 수 있다 — 한계로 남긴다. 읽기만 하는 매크로와
/// 라우터를 받지 않는 매크로는 한계를 만들지 않는다.
#[test]
fn routers_passed_to_macros_are_reported() {
    let axum_src = |body: &str| {
        format!(
            r#"use axum::{{routing::get, Router}};
async fn h() {{}}
macro_rules! add {{ ($r:ident) => {{ $r = $r.route("/hid", get(h)); }}; }}
pub async fn run(l: L) {{
    let mut r: Router = Router::new().route("/a", get(h));
    {body}
    axum::serve(l, r).await;
}}
"#
        )
    };
    let hidden = axum("macrorouter", &axum_src("add!(r);"));
    has(&hidden, "GET /a root strict app::h");
    limited(&hidden, "route-coverage: a macro at");
    let plain = axum(
        "macroplain",
        &axum_src("println!(\"{:?}\", r); let n = 1; add!(n);"),
    );
    has(&plain, "GET /a root strict app::h");
    assert_eq!(plain["limitations"], serde_json::json!([]));

    let actix_src = |body: &str| {
        format!(
            r#"{ACTIX_HEAD}
macro_rules! reg {{ ($c:ident) => {{ $c.route("/hid", web::get().to(h)); }}; }}
fn conf(c: &mut web::ServiceConfig) {{
    c.route("/a", web::get().to(h));
    {body}
}}
pub fn serve() {{ actix_web::HttpServer::new(|| App::new().configure(conf)); }}
"#
        )
    };
    let hidden = actix("macroconf", &actix_src("reg!(c);"));
    has(&hidden, "GET /a root strict app::h");
    assert!(
        hidden["limitations"]
            .to_string()
            .contains("a macro the analyzer does not expand"),
        "{:#?}",
        hidden["limitations"]
    );
    let plain = actix("macroconfplain", &actix_src("println!(\"{}\", 1);"));
    has(&plain, "GET /a root strict app::h");
    assert_eq!(plain["limitations"], serde_json::json!([]));
}

/// 라우터를 받은 매크로가 읽기 전용 이름을 달았어도, 워크스페이스가 정의했거나 출처를 모르면 등록을 놓쳤을 수 있다고
/// 알린다. 실제 `log`·`tracing` 매크로와 std 매크로는 한계를 만들지 않는다.
#[test]
fn a_local_macro_named_like_a_logger_is_not_trusted() {
    let axum_src = |head: &str, body: &str| {
        format!(
            r#"use axum::{{routing::get, Router}};
{head}
async fn h() {{}}
pub async fn run(l: L) {{
    let mut r: Router = Router::new().route("/a", get(h));
    {body}
    axum::serve(l, r).await;
}}
"#
        )
    };
    let hiding = |name: &str| {
        format!("macro_rules! {name} {{ ($r:ident) => {{ $r = $r.route(\"/hid\", get(h)); }}; }}")
    };
    for (tag, head, body) in [
        ("log", hiding("log"), "log!(r);"),
        ("println", hiding("println"), "println!(r);"),
        ("select", hiding("select"), "select!(r);"),
        ("import", "use mylib::info;".to_string(), "info!(r);"),
        ("path", "mod log {}".to_string(), "log::info!(r);"),
    ] {
        let doc = axum(&format!("originserver{tag}"), &axum_src(&head, body));
        has(&doc, "GET /a root strict app::h");
        limited(&doc, "route-coverage: a macro at");
    }
    for (tag, head, body) in [
        ("log", "", "log::info!(\"{:?}\", r);"),
        ("use", "use tracing::info;", "info!(\"{:?}\", r);"),
        ("glob", "use tracing::*;", "debug!(\"{:?}\", r);"),
        // 같은 이름의 지역 정의가 있어도 크레이트 경로로 부른 매크로는 그 크레이트의 것이다.
        ("both", &hiding("info"), "tracing::info!(\"{:?}\", r);"),
    ] {
        let doc = axum(&format!("originplain{tag}"), &axum_src(head, body));
        has(&doc, "GET /a root strict app::h");
        assert_eq!(doc["limitations"], serde_json::json!([]), "{tag}");
    }

    let hidden = actix(
        "originactix",
        &format!(
            r#"{ACTIX_HEAD}
macro_rules! info {{ ($c:ident) => {{ $c.route("/hid", web::get().to(h)); }}; }}
fn conf(c: &mut web::ServiceConfig) {{
    c.route("/a", web::get().to(h));
    info!(c);
}}
pub fn serve() {{ actix_web::HttpServer::new(|| App::new().configure(conf)); }}
"#
        ),
    );
    has(&hidden, "GET /a root strict app::h");
    assert!(
        hidden["limitations"]
            .to_string()
            .contains("a macro the analyzer does not expand"),
        "{:#?}",
        hidden["limitations"]
    );
}
