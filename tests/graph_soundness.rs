//! 그래프의 확정 간선이 실제 빌드의 이름 해석과 어긋나던 자리들을 실제 수확으로 검증한다.
//!
//! 각 fixture는 rustc로 컴파일되는 코드다. 확정 간선(`tentative: false`)은 `cycles --strict`·`rules
//! --strict`·`dead`가 그대로 믿으므로, 여기서 보는 것은 "그 빌드에 없는 호출이 확정으로 남지 않는가"와
//! "실제로 도는 호출이 끊기지 않는가" 두 방향이다.

use rustograph::graph::{Document, EdgeKind, Level};
use rustograph::{analysis, source};

/// 임시 디렉터리의 단일 패키지 워크스페이스를 심볼 레벨로 수확하고 지운다.
fn harvest(tag: &str, main: &str) -> Document {
    let manifest =
        format!("[package]\nname='{tag}'\nversion='0.1.0'\nedition='2021'\n[workspace]\n");
    harvest_files(tag, &[("Cargo.toml", &manifest), ("src/main.rs", main)])
}

/// 임시 디렉터리에 `files`(상대 경로, 내용)를 쓴 워크스페이스를 심볼 레벨로 수확하고 지운다.
fn harvest_files(tag: &str, files: &[(&str, &str)]) -> Document {
    let root = std::env::temp_dir().join(format!(
        "rustograph-graph-soundness-{tag}-{}",
        std::process::id()
    ));
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let doc = source::load(
        &root,
        &source::Options {
            symbol_level: true,
            ..Default::default()
        },
    );
    std::fs::remove_dir_all(&root).unwrap();
    doc.unwrap()
}

/// `from → to` `kind` 확정 간선들의 조건 — 간선이 없으면 빈 벡터다.
fn firm(doc: &Document, from: &str, to: &str, kind: EdgeKind) -> Vec<Option<String>> {
    doc.edges
        .iter()
        .filter(|e| e.from == from && e.to == to && e.kind == kind && !e.tentative)
        .map(|e| e.cfg.clone())
        .collect()
}

/// `from → to` 간선(종류·확정 여부 무관)이 있는가.
fn any_edge(doc: &Document, from: &str, to: &str) -> bool {
    doc.edges.iter().any(|e| e.from == from && e.to == to)
}

/// 문서의 unreachable 정점 ID.
fn dead_ids(doc: &Document) -> Vec<String> {
    analysis::dead(doc)
        .unwrap()
        .findings
        .into_iter()
        .map(|f| f.id)
        .collect()
}

/// `#[cfg(test)]`가 켜진 빌드를 뺀 문서의 unreachable 정점 ID — `dead --exclude-tests`와 같다.
fn dead_ids_without_tests(doc: &Document) -> Vec<String> {
    dead_ids(&doc.without_tests())
}

/// 문장에 단 `#[cfg]`는 그 문장의 간선 조건이다. 조건부 `let`은 그 조건이 꺼진 빌드에서 바깥 이름을 가리지
/// 않는다 — 일반 빌드의 `prod()`는 함수 `prod`이고 `helper()`는 테스트 빌드에만 있다.
#[test]
fn statement_cfg_gates_bindings_and_calls() {
    let doc = harvest(
        "stmtcfg",
        r#"
fn prod() {}
fn helper() {}
fn main() {
    #[cfg(test)]
    let prod = || {};
    prod();
    #[cfg(test)]
    helper();
}
"#,
    );
    assert_eq!(
        firm(&doc, "stmtcfg::main", "stmtcfg::helper", EdgeKind::Call),
        [Some("test".to_string())],
        "the call statement's own #[cfg] is the edge condition"
    );
    assert_eq!(
        firm(&doc, "stmtcfg::main", "stmtcfg::prod", EdgeKind::Call),
        [Some("not (test)".to_string())],
        "without the conditional closure the name is the outer function"
    );
    assert_eq!(dead_ids_without_tests(&doc), ["stmtcfg::helper"]);
}

/// 함수 본문 안의 `use`는 그 블록 전체에서 모듈의 같은 이름을 가린다 — 선언이 호출보다 뒤에 있어도 같다.
#[test]
fn block_use_shadows_module_names() {
    for (tag, body) in [
        ("blockuse", "use crate::real::run; run();"),
        ("blockuselate", "run(); use crate::real::run;"),
    ] {
        let doc = harvest(
            tag,
            &format!(
                "mod real {{ pub fn run() {{}} }}\n#[allow(dead_code)]\nfn run() {{ main() }}\nfn main() {{ {body} }}\n"
            ),
        );
        let (main, root, real) = (
            format!("{tag}::main"),
            format!("{tag}::run"),
            format!("{tag}::real::run"),
        );
        assert_eq!(firm(&doc, &main, &real, EdgeKind::Call), [None], "{tag}");
        assert!(!any_edge(&doc, &main, &root), "{tag}: {:?}", doc.edges);
        assert_eq!(dead_ids(&doc), [root], "{tag}");
        assert!(analysis::cycles(&doc).cycles.is_empty(), "{tag}");
    }
}

/// 블록 안에 선언한 아이템(정점이 없다)도 모듈의 같은 이름을 가린다 — 바깥 함수로 확정 간선을 내지 않는다.
#[test]
fn block_items_shadow_module_names() {
    let doc = harvest(
        "blockitem",
        r#"
#[allow(dead_code)]
fn run() {
    main()
}
fn main() {
    run();
    fn run() {}
}
"#,
    );
    assert!(
        !any_edge(&doc, "blockitem::main", "blockitem::run"),
        "{:?}",
        doc.edges
    );
}

/// `Type::assoc()`는 고유 연관 함수가 있으면 그것이다 — 같은 이름의 트레이트 impl로는 확정 간선을 내지
/// 않는다. 명시적 UFCS(`<S as Tr>::ping()`)는 그 트레이트의 impl에만 닿는다.
#[test]
fn inherent_associated_function_wins_over_trait_impl() {
    let doc = harvest(
        "inherent",
        r#"
struct S;
impl S {
    fn ping() {}
}
#[allow(dead_code)]
trait Tr {
    fn ping();
}
impl Tr for S {
    fn ping() {
        start()
    }
}
fn start() {
    S::ping();
    let p = S::ping;
    p();
}
fn main() {
    start()
}
"#,
    );
    assert!(!firm(&doc, "inherent::start", "inherent::S::ping", EdgeKind::Call).is_empty());
    assert!(
        !any_edge(&doc, "inherent::start", "inherent::S::<Tr>::ping"),
        "{:?}",
        doc.edges
    );
    assert!(analysis::cycles(&doc).cycles.is_empty());

    let ufcs = harvest(
        "ufcs",
        r#"
struct S;
impl S {
    #[allow(dead_code)]
    fn ping() {}
}
trait Tr {
    fn ping();
}
impl Tr for S {
    fn ping() {}
}
fn main() {
    <S as Tr>::ping()
}
"#,
    );
    assert!(!firm(&ufcs, "ufcs::main", "ufcs::S::<Tr>::ping", EdgeKind::Call).is_empty());
    assert!(
        !any_edge(&ufcs, "ufcs::main", "ufcs::S::ping"),
        "{:?}",
        ufcs.edges
    );
}

/// 고유 함수가 없고 같은 이름을 주는 트레이트 impl이 둘이면 어느 쪽인지 구문만으로는 모른다 — 둘 다 추정이다.
#[test]
fn ambiguous_trait_associated_functions_are_tentative() {
    let doc = harvest(
        "ambig",
        r#"
struct S;
trait A {
    fn make() -> u8;
}
trait B {
    fn make() -> u16;
}
impl A for S {
    fn make() -> u8 {
        1
    }
}
impl B for S {
    fn make() -> u16 {
        2
    }
}
fn main() {
    let _: u8 = <S as A>::make();
    let _: u16 = <S as B>::make();
}
mod other {
    pub fn pick() -> u8 {
        use super::A;
        super::S::make()
    }
}
"#,
    );
    for to in ["ambig::S::<A>::make", "ambig::S::<B>::make"] {
        let edges: Vec<_> = doc
            .edges
            .iter()
            .filter(|e| e.from == "ambig::other::pick" && e.to == to)
            .collect();
        assert!(!edges.is_empty(), "{to}");
        assert!(edges.iter().all(|e| e.tentative), "{to}: {edges:?}");
    }
}

/// `self.m()`의 self 타입을 알아도 그 타입 아래에 `m`이 없으면(트레이트 기본 메서드, `Deref` 대상) 이름
/// 팬아웃으로 돌아간다 — 타입을 찾았다는 것만으로 후보를 끊지 않는다.
#[test]
fn self_calls_without_a_direct_method_fall_back_to_fan_out() {
    let doc = harvest(
        "selfdef",
        r#"
trait Ext {
    fn def(&self) {
        leaf()
    }
}
struct S;
impl Ext for S {}
impl S {
    fn run(&self) {
        self.def()
    }
}
fn leaf() {}
fn main() {
    S::run(&S)
}
"#,
    );
    assert!(
        any_edge(&doc, "selfdef::S::run", "selfdef::Ext::def"),
        "{:?}",
        doc.edges
    );
    assert_eq!(dead_ids(&doc), Vec::<String>::new());

    let deref = harvest(
        "selfderef",
        r#"
use std::ops::Deref;
struct Inner;
impl Inner {
    fn ping(&self) {
        leaf()
    }
}
struct S(Inner);
impl Deref for S {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}
impl S {
    fn call(&self) {
        self.ping()
    }
}
fn leaf() {}
fn main() {
    S(Inner).call()
}
"#,
    );
    assert!(
        any_edge(&deref, "selfderef::S::call", "selfderef::Inner::ping"),
        "{:?}",
        deref.edges
    );
    let dead = dead_ids(&deref);
    assert!(!dead.contains(&"selfderef::Inner::ping".to_string()));
    assert!(!dead.contains(&"selfderef::leaf".to_string()));
}

/// 2018 이후 에디션에서 `use`가 아닌 경로의 첫 이름이 현재 모듈에 없으면 그것은 프렐류드나 외부 크레이트다 —
/// 크레이트 루트의 같은 이름 아이템(`pub type Result<T>`)이 아니다.
#[test]
fn prelude_names_do_not_resolve_to_crate_root_items() {
    let manifest = "[package]\nname='rootfb'\nversion='0.1.0'\nedition='2021'\n[workspace]\n";
    let doc = harvest_files(
        "rootfb",
        &[
            ("Cargo.toml", manifest),
            (
                "src/lib.rs",
                r#"
pub mod core;
pub type Result<T> = std::result::Result<T, core::CoreError>;
#[allow(dead_code)]
fn drop(_: u8) {}
"#,
            ),
            (
                "src/core.rs",
                r#"
#[derive(Debug)]
pub struct CoreError;
pub struct Holder {
    pub last: Result<u32, std::io::Error>,
}
pub fn parse_header() -> Result<u32, std::io::Error> {
    let boxed = Box::new(1u32);
    drop(boxed);
    Ok(1)
}
"#,
            ),
        ],
    );
    for from in ["rootfb::core::parse_header", "rootfb::core::Holder"] {
        assert!(
            !any_edge(&doc, from, "rootfb::Result"),
            "{from}: {:?}",
            doc.edges
        );
    }
    assert!(
        !any_edge(&doc, "rootfb::core::parse_header", "rootfb::drop"),
        "{:?}",
        doc.edges
    );
    assert!(analysis::cycles(&doc.view(Level::Module).unwrap())
        .cycles
        .is_empty());
}

/// 2015 에디션에서는 `use`가 아닌 경로도 크레이트 루트에서 시작할 수 있다 — 그 폴백은 그대로 남는다.
#[test]
fn edition_2015_keeps_crate_root_paths() {
    let manifest = "[package]\nname='rootold'\nversion='0.1.0'\nedition='2015'\n[workspace]\n";
    let doc = harvest_files(
        "rootold",
        &[
            ("Cargo.toml", manifest),
            (
                "src/lib.rs",
                "pub mod inner;\npub mod util { pub fn help() {} }\n",
            ),
            ("src/inner.rs", "pub fn run() { ::util::help() }\n"),
        ],
    );
    assert!(
        any_edge(&doc, "rootold::inner::run", "rootold::util::help"),
        "{:?}",
        doc.edges
    );
}

/// 식별자 패턴으로만 쓰인 const도 쓰인 것이다 — `match x { P_MATCH => .. }`는 바인딩이 아니라 비교다.
#[test]
fn constants_used_only_as_patterns_are_referenced() {
    let doc = harvest(
        "patconst",
        r#"
const P_MATCH: u8 = 1;
const P_IFLET: u8 = 2;
const P_OR_A: u8 = 3;
const P_OR_B: u8 = 4;
const P_TUPLE: u8 = 5;
const P_REF: u8 = 6;
fn main() {
    let x = 1u8;
    match x {
        P_MATCH => {}
        P_OR_A | P_OR_B => {}
        _ => {}
    }
    if let P_IFLET = x {}
    if let (P_TUPLE, _) = (x, x) {}
    if let &P_REF = &x {}
}
"#,
    );
    assert_eq!(dead_ids(&doc), Vec::<String>::new());
    assert!(!firm(
        &doc,
        "patconst::main",
        "patconst::P_MATCH",
        EdgeKind::References
    )
    .is_empty());
}

/// 연관 상수의 초기식과 타입은 그 타입(트레이트 기본값이면 트레이트)이 쓰는 것이다 — 상수 정점이 없다고
/// 초기식을 버리면 거기서만 부르는 `const fn`이 rustc 경고 없이 unreachable이었다. 자기 타입으로 가는 간선은
/// 재귀 데이터 정의가 아니니 순환으로 세지 않는다.
#[test]
fn associated_const_initializers_are_harvested() {
    let doc = harvest(
        "assocconst",
        r#"
struct Limits(usize);
struct Unit;
impl Limits {
    const MAX: usize = max_value();
    const ZERO: Limits = Limits(0);
    const UNIT: Unit = Unit;
}
const fn max_value() -> usize {
    4
}
trait Named {
    const NAME: &'static str = default_name();
}
const fn default_name() -> &'static str {
    "n"
}
impl Named for Limits {}
impl Named for u8 {
    const NAME: &'static str = byte_name();
}
const fn byte_name() -> &'static str {
    "u8"
}
fn main() {
    let _ = [0u8; Limits::MAX];
    let _ = (Limits::ZERO.0, Limits::UNIT, <Limits as Named>::NAME, u8::NAME);
}
"#,
    );
    assert!(!firm(
        &doc,
        "assocconst::Limits",
        "assocconst::max_value",
        EdgeKind::Call
    )
    .is_empty());
    assert!(!firm(
        &doc,
        "assocconst::Named",
        "assocconst::default_name",
        EdgeKind::Call
    )
    .is_empty());
    assert!(any_edge(&doc, "assocconst::Limits", "assocconst::Unit"));
    assert!(!any_edge(&doc, "assocconst::Limits", "assocconst::Limits"));
    assert!(any_edge(&doc, "assocconst", "assocconst::byte_name"));
    let dead = dead_ids(&doc);
    for id in ["max_value", "default_name", "Unit"] {
        assert!(
            !dead.contains(&format!("assocconst::{id}")),
            "{id}: {dead:?}"
        );
    }
    assert!(analysis::cycles(&doc).cycles.is_empty());
}

/// impl 헤더의 타입 매개변수는 모듈의 같은 이름 구조체보다 먼저다 — `impl<T> Ext for T`는 `struct T`의 impl이
/// 아니다. 매개변수 철자를 `U`로 바꾼 것과 같은 그래프여야 한다.
#[test]
fn blanket_impl_parameter_is_not_a_same_named_struct() {
    let source = |param: &str| {
        format!(
            "#[allow(dead_code)]\nstruct T;\ntrait Ext {{ fn m(&self); }}\nimpl<{param}> Ext for {param} {{ fn m(&self) {{ leaf() }} }}\nfn leaf() {{}}\nfn main() {{ 1u8.m() }}\n"
        )
    };
    let doc = harvest("blanket", &source("T"));
    assert!(
        !doc.vertices.iter().any(|v| v.id == "blanket::T::<Ext>::m"),
        "the blanket impl has no method vertex under the struct"
    );
    assert!(!any_edge(&doc, "blanket::T", "blanket::Ext"));
    assert_eq!(dead_ids(&doc), ["blanket::T"]);
    let renamed = harvest("blanket", &source("U"));
    assert_eq!(dead_ids(&renamed), dead_ids(&doc));
    assert_eq!(doc.edges.len(), renamed.edges.len());
}

/// 아이템 위치의 매크로 호출은 펼치지 않는다 — 그 건수를 limitation으로 센다(말없이 빠뜨리지 않는다).
#[test]
fn item_position_macro_invocations_are_counted() {
    let doc = harvest(
        "itemmac",
        r#"
macro_rules! impl_op {
    ($t:ty) => {
        impl Op for $t {
            fn op(&self) {}
        }
    };
}
trait Op {
    fn op(&self);
}
impl_op!(u8);
thread_local! {
    static TL: std::cell::RefCell<u32> = std::cell::RefCell::new(1);
}
fn main() {
    1u8.op();
    TL.with(|_| ());
}
"#,
    );
    assert!(
        doc.limitations
            .iter()
            .any(|l| l.starts_with("2 item-position macro invocations")),
        "{:?}",
        doc.limitations
    );
}

/// `#[cfg]`로 갈린 같은 이름의 모듈은 모든 선언의 합집합이다 — 마지막 선언만 남기면 다른 빌드의 하위 트리가
/// 통째로 사라졌다. 선언 순서를 바꾸거나 두 `#[path]` 파일로 나눠도 일반 빌드의 결과가 같다.
#[test]
fn cfg_split_duplicate_modules_keep_every_declaration() {
    let prod = "#[cfg(not(test))]\nmod backend { pub fn run() { super::live(); } }\n";
    let test = "#[cfg(test)]\nmod backend { pub fn run() {} }\n";
    let rest = "fn live() {}\nfn main() { backend::run() }\n";
    for (tag, first, second) in [("dupmod", prod, test), ("dupmodrev", test, prod)] {
        let doc = harvest(tag, &format!("{first}{second}{rest}"));
        assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new(), "{tag}");
        assert_eq!(dead_ids(&doc), Vec::<String>::new(), "{tag}");
        let runs: Vec<_> = doc
            .vertices
            .iter()
            // 같은 경로의 선언 둘은 소스 인스턴스 ID로 갈린다(`backend::@..::run`).
            .filter(|v| v.id.starts_with(&format!("{tag}::backend::")) && v.id.ends_with("::run"))
            .map(|v| v.cfg.clone())
            .collect();
        assert_eq!(runs.len(), 2, "{tag}: {runs:?}");
        assert!(runs.contains(&Some("not (test)".to_string())), "{runs:?}");
        assert!(runs.contains(&Some("test".to_string())), "{runs:?}");
    }

    let manifest = "[package]\nname='duppath'\nversion='0.1.0'\nedition='2021'\n[workspace]\n";
    let doc = harvest_files(
        "duppath",
        &[
            ("Cargo.toml", manifest),
            (
                "src/main.rs",
                "#[cfg(not(test))]\n#[path = \"prod.rs\"]\nmod backend;\n#[cfg(test)]\n#[path = \"fake.rs\"]\nmod backend;\nfn live() {}\nfn main() { backend::run() }\n",
            ),
            ("src/prod.rs", "pub fn run() { super::live(); }\n"),
            ("src/fake.rs", "pub fn run() {}\n"),
        ],
    );
    assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new());
    assert!(
        !doc.limitations.iter().any(|l| l.contains("orphan")),
        "{:?}",
        doc.limitations
    );
}

/// 같은 이름을 한쪽은 인라인으로, 다른 쪽은 `#[path]` 파일로 선언해도 그 모듈은 두 선언의 합집합이다 — 예전에는
/// 뒤의 선언을 limitation만 남기고 버려, 일반 빌드에서 실제로 도는 `prod.rs`의 `run → live`가 사라지고 `live`가
/// unreachable로 나왔다. 선언 순서와 무관하다.
#[test]
fn inline_and_file_declarations_of_one_module_are_both_kept() {
    let inline = "#[cfg(test)]\nmod api { pub fn run() {} }\n";
    let file = "#[cfg(not(test))]\n#[path = \"prod.rs\"]\nmod api;\n";
    let rest = "fn live() {}\nfn main() { api::run() }\n";
    for (tag, first, second) in [("mixmod", inline, file), ("mixmodrev", file, inline)] {
        let manifest =
            format!("[package]\nname='{tag}'\nversion='0.1.0'\nedition='2021'\n[workspace]\n");
        let doc = harvest_files(
            tag,
            &[
                ("Cargo.toml", &manifest),
                ("src/main.rs", &format!("{first}{second}{rest}")),
                ("src/prod.rs", "pub fn run() { super::live(); }\n"),
            ],
        );
        assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new(), "{tag}");
        assert_eq!(dead_ids(&doc), Vec::<String>::new(), "{tag}");
        let mut runs: Vec<_> = doc
            .vertices
            .iter()
            .filter(|v| v.id.starts_with(&format!("{tag}::api::")) && v.id.ends_with("::run"))
            .map(|v| v.cfg.clone())
            .collect();
        runs.sort();
        assert_eq!(
            runs,
            [Some("not (test)".to_string()), Some("test".to_string())],
            "{tag}: each declaration's items inherit its #[cfg]"
        );
        assert!(
            !doc.limitations
                .iter()
                .any(|l| l.contains("orphan") || l.contains("other form")),
            "{tag}: {:?}",
            doc.limitations
        );
    }
}

/// 섞인 선언의 자식 모듈은 제 묶음의 기준 디렉터리와 조건을 따른다 — 인라인 본문의 `mod helper;`는
/// `src/api/helper.rs`이고(`#[path]`로 실린 파일의 `mod helper;`라면 `src/helper.rs`다), 테스트 선언에만 있는
/// 자식은 테스트 전용이다.
#[test]
fn children_of_a_mixed_module_follow_their_own_declaration() {
    let manifest = "[package]\nname='mixchild'\nversion='0.1.0'\nedition='2021'\n[workspace]\n";
    let doc = harvest_files(
        "mixchild",
        &[
            ("Cargo.toml", manifest),
            (
                "src/main.rs",
                "#[cfg(not(test))]\n#[path = \"prod.rs\"]\nmod api;\n#[cfg(test)]\nmod api { pub mod helper; pub fn run() { helper::fake() } }\nfn main() { api::run() }\n",
            ),
            ("src/prod.rs", "pub fn run() {}\n"),
            ("src/api/helper.rs", "pub fn fake() {}\n"),
        ],
    );
    let helper = doc
        .vertices
        .iter()
        .find(|v| v.id == "mixchild::api::helper")
        .unwrap_or_else(|| {
            panic!(
                "the inline body's child module is loaded: {:?}",
                doc.limitations
            )
        });
    assert_eq!(helper.cfg.as_deref(), Some("test"));
    assert!(doc
        .vertices
        .iter()
        .any(|v| v.id == "mixchild::api::helper::fake"));
    assert!(
        !doc.limitations
            .iter()
            .any(|l| l.contains("orphan") || l.contains("no file")),
        "{:?}",
        doc.limitations
    );
    // 일반 빌드에는 테스트 선언의 하위 트리가 없다.
    let prod = doc.without_tests();
    assert!(
        !prod
            .vertices
            .iter()
            .any(|v| v.id.starts_with("mixchild::api::helper")),
        "the test-only declaration's child is not part of the non-test build"
    );
}

/// 재노출을 제공한 직접 의존은 쓰인 것이다 — 대상이 정의 위치(`corelib::ping`)로 정규화돼도 경로가 들어선
/// 크레이트 `facade`의 사용 증거가 남는다. 경로로 쓰든 `use`로 들이든 타입 자리에 쓰든 같다.
#[test]
fn reexporting_dependency_counts_as_used() {
    let package = |name: &str, deps: &str| {
        format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n[dependencies]\n{deps}")
    };
    for (tag, main) in [
        ("facadepath", "fn main() { facade::ping() }\n"),
        ("facadeuse", "use facade::ping;\nfn main() { ping() }\n"),
        // 블록 안의 `use`도 모듈의 `use`와 같은 증거를 남긴다.
        ("facadeblock", "fn main() { use facade::ping; ping() }\n"),
        ("facadeglob", "fn main() { use facade::*; ping() }\n"),
        (
            "facadecfg",
            "fn main() { #[cfg(not(test))] use facade::ping; #[cfg(test)] use facade::ping; ping() }\n",
        ),
        (
            "facadetype",
            "struct Holder { _c: facade::Config }\nfn main() { let _ = Holder { _c: facade::Config }; }\n",
        ),
        // 재노출된 트레이트를 들여 메서드만 부른다 — 경로로는 다시 쓰이지 않지만 `facade` 없이는 빌드되지 않는다.
        (
            "facadetrait",
            "use facade::Ping;\nfn main() { 1u8.ping() }\n",
        ),
        (
            "facadetraitanon",
            "use facade::Ping as _;\nfn main() { 1u8.ping() }\n",
        ),
        (
            "facadetraitblock",
            "fn main() { use facade::Ping; 1u8.ping() }\n",
        ),
        (
            "facadetraitblockanon",
            "fn main() { { use facade::Ping as _; 1u8.ping() } }\n",
        ),
        (
            "facadetraitcfg",
            "fn main() { #[cfg(not(test))] use facade::Ping as _; #[cfg(test)] use facade::Ping as _; 1u8.ping() }\n",
        ),
        (
            "facadetraitgroup",
            "fn main() { use facade::{Ping as _}; 1u8.ping() }\n",
        ),
        // 2018 판 이후 하위 모듈의 `use facade::..`는 루트에 같은 이름의 모듈이 있어도 외부 크레이트다.
        (
            "facaderootblock",
            "mod facade {}\nmod m { pub fn go() { use facade::Ping as _; 1u8.ping() } }\nfn main() { m::go() }\n",
        ),
        (
            "facaderootuse",
            "mod facade {}\nmod m { use facade::Ping as _; pub fn go() { 1u8.ping() } }\nfn main() { m::go() }\n",
        ),
        (
            "facaderootfn",
            "mod facade { pub fn ping() {} }\nmod m { pub fn go() { use facade::ping; ping() } }\nfn main() { m::go() }\n",
        ),
        (
            "facaderootglob",
            "mod facade { pub fn ping() {} }\nmod m { use facade::*; pub fn go() { ping() } }\nfn main() { m::go() }\n",
        ),
        (
            "facaderootblockglob",
            "mod facade { pub fn ping() {} }\nmod m { pub fn go() { use facade::*; ping() } }\nfn main() { m::go() }\n",
        ),
    ] {
        let root = std::env::temp_dir().join(format!(
            "rustograph-graph-soundness-{tag}-{}",
            std::process::id()
        ));
        if root.exists() {
            std::fs::remove_dir_all(&root).unwrap();
        }
        let files = [
            (
                "Cargo.toml",
                "[workspace]\nmembers=['app','facade','corelib']\nresolver='2'\n".to_string(),
            ),
            (
                "app/Cargo.toml",
                package("app", "facade={path='../facade'}\n"),
            ),
            ("app/src/main.rs", main.to_string()),
            (
                "facade/Cargo.toml",
                package("facade", "corelib={path='../corelib'}\n"),
            ),
            (
                "facade/src/lib.rs",
                "pub use corelib::ping;\npub use corelib::Config;\npub use corelib::Ping;\n".to_string(),
            ),
            ("corelib/Cargo.toml", package("corelib", "")),
            (
                "corelib/src/lib.rs",
                "pub fn ping() {}\npub struct Config;\npub trait Ping { fn ping(&self); }\nimpl Ping for u8 { fn ping(&self) {} }\n"
                    .to_string(),
            ),
        ];
        for (path, text) in &files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let loaded = source::load(
            &root,
            &source::Options {
                symbol_level: true,
                ..Default::default()
            },
        );
        let report = rustograph::deps::report(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let (doc, report) = (loaded.unwrap(), report.unwrap());
        assert!(
            report.unused.is_empty(),
            "{tag}: {:?}",
            report
                .unused
                .iter()
                .map(|u| format!("{} -> {}", u.package, u.dep))
                .collect::<Vec<_>>()
        );
        assert!(
            doc.edges
                .iter()
                .any(|e| e.to == "facade" && !e.tentative && e.kind != EdgeKind::Depends),
            "{tag}"
        );
        // 루트의 같은 이름 모듈 안으로는 간선이 가지 않는다 — 그 안의 `ping`은 불리지 않는다.
        assert!(
            !doc.edges.iter().any(|e| e.to.starts_with("app::facade")
                && e.from.starts_with("app::m")
                && e.kind != EdgeKind::Contains),
            "{tag}: {:?}",
            doc.edges
                .iter()
                .filter(|e| e.to.starts_with("app::facade"))
                .collect::<Vec<_>>()
        );
        if tag.starts_with("facaderoot") && main.contains("ping()") && !main.contains("1u8") {
            assert!(
                doc.edges
                    .iter()
                    .any(|e| e.from == "app::m::go" && e.to == "corelib::ping" && !e.tentative),
                "{tag}"
            );
            assert!(dead_ids(&doc).contains(&"app::facade::ping".to_string()), "{tag}");
        }
    }
}

/// 조건부 고유 메서드는 그 조건이 켜진 빌드에서만 같은 이름의 트레이트 구현을 가린다. 일반 빌드의
/// `S::ping()`은 `impl Tr for S`의 `ping`이다 — `#[cfg(test)]` 고유 메서드만 남기면 `--exclude-tests`에서
/// 실제로 도는 `live`가 unreachable이 된다. 조건 없는 고유 메서드는 여전히 혼자 대상이다.
#[test]
fn conditional_inherent_method_shadows_only_under_its_cfg() {
    let doc = harvest(
        "condinherent",
        "struct S;\ntrait Tr { fn ping(); }\n\
         impl S { #[cfg(test)] fn ping() {} }\n\
         impl Tr for S { fn ping() { live() } }\n\
         fn live() {}\nfn main() { S::ping() }\n",
    );
    let main = "condinherent::main";
    assert_eq!(
        firm(&doc, main, "condinherent::S::ping", EdgeKind::Call),
        [Some("test".to_string())]
    );
    assert_eq!(
        firm(&doc, main, "condinherent::S::<Tr>::ping", EdgeKind::Call),
        [Some("not (test)".to_string())]
    );
    // 일반 빌드에서 도는 트레이트 구현과 그것이 부르는 `live`는 살아 있다. 선언 메서드 `Tr::ping`은
    // 고유 메서드가 없는 같은 프로그램에서도 unreachable로 나온다(구문 분석이 디스패치를 보지 못한다는
    // limitation과 함께) — 조건부 고유 메서드가 있어도 결과가 그 프로그램과 같아야 한다.
    assert_eq!(dead_ids_without_tests(&doc), ["condinherent::Tr::ping"]);

    // 대조군: 조건 없는 고유 메서드는 트레이트 구현으로 가지 않는다.
    let plain = harvest(
        "plaininherent",
        "struct S;\ntrait Tr { fn ping(); }\n\
         impl S { fn ping() {} }\n\
         impl Tr for S { fn ping() { live() } }\n\
         fn live() {}\nfn main() { S::ping() }\n",
    );
    assert!(!any_edge(
        &plain,
        "plaininherent::main",
        "plaininherent::S::<Tr>::ping"
    ));

    // 조건부 고유 메서드 옆에 트레이트 구현이 둘이면 여집합에서 어느 것인지 모른다 — 추정이다.
    let two = harvest(
        "condinherenttwo",
        "struct S;\ntrait A { fn ping(); }\ntrait B { fn ping(); }\n\
         impl S { #[cfg(test)] fn ping() {} }\n\
         impl A for S { fn ping() {} }\nimpl B for S { fn ping() {} }\n\
         fn main() { S::ping() }\n",
    );
    for target in [
        "condinherenttwo::S::<A>::ping",
        "condinherenttwo::S::<B>::ping",
    ] {
        assert!(any_edge(&two, "condinherenttwo::main", target), "{target}");
        assert!(
            firm(&two, "condinherenttwo::main", target, EdgeKind::Call).is_empty(),
            "{target}"
        );
    }
}

/// 같은 이름을 묶는 블록 `use`가 `#[cfg]`로 갈리면 후보마다 그 조건의 간선을 낸다 — 적힌 순서의
/// 마지막 것만 남기면 일반 빌드의 `prod::run`과 테스트 빌드의 `mock::run`이 함께 unreachable이 된다.
/// 선언 순서를 뒤집어도 같다. 후보가 모두 꺼지는 빌드에서만 모듈의 같은 이름이 쓰인다.
#[test]
fn cfg_split_block_imports_keep_every_candidate() {
    let prod = "#[cfg(not(test))] use crate::prod::run;";
    let mock = "#[cfg(test)] use crate::mock::run;";
    for (tag, first, second) in [("blockalt", prod, mock), ("blockaltrev", mock, prod)] {
        let doc = harvest(
            tag,
            &format!(
                "mod prod {{ pub fn run() {{}} }}\nmod mock {{ pub fn run() {{}} }}\n\
                 fn main() {{ {first} {second} run(); }}\n"
            ),
        );
        let main = format!("{tag}::main");
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::prod::run"), EdgeKind::Call),
            [Some("not (test)".to_string())],
            "{tag}"
        );
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::mock::run"), EdgeKind::Call),
            [Some("test".to_string())],
            "{tag}"
        );
        // 테스트를 뺀 빌드에서 `mock::run`은 정말로 쓰이지 않는다(`mock`이 `#[cfg(test)]`가 아니라
        // rustc도 dead_code로 경고한다). `prod::run`은 어느 쪽에서도 살아 있다.
        assert_eq!(
            dead_ids_without_tests(&doc),
            [format!("{tag}::mock::run")],
            "{tag}"
        );
        assert_eq!(dead_ids(&doc), Vec::<String>::new(), "{tag}");
    }

    // 조건부 `use` 하나뿐이면 꺼진 빌드에서 모듈의 `run`이 쓰인다 — 그 조건으로만.
    let doc = harvest(
        "blockaltouter",
        "mod mock { pub fn run() {} }\nfn run() {}\n\
         fn main() { #[cfg(test)] use crate::mock::run; run(); }\n",
    );
    assert_eq!(
        firm(
            &doc,
            "blockaltouter::main",
            "blockaltouter::run",
            EdgeKind::Call
        ),
        [Some("not (test)".to_string())]
    );
    assert_eq!(
        firm(
            &doc,
            "blockaltouter::main",
            "blockaltouter::mock::run",
            EdgeKind::Call
        ),
        [Some("test".to_string())]
    );
}

/// 고유 메서드의 조건은 `impl`에 직접 단 `#[cfg]`만이 아니다 — `#[cfg(test)] mod fake { impl super::S { .. } }`의
/// 메서드는 선언한 모듈의 조건 아래에만 있다. 일반 빌드의 `S::ping()`은 여전히 트레이트 구현이고 그것이 부르는
/// `live`는 살아 있다. 조상 모듈의 조건과 `impl` 자신의 조건은 함께 성립해야 한다.
#[test]
fn inherent_method_in_a_cfg_module_shadows_only_under_that_cfg() {
    let doc = harvest(
        "modinherent",
        "struct S;\ntrait Tr { fn ping(); }\n\
         #[cfg(test)]\nmod fake { impl super::S { pub fn ping() {} } }\n\
         impl Tr for S { fn ping() { live() } }\n\
         fn live() {}\nfn main() { S::ping() }\n",
    );
    let main = "modinherent::main";
    assert_eq!(
        firm(&doc, main, "modinherent::S::ping", EdgeKind::Call),
        [Some("test".to_string())]
    );
    assert_eq!(
        firm(&doc, main, "modinherent::S::<Tr>::ping", EdgeKind::Call),
        [Some("not (test)".to_string())]
    );
    assert_eq!(dead_ids_without_tests(&doc), ["modinherent::Tr::ping"]);

    // 조상 모듈이 조건을 달고 `impl`도 제 조건을 달면 둘 다 성립해야 가린다.
    let nested = harvest(
        "modinherentnest",
        "struct S;\ntrait Tr { fn ping(); }\n\
         #[cfg(test)]\nmod outer { pub mod inner { #[cfg(unix)] impl crate::S { pub fn ping() {} } } }\n\
         impl Tr for S { fn ping() { live() } }\n\
         fn live() {}\nfn main() { S::ping() }\n",
    );
    let main = "modinherentnest::main";
    assert_eq!(
        firm(&nested, main, "modinherentnest::S::ping", EdgeKind::Call),
        [Some("all(test , unix)".to_string())]
    );
    assert_eq!(
        firm(
            &nested,
            main,
            "modinherentnest::S::<Tr>::ping",
            EdgeKind::Call
        ),
        [Some("not (all(test , unix))".to_string())]
    );
    assert_eq!(
        dead_ids_without_tests(&nested),
        ["modinherentnest::Tr::ping"]
    );

    // 같은 고유 메서드를 조건마다 선언하면 어느 하나가 켜진 빌드에 있다 — 한 선언의 조건만 남기면 다른
    // 선언이 켜진 빌드에서 `S::ping()`이 끊긴다. 두 조건이 모든 빌드를 덮으면 트레이트 구현으로는 가지 않는다.
    for (tag, first, second) in [
        ("modinherentboth", "#[cfg(test)]", "#[cfg(not(test))]"),
        ("modinherentbothrev", "#[cfg(not(test))]", "#[cfg(test)]"),
    ] {
        let both = harvest(
            tag,
            &format!(
                "struct S;\ntrait Tr {{ fn ping(); }}\n\
                 {first}\nmod a {{ impl super::S {{ pub fn ping() {{ super::live() }} }} }}\n\
                 {second}\nmod b {{ impl super::S {{ pub fn ping() {{ super::live() }} }} }}\n\
                 impl Tr for S {{ fn ping() {{}} }}\n\
                 fn live() {{}}\nfn main() {{ S::ping() }}\n"
            ),
        );
        let dead = dead_ids_without_tests(&both);
        assert!(!dead.contains(&format!("{tag}::live")), "{tag}: {dead:?}");
        assert!(
            !dead.contains(&format!("{tag}::S::ping")),
            "{tag}: {dead:?}"
        );
    }
}

/// 안쪽 블록의 조건부 `use`는 그 조건이 켜진 빌드에서만 바깥의 같은 이름을 가린다 — 꺼진 빌드에서는 바깥
/// 블록(또는 모듈)의 `use`가 그대로 대상이다. 안쪽 겹에서 곧장 모듈로 넘어가면 바깥 블록의 `prod::run`이
/// 사라져 일반 빌드에서 실제로 도는 함수가 unreachable이 됐다.
#[test]
fn conditional_inner_block_import_falls_back_to_the_outer_scope() {
    let mods = "mod prod { pub fn run() {} }\nmod mock { pub fn run() {} }\n";
    for (tag, body) in [
        // 바깥 블록의 `use`.
        (
            "blockouter",
            "fn main() { use crate::prod::run; { #[cfg(test)] use crate::mock::run; run(); } }\n",
        ),
        // 모듈의 `use`.
        (
            "blockmodule",
            "use crate::prod::run;\nfn main() { { #[cfg(test)] use crate::mock::run; run(); } }\n",
        ),
        // 겹이 둘 사이에 더 있어도 같다.
        (
            "blockdeep",
            "fn main() { use crate::prod::run; { { #[cfg(test)] use crate::mock::run; { run(); } } } }\n",
        ),
    ] {
        let doc = harvest(tag, &format!("{mods}{body}"));
        let main = format!("{tag}::main");
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::prod::run"), EdgeKind::Call),
            [Some("not (test)".to_string())],
            "{tag}"
        );
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::mock::run"), EdgeKind::Call),
            [Some("test".to_string())],
            "{tag}"
        );
        assert_eq!(
            dead_ids_without_tests(&doc),
            [format!("{tag}::mock::run")],
            "{tag}"
        );
    }
}

/// 조건마다 다른 모듈을 글롭으로 들이면 후보마다 그 조건의 간선이다 — 처음 풀린 글롭 하나만 남기면 다른 빌드의
/// 대상이 사라진다. 선언 순서와 무관하다.
#[test]
fn cfg_split_block_globs_keep_every_candidate() {
    let prod = "#[cfg(not(test))] use crate::prod::*;";
    let mock = "#[cfg(test)] use crate::mock::*;";
    for (tag, first, second) in [("globalt", prod, mock), ("globaltrev", mock, prod)] {
        let doc = harvest(
            tag,
            &format!(
                "mod prod {{ pub fn run() {{}} }}\nmod mock {{ pub fn run() {{}} }}\n\
                 fn main() {{ {first} {second} run(); }}\n"
            ),
        );
        let main = format!("{tag}::main");
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::prod::run"), EdgeKind::Call),
            [Some("not (test)".to_string())],
            "{tag}"
        );
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::mock::run"), EdgeKind::Call),
            [Some("test".to_string())],
            "{tag}"
        );
        assert_eq!(
            dead_ids_without_tests(&doc),
            [format!("{tag}::mock::run")],
            "{tag}"
        );
    }

    // 조건부 글롭 하나뿐이면 꺼진 빌드에서 모듈의 이름이 쓰인다.
    let doc = harvest(
        "globaltouter",
        "mod mock { pub fn run() {} }\nfn run() {}\n\
         fn main() { #[cfg(test)] use crate::mock::*; run(); }\n",
    );
    assert_eq!(
        firm(
            &doc,
            "globaltouter::main",
            "globaltouter::run",
            EdgeKind::Call
        ),
        [Some("not (test)".to_string())]
    );
}

/// 글롭이 들이는 이름은 그 모듈의 선언이 있는 빌드에만 있다 — `mod mock { #[cfg(test)] pub fn run() {} }`를
/// 조건 없는 `use crate::mock::*;`로 들여도 일반 빌드의 `run()`은 바깥의 `run`이다. 글롭의 조건만 보면 실제로
/// 도는 바깥 `run`이 미도달이 됐다. 조건 없는 선언이 함께 있으면 글롭이 모든 빌드를 덮는다.
#[test]
fn glob_members_shadow_only_under_their_own_cfg() {
    for (tag, first, second) in [
        (
            "globgate",
            "mod mock { #[cfg(test)] pub fn run() {} }",
            "fn run() {}",
        ),
        (
            "globgaterev",
            "fn run() {}",
            "mod mock { #[cfg(test)] pub fn run() {} }",
        ),
    ] {
        let doc = harvest(
            tag,
            &format!("{first}\n{second}\nfn main() {{ use crate::mock::*; run(); }}\n"),
        );
        let main = format!("{tag}::main");
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::run"), EdgeKind::Call),
            [Some("not (test)".to_string())],
            "{tag}"
        );
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::mock::run"), EdgeKind::Call),
            [Some("test".to_string())],
            "{tag}"
        );
        // 테스트 전용 `mock::run`은 테스트를 뺀 그래프에 없고, 바깥의 `run`은 살아 있다.
        assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new(), "{tag}");
    }

    // 글롭 자신의 조건과 멤버의 조건은 함께 성립해야 한다.
    let doc = harvest(
        "globgateboth",
        "mod mock { #[cfg(test)] pub fn run() {} }\nfn run() {}\n\
         fn main() { #[cfg(unix)] use crate::mock::*; run(); }\n",
    );
    assert_eq!(
        firm(
            &doc,
            "globgateboth::main",
            "globgateboth::mock::run",
            EdgeKind::Call
        ),
        [Some("all(test , unix)".to_string())]
    );
    assert!(any_edge(&doc, "globgateboth::main", "globgateboth::run"));

    // 조건 없는 멤버는 그대로 혼자 대상이다.
    let doc = harvest(
        "globplain",
        "mod prod { pub fn run() {} }\nfn run() {}\nfn main() { use crate::prod::*; run(); }\n",
    );
    assert_eq!(
        firm(
            &doc,
            "globplain::main",
            "globplain::prod::run",
            EdgeKind::Call
        ),
        [None]
    );
    assert!(!any_edge(&doc, "globplain::main", "globplain::run"));
}

/// 글롭이 들이는 이름의 후보는 저마다 제 조건을 갖는다 — `mod api { #[cfg(test)] pub fn run() {} #[cfg(not(test))]
/// pub use crate::prod::run; }`의 `use crate::api::*;`에서 `test`는 직접 선언한 `api::run`의 조건이고 재노출한
/// `prod::run`의 조건은 `not(test)`다. 직접 선언의 조건을 모든 후보에 달면 `prod::run`이 `test`와 `not(test)`를
/// 함께 요구하는 간선이 돼, 일반 빌드에서 실제로 도는 `prod::run`과 `live`가 미도달이 됐다. 재노출뿐인 이름
/// (`#[cfg(test)] pub use crate::fake::run;`)도 그 조건에서만 바깥의 `run`을 가린다. 선언 순서와 무관하다.
#[test]
fn glob_member_candidates_keep_their_own_cfg() {
    let direct = "#[cfg(test)] pub fn run() {}";
    let reexport = "#[cfg(not(test))] pub use crate::prod::run;";
    for (tag, first, second) in [
        ("globsplit", direct, reexport),
        ("globsplitrev", reexport, direct),
    ] {
        let doc = harvest(
            tag,
            &format!(
                "fn live() {{}}\nmod prod {{ pub fn run() {{ crate::live() }} }}\n\
                 mod api {{ {first} {second} }}\n\
                 fn main() {{ use crate::api::*; run(); }}\n"
            ),
        );
        let main = format!("{tag}::main");
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::prod::run"), EdgeKind::Call),
            [Some("not (test)".to_string())],
            "{tag}"
        );
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::api::run"), EdgeKind::Call),
            [Some("test".to_string())],
            "{tag}"
        );
        assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new(), "{tag}");
    }

    // 재노출뿐인 이름 — 글롭이 그 이름을 내는 것은 재노출의 조건이 켜진 빌드에서만이다.
    for (tag, first, second) in [
        (
            "globreexport",
            "mod mock { #[cfg(test)] pub use crate::fake::run; }",
            "fn run() { live() }",
        ),
        (
            "globreexportrev",
            "fn run() { live() }",
            "mod mock { #[cfg(test)] pub use crate::fake::run; }",
        ),
    ] {
        let doc = harvest(
            tag,
            &format!(
                "fn live() {{}}\n#[cfg(test)] mod fake {{ pub fn run() {{}} }}\n{first}\n{second}\n\
                 fn main() {{ use mock::*; run(); }}\n"
            ),
        );
        let main = format!("{tag}::main");
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::run"), EdgeKind::Call),
            [Some("not (test)".to_string())],
            "{tag}"
        );
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::fake::run"), EdgeKind::Call),
            [Some("test".to_string())],
            "{tag}"
        );
        assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new(), "{tag}");
    }

    // 경로 앞부분이 글롭의 이름일 때도 같다 — `imp`는 테스트에서 직접 선언한 모듈, 그 밖에서 재노출한 모듈이다.
    let doc = harvest(
        "globprefix",
        "fn live() {}\nmod prod { pub fn run() { crate::live() } }\n\
         mod api { #[cfg(test)] pub mod imp { pub fn run() {} } #[cfg(not(test))] pub use crate::prod as imp; }\n\
         fn main() { use crate::api::*; imp::run(); }\n",
    );
    assert_eq!(
        firm(
            &doc,
            "globprefix::main",
            "globprefix::prod::run",
            EdgeKind::Call
        ),
        [Some("not (test)".to_string())]
    );
    assert_eq!(
        firm(
            &doc,
            "globprefix::main",
            "globprefix::api::imp::run",
            EdgeKind::Call
        ),
        [Some("test".to_string())]
    );
    assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new());
}

/// 조건부 `let`은 제 겹과 그 바깥의 이름만 가린다 — `#[cfg(not(test))] let run = || {}; { use crate::prod::run;
/// run(); }`의 호출은 어느 빌드에서나 안쪽 블록이 들인 `prod::run`이다. `let`의 조건의 부정을 더 안쪽 `use`·아이템의
/// 대상에까지 달면 일반 빌드에서 실제로 도는 `prod::run`이 테스트 전용 간선만 남아 미도달이 됐다. 같은 겹과 바깥의
/// 이름은 여전히 `let`이 꺼진 빌드에서만 대상이다.
#[test]
fn conditional_let_does_not_gate_nearer_block_names() {
    let mods = "fn live() {}\nmod prod { pub fn run() { crate::live() } }\nfn run() {}\n";
    for (tag, body) in [
        (
            "condletuse",
            "fn main() { #[cfg(not(test))] let run = || {}; { use crate::prod::run; run(); } }",
        ),
        (
            "condletglob",
            "fn main() { #[cfg(not(test))] let run = || {}; { use crate::prod::*; run(); } }",
        ),
        (
            "condletdeep",
            "fn main() { #[cfg(not(test))] let run = || {}; { { use crate::prod::run; { run(); } } } }",
        ),
    ] {
        let doc = harvest(tag, &format!("{mods}{body}\n"));
        let main = format!("{tag}::main");
        assert_eq!(
            firm(&doc, &main, &format!("{tag}::prod::run"), EdgeKind::Call),
            [None],
            "{tag}"
        );
        assert!(!any_edge(&doc, &main, &format!("{tag}::run")), "{tag}");
        assert!(
            !dead_ids_without_tests(&doc).contains(&format!("{tag}::prod::run")),
            "{tag}"
        );
        assert!(
            !dead_ids_without_tests(&doc).contains(&format!("{tag}::live")),
            "{tag}"
        );
    }

    // 같은 블록의 `use`와 바깥 블록의 `use`는 `let`에 가린다 — `let`이 꺼진 빌드에서만 대상이다.
    for (tag, body) in [
        (
            "condletsame",
            "fn main() { use crate::prod::run; #[cfg(not(test))] let run = || {}; run(); }",
        ),
        (
            "condletouter",
            "fn main() { use crate::prod::run; { #[cfg(not(test))] let run = || {}; run(); } }",
        ),
    ] {
        let doc = harvest(tag, &format!("{mods}{body}\n"));
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::prod::run"),
                EdgeKind::Call
            ),
            [Some("not (not (test))".to_string())],
            "{tag}"
        );
    }

    // 안쪽의 조건부 `use`가 꺼진 빌드에서는 `let`이 꺼졌을 때만 모듈의 이름이다.
    let doc = harvest(
        "condletboth",
        &format!(
            "{mods}fn main() {{ #[cfg(test)] let run = || {{}}; {{ #[cfg(unix)] use crate::prod::run; run(); }} }}\n"
        ),
    );
    assert_eq!(
        firm(
            &doc,
            "condletboth::main",
            "condletboth::prod::run",
            EdgeKind::Call
        ),
        [Some("unix".to_string())]
    );
    assert_eq!(
        firm(
            &doc,
            "condletboth::main",
            "condletboth::run",
            EdgeKind::Call
        ),
        [Some("all(not (test) , not (unix))".to_string())]
    );
}

/// 블록 `use` 경로의 첫 이름은 그 블록(과 바깥 블록)이 묶은 이름이 먼저다 — `use crate::prod; use prod::run;`의
/// `prod`는 앞의 `use`가 들인 모듈이고, 적힌 순서와 무관하다. 2018 판 이후 하위 모듈의 `use prod::run;`은 모듈에서
/// 찾으면 외부 크레이트 이름일 뿐이라, 블록의 이름을 먼저 보지 않으면 `run()`이 미해석이 되고 실제로 도는
/// `prod::run`과 `live`가 미도달이 됐다. 다른 이름으로 들인 모듈, 이어진 `use`, 글롭의 앞부분, `#[cfg]`로 갈린
/// 앞부분도 같다. 블록이 선언한 `mod`의 이름이면 정점이 없는 지역 아이템이다.
#[test]
fn block_use_paths_start_from_names_the_block_binds() {
    let mods = "fn live() {}\nmod prod { pub fn run() { crate::live() } pub mod deep { pub fn run() { crate::live() } } }\n\
                mod mock { pub fn run() {} }\n";
    for (tag, body) in [
        ("blockprefix", "use crate::prod; use prod::run; run();"),
        ("blockprefixrev", "use prod::run; use crate::prod; run();"),
        ("blockprefixas", "use p::run; use crate::prod as p; run();"),
        ("blockprefixglob", "use prod::*; use crate::prod; run();"),
        (
            "blockprefixouter",
            "use crate::prod; { use prod::run; run(); }",
        ),
        ("blockprefixpath", "use crate::prod; { prod::run(); }"),
    ] {
        let doc = harvest(
            tag,
            &format!("{mods}mod sub {{ pub fn go() {{ {body} }} }}\nfn main() {{ sub::go() }}\n"),
        );
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::sub::go"),
                &format!("{tag}::prod::run"),
                EdgeKind::Call
            ),
            [None],
            "{tag}"
        );
        let dead = dead_ids(&doc);
        assert!(
            !dead.contains(&format!("{tag}::prod::run")),
            "{tag}: {dead:?}"
        );
        assert!(!dead.contains(&format!("{tag}::live")), "{tag}: {dead:?}");
    }

    // 첫 이름이 블록의 글롭이 들인 것이고 그 글롭의 앞부분도 블록의 이름이다.
    let doc = harvest(
        "blockprefixglobbed",
        &format!(
            "{mods}mod sub {{ pub fn go() {{ use deep::run; use prod::*; use crate::prod; run(); }} }}\n\
             fn main() {{ sub::go() }}\n"
        ),
    );
    assert_eq!(
        firm(
            &doc,
            "blockprefixglobbed::sub::go",
            "blockprefixglobbed::prod::deep::run",
            EdgeKind::Call
        ),
        [None]
    );

    // 이어진 `use` — 순서를 뒤섞어도 끝까지 따라간다.
    let doc = harvest(
        "blockprefixchain",
        &format!(
            "{mods}mod sub {{ pub fn go() {{ use deep::run; use prod::deep; use crate::prod; run(); }} }}\n\
             fn main() {{ sub::go() }}\n"
        ),
    );
    assert_eq!(
        firm(
            &doc,
            "blockprefixchain::sub::go",
            "blockprefixchain::prod::deep::run",
            EdgeKind::Call
        ),
        [None]
    );

    // 앞부분이 `#[cfg]`로 갈렸으면 대상마다 그 조건이다.
    let doc = harvest(
        "blockprefixcfg",
        &format!(
            "{mods}mod sub {{ pub fn go() {{\n\
                 #[cfg(test)] use crate::mock as imp;\n\
                 #[cfg(not(test))] use crate::prod as imp;\n\
                 use imp::run; run();\n\
             }} }}\nfn main() {{ sub::go() }}\n"
        ),
    );
    assert_eq!(
        firm(
            &doc,
            "blockprefixcfg::sub::go",
            "blockprefixcfg::prod::run",
            EdgeKind::Call
        ),
        [Some("not (test)".to_string())]
    );
    assert_eq!(
        firm(
            &doc,
            "blockprefixcfg::sub::go",
            "blockprefixcfg::mock::run",
            EdgeKind::Call
        ),
        [Some("test".to_string())]
    );
    assert!(!dead_ids_without_tests(&doc).contains(&"blockprefixcfg::live".to_string()));

    // 바깥 블록의 `use`가 쓴 이름은 그 블록에서 읽는다 — 안쪽 블록이 같은 이름을 다시 묶어도 바뀌지 않는다.
    let doc = harvest(
        "blockprefixscope",
        "mod api { pub mod thing { pub fn x() {} } }\nmod other { pub mod thing { pub fn x() {} } }\n\
         fn main() { use api::thing; { use crate::other as api; use thing::x; x(); } }\n",
    );
    assert_eq!(
        firm(
            &doc,
            "blockprefixscope::main",
            "blockprefixscope::api::thing::x",
            EdgeKind::Call
        ),
        [None]
    );
    assert!(!any_edge(
        &doc,
        "blockprefixscope::main",
        "blockprefixscope::other::thing::x"
    ));

    // 블록이 선언한 모듈의 이름 — 크레이트 루트의 같은 이름 모듈이 아니다.
    let doc = harvest(
        "blockprefixlocal",
        "mod prod { pub fn run() {} }\n\
         fn main() { mod prod { pub fn run() {} } use prod::run; run(); }\n",
    );
    assert!(!any_edge(
        &doc,
        "blockprefixlocal::main",
        "blockprefixlocal::prod::run"
    ));
}

/// 블록의 `use`·아이템과 지역 묶음은 더 안쪽 것이 이긴다 — `let run = || {}; { use crate::prod::run; run(); }`의
/// 호출은 `prod::run`이다. 지역 묶음을 늘 먼저 보면 안쪽 블록이 들인 함수가 미도달이 됐다. 같은 블록의 앞선
/// `let`과 더 안쪽의 묶음(클로저·중첩 함수의 매개변수)은 여전히 `use`를 가린다.
/// `use`는 경로가 가리키는 이름공간에만 이름을 묶는다 — 값만 들인 `use crate::mock::prod;`(함수)는 경로 앞부분
/// `prod::`(타입 이름공간)를 가리지 않는다. 이름만 보고 가렸다고 하면 실제로 도는 `prod::run`이 미도달이 된다.
#[test]
fn value_only_block_imports_do_not_shadow_path_prefixes() {
    let mods = "fn live() {}\nmod prod { pub fn run() { crate::live() } }\nmod mock { pub fn prod() {} }\n";
    for (tag, body) in [
        ("nsprefix", "use crate::mock::prod; use prod::run; run();"),
        (
            "nsprefixrev",
            "use prod::run; use crate::mock::prod; run();",
        ),
        ("nsprefixglob", "use crate::mock::*; use prod::run; run();"),
        (
            "nsprefixglobrev",
            "use prod::run; use crate::mock::*; run();",
        ),
        ("nsprefixpath", "use crate::mock::prod; prod::run();"),
        ("nsprefixglobpath", "use crate::mock::*; prod::run();"),
        (
            "nsprefixouter",
            "use crate::mock::prod; { use prod::run; run(); }",
        ),
        (
            "nsprefixas",
            "use crate::mock::prod as p; use crate::prod as q; use q::run; run(); p();",
        ),
    ] {
        let doc = harvest(tag, &format!("{mods}fn main() {{ {body} }}\n"));
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::prod::run"),
                EdgeKind::Call
            ),
            [None],
            "{tag}"
        );
        let dead = dead_ids(&doc);
        assert!(
            !dead.contains(&format!("{tag}::prod::run")),
            "{tag}: {dead:?}"
        );
        assert!(!dead.contains(&format!("{tag}::live")), "{tag}: {dead:?}");
    }

    // 값 자리의 같은 이름은 여전히 들인 함수다 — 두 이름공간이 따로 간다.
    let doc = harvest(
        "nsprefixboth",
        &format!("{mods}fn main() {{ use crate::mock::prod; use prod::run; run(); prod(); }}\n"),
    );
    for to in ["nsprefixboth::prod::run", "nsprefixboth::mock::prod"] {
        assert_eq!(
            firm(&doc, "nsprefixboth::main", to, EdgeKind::Call),
            [None],
            "{to}"
        );
    }

    // 거꾸로 모듈만 들인 `use`는 값 자리의 같은 이름을 가리지 않는다.
    let doc = harvest(
        "nsvalue",
        "fn live() {}\nfn run() { live() }\nmod types { pub mod run { pub fn go() {} } }\n\
         fn main() { use crate::types::run; run(); run::go(); }\n",
    );
    for to in ["nsvalue::run", "nsvalue::types::run::go"] {
        assert_eq!(
            firm(&doc, "nsvalue::main", to, EdgeKind::Call),
            [None],
            "{to}"
        );
    }
    assert!(!dead_ids(&doc).contains(&"nsvalue::live".to_string()));

    // 두 이름공간에 다 있는 이름(모듈과 함수)을 들였으면 앞부분은 들인 모듈이다.
    let doc = harvest(
        "nsprefixdual",
        "mod prod { pub fn run() {} }\n\
         mod mock { pub fn prod() {} pub mod prod { pub fn run() {} } }\n\
         fn main() { use crate::mock::prod; use prod::run; run(); }\n",
    );
    assert_eq!(
        firm(
            &doc,
            "nsprefixdual::main",
            "nsprefixdual::mock::prod::run",
            EdgeKind::Call
        ),
        [None]
    );
    assert!(!any_edge(
        &doc,
        "nsprefixdual::main",
        "nsprefixdual::prod::run"
    ));

    // 들인 이름이 빌드에 따라 모듈이거나 함수면, 모듈인 빌드에서만 앞부분을 가린다.
    for (tag, body) in [
        (
            "nsprefixsplit",
            "use crate::mock::prod; use prod::run; run();",
        ),
        (
            "nsprefixsplitrev",
            "use prod::run; use crate::mock::prod; run();",
        ),
        ("nsprefixsplitpath", "use crate::mock::prod; prod::run();"),
    ] {
        let doc = harvest(
            tag,
            &format!(
                "fn live() {{}}\nmod prod {{ pub fn run() {{ crate::live() }} }}\n\
                 pub mod stub {{ pub fn run() {{}} }}\n\
                 mod mock {{ #[cfg(test)] pub use crate::stub as prod; #[cfg(not(test))] pub fn prod() {{}} }}\n\
                 fn main() {{ {body} }}\n"
            ),
        );
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::stub::run"),
                EdgeKind::Call
            ),
            [Some("test".to_string())],
            "{tag}"
        );
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::prod::run"),
                EdgeKind::Call
            ),
            [Some("not (test)".to_string())],
            "{tag}"
        );
        let dead = dead_ids_without_tests(&doc);
        assert!(
            !dead.contains(&format!("{tag}::prod::run")),
            "{tag}: {dead:?}"
        );
        assert!(!dead.contains(&format!("{tag}::live")), "{tag}: {dead:?}");
    }
}

/// 글롭이 내는 앞부분 이름은 그 멤버가 있는 빌드에서만 바깥 이름을 가린다 — `#[cfg(test)] pub use crate::stub as
/// prod;`를 낸 `use crate::mock::*;`는 일반 빌드에서 `prod`를 내지 않으니 `prod::run`은 바깥 모듈의 것이다.
#[test]
fn glob_prefix_members_shadow_only_under_their_own_cfg() {
    let head = "fn live() {}\nmod prod { pub fn run() { crate::live() } }\npub mod stub { pub fn run() {} }\n";
    let reexport = "mod mock { #[cfg(test)] pub use crate::stub as prod; }\n";
    let direct = "mod mock { #[cfg(test)] pub mod prod { pub fn run() {} } }\n";
    for (tag, mock, body, test_target) in [
        (
            "globprefix",
            reexport,
            "use crate::mock::*; use prod::run; run();",
            "stub::run",
        ),
        (
            "globprefixrev",
            reexport,
            "use prod::run; use crate::mock::*; run();",
            "stub::run",
        ),
        (
            "globprefixpath",
            reexport,
            "use crate::mock::*; prod::run();",
            "stub::run",
        ),
        (
            "globprefixouter",
            reexport,
            "use crate::mock::*; { use prod::run; run(); }",
            "stub::run",
        ),
        (
            "globprefixmod",
            direct,
            "use crate::mock::*; use prod::run; run();",
            "mock::prod::run",
        ),
        (
            "globprefixmodrev",
            direct,
            "use prod::run; use crate::mock::*; run();",
            "mock::prod::run",
        ),
    ] {
        let doc = harvest(tag, &format!("{head}{mock}fn main() {{ {body} }}\n"));
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::{test_target}"),
                EdgeKind::Call
            ),
            [Some("test".to_string())],
            "{tag}"
        );
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::prod::run"),
                EdgeKind::Call
            ),
            [Some("not (test)".to_string())],
            "{tag}"
        );
        // 테스트를 빼든 넣든 일반 빌드의 호출 대상은 살아 있다.
        for dead in [dead_ids(&doc), dead_ids_without_tests(&doc)] {
            assert!(
                !dead.contains(&format!("{tag}::prod::run")),
                "{tag}: {dead:?}"
            );
            assert!(!dead.contains(&format!("{tag}::live")), "{tag}: {dead:?}");
        }
    }

    // 글롭 자체가 `#[cfg]`를 달았으면 멤버의 조건과 겹친다 — 나머지 빌드는 모두 바깥 모듈이다.
    let doc = harvest(
        "globprefixboth",
        &format!(
            "{head}mod mock {{ #[cfg(unix)] pub use crate::stub as prod; }}\n\
             fn main() {{ #[cfg(test)] use crate::mock::*; use prod::run; run(); }}\n"
        ),
    );
    assert_eq!(
        firm(
            &doc,
            "globprefixboth::main",
            "globprefixboth::stub::run",
            EdgeKind::Call
        ),
        [Some("all(test , unix)".to_string())]
    );
    let outer = firm(
        &doc,
        "globprefixboth::main",
        "globprefixboth::prod::run",
        EdgeKind::Call,
    );
    assert_eq!(outer.len(), 1, "{outer:?}");
    assert!(outer[0].is_some(), "{outer:?}");
    let dead = dead_ids_without_tests(&doc);
    assert!(
        !dead.contains(&"globprefixboth::prod::run".to_string()),
        "{dead:?}"
    );

    // 조건 없는 멤버는 여전히 바깥 이름을 완전히 가린다.
    let doc = harvest(
        "globprefixplain",
        &format!(
            "{head}mod mock {{ pub use crate::stub as prod; }}\n\
             fn main() {{ use prod::run; use crate::mock::*; run(); }}\n"
        ),
    );
    assert_eq!(
        firm(
            &doc,
            "globprefixplain::main",
            "globprefixplain::stub::run",
            EdgeKind::Call
        ),
        [None]
    );
    assert!(!any_edge(
        &doc,
        "globprefixplain::main",
        "globprefixplain::prod::run"
    ));
}

#[test]
fn inner_block_imports_shadow_outer_locals() {
    let mods = "mod prod { pub fn run() {} }\nmod mock { pub fn run() {} }\nfn noop() {}\n";
    for (tag, body) in [
        (
            "nearlet",
            "fn main() { let run = || {}; { use crate::prod::run; run(); } run(); }",
        ),
        (
            "nearparam",
            "fn call(run: fn()) { use crate::prod::run; run(); }\nfn main() { call(noop); }",
        ),
        (
            "neararm",
            "fn main() { match noop { run => { use crate::prod::run; run(); } } }",
        ),
        (
            "nearclosure",
            "fn main() { let f = |run: fn()| { use crate::prod::run; run(); }; f(noop); }",
        ),
        (
            "nearitem",
            "fn main() { fn run() {} { use crate::prod::run; run(); } run(); }",
        ),
        (
            "nearglob",
            "fn main() { let run = || {}; { use crate::prod::*; run(); } }",
        ),
    ] {
        let doc = harvest(tag, &format!("{mods}{body}\n"));
        let owner = if tag == "nearparam" { "call" } else { "main" };
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::{owner}"),
                &format!("{tag}::prod::run"),
                EdgeKind::Call
            ),
            [None],
            "{tag}"
        );
        assert!(
            !dead_ids(&doc).contains(&format!("{tag}::prod::run")),
            "{tag}"
        );
    }

    for (tag, body) in [
        // 같은 블록의 앞선 `let`.
        (
            "farsame",
            "fn main() { use crate::prod::run; let run = || {}; run(); }",
        ),
        // 더 안쪽 블록의 `let`.
        (
            "farinner",
            "fn main() { use crate::prod::run; { let run = || {}; run(); } }",
        ),
        // 클로저와 중첩 함수의 매개변수.
        (
            "farclosure",
            "fn main() { use crate::prod::run; let f = |run: fn()| run(); f(noop); }",
        ),
        (
            "farnested",
            "fn main() { use crate::prod::run; fn inner(run: fn()) { run(); } inner(noop); }",
        ),
    ] {
        let doc = harvest(tag, &format!("{mods}{body}\n"));
        assert!(
            !any_edge(&doc, &format!("{tag}::main"), &format!("{tag}::prod::run")),
            "{tag}"
        );
    }

    // 안쪽의 조건부 `use`가 꺼진 빌드에서는 지역 묶음이다 — 모듈의 같은 이름으로 넘어가지 않는다.
    let doc = harvest(
        "nearcond",
        "mod mock { pub fn run() {} }\nfn run() {}\n\
         fn main() { let run = || {}; { #[cfg(test)] use crate::mock::run; run(); } }\n",
    );
    assert_eq!(
        firm(
            &doc,
            "nearcond::main",
            "nearcond::mock::run",
            EdgeKind::Call
        ),
        [Some("test".to_string())]
    );
    assert!(!any_edge(&doc, "nearcond::main", "nearcond::run"));
}

/// 블록 안의 조건부 아이템도 그 조건에서만 모듈의 같은 이름을 가린다 — `#[cfg(test)] fn run() {}`가 있는
/// 블록의 `run()`은 일반 빌드에서 모듈의 `run`이다. 조건 없는 지역 아이템은 여전히 혼자 대상이다.
#[test]
fn conditional_block_item_shadows_only_under_its_cfg() {
    let doc = harvest(
        "blockitemcfg",
        "fn live() {}\nfn run() { live() }\nfn main() { #[cfg(test)] fn run() {} run(); }\n",
    );
    assert_eq!(
        firm(
            &doc,
            "blockitemcfg::main",
            "blockitemcfg::run",
            EdgeKind::Call
        ),
        [Some("not (test)".to_string())]
    );
    assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new());

    let plain = harvest(
        "blockitemplain",
        "fn run() {}\nfn main() { fn run() {} run(); }\n",
    );
    assert!(!any_edge(
        &plain,
        "blockitemplain::main",
        "blockitemplain::run"
    ));
}

/// 조건마다 다른 `#[path]` 파일로 선언한 모듈이 저마다 `pub mod child;`를 두면 자식은 선언마다의 디렉터리에서
/// 찾는다(`fake/child.rs`와 `real/child.rs`) — 첫 선언의 디렉터리만 쓰면 두 선언이 같은 파일을 읽어, 일반 빌드에서
/// 실제로 도는 `real/child.rs`의 `run → live`가 사라졌다. 선언 순서와 무관하다.
#[test]
fn children_of_cfg_split_path_modules_load_from_their_own_directory() {
    let fake = "#[cfg(test)]\n#[path = \"fake/mod.rs\"]\nmod api;\n";
    let real = "#[cfg(not(test))]\n#[path = \"real/mod.rs\"]\nmod api;\n";
    let rest = "fn live() {}\nfn main() { api::child::run() }\n";
    for (tag, first, second) in [("splitchild", fake, real), ("splitchildrev", real, fake)] {
        let manifest =
            format!("[package]\nname='{tag}'\nversion='0.1.0'\nedition='2021'\n[workspace]\n");
        let doc = harvest_files(
            tag,
            &[
                ("Cargo.toml", &manifest),
                ("src/main.rs", &format!("{first}{second}{rest}")),
                ("src/fake/mod.rs", "pub mod child;\n"),
                ("src/fake/child.rs", "pub fn run() {}\n"),
                ("src/real/mod.rs", "pub mod child;\n"),
                (
                    "src/real/child.rs",
                    "pub mod deep;\npub fn run() { deep::go() }\n",
                ),
                // 자식의 자식도 제 선언의 디렉터리를 따른다(`real/child/deep.rs`).
                ("src/real/child/deep.rs", "pub fn go() { crate::live() }\n"),
            ],
        );
        assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new(), "{tag}");
        assert_eq!(dead_ids(&doc), Vec::<String>::new(), "{tag}");
        let mut runs: Vec<_> = doc
            .vertices
            .iter()
            .filter(|v| {
                v.id.starts_with(&format!("{tag}::api::child::")) && v.id.ends_with("::run")
            })
            .map(|v| (v.cfg.clone(), v.position.clone().unwrap_or_default()))
            .collect();
        runs.sort();
        assert_eq!(runs.len(), 2, "{tag}: {runs:?}");
        assert_eq!(runs[0].0.as_deref(), Some("not (test)"), "{tag}");
        assert!(runs[0].1.contains("real/child.rs"), "{tag}: {runs:?}");
        assert_eq!(runs[1].0.as_deref(), Some("test"), "{tag}");
        assert!(runs[1].1.contains("fake/child.rs"), "{tag}: {runs:?}");
        assert!(
            !doc.limitations
                .iter()
                .any(|l| l.contains("orphan") || l.contains("no file")),
            "{tag}: {:?}",
            doc.limitations
        );
    }
}

/// 갈린 선언의 아이템과 `use`는 제 선언의 조건 아래에만 있다 — 테스트 선언의 `pub fn run()`이 일반 선언의
/// `pub use crate::prod::run;`을 모든 빌드에서 가리면, 일반 빌드의 `api::run()`이 부르는 `prod::run`과 그것이
/// 부르는 `live`가 unreachable이 된다. 파일 선언이든 인라인 선언이든, 어느 쪽이 먼저든 같다.
#[test]
fn cfg_split_module_items_do_not_shadow_the_other_declarations_imports() {
    let rest =
        "mod prod { pub fn run() { crate::live() } }\nfn live() {}\nfn main() { api::run() }\n";
    let files: [(&str, &str, &str); 2] = [
        (
            "#[cfg(test)]\n#[path = \"fake.rs\"]\nmod api;\n",
            "#[cfg(not(test))]\n#[path = \"real.rs\"]\nmod api;\n",
            "file",
        ),
        (
            "#[cfg(test)]\nmod api { pub fn run() {} }\n",
            "#[cfg(not(test))]\nmod api { pub use crate::prod::run; }\n",
            "inline",
        ),
    ];
    for (fake, real, kind) in files {
        for (order, first, second) in [("a", fake, real), ("b", real, fake)] {
            let tag = format!("splitscope{kind}{order}");
            let manifest =
                format!("[package]\nname='{tag}'\nversion='0.1.0'\nedition='2021'\n[workspace]\n");
            let doc = harvest_files(
                &tag,
                &[
                    ("Cargo.toml", &manifest),
                    ("src/main.rs", &format!("{first}{second}{rest}")),
                    ("src/fake.rs", "pub fn run() {}\n"),
                    ("src/real.rs", "pub use crate::prod::run;\n"),
                ],
            );
            let main = format!("{tag}::main");
            assert_eq!(
                firm(&doc, &main, &format!("{tag}::prod::run"), EdgeKind::Call),
                [Some("not (test)".to_string())],
                "{tag}"
            );
            assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new(), "{tag}");
            assert_eq!(dead_ids(&doc), Vec::<String>::new(), "{tag}");
        }
    }
}

/// 인라인으로 갈린 선언도 저마다의 디렉터리에서 자식을 읽는다 — `#[cfg(test)] #[path = "fake"] mod api { pub mod
/// child; }` 옆 `#[cfg(not(test))] #[path = "real"] mod api { pub mod child; }`의 자식은 `fake/child.rs`와
/// `real/child.rs`다. 모듈 정점의 디렉터리 하나만 쓰면 두 본문이 먼저 적힌 선언의 파일을 읽어, 일반 빌드가 부르는
/// `real` 쪽 하위 트리가 사라지고 결과가 선언 순서를 따랐다. 갈린 본문 안의 인라인 모듈도 그 디렉터리를 잇는다.
#[test]
fn children_of_cfg_split_inline_modules_load_from_their_own_directory() {
    let fake = "#[cfg(test)]\n#[path = \"fake\"]\nmod api { pub mod child; pub mod nest { pub mod leaf; } }\n";
    let real = "#[cfg(not(test))]\n#[path = \"real\"]\nmod api { pub mod child; pub mod nest { pub mod leaf; } }\n";
    let rest = "fn live() {}\nfn main() { api::child::run(); api::nest::leaf::run() }\n";
    for (tag, first, second) in [("inlinechild", fake, real), ("inlinechildrev", real, fake)] {
        let manifest =
            format!("[package]\nname='{tag}'\nversion='0.1.0'\nedition='2021'\n[workspace]\n");
        let doc = harvest_files(
            tag,
            &[
                ("Cargo.toml", &manifest),
                ("src/main.rs", &format!("{first}{second}{rest}")),
                ("src/fake/child.rs", "pub fn run() {}\n"),
                ("src/fake/nest/leaf.rs", "pub fn run() {}\n"),
                (
                    "src/real/child.rs",
                    "pub mod deep;\npub fn run() { deep::go() }\n",
                ),
                ("src/real/child/deep.rs", "pub fn go() { crate::live() }\n"),
                ("src/real/nest/leaf.rs", "pub fn run() { crate::live() }\n"),
            ],
        );
        assert_eq!(dead_ids_without_tests(&doc), Vec::<String>::new(), "{tag}");
        assert_eq!(dead_ids(&doc), Vec::<String>::new(), "{tag}");
        for (module, file) in [("child", "child.rs"), ("nest::leaf", "nest/leaf.rs")] {
            let mut runs: Vec<_> = doc
                .vertices
                .iter()
                .filter(|v| {
                    v.id.starts_with(&format!("{tag}::api::{module}::")) && v.id.ends_with("::run")
                })
                .map(|v| (v.cfg.clone(), v.position.clone().unwrap_or_default()))
                .collect();
            runs.sort();
            assert_eq!(runs.len(), 2, "{tag}: {runs:?}");
            assert_eq!(runs[0].0.as_deref(), Some("not (test)"), "{tag}");
            assert!(
                runs[0].1.contains(&format!("real/{file}")),
                "{tag}: {runs:?}"
            );
            assert_eq!(runs[1].0.as_deref(), Some("test"), "{tag}");
            assert!(
                runs[1].1.contains(&format!("fake/{file}")),
                "{tag}: {runs:?}"
            );
        }
        assert!(
            !doc.limitations
                .iter()
                .any(|l| l.contains("orphan") || l.contains("no file")),
            "{tag}: {:?}",
            doc.limitations
        );
    }
}

/// 한 세그먼트 `use run as go;`의 `run`은 끝 이름이라 값·타입·매크로 이름공간 모두에서 읽는다 — 이웃 `use
/// crate::prod::run;`이 함수를 들였으면 `go()`는 그 함수다. 경로 앞부분처럼 타입 이름공간에서만 읽으면 그
/// `use`가 바깥의 `run`으로 읽혀 `go()`가 미해석이 되고 실제로 도는 `prod::run`이 미도달이 됐다.
#[test]
fn single_name_block_imports_keep_every_namespace() {
    let mods = "fn live() {}\nmod prod { pub fn run() { crate::live() } }\n";
    for (tag, body) in [
        ("oneseg", "use crate::prod::run; use run as go; go();"),
        ("onesegrev", "use run as go; use crate::prod::run; go();"),
        ("onesegglob", "use crate::prod::*; use run as go; go();"),
        ("oneseggrev", "use run as go; use crate::prod::*; go();"),
        (
            "onesegchain",
            "use crate::prod::run; use run as a; use a as b; b();",
        ),
        (
            "onesegouter",
            "use crate::prod::run; { use run as go; go(); }",
        ),
    ] {
        let doc = harvest(tag, &format!("{mods}fn main() {{ {body} }}\n"));
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::prod::run"),
                EdgeKind::Call
            ),
            [None],
            "{tag}"
        );
        let dead = dead_ids(&doc);
        assert!(
            !dead.contains(&format!("{tag}::prod::run")),
            "{tag}: {dead:?}"
        );
        assert!(!dead.contains(&format!("{tag}::live")), "{tag}: {dead:?}");
    }

    // 이름공간마다 따로 간다 — 값 `run`은 이웃 `use`의 함수고 타입 `run`은 바깥의 모듈이다.
    let doc = harvest(
        "onesegsplit",
        &format!(
            "{mods}mod run {{ pub fn deep() {{ crate::live() }} }}\n\
             fn main() {{ use crate::prod::run; use run as go; go(); go::deep(); }}\n"
        ),
    );
    for to in ["onesegsplit::prod::run", "onesegsplit::run::deep"] {
        assert_eq!(
            firm(&doc, "onesegsplit::main", to, EdgeKind::Call),
            [None],
            "{to}"
        );
    }

    // 타입만 있는 이름과 두 이름공간에 다 있는 이름(유닛 struct)도 같다.
    let doc = harvest(
        "onesegtype",
        "mod prod { pub struct Thing { pub x: u8 } pub struct Unit; }\n\
         fn main() { use crate::prod::Thing; use Thing as T; let _ = T { x: 1 };\n\
         use crate::prod::Unit; use Unit as U; let _ = U; }\n",
    );
    for to in ["onesegtype::prod::Thing", "onesegtype::prod::Unit"] {
        assert_eq!(
            firm(&doc, "onesegtype::main", to, EdgeKind::References),
            [None],
            "{to}"
        );
    }

    // 블록이 선언한 함수의 다른 이름은 정점 없는 지역 아이템이다 — 바깥의 같은 이름으로 가지 않는다.
    let doc = harvest(
        "oneseglocal",
        "fn run() {}\nfn main() { fn run() {} use run as go; go(); }\n",
    );
    assert!(!any_edge(&doc, "oneseglocal::main", "oneseglocal::run"));
}

/// 블록 `use`의 사슬(`use crate::a; use a::b; use b::c; ..`)은 길이와 무관하게 끝까지 따라간다 — 걸음 수로
/// 끊으면 유효한 긴 사슬의 끝이 바뀌지 않은 채 모듈에서 읽혀 실제로 도는 호출이 미해석·미도달이 됐다.
#[test]
fn long_block_use_chains_resolve_to_their_end() {
    // 모듈 `m0`‥과 그것을 한 걸음씩 들이는 `use`들. `nested`면 `m0 { m1 { .. { run } } }`로 겹쳐 선언하고,
    // 아니면 나란히 두고 `m0`이 `m1`을 재노출한다(아주 깊은 겹침은 구문 분석부터 스택을 많이 쓴다). `sub`의 끝
    // 이름과 같은 모듈은 끝 `use`가 바뀌지 않은 채 모듈에서 읽혔을 때 걸리는 미끼다.
    let chain = |steps: usize, reversed: bool, nested: bool| -> (String, String) {
        let mut mods = String::new();
        let body = "pub fn run() { crate::live() }";
        if nested {
            for at in 0..steps {
                mods.push_str(&format!("pub mod m{at} {{ "));
            }
            mods.push_str(body);
            mods.push_str(&" }".repeat(steps));
        } else {
            for at in 0..steps - 1 {
                mods.push_str(&format!(
                    "pub mod m{at} {{ pub use crate::m{}; }}\n",
                    at + 1
                ));
            }
            mods.push_str(&format!("pub mod m{} {{ {body} }}", steps - 1));
        }
        let mut uses = vec!["use crate::m0;".to_string()];
        for at in 1..steps {
            uses.push(format!("use m{}::m{at};", at - 1));
        }
        uses.push(format!("use m{}::run;", steps - 1));
        if reversed {
            uses.reverse();
        }
        let target = if nested {
            (0..steps).map(|at| format!("::m{at}")).collect::<String>()
        } else {
            format!("::m{}", steps - 1)
        };
        let main = format!(
            "fn live() {{}}\n{mods}\n\
             mod sub {{ pub mod m{last} {{ pub fn run() {{}} }}\n\
             pub fn go() {{ {uses} run(); }} }}\n\
             fn main() {{ sub::go(); }}\n",
            last = steps - 1,
            uses = uses.join(" "),
        );
        (main, format!("{target}::run"))
    };
    for (tag, steps, reversed, nested) in [
        ("chain9", 9, false, true),
        ("chain9rev", 9, true, true),
        ("chain20rev", 20, true, true),
        ("chain40", 40, false, false),
        ("chain40rev", 40, true, false),
        ("chain100rev", 100, true, false),
    ] {
        let (main, target) = chain(steps, reversed, nested);
        let doc = harvest(tag, &main);
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::sub::go"),
                &format!("{tag}{target}"),
                EdgeKind::Call
            ),
            [None],
            "{tag}"
        );
        assert!(
            !any_edge(
                &doc,
                &format!("{tag}::sub::go"),
                &format!("{tag}::sub::m{}::run", steps - 1)
            ),
            "{tag}"
        );
        let dead = dead_ids(&doc);
        assert!(!dead.contains(&format!("{tag}::live")), "{tag}: {dead:?}");
        assert!(
            !doc.limitations
                .iter()
                .any(|l| l.contains("could not be resolved")),
            "{tag}: {:?}",
            doc.limitations
        );
    }

    // 상한보다 긴 사슬은 끝까지 가지 못해도 다른 아이템으로 확정 간선을 달지 않는다 — 못 따라간 `use`는 센다.
    let (main, _) = chain(300, true, false);
    let doc = harvest("chain300rev", &main);
    assert!(!any_edge(
        &doc,
        "chain300rev::sub::go",
        "chain300rev::sub::m299::run"
    ));
    assert!(
        doc.limitations
            .iter()
            .any(|l| l.contains("could not be resolved")),
        "{:?}",
        doc.limitations
    );

    // 서로를 가리키는 `use`는 컴파일되지 않는다 — 끝나기만 하면 된다.
    let doc = harvest(
        "usecycle",
        "mod a { pub fn run() {} }\nmod b { pub fn run() {} }\n\
         fn main() { use a as b; use b as a; a::run(); b::run(); }\n",
    );
    assert!(doc.vertices.iter().any(|v| v.id == "usecycle::main"));

    // 조건으로 갈려 서로를 가리키는 것처럼 보이는 `use`는 빌드마다 바깥의 이름이다 — 테스트 빌드의 두 호출은
    // `a::run`이고 일반 빌드의 두 호출은 `b::run`이다.
    let doc = harvest(
        "usecyclecfg",
        "mod a { pub fn run() {} }\nmod b { pub fn run() {} }\n\
         fn main() { #[cfg(test)] use a as b; #[cfg(not(test))] use b as a; a::run(); b::run(); }\n",
    );
    for to in ["usecyclecfg::a::run", "usecyclecfg::b::run"] {
        assert!(
            !firm(&doc, "usecyclecfg::main", to, EdgeKind::Call).is_empty(),
            "{to}"
        );
    }
    let plain = doc.without_tests();
    assert!(!firm(
        &plain,
        "usecyclecfg::main",
        "usecyclecfg::b::run",
        EdgeKind::Call
    )
    .is_empty());
    assert!(!any_edge(
        &plain,
        "usecyclecfg::main",
        "usecyclecfg::a::run"
    ));
}

/// 블록 `use`가 이름을 묶는 이름공간은 선언마다 본다 — 모듈과 함수가 같은 이름(같은 정점)으로 다른 조건에 있어도
/// 타입 이름은 모듈이 있는 빌드에서만 묶이고, `type` 별칭·트레이트는 값 이름을 묶지 않는다.
#[test]
fn block_imports_bind_each_namespace_under_its_own_declarations() {
    // 테스트 빌드에서만 모듈인 이름 — 일반 빌드의 `prod::run`은 바깥의 모듈이다.
    for (tag, body) in [
        ("declsplit", "use crate::mock::prod; use prod::run; run();"),
        (
            "declsplitrev",
            "use prod::run; use crate::mock::prod; run();",
        ),
        ("declsplitpath", "use crate::mock::prod; prod::run();"),
        ("declsplitglob", "use crate::mock::*; use prod::run; run();"),
    ] {
        let doc = harvest(
            tag,
            &format!(
                "fn live() {{}}\nmod prod {{ pub fn run() {{ crate::live() }} }}\n\
                 mod mock {{ #[cfg(test)] pub mod prod {{ pub fn run() {{}} }}\n\
                 #[cfg(not(test))] pub fn prod() {{}} }}\n\
                 fn main() {{ {body} }}\n"
            ),
        );
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::mock::prod::run"),
                EdgeKind::Call
            ),
            [Some("test".to_string())],
            "{tag}"
        );
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::prod::run"),
                EdgeKind::Call
            ),
            [Some("not (test)".to_string())],
            "{tag}"
        );
        let dead = dead_ids_without_tests(&doc);
        assert!(
            !dead.contains(&format!("{tag}::prod::run")),
            "{tag}: {dead:?}"
        );
        assert!(!dead.contains(&format!("{tag}::live")), "{tag}: {dead:?}");
    }

    // `type` 별칭·트레이트는 타입 이름공간뿐이다 — 값 자리 `run()`은 바깥의 함수다.
    for (tag, decl, body) in [
        ("declalias", "pub type run = u8;", "use crate::types::run;"),
        (
            "declaliasglob",
            "pub type run = u8;",
            "use crate::types::*;",
        ),
        ("decltrait", "pub trait run {}", "use crate::types::run;"),
        ("decltraitglob", "pub trait run {}", "use crate::types::*;"),
        (
            "declaliasas",
            "pub type run = u8;",
            "use crate::types::run; use run as go; let _: go = 0;",
        ),
    ] {
        let doc = harvest(
            tag,
            &format!(
                "#![allow(non_camel_case_types)]\nfn live() {{}}\nmod types {{ {decl} }}\n\
                 fn run() {{ live(); }}\nfn main() {{ {body} run(); }}\n"
            ),
        );
        assert_eq!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::run"),
                EdgeKind::Call
            ),
            [None],
            "{tag}"
        );
        assert!(
            firm(
                &doc,
                &format!("{tag}::main"),
                &format!("{tag}::types::run"),
                EdgeKind::Call
            )
            .is_empty(),
            "{tag}"
        );
        let dead = dead_ids(&doc);
        assert!(!dead.contains(&format!("{tag}::run")), "{tag}: {dead:?}");
        assert!(!dead.contains(&format!("{tag}::live")), "{tag}: {dead:?}");
    }
}
