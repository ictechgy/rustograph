//! `rustograph routes --role client` 건전성 회귀 — 증명되지 않은 값을 확정 사실로 내지 않는다.
//!
//! 각 테스트는 실제 요청과 다른 `dynamic: false` 사실이 나오던 입력이다: `#[cfg]`로 갈린
//! 상수, 지역 이름에 가려진 API, 실제 호출 대상이 아닌 래퍼, 목록에 없던 수정 메서드,
//! 분해 대입, 가지 안의 가림, let 체인, 타입 별칭 생성자, 파서가 거부하는 authority.

use rustograph::source::routes::client::{client_routes, ClientOptions};
use rustograph::source::routes::wrappers;
use serde_json::Value;
use std::path::PathBuf;

/// 임시 워크스페이스 — 끝나면 지운다.
struct Crate {
    dir: PathBuf,
}

impl Crate {
    fn new(tag: &str, src: &str) -> Crate {
        let dir =
            std::env::temp_dir().join(format!("rg-client-sound-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ws/app/src")).unwrap();
        let mut deps = String::new();
        for (name, version) in [
            ("reqwest", "0.13.5"),
            ("serde", "1.0.0"),
            ("tokio", "1.0.0"),
        ] {
            let stub = dir.join(format!("stub-{name}"));
            std::fs::create_dir_all(stub.join("src")).unwrap();
            std::fs::write(
                stub.join("Cargo.toml"),
                format!(
                    "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2021\"\n"
                ),
            )
            .unwrap();
            std::fs::write(stub.join("src/lib.rs"), "").unwrap();
            deps.push_str(&format!("{name} = {{ path = \"../../stub-{name}\" }}\n"));
        }
        std::fs::write(
            dir.join("ws/Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("ws/app/Cargo.toml"),
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{deps}"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("ws/app/src/lib.rs"), src).unwrap();
        Crate { dir }
    }

    fn doc(&self, wrappers_json: Option<&str>) -> Value {
        let wrappers = wrappers_json
            .map(|t| wrappers::parse(t).expect("wrappers parse"))
            .unwrap_or_default();
        let opts = ClientOptions {
            wrappers,
            service: None,
        };
        let d = client_routes(&self.dir.join("ws"), "test", &opts).expect("client extraction");
        serde_json::to_value(&d).expect("serializes")
    }
}

impl Drop for Crate {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// (usr 끝 이름, method 또는 *, channel 또는 DYN:prefix, anchor).
type Row = (String, String, String, String);

fn rows(doc: &Value) -> Vec<Row> {
    doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let usr = f["symbol"]["usr"].as_str().unwrap_or("-");
            let short = usr.rsplit("::").next().unwrap_or(usr).to_string();
            let channel = match f["channel"].as_str() {
                Some(c) => c.to_string(),
                None => format!("DYN:{}", f["channelPrefix"].as_str().unwrap_or("")),
            };
            (
                short,
                f["method"].as_str().unwrap_or("*").to_string(),
                channel,
                f["pathAnchor"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn has(rows: &[Row], usr: &str, method: &str, channel: &str, anchor: &str) -> bool {
    rows.iter()
        .any(|r| r.0 == usr && r.1 == method && r.2 == channel && r.3 == anchor)
}

/// 이 함수의 사실들.
fn of<'r>(rows: &'r [Row], usr: &str) -> Vec<&'r Row> {
    rows.iter().filter(|r| r.0 == usr).collect()
}

/// 이 함수에서 host가 확정된(root) 사실이 하나도 없다.
fn no_root(rows: &[Row], usr: &str) -> bool {
    let mine = of(rows, usr);
    !mine.is_empty() && mine.iter().all(|r| r.3 == "base")
}

fn limitations(doc: &Value) -> Vec<String> {
    doc["limitations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn cfg_split_constants_and_production_only_items() {
    for (first, second) in [("not(test)", "test"), ("test", "not(test)")] {
        let src = format!(
            r#"
use reqwest::Client;

#[cfg({first})]
const BASE: &str = "http://h.test/{first}";
#[cfg({second})]
const BASE: &str = "http://h.test/{second}";

pub fn base_call() {{ Client::new().get(format!("{{BASE}}/x")); }}

#[cfg(not(test))]
pub fn only_prod() {{ Client::new().get("http://h.test/only-prod"); }}

#[cfg(test)]
pub fn only_test() {{ Client::new().get("http://h.test/only-test"); }}
"#
        );
        let c = Crate::new("cfg-test", &src);
        let doc = c.doc(None);
        let r = rows(&doc);
        // 테스트 전용 선언은 순서와 무관하게 버리고, 상용 선언 하나로 확정한다.
        assert!(
            has(&r, "base_call", "GET", "/not(test)/x", "root"),
            "{r:#?}"
        );
        // `#[cfg(not(test))]`는 상용 코드다 — "test"라는 단어가 들었다고 버리지 않는다.
        assert!(has(&r, "only_prod", "GET", "/only-prod", "root"), "{r:#?}");
        assert!(of(&r, "only_test").is_empty(), "{r:#?}");
    }
}

/// 같은 이름의 모듈을 `#[cfg(not(test))]`와 `#[cfg(test)]`로 갈라 선언하면 테스트 선언의 호출은 문서에 없다 —
/// 인라인이든 `#[path]` 파일이든, 테스트 선언에만 있는 하위 모듈이든 같다. 선언 순서와 무관하다.
#[test]
fn cfg_split_modules_drop_the_test_declaration() {
    let prod = r#"
#[cfg(not(test))]
mod api {
    const BASE: &str = "http://live.test";
    pub async fn load() { let _ = reqwest::get(format!("{BASE}/items")).await; }
}
#[cfg(not(test))]
#[path = "real.rs"]
mod backend;
"#;
    let test = r#"
#[cfg(test)]
mod api {
    const BASE: &str = "https://mock.test";
    pub async fn load() { let _ = reqwest::get("https://mock.test/fixtures").await; }
    pub async fn base() { let _ = reqwest::get(format!("{BASE}/base-fixture")).await; }
    pub mod deep {
        pub async fn more() { let _ = reqwest::get("https://mock.test/deep-fixture").await; }
    }
    pub mod filed;
}
#[cfg(test)]
#[path = "fake.rs"]
mod backend;
"#;
    for (first, second) in [(prod, test), (test, prod)] {
        let c = Crate::new("cfg-mod", &format!("{first}{second}"));
        let src = c.dir.join("ws/app/src");
        std::fs::write(
            src.join("real.rs"),
            "pub async fn call() { let _ = reqwest::get(\"http://live.test/real\").await; }\n",
        )
        .unwrap();
        std::fs::write(
            src.join("fake.rs"),
            "pub async fn call() { let _ = reqwest::get(\"https://mock.test/fake\").await; }\n",
        )
        .unwrap();
        std::fs::create_dir_all(src.join("api")).unwrap();
        std::fs::write(
            src.join("api/filed.rs"),
            "pub async fn f() { let _ = reqwest::get(\"https://mock.test/filed-fixture\").await; }\n",
        )
        .unwrap();
        let doc = c.doc(None);
        let r = rows(&doc);
        assert!(has(&r, "load", "GET", "/items", "root"), "{r:#?}");
        assert!(has(&r, "call", "GET", "/real", "root"), "{r:#?}");
        assert_eq!(r.len(), 2, "only the production declarations: {r:#?}");
        let text = doc.to_string();
        assert!(!text.contains("mock.test"), "{text}");
        assert!(!text.contains("fixture"), "{text}");
    }
}

/// 같은 파일을 두 모듈로 실으면(`#[path = "same.rs"] mod a;`와 `mod b;`) 그 파일의 호출은 두 함수의 것이다 —
/// 자리만으로 소유 정점을 고르면 둘 다 `a::read`가 돼, 실제로 불리는 `b::read`의 사실이 사라졌다.
#[test]
fn one_file_mounted_as_two_modules_keeps_both_owners() {
    let c = Crate::new(
        "same-file",
        "#[path = \"same.rs\"]\npub mod a;\n#[path = \"same.rs\"]\npub mod b;\npub async fn run() { b::read().await; }\n",
    );
    std::fs::write(
        c.dir.join("ws/app/src/same.rs"),
        "pub async fn read() { let _ = reqwest::get(\"http://h.test/shared\").await; }\n",
    )
    .unwrap();
    let doc = c.doc(None);
    let mut owners: Vec<&str> = doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["channel"] == "/shared")
        .map(|f| f["symbol"]["usr"].as_str().unwrap_or("-"))
        .collect();
    owners.sort_unstable();
    assert_eq!(owners, ["app::a::read", "app::b::read"], "{doc}");
}

#[test]
fn conflicting_cfg_constants_and_static_mut_are_not_folded() {
    for (first, second) in [("unix", "windows"), ("windows", "unix")] {
        let src = format!(
            r#"
use reqwest::Client;

#[cfg({first})]
const SOCK: &str = "http://h.test/{first}";
#[cfg({second})]
const SOCK: &str = "http://h.test/{second}";

pub fn sock() {{ Client::new().get(format!("{{SOCK}}/s")); }}

static mut ENDPOINT: &str = "http://h.test/initial";

pub fn configure(v: &'static str) {{ unsafe {{ ENDPOINT = v; }} }}
pub fn mutable_static() {{ let u = unsafe {{ ENDPOINT }}; Client::new().get(format!("{{u}}/m")); }}
pub fn mutable_direct() {{ Client::new().get(unsafe {{ ENDPOINT }}); }}
"#
        );
        let c = Crate::new("cfg-conflict", &src);
        let doc = c.doc(None);
        let r = rows(&doc);
        // 두 선언 중 어느 쪽인지 모른다 — host를 확정하지 않는다.
        assert!(has(&r, "sock", "GET", "/s", "base"), "{r:#?}");
        assert!(no_root(&r, "mutable_static"), "{r:#?}");
        assert!(no_root(&r, "mutable_direct"), "{r:#?}");
        let l = limitations(&doc);
        assert!(
            l.iter()
                .any(|x| x.starts_with("route-call-coverage:") && x.contains("cfg-dependent")),
            "{l:#?}"
        );
    }
}

/// 함수 안의 `#[cfg]` 상수는 조건이 증명될 때만 값이 된다. unix·windows로 갈린 같은 이름의 마지막 선언을
/// 고르면 unix에서 `u.test`로 가는 요청이 `w.test`로 확정됐다. 하나뿐인 `#[cfg(unix)]` 선언도 unix가 아닌
/// 빌드에서는 모듈의 같은 이름에 자리를 내준다. `#[cfg(not(test))]`는 테스트 밖에서 늘 참이라 확정한다.
#[test]
fn local_cfg_constants_are_not_folded_without_proof() {
    for (first, second) in [("unix", "windows"), ("windows", "unix")] {
        let src = format!(
            r#"
const URL: &str = "https://outer.test/outer";
static HOST: &str = "https://outer.test";

pub async fn split() {{
    #[cfg({first})]
    const URL: &str = "https://{first}.test/{first}";
    #[cfg({second})]
    const URL: &str = "https://{second}.test/{second}";
    let _ = reqwest::get(URL).await;
}}
pub async fn single() {{
    #[cfg(unix)]
    const URL: &str = "https://u.test/unix";
    let _ = reqwest::get(URL).await;
}}
pub async fn single_static() {{
    #[cfg(unix)]
    static HOST: &str = "https://u.test";
    let _ = reqwest::get(format!("{{HOST}}/s")).await;
}}
pub async fn proven() {{
    #[cfg(not(test))]
    const URL: &str = "https://prod.test/proven";
    #[cfg(test)]
    const URL: &str = "https://mock.test/proven";
    let _ = reqwest::get(URL).await;
}}
pub async fn rebound() {{
    #[cfg(unix)]
    const URL: &str = "https://u.test/unix";
    let URL = "https://let.test/rebound";
    let _ = reqwest::get(URL).await;
}}
"#
        );
        let c = Crate::new("local-cfg", &src);
        let doc = c.doc(None);
        let r = rows(&doc);
        let text = doc["facts"].to_string();
        for host in [
            "unix.test",
            "windows.test",
            "u.test",
            "outer.test",
            "mock.test",
        ] {
            assert!(!text.contains(host), "{host} is not proven: {r:#?}");
        }
        for name in ["split", "single", "single_static"] {
            assert!(!of(&r, name).is_empty(), "{name} is still reported: {r:#?}");
            assert!(
                of(&r, name)
                    .iter()
                    .all(|row| row.3 == "base" || row.2.starts_with("DYN:")),
                "{name}: {r:#?}"
            );
        }
        assert!(has(&r, "single_static", "GET", "/s", "base"), "{r:#?}");
        assert!(has(&r, "proven", "GET", "/proven", "root"), "{r:#?}");
        assert!(has(&r, "rebound", "GET", "/rebound", "root"), "{r:#?}");
        let l = limitations(&doc);
        let note = l
            .iter()
            .find(|x| x.starts_with("route-call-coverage:") && x.contains("cfg-dependent"))
            .unwrap_or_else(|| panic!("{l:#?}"));
        assert!(
            note.starts_with("route-call-coverage: 2 constant(s)"),
            "{note}"
        );
    }
}

#[test]
fn local_names_shadow_imported_client_functions() {
    let src = r#"
use reqwest::get;

pub fn closure_shadow() { let get = |_: &str| {}; get("https://h.test/ghost"); }
pub fn local_fn_shadow() { fn get(_: &str) {} get("https://h.test/ghost2"); }
pub fn param_shadow(get: fn(&str)) { get("https://h.test/ghost3"); }
pub fn local_use() {
    use crate::other::get;
    get("https://h.test/ghost4");
}
pub fn real() { let _ = get("https://h.test/real"); }

pub mod other { pub fn get(_: &str) {} }
"#;
    let c = Crate::new("shadow", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    assert!(has(&r, "real", "GET", "/real", "root"), "{r:#?}");
    assert!(!r.iter().any(|x| x.2.contains("ghost")), "{r:#?}");
}

#[test]
fn wrapper_calls_follow_the_real_callee() {
    let src = r#"
pub struct Api;
pub trait Send { fn call(&self, p: &str); }
impl Api { pub fn call(&self, _p: &str) {} }
impl Send for Api { fn call(&self, _p: &str) {} }

// 메서드 호출은 고유 메서드로 간다 — 트레이트 구현 래퍼가 아니다.
pub fn inherent(api: &Api) { api.call("/local"); }

pub struct Only;
impl Send for Only { fn call(&self, _p: &str) {} }
pub fn through_trait(o: &Only) { o.call("/through-trait"); }

pub struct Two;
pub trait Other { fn call(&self, p: &str); }
impl Send for Two { fn call(&self, _p: &str) {} }
impl Other for Two { fn call(&self, _p: &str) {} }
pub fn ambiguous(t: &Two) { t.call("/ambiguous"); }
"#;
    let wrappers = r#"{"format":"http-wrappers","version":1,"wrappers":[
        {"language":"rust","kind":"function","owner":"app::Api::<Send>","name":"call","pathArg":{"index":0},"defaultMethod":"POST","pathAnchor":"root"},
        {"language":"rust","kind":"function","owner":"app::Only::<Send>","name":"call","pathArg":{"index":0},"defaultMethod":"POST","pathAnchor":"root"},
        {"language":"rust","kind":"function","owner":"app::Two::<Send>","name":"call","pathArg":{"index":0},"defaultMethod":"POST","pathAnchor":"root"}
    ]}"#;
    let c = Crate::new("wrapper-callee", src);
    let doc = c.doc(Some(wrappers));
    let r = rows(&doc);
    assert!(of(&r, "inherent").is_empty(), "{r:#?}");
    assert!(
        has(&r, "through_trait", "POST", "/through-trait", "root"),
        "{r:#?}"
    );
    assert!(of(&r, "ambiguous").is_empty(), "{r:#?}");
    let l = limitations(&doc);
    assert!(
        l.iter()
            .any(|x| x.contains("wrappers[0]") && x.contains("has no calls")),
        "{l:#?}"
    );
    assert!(
        l.iter()
            .any(|x| x.starts_with("route-call-coverage:") && x.contains("ambiguous")),
        "{l:#?}"
    );
}

/// 함수 래퍼는 호출이 실제로 가리키는 함수로 맞춘다. 루트의 `send`만 래퍼로 선언했는데 블록 안에서
/// `use crate::other::send;`로 들인 다른 `send`의 호출까지 POST로 나왔다 — 처음 해석한 `other::send`를 짧은
/// 이름으로 모듈에서 다시 찾아 루트의 `send`로 바뀌었기 때문이다.
#[test]
fn function_wrappers_follow_the_resolved_callee() {
    let src = r#"
pub fn send(_path: &str) {}
pub mod other {
    pub fn send(_path: &str) {}
}
pub fn direct() { send("/root"); }
pub fn block_use() {
    use crate::other::send;
    send("/local");
}
pub fn late_block_use() {
    send("/late-local");
    use crate::other::send;
}
pub mod sub {
    pub fn module_use() {
        use crate::send as post;
        post("/aliased");
    }
    pub fn qualified() { crate::other::send("/qualified"); }
}
"#;
    let wrappers = r#"{"format":"http-wrappers","version":1,"wrappers":[
        {"language":"rust","kind":"function","owner":"app","name":"send","pathArg":{"index":0},"defaultMethod":"POST","pathAnchor":"root"}
    ]}"#;
    let c = Crate::new("wrapper-resolved", src);
    let doc = c.doc(Some(wrappers));
    let r = rows(&doc);
    assert!(has(&r, "direct", "POST", "/root", "root"), "{r:#?}");
    assert!(has(&r, "module_use", "POST", "/aliased", "root"), "{r:#?}");
    for name in ["block_use", "late_block_use", "qualified"] {
        assert!(of(&r, name).is_empty(), "{name} calls other::send: {r:#?}");
    }
    assert_eq!(r.len(), 2, "{r:#?}");
}

#[test]
fn mutated_locals_are_not_folded() {
    let src = r#"
use reqwest::get;

pub fn popped() { let mut url = String::from("https://h.test/ab"); url.pop(); let _ = get(url); }
pub fn cloned_from() {
    let mut u = String::from("https://h.test/cf");
    u.clone_from(&String::from("https://h.test/other"));
    let _ = get(u);
}
pub fn written() {
    use std::fmt::Write;
    let mut u = String::from("https://h.test/w");
    write!(u, "/more").unwrap();
    let _ = get(u);
}
pub fn tuple_assigned(next: String) {
    let mut u = String::from("https://h.test/t");
    let n;
    (u, n) = (next, 1);
    let _ = (get(u), n);
}
pub fn untouched() { let mut u = String::from("https://h.test/ok"); let _ = u.len(); u = u; let _ = get("https://h.test/ok"); }
pub fn read_only() { let mut u = String::from("https://h.test/ro"); let _ = u.len(); let _ = get(u.clone()); u.clear(); }
pub fn plain() { let u = String::from("https://h.test/plain"); let _ = u.len(); let _ = get(u); }
"#;
    let c = Crate::new("mutated", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    for f in ["popped", "cloned_from", "written", "tuple_assigned"] {
        assert!(no_root(&r, f), "{f}: {r:#?}");
    }
    // 바뀌지 않는 값은 계속 확정한다.
    assert!(has(&r, "plain", "GET", "/plain", "root"), "{r:#?}");
    assert!(has(&r, "untouched", "GET", "/ok", "root"), "{r:#?}");
}

/// `&mut self`를 그대로 패턴에 맞춰 꺼낸 이름은 `mut` 없이도 필드를 가리키는 가변 참조다 —
/// `let Api { base } = self; base.pop();` 뒤의 요청은 `/ol/x`인데 `/old/x`가 확정으로 나왔다. `&mut T`
/// 매개변수와 `match`도 같다. `&self`에서 꺼낸 이름과, `&mut self`여도 읽기만 한 이름은 필드를 바꾸지 않는다.
#[test]
fn fields_changed_through_destructured_mutable_references_are_not_folded() {
    let src = r#"
use reqwest::get;

pub struct Api { base: String }
impl Api {
    pub fn new() -> Api { Api { base: "https://h.test/old-api".to_owned() } }
    pub fn trim(&mut self) { let Api { base } = self; base.pop(); }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}

pub struct ByParam { base: String }
impl ByParam {
    pub fn new() -> ByParam { ByParam { base: "https://h.test/old-param".to_owned() } }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}
pub fn trim_param(p: &mut ByParam) { let ByParam { base } = p; base.truncate(3); }

pub struct ByMatch { base: String }
impl ByMatch {
    pub fn new() -> ByMatch { ByMatch { base: "https://h.test/old-match".to_owned() } }
    pub fn trim(&mut self) { match self { ByMatch { base } => base.clear() } }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}

pub struct Shared { base: String }
impl Shared {
    pub fn new() -> Shared { Shared { base: "https://h.test/shared".to_owned() } }
    pub fn peek(&self) -> usize { let Shared { base } = self; base.len() }
    pub fn join(&self) -> String { let Shared { base } = self; base.replace("a", "b") }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}

pub struct ReadOnly { base: String, hits: u32 }
impl ReadOnly {
    pub fn new() -> ReadOnly { ReadOnly { base: "https://h.test/read-only".to_owned(), hits: 0 } }
    pub fn count(&mut self) -> usize { let ReadOnly { base, hits } = self; *hits += 1; base.len() }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}
"#;
    let c = Crate::new("destructured", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    assert!(!r.iter().any(|x| x.2.contains("old")), "{r:#?}");
    let calls = of(&r, "call");
    assert_eq!(calls.len(), 5, "{r:#?}");
    assert_eq!(
        calls
            .iter()
            .filter(|x| x.2 == "/x" && x.3 == "base")
            .count(),
        3,
        "the three changed fields keep only the suffix: {r:#?}"
    );
    assert!(has(&r, "call", "GET", "/shared/x", "root"), "{r:#?}");
    assert!(has(&r, "call", "GET", "/read-only/x", "root"), "{r:#?}");
}

#[test]
fn fields_changed_without_a_field_expression_are_not_folded() {
    let src = r#"
use reqwest::get;

pub struct A { base: String }
impl A {
    pub fn new() -> A { A { base: String::from("https://h.test/old-a") } }
    pub fn call(&self) { let _ = get(format!("{}/x", self.base)); }
}
pub fn tuple_assign(a: &mut A) { (a.base,) = (String::from("https://h.test/new"),); }

pub struct D { base: String }
impl D {
    pub fn new() -> D { D { base: String::from("https://h.test/old-d") } }
    pub fn set(&mut self, b: String) { let D { base, .. } = self; *base = b; }
    pub fn call(&self) { let _ = get(format!("{}/x", self.base)); }
}

pub struct P { base: String }
impl P {
    pub fn new() -> P { P { base: String::from("https://h.test/old-p") } }
    pub fn call(&self) { let _ = get(format!("{}/x", self.base)); }
}
pub fn popped(p: &mut P) { p.base.pop(); }

#[derive(serde::Deserialize)]
pub struct Cfg { base: String }
impl Cfg {
    pub fn new() -> Cfg { Cfg { base: String::from("https://h.test/old-cfg") } }
    pub fn call(&self) { let _ = get(format!("{}/x", self.base)); }
}

pub struct Api { base: String }
pub type CustomApi = Api;
impl Api {
    pub fn new() -> Api { Api { base: String::from("https://h.test/old-api") } }
    pub fn call(&self) { let _ = get(format!("{}/x", self.base)); }
}
pub fn custom(url: String) -> Api { CustomApi { base: url } }

pub struct Fixed { base: String }
impl Fixed {
    pub fn new() -> Fixed { Fixed { base: String::from("https://h.test/fixed") } }
    pub fn peek(&self) -> usize { let Fixed { base } = self; base.len() }
    pub fn call(&self) { let _ = get(format!("{}/x", self.base)); }
}
"#;
    let c = Crate::new("fields", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    assert!(!r.iter().any(|x| x.2.contains("old")), "{r:#?}");
    assert_eq!(
        r.iter()
            .filter(|x| x.0 == "call" && x.2 == "/x" && x.3 == "base")
            .count(),
        5,
        "{r:#?}"
    );
    // 읽기만 하는 분해는 필드를 바꾸지 않는다 — 계속 확정한다.
    assert!(has(&r, "call", "GET", "/fixed/x", "root"), "{r:#?}");
}

#[test]
fn branch_local_bindings_do_not_read_the_outer_value() {
    let src = r#"
use reqwest::get;

pub fn branch_shadow(y: bool) {
    let tail = "";
    let s = if y { let tail = "/real"; tail } else { tail };
    let _ = get(format!("https://h.test/api{s}"));
}
pub fn arm_shadow(x: Option<&str>) {
    let tail = "?q";
    let s = match x { Some(tail) => tail, None => "" };
    let _ = get(format!("https://h.test/arm{s}"));
}
pub fn let_chain(arg: Option<&str>) {
    let url = "https://h.test/outside";
    if let Some(url) = arg && { let _ = get(url); true } {}
    let _ = url;
}
pub fn query_tail(page: Option<u32>) {
    let q = if let Some(p) = page { format!("?page={p}") } else { String::new() };
    let _ = get(format!("https://h.test/search{q}"));
}
"#;
    let c = Crate::new("branches", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    // 가지가 `/real`을 붙일 수 있다 — `/api`로 확정하지 않는다.
    assert!(
        has(&r, "branch_shadow", "GET", "DYN:/api", "root"),
        "{r:#?}"
    );
    assert!(has(&r, "arm_shadow", "GET", "DYN:/arm", "root"), "{r:#?}");
    assert!(no_root(&r, "let_chain"), "{r:#?}");
    assert!(!r.iter().any(|x| x.2.contains("outside")), "{r:#?}");
    // 모든 가지가 `?`로 시작하거나 비면 여전히 query 꼬리다.
    assert!(has(&r, "query_tail", "GET", "/search", "root"), "{r:#?}");
}

#[test]
fn macros_with_requests_are_scanned_or_reported() {
    let src = r#"
use reqwest::Client;

pub async fn selected(c: Client) {
    tokio::select! {
        a = c.get("http://h.test/select-a").send() => { let _ = a; }
        _ = other() => { let _ = c.post("http://h.test/select-body"); }
    }
}
async fn other() {}

macro_rules! custom { ($($t:tt)*) => {}; }
pub fn unparsed(c: Client) { custom!(c => get "http://h.test/custom"); }
pub fn unrelated() { custom!(a => b "text"); }
"#;
    let c = Crate::new("macros", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    assert!(has(&r, "selected", "GET", "/select-a", "root"), "{r:#?}");
    assert!(
        has(&r, "selected", "POST", "/select-body", "root"),
        "{r:#?}"
    );
    let l = limitations(&doc);
    let line = l
        .iter()
        .find(|x| x.starts_with("route-call-coverage:") && x.contains("could not be parsed"))
        .unwrap_or_else(|| panic!("{l:#?}"));
    // 클라이언트를 언급한 매크로 하나만 센다.
    assert!(line.contains(" 1 macro invocation"), "{line}");
}

#[test]
fn authorities_the_url_parser_rejects_are_unrequestable() {
    let src = r#"
pub async fn bad_port() { let _ = reqwest::get("https://api.test:99999/x").await; }
pub async fn bad_ipv6() { let _ = reqwest::get("http://[::1]random/y").await; }
pub async fn not_ipv6() { let _ = reqwest::get("https://[1]/bad").await; }
pub async fn port_zero() { let _ = reqwest::get("http://h.test:0/zero").await; }
pub async fn good() { let _ = reqwest::get("http://[::1]:3000/z").await; }
"#;
    let c = Crate::new("authority", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    assert!(of(&r, "bad_port").is_empty(), "{r:#?}");
    assert!(of(&r, "bad_ipv6").is_empty(), "{r:#?}");
    // 괄호 안이 IPv6 주소가 아니거나 포트가 0이면 보낼 수 없는 요청이다 — 정적 사실로 내지 않는다.
    assert!(of(&r, "not_ipv6").is_empty(), "{r:#?}");
    assert!(of(&r, "port_zero").is_empty(), "{r:#?}");
    assert!(has(&r, "good", "GET", "/z", "root"), "{r:#?}");
    let l = limitations(&doc);
    assert!(
        l.iter()
            .any(|x| x.starts_with("route-call-coverage:") && x.contains("4 ")),
        "{l:#?}"
    );
}

/// 래퍼 선언의 `service`도 문서 `service`와 같은 규칙이다 — 공백뿐이거나 제어 문자·줄 구분자가 든 값은
/// 그 래퍼의 호출이 사실이 되는 순간 isthmus가 문서를 통째로 거부한다(`Invalid route field "service"`).
/// 파일 파서가 거부하고, 옵션을 직접 만든 라이브러리 호출자도 문서를 받지 못한다.
#[test]
fn wrapper_services_follow_the_document_service_rule() {
    let declare = |service: &str| {
        let service = serde_json::to_string(service).unwrap();
        format!(
            r#"{{"format":"http-wrappers","version":1,"wrappers":[
            {{"language":"rust","kind":"function","owner":"app","name":"send","pathArg":{{"index":0}},"defaultMethod":"POST","pathAnchor":"root","service":{service}}}
        ]}}"#
        )
    };
    for bad in [
        "   ",
        "\u{a0}",
        "a\u{2028}b",
        "a\u{2029}b",
        "a\u{85}b",
        "a\nb",
        "\u{feff}",
    ] {
        let err = wrappers::parse(&declare(bad)).expect_err(bad);
        assert!(
            err.contains("\"service\" must be a non-blank string"),
            "{bad:?}: {err}"
        );
    }
    let mut ok = wrappers::parse(&declare("billing api")).expect("a plain service parses");
    assert_eq!(ok[0].service.as_deref(), Some("billing api"));

    let c = Crate::new(
        "wrapper-service",
        "pub fn send(_p: &str) {}\npub fn f() { send(\"/x\"); }\n",
    );
    let ws = c.dir.join("ws");
    ok[0].service = Some("a\u{2028}b".to_string());
    let direct = ClientOptions {
        wrappers: ok,
        service: None,
    };
    let err = client_routes(&ws, "test", &direct)
        .err()
        .expect("an unsafe wrapper service");
    assert!(err.contains("wrappers[0] declares a service"), "{err}");
    let document = ClientOptions {
        wrappers: Vec::new(),
        service: Some("a\u{2029}b".to_string()),
    };
    let err = client_routes(&ws, "test", &document)
        .err()
        .expect("an unsafe document service");
    assert!(err.contains("service must be a non-blank name"), "{err}");
}

/// 테스트 전용 문장은 `tests: excluded`인 문서에 없다. `#[cfg(test)] let url = ..;`을 묶으면 테스트 값이 운영
/// `url`을 가려 운영 빌드에 없는 `/fixture`가 사실로 나가고, 그 초기식의 요청도 함께 나갔다. 조건을 증명하지
/// 못한 `let`(`#[cfg(unix)]`)은 이름을 가리되 어느 값도 확정하지 않는다.
#[test]
fn test_only_statements_are_not_read() {
    let src = r#"
pub async fn shadowed() {
    let url = "https://prod.test/live";
    #[cfg(test)]
    let url = "https://mock.test/fixture";
    let _ = reqwest::get(url).await;
}
pub async fn initializer() {
    #[cfg(test)]
    let _fixture = reqwest::get("https://mock.test/disabled").await;
    #[cfg(test)]
    reqwest::get("https://mock.test/statement").await;
    #[cfg(test)]
    {
        let _ = reqwest::get("https://mock.test/block").await;
    }
    let _ = reqwest::get("https://prod.test/kept").await;
}
pub async fn conditional() {
    let url = "https://prod.test/outer";
    #[cfg(unix)]
    let url = "https://u.test/unix";
    let _ = reqwest::get(url).await;
}
pub async fn proven() {
    #[cfg(not(test))]
    let url = "https://prod.test/proven";
    let _ = reqwest::get(url).await;
}
"#;
    let c = Crate::new("test-stmt", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    let text = doc["facts"].to_string();
    for absent in ["mock.test", "/fixture", "/disabled", "/statement", "/block"] {
        assert!(!text.contains(absent), "{absent}: {r:#?}");
    }
    assert!(has(&r, "shadowed", "GET", "/live", "root"), "{r:#?}");
    assert_eq!(of(&r, "initializer").len(), 1, "{r:#?}");
    assert!(has(&r, "initializer", "GET", "/kept", "root"), "{r:#?}");
    assert!(has(&r, "proven", "GET", "/proven", "root"), "{r:#?}");
    let conditional = of(&r, "conditional");
    assert_eq!(conditional.len(), 1, "{r:#?}");
    assert!(
        conditional[0].2.starts_with("DYN:"),
        "neither the unix value nor the outer value is proven: {r:#?}"
    );
}

/// 트레이트의 테스트 전용 기본 메서드(`#[cfg(test)] fn helper(&self) { get("…/fixture") }`)도 읽지 않는다 — impl
/// 메서드·자유 함수와 같은 규칙이다. 읽으면 운영 빌드에 없는 요청이 `tests: excluded`인 문서의 사실이 됐다.
/// 테스트 밖에서 늘 있는 기본 메서드와 조건이 남는 기본 메서드는 읽는다.
#[test]
fn test_only_trait_default_methods_are_not_read() {
    let src = r#"
pub trait Fetch {
    #[cfg(test)]
    async fn helper(&self) { let _ = reqwest::get("https://mock.test/fixture").await; }
    #[test]
    fn check(&self) { let _ = reqwest::blocking::get("https://mock.test/check"); }
    #[cfg(not(test))]
    async fn live(&self) { let _ = reqwest::get("https://prod.test/live").await; }
    #[cfg(unix)]
    async fn unix_only(&self) { let _ = reqwest::get("https://prod.test/unix").await; }
    async fn plain(&self) { let _ = reqwest::get("https://prod.test/plain").await; }
    async fn required(&self);
}
"#;
    let c = Crate::new("trait-default", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    let text = doc["facts"].to_string();
    for absent in ["mock.test", "/fixture", "/check"] {
        assert!(!text.contains(absent), "{absent}: {r:#?}");
    }
    assert!(has(&r, "live", "GET", "/live", "root"), "{r:#?}");
    assert!(has(&r, "unix_only", "GET", "/unix", "root"), "{r:#?}");
    assert!(has(&r, "plain", "GET", "/plain", "root"), "{r:#?}");
    assert_eq!(r.len(), 3, "{r:#?}");
}

/// 모듈·연관 상수와 static도 조건을 증명할 때만 값이 된다. `#[cfg(windows)] const ALT` 옆의
/// `#[cfg(not(windows))] use defaults::ALT;`에서 한쪽을 고르면 다른 타깃의 요청이 사실이 되고, 하나뿐인
/// `#[cfg(unix)]` 선언도 함수 안에 둘 때와 같이 확정하지 않는다. 같은 리터럴로 갈린 선언은 조건들이 모든 빌드를
/// 나눠 가질 때(`unix`·`not(unix)`)만 확정한다 — `unix`·`windows` 두 선언은 나머지 빌드의 값을 말하지 않고, 그
/// 빌드의 같은 이름은 글롭이 들인 다른 상수일 수 있다. `#[cfg(not(test))]`는 확정한다. 선언 순서와 무관하다.
#[test]
fn module_cfg_constants_are_not_folded_without_proof() {
    let konst = "#[cfg(windows)]\nconst ALT: &str = \"https://win.test/win\";\n#[cfg(windows)]\nconst EXT: &str = \"https://win.test/ext\";\n";
    let uses = "#[cfg(not(windows))]\nuse defaults::ALT;\n#[cfg(not(windows))]\nuse serde::EXT;\n";
    for (first, second) in [(konst, uses), (uses, konst)] {
        let src = format!(
            r#"
{first}{second}
mod defaults {{ pub const ALT: &str = "https://prod.test/live"; }}
pub async fn fallback() {{ let _ = reqwest::get(ALT).await; }}
pub async fn external() {{ let _ = reqwest::get(EXT).await; }}

#[cfg(unix)]
const SINGLE: &str = "https://u.test/single";
pub async fn single() {{ let _ = reqwest::get(SINGLE).await; }}

#[cfg(unix)]
static SINGLE_STATIC: &str = "https://u.test";
pub async fn single_static() {{ let _ = reqwest::get(format!("{{SINGLE_STATIC}}/s")).await; }}

pub struct Api;
impl Api {{
    #[cfg(unix)]
    const BASE: &str = "https://u.test/assoc";
    pub async fn assoc(&self) {{ let _ = reqwest::get(Self::BASE).await; }}
}}

#[cfg(unix)]
const SAME: &str = "https://same.test/same";
#[cfg(not(unix))]
const SAME: &str = "https://same.test/same";
pub async fn same() {{ let _ = reqwest::get(SAME).await; }}

mod elsewhere {{ pub const PAIR: &str = "https://prod.test/live"; }}
use elsewhere::*;
#[cfg(unix)]
const PAIR: &str = "https://u.test/pair";
#[cfg(windows)]
const PAIR: &str = "https://u.test/pair";
pub async fn pair() {{ let _ = reqwest::get(PAIR).await; }}

impl Api {{
    #[cfg(unix)]
    const GAP: &str = "https://u.test/gap";
    #[cfg(windows)]
    const GAP: &str = "https://u.test/gap";
    pub async fn gap(&self) {{ let _ = reqwest::get(Self::GAP).await; }}
}}
#[cfg(unix)]
impl Api {{
    const WHOLE: &str = "https://same.test/whole";
}}
#[cfg(not(unix))]
impl Api {{
    const WHOLE: &str = "https://same.test/whole";
}}
impl Api {{
    pub async fn whole(&self) {{ let _ = reqwest::get(Self::WHOLE).await; }}
}}

#[cfg(not(test))]
const PROVEN: &str = "https://prod.test/proven";
pub async fn proven() {{ let _ = reqwest::get(PROVEN).await; }}
"#
        );
        let c = Crate::new("module-cfg", &src);
        let doc = c.doc(None);
        let r = rows(&doc);
        let text = doc["facts"].to_string();
        for host in ["win.test", "u.test", "/live"] {
            assert!(!text.contains(host), "{host} is not proven: {r:#?}");
        }
        for name in [
            "fallback",
            "external",
            "single",
            "single_static",
            "assoc",
            "pair",
            "gap",
        ] {
            assert_eq!(of(&r, name).len(), 1, "{name} is still reported: {r:#?}");
            assert!(
                of(&r, name)
                    .iter()
                    .all(|row| row.3 == "base" || row.2.starts_with("DYN:")),
                "{name}: {r:#?}"
            );
        }
        assert!(has(&r, "same", "GET", "/same", "root"), "{r:#?}");
        assert!(has(&r, "whole", "GET", "/whole", "root"), "{r:#?}");
        assert!(has(&r, "proven", "GET", "/proven", "root"), "{r:#?}");
        let l = limitations(&doc);
        assert!(
            l.iter()
                .any(|x| x.starts_with("route-call-coverage:") && x.contains("cfg-dependent")),
            "{l:#?}"
        );
    }
}

/// 블록의 항목은 적힌 순서와 무관하게 서로를 본다 — `const TARGET: &str = URL;` 뒤에 적힌 지역 `URL`이 그
/// 초기식의 `URL`이다. 적힌 순서대로 묶으며 평가하면 바깥 모듈의 `/module`이 실제 값을 대신했다. 조건부 지역
/// `URL`이면 어느 값도 확정하지 않는다.
#[test]
fn local_constants_see_later_items_of_the_same_block() {
    let src = r#"
const URL: &str = "https://module.test/module";

pub async fn forward_conditional() {
    const TARGET: &str = URL;
    #[cfg(unix)]
    const URL: &str = "https://local.test/local";
    let _ = reqwest::get(TARGET).await;
}
pub async fn forward_plain() {
    const TARGET: &str = URL;
    const URL: &str = "https://local.test/plain";
    let _ = reqwest::get(TARGET).await;
}
pub async fn backward() {
    const URL: &str = "https://local.test/backward";
    const TARGET: &str = URL;
    let _ = reqwest::get(TARGET).await;
}
pub async fn outer() {
    const TARGET: &str = URL;
    let _ = reqwest::get(TARGET).await;
}
"#;
    let c = Crate::new("local-forward", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    let conditional = of(&r, "forward_conditional");
    assert_eq!(conditional.len(), 1, "{r:#?}");
    assert!(
        conditional[0].3 == "base" || conditional[0].2.starts_with("DYN:"),
        "{r:#?}"
    );
    assert!(has(&r, "forward_plain", "GET", "/plain", "root"), "{r:#?}");
    assert!(has(&r, "backward", "GET", "/backward", "root"), "{r:#?}");
    assert!(has(&r, "outer", "GET", "/module", "root"), "{r:#?}");
    assert_eq!(
        r.iter().filter(|row| row.2 == "/module").count(),
        1,
        "only `outer` reads the module constant: {r:#?}"
    );
}

/// 값 이름과 블록 `use`는 같은 깊이 기준으로 안쪽부터 찾는다 — 더 안쪽 블록의 `use crate::send;`는 바깥
/// 매개변수 `send`를 가린다. 값 스택만 따로 보면 루트의 래퍼를 부르는 호출이 지역 호출로 빠졌다. 반대로 더
/// 안쪽의 `let`은 바깥 블록의 `use`를 가린다.
#[test]
fn inner_block_imports_shadow_outer_parameters() {
    let src = r#"
pub fn send(_path: &str) {}
pub fn param_then_use(send: fn(&str)) {
    {
        use crate::send;
        send("/nearer");
    }
}
pub fn param_only(send: fn(&str)) { send("/param"); }
pub fn use_then_let() {
    use crate::send;
    let send = |_: &str| {};
    send("/closure");
}
pub fn let_then_inner_use() {
    let send = |_: &str| {};
    {
        use crate::send;
        send("/inner");
    }
    send("/outer-closure");
}
pub fn use_then_inner_let() {
    use crate::send;
    {
        let send = |_: &str| {};
        send("/inner-closure");
    }
    send("/after");
}
"#;
    let wrappers = r#"{"format":"http-wrappers","version":1,"wrappers":[
        {"language":"rust","kind":"function","owner":"app","name":"send","pathArg":{"index":0},"defaultMethod":"POST","pathAnchor":"root"}
    ]}"#;
    let c = Crate::new("scope-depth", src);
    let doc = c.doc(Some(wrappers));
    let r = rows(&doc);
    assert!(
        has(&r, "param_then_use", "POST", "/nearer", "root"),
        "{r:#?}"
    );
    assert!(
        has(&r, "let_then_inner_use", "POST", "/inner", "root"),
        "{r:#?}"
    );
    assert!(
        has(&r, "use_then_inner_let", "POST", "/after", "root"),
        "{r:#?}"
    );
    for name in ["param_only", "use_then_let"] {
        assert!(of(&r, name).is_empty(), "{name} calls a local: {r:#?}");
    }
    assert_eq!(r.len(), 3, "{r:#?}");
}

/// 가변 참조를 이름 하나로 옮겨 받아도 그 이름은 같은 필드를 가리킨다 — `let alias = self; let Api { base } =
/// alias; base.pop();` 뒤의 요청은 바뀐 값으로 간다. 별칭을 잊으면 바뀌기 전 `/old-…`가 사실로 남았다.
/// 공유 참조의 별칭과 읽기만 하는 쓰임은 여전히 값을 지킨다.
#[test]
fn fields_changed_through_reference_aliases_are_not_folded() {
    let src = r#"
use reqwest::get;

pub struct Api { base: String }
impl Api {
    pub fn new() -> Api { Api { base: "https://h.test/old-alias".to_owned() } }
    pub fn trim(&mut self) { let alias = self; let Api { base } = alias; base.pop(); }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}

pub struct Reborrow { base: String }
impl Reborrow {
    pub fn new() -> Reborrow { Reborrow { base: "https://h.test/old-reborrow".to_owned() } }
    pub fn trim(&mut self) { let alias = &mut *self; let Reborrow { base } = alias; base.pop(); }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}

pub struct Typed { base: String }
impl Typed {
    pub fn new() -> Typed { Typed { base: "https://h.test/old-typed".to_owned() } }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}
pub fn trim_typed(source: fn() -> &'static mut Typed) {
    let alias: &mut Typed = source();
    let Typed { base } = alias;
    base.clear();
}

pub struct Chain { base: String }
impl Chain {
    pub fn new() -> Chain { Chain { base: "https://h.test/old-chain".to_owned() } }
    pub fn trim(&mut self) { let a = self; let b = a; match b { Chain { base } => base.clear() } }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}

pub struct SharedAlias { base: String }
impl SharedAlias {
    pub fn new() -> SharedAlias { SharedAlias { base: "https://h.test/shared-alias".to_owned() } }
    pub fn peek(&self) -> usize { let alias = self; let SharedAlias { base } = alias; base.len() }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}

pub struct ReadAlias { base: String, hits: u32 }
impl ReadAlias {
    pub fn new() -> ReadAlias { ReadAlias { base: "https://h.test/read-alias".to_owned(), hits: 0 } }
    pub fn count(&mut self) -> usize {
        let alias = self;
        let ReadAlias { base, hits } = alias;
        *hits += 1;
        base.len()
    }
    pub fn call(&self) { let _ = get(&format!("{}/x", self.base)); }
}
"#;
    let c = Crate::new("alias", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    assert!(!r.iter().any(|x| x.2.contains("old")), "{r:#?}");
    let calls = of(&r, "call");
    assert_eq!(calls.len(), 6, "{r:#?}");
    assert_eq!(
        calls
            .iter()
            .filter(|x| x.2 == "/x" && x.3 == "base")
            .count(),
        4,
        "the four changed fields keep only the suffix: {r:#?}"
    );
    assert!(has(&r, "call", "GET", "/shared-alias/x", "root"), "{r:#?}");
    assert!(has(&r, "call", "GET", "/read-alias/x", "root"), "{r:#?}");
}

/// 패턴으로 꺼낸 이름을 다른 지역 이름으로 옮겨 받아 바꿔도 같은 필드가 바뀐다 — `let Api { base } = self;
/// let alias = base; alias.pop();`. `alias`의 수정을 `base`로 되돌리지 않으면 `base`는 읽기만 한 이름이라
/// 바뀌기 전 `/old-…`가 사실로 남았다. 별칭의 별칭, 나중 대입, `if let`·`match`로 받은 이름, 참조를 그대로
/// 돌려주는 메서드도 같다. `if`·`match`·블록의 값으로 받은 이름(`let alias = if flag { base } else { return };`)도
/// 가지가 내는 이름의 별칭이다 — 따라가지 않으면 `alias.pop()` 뒤에도 `/old-…`가 사실로 남았다. 새 값을 만드는
/// `clone()`의 결과를 바꾸는 것과 읽기만 하는 별칭은 필드를 지키고, 테스트 전용 팔·문장의 수정은 운영 빌드에
/// 없으니 운영 값을 지우지 않는다.
///
/// 이름을 거치지 않고 가지·블록 식을 곧바로 바꿔도(`(if flag { base } else { return }).pop()`, `&mut *(..)` 인자)
/// 같은 수정이다 — 수신자 자리에서 가지를 따라가지 않으면 `/old-…`가 사실로 남았다. 가지의 값을 모을 때도 테스트
/// 전용 팔(`#[cfg(test)] true => base`)은 뺀다 — 넣으면 운영 빌드에서 `base`와 무관한 별칭의 수정이 필드를 지웠다.
///
/// 캐스트(`(.. as &mut String).pop()`)는 같은 자리를 가리키니 따라가고, 사본을 만드는 호출(`base.clone()`·
/// `to_owned()`·`to_string()`·`String::from(..)`·`format!(..)`)에서는 멈춘다 — 가지가 사본을 내면 그 수정은 사본의
/// 것이라 필드 값은 그대로 사실이다.
#[test]
fn fields_changed_through_aliases_of_destructured_names_are_not_folded() {
    let mut src = String::from(
        "use reqwest::get;\nfn flag() -> bool { true }\nfn wipe(s: &mut String) { s.clear() }\n",
    );
    let changed = [
        ("Moved", "let Moved { base } = self; let alias = base; alias.pop();"),
        ("Twice", "let Twice { base } = self; let a = base; let b = a; b.clear();"),
        ("Late", "let Late { base } = self; let alias; alias = base; alias.pop();"),
        ("Matched", "let Matched { base } = self; match base { inner => inner.clear() }"),
        ("Wrapped", "let Wrapped { base } = self; if let Some(inner) = Some(base) { inner.pop(); }"),
        ("Reborrowed", "let Reborrowed { base } = self; let alias = &mut *base; alias.pop();"),
        ("Method", "let Method { base } = self; let alias = base.as_mut_str(); alias.make_ascii_uppercase();"),
        ("Assigned", "let Assigned { base } = self; let alias = base; *alias = String::new();"),
        ("Typed", "let Typed { base } = self; let alias: &mut String = base; alias.pop();"),
        // 가지·블록의 값으로 옮겨 받은 이름.
        ("Branched", "let Branched { base } = self; let alias = if flag() { base } else { return }; alias.pop();"),
        ("Elsewise", "let Elsewise { base } = self; let alias = if flag() { return } else if flag() { return } else { base }; alias.pop();"),
        ("Armed", "let Armed { base } = self; let alias = match flag() { true => base, false => return }; alias.pop();"),
        ("Blocked", "let Blocked { base } = self; let alias = { let _n = 1; base }; alias.pop();"),
        ("Nested", "let Nested { base } = self; let alias = if flag() { let inner = match flag() { true => base, _ => return }; inner } else { return }; alias.pop();"),
        ("Unsafely", "let Unsafely { base } = self; let alias = unsafe { base }; alias.pop();"),
        // 이름을 거치지 않고 가지·블록 식을 곧바로 바꾼다.
        ("Direct", "let Direct { base } = self; (if flag() { base } else { return }).pop();"),
        ("Directpush", "let Directpush { base } = self; (if flag() { return } else { base }).push_str(\"/more\");"),
        ("Directarm", "let Directarm { base } = self; (match flag() { true => base, false => return }).pop();"),
        ("Directblock", "let Directblock { base } = self; ({ let _n = 1; base }).clear();"),
        ("Directunsafe", "let Directunsafe { base } = self; (unsafe { base }).truncate(1);"),
        ("Directnested", "let Directnested { base } = self; (if flag() { match flag() { true => base, _ => return } } else { return }).pop();"),
        ("Directarg", "let Directarg { base } = self; wipe(&mut *(if flag() { base } else { return }));"),
        ("Directassign", "let Directassign { base } = self; *(if flag() { base } else { return }) = String::new();"),
        // 캐스트는 같은 자리를 가리킨다 — 가지의 밖에 있든 안에 있든.
        ("Cast", "let Cast { base } = self; (base as &mut String).pop();"),
        ("Castbranch", "let Castbranch { base } = self; ((if flag() { base } else { return }) as &mut String).pop();"),
        ("Castinside", "let Castinside { base } = self; (if flag() { base as &mut String } else { return }).pop();"),
        ("Castarg", "let Castarg { base } = self; wipe(&mut *((if flag() { base } else { return }) as &mut String));"),
    ];
    let kept = [
        (
            "Cloned",
            "let Cloned { base } = self; let mut copy = base.clone(); copy.pop();",
        ),
        (
            "Read",
            "let Read { base } = self; let alias = base; let _ = alias.len();",
        ),
        (
            "Other",
            "let Other { base } = self; let _ = base.len(); let mut n = 1; n += 1; let _ = n;",
        ),
        // 다른 값을 고르는 가지 — `base`는 읽기만 한다.
        (
            "Unrelated",
            "let Unrelated { base } = self; let mut other = String::new(); let alias = if base.is_empty() { &mut other } else { return }; alias.pop();",
        ),
        // 테스트 전용 팔·문장의 수정은 운영 빌드에 없다.
        (
            "Testarm",
            "let Testarm { base } = self; match flag() { #[cfg(test)] true => base.clear(), _ => {} }",
        ),
        (
            "Teststmt",
            "let Teststmt { base } = self; #[cfg(test)] base.clear(); #[cfg(test)] let alias = base; #[cfg(test)] { alias.pop(); }",
        ),
        // 테스트 전용 팔이 내는 값은 운영 빌드의 별칭이 아니다.
        (
            "Testvalue",
            "let Testvalue { base } = self; let _ = base.len(); let mut other = String::new(); let alias = match flag() { #[cfg(test)] true => base, _ => &mut other }; alias.pop();",
        ),
        (
            "Testnested",
            "let Testnested { base } = self; let _ = base.len(); let mut other = String::new(); let alias = if flag() { match flag() { #[cfg(test)] true => base, _ => &mut other } } else { return }; alias.pop();",
        ),
        (
            "Testdirect",
            "let Testdirect { base } = self; let _ = base.len(); let mut other = String::new(); (match flag() { #[cfg(test)] true => base, _ => &mut other }).pop();",
        ),
        // 다른 값을 고르는 가지를 곧바로 바꾼다 — `base`는 읽기만 한다.
        (
            "Directother",
            "let Directother { base } = self; let mut other = String::new(); (if base.is_empty() { &mut other } else { return }).pop();",
        ),
        // 가지가 내는 것이 사본이면 그 수정은 사본의 것이다.
        (
            "Copied",
            "let Copied { base } = self; (if flag() { base.clone() } else { return }).pop();",
        ),
        (
            "Copyowned",
            "let Copyowned { base } = self; (if flag() { base.to_owned() } else { return }).pop();",
        ),
        (
            "Copystring",
            "let Copystring { base } = self; (match flag() { true => base.to_string(), false => return }).push_str(\"/more\");",
        ),
        (
            "Copyfrom",
            "let Copyfrom { base } = self; (if flag() { String::from(base.as_str()) } else { return }).pop();",
        ),
        (
            "Copyformat",
            "let Copyformat { base } = self; (if flag() { format!(\"{base}\") } else { return }).pop();",
        ),
        (
            "Copyufcs",
            "let Copyufcs { base } = self; ({ Clone::clone(&*base) }).pop();",
        ),
        (
            "Copychain",
            "let Copychain { base } = self; base.clone().pop();",
        ),
        (
            "Copycast",
            "let Copycast { base } = self; ((if flag() { base.clone() } else { return }) as String).pop();",
        ),
    ];
    for (name, body) in changed.iter().chain(&kept) {
        let lower = name.to_lowercase();
        let tag = if changed.iter().any(|(n, _)| n == name) {
            "old"
        } else {
            "kept"
        };
        src.push_str(&format!(
            "pub struct {name} {{ base: String }}\nimpl {name} {{\n    pub fn new() -> {name} {{ {name} {{ base: \"https://h.test/{tag}-{lower}\".to_owned() }} }}\n    pub fn trim(&mut self) {{ {body} }}\n    pub fn call(&self) {{ let _ = get(&format!(\"{{}}/x\", self.base)); }}\n}}\n"
        ));
    }
    let c = Crate::new("moved", &src);
    let doc = c.doc(None);
    let r = rows(&doc);
    assert!(!r.iter().any(|x| x.2.contains("old")), "{r:#?}");
    let calls = of(&r, "call");
    assert_eq!(calls.len(), changed.len() + kept.len(), "{r:#?}");
    assert_eq!(
        calls
            .iter()
            .filter(|x| x.2 == "/x" && x.3 == "base")
            .count(),
        changed.len(),
        "every changed field keeps only the suffix: {r:#?}"
    );
    for (name, _) in kept {
        let channel = format!("/kept-{}/x", name.to_lowercase());
        assert!(
            has(&r, "call", "GET", &channel, "root"),
            "{channel}: {r:#?}"
        );
    }
}

/// 블록 `use`의 `#[cfg]`는 감싸는 함수·문장·모듈의 조건과 함께 본다. `#[cfg(not(windows))] fn` 안의
/// `#[cfg(windows)] use crate::send;`는 어느 빌드에도 없는 선언이다 — 그것이 매개변수 `send`와 지역 `url`을
/// 가리면 실제로는 콜백과 `/live`인 함수가 래퍼 호출 `/conditional`과 `win.test`를 사실로 냈다. 일부 빌드에만
/// 있는 `use`는 바깥 바인딩도 임포트도 확정하지 않고 한계로 센다. 감싸는 조건이 이미 요구하는 조건의 `use`는 늘
/// 있는 선언이다. `use`가 호출보다 뒤에 적혀도 같다.
#[test]
fn conditional_block_imports_are_intersected_with_the_enclosing_cfg() {
    let uses = "        #[cfg(windows)] use crate::send;\n        #[cfg(windows)] use crate::win::URL as url;\n";
    let body = |tag: &str, first: bool| {
        let calls =
            format!("        send(\"/{tag}\");\n        let _ = reqwest::get(url).await;\n");
        if first {
            format!("{uses}{calls}")
        } else {
            format!("{calls}{uses}")
        }
    };
    for first in [true, false] {
        let src = format!(
            r#"
pub fn send(_path: &str) {{}}
pub mod win {{ pub const URL: &str = "https://win.test/win"; }}

#[cfg(not(windows))]
pub async fn fallback(send: fn(&str)) {{
    let url = "https://prod.test/live";
    {{
{dead}    }}
}}
#[cfg(windows)]
pub async fn implied(send: fn(&str)) {{
    let url = "https://prod.test/never";
    {{
{implied}    }}
}}
pub async fn sometimes(send: fn(&str)) {{
    let url = "https://prod.test/maybe";
    {{
{sometimes}    }}
}}
pub async fn in_statement(send: fn(&str)) {{
    let url = "https://prod.test/statement";
    #[cfg(not(windows))]
    {{
{statement}    }}
}}
#[cfg(not(windows))]
pub mod unixonly {{
    pub async fn in_module(send: fn(&str)) {{
        let url = "https://prod.test/module";
        {{
{module}        }}
    }}
}}
pub struct Api;
#[cfg(not(windows))]
impl Api {{
    pub async fn in_impl(&self, send: fn(&str)) {{
        let url = "https://prod.test/impl";
        {{
{imp}        }}
    }}
}}
"#,
            dead = body("conditional", first),
            implied = body("implied", first),
            sometimes = body("sometimes", first),
            statement = body("statement-dead", first),
            module = body("module-dead", first),
            imp = body("impl-dead", first),
        );
        let wrappers = r#"{"format":"http-wrappers","version":1,"wrappers":[
            {"language":"rust","kind":"function","owner":"app","name":"send","pathArg":{"index":0},"defaultMethod":"POST","pathAnchor":"root"}
        ]}"#;
        let c = Crate::new("cond-block-use", &src);
        let doc = c.doc(Some(wrappers));
        let r = rows(&doc);
        // 없는 선언 — 바깥 매개변수와 지역 값이 그대로다.
        for (name, path) in [
            ("fallback", "/live"),
            ("in_statement", "/statement"),
            ("in_module", "/module"),
            ("in_impl", "/impl"),
        ] {
            assert_eq!(of(&r, name).len(), 1, "{name} (use first: {first}): {r:#?}");
            assert!(has(&r, name, "GET", path, "root"), "{name}: {r:#?}");
        }
        // 늘 있는 선언 — 임포트가 가린다.
        assert!(has(&r, "implied", "POST", "/implied", "root"), "{r:#?}");
        assert!(has(&r, "implied", "GET", "/win", "root"), "{r:#?}");
        assert_eq!(of(&r, "implied").len(), 2, "{r:#?}");
        // 일부 빌드에만 있는 선언 — 어느 쪽도 확정하지 않는다.
        let sometimes = of(&r, "sometimes");
        assert_eq!(sometimes.len(), 1, "{r:#?}");
        assert!(
            sometimes[0].1 == "GET" && sometimes[0].2.starts_with("DYN:"),
            "neither the import nor the outer value is proven: {r:#?}"
        );
        let text = doc["facts"].to_string();
        for absent in ["/conditional", "/sometimes", "/maybe", "-dead", "/never"] {
            assert!(
                !text.contains(absent),
                "{absent} (use first: {first}): {r:#?}"
            );
        }
        let l = limitations(&doc);
        assert!(
            l.iter().any(|x| x.starts_with("route-call-coverage: 2 name(s) are bound by a block `use` that only some builds compile (app::send, app::url)")),
            "{l:#?}"
        );
    }
}

/// 테스트 전용 `match` 팔은 패턴도 본문도 읽지 않는다 — `#[cfg(test)] true => get("…/fixture")`의 요청이 운영
/// 요청 `/live`와 함께 사실로 나갔다. 감싸는 조건과 함께 성립하지 않는 팔도 같다. 조건이 남는 팔은 읽는다.
#[test]
fn test_only_match_arms_are_not_read() {
    let src = r#"
pub async fn pick(flag: bool) {
    let _ = match flag {
        #[cfg(test)]
        true => reqwest::get("https://mock.test/fixture").await,
        _ => reqwest::get("https://prod.test/live").await,
    };
}
pub async fn guard(flag: bool) {
    match flag {
        #[cfg(test)]
        x if { let _ = reqwest::get("https://mock.test/guard").await; x } => {}
        #[cfg(not(test))]
        true => { let _ = reqwest::get("https://prod.test/kept").await; }
        #[cfg(unix)]
        false => { let _ = reqwest::get("https://u.test/unix-arm").await; }
        _ => {}
    }
}
#[cfg(not(windows))]
pub async fn dead_arm(flag: bool) {
    match flag {
        #[cfg(windows)]
        true => { let _ = reqwest::get("https://win.test/dead-arm").await; }
        _ => { let _ = reqwest::get("https://prod.test/alive").await; }
    }
}
"#;
    let c = Crate::new("test-arm", src);
    let doc = c.doc(None);
    let r = rows(&doc);
    let text = doc["facts"].to_string();
    for absent in ["mock.test", "/fixture", "/guard", "/dead-arm"] {
        assert!(!text.contains(absent), "{absent}: {r:#?}");
    }
    assert!(has(&r, "pick", "GET", "/live", "root"), "{r:#?}");
    assert_eq!(of(&r, "pick").len(), 1, "{r:#?}");
    assert!(has(&r, "guard", "GET", "/kept", "root"), "{r:#?}");
    assert!(has(&r, "guard", "GET", "/unix-arm", "root"), "{r:#?}");
    assert!(has(&r, "dead_arm", "GET", "/alive", "root"), "{r:#?}");
    assert_eq!(r.len(), 4, "{r:#?}");
}

/// 알려지지 않은 매크로에 넘긴 `mut` 지역과 필드는 펼친 본문이 바꿀 수 있다 — 읽기만 하는 매크로, 공유 참조, 바뀔 수
/// 없는 지역은 확정된 경로 그대로다.
#[test]
fn macros_that_may_change_a_url_make_it_dynamic() {
    let c = Crate::new(
        "macro-mutation",
        r#"
use reqwest::Client;
macro_rules! add { ($s:expr) => { $s.push_str("/x") }; }
macro_rules! show { ($s:expr) => { let _ = $s; }; }

pub fn changed(c: &Client) {
    let mut u = String::from("https://h.test/changed");
    add!(u);
    c.get(&u).send();
}
pub fn printed(c: &Client) {
    let mut u = String::from("https://h.test/printed");
    println!("{}", u);
    c.get(&u).send();
    u.clear();
}
pub fn logged(c: &Client) {
    let u = String::from("https://h.test/logged");
    println!("{}", u);
    show!(u.len());
    c.get(&u).send();
}
pub fn shared(c: &Client) {
    let u = String::from("https://h.test/shared");
    show!(&u);
    c.get(&u).send();
}
"#,
    );
    let r = rows(&c.doc(None));
    assert!(no_root(&r, "changed"), "{r:#?}");
    for name in ["logged", "shared"] {
        assert!(has(&r, name, "GET", &format!("/{name}"), "root"), "{r:#?}");
    }
}

/// 읽기 전용 매크로는 이름이 아니라 출처로 믿는다 — 워크스페이스가 같은 이름으로 정의한 매크로, 모르는 크레이트의
/// 매크로, `log`라는 이름의 모듈을 거친 매크로는 URL을 바꿀 수 있다. `&u`로 넘겨도 `(&$s:ident)` 매처는 `u`를 바꾼다.
#[test]
fn reading_macros_are_trusted_by_origin_not_by_name() {
    let send = |name: &str, call: &str| {
        format!(
            "pub fn {name}(c: &Client) {{ let mut u = String::from(\"https://h.test/{name}\"); {call}; \
             c.get(&u).send(); }}\n"
        )
    };
    let c = Crate::new(
        "macro-origin",
        &[
            "use reqwest::Client;\nuse tokio::join;\nuse tracing as t;\n\
             macro_rules! info { ($s:ident) => { $s.push_str(\"/y\") }; }\n\
             macro_rules! writeln { ($a:expr, $s:ident) => { $s.push_str(\"/y\") }; }\n\
             macro_rules! by_ref { (&$s:ident) => { $s.push_str(\"/y\") }; }\n\
             mod other { use mylib::warn; "
                .to_string(),
            send("foreign", "warn!(u)").replace("&Client", "&reqwest::Client"),
            "}\n".to_string(),
            send("local", "info!(u)"),
            send("local_write", "writeln!(1, u)"),
            send("reference", "by_ref!(&u)"),
            send(
                "nested",
                "macro_rules! event { ($s:ident) => { $s.clear() }; } event!(u)",
            ),
            send("unknown_path", "mylib::debug!(u)"),
            send("unsourced", "json!(u)"),
            send("std", "println!(\"{}\", u)"),
            send("qualified", "tracing::info!(\"{}\", u)"),
            send("aliased", "t::warn!(\"{}\", u)"),
            send("imported", "join!(async { u.len() })"),
        ]
        .concat(),
    );
    let r = rows(&c.doc(None));
    for name in [
        "foreign",
        "local",
        "local_write",
        "reference",
        "nested",
        "unknown_path",
        "unsourced",
    ] {
        assert!(no_root(&r, name), "{name}: {r:#?}");
        assert!(!of(&r, name).is_empty(), "{name}: {r:#?}");
    }
    for name in ["std", "qualified", "aliased", "imported"] {
        assert!(has(&r, name, "GET", &format!("/{name}"), "root"), "{r:#?}");
    }
}
