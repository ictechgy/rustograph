//! 구문 수확이 놓치던 흔한 Rust 형태를 실제 수확으로 고정한다 — `Self` 경로, lib 계열 crate type·
//! proc-macro 크레이트, 워크스페이스 밖 self 타입의 impl 본문, 필드 타입, 링커 진입점 속성, 함수 안
//! 아이템과 `macro_rules!` 본문, UFCS 호출. 모두 "살아 있는 코드가 unreachable로 보이거나 의존이
//! 그래프에서 사라지는" 쪽의 결함이라, 고친 뒤에도 보존을 좁히지 않는지를 함께 본다.

use rustograph::graph::{Document, EdgeKind};
use rustograph::{analysis, deps, source};
use std::path::{Path, PathBuf};

/// 테스트마다 임시 디렉터리에 만든 워크스페이스 — 끝나면 지운다.
struct Workspace(PathBuf);

impl Workspace {
    /// `files`의 (상대 경로, 내용)으로 워크스페이스를 만든다. 태그는 병렬 테스트 사이 충돌을 막는다.
    fn new(tag: &str, files: &[(&str, &str)]) -> Workspace {
        let root = std::env::temp_dir().join(format!(
            "rustograph-syntax-coverage-{tag}-{}",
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
        Workspace(root)
    }

    /// 워크스페이스 루트.
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// 단일 패키지 워크스페이스 매니페스트.
fn manifest(name: &str) -> String {
    format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n[workspace]\n")
}

/// 심볼 레벨 문서.
fn symbols(dir: &Path) -> Document {
    source::load(
        dir,
        &source::Options {
            symbol_level: true,
            ..Default::default()
        },
    )
    .unwrap()
}

/// 외부 트레이트 impl 보존을 켠 dead 선택지.
fn retaining_external_trait_impls() -> analysis::DeadOptions {
    let mut opts = analysis::DeadOptions::default();
    opts.retain_external_trait_impls = true;
    opts
}

/// 보고된 정점 ID 목록.
fn unreachable_ids(report: &analysis::DeadReport) -> Vec<String> {
    report.findings.iter().map(|f| f.id.clone()).collect()
}

/// `ids` 가운데 하나라도 보고됐으면 실패한다.
fn assert_not_reported(report: &analysis::DeadReport, ids: &[&str]) {
    let found = unreachable_ids(report);
    for id in ids {
        assert!(
            !found.iter().any(|f| f == id),
            "{id} is reported unreachable: {found:?}"
        );
    }
}

/// `ids`가 모두 보고됐는지 — 보존을 넓히다 진짜 미사용까지 가리지 않았는지 본다.
fn assert_reported(report: &analysis::DeadReport, ids: &[&str]) {
    let found = unreachable_ids(report);
    for id in ids {
        assert!(
            found.iter().any(|f| f == id),
            "{id} is missing from {found:?}"
        );
    }
}

/// `from`에서 `to`로 가는 해당 종류의 간선이 있는가.
fn has_edge(doc: &Document, from: &str, to: &str, kind: EdgeKind) -> bool {
    doc.edges
        .iter()
        .any(|e| e.from == from && e.to == to && e.kind == kind)
}

/// impl 본문의 `Self::f()`·`Self(..)`·`Self { .. }`·`-> Self`는 impl self 타입으로 해석된다.
#[test]
fn self_paths_resolve_to_the_impl_type() {
    let ws = Workspace::new(
        "self",
        &[
            ("Cargo.toml", &manifest("selfcall")),
            (
                "src/main.rs",
                r#"
pub struct D { pub n: u32 }
impl D {
    pub fn a(&self) -> bool { Self::b(self.n) }
    fn b(n: u32) -> bool { n > 0 }
    pub fn c(&self) -> bool { Some(self.n).is_some_and(|v| Self::d(v)) }
    fn d(n: u32) -> bool { n > 1 }
    pub fn make() -> Self { Self { n: helper_in_literal() } }
}
fn helper_in_literal() -> u32 { 1 }
fn never_called() {}
fn main() {
    let x = D::make();
    x.a();
    x.c();
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(has_edge(
        &doc,
        "selfcall::D::a",
        "selfcall::D::b",
        EdgeKind::Call
    ));
    assert!(has_edge(
        &doc,
        "selfcall::D::make",
        "selfcall::D",
        EdgeKind::References
    ));
    assert!(has_edge(
        &doc,
        "selfcall::D::make",
        "selfcall::D",
        EdgeKind::Signature
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(&report, &["selfcall::D::b", "selfcall::D::d"]);
    assert_reported(&report, &["selfcall::never_called"]);
}

/// RAII 관용구 — `Self(1)` 생성자로만 만드는 타입의 `Drop`은 외부 트레이트 impl 보존 선택지로 산다.
#[test]
fn self_constructor_keeps_raii_drop_reachable() {
    let ws = Workspace::new(
        "guard",
        &[
            ("Cargo.toml", &manifest("guard")),
            (
                "src/main.rs",
                r#"
pub struct Guard(u32);
impl Guard {
    pub fn new() -> Self { Self(1) }
}
impl Drop for Guard {
    fn drop(&mut self) { cleanup(); }
}
fn cleanup() {}
fn main() {
    let _g = Guard::new();
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    let report = analysis::dead_with_options(&doc, retaining_external_trait_impls()).unwrap();
    assert_not_reported(
        &report,
        &[
            "guard::Guard",
            "guard::Guard::<Drop>::drop",
            "guard::cleanup",
        ],
    );
}

/// 함수 안 `impl`의 `Self`는 바깥 impl의 self 타입이 아니다 — 안쪽 아이템이 바깥 `Self`를 빌려
/// 쓰지 못하는 rustc 규칙대로, 바깥 타입으로 간선을 만들지 않는다.
#[test]
fn nested_item_self_does_not_borrow_the_outer_impl() {
    let ws = Workspace::new(
        "nested-self",
        &[
            ("Cargo.toml", &manifest("nestedself")),
            (
                "src/main.rs",
                r#"
pub struct Outer;
impl Outer {
    pub fn run(&self) {
        struct Inner;
        impl Inner { fn go() -> u32 { Self::value() } fn value() -> u32 { 1 } }
        Inner::go();
    }
    fn value() -> u32 { 2 }
}
fn main() { Outer.run(); }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(
        !has_edge(
            &doc,
            "nestedself::Outer::run",
            "nestedself::Outer::value",
            EdgeKind::Call
        ),
        "inner Self resolved to the outer impl: {:?}",
        doc.edges
    );
}

/// `[lib] crate-type`을 적은 lib(cdylib·rlib)과 proc-macro 크레이트도 수확한다 — 예전에는 cargo
/// metadata의 kind가 `lib`이 아니라는 이유로 크레이트가 통째로 빠졌고, deps는 그 크레이트가 실제로
/// 쓰는 의존을 unused로 보고했다.
#[test]
fn lib_crate_types_and_proc_macros_are_harvested() {
    let ws = Workspace::new(
        "kinds",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers=['cdy','mixed','pm','app','util']\nresolver='2'\n",
            ),
            (
                "util/Cargo.toml",
                "[package]\nname='util'\nversion='0.1.0'\nedition='2021'\n",
            ),
            ("util/src/lib.rs", "pub fn u() {}\n"),
            (
                "cdy/Cargo.toml",
                "[package]\nname='cdy'\nversion='0.1.0'\nedition='2021'\n[lib]\ncrate-type=['cdylib']\n[dependencies]\nutil={path='../util'}\n",
            ),
            (
                "cdy/src/lib.rs",
                "fn cdy_helper() { util::u(); }\n#[no_mangle]\npub extern \"C\" fn cdy_entry() { cdy_helper(); }\nfn cdy_really_dead() {}\n",
            ),
            (
                "mixed/Cargo.toml",
                "[package]\nname='mixed'\nversion='0.1.0'\nedition='2021'\n[lib]\ncrate-type=['cdylib','rlib']\n",
            ),
            (
                "mixed/src/lib.rs",
                "pub fn mixed_api() {}\nfn mixed_really_dead() {}\n",
            ),
            (
                "pm/Cargo.toml",
                "[package]\nname='pm'\nversion='0.1.0'\nedition='2021'\n[lib]\nproc-macro=true\n[dependencies]\nutil={path='../util'}\n",
            ),
            (
                "pm/src/lib.rs",
                "extern crate proc_macro;\nuse proc_macro::TokenStream;\nfn pm_helper(t: TokenStream) -> TokenStream { util::u(); t }\n#[proc_macro]\npub fn mk(t: TokenStream) -> TokenStream { pm_helper(t) }\nfn pm_really_dead() {}\n",
            ),
            (
                "app/Cargo.toml",
                "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nmixed={path='../mixed'}\npm={path='../pm'}\n",
            ),
            ("app/src/main.rs", "fn main() { mixed::mixed_api(); }\n"),
        ],
    );
    let doc = symbols(ws.path());
    for id in ["cdy::cdy_entry", "mixed::mixed_api", "pm::mk"] {
        assert!(
            doc.vertices.iter().any(|v| v.id == id),
            "{id} was not harvested"
        );
    }
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(&report, &["cdy::cdy_helper", "pm::pm_helper"]);
    assert_reported(
        &report,
        &[
            "cdy::cdy_really_dead",
            "mixed::mixed_really_dead",
            "pm::pm_really_dead",
        ],
    );
    let deps = deps::report(ws.path()).unwrap();
    let unused: Vec<String> = deps
        .unused
        .iter()
        .map(|u| format!("{} -> {}", u.package, u.dep))
        .collect();
    assert!(
        !unused
            .iter()
            .any(|u| u == "cdy -> util" || u == "pm -> util"),
        "used dependencies reported unused: {unused:?}"
    );
}

/// self 타입이 워크스페이스 정점이 아닌 impl(`impl Tr for String`, blanket `impl<T> Tr for T`,
/// `impl Tr for &Local`)의 본문 간선은 버리지 않는다 — 워크스페이스 트레이트의 선언 메서드가 그
/// 본문을 대신 소유해, 그 메서드를 부르는 곳에서 본문의 호출이 닿고 의존이 규칙·순환에 보인다.
#[test]
fn foreign_self_type_impl_bodies_keep_their_edges() {
    let ws = Workspace::new(
        "extimpl",
        &[
            ("Cargo.toml", &manifest("extimpl")),
            (
                "src/main.rs",
                r#"
mod ui;
mod db;
pub trait Render { fn render(&self) -> String; }
impl Render for String {
    fn render(&self) -> String { db::query_from_string_impl() }
}
impl Render for Vec<u8> {
    fn render(&self) -> String { ui::from_vec_impl() }
}
pub struct Local;
impl Render for &Local {
    fn render(&self) -> String { ui::from_ref_impl() }
}
pub trait Greet { fn greet(&self); }
impl<T: Render> Greet for T {
    fn greet(&self) { only_from_blanket(); }
}
fn only_from_blanket() {}
impl From<Local> for String {
    fn from(_: Local) -> String { db::only_from_foreign_trait() }
}
fn main() {
    let s = String::new();
    println!("{}", s.render());
    s.greet();
}
"#,
            ),
            (
                "src/db.rs",
                "pub fn query_from_string_impl() -> String { String::new() }\npub fn only_from_foreign_trait() -> String { String::new() }\n",
            ),
            (
                "src/ui.rs",
                "pub fn from_vec_impl() -> String { String::new() }\npub fn from_ref_impl() -> String { String::new() }\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(has_edge(
        &doc,
        "extimpl::Render::render",
        "extimpl::db::query_from_string_impl",
        EdgeKind::Call
    ));
    // 워크스페이스 밖 트레이트를 워크스페이스 밖 타입에 구현하면 impl 모듈만 본문을 소유한다 —
    // 의존은 보인다. 모듈은 `--retain-public`일 때만 보존 루트라 기본 dead 판정은 바뀌지 않는다.
    assert!(has_edge(
        &doc,
        "extimpl",
        "extimpl::db::only_from_foreign_trait",
        EdgeKind::Call
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_reported(&report, &["extimpl::db::only_from_foreign_trait"]);
    assert_not_reported(
        &report,
        &[
            "extimpl::db::query_from_string_impl",
            "extimpl::ui::from_vec_impl",
            "extimpl::ui::from_ref_impl",
            "extimpl::only_from_blanket",
            // 워크스페이스 밖 타입에만 구현한 트레이트도 그 메서드를 쓰면 닿는다.
            "extimpl::Render",
            "extimpl::Greet",
        ],
    );
    assert!(
        doc.limitations
            .iter()
            .any(|l| l.starts_with("5 impl blocks have a self type outside the workspace graph")),
        "{:?}",
        doc.limitations
    );
}

/// struct·enum 필드의 타입은 그 타입 정점에서 나가는 references 간선이다 — 없으면 DTO 필드로만
/// 쓰는 타입이 unreachable로 보이고 필드가 다른 모듈을 가리키는 의존이 규칙에서 사라진다.
#[test]
fn field_types_are_references_from_the_owning_type() {
    let ws = Workspace::new(
        "fields",
        &[
            ("Cargo.toml", &manifest("fields")),
            (
                "src/main.rs",
                r#"
mod db;
pub struct Inner;
pub enum Kind { A, B(Payload) }
pub struct Payload;
pub struct Outer<T> { inner: Vec<Inner>, kind: Option<Kind>, conn: db::Conn, generic: T, me: Option<Box<Self>> }
fn main() {
    let o: Outer<u8> = make();
    let _ = &o;
}
fn make<T>() -> Outer<T> { unimplemented!() }
"#,
            ),
            ("src/db.rs", "pub struct Conn;\n"),
        ],
    );
    let doc = symbols(ws.path());
    for to in ["fields::Inner", "fields::Kind", "fields::db::Conn"] {
        assert!(
            has_edge(&doc, "fields::Outer", to, EdgeKind::References),
            "missing Outer -> {to}"
        );
    }
    assert!(has_edge(
        &doc,
        "fields::Kind",
        "fields::Payload",
        EdgeKind::References
    ));
    assert!(
        !doc.edges
            .iter()
            .any(|e| e.from == "fields::Outer" && e.to == "fields::Outer"),
        "Self in a field must not become a self edge"
    );
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(
        &report,
        &[
            "fields::Inner",
            "fields::Kind",
            "fields::Payload",
            "fields::db::Conn",
        ],
    );
}

/// 타입 별칭의 우변(`type A = B;`)은 별칭 정점에서 나가는 references 간선이다 — 별칭은 우변 타입의 다른
/// 이름이라 `A { .. }`·`A::V(..)`·`x: A`는 우변 타입을 쓴다(rustc는 그렇게만 만드는 타입을 경고하지 않는다).
/// 없으면 별칭으로만 만드는 타입이 unreachable이었다. 별칭의 제네릭 매개변수(`GA<T>`의 `T`)는 같은 이름의
/// 모듈 아이템이 아니고, 쓰이지 않는 별칭의 우변은 여전히 닿지 않는다 — 이 fixture의 `cargo check` 경고는
/// `T`·`Never`·`UnusedAlias` 셋이다.
#[test]
fn type_alias_right_hand_sides_are_references_from_the_alias() {
    let ws = Workspace::new(
        "aliases",
        &[
            ("Cargo.toml", &manifest("aliases")),
            (
                "src/main.rs",
                r#"
mod m {
    pub enum Only { W(u8) }
    pub type OnlyAlias = Only;
    pub struct Lit { pub x: u8 }
    pub type LitAlias = Lit;
    pub struct C { pub v: u8 }
    pub type B = C;
    pub type A = B;
    pub struct T;
    pub struct G<X>(pub X);
    pub type GA<T> = G<T>;
    pub struct Q;
    pub trait Tr { type Assoc; }
    impl Tr for Q { type Assoc = u8; }
    pub type Out = <Q as Tr>::Assoc;
    pub struct Never;
    pub type UnusedAlias = Never;
}
fn main() {
    let m::Only::W(v) = m::OnlyAlias::W(2);
    let b = m::LitAlias { x: 1 };
    let c = m::A { v: 3 };
    let g: m::GA<u8> = m::G(1);
    let o: m::Out = 4;
    let _ = (v, b.x, c.v, g.0, o);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to) in [
        ("aliases::m::OnlyAlias", "aliases::m::Only"),
        ("aliases::m::A", "aliases::m::B"),
        ("aliases::m::B", "aliases::m::C"),
        ("aliases::m::GA", "aliases::m::G"),
        ("aliases::m::Out", "aliases::m::Q"),
    ] {
        assert!(
            has_edge(&doc, from, to, EdgeKind::References),
            "missing {from} -> {to}"
        );
    }
    assert!(
        !has_edge(
            &doc,
            "aliases::m::GA",
            "aliases::m::T",
            EdgeKind::References
        ),
        "the alias generic T must not resolve to the module struct T"
    );
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(
        &report,
        &[
            "aliases::m::Only",
            "aliases::m::Lit",
            "aliases::m::B",
            "aliases::m::C",
            "aliases::m::Q",
        ],
    );
    assert_reported(
        &report,
        &[
            "aliases::m::T",
            "aliases::m::Never",
            "aliases::m::UnusedAlias",
        ],
    );
}

/// const 제네릭 매개변수는 선언 타입의 표현식 자리(배열 길이 `[u8; N]`, `{ N }` 인자)에서 같은 이름의 모듈
/// 아이템을 가린다 — 예전에는 필드 `[u8; N]`이 `struct N`·`const LEN`으로 거짓 references 간선을 달아 rustc가
/// 경고하는 그 둘(`N` never constructed, `LEN` never used)이 살아 있었다. 표현식 안의 타입 자리
/// (`size_of::<N>()`)는 타입 이름공간이라 그 모듈의 `struct N`을 쓴다 — rustc는 `k::N`을 경고하지 않는다
/// (필드를 읽지 않는다는 경고뿐이다).
#[test]
fn const_generic_parameters_shadow_items_in_declaration_array_lengths() {
    let ws = Workspace::new(
        "constgen",
        &[
            ("Cargo.toml", &manifest("constgen")),
            (
                "src/main.rs",
                r#"
mod m {
    pub struct N;
    pub const LEN: usize = 2;
    pub struct Buf<const N: usize> { pub a: [u8; N] }
    pub struct Buf2<const LEN: usize> { pub a: [u8; LEN] }
    pub struct Wrap<const N: usize> { pub b: Buf<{ N }> }
    pub type Arr<const N: usize> = [u8; N];
}
mod k {
    pub struct N(pub u32);
    pub type Sized<const N: usize> = ([u8; core::mem::size_of::<N>()], [u8; N]);
}
fn main() {
    let b2 = m::Buf2::<1> { a: [0] };
    let w = m::Wrap::<1> { b: m::Buf { a: [0] } };
    let a: m::Arr<1> = [0];
    let s: k::Sized<1> = ([0; 4], [0]);
    let _ = (b2.a, w.b.a, a, s);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for from in ["constgen::m::Buf", "constgen::m::Wrap", "constgen::m::Arr"] {
        assert!(
            !has_edge(&doc, from, "constgen::m::N", EdgeKind::References),
            "the const parameter N of {from} resolved to the module struct N"
        );
    }
    assert!(has_edge(
        &doc,
        "constgen::k::Sized",
        "constgen::k::N",
        EdgeKind::References
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        ["constgen::m::LEN", "constgen::m::N"]
    );
}

/// 함수·메서드 시그니처도 같은 규칙이다 — `fn f<const N: usize>(a: [u8; N])`, impl·트레이트의 const 매개변수를
/// 쓰는 메서드 시그니처(`[u8; LEN]`)의 배열 길이는 그 매개변수라 모듈의 `struct N`·`const LEN`으로 signature 간선을
/// 달지 않는다(이 fixture의 `cargo check` 경고는 `N`·`LEN`과 읽지 않는 필드뿐이다). 표현식 안의 타입 자리
/// (`size_of::<M>()`)는 모듈의 `struct M`이다.
#[test]
fn const_generic_parameters_shadow_items_in_signature_array_lengths() {
    let ws = Workspace::new(
        "constsig",
        &[
            ("Cargo.toml", &manifest("constsig")),
            (
                "src/main.rs",
                r#"
mod m {
    pub struct N;
    pub const LEN: usize = 4;
    pub fn f<const N: usize>(a: [u8; N]) -> usize { a.len() }
    pub struct S<const LEN: usize>;
    impl<const LEN: usize> S<LEN> {
        pub fn g(&self, b: [u8; LEN]) -> [u8; LEN] { b }
    }
    pub trait Tr<const N: usize> { fn h(&self, c: [u8; N]) -> usize { c.len() } }
    impl Tr<2> for S<2> {}
}
mod k {
    pub struct M(pub u32);
    pub fn sized<const M: usize>(a: [u8; core::mem::size_of::<M>()]) -> usize { a.len() }
}
fn main() {
    use m::Tr;
    let _ = m::f([0u8; 2]);
    let _ = m::S::<3>.g([0; 3]);
    let _ = m::S::<2>.h([0; 2]);
    let _ = k::sized::<1>([0; 4]);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to) in [
        ("constsig::m::f", "constsig::m::N"),
        ("constsig::m::S::g", "constsig::m::LEN"),
        ("constsig::m::Tr::h", "constsig::m::N"),
    ] {
        assert!(
            !has_edge(&doc, from, to, EdgeKind::Signature),
            "the const parameter in the signature of {from} resolved to {to}"
        );
    }
    assert!(has_edge(
        &doc,
        "constsig::k::sized",
        "constsig::k::M",
        EdgeKind::Signature
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        ["constsig::m::LEN", "constsig::m::N"]
    );
}

/// 맨 제네릭 인자(`Buf<N>`)는 rustc가 타입 이름공간부터 찾고 없으면 값 이름공간을 본다 — 둘러싼 선언의 const
/// 매개변수와 이름이 같으면 같은 이름의 타입이 있을 때만 그 타입이고, 없으면 그 매개변수다. 예전에는 타입
/// 이름공간에 없으면 모듈의 `const N`으로 넘어가, 별칭 `type A<const N: usize> = Buf<N>`·필드·시그니처가 rustc가
/// 경고하는 그 상수를 살려 두었다(이 fixture의 `cargo check` 경고는 `N`·`M` 둘이다). const 매개변수가 아닌 맨 인자
/// (`Buf<SIZE>`)는 그대로 모듈의 상수이고, 같은 이름의 타입이 있으면(`Vec<N>` 옆 `struct N`) 그 타입이다.
#[test]
fn bare_const_arguments_named_like_a_const_parameter_are_the_parameter() {
    let ws = Workspace::new(
        "barearg",
        &[
            ("Cargo.toml", &manifest("barearg")),
            (
                "src/main.rs",
                r#"
const N: usize = 7;
const M: usize = 8;
const SIZE: usize = 2;
struct Buf<const K: usize>;
type A<const N: usize> = Buf<N>;
struct F<const N: usize> { b: Buf<N> }
fn sig<const M: usize>(b: Buf<M>) -> Buf<M> { b }
type Sized = Buf<SIZE>;
mod t {
    pub struct N(pub u8);
    pub type V<const N: usize> = Vec<N>;
}
fn main() {
    let _a: A<3> = Buf;
    let f = F::<2> { b: Buf };
    let _s: Sized = Buf;
    let v: t::V<1> = vec![t::N(1)];
    let _ = (f.b, sig::<3>(Buf), v[0].0);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to, kind) in [
        ("barearg::A", "barearg::N", EdgeKind::References),
        ("barearg::F", "barearg::N", EdgeKind::References),
        ("barearg::sig", "barearg::M", EdgeKind::Signature),
    ] {
        assert!(
            !has_edge(&doc, from, to, kind),
            "the const parameter argument of {from} resolved to {to}"
        );
    }
    assert!(has_edge(
        &doc,
        "barearg::Sized",
        "barearg::SIZE",
        EdgeKind::References
    ));
    assert!(has_edge(
        &doc,
        "barearg::t::V",
        "barearg::t::N",
        EdgeKind::References
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(unreachable_ids(&report), ["barearg::M", "barearg::N"]);
}

/// 선언 타입의 표현식 자리(배열 길이)는 값 이름공간이 먼저다 — `use super::k::N;`(상수)과 `struct N`이 함께 있는
/// 모듈의 `[u8; N]`은 그 상수다. 예전에는 타입 이름공간부터 찾아 별칭·필드·시그니처가 그 struct로 간선을 달고
/// 상수에는 닿지 않았다 — rustc가 쓰인다고 보는 `k::N`·`k::Z`·`k::Q`가 거짓 dead였고, 별칭의 거짓 간선은 rustc가
/// 경고하는 `m::N`까지 가렸다(이 fixture의 `cargo check` 경고는 struct `N`·`Z`·`Q` 셋이다).
#[test]
fn expression_positions_in_declaration_types_resolve_values_first() {
    let ws = Workspace::new(
        "exprns",
        &[
            ("Cargo.toml", &manifest("exprns")),
            (
                "src/main.rs",
                r#"
mod k {
    pub const N: usize = 2;
    pub const Z: usize = 3;
    pub const Q: usize = 4;
}
mod m {
    use super::k::N;
    pub struct N { pub x: u8 }
    pub type A = [u8; N];
}
mod f {
    use super::k::Z;
    pub struct Z { pub x: u8 }
    pub struct F { pub a: [u8; Z] }
}
mod s {
    use super::k::Q;
    pub struct Q { pub x: u8 }
    pub fn sig(a: [u8; Q]) -> usize { a.len() }
}
fn main() {
    let a: m::A = [0; 2];
    let f = f::F { a: [0; 3] };
    let _ = (a, f.a, s::sig([0; 4]));
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to, kind) in [
        ("exprns::m::A", "exprns::k::N", EdgeKind::References),
        ("exprns::f::F", "exprns::k::Z", EdgeKind::References),
        ("exprns::s::sig", "exprns::k::Q", EdgeKind::Signature),
    ] {
        assert!(has_edge(&doc, from, to, kind), "missing {from} -> {to}");
    }
    assert!(!has_edge(
        &doc,
        "exprns::m::A",
        "exprns::m::N",
        EdgeKind::References
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        ["exprns::f::Z", "exprns::m::N", "exprns::s::Q"]
    );
}

/// 별칭 제네릭 매개변수의 bound·기본값과 where 절, const 매개변수 기본값도 그 별칭이 이름 붙이는 것이다 —
/// `pub type Result<T, E = Error> = std::result::Result<T, E>;`의 `Error`는 흔한 형태다. rustc는 이 fixture에
/// 아무것도 경고하지 않는데, 예전에는 그렇게만 쓰는 `Error`·`OnlyBound`·`OnlyDefault`·`DEF`·`OnlyWhere`가
/// unreachable이었다.
#[test]
fn type_alias_generic_bounds_and_defaults_are_references() {
    let ws = Workspace::new(
        "aliasgen",
        &[
            ("Cargo.toml", &manifest("aliasgen")),
            (
                "src/main.rs",
                r#"
pub struct Error;
pub type Result<T, E = Error> = std::result::Result<T, E>;
pub trait OnlyBound {}
pub struct OnlyDefault;
pub const DEF: usize = 2;
pub struct Buf<const K: usize>;
#[allow(type_alias_bounds)]
pub type Bounded<T: OnlyBound> = Vec<T>;
pub type Defaulted<T = OnlyDefault> = Vec<T>;
pub type ConstDefault<const N: usize = DEF> = Buf<N>;
#[allow(type_alias_bounds)]
pub type WhereBound<T> where T: OnlyWhere = Vec<T>;
pub trait OnlyWhere {}
fn f() -> Result<()> { Ok(()) }
fn main() {
    let b: Bounded<u8> = Vec::new();
    let d: Defaulted = Vec::new();
    let c: ConstDefault = Buf;
    let w: WhereBound<u8> = Vec::new();
    let _ = (f(), b, d, c, w);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to) in [
        ("aliasgen::Result", "aliasgen::Error"),
        ("aliasgen::Bounded", "aliasgen::OnlyBound"),
        ("aliasgen::Defaulted", "aliasgen::OnlyDefault"),
        ("aliasgen::ConstDefault", "aliasgen::DEF"),
        ("aliasgen::WhereBound", "aliasgen::OnlyWhere"),
    ] {
        assert!(
            has_edge(&doc, from, to, EdgeKind::References),
            "missing {from} -> {to}"
        );
    }
    let report = analysis::dead(&doc).unwrap();
    assert!(report.findings.is_empty(), "{:?}", unreachable_ids(&report));
}

/// 선언 타입의 표현식 자리에서 값으로 풀리지 않는 `Type::ITEM`(연관 상수 `OnlyAssoc::K`, 배리언트 `E::B as usize`,
/// const 연관 함수 `Sz::len()`, `<S as Tr>::K`, 별칭 앞부분 `Front::N`, 별칭의 const 기본값 `{ AlD::D }`)은 앞부분
/// 타입을 이름 붙인다. rustc는 `Unused`·`fn f64`(과 배리언트 `A`)만 경고하는데 예전에는 그 타입들이 모두 unreachable이었다.
/// 앞부분이 다른 이름공간으로 넘어간 해석(`use std::f64;` 옆 `fn f64`)과 모듈(그래프 밖 재노출 `m::MAX`)은 잇지 않는다.
/// `#[cfg]`로 갈린 임포트를 앞부분으로 쓰면 대안마다 그 조건을 단 간선이다.
#[test]
fn expression_position_type_relative_paths_reference_the_prefix_type() {
    let ws = Workspace::new(
        "exprassoc",
        &[
            ("Cargo.toml", &manifest("exprassoc")),
            (
                "src/main.rs",
                r#"
#![allow(deprecated)]
use std::f64;
fn f64() {}
struct OnlyAssoc;
impl OnlyAssoc { const K: usize = 2; }
enum E { A, B }
struct H { a: [u8; OnlyAssoc::K], b: [u8; f64::DIGITS as usize], g: [u8; m::MAX as usize] }
fn sig(x: [u8; E::B as usize]) -> usize { x.len() }
struct AlD;
impl AlD { const D: usize = 1; }
type Al<const N: usize = { AlD::D }> = [u8; N];
trait Tr { const K: usize; }
struct S;
impl Tr for S { const K: usize = 3; }
struct Q { q: [u8; <S as Tr>::K] }
struct Behind;
impl Behind { const N: usize = 1; }
type Front = Behind;
struct R { r: [u8; Front::N] }
struct Sz;
impl Sz { const fn len() -> usize { 4 } }
struct L { l: [u8; Sz::len()] }
mod m { pub use std::u8::MAX; }
mod u { pub struct Lim; impl Lim { pub const N: usize = 1; } }
mod w { pub struct Lim; impl Lim { pub const N: usize = 1; } }
#[cfg(unix)]
use crate::u::Lim;
#[cfg(windows)]
use crate::w::Lim;
struct F { f: [u8; Lim::N] }
struct Unused;
fn main() {
    let h = H { a: [0; 2], b: [0; 15], g: [0; 255] };
    let a: Al = [0; 1];
    let q = Q { q: [0; 3] };
    let r = R { r: [0; 1] };
    let l = L { l: [0; 4] };
    let f = F { f: [0; 1] };
    let _ = (h.a, h.b, h.g, sig([0; 1]), a, q.q, r.r, l.l, f.f);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to, kind) in [
        ("exprassoc::H", "exprassoc::OnlyAssoc", EdgeKind::References),
        ("exprassoc::sig", "exprassoc::E", EdgeKind::Signature),
        ("exprassoc::Al", "exprassoc::AlD", EdgeKind::References),
        ("exprassoc::Q", "exprassoc::Tr", EdgeKind::References),
        ("exprassoc::R", "exprassoc::Front", EdgeKind::References),
        ("exprassoc::L", "exprassoc::Sz", EdgeKind::References),
    ] {
        assert!(has_edge(&doc, from, to, kind), "missing {from} -> {to}");
    }
    for (to, cfg) in [
        ("exprassoc::u::Lim", "unix"),
        ("exprassoc::w::Lim", "windows"),
    ] {
        assert!(
            doc.edges.iter().any(|e| e.from == "exprassoc::F"
                && e.to == to
                && e.kind == EdgeKind::References
                && e.cfg.as_deref() == Some(cfg)),
            "missing exprassoc::F -> {to} under {cfg}"
        );
    }
    assert!(!doc
        .edges
        .iter()
        .any(|e| e.from == "exprassoc::H" && (e.to == "exprassoc::f64" || e.to == "exprassoc::m")));
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        ["exprassoc::Unused", "exprassoc::f64"]
    );
}

/// struct·enum·union 제네릭 매개변수의 bound·기본값과 where 절도 그 타입이 이름 붙이는 것이다 — 별칭과 같은 규칙이다.
/// rustc는 아래에서 `Unused`·`struct T`·`const N`만 경고하는데(제네릭 매개변수 `T`·`N`이 같은 이름의 모듈 아이템을
/// 가린다), 예전에는 그 자리에서만 이름 붙는 `DEF`·`OnlyWhere`·`OnlyBound`·`OnlyUnion`·`Assoc`·`Lit`·`Tr`·`Cn`도
/// unreachable이었다.
#[test]
fn struct_enum_union_generic_bounds_and_defaults_are_references() {
    let ws = Workspace::new(
        "typegen",
        &[
            ("Cargo.toml", &manifest("typegen")),
            (
                "src/main.rs",
                r#"
use std::marker::PhantomData;
struct T;
const N: usize = 1;
const DEF: usize = 2;
struct D<const N: usize = DEF> { a: [u8; N] }
trait OnlyWhere {}
impl OnlyWhere for u8 {}
struct W<T> where T: OnlyWhere { t: T }
trait OnlyBound {}
impl<T> OnlyBound for T {}
enum En<T: OnlyBound> { V(T) }
trait OnlyUnion {}
impl OnlyUnion for u32 {}
union Un<T: Copy + OnlyUnion> { t: T }
trait Assoc { type Out; }
struct Lit;
impl Assoc for u16 { type Out = Lit; }
struct Bind<T: Assoc<Out = Lit>> { p: PhantomData<T> }
trait Tr<const M: usize> {}
impl<const M: usize> Tr<M> for u8 {}
struct B<X: Tr<N>, const N: usize> { x: X }
struct Cn;
impl Cn { const D: usize = 2; }
struct K<const L: usize = { Cn::D }> { k: [u8; L] }
struct S<T: Clone> { t: T }
struct Unused;
fn main() {
    let d: D = D { a: [0; 2] };
    let w = W { t: 1u8 };
    let e = En::V(1u8);
    let u = Un { t: 1u32 };
    let b: Bind<u16> = Bind { p: PhantomData };
    let bx: B<u8, 1> = B { x: 1 };
    let k: K = K { k: [0; 2] };
    let s = S { t: 1u8 };
    let _ = (d.a, w.t, matches!(e, En::V(_)), unsafe { u.t }, b.p, bx.x, k.k, s.t);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to) in [
        ("typegen::D", "typegen::DEF"),
        ("typegen::W", "typegen::OnlyWhere"),
        ("typegen::En", "typegen::OnlyBound"),
        ("typegen::Un", "typegen::OnlyUnion"),
        ("typegen::Bind", "typegen::Assoc"),
        ("typegen::Bind", "typegen::Lit"),
        ("typegen::B", "typegen::Tr"),
        ("typegen::K", "typegen::Cn"),
    ] {
        assert!(
            has_edge(&doc, from, to, EdgeKind::References),
            "missing {from} -> {to}"
        );
    }
    for (from, to) in [("typegen::B", "typegen::N"), ("typegen::S", "typegen::T")] {
        assert!(
            !has_edge(&doc, from, to, EdgeKind::References),
            "{from} -> {to}"
        );
    }
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        ["typegen::N", "typegen::T", "typegen::Unused"]
    );
}

/// 제네릭 매개변수의 `#[cfg]`는 그 bound·기본값 간선의 조건이다 — 필드의 `#[cfg]`와 같다. rustc는 리눅스에서
/// `WinOnly`·`WinA`를, windows에서 `UnixOnly`·`UnixA`를 쓰이지 않는다고 경고하는데, 매개변수 조건을 버리던 때는
/// `--target`이 어느 쪽도 내지 못했다(struct와 별칭 모두).
#[test]
fn generic_parameter_cfg_is_carried_onto_bound_edges() {
    let ws = Workspace::new(
        "paramcfg",
        &[
            ("Cargo.toml", &manifest("paramcfg")),
            (
                "src/main.rs",
                r#"
trait UnixOnly {}
trait WinOnly {}
trait UnixA {}
trait WinA {}
struct P<#[cfg(unix)] X: UnixOnly + ?Sized, #[cfg(windows)] X: WinOnly + ?Sized> { x: Box<X> }
#[allow(type_alias_bounds)]
type PA<#[cfg(unix)] X: UnixA + ?Sized, #[cfg(windows)] X: WinA + ?Sized> = Box<X>;
#[cfg(unix)]
type PX = dyn UnixOnly;
#[cfg(windows)]
type PX = dyn WinOnly;
#[cfg(unix)]
type AX = dyn UnixA;
#[cfg(windows)]
type AX = dyn WinA;
fn take(p: Option<&P<PX>>, a: Option<PA<AX>>) -> bool { p.is_none() && a.is_none() }
fn main() { let _ = take(None, None); }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to, cfg) in [
        ("paramcfg::P", "paramcfg::UnixOnly", "unix"),
        ("paramcfg::P", "paramcfg::WinOnly", "windows"),
        ("paramcfg::PA", "paramcfg::UnixA", "unix"),
        ("paramcfg::PA", "paramcfg::WinA", "windows"),
    ] {
        assert!(
            doc.edges.iter().any(|e| e.from == from
                && e.to == to
                && e.kind == EdgeKind::References
                && e.cfg.as_deref() == Some(cfg)),
            "missing {from} -> {to} under {cfg}"
        );
    }
    for (triple, unused) in [
        (
            "x86_64-unknown-linux-gnu",
            ["paramcfg::WinA", "paramcfg::WinOnly"],
        ),
        (
            "x86_64-pc-windows-msvc",
            ["paramcfg::UnixA", "paramcfg::UnixOnly"],
        ),
    ] {
        let target = doc.for_target(triple, &rustograph::cfgeval::Facts::from_triple(triple));
        let report = analysis::dead(&target).unwrap();
        assert_eq!(unreachable_ids(&report), unused, "{triple}");
    }
}

/// 하위 모듈의 제네릭 bound·기본값에서 그 모듈에 묶이지 않은 이름은 prelude의 것이다 — 크레이트 루트의 같은 이름
/// 아이템이 아니다. rustc는 루트의 `trait Iterator`·`trait Default`를 쓰이지 않는다고 경고하고, `retry`의
/// `Result<u8, std::io::Error>`(인자 둘)는 std의 `Result`다. 크레이트 루트로 넘어가던 때는 두 트레이트가 거짓으로 살아
/// 있었고, `Retry → Result` 간선이 거짓 module 순환 `crate ↔ retry`를 만들었다. 임포트·`crate::` 경로로 이름 붙인
/// 루트 아이템은 그대로 잇는다.
#[test]
fn generic_bounds_in_submodules_do_not_fall_back_to_crate_root_items() {
    let ws = Workspace::new(
        "rootfallback",
        &[
            ("Cargo.toml", &manifest("rootfallback")),
            (
                "src/main.rs",
                r#"
#[derive(Debug)]
pub struct Error;
pub type Result<T> = std::result::Result<T, Error>;
trait Iterator {}
trait Default {}
trait Local {}
impl Local for u8 {}
mod sub {
    pub struct S<I: Iterator, D: Default = u8> { pub i: I, pub d: D }
}
mod retry {
    pub struct Retry<F: FnMut() -> Result<u8, std::io::Error>> { pub f: F }
}
mod imported {
    use super::Local;
    pub struct U<T: Local> { pub t: T }
    pub struct V<T: crate::Local> { pub t: T }
}
fn top() -> Result<u8> {
    let r = retry::Retry { f: || -> std::result::Result<u8, std::io::Error> { Ok(1) } };
    let _ = r.f;
    Ok(1)
}
fn main() {
    let s = sub::S { i: std::iter::empty::<u8>(), d: 0u8 };
    let u = imported::U { t: 1u8 };
    let v = imported::V { t: 2u8 };
    let _ = (s.i, s.d, u.t, v.t, top());
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to) in [
        ("rootfallback::sub::S", "rootfallback::Iterator"),
        ("rootfallback::sub::S", "rootfallback::Default"),
        ("rootfallback::retry::Retry", "rootfallback::Result"),
    ] {
        assert!(
            !doc.edges.iter().any(|e| e.from == from && e.to == to),
            "{from} -> {to}"
        );
    }
    for from in ["rootfallback::imported::U", "rootfallback::imported::V"] {
        assert!(
            has_edge(&doc, from, "rootfallback::Local", EdgeKind::References),
            "missing {from} -> rootfallback::Local"
        );
    }
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        ["rootfallback::Default", "rootfallback::Iterator"]
    );
    let modules = source::load(ws.path(), &source::Options::default()).unwrap();
    assert!(analysis::cycles(&modules).cycles.is_empty());
}

/// 2015 판의 앞 `::` 경로(`T: ::Tr`, `T: ::m::MTr`, 별칭 `T: ::ATr`)는 크레이트 루트 경로다 — bound가 크레이트 루트로
/// 넘어가지 않게 한 뒤에도 그 판에서는 루트에서 찾는다. 경로 세그먼트가 앞 `::`를 버려 그것을 잃던 때는 rustc가 경고하지
/// 않는 세 트레이트를 `dead`가 냈다. 같은 이름의 `trait Tr`을 둔 하위 모듈의 `::Tr`도 루트의 것이다. 2018 판 이후의
/// `::dep::DTr`은 외부 크레이트라, 하위 모듈에서든 같은 이름 `mod dep` 옆에서든 그 모듈이 아니다. rustc는 하위 모듈의
/// `Tr`과 `mod dep`의 `DTr`만 쓰이지 않는다고 경고한다.
#[test]
fn edition_2015_leading_colon_bounds_resolve_from_the_crate_root() {
    let ws = Workspace::new(
        "leadcolon",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = ['app15', 'app18', 'dep']\nresolver = '2'\n",
            ),
            (
                "app15/Cargo.toml",
                "[package]\nname='app15'\nversion='0.1.0'\nedition='2015'\n",
            ),
            (
                "app15/src/main.rs",
                r#"
trait Tr {}
impl Tr for u8 {}
mod m { pub trait MTr {} impl MTr for u8 {} }
trait ATr {}
mod sub {
    pub struct S<T: ::Tr>(pub T);
    pub struct S2<T: ::m::MTr>(pub T);
    #[allow(type_alias_bounds)]
    pub type A<T: ::ATr> = Option<T>;
}
mod shadow {
    pub trait Tr {}
    pub struct Sh<T: ::Tr>(pub T);
}
fn main() {
    let _ = (sub::S(1u8), sub::S2(1u8), shadow::Sh(1u8));
    let _: sub::A<u8> = None;
}
"#,
            ),
            (
                "app18/Cargo.toml",
                "[package]\nname='app18'\nversion='0.1.0'\nedition='2021'\n\
                 [dependencies]\ndep = { path = '../dep' }\n",
            ),
            (
                "app18/src/main.rs",
                r#"
mod dep { pub trait DTr {} }
mod sub { pub struct S<T: ::dep::DTr>(pub T); }
struct R<T: ::dep::DTr>(T);
fn main() { let _ = (sub::S(1u8), R(1u8)); }
"#,
            ),
            (
                "dep/Cargo.toml",
                "[package]\nname='dep'\nversion='0.1.0'\nedition='2021'\n",
            ),
            ("dep/src/lib.rs", "pub trait DTr {}\nimpl<T> DTr for T {}\n"),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to) in [
        ("app15::sub::S", "app15::Tr"),
        ("app15::sub::S2", "app15::m::MTr"),
        ("app15::sub::A", "app15::ATr"),
        ("app15::shadow::Sh", "app15::Tr"),
        ("app18::sub::S", "dep::DTr"),
        ("app18::R", "dep::DTr"),
    ] {
        assert!(
            has_edge(&doc, from, to, EdgeKind::References),
            "missing {from} -> {to}"
        );
    }
    for (from, to) in [
        ("app15::shadow::Sh", "app15::shadow::Tr"),
        ("app18::sub::S", "app18::dep::DTr"),
        ("app18::R", "app18::dep::DTr"),
    ] {
        assert!(
            !doc.edges.iter().any(|e| e.from == from && e.to == to),
            "{from} -> {to}"
        );
    }
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        ["app15::shadow::Tr", "app18::dep::DTr"]
    );
}

/// 의존 크레이트를 타입 별칭으로만 쓰는 크레이트(`pub type Mine = Option<dep::Shared>;`)는 그 의존을 쓴다 —
/// 별칭 우변을 수확하지 않던 때는 `deps`가 `unused: app -> dep`을 냈다(`cargo check`는 그 의존 없이는
/// 컴파일되지 않는다). 별칭이 가리키는 의존 크레이트의 타입도 그 별칭에서 닿는다.
#[test]
fn type_alias_is_a_use_of_its_dependency() {
    let ws = Workspace::new(
        "alias-dep",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = ['dep', 'app']\nresolver = '2'\n",
            ),
            (
                "dep/Cargo.toml",
                "[package]\nname='dep'\nversion='0.1.0'\nedition='2021'\n",
            ),
            (
                "dep/src/lib.rs",
                "pub struct Thing;\npub struct Other;\npub type Shared = Thing;\n",
            ),
            (
                "app/Cargo.toml",
                "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n\
                 [dependencies]\ndep = { path = '../dep' }\n",
            ),
            (
                "app/src/main.rs",
                "mod types { pub type Mine = Option<dep::Shared>; }\n\
                 fn main() { let x: types::Mine = None; let _ = x.is_none(); }\n",
            ),
        ],
    );
    let deps = deps::report(ws.path()).unwrap();
    assert!(deps.unused.is_empty(), "{:?}", deps.unused);
    let report = analysis::dead(&symbols(ws.path())).unwrap();
    assert_not_reported(&report, &["dep::Shared", "dep::Thing"]);
    assert_reported(&report, &["dep::Other"]);
}

/// `deps`는 어느 빌드도 켜지 않는 조건(`#[cfg(any())]`·`#[cfg(not(all()))]`·`#[cfg(false)]`, 그런 `mod` 안) 아래의
/// 경로를 사용 증거로 쓰지 않는다 — rustc `-W unused-crate-dependencies`는 `never1`~`never4`를 경고한다. 그런 증거를
/// 쓰던 때는 그 의존이 limitation 없이 사라졌다. 하위 모듈 struct bound에서만 이름 붙인 `dep::Tr`(blanket impl)은
/// 쓰임이고(크레이트 루트로 넘어가지 않는 해석도 의존 크레이트는 찾는다), feature 조건은 평가하지 않아 `maybe`는 쓰인
/// 것으로 남는다.
#[test]
fn deps_ignore_uses_under_never_enabled_cfg() {
    let lib = "pub trait Tr {}\nimpl<T> Tr for T {}\npub struct S;\n";
    let package =
        |name: &str| format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n");
    let members = ["dep", "never1", "never2", "never3", "never4", "maybe"];
    let manifests: Vec<(String, String)> = members
        .iter()
        .flat_map(|m| {
            [
                (format!("{m}/Cargo.toml"), package(m)),
                (format!("{m}/src/lib.rs"), lib.to_string()),
            ]
        })
        .collect();
    let app_manifest = format!(
        "{}[features]\nnope = []\n[dependencies]\n{}",
        package("app"),
        members
            .iter()
            .map(|m| format!("{m} = {{ path = '../{m}' }}\n"))
            .collect::<String>()
    );
    let mut files: Vec<(&str, &str)> = manifests
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    files.push((
        "Cargo.toml",
        "[workspace]\nmembers = ['app', 'dep', 'never1', 'never2', 'never3', 'never4', 'maybe']\nresolver = '2'\n",
    ));
    files.push(("app/Cargo.toml", &app_manifest));
    files.push((
        "app/src/main.rs",
        r#"
mod bounds {
    pub struct B<T: dep::Tr> { pub t: T }
}
#[cfg(any())]
struct F1 { x: never1::S }
#[cfg(not(all()))]
type A2 = never2::S;
#[cfg(any())]
mod gone { pub fn f() -> never3::S { never3::S } }
#[cfg(false)]
struct F4(never4::S);
#[cfg(feature = "nope")]
fn h() -> maybe::S { maybe::S }
fn main() { let b = bounds::B { t: 1u8 }; let _ = b.t; }
"#,
    ));
    let ws = Workspace::new("never-deps", &files);
    let deps = deps::report(ws.path()).unwrap();
    let unused: Vec<&str> = deps.unused.iter().map(|u| u.dep.as_str()).collect();
    assert_eq!(unused, ["never1", "never2", "never3", "never4"]);
}

/// 링커·런타임이 부르는 진입점 속성 — Rust 2024의 `#[unsafe(no_mangle)]`, `cfg_attr` 안쪽의
/// `no_mangle`, `#[used]`·`#[no_mangle]`·`#[global_allocator]` static, impl 메서드의 `#[no_mangle]`.
/// 예제·통합 테스트·벤치 타깃은 수확하지 않는다는 사실도 limitation으로 센다.
#[test]
fn linker_entry_attributes_are_retention_roots() {
    let ws = Workspace::new(
        "roots",
        &[
            (
                "Cargo.toml",
                "[package]\nname='roots'\nversion='0.1.0'\nedition='2021'\n[workspace]\n[lib]\npath='src/lib.rs'\n[[bin]]\nname='roots'\npath='src/main.rs'\n",
            ),
            (
                "src/lib.rs",
                r#"
use std::alloc::{GlobalAlloc, Layout, System};
pub fn used_by_main() {}
fn helper_unsafe_mangle() {}
#[unsafe(no_mangle)]
pub extern "C" fn ffi_unsafe_mangle() { helper_unsafe_mangle(); }
fn helper_cfg_attr_mangle() {}
#[cfg_attr(all(), no_mangle)]
pub extern "C" fn ffi_cfg_attr_mangle() { helper_cfg_attr_mangle(); }
fn helper_unsafe_export() {}
#[unsafe(export_name = "renamed")]
pub extern "C" fn ffi_unsafe_export() { helper_unsafe_export(); }
fn used_target() {}
#[used]
static KEEP: fn() = used_target;
#[no_mangle]
pub static EXPORTED_STATIC: u32 = 5;
pub struct MyAlloc;
unsafe impl GlobalAlloc for MyAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { unsafe { System.alloc(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { unsafe { System.dealloc(p, l) } }
}
#[global_allocator]
static GLOBAL: MyAlloc = MyAlloc;
pub struct S;
fn helper_method_mangle() {}
impl S {
    #[no_mangle]
    pub extern "C" fn method_mangle() { helper_method_mangle(); }
}
fn truly_dead() {}
pub fn only_from_example() {}
"#,
            ),
            ("src/main.rs", "fn main() { roots::used_by_main(); }\n"),
            (
                "examples/demo.rs",
                "fn main() { roots::only_from_example(); }\n",
            ),
            ("tests/it.rs", "#[test]\nfn t() {}\n"),
            ("benches/b.rs", "fn main() {}\n"),
        ],
    );
    let doc = symbols(ws.path());
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(
        &report,
        &[
            "roots::ffi_unsafe_mangle",
            "roots::helper_unsafe_mangle",
            "roots::ffi_cfg_attr_mangle",
            "roots::helper_cfg_attr_mangle",
            "roots::ffi_unsafe_export",
            "roots::helper_unsafe_export",
            "roots::KEEP",
            "roots::used_target",
            "roots::EXPORTED_STATIC",
            "roots::GLOBAL",
            "roots::MyAlloc",
            "roots::S::method_mangle",
            "roots::helper_method_mangle",
        ],
    );
    assert_reported(&report, &["roots::truly_dead", "roots::only_from_example"]);
}

/// 예제·통합 테스트·벤치 타깃은 수확하지 않는다 — 그 타깃에서만 쓰는 lib 아이템은 `--tests`를 줘도
/// unreachable이므로, 수확하지 않은 타깃 수를 문서 limitation으로 센다. 그런 타깃이 없으면 조용하다.
#[test]
fn unharvested_targets_are_counted_as_a_limitation() {
    let ws = Workspace::new(
        "targets",
        &[
            ("Cargo.toml", &manifest("targets")),
            ("src/lib.rs", "pub fn only_from_example() {}\n"),
            (
                "examples/demo.rs",
                "fn main() { targets::only_from_example(); }\n",
            ),
            ("tests/it.rs", "#[test]\nfn t() {}\n"),
            ("benches/b.rs", "fn main() {}\n"),
        ],
    );
    let doc = symbols(ws.path());
    // 그 타깃 자신의 모듈도 그래프에 없다 — cycles·rules 출력에서 이 문구가 무엇을 못 봤는지 말한다.
    assert!(
        doc.limitations.iter().any(|l| l
            .starts_with("3 example/test/bench targets of workspace members are not harvested")
            && l.ends_with("their own modules are not checked by cycles or rules")),
        "{:?}",
        doc.limitations
    );
    let quiet = Workspace::new(
        "targets-quiet",
        &[
            ("Cargo.toml", &manifest("quiet")),
            ("src/lib.rs", "pub fn f() {}\n"),
        ],
    );
    let doc = symbols(quiet.path());
    assert!(
        !doc.limitations
            .iter()
            .any(|l| l.contains("targets of workspace members are not harvested")),
        "{:?}",
        doc.limitations
    );
}

/// 함수 본문 최상위의 아이템(중첩 `fn`, 지역 `impl`)과 `macro_rules!` 정의 본문의 경로도 간선이
/// 된다. 매크로 본문은 토큰이라 호출 위치를 모르니 추정(tentative) 간선이다.
#[test]
fn nested_items_and_macro_rules_bodies_are_visited() {
    let ws = Workspace::new(
        "nested",
        &[
            ("Cargo.toml", &manifest("nested")),
            (
                "src/main.rs",
                r#"
mod m;
macro_rules! call_helper {
    () => { $crate::m::macro_only_helper() };
}
fn helper_from_nested_fn() {}
fn helper_from_local_impl() {}
fn helper_from_local_macro() {}
fn main() {
    fn inner() { helper_from_nested_fn(); }
    inner();
    struct L;
    impl L { fn go(&self) { helper_from_local_impl(); } }
    L.go();
    macro_rules! local { () => { crate::helper_from_local_macro() }; }
    local!();
    call_helper!();
}
"#,
            ),
            ("src/m.rs", "pub fn macro_only_helper() {}\n"),
        ],
    );
    let doc = symbols(ws.path());
    let macro_edge = doc
        .edges
        .iter()
        .find(|e| e.from == "nested::call_helper" && e.to == "nested::m::macro_only_helper")
        .expect("macro_rules body path becomes an edge");
    assert!(macro_edge.tentative, "macro body edges are tentative");
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(
        &report,
        &[
            "nested::helper_from_nested_fn",
            "nested::helper_from_local_impl",
            "nested::helper_from_local_macro",
            "nested::m::macro_only_helper",
        ],
    );
}

/// UFCS `<T as Tr>::m(..)`와 `<T>::m(..)`는 self 타입이 적힌 정적 호출이다 — 트레이트 선언만이
/// 아니라 그 타입의 impl 메서드로 call 간선이 간다.
#[test]
fn qualified_self_calls_reach_the_impl_method() {
    let ws = Workspace::new(
        "ufcs",
        &[
            ("Cargo.toml", &manifest("ufcs")),
            (
                "src/main.rs",
                r#"
pub trait Shape { fn area(&self) -> u32; }
pub struct Square(pub u32);
impl Shape for Square {
    fn area(&self) -> u32 { only_from_area() }
}
fn only_from_area() -> u32 { 1 }
impl Square { fn side(&self) -> u32 { only_from_side() } }
fn only_from_side() -> u32 { 2 }
fn main() {
    let s = Square(2);
    let _ = <Square as Shape>::area(&s);
    let _ = <Square>::side(&s);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(has_edge(
        &doc,
        "ufcs::main",
        "ufcs::Square::<Shape>::area",
        EdgeKind::Call
    ));
    assert!(has_edge(
        &doc,
        "ufcs::main",
        "ufcs::Square::side",
        EdgeKind::Call
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(
        &report,
        &[
            "ufcs::Square::<Shape>::area",
            "ufcs::only_from_area",
            "ufcs::only_from_side",
        ],
    );
}

/// 연관 함수를 값으로 넘긴 경로(`.map(Item::new)`)는 그 메서드의 참조다 — 타입에만 잇던 때는 그렇게만
/// 쓰는 연관 함수가 unreachable이었다. 같은 이름 메서드가 없는 배리언트 경로는 타입 참조로 남는다.
#[test]
fn associated_functions_passed_as_values_are_references() {
    let ws = Workspace::new(
        "assoc-value",
        &[
            ("Cargo.toml", &manifest("assocvalue")),
            (
                "src/main.rs",
                r#"
pub struct Item(i32);
impl Item {
    fn new(n: i32) -> Item { Item(only_from_new(n)) }
    fn unused_assoc() {}
}
fn only_from_new(n: i32) -> i32 { n }
pub enum Mode { A }
fn main() {
    let items: Vec<Item> = (0..3).map(Item::new).collect();
    let _ = (items.len(), Mode::A);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(has_edge(
        &doc,
        "assocvalue::main",
        "assocvalue::Item::new",
        EdgeKind::References
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(
        &report,
        &[
            "assocvalue::Item::new",
            "assocvalue::only_from_new",
            "assocvalue::Mode",
        ],
    );
    assert_reported(&report, &["assocvalue::Item::unused_assoc"]);
}

/// 호출 경로 `Type::assoc()`·`Enum::Variant(..)`는 메서드(있으면)와 함께 타입 자체를 references로 잇는다 — rustc는
/// `S::m()`의 `S`를 struct의 사용으로, `E::V(1)`을 enum의 사용으로 본다(이 fixture의 `cargo check` 경고는 `Unused`와
/// 배리언트 필드뿐이다). 예전에는 메서드에만 잇거나(`S::m()`) 아무것도 잇지 않아(`E::V(1)`, derive가 만든
/// `D::default()`) 그렇게만 쓰는 타입이 unreachable이었다. 앞부분이 모듈이면(매크로가 만든 `gen::generated()`) 모듈로
/// 잇지 않는다. 미해석으로 세는 것은 그 하나다 — 타입으로 풀린 `E::V(1)`·`D::default()`는 값 경로 `E::W`처럼 세지
/// 않는다.
#[test]
fn associated_calls_and_tuple_variants_reference_their_type() {
    let ws = Workspace::new(
        "assoc-call",
        &[
            ("Cargo.toml", &manifest("assoccall")),
            (
                "src/main.rs",
                r#"
mod imp {
    pub struct S;
    impl S { pub fn m() -> u8 { 1 } }
    pub enum E { V(u8) }
    #[derive(Default)]
    pub struct D;
    pub struct Unused;
}
mod gen {
    macro_rules! make { () => { pub fn generated() {} }; }
    make!();
}
struct Local;
impl Local { fn make() -> u8 { 4 } }
fn main() {
    let _ = imp::S::m();
    let _ = imp::E::V(1);
    let _ = Local::make();
    let _ = imp::D::default();
    gen::generated();
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for ty in ["imp::S", "imp::E", "imp::D", "Local"] {
        assert!(
            has_edge(
                &doc,
                "assoccall::main",
                &format!("assoccall::{ty}"),
                EdgeKind::References
            ),
            "main must reference {ty}"
        );
    }
    assert!(has_edge(
        &doc,
        "assoccall::main",
        "assoccall::imp::S::m",
        EdgeKind::Call
    ));
    assert!(!doc
        .edges
        .iter()
        .any(|e| e.from == "assoccall::main" && e.to == "assoccall::gen"));
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(
        &report,
        &[
            "assoccall::imp::S",
            "assoccall::imp::E",
            "assoccall::imp::D",
            "assoccall::Local",
        ],
    );
    assert_reported(&report, &["assoccall::imp::Unused"]);
    assert!(
        doc.limitations
            .iter()
            .any(|l| l.starts_with("1 path references could not be resolved")),
        "{:?}",
        doc.limitations
    );
}

/// 경로 앞부분(`process::exit`의 `process`)은 타입 이름공간 아이템이나 모듈일 때만 잇는다 — 타입 이름공간에 묶인 것이
/// 없을 때(`use std::process;`는 그래프 밖) 해석이 다른 이름공간으로 넘어가 같은 이름의 로컬 `fn process`·`fn fmt`를
/// 잡았고, 호출(`process::exit(1)`)·값(`let exit = process::exit;`) 모두 그 fn으로 확정 간선을 냈다. rustc는 셋을
/// 미사용으로 경고한다(이 fixture의 `cargo check` 경고는 `process`·`helper`·`fmt`).
#[test]
fn path_prefix_never_resolves_to_a_same_named_fn() {
    let ws = Workspace::new(
        "prefix-fn",
        &[
            ("Cargo.toml", &manifest("prefixfn")),
            (
                "src/main.rs",
                r#"
use std::process;
use std::fmt;
fn process() -> u8 { helper() }
fn helper() -> u8 { 1 }
fn fmt() -> u8 { 2 }
fn main() {
    let _ = fmt::format(format_args!("x"));
    let exit: fn(i32) -> ! = process::exit;
    if std::env::args().count() > 99 { process::exit(1); }
    if std::env::args().count() > 100 { exit(1) }
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(!doc
        .edges
        .iter()
        .any(|e| e.from == "prefixfn::main"
            && (e.to == "prefixfn::process" || e.to == "prefixfn::fmt")));
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        ["prefixfn::fmt", "prefixfn::helper", "prefixfn::process"]
    );
}

/// 모듈 앞부분의 호출(`m::gen()` — 매크로가 만든 함수)은 `m` 안 아무 타입의 같은 이름 메서드(`m::S::gen`)를 부를 수
/// 없고, 원시 타입 경로(`u32::MAX`)는 같은 이름의 로컬 `fn u32`가 아니다. 예전에는 둘 다 확정 간선이라 rustc가
/// 경고하는 `S::gen`·`u32`가 살아 있었다(이 fixture의 `cargo check` 경고는 `u32`·`S`·`gen`).
#[test]
fn module_and_primitive_prefixes_pick_no_same_named_candidates() {
    let ws = Workspace::new(
        "prefix-module",
        &[
            ("Cargo.toml", &manifest("modprefix")),
            (
                "src/main.rs",
                r#"
mod m {
    pub struct S;
    impl S { pub fn gen() -> u8 { 1 } }
    macro_rules! make { () => { pub fn gen() -> u8 { 2 } }; }
    make!();
}
fn u32() -> u8 { 3 }
fn main() {
    let _ = m::gen();
    let _ = u32::MAX;
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(!doc.edges.iter().any(|e| e.from == "modprefix::main"
        && (e.to == "modprefix::m::S::gen" || e.to == "modprefix::u32")));
    let report = analysis::dead(&doc).unwrap();
    assert_reported(
        &report,
        &["modprefix::m::S", "modprefix::m::S::gen", "modprefix::u32"],
    );
}

/// 같은 이름의 재노출이 있는 모듈의 `env::var(..)`(`use std::env;` 옆 `pub use crate::a::env;`)는 재노출된 fn이 아니다 —
/// 그 fn이 이 모듈 함수를 부르면 거짓 심볼 순환이 되어 `cycles --level symbol --strict`가 실패했다(rustc 경고 없음).
#[test]
fn path_prefix_through_a_same_named_reexport_makes_no_cycle() {
    let ws = Workspace::new(
        "prefix-cycle",
        &[
            ("Cargo.toml", &manifest("prefixcycle")),
            (
                "src/main.rs",
                r#"
mod a {
    pub fn env() -> String { crate::b::get() }
}
mod b {
    use std::env;
    pub use crate::a::env;
    pub fn get() -> String { env::var("HOME").unwrap_or_default() }
}
fn main() { let _ = b::env(); }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(!has_edge(
        &doc,
        "prefixcycle::b::get",
        "prefixcycle::a::env",
        EdgeKind::References
    ));
    assert!(analysis::cycles(&doc).cycles.is_empty());
    assert!(analysis::dead(&doc).unwrap().findings.is_empty());
}

/// 파일이 없는 `mod gone;`(지운 파일·빌드 스크립트가 만드는 파일)의 이름은 아이템 표에 있지만 정점이 없다 — 경로
/// 앞부분이 거기 닿아도(`crate::gone::removed()`, `crate::gone::OTHER`) 간선을 두지 않고 미해석으로 센다. 예전에는
/// 호출(이 브랜치의 앞 커밋)과 값 경로(main부터)가 그 유령 경로로 references 간선을 냈다. rustc는 이 코드를 컴파일하지
/// 않지만(E0583) change-impact의 작업 트리처럼 파일을 지운 상태를 수확한다.
#[test]
fn missing_module_files_get_no_prefix_edges() {
    let ws = Workspace::new(
        "prefix-missing-mod",
        &[
            (
                "Cargo.toml",
                "[package]\nname='gonemod'\nversion='0.1.0'\nedition='2021'\n[lib]\npath='src/lib.rs'\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "pub mod gone;\npub fn caller() -> u8 { crate::gone::removed(); crate::gone::OTHER }\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    let ids: std::collections::BTreeSet<&str> =
        doc.vertices.iter().map(|v| v.id.as_str()).collect();
    assert!(!ids.contains("gonemod::gone"));
    for e in &doc.edges {
        assert!(
            ids.contains(e.to.as_str()),
            "edge to a missing vertex: {e:?}"
        );
    }
    assert!(
        doc.limitations
            .iter()
            .any(|l| l.starts_with("2 path references could not be resolved")),
        "{:?}",
        doc.limitations
    );
}

/// 타입 상대 호출의 미해석 셈은 진실해야 한다 — 앞부분이 타입으로 풀려도 같은 이름의 워크스페이스 메서드가 있는데 그
/// 타입 아래에서 닿지 못하면(트레이트 기본 메서드를 타입으로 부른 `c::S::d()`, 타입 별칭을 거친 `a::A::new()`) 이은 것이
/// 없는 워크스페이스 대상이라 센다. 이 fixture는 `cargo check` 경고가 없는데 `dead`는 `c::Tr::d`·`a::S::new`를 낸다 —
/// 셈이 없으면 그 거짓 dead가 아무 경고 없이 나왔다.
#[test]
fn type_relative_calls_missing_a_workspace_method_are_counted() {
    let ws = Workspace::new(
        "prefix-count",
        &[
            ("Cargo.toml", &manifest("prefixcount")),
            (
                "src/main.rs",
                r#"
mod c {
    pub trait Tr { fn d() -> u8 where Self: Sized { 0 } }
    pub struct S;
    impl Tr for S {}
}
mod a {
    pub struct S;
    impl S { pub fn new() -> S { S } }
    pub type A = S;
}
fn main() { use c::Tr as _; let _ = c::S::d(); let _ = a::A::new(); }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(
        doc.limitations
            .iter()
            .any(|l| l.starts_with("2 path references could not be resolved")),
        "{:?}",
        doc.limitations
    );
}

/// 호출이 아닌 모듈 앞부분 경로(`let f = m::gen;` — 매크로가 만든 함수)도 `m` 안 타입의 같은 이름 메서드(`m::S::gen`)가
/// 아니다 — 예전에는 그 메서드로 확정 간선이 붙어 rustc가 경고하는 `S::gen`이 살아 있고, 그 메서드가 부르는 `back`과
/// 거짓 심볼 순환 `back -> m::S::gen`이 생겼다(`cargo check` 경고는 `S`·`gen`). 호출처럼 미해석으로 센다.
#[test]
fn module_prefix_value_paths_pick_no_same_named_methods() {
    let ws = Workspace::new(
        "prefix-value-module",
        &[
            ("Cargo.toml", &manifest("valuemodule")),
            (
                "src/main.rs",
                r#"
macro_rules! gen_fn { () => { pub fn gen() -> u8 { 0 } } }
mod m {
    pub struct S;
    impl S { pub fn gen() -> u8 { crate::back() } }
    gen_fn!();
}
fn back() -> u8 { let f = m::gen; f() }
fn main() { let _ = m::gen(); back(); }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(!doc
        .edges
        .iter()
        .any(|e| e.from == "valuemodule::back" && e.to == "valuemodule::m::S::gen"));
    assert!(analysis::cycles(&doc).cycles.is_empty());
    assert_reported(
        &analysis::dead(&doc).unwrap(),
        &["valuemodule::m::S", "valuemodule::m::S::gen"],
    );
    assert!(
        doc.limitations
            .iter()
            .any(|l| l.starts_with("2 path references could not be resolved")),
        "{:?}",
        doc.limitations
    );
}

/// 파일을 찾지 못해 싣지 않은 `mod` 선언(`#[cfg_attr(unix, path = ..)] mod backend;` — 수확은 `cfg_attr` 안의 `path`를 따르지
/// 않는다, `#[cfg(any())] mod missing;`)은 limitation으로 세고, 그리로 가는 `uses` 간선(정점 없는 경로)을 내지 않는다.
/// 예전에는 셈 없이 조용했고 `#[cfg]`를 단 선언은 "modules behind #[cfg] were included"로 실린 것처럼 셌다.
#[test]
fn unloaded_mod_declarations_are_counted_and_get_no_edges() {
    let ws = Workspace::new(
        "unloaded-mods",
        &[
            ("Cargo.toml", &manifest("unloaded")),
            (
                "src/main.rs",
                r#"
#[cfg_attr(unix, path = "imp_unix.rs")]
mod backend;
#[cfg(any())] mod missing;
mod user {
    use crate::backend;
    use crate::backend::Thing;
    pub fn f() -> u8 { let _ = Thing; backend::g() + backend::Thing::k() }
}
fn main() { user::f(); }
"#,
            ),
            (
                "src/imp_unix.rs",
                "pub fn g() -> u8 { 1 }\npub struct Thing;\nimpl Thing { pub fn k() -> u8 { 2 } }\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    let ids: std::collections::BTreeSet<&str> =
        doc.vertices.iter().map(|v| v.id.as_str()).collect();
    for e in &doc.edges {
        assert!(
            ids.contains(e.from.as_str()) && ids.contains(e.to.as_str()),
            "edge to a missing vertex: {e:?}"
        );
    }
    assert!(
        doc.limitations.iter().any(|l| l
            .starts_with("2 mod declarations were not loaded because their file was not found")),
        "{:?}",
        doc.limitations
    );
    assert!(!doc
        .limitations
        .iter()
        .any(|l| l.contains("modules behind #[cfg] were included")));
}

/// 이름 없는 상수(`const _: () = assert!(..);`)는 보존 루트다 — 컴파일러가 늘 평가하고 rustc는 그것도 그 초기식이
/// 쓰는 아이템도 미사용으로 경고하지 않는다(이 fixture의 `cargo check` 경고는 `never` 하나다). 예전에는 상수 셋과
/// 그 안에서만 쓰는 `only_in_anon`·`Marker`·`Check`·`inner::deep`이 unreachable이었다. 같은 모듈의 둘은 소스
/// 인스턴스 ID로 따로 루트다.
#[test]
fn anonymous_consts_are_retention_roots() {
    let ws = Workspace::new(
        "anon-const",
        &[
            ("Cargo.toml", &manifest("anonconst")),
            (
                "src/main.rs",
                r#"
const fn only_in_anon() -> bool { true }
const _: () = assert!(only_in_anon());
struct Marker;
trait Check { const OK: bool; }
impl Check for Marker { const OK: bool = true; }
const _: () = { assert!(<Marker as Check>::OK); };
mod inner {
    pub const fn deep() -> usize { 3 }
    const _: usize = deep();
}
const fn never() -> bool { false }
fn main() {}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    let anonymous: Vec<&String> = doc.roots.iter().filter(|r| r.ends_with("::_")).collect();
    assert_eq!(anonymous.len(), 3, "{:?}", doc.roots);
    assert!(doc.roots.iter().any(|r| r == "anonconst::inner::_"));
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(unreachable_ids(&report), ["anonconst::never"]);
    assert!(!doc
        .limitations
        .iter()
        .any(|l| l.contains("retention roots contain nested items")));
}

/// 테스트 빌드에만 있는 이름 없는 상수(`#[cfg(test)] const _`, `#[cfg(test)] mod tests` 안의 것)는 `#[test]` 함수처럼
/// `--tests`일 때만 보존 루트다 — 테스트가 아닌 빌드에는 그 상수가 없어 rustc도 그 안에서만 쓰는 `only_test`·
/// `helper_for_mod`를 미사용으로 경고한다(`cargo check`는 경고, `cargo check --tests`는 경고 없음).
#[test]
fn test_only_anonymous_consts_are_roots_only_with_tests() {
    let ws = Workspace::new(
        "anon-const-test",
        &[
            ("Cargo.toml", &manifest("anontest")),
            (
                "src/main.rs",
                r#"
const fn only_test() -> bool { true }
#[cfg(test)]
const _: () = assert!(only_test());
const fn helper_for_mod() -> bool { true }
#[cfg(test)]
mod tests {
    const _: () = assert!(super::helper_for_mod());
}
fn main() {}
"#,
            ),
        ],
    );
    let load = |tests: bool| {
        source::load(
            ws.path(),
            &source::Options {
                symbol_level: true,
                tests,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let without = analysis::dead(&load(false)).unwrap();
    assert_reported(
        &without,
        &[
            "anontest::only_test",
            "anontest::helper_for_mod",
            "anontest::tests::_",
        ],
    );
    let with = load(true);
    assert!(with.roots.iter().any(|r| r == "anontest::tests::_"));
    assert!(analysis::dead(&with).unwrap().findings.is_empty());
}

/// 중첩 아이템을 품은 `const _` 루트는 limitation으로 센다 — 블록 안 아이템에는 정점이 없어 그 간선을 상수가 소유하니,
/// rustc가 다섯 모두 미사용으로 경고하는 이 fixture에서도(`nested_unused`·`only_in_unused_nested`·`Hidden`·`go`·
/// `helper`) 닿은 것으로 남는다. 간선을 떼지 않는 것은 상수 초기식이 부르는 중첩 `const fn`(`check()`)은 실제로 쓰여
/// rustc가 `helper`를 경고하지 않기 때문이다. 중첩 아이템이 없는 상수는 세지 않는다.
#[test]
fn anonymous_const_roots_with_nested_items_are_counted() {
    let ws = Workspace::new(
        "anon-const-nested",
        &[
            ("Cargo.toml", &manifest("anonnested")),
            (
                "src/main.rs",
                r#"
fn only_in_unused_nested() -> u8 { 1 }
const _: () = {
    fn nested_unused() -> u8 { only_in_unused_nested() }
};
mod m {
    pub fn helper() -> u8 { 2 }
    const _: () = {
        struct Hidden;
        impl Hidden { fn go() -> u8 { super::m::helper() } }
    };
}
const fn checked() -> bool { true }
const _: () = assert!(checked());
fn main() {}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(
        doc.limitations
            .iter()
            .any(|l| l
                .starts_with("2 `const _` retention roots contain nested items (fn, impl, ...)")),
        "{:?}",
        doc.limitations
    );
}

/// 루트가 이름 없는 상수뿐인 lib은 여전히 루트 없는 크레이트다 — 정적 단언은 공개 API의 호출자가 아니라
/// `--retain-public`을 알리는 limitation이 그대로 남아야 한다(상수가 쓰는 `size`는 닿는다).
#[test]
fn anonymous_const_roots_keep_the_rootless_library_limitation() {
    let ws = Workspace::new(
        "anon-const-lib",
        &[
            (
                "Cargo.toml",
                "[package]\nname='anonlib'\nversion='0.1.0'\nedition='2021'\n[lib]\npath='src/lib.rs'\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "pub fn api() {}\npub const fn size() -> usize { 8 }\nconst _: () = assert!(size() == 8);\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(unreachable_ids(&report), ["anonlib::api"]);
    assert!(
        report.limitations.iter().any(|l| l.starts_with(
            "1 unreachable symbols are exported items of crates with no retention root (anonlib)"
        )),
        "{:?}",
        report.limitations
    );
}

/// 워크스페이스 밖 타입의 impl이 재정의하지 않은 기본 메서드도 그 트레이트의 사용 증거다 — `impl T1 for u8 {}`
/// 옆의 `1u8.t1()`은 기본 메서드 `T1::t1`에만 닿는데, 예전에는 거기서 트레이트로 가는 간선이 없어 `T1`이
/// unreachable이었다(rustc는 쓰인 트레이트 아이템의 트레이트를 쓰인 것으로 본다). rustc가 경고하는 것 — 부르지 않는
/// 트레이트 `T2`, 부르지 않는 선언 `T3::t3` — 은 그대로 낸다(이 fixture의 `cargo check` 경고와 같다).
#[test]
fn foreign_impl_default_methods_keep_their_trait_reachable() {
    let ws = Workspace::new(
        "foreign-default",
        &[
            ("Cargo.toml", &manifest("foreigndefault")),
            (
                "src/main.rs",
                r#"
mod ext {
    pub trait T1 { fn t1(&self) -> u8 { 1 } }
    impl T1 for u8 {}
    pub trait T2 { fn t2(&self) -> u8 { 2 } }
    impl T2 for u8 {}
    pub trait T3 {
        fn t3(&self) -> u8;
        fn t3_default(&self) -> u8 { only_from_default() }
    }
    impl T3 for u8 { fn t3(&self) -> u8 { 3 } }
    fn only_from_default() -> u8 { 4 }
}
use ext::T1 as _;
use ext::T3 as _;
fn main() {
    let _ = 1u8.t1();
    let _ = 1u8.t3_default();
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(has_edge(
        &doc,
        "foreigndefault::ext::T1::t1",
        "foreigndefault::ext::T1",
        EdgeKind::References
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        [
            "foreigndefault::ext::T2",
            "foreigndefault::ext::T2::t2",
            "foreigndefault::ext::T3::t3",
        ]
    );
}

/// 표현식 목록으로 파싱되지 않는 매크로 인자(`json!({"k": f()})` 같은 독자 문법)의 이름은 아이템으로
/// 해석되면 추정 간선이 된다 — 예전에는 그 안에서만 쓰는 함수·상수가 unreachable이었다. 지역 묶음과
/// 같은 이름은 아이템으로 읽지 않는다.
#[test]
fn unparsed_macro_arguments_keep_tentative_references() {
    let ws = Workspace::new(
        "macro-tokens",
        &[
            ("Cargo.toml", &manifest("macrotokens")),
            (
                "src/main.rs",
                r#"
macro_rules! object { ({ $($k:literal : $v:expr),* }) => { vec![$(($k, $v)),*] }; }
const BASE: &str = "root";
fn tool_list() -> &'static str { "tools" }
fn shadowed() -> &'static str { "item" }
fn main() {
    let shadowed = "local";
    let pairs = object!({ "tools": tool_list(), "base": BASE, "s": shadowed });
    let _ = pairs;
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    let edge = doc
        .edges
        .iter()
        .find(|e| e.from == "macrotokens::main" && e.to == "macrotokens::tool_list")
        .expect("name inside unparsed macro arguments becomes an edge");
    assert!(edge.tentative);
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(&report, &["macrotokens::tool_list", "macrotokens::BASE"]);
    assert_reported(&report, &["macrotokens::shadowed"]);
}

/// `from`에서 `to`로 가는 간선이 확정(tentative 아님)인가.
fn has_firm_edge(doc: &Document, from: &str, to: &str, kind: EdgeKind) -> bool {
    doc.edges
        .iter()
        .any(|e| e.from == from && e.to == to && e.kind == kind && !e.tentative)
}

/// 워크스페이스 트레이트를 워크스페이스 밖 타입에 구현한 impl 본문의 확정 의존은 impl이 선언된
/// 모듈에서 나간다 — 트레이트 선언 메서드는 그 본문으로 가는 추정 간선만 가져 도달성에만 쓰인다.
/// 선언 메서드가 확정 간선을 가지면 트레이트 모듈에서 impl 모듈로 가는 거짓 의존이 생겨 레이어
/// 규칙 위반과 모듈 순환으로 보였다.
#[test]
fn foreign_impl_body_dependencies_leave_from_the_impl_module() {
    let ws = Workspace::new(
        "foreignowner",
        &[
            ("Cargo.toml", &manifest("foreignowner")),
            (
                "src/main.rs",
                "mod core;\nmod adapters;\nfn main() { println!(\"{}\", core::show(&String::new())); }\n",
            ),
            (
                "src/core.rs",
                "pub trait Render { fn render(&self) -> String; }\npub fn show<R: Render>(r: &R) -> String { r.render() }\n",
            ),
            (
                "src/adapters.rs",
                "use crate::core::Render;\npub fn wrap(s: &str) -> String { format!(\"[{s}]\") }\nimpl Render for String { fn render(&self) -> String { wrap(self) } }\n",
            ),
            (
                ".rustograph.yml",
                "components:\n  core: [\"foreignowner::core/**\"]\n  adapters: [\"foreignowner::adapters/**\"]\ndeps:\n  core: []\n  adapters: [core]\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(has_firm_edge(
        &doc,
        "foreignowner::adapters",
        "foreignowner::adapters::wrap",
        EdgeKind::Call
    ));
    assert!(has_edge(
        &doc,
        "foreignowner::core::Render::render",
        "foreignowner::adapters::wrap",
        EdgeKind::Call
    ));
    assert!(!has_firm_edge(
        &doc,
        "foreignowner::core::Render::render",
        "foreignowner::adapters::wrap",
        EdgeKind::Call
    ));
    let cfg = rustograph::config::load(ws.path()).unwrap().unwrap();
    let rules = rustograph::rules::check(&doc, &cfg);
    assert!(
        rules.violations.is_empty(),
        "{:?}",
        rules
            .violations
            .iter()
            .map(|v| format!("{} -> {}", v.from, v.to))
            .collect::<Vec<_>>()
    );
    let modules = doc.view(rustograph::graph::Level::Module).unwrap();
    let module_cycles = analysis::cycles(&modules);
    assert!(
        module_cycles.cycles.is_empty(),
        "{:?}",
        module_cycles
            .cycles
            .iter()
            .map(|c| c.members.clone())
            .collect::<Vec<_>>()
    );
    // 도달성은 그대로다 — 트레이트 메서드를 부르는 곳에서 본문의 호출이 닿는다.
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(&report, &["foreignowner::adapters::wrap"]);
}

/// 밖 타입 impl 본문이 부르는 함수가 다시 그 트레이트 메서드를 부르면, 확정 호출만으로는 순환이
/// 아니다 — 선언 메서드에서 본문으로 가는 간선이 추정이라 심볼 순환 증거가 못 된다.
#[test]
fn foreign_impl_body_does_not_close_a_symbol_cycle_through_the_trait_method() {
    let ws = Workspace::new(
        "foreignsymcyc",
        &[
            ("Cargo.toml", &manifest("foreignsymcyc")),
            (
                "src/main.rs",
                "pub trait Render { fn render(&self) -> String; }\npub struct Local;\nimpl Render for Local { fn render(&self) -> String { \"l\".into() } }\nimpl Render for String { fn render(&self) -> String { wrap(self) } }\npub fn wrap(s: &str) -> String { Render::render(&Local) + s }\nfn main() { println!(\"{}\", wrap(\"x\")); }\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    let cycles = analysis::cycles(&doc);
    assert!(
        cycles.cycles.is_empty(),
        "{:?}",
        cycles
            .cycles
            .iter()
            .map(|c| c.members.clone())
            .collect::<Vec<_>>()
    );
}

/// 크레이트 경계를 넘어도 같다 — 트레이트 크레이트가 impl 크레이트에 의존하는 것처럼 보이면
/// Cargo가 금지하는 크레이트 순환이 보고됐다.
#[test]
fn foreign_impl_body_does_not_make_a_crate_cycle() {
    let ws = Workspace::new(
        "foreigncrates",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers=['core','adapters','helper']\nresolver='2'\n",
            ),
            (
                "helper/Cargo.toml",
                "[package]\nname='helper'\nversion='0.1.0'\nedition='2021'\n",
            ),
            (
                "helper/src/lib.rs",
                "pub fn wrap(s: &str) -> String { s.to_string() }\n",
            ),
            (
                "core/Cargo.toml",
                "[package]\nname='core_t'\nversion='0.1.0'\nedition='2021'\n",
            ),
            (
                "core/src/lib.rs",
                "pub trait Render { fn render(&self) -> String; }\npub fn show<R: Render>(r: &R) -> String { r.render() }\n",
            ),
            (
                "adapters/Cargo.toml",
                "[package]\nname='adapters'\nversion='0.1.0'\nedition='2021'\n[dependencies]\ncore_t={path='../core'}\nhelper={path='../helper'}\n",
            ),
            (
                "adapters/src/lib.rs",
                "use core_t::Render;\npub fn local_wrap(s: &str) -> String { s.to_string() }\nimpl Render for String {\n    fn render(&self) -> String { helper::wrap(&local_wrap(self)) }\n}\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    let crates = doc.view(rustograph::graph::Level::Crate).unwrap();
    let cycles = analysis::cycles(&crates);
    assert!(
        cycles.cycles.is_empty(),
        "{:?}",
        cycles
            .cycles
            .iter()
            .map(|c| c.members.clone())
            .collect::<Vec<_>>()
    );
}

/// derive·attribute 매크로는 함수 이름이 아니라 등록한 이름으로 쓰인다 — `#[derive(pm::Hello)]`나
/// `use pm::Hello; #[derive(Hello)]`가 그 크레이트를 쓰는 증거다. proc-macro 크레이트를 수확하면서
/// 이 이름을 잃으면 deps가 실제로 쓰는 의존을 unused로 보고했다.
#[test]
fn derive_names_count_as_uses_of_a_proc_macro_crate() {
    let ws = Workspace::new(
        "pmderive",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers=['app','pm','app2','app3']\nresolver='2'\n",
            ),
            (
                "pm/Cargo.toml",
                "[package]\nname='pm-derive'\nversion='0.1.0'\nedition='2021'\n[lib]\nproc-macro=true\n",
            ),
            (
                "pm/src/lib.rs",
                "extern crate proc_macro;\nuse proc_macro::TokenStream;\n#[proc_macro_derive(Hello, attributes(hello))]\npub fn hello_impl(_i: TokenStream) -> TokenStream { helper(); TokenStream::new() }\nfn helper() {}\n#[proc_macro_attribute]\npub fn traced(_a: TokenStream, i: TokenStream) -> TokenStream { i }\n",
            ),
            (
                "app/Cargo.toml",
                "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n[dependencies]\npm-derive={path='../pm'}\n",
            ),
            ("app/src/lib.rs", "#[derive(pm_derive::Hello)]\npub struct S;\n"),
            (
                "app2/Cargo.toml",
                "[package]\nname='app2'\nversion='0.1.0'\nedition='2021'\n[dependencies]\npm-derive={path='../pm'}\n",
            ),
            (
                "app2/src/lib.rs",
                "use pm_derive::Hello;\n#[derive(Hello)]\npub struct S;\n",
            ),
            (
                "app3/Cargo.toml",
                "[package]\nname='app3'\nversion='0.1.0'\nedition='2021'\n[dependencies]\npm-derive={path='../pm'}\n",
            ),
            (
                "app3/src/lib.rs",
                "#[pm_derive::traced]\npub fn f() {}\n",
            ),
        ],
    );
    let deps = deps::report(ws.path()).unwrap();
    let unused: Vec<String> = deps
        .unused
        .iter()
        .map(|u| format!("{} -> {}", u.package, u.dep))
        .collect();
    assert!(
        !unused
            .iter()
            .any(|u| u.ends_with("-> pm_derive") || u.ends_with("-> pm-derive")),
        "used proc-macro dependency reported unused: {unused:?}"
    );
}

/// derive 속성 자리의 경로는 매크로 이름공간이다 — 다른 크레이트의 `#[derive(pm_derive::Hello)]`는 proc-macro
/// 크레이트에 같은 이름의 비공개 `struct Hello`가 있어도 `#[proc_macro_derive(Hello)]` 함수를 가리킨다(proc-macro
/// 크레이트는 매크로 말고는 내보낼 수 없어 그 struct는 밖에서 보이지도 않는다). 이전에는 로컬 아이템을 먼저 보는
/// 해석이 struct로 이어 derive 함수 대신 struct에 거짓 사용 간선을 달았다. 크레이트 안의 `Hello { .. }`·`-> Hello`는
/// 타입 이름공간이라 그대로 struct다. 그 struct는 `app`에서 보이지 않으니 추정 간선으로도 남기지 않는다(아래
/// `derive_path_keeps_the_same_named_trait_as_a_tentative_edge`와 다른 점). (cargo check 통과 — 미사용 경고 없음)
#[test]
fn derive_attribute_paths_resolve_in_the_macro_namespace() {
    let ws = Workspace::new(
        "pmderivens",
        &[
            ("Cargo.toml", "[workspace]\nmembers=['app','pm']\nresolver='2'\n"),
            (
                "pm/Cargo.toml",
                "[package]\nname='pm-derive'\nversion='0.1.0'\nedition='2021'\n[lib]\nproc-macro=true\n",
            ),
            (
                "pm/src/lib.rs",
                "extern crate proc_macro;\nuse proc_macro::TokenStream;\nstruct Hello { n: u8 }\nfn make() -> Hello { Hello { n: 0 } }\n#[proc_macro_derive(Hello)]\npub fn hello_impl(_i: TokenStream) -> TokenStream { let h = make(); let _ = h.n; TokenStream::new() }\n",
            ),
            (
                "app/Cargo.toml",
                "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n[dependencies]\npm-derive={path='../pm'}\n",
            ),
            ("app/src/lib.rs", "#[derive(pm_derive::Hello)]\npub struct S;\n"),
        ],
    );
    let doc = symbols(ws.path());
    assert!(has_edge(
        &doc,
        "app::S",
        "pm_derive::hello_impl",
        EdgeKind::References
    ));
    assert!(
        !doc.edges
            .iter()
            .any(|e| e.from == "app::S" && e.to == "pm_derive::Hello"),
        "derive path linked to the private struct"
    );
    // 크레이트 안의 구조체 리터럴과 반환 타입은 타입 이름공간 — struct다.
    assert!(has_edge(
        &doc,
        "pm_derive::make",
        "pm_derive::Hello",
        EdgeKind::References
    ));
    assert!(has_edge(
        &doc,
        "pm_derive::make",
        "pm_derive::Hello",
        EdgeKind::Signature
    ));
}

/// `mylib`이 trait `Hello`와 같은 워크스페이스 proc-macro의 derive `Hello`를 함께 내보내면(`pub use
/// mylib_derive::Hello`) `#[derive(mylib::Hello)]`의 확정 간선은 매크로 이름공간의 derive 함수이고, 같은 이름의
/// trait은 추정 간선으로 남는다 — derive 매크로는 대개 그 trait을 구현하는 코드를 만들고(`impl ::mylib::Hello for
/// S`) 그 펼침은 구문 분석에 보이지 않는다. 이름공간을 나누기 전에는 이 경로가 trait으로 갔으므로, 추정 간선이
/// 없으면 trait이 새로 unreachable로 나온다(보존이 좁아진다). trait이 하위 모듈에 있고 재노출 순서가 반대여도 같다.
/// 확정 간선이 아니라 cycles·rules에는 들어가지 않는다. (cargo check 통과)
#[test]
fn derive_path_keeps_the_same_named_trait_as_a_tentative_edge() {
    let derive = "extern crate proc_macro;\nuse proc_macro::TokenStream;\n\
                  #[proc_macro_derive(Hello)]\npub fn derive_hello(_i: TokenStream) -> TokenStream {\n    \
                  \"impl ::mylib::Hello for S {}\".parse().unwrap()\n}\n";
    let trait_def = "pub trait Hello { fn hello(&self) -> &'static str { \"hi\" } }\n";
    let flat = format!("{trait_def}pub use mylib_derive::Hello;\n");
    let nested = format!(
        "mod hello {{\n{trait_def}}}\npub use mylib_derive::Hello;\npub use crate::hello::Hello;\n"
    );
    for (tag, lib, trait_id) in [
        ("derivetrait", flat.as_str(), "mylib::Hello"),
        ("derivetraitnested", nested.as_str(), "mylib::hello::Hello"),
    ] {
        let ws = Workspace::new(
            tag,
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nmembers=['mylib','mylib_derive','app']\nresolver='2'\n",
                ),
                (
                    "mylib_derive/Cargo.toml",
                    "[package]\nname='mylib_derive'\nversion='0.1.0'\nedition='2021'\n[lib]\nproc-macro=true\n",
                ),
                ("mylib_derive/src/lib.rs", derive),
                (
                    "mylib/Cargo.toml",
                    "[package]\nname='mylib'\nversion='0.1.0'\nedition='2021'\n\
                     [dependencies]\nmylib_derive={path='../mylib_derive'}\n",
                ),
                ("mylib/src/lib.rs", lib),
                (
                    "app/Cargo.toml",
                    "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n\
                     [dependencies]\nmylib={path='../mylib'}\n",
                ),
                (
                    "app/src/main.rs",
                    "#[derive(mylib::Hello)]\nstruct S;\nfn main() { let s = S; let _ = &s; }\n",
                ),
            ],
        );
        let doc = symbols(ws.path());
        let edge = |to: &str| {
            doc.edges
                .iter()
                .find(|e| e.from == "app::S" && e.to == to && e.kind == EdgeKind::References)
        };
        let firm = edge("mylib_derive::derive_hello").expect("derive function edge");
        assert!(!firm.tentative, "{tag}");
        let hedge = edge(trait_id).expect("same-named trait edge");
        assert!(hedge.tentative, "{tag}");
        assert_not_reported(&analysis::dead(&doc).unwrap(), &[trait_id]);
    }
}

/// 본문의 매크로 호출도 같다 — `use crate::logging::info`(워크스페이스 매크로) 옆에 로컬 `fn info`가 있으면
/// `info!()`의 확정 간선은 rustc가 고르는 매크로이고, 자리를 모르는 해석의 대상(로컬 fn — 이름공간을 나누기 전의
/// 대상)은 추정 간선으로 남는다. 그래프 밖 매크로(`use log::info`)도 같다 — 다음 테스트. 그 fn은
/// rustc로는 쓰이지 않지만(미사용 경고), 이 경로로만 살아 있던 아이템을 새로 unreachable로 내지 않는 쪽을
/// 고른다(보존을 좁히지 않는다). (cargo check 통과 — `a::info` 미사용 경고)
#[test]
fn macro_call_keeps_the_same_named_local_item_as_a_tentative_edge() {
    let ws = Workspace::new(
        "macrohedge",
        &[
            ("Cargo.toml", &manifest("macrohedge")),
            (
                "src/main.rs",
                r#"
mod logging {
    macro_rules! info {
        ($($t:tt)*) => {};
    }
    pub(crate) use info;
}
mod a {
    use crate::logging::info;
    pub fn info() {}
    pub fn go() {
        info!("x");
    }
}
fn main() { a::go(); }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    let call = |to: &str| {
        doc.edges
            .iter()
            .find(|e| e.from == "macrohedge::a::go" && e.to == to && e.kind == EdgeKind::Call)
    };
    let firm = call("macrohedge::logging::info").expect("macro call edge");
    assert!(!firm.tentative);
    let hedge = call("macrohedge::a::info").expect("same-named fn edge");
    assert!(hedge.tentative);
    assert_not_reported(
        &analysis::dead(&doc).unwrap(),
        &["macrohedge::logging::info", "macrohedge::a::info"],
    );
}

/// 매크로를 그래프 밖에서 들여도(`use std::println;` — `use log::info`와 같은 모양) 같은 이름의 로컬 `fn println`은
/// 매크로 호출의 확정 대상이 아니다 — 로컬 fn은 매크로가 될 수 없으니 매크로 자리의 후보는 그 `use`뿐이다.
/// 예전에는 로컬 fn으로 가는 확정 call 간선이 생겨, 그 fn이 `go()`를 부르면 `cycles --level symbol --strict`가
/// 거짓 순환 `go → println`으로 실패했다(rustc는 `a::println`을 미사용으로 경고한다). 로컬 fn은 추정 간선으로
/// 남아 보존은 그대로다. (cargo check 통과 — `a::println` 미사용 경고)
#[test]
fn external_macro_import_beats_a_same_named_local_fn_in_macro_position() {
    let ws = Workspace::new(
        "extmacro",
        &[
            ("Cargo.toml", &manifest("extmacro")),
            (
                "src/main.rs",
                r#"
mod a {
    use std::println;
    pub fn println() {
        go();
    }
    pub fn go() {
        println!("x");
    }
}
fn main() { a::go(); }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    let call = doc
        .edges
        .iter()
        .find(|e| {
            e.from == "extmacro::a::go"
                && e.to == "extmacro::a::println"
                && e.kind == EdgeKind::Call
        })
        .expect("same-named fn edge");
    assert!(call.tentative);
    let cycles = analysis::cycles(&doc);
    assert!(cycles.cycles.is_empty(), "{:?}", cycles.cycles);
    assert_not_reported(&analysis::dead(&doc).unwrap(), &["extmacro::a::println"]);
}

/// 함수 안 `impl`·`trait`의 메서드 매개변수는 그 본문에서 같은 이름의 아이템을 가린다 — 묶지 않으면
/// 매개변수 `log("x")` 호출이 모듈 함수 `log`로 읽혀 거짓 순환이 생겼다.
#[test]
fn local_impl_method_parameters_shadow_module_items() {
    let ws = Workspace::new(
        "localimplparams",
        &[
            ("Cargo.toml", &manifest("localimplparams")),
            (
                "src/main.rs",
                "pub fn log(_: &str) { run() }\npub fn trace(_: &str) { run2() }\npub fn run() {\n    struct L;\n    impl L {\n        fn m(&self, log: &dyn Fn(&str)) { log(\"x\") }\n    }\n    L.m(&|_| {});\n}\npub fn run2() {\n    trait T { fn t(&self, trace: &dyn Fn(&str)) { trace(\"y\") } }\n    struct M;\n    impl T for M {}\n    M.t(&|_| {});\n}\nfn main() { log(\"a\"); trace(\"b\"); }\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(!has_edge(
        &doc,
        "localimplparams::run",
        "localimplparams::log",
        EdgeKind::Call
    ));
    assert!(!has_edge(
        &doc,
        "localimplparams::run2",
        "localimplparams::trace",
        EdgeKind::Call
    ));
    let cycles = analysis::cycles(&doc);
    assert!(
        cycles.cycles.is_empty(),
        "{:?}",
        cycles
            .cycles
            .iter()
            .map(|c| c.members.clone())
            .collect::<Vec<_>>()
    );
}

/// `<T>::X`·`<T as Tr>::X`를 호출이 아니라 값으로 쓴 경로도 T의 연관 아이템이다 — 값 경로가 qself를
/// 버리고 `X`만 해석해 `<T>::C`가 같은 이름의 모듈 상수로 읽혔고, 값으로만 넘긴 `<T as Tr>::m`의
/// impl 메서드는 unreachable이었다.
#[test]
fn qualified_self_value_paths_point_at_the_type() {
    let ws = Workspace::new(
        "qselfvalue",
        &[
            ("Cargo.toml", &manifest("qselfvalue")),
            (
                "src/main.rs",
                "pub trait Tr { fn m(&self) -> u32; }\npub struct T;\nimpl T { pub fn make() -> T { T } }\nimpl Tr for T { fn m(&self) -> u32 { only_from_impl() } }\nfn only_from_impl() -> u32 { 2 }\npub fn make() -> T { T }\npub fn m(_: &T) -> u32 { 9 }\nfn main() {\n    let f = <T as Tr>::m;\n    let g = <T>::make;\n    println!(\"{}\", f(&g()));\n}\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(!has_edge(
        &doc,
        "qselfvalue::main",
        "qselfvalue::make",
        EdgeKind::References
    ));
    assert!(!has_edge(
        &doc,
        "qselfvalue::main",
        "qselfvalue::m",
        EdgeKind::References
    ));
    assert!(has_edge(
        &doc,
        "qselfvalue::main",
        "qselfvalue::T::make",
        EdgeKind::References
    ));
    assert!(has_edge(
        &doc,
        "qselfvalue::main",
        "qselfvalue::T::<Tr>::m",
        EdgeKind::References
    ));
    let report = analysis::dead(&doc).unwrap();
    assert_not_reported(
        &report,
        &[
            "qselfvalue::T::make",
            "qselfvalue::T::<Tr>::m",
            "qselfvalue::only_from_impl",
        ],
    );
    assert_reported(&report, &["qselfvalue::make", "qselfvalue::m"]);
}

/// `unused`로 보고된 의존 이름.
fn unused_deps(ws: &Workspace, dir: &str) -> Vec<String> {
    let report = deps::report(&ws.path().join(dir)).unwrap();
    let mut names: Vec<String> = report.unused.iter().map(|d| d.dep.clone()).collect();
    names.sort();
    names
}

/// 워크스페이스 밖 path 의존 `names`를 쓰는 `app` 패키지 — `main`이 `app/src/main.rs`다.
fn with_deps(tag: &str, names: &[(&str, &str)], main: &str) -> Workspace {
    let mut app = manifest("app");
    app.push_str("[dependencies]\n");
    let mut files = Vec::new();
    for (name, lib) in names {
        app.push_str(&format!("{name} = {{ path = '../{name}' }}\n"));
        files.push((format!("{name}/Cargo.toml"), manifest(name)));
        files.push((format!("{name}/src/lib.rs"), lib.to_string()));
    }
    files.push(("app/Cargo.toml".to_string(), app));
    files.push(("app/src/main.rs".to_string(), main.to_string()));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (&**p, &**t)).collect();
    Workspace::new(tag, &files)
}

/// supertrait, fn·impl·메서드 bound, `where` 절, enum 판별값, impl 연관 타입에만 쓰인 의존은 쓰인 의존이다.
/// 어디에도 없는 의존은 그대로 unused다.
#[test]
fn dependencies_used_only_in_bounds_discriminants_and_assoc_types_are_used() {
    let t = "pub trait T {}\n";
    let ws = with_deps(
        "decl-deps",
        &[
            ("supert", t),
            ("fnb", t),
            ("wherb", t),
            ("methb", t),
            ("implg", t),
            ("disc", "pub const D: isize = 3;\n"),
            ("assoc", "pub struct X;\n"),
            ("idle", t),
        ],
        r#"
trait Sp: supert::T {}
fn fb<T: fnb::T>(_t: T) {}
fn wb<T>(_t: T) where T: wherb::T {}
enum E { A = disc::D }
trait As { type X; fn m<T: methb::T>(&self, _t: T) {} }
struct S;
impl As for S { type X = assoc::X; }
impl<T: implg::T> As for Vec<T> { type X = u8; }
fn main() {}
"#,
    );
    assert_eq!(unused_deps(&ws, "app"), ["idle"]);
}

/// 계층 규칙과 `dead`가 읽는 선언 간선 — 완전 한정 경로로만 쓴 supertrait·판별값·연관 타입·bound가 모두 간선이다.
#[test]
fn declaration_positions_have_reference_edges() {
    let ws = Workspace::new(
        "decl-edges",
        &[
            ("Cargo.toml", &manifest("layers")),
            (
                "src/main.rs",
                r#"
mod infra {
    pub trait Store {}
    pub struct Row;
    pub const MAX: isize = 7;
    pub const fn code() -> isize { 8 }
    pub const IDLE: isize = 9;
}
mod domain {
    pub trait Repo: crate::infra::Store {}
    pub enum Limit { A = crate::infra::MAX, B = crate::infra::code() }
    pub trait Has { type T; }
    pub struct Own;
    impl Has for Own { type T = crate::infra::Row; }
    pub fn keep<T: crate::infra::Store>(_t: T) {}
}
fn main() {
    let _ = (domain::Limit::A as isize, domain::Limit::B as isize);
}
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to) in [
        ("layers::domain::Repo", "layers::infra::Store"),
        ("layers::domain::Limit", "layers::infra::MAX"),
    ] {
        assert!(
            has_edge(&doc, from, to, EdgeKind::References),
            "{from} -> {to}"
        );
    }
    assert!(has_edge(
        &doc,
        "layers::domain::keep",
        "layers::infra::Store",
        EdgeKind::Signature
    ));
    assert!(has_edge(
        &doc,
        "layers::domain::Limit",
        "layers::infra::code",
        EdgeKind::Call
    ));
    assert!(
        doc.edges
            .iter()
            .any(|e| e.from.starts_with("layers::domain") && e.to == "layers::infra::Row"),
        "the associated type of the impl has no edge"
    );
    let dead = analysis::dead(&doc).unwrap();
    assert_not_reported(&dead, &["layers::infra::MAX", "layers::infra::code"]);
    assert_reported(&dead, &["layers::infra::IDLE"]);
}

/// `extern crate x as y`의 별칭 경로, 함수 안의 선언, `#[macro_use]` 선언은 그 의존을 쓴 것이다.
#[test]
fn extern_crate_declarations_use_their_dependency() {
    let ws = with_deps(
        "extern-crate",
        &[
            ("extcr", "pub fn f() {}\n"),
            ("local", "pub fn f() {}\n"),
            ("macdep", "#[macro_export]\nmacro_rules! mm { () => {}; }\n"),
            ("idle", ""),
        ],
        r#"
extern crate extcr as ec;
#[macro_use]
extern crate macdep;
mod sub { pub fn go() { ec::f(); } }
fn main() {
    extern crate local as inner;
    inner::f();
    sub::go();
    mm!();
}
"#,
    );
    assert_eq!(unused_deps(&ws, "app"), ["idle"]);
}

/// 워크스페이스 멤버를 별칭으로 들여와도 호출은 그 멤버의 함수로 간다 — 부르지 않은 함수는 그대로 보고된다.
#[test]
fn extern_crate_alias_reaches_a_workspace_member() {
    let ws = Workspace::new(
        "extern-member",
        &[
            ("Cargo.toml", "[workspace]\nmembers=['a','l']\nresolver='2'\n"),
            (
                "a/Cargo.toml",
                "[package]\nname='a'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nl={path='../l'}\n",
            ),
            (
                "a/src/main.rs",
                "extern crate l as ll;\nmod m { pub fn go() { ll::nested(); } }\nfn main() { ll::used(); m::go(); }\n",
            ),
            ("l/Cargo.toml", "[package]\nname='l'\nversion='0.1.0'\nedition='2021'\n"),
            ("l/src/lib.rs", "pub fn used() {}\npub fn nested() {}\npub fn idle() {}\n"),
        ],
    );
    let doc = symbols(ws.path());
    assert!(has_edge(&doc, "a::main", "l::used", EdgeKind::Call));
    assert!(has_edge(&doc, "a::m::go", "l::nested", EdgeKind::Call));
    let dead = analysis::dead(&doc).unwrap();
    assert_not_reported(&dead, &["l::used", "l::nested"]);
    assert_reported(&dead, &["l::idle"]);
    assert_eq!(unused_deps(&ws, "."), Vec::<String>::new());
}

/// `macro_rules!` 본문의 호출·구조체 리터럴·매크로 호출, 타입 상대 경로와 메서드 호출은 추정 간선이 된다. 매처의
/// 낱말, 본문이 선언하는 이름, 본문에 없는 아이템은 간선이 없다.
#[test]
fn macro_bodies_link_calls_types_and_methods() {
    let ws = Workspace::new(
        "macro-uses",
        &[
            ("Cargo.toml", &manifest("macs")),
            (
                "src/main.rs",
                r#"
fn helper() {}
fn word() {}
fn plain() {}
struct Lit { a: u8 }
struct Made;
impl Made {
    fn build() -> Made { Made }
    fn kick(self) {}
    fn idle(self) {}
}
macro_rules! inner { () => {}; }
macro_rules! run { (@ word ()) => {}; () => { helper(); inner!(); let plain = Lit { a: 1 }; let _ = plain.a; }; }
macro_rules! mk { () => { Made::build().kick() }; }
fn main() { run!(); mk!(); }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    for to in ["helper", "Lit", "inner"] {
        let to = format!("macs::{to}");
        let edges: Vec<_> = doc
            .edges
            .iter()
            .filter(|e| e.from == "macs::run" && e.to == to)
            .collect();
        assert!(!edges.is_empty(), "macs::run -> {to}");
        assert!(
            edges.iter().all(|e| e.tentative),
            "{to} must stay an estimate"
        );
    }
    let dead = analysis::dead(&doc).unwrap();
    assert_not_reported(
        &dead,
        &[
            "macs::helper",
            "macs::Made",
            "macs::Made::build",
            "macs::Made::kick",
            "macs::Lit",
        ],
    );
    assert_reported(&dead, &["macs::word", "macs::plain", "macs::Made::idle"]);
    assert!(
        !doc.limitations
            .iter()
            .any(|l| l.contains("macro_rules! bodies")),
        "{:?}",
        doc.limitations
    );
}

/// 매크로를 정의한 모듈에서 풀리지 않는 이름은 워크스페이스에 같은 이름의 아이템이 있을 때만 센다.
#[test]
fn macro_body_names_that_resolve_only_at_the_call_site_are_counted() {
    let ws = Workspace::new(
        "macro-unlinked",
        &[
            ("Cargo.toml", &manifest("macu")),
            (
                "src/main.rs",
                r#"
#[macro_use]
mod m { macro_rules! run { () => { late(); foreign(); println!("x"); Vec::<u8>::new(); }; } }
mod n { pub fn late() {} pub fn go() { fn foreign() {} run!(); } }
fn main() { n::go(); }
"#,
            ),
        ],
    );
    let counted: Vec<String> = symbols(ws.path())
        .limitations
        .into_iter()
        .filter(|l| l.contains("macro_rules! bodies"))
        .collect();
    assert_eq!(counted.len(), 1, "{counted:?}");
    assert!(
        counted[0].starts_with("1 names in macro_rules! bodies"),
        "{counted:?}"
    );
}

/// `from`이 부르는 정점 — 정렬한 확정 call 간선의 대상이다.
fn firm_calls(doc: &Document, from: &str) -> Vec<String> {
    let mut found: Vec<String> = doc
        .edges
        .iter()
        .filter(|e| e.from == from && e.kind == EdgeKind::Call && !e.tentative)
        .map(|e| e.to.clone())
        .collect();
    found.sort();
    found
}

/// 블록 안 `extern crate dep`의 `dep`은 모듈에 같은 이름의 `mod dep`이 있어도 외부 크레이트다 — 이름을 바꾸든, 그대로
/// 두든, 그 이름에서 다시 `use`하든 같다. 블록의 일반 `use dep as x;`는 그대로 모듈이다.
#[test]
fn a_block_extern_crate_is_not_a_module_of_the_same_name() {
    let ws = Workspace::new(
        "block-extern",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers=['app','dep']\nresolver='2'\n",
            ),
            (
                "app/Cargo.toml",
                "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n[dependencies]\ndep={path='../dep'}\n",
            ),
            (
                "app/src/main.rs",
                r#"
mod dep { pub fn ping() {} }
fn renamed() { extern crate dep as ext; ext::ping(); }
fn plain() { extern crate dep; dep::ping(); }
fn imported() { extern crate dep as ext; use ext::ping; ping(); }
fn nested() { extern crate dep as ext; { use ext::sub; sub::pong(); } }
fn own() { extern crate self as me; me::dep::ping(); }
fn module() { use dep as local; local::ping(); }
fn main() { renamed(); plain(); imported(); nested(); own(); module(); }
"#,
            ),
            (
                "dep/Cargo.toml",
                "[package]\nname='dep'\nversion='0.1.0'\nedition='2021'\n",
            ),
            (
                "dep/src/lib.rs",
                "pub fn ping() {}\npub mod sub { pub fn pong() {} }\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    for (from, to) in [
        ("renamed", "dep::ping"),
        ("plain", "dep::ping"),
        ("imported", "dep::ping"),
        ("nested", "dep::sub::pong"),
        ("own", "app::dep::ping"),
        ("module", "app::dep::ping"),
    ] {
        assert_eq!(firm_calls(&doc, &format!("app::{from}")), [to], "{from}");
    }
    assert_eq!(unused_deps(&ws, "."), Vec::<String>::new());
}

/// 워크스페이스 밖 의존도 같다 — 안을 볼 수 없는 크레이트의 호출이 같은 이름의 모듈로 가지 않고, 그 의존은 쓰인
/// 것이다.
#[test]
fn a_block_extern_crate_uses_an_external_dependency() {
    let ws = with_deps(
        "block-extern-outside",
        &[("dep", "pub fn ping() {}\n"), ("idle", "")],
        "mod dep { pub fn ping() {} }\nfn main() { extern crate dep as ext; ext::ping(); }\n",
    );
    let doc = symbols(&ws.path().join("app"));
    assert!(!has_edge(
        &doc,
        "app::main",
        "app::dep::ping",
        EdgeKind::Call
    ));
    assert_reported(&analysis::dead(&doc).unwrap(), &["app::dep::ping"]);
    assert_eq!(unused_deps(&ws, "app"), ["idle"]);
}

/// 공개 함수의 제약은 `impl Tr`로 쓰든 제네릭 bound·where 절로 쓰든 같은 `signature` 간선이고, 같은 설정에서 같은
/// 규칙 결과를 낸다. 메서드(트레이트·고유·워크스페이스 밖 타입의 impl)도 같다. 타입 선언의 bound는 `references`다.
#[test]
fn generic_bounds_of_public_functions_obey_the_signature_rule() {
    let head = "components:\n  app: [app]\n  api: ['app::api']\n  infra: ['app::infra']\n";
    let forbid = format!("{head}deps:\n  api: [infra]\nsignature:\n  api: [api]\n");
    let allow = format!("{head}deps:\n  api: []\nsignature:\n  api: [api, infra]\n");
    // `rules --strict`의 종료 코드.
    let strict = |ws: &Workspace, config: &str| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_rustograph"))
            .args(["rules", "--strict", "--config"])
            .arg(ws.path().join(config))
            .arg("--dir")
            .arg(ws.path())
            .output()
            .unwrap();
        out.status.code()
    };
    for (tag, item, from) in [
        (
            "impl",
            "pub fn keep(_: impl crate::infra::Store) {}",
            "keep",
        ),
        (
            "bound",
            "pub fn keep<T: crate::infra::Store>(_: T) {}",
            "keep",
        ),
        (
            "where",
            "pub fn keep<T>(_: T) where T: crate::infra::Store {}",
            "keep",
        ),
        (
            "method",
            "pub struct S; impl S { pub fn m<T: crate::infra::Store>(&self, _: T) {} }",
            "S::m",
        ),
        (
            "trait",
            "pub trait Tr { fn m<T: crate::infra::Store>(&self, _: T); }",
            "Tr::m",
        ),
    ] {
        let ws = Workspace::new(
            &format!("signature-{tag}"),
            &[
                ("Cargo.toml", &manifest("app")),
                ("forbid.yml", &forbid),
                ("allow.yml", &allow),
                (
                    "src/lib.rs",
                    &format!(
                        "pub mod infra {{ pub trait Store {{}} }}\npub mod api {{ {item} }}\n"
                    ),
                ),
            ],
        );
        let doc = symbols(ws.path());
        let from = format!("app::api::{from}");
        let kinds: Vec<EdgeKind> = doc
            .edges
            .iter()
            .filter(|e| e.from == from && e.to == "app::infra::Store")
            .map(|e| e.kind)
            .collect();
        assert_eq!(kinds, [EdgeKind::Signature], "{tag}");
        assert_eq!(strict(&ws, "forbid.yml"), Some(1), "{tag}");
        assert_eq!(strict(&ws, "allow.yml"), Some(0), "{tag}");
    }

    let ws = Workspace::new(
        "signature-types",
        &[
            ("Cargo.toml", &manifest("app")),
            ("forbid.yml", &forbid),
            ("allow.yml", &allow),
            (
                "src/lib.rs",
                "pub mod infra { pub trait Store {} }\n\
                 pub mod api { pub struct Keep<T: crate::infra::Store>(T); }\n",
            ),
        ],
    );
    let doc = symbols(ws.path());
    assert!(has_edge(
        &doc,
        "app::api::Keep",
        "app::infra::Store",
        EdgeKind::References
    ));
    assert_eq!(strict(&ws, "forbid.yml"), Some(0));
    assert_eq!(strict(&ws, "allow.yml"), Some(1));
}

/// CLI의 표준 출력(JSON)에서 `key` 목록의 각 항목을 `field` 값으로.
fn cli_list(dir: &Path, args: &[&str], key: &str, field: &str) -> Vec<String> {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rustograph"))
        .args(args)
        .args(["--format", "json", "--dir"])
        .arg(dir)
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    json[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v[field].as_str().unwrap().to_string())
        .collect()
}

/// 꺼진 모듈 안의 impl은 그 모듈 조건 아래에만 있다 — self 타입이 켜져 있어도 연관 타입·연관 상수·헤더 bound·
/// implements 간선이 조건 없이 남으면 어느 빌드에도 없는 구현이 의존을 쓴 증거가 된다.
#[test]
fn impls_in_disabled_modules_are_not_evidence() {
    let items = "pub struct Row;\npub const fn n() -> u8 { 1 }\npub trait T {}\n";
    let bodies = [
        (
            "type",
            "impl super::Has for super::S { type Item = dep::Row; }",
        ),
        ("const", "impl super::S { pub const N: u8 = dep::n(); }"),
        ("bound", "impl<A: dep::T> super::Gen for super::P<A> {}"),
        (
            "nested",
            "pub mod deep { impl crate::Has for crate::S { type Item = dep::Row; } }",
        ),
    ];
    for (tag, body) in bodies {
        let main = |cfg: &str| {
            format!(
                "struct S;\nstruct P<A>(A);\ntrait Has {{ type Item; }}\ntrait Gen {{}}\n{cfg}\nmod off {{ {body} }}\nfn main() {{ let _ = S; }}\n"
            )
        };
        let ws = |name: &str, cfg: &str| {
            with_deps(&format!("impl-{name}-{tag}"), &[("dep", items)], &main(cfg))
        };
        assert_eq!(
            unused_deps(&ws("never", "#[cfg(any())]"), "app"),
            ["dep"],
            "{tag}"
        );
        // 켜질 수 있는 모듈의 같은 impl은 그 조건을 단 쓴 증거다.
        for (name, cfg, on) in [
            ("on", "", None),
            ("test", "#[cfg(test)]", Some("test")),
            ("unix", "#[cfg(unix)]", Some("unix")),
        ] {
            let ws = ws(name, cfg);
            assert!(unused_deps(&ws, "app").is_empty(), "{tag}: {name}");
            let opts = source::Options {
                symbol_level: true,
                include_deps: true,
                ..Default::default()
            };
            let doc = source::load(&ws.path().join("app"), &opts).unwrap();
            let used: Vec<_> = doc
                .edges
                .iter()
                .filter(|e| e.to.starts_with("dep") && e.kind != EdgeKind::Depends)
                .filter(|e| e.from != "app::off")
                .map(|e| e.cfg.as_deref())
                .collect();
            assert!(!used.is_empty(), "{tag}: {name}");
            assert!(used.iter().all(|cfg| *cfg == on), "{tag}: {name}: {used:?}");
        }
    }
}

/// 테스트 모듈의 impl만 쓰는 타입은 `dead --exclude-tests`에서 그대로 보인다. 두 모듈이 같은 조건이면 간선은 조건을
/// 거듭 달지 않는다.
#[test]
fn a_test_only_impl_does_not_keep_its_associated_type_alive() {
    let ws = Workspace::new(
        "impl-test-dead",
        &[
            ("Cargo.toml", &manifest("app")),
            (
                "src/main.rs",
                r#"
struct S;
struct Row;
struct Used;
trait Has { type Item; }
trait Make { fn make(&self) -> u8 { 0 } }
fn only_in_tests() -> u8 { 1 }
#[cfg(test)]
mod tests {
    struct Local;
    impl super::Has for super::S { type Item = super::Row; }
    impl super::Has for Local { type Item = super::Row; }
    impl super::Make for u8 { fn make(&self) -> u8 { super::only_in_tests() } }
}
impl Has for u8 { type Item = Used; }
impl Make for S {}
fn uses<T: Has>() -> Used { Used }
fn main() { let _ = S.make(); let _ = uses::<u8>(); }
"#,
            ),
        ],
    );
    let dead = cli_list(ws.path(), &["dead", "--exclude-tests"], "findings", "id");
    assert_eq!(dead, ["app::Row", "app::only_in_tests"]);
    let doc = symbols(ws.path());
    let cfg = |from: &str, to: &str| {
        let e = doc
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
            .unwrap_or_else(|| panic!("{from} -> {to}"));
        e.cfg.clone()
    };
    assert_eq!(cfg("app::S", "app::Row").as_deref(), Some("test"));
    assert_eq!(cfg("app::S", "app::Has").as_deref(), Some("test"));
    assert_eq!(cfg("app::tests::Local", "app::Row"), None);
    assert_eq!(cfg("app::tests::Local", "app::Has"), None);
}

/// 다른 크레이트의 타입에 단 impl의 의존은 impl을 적은 크레이트의 것이다. 그 타입에서는 추정으로만 닿는다.
#[test]
fn an_impl_for_another_members_type_depends_from_its_own_crate() {
    let member = |name: &str, deps: &str| {
        format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n[dependencies]\n{deps}")
    };
    let wire = "wire={path='../wire'}\n";
    for (tag, body) in [
        ("type", "impl Has for model::S { type X = wire::Row; }"),
        (
            "const",
            "impl Lim for model::S { const N: u8 = wire::n(); }",
        ),
        ("bound", "impl<A: wire::T> Gen for model::P<A> {}"),
    ] {
        let ws = Workspace::new(
            &format!("impl-other-{tag}"),
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nresolver='2'\nmembers=['app','model','wire']\n",
                ),
                (
                    "app/Cargo.toml",
                    &member("app", &format!("model={{path='../model'}}\n{wire}")),
                ),
                (
                    "app/src/main.rs",
                    &format!(
                        "trait Has {{ type X; }}\ntrait Lim {{ const N: u8; }}\ntrait Gen {{}}\n{body}\nfn main() {{ let _ = model::S; }}\n"
                    ),
                ),
                ("model/Cargo.toml", &member("model", wire)),
                (
                    "model/src/lib.rs",
                    "pub struct S;\npub struct P<A>(pub A);\n",
                ),
                ("wire/Cargo.toml", &member("wire", "")),
                (
                    "wire/src/lib.rs",
                    "pub struct Row;\npub trait T {}\npub const fn n() -> u8 { 1 }\n",
                ),
            ],
        );
        let pairs: Vec<(String, String)> = cli_list(ws.path(), &["deps"], "unused", "package")
            .into_iter()
            .zip(cli_list(ws.path(), &["deps"], "unused", "dep"))
            .collect();
        assert_eq!(pairs, [("model".to_string(), "wire".to_string())], "{tag}");
        let doc = symbols(ws.path());
        let to_wire: Vec<(&str, bool)> = doc
            .edges
            .iter()
            .filter(|e| e.to.starts_with("wire::") && e.kind != EdgeKind::Contains)
            .filter(|e| !e.from.starts_with("wire"))
            .map(|e| (e.from.as_str(), e.tentative))
            .collect();
        let owner = if tag == "bound" {
            "model::P"
        } else {
            "model::S"
        };
        assert_eq!(to_wire, [("app", false), (owner, true)], "{tag}");
    }
}

/// 타입 매개변수나 트레이트 기본 구현의 `Self`로 부른 연관 함수는 구현 가운데 하나를 부른다 — 선언과 모든 구현에 추정
/// 간선을 단다. 구현 안에서만 부르는 함수도 닿는다.
#[test]
fn static_calls_through_type_parameters_reach_the_implementations() {
    let items = r#"
trait Codec { fn make() -> u8; }
trait Holds { type Item: Codec; }
struct A;
struct T;
fn helper() -> u8 { 1 }
impl Codec for A { fn make() -> u8 { helper() } }
impl Holds for A { type Item = A; }
impl T { fn make() -> u8 { 9 } }
impl A { fn make(_n: u8) -> u8 { 8 } }
"#;
    for (tag, run, main) in [
        ("bound", "fn run<T: Codec>() -> u8 { T::make() }", "run::<A>()"),
        (
            "where",
            "fn run<T>() -> u8 where T: Codec { T::make() }",
            "run::<A>()",
        ),
        (
            "assoc",
            "fn run<T: Holds>() -> u8 { T::Item::make() }",
            "run::<A>()",
        ),
        (
            "qualified",
            "fn run<T: Codec>() -> u8 { <T as Codec>::make() }",
            "run::<A>()",
        ),
        (
            "qualified-assoc",
            "fn run<T: Holds>() -> u8 { <<T as Holds>::Item as Codec>::make() }",
            "run::<A>()",
        ),
        ("relative", "fn run<T: Codec>() -> u8 { <T>::make() }", "run::<A>()"),
        (
            "value",
            "fn run<T: Codec>() -> u8 { Some(()).map(|_| 0).map_or_else(T::make, |n| n) }",
            "run::<A>()",
        ),
        (
            "qualified-value",
            "fn run<T: Codec>() -> u8 { None.unwrap_or_else(<T as Codec>::make) }",
            "run::<A>()",
        ),
        (
            "local-fn",
            "fn run() -> u8 { fn inner<U: Codec>() -> u8 { U::make() } inner::<A>() }",
            "run()",
        ),
        (
            "macro-tokens",
            "macro_rules! pick { ($($t:tt)*) => { 1 } }\nfn run<T: Codec>() -> u8 { pick!(a => T::make()) }",
            "run::<A>()",
        ),
        (
            "impl-param",
            "struct W<T>(T);\nimpl<T: Codec> W<T> { fn run() -> u8 { T::make() } }",
            "W::<A>::run()",
        ),
    ] {
        let ws = Workspace::new(
            &format!("static-dispatch-{tag}"),
            &[
                ("Cargo.toml", &manifest("gen")),
                (
                    "src/main.rs",
                    &format!("{items}{run}\nfn main() {{ let _ = {main}; }}\n"),
                ),
            ],
        );
        let doc = symbols(ws.path());
        let report = analysis::dead(&doc).unwrap();
        assert_not_reported(
            &report,
            &["gen::A::<Codec>::make", "gen::Codec::make", "gen::helper"],
        );
        // 타입 매개변수로는 고유 메서드를 부를 수 없다 — 매개변수와 이름이 같은 구조체의 것도 아니다.
        assert_reported(&report, &["gen::T::make", "gen::A::make"]);
        let firm: Vec<&str> = doc
            .edges
            .iter()
            .filter(|e| e.to == "gen::A::<Codec>::make" && e.kind != EdgeKind::Contains)
            .filter(|e| !e.tentative)
            .map(|e| e.from.as_str())
            .collect();
        assert!(firm.is_empty(), "{tag}: {firm:?}");
        assert!(
            doc.limitations.iter().any(|l| l.contains("name fan-out")),
            "{tag}: {:?}",
            doc.limitations
        );
    }
}

/// 트레이트 기본 구현과 워크스페이스 밖 타입의 impl 안 `Self::stat()`도 같다. 전에는 "해석하지 못한 경로"로만 셌다.
#[test]
fn self_calls_in_default_methods_reach_the_implementations() {
    let ws = Workspace::new(
        "self-dispatch",
        &[
            ("Cargo.toml", &manifest("gen")),
            (
                "src/main.rs",
                r#"
trait Fac { fn stat() -> u8; fn go(&self) -> u8 { Self::stat() } }
struct F;
fn only_in_stat() -> u8 { 1 }
impl Fac for F { fn stat() -> u8 { only_in_stat() } }
trait Ext { fn base() -> u8 { ext_base() } fn call(&self) -> u8; }
fn ext_base() -> u8 { 2 }
impl Ext for u8 { fn call(&self) -> u8 { Self::base() } }
struct Idle;
impl Idle { fn stat() -> u8 { 3 } }
fn main() { let _ = (F.go(), 1u8.call()); let _ = Idle; }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(unreachable_ids(&report), ["gen::Idle::stat"]);
    // 하나는 `impl Ext for u8`의 `u8`이다 — `Self::..` 호출은 이제 미해석으로 세지 않는다.
    assert!(
        doc.limitations
            .iter()
            .any(|l| l.starts_with("1 path references could not be resolved")),
        "{:?}",
        doc.limitations
    );
}

/// bound가 워크스페이스 트레이트로 풀리면 그 트레이트의 구현만 후보다. 메서드가 bound의 supertrait 것이면 어느
/// 트레이트인지 몰라 같은 이름 전부가 후보다.
#[test]
fn a_resolved_bound_narrows_static_dispatch_to_its_trait() {
    let ws = Workspace::new(
        "static-narrow",
        &[
            ("Cargo.toml", &manifest("gen")),
            (
                "src/main.rs",
                r#"
mod left { pub trait Left { fn make() -> u8; } }
mod right { pub trait Right { fn make() -> u8; fn other() -> u8; } }
use left::Left as Aliased;
struct A;
struct B;
fn from_left() -> u8 { 1 }
fn from_right() -> u8 { 2 }
impl left::Left for A { fn make() -> u8 { from_left() } }
impl Aliased for B { fn make() -> u8 { from_left() } }
impl right::Right for A { fn make() -> u8 { from_right() } fn other() -> u8 { 3 } }
fn run<T: Aliased>() -> u8 { T::make() }
trait Sub: right::Right {}
impl Sub for A {}
fn sub<T: Sub>() -> u8 { T::other() }
fn main() { let _ = (run::<A>(), run::<B>(), sub::<A>()); }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(
        unreachable_ids(&report),
        [
            "gen::A::<Right>::make",
            "gen::from_right",
            "gen::right::Right::make"
        ]
    );
}

/// 이을 워크스페이스 메서드가 없는 `T::default()`·`T::MAX`는 간선도 팬아웃 셈도 만들지 않는다.
#[test]
fn static_calls_without_a_workspace_candidate_add_nothing() {
    let ws = Workspace::new(
        "static-external",
        &[
            ("Cargo.toml", &manifest("gen")),
            (
                "src/main.rs",
                r#"
trait Lim { const MAX: u8; }
impl Lim for u8 { const MAX: u8 = 3; }
struct S;
impl S { fn default() -> u8 { 1 } }
fn run<T: Default + Lim>() -> (T, u8) { (T::default(), T::MAX) }
fn main() { let _ = run::<u8>(); let _ = S; }
"#,
            ),
        ],
    );
    let doc = symbols(ws.path());
    let report = analysis::dead(&doc).unwrap();
    assert_eq!(unreachable_ids(&report), ["gen::S::default"]);
    assert!(
        !doc.limitations.iter().any(|l| l.contains("name fan-out")),
        "{:?}",
        doc.limitations
    );
}
