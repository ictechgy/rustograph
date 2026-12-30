//! semantic 엔진 통합 테스트 — `cargo test --features semantic`에서만 돈다.
//! 계약: 그래프 스키마·정점 ID는 syn 수확과 같고, 정확도만 올라간다.
//! 같은 이름 메서드는 타입으로 구별하고, 매크로는 확장 트리를 걷는다.

#![cfg(feature = "semantic")]

use rustograph::graph::{Document, Edge, EdgeKind};
use rustograph::source::{self, Options};
use std::path::PathBuf;
use std::sync::OnceLock;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixture")
}

fn sem_doc() -> Document {
    // 모든 검사는 같은 불변 fixture를 읽는다. 병렬 검사마다 cargo/RA를
    // 다시 기동하면 메모리가 검사 수만큼 늘어난다. 한 번만 실제 수확하고
    // 각 검사에는 별도 문서를 줘 변형이 다른 검사로 새지 않게 한다.
    static DOCUMENT: OnceLock<Document> = OnceLock::new();
    DOCUMENT
        .get_or_init(|| {
            source::load(
                &fixture(),
                &Options {
                    symbol_level: true,
                    semantic: true,
                    ..Default::default()
                },
            )
            .expect("semantic fixture load failed")
        })
        .clone()
}

#[test]
fn shared_fixture_keeps_test_documents_independent() {
    let mut changed = sem_doc();
    let vertices = changed.vertices.len();
    let edges = changed.edges.len();
    assert!(vertices > 0 && edges > 0);
    changed.vertices.clear();
    changed.edges.clear();
    let original = sem_doc();
    assert_eq!(original.vertices.len(), vertices);
    assert_eq!(original.edges.len(), edges);
}

fn syn_doc() -> Document {
    source::load(
        &fixture(),
        &Options {
            symbol_level: true,
            ..Default::default()
        },
    )
    .expect("syntactic fixture load failed")
}

fn call<'a>(d: &'a Document, from: &str, to: &str) -> Option<&'a Edge> {
    d.edges
        .iter()
        .find(|e| e.from == from && e.to == to && e.kind == EdgeKind::Call)
}

/// ID 문자열 규칙을 재구현하지 않고 독립적인 선언 모듈·파일·줄로 실제 정점을 고른다.
fn method_at<'a>(d: &'a Document, module: &str, file_suffix: &str, line: usize) -> &'a str {
    let location = format!("{file_suffix}:{line}");
    let methods: Vec<_> = d
        .vertices
        .iter()
        .filter(|v| {
            v.kind == rustograph::graph::Kind::Method
                && v.module == module
                && v.position
                    .as_deref()
                    .is_some_and(|p| p.ends_with(&location))
        })
        .collect();
    assert_eq!(
        methods.len(),
        1,
        "one exact source method at {module} {location}"
    );
    &methods[0].id
}

fn edge_key(e: &Edge) -> (&str, &str, EdgeKind, bool) {
    (e.from.as_str(), e.to.as_str(), e.kind, e.tentative)
}

#[test]
fn method_call_on_concrete_type_is_firm() {
    let d = sem_doc();
    // u: Used — greet은 Greet impl 메서드로 정확히 해석되어 추정이 아니다.
    let e = call(
        &d,
        "fixture_app::main",
        "fixture_core::Used::<Greet>::greet",
    )
    .expect("semantic call edge");
    assert!(!e.tentative, "concrete receiver must resolve firmly");
    // syn 팬아웃이 만들던 무관한 같은-이름 메서드는 없어야 한다.
    assert!(call(&d, "fixture_app::main", "fixture_core::Other::greet").is_none());
}

#[test]
fn inherent_and_self_calls_are_firm() {
    let d = sem_doc();
    let e = call(&d, "fixture_app::main", "fixture_core::Used::quadrupled")
        .expect("inherent method call edge");
    assert!(!e.tentative);
    let e = call(
        &d,
        "fixture_core::Used::quadrupled",
        "fixture_core::Used::doubled",
    )
    .expect("self method call edge");
    assert!(!e.tentative);
}

#[test]
fn trait_dispatch_expands_to_impl_matrix() {
    let d = sem_doc();
    // dyn 수신자 — 실제 impl을 모르니 후보는 추정 간선이다.
    let decl = call(
        &d,
        "fixture_core::dyn_dispatch",
        "fixture_core::Greet::greet",
    )
    .expect("trait decl candidate");
    assert!(decl.tentative);
    let imp = call(
        &d,
        "fixture_core::dyn_dispatch",
        "fixture_core::Used::<Greet>::greet",
    )
    .expect("impl candidate");
    assert!(imp.tentative);
    // Greet을 구현하지 않은 Other::greet은 후보가 아니다.
    assert!(call(
        &d,
        "fixture_core::dyn_dispatch",
        "fixture_core::Other::greet"
    )
    .is_none());
    // 제네릭 수신자도 같은 행렬이다.
    assert!(call(
        &d,
        "fixture_core::generic_dispatch",
        "fixture_core::Used::<Greet>::greet"
    )
    .is_some_and(|e| e.tentative));
}

#[test]
fn macro_expansion_yields_inner_call() {
    let d = sem_doc();
    // emit_helper!() 확장 안의 helper 호출 — syn은 빈 토큰만 보고 놓친다.
    let e =
        call(&d, "fixture_app::main", "fixture_core::util::helper").expect("expanded call edge");
    assert!(!e.tentative);
    // 매크로 정의 자체로의 간선도 있다.
    assert!(call(&d, "fixture_app::main", "fixture_core::emit_helper").is_some());
    // syn 모드에서는 이 간선이 없다 — 개선의 증거.
    let s = syn_doc();
    assert!(call(&s, "fixture_app::main", "fixture_core::util::helper").is_none());
}

#[test]
fn graph_schema_and_ids_unchanged() {
    let s = syn_doc();
    let d = sem_doc();
    // 정점 집합은 엔진과 무관하게 동일 — 정점은 syn이 만든다.
    let mut sv: Vec<_> = s.vertices.iter().map(|v| &v.id).collect();
    let mut dv: Vec<_> = d.vertices.iter().map(|v| &v.id).collect();
    sv.sort();
    dv.sort();
    assert_eq!(sv, dv);
    // 구조 간선(contains/uses/implements/signature)도 동일해야 한다.
    // Edge는 PartialEq가 없으니 키 튜플로 비교한다.
    for kind in [
        EdgeKind::Contains,
        EdgeKind::Uses,
        EdgeKind::Implements,
        EdgeKind::Signature,
    ] {
        let se: Vec<_> = s
            .edges
            .iter()
            .filter(|e| e.kind == kind)
            .map(edge_key)
            .collect();
        let de: Vec<_> = d
            .edges
            .iter()
            .filter(|e| e.kind == kind)
            .map(edge_key)
            .collect();
        assert_eq!(se, de, "structural {kind:?} edges differ");
    }
    // 한계는 여전히 실측이다 — semantic 통계 문장이 있어야 한다.
    assert!(d
        .limitations
        .iter()
        .any(|l| l.contains("semantic analysis:")));
}

#[test]
fn default_trait_method_on_concrete_type_is_firm() {
    let d = sem_doc();
    // u: Used는 Named::name을 오버라이드하지 않는다 — 선언점 디폴트가
    // 확정 타깃이지 후보 행렬이 아니다.
    let e = call(&d, "fixture_app::main", "fixture_core::Named::name")
        .expect("default trait method edge");
    assert!(!e.tentative, "concrete receiver on default method is firm");
}

#[test]
fn block_local_defs_do_not_leak_calls() {
    let d = sem_doc();
    // local_scope 안의 블록 지역 inner 본문 호출은 소유자에게 귀속되지 않는다.
    assert!(call(&d, "fixture_app::local_scope", "fixture_core::util::helper").is_none());
    // 블록 지역 fn은 정점이 없다 — 같은 이름의 정점으로의 간선도 없어야 한다.
    assert!(call(&d, "fixture_app::local_scope", "fixture_app::inner").is_none());
}

#[test]
fn local_fn_item_call_resolves() {
    let d = sem_doc();
    // let f = fixture_core::ffi_entry; f() — 지역 바인딩이지만 callable 해석이
    // fn 아이템까지 따라간다. syn은 이름 `f`를 못 잡아 간선이 없다.
    let e = call(&d, "fixture_app::main", "fixture_core::ffi_entry").expect("fn-item call edge");
    assert!(!e.tentative);
    let s = syn_doc();
    assert!(call(&s, "fixture_app::main", "fixture_core::ffi_entry").is_none());
}

#[test]
fn pattern_paths_reference_targets() {
    let d = sem_doc();
    // match 갈래의 `fixture_core::BASE` — 패턴 위치의 경로도 참조로 잡힌다.
    let e = d.edges.iter().find(|e| {
        e.from == "fixture_app::main"
            && e.to == "fixture_core::BASE"
            && e.kind == EdgeKind::References
    });
    assert!(e.is_some_and(|e| !e.tentative), "pattern path must resolve");
}

#[test]
fn boxed_dyn_receiver_stays_open() {
    let d = sem_doc();
    // Box<dyn Greet> — 조정 전 타입(Box)은 ADT지만 역참조 후 수신 타입은
    // dyn이라 디스패치가 열려 있다. impl 후보로 펼쳐지되 tentative여야 한다.
    let e = call(
        &d,
        "fixture_core::boxed_dispatch",
        "fixture_core::Used::<Greet>::greet",
    )
    .expect("trait-matrix candidate edge");
    assert!(
        e.tentative,
        "Box<dyn> receiver must keep dispatch tentative"
    );
    let decl = call(
        &d,
        "fixture_core::boxed_dispatch",
        "fixture_core::Greet::greet",
    )
    .expect("trait decl edge");
    assert!(decl.tentative);
}

#[test]
fn boxed_self_receiver_stays_open() {
    let d = sem_doc();
    // `consume(self: Box<Self>)`는 역참조 없이 Box<dyn> 그대로 받는다 —
    // 조정 후 타입이 Box(ADT)여도 인자 안이 dyn이면 디스패치는 열려 있다.
    let e = call(
        &d,
        "fixture_core::consume_dispatch",
        "fixture_core::Used::<Consume>::consume",
    )
    .expect("impl candidate edge");
    assert!(e.tentative, "self: Box<Self> on dyn must stay tentative");
    let decl = call(
        &d,
        "fixture_core::consume_dispatch",
        "fixture_core::Consume::consume",
    )
    .expect("trait decl edge");
    assert!(decl.tentative);
}

#[test]
fn concrete_generic_instance_stays_firm() {
    let d = sem_doc();
    // Wrap<()> — 제네릭 ADT라도 인자가 전부 구체적이면 디스패치는 닫힌다.
    // 기본 구현 상속은 선언점이 확정 타깃 — tentative로 떨어지면 회귀.
    let e = call(&d, "fixture_core::wrap_call", "fixture_core::Named::name")
        .expect("default method on concrete generic instance");
    assert!(!e.tentative, "Wrap<()> receiver is concrete");
}

#[test]
fn auto_trait_only_object_stays_open() {
    let d = sem_doc();
    // `&dyn Send` — principal trait이 없어 as_dyn_trait가 못 잡는다.
    // blanket impl 기본 메서드 호출은 열린 디스패치여야 한다.
    let e = call(
        &d,
        "fixture_core::poke_on_dyn_send",
        "fixture_core::Poke::poke",
    )
    .expect("default method on principal-less dyn object");
    assert!(e.tentative, "dyn Send receiver is not concrete");
}

#[test]
fn derived_method_call_targets_type() {
    let d = sem_doc();
    // `u.clone()` — Clone impl은 #[derive]가 만든다 — 생성 메서드는
    // 정점이 없으니 호출은 impl 대상 타입으로 귀속된다.
    let e = call(&d, "fixture_core::clone_used", "fixture_core::Used")
        .expect("derived method call resolves to the impl'd type");
    assert!(!e.tentative, "concrete receiver stays firm");
    // 생성 메서드 정점 이름으로 가는 간선은 없어야 한다(유령 정점 금지).
    assert!(call(
        &d,
        "fixture_core::clone_used",
        "fixture_core::Used::<Clone>::clone"
    )
    .is_none());
}

#[test]
fn proc_macro_call_keeps_crate_use() {
    let d = sem_doc();
    // proc 매크로 크레이트도 lib 타깃으로 수확하므로 호출은 그 진입점 fn 정점으로
    // 간다(예전에는 정점이 없어 크레이트 정점으로 귀속했다).
    let e = call(
        &d,
        "fixture_core::proc_call",
        "fixture_macros::emit_helper_call",
    )
    .expect("proc-macro call edge to its entry point");
    assert!(!e.tentative);
    // 확장은 proc 매크로 서버가 있을 때만 — 서버가 붙으면 확장 안의
    // 호출이 확정 간선으로, 없으면 proc-macro 전용 limitation이 실측한다.
    let expanded = call(&d, "fixture_core::proc_call", "fixture_core::util::helper")
        .is_some_and(|e| !e.tentative);
    // 서버 부재 전용 실측 문구만 매칭한다 — 일반 확장 실패 문구("…or
    // expansion failure")에 "proc-macro"가 들어있어 넓게 매칭하면
    // 무관한 실패가 이 단언을 통과시킨다.
    let srv_down = d
        .limitations
        .iter()
        .any(|l| l.contains("proc-macro invocations could not be expanded"));
    assert!(
        expanded || srv_down,
        "firm expansion edge or the proc-macro limitation"
    );
}

/// 속성 매크로가 감싼 impl — 메서드 정점이 실재하므로 호출은 타입이
/// 아니라 그 정점으로 간다.
#[test]
fn attr_macro_impl_keeps_method_vertex() {
    let d = sem_doc();
    let e = call(&d, "fixture_core::kept_ping", "fixture_core::Kept::ping")
        .expect("call edge to the real method vertex");
    assert!(!e.tentative);
    // 생성 impl 타입 귀속이면 생기는 잘못된 call 간선 — `Kept`는
    // 생성자 참조(References)로만 가야 한다.
    assert!(
        call(&d, "fixture_core::kept_ping", "fixture_core::Kept").is_none(),
        "call edge must not collapse to the type vertex"
    );
}

/// 블록 지역 `#[derive]` 타입의 생성 메서드 호출은 같은 이름의 모듈
/// 정점으로 귀속되면 안 된다 — 정규 ID 충돌이다.
#[test]
fn block_local_derive_does_not_collide() {
    let d = sem_doc();
    assert!(call(&d, "fixture_core::local_derived", "fixture_core::Local").is_none());
}

#[test]
fn out_dir_defs_resolve_to_module() {
    let d = sem_doc();
    // OUT_DIR 산출물 안의 정의들 — 정점은 없지만 소속 모듈 정점으로
    // 귀속돼야 한다(syn이 모듈 경로로 잡던 것과 같은 표면).
    // out_dirs 로드가 꺼져 있으면 이 간선은 만들어지지 않는다.
    let refs = |to: &str, kind: EdgeKind| {
        d.edges
            .iter()
            .any(|e| e.from == "fixture_core::uses_built" && e.to == to && e.kind == kind)
    };
    assert!(
        refs("fixture_core::built", EdgeKind::References),
        "const ref to module"
    );
    assert!(
        refs("fixture_core::built", EdgeKind::Call),
        "generated fn call to module"
    );
    // 크레이트 루트에 include!된 상수 — 소속 모듈이 크레이트 루트다.
    assert!(
        refs("fixture_core", EdgeKind::References),
        "root-included const"
    );
}

#[test]
fn merged_bin_root_body_uses_its_own_file() {
    let d = sem_doc();
    // lib와 같은 이름의 bin — 루트 합본에서 bin 본문의 파일은
    // src/bin/fixture_core.rs다. 대표 파일(lib.rs)을 쓰면 소스 정체 검사에
    // 걸려 syn 폴백이 되고 메서드 호출은 확정될 수 없다.
    let e = call(
        &d,
        "fixture_core::main",
        "fixture_core::Used::<Greet>::greet",
    )
    .expect("bin main body must be analyzed semantically");
    assert!(!e.tentative, "merged bin body resolved via types");
}

#[test]
fn block_local_ctor_does_not_collide() {
    let d = sem_doc();
    // local_ctor 안의 `struct local_scope` — 이름이 같아도 모듈 아이템과
    // 다른 정의다. 생성자 호출이 같은 이름의 정점으로 가면 안 된다.
    assert!(call(&d, "fixture_app::local_ctor", "fixture_app::local_scope").is_none());
}

/// 같은 ID로 충돌하는 두 트레이트 impl — 매크로가 만든 `b::Tr` impl의
/// 메서드는 `S::<Tr>::m`이라는 같은 문자열 ID를 갖지만 provenance가
/// 없다. syn이 수확한 `a::Tr` 쪽 정점으로 귀속되면 안 된다.
#[test]
fn generated_impl_does_not_steal_sibling_vertex() {
    let d = sem_doc();
    let real = method_at(&d, "fixture_core", "fixture_core/src/lib.rs", 398);
    // a::Tr 디스패치 — syn이 수확한 진짜 메서드 정점으로 간다.
    assert!(call(&d, "fixture_core::dispatch_a", real).is_some_and(|e| e.tentative));
    // b::Tr 디스패치 — 확장 안의 메서드는 정점이 없으니 impl 대상 타입으로.
    assert!(call(&d, "fixture_core::dispatch_b", "fixture_core::S").is_some_and(|e| e.tentative));
    // 충돌하는 a::Tr 정점으로 가는 간선은 만들어지면 안 된다.
    for (module, file, line) in [
        ("fixture_core", "fixture_core/src/lib.rs", 398),
        ("fixture_core::outer_a::duplex", "outer_a/duplex.rs", 9),
        ("fixture_core::outer_b::inner", "outer_a/duplex.rs", 9),
    ] {
        assert!(call(
            &d,
            "fixture_core::dispatch_b",
            method_at(&d, module, file, line)
        )
        .is_none());
    }
}

/// span 보존 생성 메서드 — proc 매크로가 입력 토큰의 위치를 재사용해
/// 만든 `c::Tr` impl 메서드는 이름 앵커까지 `a::Tr`의 진짜 선언과 겹친다.
/// 위치만으로는 구분이 안 되므로 트레이트 정체(`a::Tr` vs `c::Tr`)로
/// 가려야 한다 — `S::<Tr>::m`이 아니라 `S`로 귀속돼야 한다.
#[test]
fn span_preserved_generated_method_does_not_steal() {
    let d = sem_doc();
    assert!(call(&d, "fixture_core::dispatch_c", "fixture_core::S").is_some_and(|e| e.tentative));
    for (module, file, line) in [
        ("fixture_core", "fixture_core/src/lib.rs", 398),
        ("fixture_core::outer_a::duplex", "outer_a/duplex.rs", 9),
        ("fixture_core::outer_b::inner", "outer_a/duplex.rs", 9),
    ] {
        assert!(call(
            &d,
            "fixture_core::dispatch_c",
            method_at(&d, module, file, line)
        )
        .is_none());
    }
}

/// 같은 소스 표기(`impl Tr for S2`)지만 다른 트레이트를 가리키는 생성
/// impl — 확장 안의 `use`가 `Tr`을 `b::Tr`로 가린다. 소스 표기 동등이
/// 해석된 정체의 모순을 덮으면 `S2::<Tr>::m`을 훔친다.
#[test]
fn shadowed_written_trait_does_not_steal() {
    let d = sem_doc();
    assert!(call(
        &d,
        "fixture_core::dispatch_shadow_a",
        "fixture_core::S2::<Tr>::m"
    )
    .is_some_and(|e| !e.tentative));
    assert!(call(&d, "fixture_core::dispatch_shadow_b", "fixture_core::S2").is_some());
    assert!(call(
        &d,
        "fixture_core::dispatch_shadow_b",
        "fixture_core::S2::<Tr>::m"
    )
    .is_none());
}

/// 인자만 다른 제네릭 impl — 해석된 트레이트는 같으므로 소스 표기의
/// 인자 부분으로 가린다. `G<u16>`의 생성 메서드가 `S3::<G>::m`을
/// 훔치면 안 된다.
#[test]
fn generic_arg_written_path_does_not_steal() {
    let d = sem_doc();
    assert!(
        call(&d, "fixture_core::dispatch_g8", "fixture_core::S3::<G>::m")
            .is_some_and(|e| !e.tentative)
    );
    assert!(call(&d, "fixture_core::dispatch_g16", "fixture_core::S3").is_some());
    assert!(call(&d, "fixture_core::dispatch_g16", "fixture_core::S3::<G>::m").is_none());
}

/// 속성 매크로가 익명 const로 감싼 진짜 impl — 확장이 블록을 추가해도
/// 메서드 정점은 syn provenance가 확인되므로 확정 간선을 유지한다.
/// 타입 정점으로 떨어지면 지역성 검사가 진짜 선언을 거절한 것이다.
#[test]
fn const_wrapped_real_impl_keeps_method_vertex() {
    let d = sem_doc();
    let e = call(&d, "fixture_core::wrap_ping", "fixture_core::Cloaked::ping")
        .expect("call edge to the real method vertex");
    assert!(!e.tentative);
    assert!(call(&d, "fixture_core::wrap_ping", "fixture_core::Cloaked").is_none());
}

/// 같은 물리 파일을 두 모듈이 가리킨다 — `outer_a::duplex`와
/// `outer_b::inner`가 같은 `duplex.rs`를 가리키고, `super::` 경로는
/// 문맥마다 다른 정점(`outer_a::probe`/`outer_b::probe`)을 가리킨다.
/// ra가 사이트 def를 임의의 문맥으로 묶으면(`file_to_def().first()`)
/// 잘못된 모듈의 본문이 귀속되고 한쪽 `probe` 간선이 빠진다 —
/// 소유 모듈 대조로 걸러야 한다. 어느 쪽이 먼저 선택되든 두 간선이
/// 다 있어야 한다.
#[test]
fn shared_file_resolves_per_module_context() {
    let d = sem_doc();
    let a = method_at(&d, "fixture_core::outer_a::duplex", "outer_a/duplex.rs", 9);
    let b = method_at(&d, "fixture_core::outer_b::inner", "outer_a/duplex.rs", 9);
    assert_ne!(
        a, b,
        "same file/range under different imports is a different source context"
    );
    assert!(
        call(&d, a, "fixture_core::outer_a::probe").is_some_and(|e| !e.tentative),
        "outer_a::duplex 문맥의 본문이 빠졌다 — 잘못된 문맥 귀속"
    );
    assert!(
        call(&d, b, "fixture_core::outer_b::probe").is_some_and(|e| !e.tentative),
        "outer_b::inner 문맥의 본문이 빠졌다 — 잘못된 문맥 귀속"
    );
    assert!(call(&d, a, "fixture_core::outer_b::probe").is_none());
    assert!(call(&d, b, "fixture_core::outer_a::probe").is_none());
}

/// 원본 impl이 함수형 매크로 호출(`passthrough!`) 안에 숨겨지고,
/// 헤더 span을 위조한 형제 impl(`c::Tr`)이 나란히 나오는 경우 — 확장
/// 트리의 매크로 호출 안을 재귀 확장하지 않으면 위조 사본이 단독 후보로
/// 채택된다. 정점 `S4::<Tr>::m`은 진짜 `a::Tr` 본문의 간선만 가져야 한다.
#[test]
fn hidden_original_forged_sibling_does_not_steal() {
    let d = sem_doc();
    // 위조 사본 본문의 호출 — 절대 귀속되면 안 된다.
    assert!(call(
        &d,
        "fixture_core::S4::<Tr>::m",
        "fixture_core::forged_target"
    )
    .is_none());
    // 진짜 본문의 호출 — syn 폴백이든 정확한 해결이든 있어야 한다
    // (공허 통과 방지 대조).
    assert!(
        call(&d, "fixture_core::S4::<Tr>::m", "fixture_core::a::probe").is_some(),
        "real body's call edge must exist"
    );
    // 위조 사본이 단독 후보로 채택되면 그 def가 사이트에 대입되고,
    // `syn_backed`를 통과해 `dispatch_c`(dyn c::Tr)에서 진짜 `a::Tr`
    // 정점 `S4::<Tr>::m`을 훔친다 — 이 간선의 부재가 중첩 확장 재귀를
    // 실제로 구분한다. 걸러지면 impl 소유 타입 `S4`로 폴백한다.
    assert!(call(&d, "fixture_core::dispatch_c", "fixture_core::S4::<Tr>::m").is_none());
    assert!(
        call(&d, "fixture_core::dispatch_c", "fixture_core::S4").is_some(),
        "forged impl must fall back to its owner type vertex"
    );
}

/// 원본 impl이 `#[emit_args(..)]`의 인자 토큰 안에 숨겨지는 변형 —
/// 확장 트리에서 보이는 fn이 없는 아이템의 속성 매크로도 재귀 확장해야
/// 후보 집합이 완전하다.
#[test]
fn hidden_in_attr_args_forged_sibling_does_not_steal() {
    let d = sem_doc();
    assert!(call(
        &d,
        "fixture_core::S5::<Tr>::m",
        "fixture_core::forged_target"
    )
    .is_none());
    assert!(
        call(&d, "fixture_core::S5::<Tr>::m", "fixture_core::a::probe").is_some(),
        "real body's call edge must exist"
    );
    // 위조 사본이 단독 후보로 채택되면 dyn c::Tr 디스패치가 진짜 정점을
    // 훔친다 — 부재 단언이 아이템 속성 매크로 재귀를 실제로 구분한다.
    assert!(call(&d, "fixture_core::dispatch_c", "fixture_core::S5::<Tr>::m").is_none());
    assert!(
        call(&d, "fixture_core::dispatch_c", "fixture_core::S5").is_some(),
        "forged impl must fall back to its owner type vertex"
    );
}

/// `#[path]`가 비-`mod.rs` 파일(`single.rs`) 안에 있으면 기준은
/// 파일 디렉터리(`src/`)다 — `module_dir`(`src/single/`)을 쓰면
/// `sibling.rs`를 못 찾아 `inner` 모듈이 통째로 빠진다.
#[test]
fn path_attr_in_non_mod_rs_uses_file_dir() {
    let d = syn_doc();
    assert!(
        d.vertices
            .iter()
            .any(|v| v.id == "fixture_core::single::inner::right_file"),
        "#[path] base dir must be the file's directory"
    );
}

/// fn 안 `#[path]` 모듈 — 같은 파일을 가리키는 지역 모듈의 정의는
/// 원본 위치가 모듈 선언과 같다. 지역 정의가 `fixture_core::shared::*`
/// 정점으로 귀속되면 모듈 선언을 훔치는 것이다.
/// 대조군: 모듈 레벨 `shared`의 같은 호출은 정점으로 확정 해석된다 —
/// 정점이 실재함과 해석이 동작함을 보인다.
#[test]
fn fn_local_path_module_does_not_steal() {
    let d = sem_doc();
    // 대조군 — 모듈 레벨 shared의 같은 정의들은 정점으로 해석된다.
    assert!(call(
        &d,
        "fixture_core::use_shared",
        "fixture_core::shared::Shared::val"
    )
    .is_some_and(|e| !e.tentative));
    assert!(call(
        &d,
        "fixture_core::use_shared",
        "fixture_core::shared::helper"
    )
    .is_some_and(|e| !e.tentative));
    // 지역 모듈의 같은 호출은 그 정점으로 가면 안 된다 — 다른 이름
    // (local_shared)도, 같은 이름(shared — 정규 ID까지 겹침)도 안 된다.
    for from in [
        "fixture_core::local_shadowed",
        "fixture_core::local_shadowed_same_name",
    ] {
        assert!(
            !d.edges
                .iter()
                .any(|e| e.from == from && e.to.starts_with("fixture_core::shared")),
            "block-local module must not steal module vertices ({from})"
        );
    }
}

/// `impl Gen<u8>`/`impl Gen<u16>` — 정점 ID는 같고 본문은 다르다.
/// 인덱스가 한 항목만 저장하면 다른 쪽 본문의 간선이 빠진다.
/// 메서드 호출의 *확정* 간선으로 검증한다 — syn 폴백은 메서드 호출을
/// 추정으로만 만들어 같은 단언을 위조할 수 없다.
#[test]
fn generic_impls_have_distinct_source_ids_and_exact_bodies() {
    let d = sem_doc();
    let methods: Vec<_> = d
        .vertices
        .iter()
        .filter(|v| v.id.starts_with("fixture_core::Gen::") && v.id.ends_with("::pick"))
        .collect();
    assert_eq!(methods.len(), 2);
    assert_ne!(methods[0].id, methods[1].id);
    for method in methods {
        let (expected, other) = if method.position.as_deref().unwrap().ends_with(":500") {
            (
                "fixture_core::Used::doubled",
                "fixture_core::Used::quadrupled",
            )
        } else {
            assert!(method.position.as_deref().unwrap().ends_with(":506"));
            (
                "fixture_core::Used::quadrupled",
                "fixture_core::Used::doubled",
            )
        };
        assert!(call(&d, &method.id, expected).is_some_and(|e| !e.tentative));
        assert!(call(&d, &method.id, other).is_none());
    }
}

/// 익명 const 안의 생성 impl(serde_derive 패턴) — self 타입이 모듈
/// 레벨이면 디스패치 후보로 유효해 impl 대상 타입으로 귀속된다.
#[test]
fn const_wrapped_generated_impl_keeps_owner() {
    let d = sem_doc();
    assert!(
        call(&d, "fixture_core::dyn_dispatch", "fixture_core::IntOrFloat")
            .is_some_and(|e| e.tentative)
    );
}

/// 매크로가 함수 안에서 만든 지역 타입 — 확장 구문만으로는 감싼 함수가
/// 안 보이지만, 호출의 impl owner가 모듈 레벨 같은-이름 정점으로 귀속되면
/// 안 된다.
#[test]
fn macro_generated_local_type_does_not_collide() {
    let d = sem_doc();
    // 생성자 참조와 생성 메서드 호출 둘 다 모듈 정점으로 새면 안 된다.
    assert!(!d
        .edges
        .iter()
        .any(|e| e.from == "fixture_core::gen_local" && e.to.starts_with("fixture_core::Shadow")));
}

/// 속성 매크로가 직접 붙은 fn — 확장은 소비된 속성을 빼므로 ra의 아이템
/// 범위가 syn보다 짧다. provenance 대조는 이름 토큰 앵커여야 한다.
#[test]
fn attr_macro_fn_keeps_provenance() {
    let d = sem_doc();
    assert!(
        call(&d, "fixture_core::call_kept", "fixture_core::kept_fn").is_some_and(|e| !e.tentative)
    );
}

/// 메서드 정점도 ADT owner도 없는 impl — 후보를 조용히 버리면
/// limitation이 거짓말을 하므로 디스패치 후보 전용 카운터로 세어져야 한다.
/// fixture에서 표현 불가 후보는 정확히 하나다: `impl Primitive for u8`.
/// (`impl<T: ?Sized> Poke for T` 같은 빈 blanket impl은 디스패치가
/// 트레이트 기본 구현 정점으로 해석되므로 후보가 표현 가능하다.)
#[test]
fn unrepresentable_candidate_is_counted() {
    let d = sem_doc();
    // 트레이트 선언점에는 추정 간선이 간다.
    assert!(call(
        &d,
        "fixture_core::prim_dispatch",
        "fixture_core::Primitive::hit"
    )
    .is_some_and(|e| e.tentative));
    // 표현 불가 후보는 간선이 아니라 전용 limitation으로 실측된다 —
    // 무관한 external 경로가 이 단언을 통과시키지 않게 수치를 고정한다.
    let n = d
        .limitations
        .iter()
        .find_map(|l| {
            l.split_once(" trait-dispatch candidates have no graph vertex")
                .and_then(|(n, _)| n.parse::<usize>().ok())
        })
        .expect("unrepresentable-candidate limitation");
    assert_eq!(n, 1, "u8 primitive impl only");
}

#[test]
fn syn_mode_still_fans_out() {
    // 기본 모드 계약은 그대로 — 같은-이름 팬아웃이 추정 간선으로 남는다.
    let s = syn_doc();
    let e = call(
        &s,
        "fixture_app::main",
        "fixture_core::Used::<Greet>::greet",
    )
    .expect("syntactic fan-out edge");
    assert!(e.tentative);
    assert!(
        call(&s, "fixture_app::main", "fixture_core::Other::greet").is_some_and(|e| e.tentative)
    );
}

/// 확장 트리 안의 fn 아이템에 달린 속성 매크로 — `ancestors()`가 자기
/// 자신을 포함하면 fn 캐리어가 "fn 본문 안"으로 오인돼 속성이
/// 건너뛰어진다. 엄밀 조상만 봐야 원본 사본이 보인다.
#[test]
fn fn_carrier_attr_macro_still_expands() {
    let d = sem_doc();
    assert!(call(
        &d,
        "fixture_core::S6::<Tr>::m",
        "fixture_core::forged_target"
    )
    .is_none());
    assert!(
        call(&d, "fixture_core::S6::<Tr>::m", "fixture_core::a::probe").is_some(),
        "real body's call edge must exist"
    );
    assert!(call(&d, "fixture_core::dispatch_c", "fixture_core::S6::<Tr>::m").is_none());
    assert!(
        call(&d, "fixture_core::dispatch_c", "fixture_core::S6").is_some(),
        "forged impl must fall back to its owner type vertex"
    );
}

/// derive 출력(`mod dup_hid` 안의 `fn m`)이 숨은 후보다 — derive를
/// 확장하지 않으면 위조 형제가 단독 후보로 채택된다. derive 확장이
/// 두 번째 앵커 후보를 드러내면 소유권은 애매로 빠진다.
#[test]
fn derive_hidden_candidate_does_not_steal() {
    let d = sem_doc();
    assert!(call(
        &d,
        "fixture_core::S7::<Tr>::m",
        "fixture_core::forged_target"
    )
    .is_none());
    assert!(
        call(&d, "fixture_core::S7::<Tr>::m", "fixture_core::a::probe").is_some(),
        "real body's call edge must exist"
    );
    assert!(call(&d, "fixture_core::dispatch_c", "fixture_core::S7::<Tr>::m").is_none());
    assert!(
        call(&d, "fixture_core::dispatch_c", "fixture_core::S7").is_some(),
        "forged impl must fall back to its owner type vertex"
    );
}

/// 죽은 `cfg_attr` 안의 속성 — inert 등록부에는 있지만 안쪽 속성의
/// 인자 토큰은 평가 없이는 검증할 수 없다. 미평가 cfg_attr를 inert로
/// 건너뛰면 위조 형제가 단독 후보가 된다.
#[test]
fn dormant_cfg_attr_fails_closed() {
    let d = sem_doc();
    assert!(call(
        &d,
        "fixture_core::S9::<Tr>::m",
        "fixture_core::forged_target"
    )
    .is_none());
    assert!(
        call(&d, "fixture_core::S9::<Tr>::m", "fixture_core::a::probe").is_some(),
        "real body's call edge must exist"
    );
    assert!(call(&d, "fixture_core::dispatch_c", "fixture_core::S9::<Tr>::m").is_none());
    assert!(
        call(&d, "fixture_core::dispatch_c", "fixture_core::S9").is_some(),
        "forged impl must fall back to its owner type vertex"
    );
}

/// 인라인 조상의 `#[path]` 오버라이드 — `mod nest { #[path="deep"]
/// mod inner { #[path="leaf.rs"] mod leaf; } }`에서 leaf의 기준
/// 디렉터리는 `src/nest/inner`가 아니라 `src/nest/deep`이다. 조상의
/// `#[path]`를 무시하면 leaf 모듈이 통째로 빠진다.
#[test]
fn inline_path_attr_overrides_dir() {
    let d = syn_doc();
    assert!(
        d.vertices
            .iter()
            .any(|v| v.id == "fixture_core::nest::inner::leaf::leaf_probe"),
        "inline ancestor's #[path] must override the dir segment"
    );
    assert!(call(
        &d,
        "fixture_core::call_leaf",
        "fixture_core::nest::inner::leaf::leaf_probe"
    )
    .is_some());
}

/// 활성 매크로 호출 앞의 미검증 속성 — dormant `cfg_attr` 안에 원본
/// 사본이 있고 활성 `emit_args`는 위조 형제만 emit한다. 아이템 전체
/// `is_attr_macro_call`은 true지만 `cfg_attr` 자신은 호출이 아니다 —
/// 속성 단위 판별 없이는 위조가 단독 후보로 스틸한다.
#[test]
fn unverifiable_attr_before_macro_call_fails_closed() {
    let d = sem_doc();
    assert!(call(
        &d,
        "fixture_core::S8::<Tr>::m",
        "fixture_core::forged_target"
    )
    .is_none());
    assert!(
        call(&d, "fixture_core::S8::<Tr>::m", "fixture_core::a::probe").is_some(),
        "real body's call edge must exist"
    );
    assert!(call(&d, "fixture_core::dispatch_c", "fixture_core::S8::<Tr>::m").is_none());
    assert!(
        call(&d, "fixture_core::dispatch_c", "fixture_core::S8").is_some(),
        "forged impl must fall back to its owner type vertex"
    );
}

/// 확장 출력 안의 `#[cfg]`가 달린 무관한 아이템 — cfg는 inert 내장
/// 속성인데 전용 Meta 변형이라 path()가 None이다. 정체 불명으로
/// 오인해 후보 탐색 전체가 애매해지면 안 된다.
#[test]
fn cfg_attr_on_sibling_item_is_inert() {
    let d = sem_doc();
    // `self.probe2()`는 semantic 해석이 필요한 메서드 호출이다 — cfg가
    // 오인돼 사이트 해석이 애매해지면 syn 팬아웃의 tentative로 떨어진다.
    let e = call(
        &d,
        "fixture_core::S10::<Tr>::m",
        "fixture_core::S10::probe2",
    )
    .expect("real body's call edge must exist");
    assert!(
        !e.tentative,
        "cfg-annotated sibling must not lose ownership"
    );
}

/// 비-mod.rs 파일 안 인라인 조상의 `#[path]` — `single.rs`의
/// `#[path="pathdir"] mod pin`은 `src/single/pathdir/`가 아니라
/// `src/pathdir/`를 자식 기준으로 한다(rustc 규칙 — 파일에 직접
/// 선언된 `#[path]`는 파일 디렉터리 기준).
#[test]
fn non_mod_rs_inline_path_attr_uses_file_dir() {
    let d = syn_doc();
    assert!(
        d.vertices
            .iter()
            .any(|v| v.id == "fixture_core::single::pin::pin_leaf::pv"),
        "inline #[path] in non-mod.rs file must resolve at the file's dir"
    );
    assert!(call(
        &d,
        "fixture_core::single::call_pin",
        "fixture_core::single::pin::pin_leaf::pv"
    )
    .is_some());
}

/// 인라인 `#[path]` 조상 아래의 일반 파일 자식도 오버라이드된 기준
/// 디렉터리를 따라간다 — `src/pathdir/pin_plain.rs`다.
#[test]
fn plain_child_under_inline_path_attr_uses_overridden_dir() {
    let d = syn_doc();
    assert!(
        d.vertices
            .iter()
            .any(|v| v.id == "fixture_core::single::pin::pin_plain::pw"),
        "plain file child under #[path] inline must use the overridden dir"
    );
    assert!(call(
        &d,
        "fixture_core::single::call_pin",
        "fixture_core::single::pin::pin_plain::pw"
    )
    .is_some());
}

/// `#[path]`로 로드된 파일은 자기 디렉터리를 자식 기준으로 소유한다
/// — `loaded.rs` 안의 `mod inline`은 `src/ploaded/inline/`이지
/// `src/ploaded/loaded/inline/`이 아니다(rustc 실증).
#[test]
fn path_loaded_file_owns_its_dir() {
    let d = syn_doc();
    assert!(
        d.vertices
            .iter()
            .any(|v| v.id == "fixture_core::single::pmod::inline::leaf::pl"),
        "children of a #[path]-loaded file resolve under the file's dir"
    );
    assert!(call(
        &d,
        "fixture_core::single::call_pin",
        "fixture_core::single::pmod::call_leaf"
    )
    .is_some());
}
/// cfg_attr로 활성화된 호출 뒤의 메타는 그 호출의 입력 토큰이다 —
/// 호출 확인 즉시 중단하지 않으면 뒤 메타를 invoc와 대조해 틀리고
/// 사이트 전체가 애매로 빠진다.
#[test]
fn trailing_meta_after_invoc_stays_input() {
    let d = sem_doc();
    let e = call(
        &d,
        "fixture_core::S11::<Tr>::m",
        "fixture_core::S11::probe3",
    )
    .expect("real body's call edge must exist");
    assert!(
        !e.tentative,
        "meta after the invocation must be treated as its input"
    );
}

/// 인라인 모듈의 `#![cfg_attr]` 안에 숨은 미검증 토큰 — 내부 속성을
/// 분류하지 않으면 위조 사본이 단독 후보로 스틸한다.
#[test]
fn inner_cfg_attr_fails_closed() {
    let d = sem_doc();
    assert!(call(
        &d,
        "fixture_core::S12::<Tr>::m",
        "fixture_core::forged_target"
    )
    .is_none());
    assert!(call(&d, "fixture_core::dispatch_c", "fixture_core::S12::<Tr>::m").is_none());
    assert!(
        call(&d, "fixture_core::dispatch_c", "fixture_core::S12").is_some(),
        "forged impl must fall back to its owner type vertex"
    );
}

#[path = "support/fan_out.rs"]
mod fan_out;

/// `from` 본문이 단 추정(tentative) call 간선의 대상 — 정렬한 목록이다.
fn tentative_calls(d: &Document, from: &str) -> Vec<String> {
    let mut found: Vec<String> = d
        .edges
        .iter()
        .filter(|e| e.from == from && e.kind == EdgeKind::Call && e.tentative)
        .map(|e| e.to.clone())
        .collect();
    found.sort();
    found
}

/// 의미 해석 모드도 syn 수확과 같은 의존 폐포로 이름 팬아웃을 좁힌다 — ra가 수신자 타입을 모르는
/// 호출의 팬아웃(엔진)과 엔진이 못 보는 본문(기본 feature가 끈 `#[cfg(feature)]` 함수)의 syn 폴백이
/// 같은 규칙이다. 모드에 따라 같은 호출이 무관한 크레이트로 간선을 내면 정확도를 올린다는 계약이
/// 거꾸로 된다. 제네릭 수신자의 트레이트 호출은 impl 행렬이 펼친다(다른 크레이트의 impl 포함).
#[test]
fn name_fan_out_stays_within_the_calling_crates_dependencies() {
    let dir = fan_out::write_workspace("sem");
    let d = source::load(
        &dir,
        &Options {
            symbol_level: true,
            semantic: true,
            ..Default::default()
        },
    )
    .expect("semantic fan-out workspace load failed");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(tentative_calls(&d, "app::calls"), ["dep::D::get"]);
    assert_eq!(
        tentative_calls(&d, "app::hooks"),
        ["app::Hook::fire", "other::O::<Hook>::fire"]
    );
    assert_eq!(
        tentative_calls(&d, "app::tuned"),
        ["dep::D::get", "opt::P::tune"]
    );
    assert_eq!(
        tentative_calls(&d, "app::tests::probed"),
        ["testdep::T::probe"]
    );
    assert_eq!(tentative_calls(&d, "tool_cli::turn"), ["tool::K::knob"]);
    assert!(
        d.limitations.iter().any(|l| l == fan_out::OUT_OF_REACH),
        "{:?}",
        d.limitations
    );
}

/// 캐시 유무에 따라 정점이 달라지지 않는다. `#[cfg]`로 갈린 `#[path]` 선언의 두 파일이 비어 있을 때 만든
/// 캐시는, 정점이 없던 `real.inc`에 함수를 더한 뒤 적중하면 안 된다 — 예전에는 `--no-cache`에만 `added`가 있었다.
#[test]
fn semantic_cache_misses_when_a_read_file_without_vertices_changes() {
    let dir = std::env::temp_dir().join(format!("rustograph-sem-readcache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let dir = dir.canonicalize().unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='semread'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.rs"),
        "#[cfg(test)]\n#[path = \"fake.rs\"]\nmod backend;\n#[cfg(not(test))]\n#[path = \"real.inc\"]\nmod backend;\nfn main() {}\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/fake.rs"), "").unwrap();
    std::fs::write(dir.join("src/real.inc"), "").unwrap();
    let load = |cache: bool| {
        source::load(
            &dir,
            &Options {
                symbol_level: true,
                semantic: true,
                cache,
                ..Default::default()
            },
        )
    };
    let has_added = |d: &Document| d.vertices.iter().any(|v| v.id.ends_with("::added"));
    let first = load(true);
    let cache_file = dir.join(".rustograph/semantic-cache.json");
    let cached = cache_file.is_file();
    std::fs::write(dir.join("src/real.inc"), "pub fn added() {}\n").unwrap();
    let (again, fresh) = (load(true), load(false));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!has_added(&first.unwrap()));
    assert!(cached, "the first run writes the cache");
    assert!(
        has_added(&fresh.unwrap()),
        "--no-cache sees the new function"
    );
    assert!(has_added(&again.unwrap()), "the cached run must see it too");
}

/// 수확 때 파일이 없던 조건부 `mod child;`의 파일이 나중에 생겨도 캐시 유무에 따라 정점이 달라지지 않는다.
/// 그 파일이 지문 걷기가 들어가지 않는 숨김 디렉터리(`#[path = ".generated"]`)에 생기면 키는 그대로다 — 예전에는
/// `--no-cache`에만 `child`와 `added`가 있었다.
#[test]
fn semantic_cache_misses_when_a_missing_module_file_is_created() {
    let dir = std::env::temp_dir().join(format!("rustograph-sem-probed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let dir = dir.canonicalize().unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='semprobed'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.rs"),
        "#[path = \".generated\"]\nmod api {\n    #[cfg(test)]\n    pub mod child;\n}\nfn main() {}\n",
    )
    .unwrap();
    let load = |cache: bool| {
        source::load(
            &dir,
            &Options {
                symbol_level: true,
                semantic: true,
                cache,
                ..Default::default()
            },
        )
    };
    let has = |d: &Document, id: &str| d.vertices.iter().any(|v| v.id == id);
    let first = load(true);
    let cached = dir.join(".rustograph/semantic-cache.json").is_file();
    std::fs::create_dir_all(dir.join("src/.generated")).unwrap();
    std::fs::write(dir.join("src/.generated/child.rs"), "pub fn added() {}\n").unwrap();
    let (again, fresh) = (load(true), load(false));
    let _ = std::fs::remove_dir_all(&dir);
    let (first, again, fresh) = (first.unwrap(), again.unwrap(), fresh.unwrap());
    assert!(!has(&first, "semprobed::api::child"));
    assert!(cached, "the first run writes the cache");
    for (label, doc) in [("--no-cache", &fresh), ("cached", &again)] {
        assert!(has(doc, "semprobed::api::child"), "{label}");
        assert!(has(doc, "semprobed::api::child::added"), "{label}");
    }
}

/// `--target`은 의미 해석에도 닿는다 — 호스트 설정으로 푼 본문을 다른 타깃의 확정 간선으로 쓰지 않는다.
/// `#[cfg(unix)] use u::pick;`과 windows 쪽이 갈린 호출은 요청한 타깃의 대안에 붙는다. 예전에는 타깃을 주어도
/// 호스트의 `pick` 하나만 조건 없이 확정했고, 두 함수가 모두 무조건부라 사후 타깃 필터로도 고쳐지지 않았다.
#[test]
fn semantic_resolution_follows_the_requested_target() {
    let (other, wanted, host_pick) = if cfg!(windows) {
        (
            "x86_64-unknown-linux-gnu",
            "semtarget::u::pick",
            "semtarget::w::pick",
        )
    } else {
        (
            "x86_64-pc-windows-msvc",
            "semtarget::w::pick",
            "semtarget::u::pick",
        )
    };
    let dir = std::env::temp_dir().join(format!("rustograph-sem-target-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    // 의미 엔진은 정규화된 경로로 본문을 맞춘다 — 링크를 거친 임시 경로(`/var` → `/private/var`)면 본문이
    // syn 폴백으로 떨어져 이 검사가 엔진을 보지 못한다.
    let dir = dir.canonicalize().unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='semtarget'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.rs"),
        "mod u { pub fn pick() {} }\nmod w { pub fn pick() {} }\n#[cfg(unix)]\nuse u::pick;\n#[cfg(windows)]\nuse w::pick;\nfn main() { pick() }\n",
    )
    .unwrap();
    let load = |target: Option<&str>| {
        source::load(
            &dir,
            &Options {
                symbol_level: true,
                semantic: true,
                cache: false,
                target: target.map(str::to_string),
                ..Default::default()
            },
        )
    };
    let (host, cross) = (load(None), load(Some(other)));
    let _ = std::fs::remove_dir_all(&dir);
    let (host, cross) = (host.unwrap(), cross.unwrap());
    for doc in [&host, &cross] {
        assert!(
            doc.limitations
                .iter()
                .any(|l| l.starts_with("semantic analysis: 1 call/reference edges resolved")),
            "the engine must resolve main's body: {:?}",
            doc.limitations
        );
    }
    assert!(call(&host, "semtarget::main", host_pick).is_some());
    assert!(
        call(&cross, "semtarget::main", wanted).is_some(),
        "{:?}",
        cross.edges
    );
    assert!(
        call(&cross, "semtarget::main", host_pick).is_none(),
        "the host alternative must not be a firm edge for {other}"
    );
}

/// ra가 해석하지 못한 같은 메서드 호출은 이름 팬아웃 예산을 한 번만 쓴다 — 되풀이한 `x.go()`가 예산을 비워 뒤의
/// `x.stop()`이 간선을 잃으면 안 된다. unsafe 안팎의 호출은 다른 간선이라 따로 펼친다.
#[test]
fn repeated_unresolved_calls_spend_the_fan_out_budget_once() {
    use rustograph::sem::{Engine, OwnerSite, Site, Stats};
    /// 수확 하나가 달 수 있는 팬아웃 간선 수 — `fanout::MAX_EDGES`다.
    const BUDGET: usize = 1 << 22;
    let dir = std::env::temp_dir().join(format!("rustograph-sem-budget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let dir = dir.canonicalize().unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='sembudget'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    let src = "pub fn call(x: Missing) { x.go(); x.go(); x.stop(); unsafe { x.stop(); } }\n";
    let file = dir.join("src/lib.rs");
    std::fs::write(&file, src).unwrap();
    let range = 0..src.trim_end().len();
    let sites = std::collections::BTreeMap::from([(
        "sembudget::call".to_string(),
        vec![Site {
            file: file.clone(),
            range: range.clone(),
            module: "sembudget".to_string(),
        }],
    )]);
    let engine = Engine::load(&dir, &sites, None).expect("semantic workspace load failed");
    let index = std::collections::BTreeMap::from([
        (
            "go".to_string(),
            vec!["sembudget::A::go".to_string(), "sembudget::B::go".into()],
        ),
        ("stop".to_string(), vec!["sembudget::A::stop".to_string()]),
    ]);
    let ids = ["sembudget::A::go", "sembudget::B::go", "sembudget::A::stop"].into();
    let mut stats = Stats {
        fan_out_edges: BUDGET - 4,
        ..Stats::default()
    };
    let edges = engine
        .body_edges(
            &OwnerSite {
                id: "sembudget::call",
                cfg: &None,
                file: &file,
                range: &range,
                krate: "sembudget",
                module: "sembudget",
            },
            &ids,
            &index,
            &mut stats,
        )
        .expect("the engine does not know the body");
    let _ = std::fs::remove_dir_all(&dir);
    let found: Vec<(&str, bool)> = edges.iter().map(|e| (e.to.as_str(), e.unsafe_)).collect();
    assert_eq!(
        found,
        [
            ("sembudget::A::go", false),
            ("sembudget::B::go", false),
            ("sembudget::A::stop", false),
            ("sembudget::A::stop", true),
        ]
    );
    assert_eq!((stats.fanned, stats.over_budget), (4, 0));
    assert_eq!(stats.fan_out_edges, BUDGET);
}
