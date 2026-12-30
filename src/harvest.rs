//! syn AST에서 정점과 간선을 수확한다.
//!
//! 구문 수준 수확이라 할 수 있는 것과 없는 것을 구분한다: 경로 호출·use·impl은
//! 정확히 해석되고, 메서드 호출(`x.m()`)은 타입이 없어 이름 팬아웃으로
//! 과대 근사한다 — 오탐은 "살아 있다" 쪽으로만 기울게 하는 계약이다. 후보 규칙과
//! 그 예외(폭 상한을 넘는 호출은 간선 없이 센다)는 [`crate::fanout`]에 있다.

use crate::fanout::{self, Fanned};
use crate::graph::{Edge, EdgeKind, Kind, Vertex};
use crate::modtree::{
    cfg_contradicts, cfg_of, crate_of, declared_under, parent_of, with_import_cfg, DepCrates,
    ModTree, Ns, Resolved, EXTERN_ROOT,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::parse::Parser;
use syn::spanned::Spanned;
use syn::visit::Visit;

pub(crate) mod identity;
mod locals;

/// 수확 중간 산출물 — 문서 조립 전의 실측 카운터.
#[derive(Default)]
pub struct Harvest {
    /// 해석에 실패한 경로 수 — 외부 참조 limitation의 실측값.
    pub unresolved_paths: usize,
    /// 이름 팬아웃으로 해석한 메서드 호출 수.
    pub fanned_method_calls: usize,
    /// 같은 이름 메서드가 전부 호출 크레이트의 의존 폐포 밖 크레이트의 고유·트레이트 선언 메서드라
    /// 팬아웃 간선을 달지 않은 메서드 호출 수 — 그런 메서드는 정적으로 호출할 수 없다.
    pub out_of_reach_method_calls: usize,
    /// 좁힌 후보가 팬아웃 폭 상한을 넘어 간선을 달지 않은 메서드 호출 수 — 그 이름의 메서드를
    /// 살려 두지 못하므로 limitation이 dead·도달성에 닿는 영향을 알린다.
    pub capped_method_calls: usize,
    /// 그 호출들의 메서드 이름(중복 없음).
    pub capped_method_names: BTreeSet<String>,
    /// 지금까지 단 이름 팬아웃 간선 수 — 총량 예산(`fanout::MAX_EDGES`)을 본문 사이에 이어 센다.
    pub fan_out_edges: usize,
    /// 총량 예산을 넘겨 간선을 달지 않은 메서드 호출 수 — 폭 상한처럼 그 이름의 메서드를 살려 두지 못한다.
    pub over_budget_method_calls: usize,
    /// 그 호출들의 메서드 이름(중복 없음).
    pub over_budget_method_names: BTreeSet<String>,
    /// `macro_rules!` 본문의 이름 가운데 워크스페이스에 같은 이름의 아이템이 있지만 매크로를 정의한 모듈에서
    /// 풀리지 않은 것의 수 — 펼친 자리에서만 풀리는 이름이라 간선이 없다.
    pub unlinked_macro_names: usize,
    /// 외부/std 매크로 호출 수(유령 정점 없이 생략).
    pub external_macros: usize,
    /// cfg 조건부로 포함한 아이템 수.
    pub cfg_items: usize,
    /// 속성 목록을 Meta로 읽지 못한 cfg_attr 수 — 안쪽 경로가 참조로
    /// 잡히지 않았으니 속성으로만 쓰는 dep이 미사용으로 보일 수 있다.
    pub unparsed_attrs: usize,
    /// self 타입이 워크스페이스 정점이 아닌 impl 블록 수(`impl Tr for String`, blanket
    /// `impl<T> Tr for T`, `impl Tr for &Local`) — 메서드 정점이 없어 본문을 대신 소유시킨다.
    pub foreign_self_impls: usize,
    /// 아이템 위치의 매크로 호출 수(`impl_op!(u8);`, `thread_local! { .. }`) — 펼치지 않으므로 그것이
    /// 만드는 아이템과 그 안에서만 이름 붙는 아이템에는 간선이 없다.
    pub item_macros: usize,
    /// 입력 — `#[cfg]`가 붙은 메서드 정점의 ID → 그 조건. 본문 수확 전에 호출자가 채운다. 조건부 고유
    /// 메서드는 그 조건이 켜진 빌드에서만 같은 이름의 트레이트 구현을 가린다(`impl S { #[cfg(test)] fn
    /// ping() {} }` 옆의 `impl Tr for S`는 일반 빌드에서 `S::ping()`의 대상이다). 비어 있으면 모든
    /// 고유 메서드를 조건 없는 것으로 본다.
    pub conditional_methods: BTreeMap<String, String>,
}

/// 한 모듈의 아이템 목록을 정점으로 만든다(1패스 — 선언만).
/// 반환값: (이 모듈이 만든 정점들, 이 모듈의 impl 블록들).
pub struct ModuleDecls<'a> {
    pub vertices: Vec<Vertex>,
    pub impls: Vec<ImplBlock<'a>>,
    /// fn/method/const/static/macro 본문을 담은 항목(2패스용).
    pub bodies: Vec<BodyItem<'a>>,
    /// 아이템 속성의 경로 참조 — `#[dep::attr]`, `#[derive(dep::X)]`.
    /// 해석은 임포트가 채워진 뒤 2패스에서 한다.
    pub attr_refs: Vec<AttrRef>,
    /// #[no_mangle]·proc_macro 같은 외부 호출 진입점 — 항상 보존 루트.
    pub entry_roots: Vec<String>,
    /// #[test]/#[bench] 진입점 — --tests일 때만 보존 루트가 된다.
    pub test_roots: Vec<String>,
    /// 본문이 없는 소유 아이템(struct·enum·union·trait·macro_rules)의 소스
    /// 범위 — persistence 사실을 감싸는 그래프 정점으로 귀속할 때 쓴다.
    /// 본문 아이템의 범위는 BodyItem이 이미 들고 있다.
    pub owner_spans: Vec<OwnerSpan>,
    /// 본문 밖 선언이 담은 경로 참조 — 필드 타입, 타입 별칭 우변, struct·enum·union·별칭 제네릭의 bound·기본값·
    /// where 절, `macro_rules!` 정의 본문. 해석은 임포트가 채워진 뒤 2패스에서 [`decl_edges`]가 한다.
    pub decl_refs: Vec<DeclRef>,
    /// 트레이트 연관 상수의 기본 초기식(`trait T { const N: usize = f(); }`) — 상수 자신의 정점이 없어
    /// 트레이트가 소유한다. 버리면 초기식에서만 부르는 함수가 rustc 경고 없이 unreachable이었다.
    pub assoc_bodies: Vec<BodyItem<'a>>,
}

impl<'a> ModuleDecls<'a> {
    /// 같은 모듈의 다른 선언 묶음 `other`를 이어 붙인다.
    pub(crate) fn absorb(&mut self, mut other: ModuleDecls<'a>) {
        self.vertices.append(&mut other.vertices);
        self.impls.append(&mut other.impls);
        self.bodies.append(&mut other.bodies);
        self.assoc_bodies.append(&mut other.assoc_bodies);
        self.attr_refs.append(&mut other.attr_refs);
        self.entry_roots.append(&mut other.entry_roots);
        self.test_roots.append(&mut other.test_roots);
        self.owner_spans.append(&mut other.owner_spans);
        self.decl_refs.append(&mut other.decl_refs);
    }
}

/// 본문 밖 선언이 담은 경로 참조 하나.
///
/// struct·enum·union 필드의 타입은 그 타입이 쓰는 타입이다 — 모으지 않으면 DTO 필드로만 쓰는
/// 타입이 unreachable로 보이고, 필드가 다른 모듈을 가리키는 의존이 규칙·순환에서 사라진다. 타입 별칭
/// 우변(`type A = B;`)도 같다 — 별칭을 거친 쓰임은 우변 타입의 쓰임이다. struct·enum·union·별칭 제네릭의
/// bound·기본값·where 절도 그 선언이 이름 붙이는 것이라 같은 소유자로 모은다.
/// `macro_rules!` 정의 본문의 경로(`$crate::m::f`)는 매크로를 펼친 곳에서 쓰이는 이름이라 확정
/// 사용이 아니다 — 추정(tentative) 간선으로 dead·도달성에만 쓰인다.
#[derive(Debug, Clone)]
pub struct DeclRef {
    /// 참조를 소유한 정점 ID — 필드·제네릭이면 그 타입, 별칭 우변이면 그 별칭, 매크로 본문이면 그 매크로.
    pub owner: String,
    /// 경로를 해석할 모듈 — 선언이 사는 모듈이다.
    pub module: String,
    /// 경로 세그먼트(`$crate`는 `crate`로 바꿔 둔다).
    pub path: Vec<String>,
    /// 소유 아이템과 필드·배리언트의 `#[cfg]`를 합친 조건.
    pub cfg: Option<String>,
    /// 쓰임이 확정되지 않은 참조인가 — 매크로 본문이면 true다.
    pub tentative: bool,
    /// 경로가 놓인 자리 — 어느 이름공간에서 해석할지 정한다.
    pub slot: DeclSlot,
    /// 첫 세그먼트가 선언 모듈에 묶이지 않았을 때 크레이트 루트의 같은 이름 아이템으로 넘어가 찾는가. 필드 타입·별칭
    /// 우변·매크로 본문은 참(예전 해석 그대로)이다. 제네릭 bound·기본값·where 절은 거짓이다 — bound는 prelude
    /// 트레이트(`I: Iterator`)와 `F: FnMut() -> Result<u8, io::Error>`를 흔히 이름 붙이는 자리라, 넘어가면 하위 모듈의
    /// 그 이름이 크레이트 루트의 `trait Iterator`·`type Result<T>`로 거짓 간선을 달았다(rustc는 prelude로 푼다).
    pub root_fallback: bool,
    /// 경로가 앞 `::`로 시작하는가 — [`path_segments`]가 버리는 구문 사실이다. `root_fallback`이 거짓인 자리(제네릭
    /// bound)에서 쓴다: 2015 판에서 `::Tr`은 크레이트 루트 경로라 크레이트 루트에서 찾고([`ModTree::edition_2015`]), 2018
    /// 판 이후의 `::dep`은 외부 크레이트라 선언 모듈의 같은 이름 아이템을 보지 않는다. 필드 타입·별칭 우변·매크로 본문은
    /// 아직 이 구분을 쓰지 않는다.
    pub leading_colon: bool,
    /// 경로를 적은 선언의 종류 — 간선의 종류와 심볼 순환에서의 쓰임을 정한다.
    pub origin: DeclOrigin,
    /// 소유 아이템의 선언 파일 — 같은 경로의 선언이 여럿이면 소스 인스턴스 ID로 옮길 때 쓴다.
    pub file: PathBuf,
    /// 소유 아이템의 파일 안 바이트 시작 위치(syn span, 속성 포함).
    pub start: usize,
}

/// 선언 참조([`DeclRef`])를 적은 선언의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeclOrigin {
    /// 타입·별칭 선언, impl 헤더와 연관 타입, `macro_rules!` 본문 — `references` 간선이다.
    Item,
    /// 함수·메서드의 제네릭 bound와 where 절. `fn f<T: Tr>(t: T)`와 `fn f(t: impl Tr)`은 같은 공개 API라 간선도 같은
    /// `signature`다. `references`면 계층 규칙의 `signature` 정책이 적은 문법에 따라 통과하거나 실패한다.
    Signature,
    /// 트레이트 선언의 supertrait·제네릭 bound·연관 타입 — [`Edge::declaration`]을 단 `references` 간선이다.
    Trait,
}

/// 선언 참조 경로([`DeclRef`])·시그니처 경로가 놓인 자리 — 경로를 어느 이름공간에서 해석할지 정한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeclSlot {
    /// 타입 자리(필드 타입·별칭 우변·제네릭 인자·bound) — 타입 이름공간이 먼저고, 거기 묶인 것이 없으면 자리를
    /// 모르는 해석으로 넘어간다. rustc도 맨 제네릭 인자(`Buf<SIZE>`)는 타입 이름공간에서 찾다가 없으면 값
    /// 이름공간에서 찾는다.
    Type,
    /// 표현식 자리(배열 길이 `[u8; N]`, `{ .. }` 인자, const 매개변수 기본값) — 값 이름공간이 먼저다. 타입
    /// 이름공간부터 보면 `use k::N;`(상수)과 `struct N`이 함께 있는 모듈의 `[u8; N]`이 그 struct로 갔다.
    Value,
    /// 둘러싼 선언의 const 매개변수와 이름이 같은 맨 제네릭 인자(`type A<const N: usize> = Buf<N>`의 `N`) — 타입
    /// 이름공간에 그 이름이 있을 때만 그 타입이고, 없으면 그 매개변수라 간선이 없다. rustc는 타입 이름공간 다음에
    /// 값 이름공간을 보고, 거기서는 매개변수가 같은 이름의 모듈 아이템(`const N`)을 가린다.
    TypeOrConstParam,
    /// 자리를 모른다 — `macro_rules!` 정의 본문의 경로.
    Any,
    /// 매크로 호출 자리(`macro_rules!` 정의 본문의 `other!(..)`) — 매크로 이름공간이 먼저다.
    Macro,
    /// 메서드 호출의 이름(`macro_rules!` 정의 본문의 `.m(..)`) — 경로가 아니라 이름 팬아웃으로 푼다.
    Method,
}

/// 그래프 정점 하나가 소스에서 차지하는 범위다.
/// schema 사실(위치만 있는)을 impact와 같은 정점 ID로 귀속하는 재료다 —
/// 정점 ID 규칙(impl self 타입 해석 등)을 schema 쪽에서 다시 구현하면
/// 두 규칙이 어긋나 사실의 usr가 그래프에 없는 문자열이 된다.
#[derive(Debug, Clone)]
pub struct OwnerSpan {
    /// 정점 ID — 수확이 만든 그대로다.
    pub id: String,
    /// 선언 파일(수확이 읽은 경로 그대로 — 비교 전에 정규화한다).
    pub file: PathBuf,
    /// 파일 안 바이트 범위(syn span 기준, 속성 포함).
    pub range: std::ops::Range<usize>,
}

/// 아이템 속성이 담은 경로 참조 하나.
/// `#[fixture_macros::keep]`나 `#[derive(serde::Serialize)]`는 그 크레이트의
/// 실제 사용이다 — 모으지 않으면 속성으로만 쓰는 dep이 미사용으로 오보된다.
pub struct AttrRef {
    /// 참조를 단 아이템의 정점 ID — 아이템 정점이 없으면 소유 모듈.
    pub owner: String,
    /// owner가 `mod x;` 선언인가 — 파일이 없어 모듈이 트리에 없으면
    /// owner 정점은 존재하지 않으니 선언 모듈로 폴백해야 한다.
    pub mod_decl: bool,
    /// 참조를 해석할 모듈 — 임포트는 모듈 스코프에 산다.
    pub module: String,
    /// 속성 경로의 세그먼트(`fixture_macros::keep` → ["fixture_macros","keep"]).
    pub path: Vec<String>,
    /// `#[cfg_attr(pred, attr)]` 안쪽 속성은 술어 아래서만 성립한다.
    pub cfg: Option<String>,
}

/// impl 블록 — self 타입·트레이트·메서드 목록.
#[derive(Clone)]
pub struct ImplBlock<'a> {
    /// 메서드 본문에서도 유효한 impl의 타입·const 매개변수 스코프다.
    pub generics: &'a syn::Generics,
    pub self_ty: Vec<String>,
    pub trait_path: Option<Vec<String>>,
    /// impl 안의 메서드 — 파싱한 AST 아레나의 노드를 빌린다. 예전에는 메서드를 통째로 복제해
    /// [`impls`]가 그 본문을 또 복제했다(impl 메서드 본문이 수확 내내 세 벌이었다).
    pub methods: Vec<&'a syn::ImplItemFn>,
    /// impl 안의 연관 상수 — 정점은 없지만 초기식과 타입은 self 타입이 쓰는 것이다.
    pub consts: Vec<&'a syn::ImplItemConst>,
    /// impl 안의 연관 타입(`type Out = infra::Row;`) — 정점은 없지만 우변은 self 타입이 쓰는 것이다.
    pub types: Vec<&'a syn::ImplItemType>,
    pub items_module: String,
    /// `#[cfg]`가 붙은 impl — 메서드 정점과 그 본문 간선이 조건을 물려받는다.
    pub cfg: Option<String>,
    /// `unsafe impl` — 이 구현이 만드는 정점·implements 간선은 경계의 일부다.
    pub unsafe_: bool,
    /// impl이 실제로 선언된 파일 — lib/bin 합본 루트는 아이템마다 파일이
    /// 다르므로 모듈의 대표 파일이 아니라 블록 자신의 파일을 들고 다닌다.
    pub file: PathBuf,
    /// 선언 파일의 생성 코드 마커 — 메서드 정점의 generated 플래그.
    pub generated: bool,
    /// impl 블록의 바이트 범위 — 메서드 밖 사실(연관 상수 등)을 self 타입에 귀속한다.
    pub range: std::ops::Range<usize>,
}

/// 본문 아이템이 방문할 AST — 파싱한 아레나의 노드를 그대로 빌린다. 아레나는 수확 내내 살아
/// 있으므로 복제할 까닭이 없다: 예전처럼 본문을 표현식 목록으로 깊은 복제하면 수확 피크가 본문
/// AST만큼(impl 메서드는 그 두 배) 커졌다.
#[derive(Clone, Copy)]
pub enum Body<'a> {
    /// fn·impl 메서드·트레이트 기본 메서드 본문 블록의 문장들. 최상위 문장은 중첩 블록과 방문
    /// 규칙이 다르다 — [`body_edges`]가 따르는 규칙은 그쪽 문서에 있다.
    Stmts(&'a [syn::Stmt]),
    /// const·static 초기식.
    Expr(&'a syn::Expr),
}

/// 본문을 나중에 방문할 항목.
#[derive(Clone)]
pub struct BodyItem<'a> {
    /// 본문을 감싸는 impl·trait·함수의 제네릭 스코프다. 전역 아이템과 구분한다.
    pub generic_scopes: Vec<&'a syn::Generics>,
    pub id: String,
    pub module: String,
    /// Self가 가리키는 타입(impl 안이면 Some).
    pub self_ty: Option<Vec<String>>,
    /// 방문할 본문 — 아레나의 문장·초기식을 빌린다.
    pub body: Body<'a>,
    /// 매개변수가 묶는 이름 — 본문 전체에서 같은 이름의 아이템을 가린다.
    pub params: Vec<String>,
    pub signature_surface: Vec<&'a syn::Type>,
    /// 소유 아이템의 `#[cfg]` — 이 본문이 만드는 간선 전부가 그 조건 아래 있다.
    pub cfg: Option<String>,
    /// 소유 아이템이 선언된 파일 — semantic 엔진이 소스 정체를 맞출 때 쓴다.
    pub file: PathBuf,
    /// 소유 아이템의 바이트 범위 — cfg 변형·블록 지역 정의 같은
    /// 정규 ID 충돌을 소스 위치로 걸러내는 데 쓴다.
    pub range: std::ops::Range<usize>,
}

/// 모듈의 파일 AST를 1패스로 돌려 선언 정점을 수확한다.
/// `groups`는 (선언 파일, 그 파일의 아이템 목록) — lib/bin 합본 루트처럼
/// 한 모듈의 아이템이 여러 파일에 걸칠 수 있어 위치·본문 정체는 아이템의
/// 실제 파일을 따라야 한다. 생성 코드 마커는 선언 파일을 읽어 판정한다.
pub fn decls<'a>(
    module_path: &str,
    krate: &str,
    groups: &[(PathBuf, &'a [syn::Item])],
    harvest: &mut Harvest,
) -> ModuleDecls<'a> {
    decls_with_markers(
        module_path,
        krate,
        groups,
        None,
        &file_has_generated_marker,
        harvest,
        &mut identity::Registry::default(),
    )
}

/// [`decls`]와 같되 선언 파일의 생성 코드 마커([`text_has_generated_marker`] — 모듈 정점과
/// 같은 규칙)를 호출자가 준다. 수확은 파싱할 때 읽은 원문으로 파일마다 한 번 판정해 둔다:
/// 그룹(모듈)마다 파일을 다시 통째로 읽으면 인라인 모듈이 수천 개인 생성 파일(prost 출력)에서
/// (모듈 수 × 파일 크기)를 읽는다.
///
/// `gate`는 이 묶음을 감싼 `mod` 선언이 `#[cfg]`로 갈린 같은 이름의 선언 가운데 하나일 때 그 선언의 조건이다 —
/// 아이템과 그 본문·속성·필드 참조가 모두 그 조건을 물려받는다(선언 자리 등록도 그 조건으로 한다).
pub(crate) fn decls_with_markers<'a>(
    module_path: &str,
    krate: &str,
    groups: &[(PathBuf, &'a [syn::Item])],
    gate: Option<&str>,
    is_generated_file: &dyn Fn(&Path) -> bool,
    harvest: &mut Harvest,
    identities: &mut identity::Registry,
) -> ModuleDecls<'a> {
    let mut out = ModuleDecls {
        vertices: Vec::new(),
        impls: Vec::new(),
        bodies: Vec::new(),
        attr_refs: Vec::new(),
        entry_roots: Vec::new(),
        test_roots: Vec::new(),
        owner_spans: Vec::new(),
        decl_refs: Vec::new(),
        assoc_bodies: Vec::new(),
    };
    for (file, items) in groups {
        let generated = is_generated_file(file);
        for item in items.iter() {
            let first_vertex = out.vertices.len();
            // 선언 전체의 범위는 아이템마다 한 번만 구한다([`declared_range`]).
            let range = std::cell::OnceCell::new();
            let item_range = || range.get_or_init(|| declared_range(item)).clone();
            let own_cfg = cfg_of(attrs_of(item));
            if own_cfg.is_some() {
                harvest.cfg_items += 1;
            }
            let cfg = match (gate, own_cfg) {
                (Some(gate), Some(own)) => Some(format!("all({gate} , {own})")),
                (Some(gate), None) => Some(gate.to_string()),
                (None, own) => own,
            };
            let pos = position_of(file, item);
            let v = |id: String, kind: Kind, exported: bool, unsafe_: bool| Vertex {
                id,
                kind,
                krate: krate.to_string(),
                module: module_path.to_string(),
                position: pos.clone(),
                exported,
                generated,
                cfg: cfg.clone(),
                unsafe_,
            };
            match item {
                syn::Item::Fn(f) => {
                    let id = format!("{module_path}::{}", f.sig.ident);
                    let body = Body::Stmts(&f.block.stmts);
                    // unsafe fn이거나 본문에 unsafe 블록이 있으면 경계의 안쪽이다.
                    let unsafe_ = f.sig.unsafety.is_some() || body_has_unsafe(body);
                    out.vertices
                        .push(v(id.clone(), Kind::Fn, is_pub(&f.vis), unsafe_));
                    if is_extern_entry(&f.attrs) {
                        out.entry_roots.push(id.clone());
                        identities.note_root(
                            &id,
                            module_path,
                            false,
                            file,
                            f.span().byte_range().start,
                        );
                    } else if is_test_entry(&f.attrs) {
                        out.test_roots.push(id.clone());
                        identities.note_root(
                            &id,
                            module_path,
                            true,
                            file,
                            f.span().byte_range().start,
                        );
                    }
                    DeclOwner::scoped(
                        &id,
                        module_path,
                        Vec::new(),
                        &[&f.sig.generics],
                        file,
                        f.span().byte_range().start,
                    )
                    .push_signature_generics(
                        &f.sig.generics,
                        &cfg,
                        &mut out.decl_refs,
                    );
                    out.bodies.push(BodyItem {
                        generic_scopes: generic_scopes([&f.sig.generics]),
                        id,
                        module: module_path.to_string(),
                        self_ty: None,
                        body,
                        params: locals::param_bindings(&f.sig),
                        signature_surface: fn_signature_types(&f.sig),
                        cfg: cfg.clone(),
                        file: file.to_path_buf(),
                        range: f.span().byte_range(),
                    });
                }
                syn::Item::Struct(s) => {
                    let id = format!("{module_path}::{}", s.ident);
                    out.vertices
                        .push(v(id.clone(), Kind::Struct, is_pub(&s.vis), false));
                    // 제네릭 매개변수의 bound·기본값과 where 절(`struct D<const N: usize = DEF>`의 `DEF`,
                    // `where T: OnlyWhere`)도 그 타입이 이름 붙이는 것이다 — 별칭과 같은 규칙이고 enum·union도 같다.
                    // 모으지 않으면 그 자리에서만 이름 붙는 상수·트레이트가 rustc 경고 없이 unreachable이었다.
                    let owner = DeclOwner::new(
                        &id,
                        module_path,
                        &s.ident,
                        &s.generics,
                        file,
                        item_range().start,
                    );
                    owner.push_fields(fields_with_cfg(&s.fields, &cfg), &mut out.decl_refs);
                    owner.push_generics(&s.generics, &cfg, &mut out.decl_refs);
                }
                syn::Item::Enum(e) => {
                    let id = format!("{module_path}::{}", e.ident);
                    out.vertices
                        .push(v(id.clone(), Kind::Enum, is_pub(&e.vis), false));
                    let owner = DeclOwner::new(
                        &id,
                        module_path,
                        &e.ident,
                        &e.generics,
                        file,
                        item_range().start,
                    );
                    owner.push_generics(&e.generics, &cfg, &mut out.decl_refs);
                    for variant in &e.variants {
                        let variant_cfg = match cfg_of(&variant.attrs) {
                            Some(condition) => conjoin(&cfg, &condition),
                            None => cfg.clone(),
                        };
                        owner.push_fields(
                            fields_with_cfg(&variant.fields, &variant_cfg),
                            &mut out.decl_refs,
                        );
                        // 판별값(`A = wire::PING`)은 그 enum이 쓰는 식이다 — 배리언트 정점이 없어 연관 상수
                        // 초기식처럼 enum이 소유한다. 버리면 판별값으로만 쓰는 상수·const fn이 unreachable이고
                        // 그 의존이 deps·rules에서 사라졌다. 범위는 enum의 것이다 — 소유자를 선언 위치로 찾는다.
                        if let Some((_, value)) = &variant.discriminant {
                            out.assoc_bodies.push(BodyItem {
                                generic_scopes: generic_scopes([&e.generics]),
                                id: id.clone(),
                                module: module_path.to_string(),
                                self_ty: Some(vec![e.ident.to_string()]),
                                body: Body::Expr(value),
                                params: Vec::new(),
                                signature_surface: Vec::new(),
                                cfg: variant_cfg,
                                file: file.to_path_buf(),
                                range: item_range(),
                            });
                        }
                    }
                }
                syn::Item::Trait(t) => {
                    // unsafe trait — 구현·사용이 전부 경계를 넘는다.
                    out.vertices.push(v(
                        format!("{module_path}::{}", t.ident),
                        Kind::Trait,
                        is_pub(&t.vis),
                        t.unsafety.is_some(),
                    ));
                    // supertrait·제네릭 bound·연관 타입의 bound와 기본값은 트레이트가 이름 붙이는 것이다 — struct의
                    // bound와 같은 규칙이다. 모으지 않으면 `trait Repo: crate::infra::Store`의 의존이 규칙에서
                    // 사라지고 supertrait로만 쓰는 크레이트가 unused였다.
                    let trait_id = format!("{module_path}::{}", t.ident);
                    let owner = DeclOwner::new(
                        &trait_id,
                        module_path,
                        &t.ident,
                        &t.generics,
                        file,
                        item_range().start,
                    )
                    .of_trait();
                    owner.push_generics(&t.generics, &cfg, &mut out.decl_refs);
                    owner.push_bounds(&t.supertraits, &cfg, &mut out.decl_refs);
                    // 트레이트 기본 메서드는 트레이트 소유 메서드 정점이다.
                    for ti in &t.items {
                        if let syn::TraitItem::Type(ty) = ti {
                            let own = with_attr_cfg(&ty.attrs, &cfg);
                            let owner = DeclOwner::scoped(
                                &trait_id,
                                module_path,
                                vec![t.ident.to_string()],
                                &[&t.generics, &ty.generics],
                                file,
                                item_range().start,
                            )
                            .of_trait();
                            owner.push_generics(&ty.generics, &own, &mut out.decl_refs);
                            owner.push_bounds(&ty.bounds, &own, &mut out.decl_refs);
                            if let Some((_, default)) = &ty.default {
                                owner.push_type(default, &own, &mut out.decl_refs);
                            }
                        }
                        if let syn::TraitItem::Const(c) = ti {
                            let Some((_, init)) = &c.default else {
                                continue;
                            };
                            let own_cfg = cfg_of(&c.attrs);
                            harvest.cfg_items += usize::from(own_cfg.is_some());
                            out.assoc_bodies.push(BodyItem {
                                generic_scopes: generic_scopes([&t.generics]),
                                id: format!("{module_path}::{}", t.ident),
                                module: module_path.to_string(),
                                self_ty: None,
                                body: Body::Expr(init),
                                params: Vec::new(),
                                signature_surface: vec![&c.ty],
                                cfg: match own_cfg {
                                    Some(ref condition) => conjoin(&cfg, condition),
                                    None => cfg.clone(),
                                },
                                file: file.to_path_buf(),
                                range: c.span().byte_range(),
                            });
                        }
                        if let syn::TraitItem::Fn(m) = ti {
                            let own_cfg = cfg_of(&m.attrs);
                            harvest.cfg_items += usize::from(own_cfg.is_some());
                            let mcfg = match own_cfg {
                                Some(ref condition) => conjoin(&cfg, condition),
                                None => cfg.clone(),
                            };
                            let mid = format!("{module_path}::{}::{}", t.ident, m.sig.ident);
                            // 기본 구현이 없는 선언은 본문이 없다 — 정점만 남는다.
                            let body = m.default.as_ref().map(|b| Body::Stmts(&b.stmts));
                            let unsafe_ =
                                m.sig.unsafety.is_some() || body.is_some_and(body_has_unsafe);
                            let mut vertex = v(mid.clone(), Kind::Method, is_pub(&t.vis), unsafe_);
                            vertex.cfg = mcfg.clone();
                            identities.note(&vertex, file, m.span().byte_range().start);
                            identities.note_member(
                                &format!("{module_path}::{}", t.ident),
                                item_range().start,
                                &vertex,
                                file,
                                m.span().byte_range().start,
                                t.unsafety.is_some(),
                            );
                            out.vertices.push(vertex);
                            DeclOwner::scoped(
                                &mid,
                                module_path,
                                vec![t.ident.to_string()],
                                &[&t.generics, &m.sig.generics],
                                file,
                                m.span().byte_range().start,
                            )
                            .push_signature_generics(
                                &m.sig.generics,
                                &mcfg,
                                &mut out.decl_refs,
                            );
                            if let Some(body) = body {
                                out.bodies.push(BodyItem {
                                    generic_scopes: generic_scopes([&t.generics, &m.sig.generics]),
                                    id: mid,
                                    module: module_path.to_string(),
                                    self_ty: None,
                                    body,
                                    params: locals::param_bindings(&m.sig),
                                    signature_surface: fn_signature_types(&m.sig),
                                    cfg: mcfg,
                                    file: file.to_path_buf(),
                                    range: m.span().byte_range(),
                                });
                            }
                        }
                    }
                }
                syn::Item::Union(u) => {
                    let id = format!("{module_path}::{}", u.ident);
                    out.vertices
                        .push(v(id.clone(), Kind::Union, is_pub(&u.vis), false));
                    let owner = DeclOwner::new(
                        &id,
                        module_path,
                        &u.ident,
                        &u.generics,
                        file,
                        item_range().start,
                    );
                    let fields = u.fields.named.iter().map(|f| (&f.ty, field_cfg(f, &cfg)));
                    owner.push_fields(fields.collect(), &mut out.decl_refs);
                    owner.push_generics(&u.generics, &cfg, &mut out.decl_refs);
                }
                syn::Item::Type(t) => {
                    let id = format!("{module_path}::{}", t.ident);
                    out.vertices
                        .push(v(id.clone(), Kind::TypeAlias, is_pub(&t.vis), false));
                    // 별칭은 우변 타입의 다른 이름이다 — `A { .. }`·`A::V(..)`·`x: A`가 닿는 것은 우변이 이름 붙인
                    // 타입이다. 우변을 필드 타입처럼 모으지 않으면 별칭으로만 만드는 타입이 unreachable이었고(rustc는
                    // 경고하지 않는다), 별칭이 다른 모듈의 타입을 가리키는 의존이 규칙·순환에서 사라졌다.
                    // 제네릭 매개변수의 bound·기본값과 where 절(`type Result<T, E = Error> = ..`의 `Error`)도 그 별칭이
                    // 이름 붙이는 것이다 — rustc는 그 이름을 쓰인 것으로 본다.
                    let owner = DeclOwner::new(
                        &id,
                        module_path,
                        &t.ident,
                        &t.generics,
                        file,
                        item_range().start,
                    );
                    owner.push_fields(vec![(&*t.ty, cfg.clone())], &mut out.decl_refs);
                    owner.push_generics(&t.generics, &cfg, &mut out.decl_refs);
                }
                syn::Item::Const(c) => {
                    let id = format!("{module_path}::{}", c.ident);
                    let body = Body::Expr(&c.expr);
                    let unsafe_ = body_has_unsafe(body);
                    out.vertices
                        .push(v(id.clone(), Kind::Const, is_pub(&c.vis), unsafe_));
                    // 이름 없는 상수(`const _: () = assert!(..);`)는 아무도 이름으로 부를 수 없고 컴파일러가
                    // 늘 평가한다 — rustc는 그것도 그 초기식이 쓰는 아이템도 미사용으로 경고하지 않는다.
                    // 보존 루트가 아니면 정적 단언과 그 안에서만 쓰는 const fn·타입이 전부 unreachable이었다.
                    // 테스트 빌드에만 있는 것은 source가 --tests일 때만 루트로 남긴다.
                    if is_anonymous_const(c) {
                        out.entry_roots.push(id.clone());
                        identities.note_root(
                            &id,
                            module_path,
                            false,
                            file,
                            c.span().byte_range().start,
                        );
                    }
                    out.bodies.push(BodyItem {
                        generic_scopes: Vec::new(),
                        id,
                        module: module_path.to_string(),
                        self_ty: None,
                        body,
                        params: Vec::new(),
                        signature_surface: vec![&c.ty],
                        cfg: cfg.clone(),
                        file: file.to_path_buf(),
                        range: c.span().byte_range(),
                    });
                }
                syn::Item::Static(s) => {
                    let id = format!("{module_path}::{}", s.ident);
                    let body = Body::Expr(&s.expr);
                    // static mut 초기화의 unsafe 블록도 경계다.
                    let unsafe_ = body_has_unsafe(body);
                    out.vertices
                        .push(v(id.clone(), Kind::Static, is_pub(&s.vis), unsafe_));
                    // `#[used]`·`#[no_mangle]`·`#[global_allocator]` static은 링커·런타임이 쓴다 —
                    // 초기식이 가리키는 함수·타입도 그 루트에서 닿는다.
                    if is_extern_entry(&s.attrs) {
                        out.entry_roots.push(id.clone());
                        identities.note_root(
                            &id,
                            module_path,
                            false,
                            file,
                            s.span().byte_range().start,
                        );
                    }
                    out.bodies.push(BodyItem {
                        generic_scopes: Vec::new(),
                        id,
                        module: module_path.to_string(),
                        self_ty: None,
                        body,
                        params: Vec::new(),
                        signature_surface: vec![&s.ty],
                        cfg: cfg.clone(),
                        file: file.to_path_buf(),
                        range: s.span().byte_range(),
                    });
                }
                syn::Item::Macro(m) => {
                    if !m.mac.path.is_ident("macro_rules") {
                        // 아이템 위치의 매크로 호출은 펼치지 않는다 — 만들어 낸 impl·static과 그 안의 호출에는
                        // 간선이 없으니 건수를 limitation으로 센다.
                        harvest.item_macros += 1;
                    }
                    if let Some(id) = &m.ident {
                        if m.mac.path.is_ident("macro_rules") {
                            let mid = format!("{module_path}::{id}");
                            out.vertices.push(v(mid.clone(), Kind::Macro, true, false));
                            let paths = macro_body_paths(m.mac.tokens.clone())
                                .into_iter()
                                .map(|path| (path, DeclSlot::Any))
                                .chain(macro_body_uses(m.mac.tokens.clone()));
                            for (path, slot) in paths {
                                out.decl_refs.push(DeclRef {
                                    owner: mid.clone(),
                                    module: module_path.to_string(),
                                    path,
                                    cfg: cfg.clone(),
                                    tentative: true,
                                    slot,
                                    root_fallback: true,
                                    leading_colon: false,
                                    origin: DeclOrigin::Item,
                                    file: file.clone(),
                                    start: item_range().start,
                                });
                            }
                        }
                    }
                }
                syn::Item::Impl(i) => {
                    out.impls.push(ImplBlock {
                        generics: &i.generics,
                        self_ty: type_path(&i.self_ty),
                        trait_path: i.trait_.as_ref().map(|(_, p, _)| path_segments(p)),
                        methods: i
                            .items
                            .iter()
                            .filter_map(|x| match x {
                                syn::ImplItem::Fn(f) => Some(f),
                                _ => None,
                            })
                            .collect(),
                        consts: i
                            .items
                            .iter()
                            .filter_map(|x| match x {
                                syn::ImplItem::Const(c) => Some(c),
                                _ => None,
                            })
                            .collect(),
                        types: i
                            .items
                            .iter()
                            .filter_map(|x| match x {
                                syn::ImplItem::Type(t) => Some(t),
                                _ => None,
                            })
                            .collect(),
                        items_module: module_path.to_string(),
                        cfg: cfg.clone(),
                        unsafe_: i.unsafety.is_some(),
                        file: file.clone(),
                        generated,
                        range: i.span().byte_range(),
                    });
                }
                _ => {}
            }
            for vertex in &out.vertices[first_vertex..] {
                // 기본 구현 없는 같은 이름의 cfg 메서드도 각자의 실제 범위를 쓴다.
                // 위에서 등록한 메서드를 이름으로 다시 찾으면 첫 선언으로 합쳐진다.
                if !(matches!(item, syn::Item::Trait(_)) && vertex.kind == Kind::Method) {
                    identities.note(vertex, file, item_range().start);
                }
            }
            // 본문 없는 소유 아이템의 범위 — 필드 어트리뷰트 같은 선언 수준
            // 사실은 그 타입 정점이 감싼다.
            let owner_kind = match item {
                syn::Item::Struct(_)
                | syn::Item::Enum(_)
                | syn::Item::Union(_)
                | syn::Item::Trait(_) => true,
                syn::Item::Macro(m) => m.ident.is_some() && m.mac.path.is_ident("macro_rules"),
                _ => false,
            };
            if owner_kind {
                if let Some(ident) = item.ident().or(match item {
                    syn::Item::Macro(m) => m.ident.as_ref(),
                    _ => None,
                }) {
                    out.owner_spans.push(OwnerSpan {
                        id: format!("{module_path}::{ident}"),
                        file: file.clone(),
                        range: item_range(),
                    });
                }
            }
            // 아이템 속성의 경로 참조 — #[dep::attr]·#[derive(dep::X)]는
            // 그 크레이트의 실제 사용 증거다. impl 자체의 속성도 여기서 잡되
            // owner는 모듈이다(self 타입 정점은 아직 해석 전).
            // `mod x;` 선언은 파일이 없으면 정점이 안 만들어지므로
            // mod_decl 표시를 남긴다 — attr_edges가 선언 모듈로 폴백한다.
            let owner = item
                .ident()
                .map(|i| format!("{module_path}::{i}"))
                .unwrap_or_else(|| module_path.to_string());
            let mod_decl = matches!(item, syn::Item::Mod(m) if m.content.is_none());
            let first_attr = out.attr_refs.len();
            harvest.unparsed_attrs += collect_attr_refs(
                attrs_of(item),
                &owner,
                module_path,
                mod_decl,
                &cfg,
                &mut out.attr_refs,
            );
            if let syn::Item::Macro(m) = item {
                // 아이템 위치의 매크로 호출 — `dep::mac!()` 경로 자체가 참조다.
                let segs = path_segments(&m.mac.path);
                if m.ident.is_none() && segs.len() >= 2 {
                    out.attr_refs.push(AttrRef {
                        owner: owner.clone(),
                        mod_decl: false,
                        module: module_path.to_string(),
                        path: segs,
                        cfg: cfg.clone(),
                    });
                }
            }
            identities.note_attrs(&out.attr_refs[first_attr..], file, item_range().start);
        }
    }
    out
}

#[cfg(test)]
thread_local! {
    /// [`declared_range`]를 부른 횟수 — 판별값·연관 타입·매크로 경로마다 선언 전체를 다시 훑지 않는지 단위 테스트가
    /// 센다(테스트 스레드마다 따로).
    static DECLARED_RANGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 아이템이 파일에서 차지하는 바이트 범위(속성 포함). 아이템의 토큰을 모두 다시 만들어 재는 계산이라 비용이 선언
/// 크기에 비례한다 — 배리언트나 트레이트 아이템마다 부르면 선언 하나의 수확이 제곱이 된다.
fn declared_range(item: &syn::Item) -> std::ops::Range<usize> {
    #[cfg(test)]
    DECLARED_RANGES.with(|count| count.set(count.get() + 1));
    item.span().byte_range()
}

/// impl 블록들을 정점·간선으로 변환한다(1패스 후속).
/// 반환: (정점, 간선, 속성 경로 참조, 2패스용 본문 목록). 본문은 블록 목록이 아니라 블록이
/// 빌린 AST 아레나를 빌린다 — 블록 목록을 먼저 버려도 된다.
pub fn impls<'a>(
    blocks: &[ImplBlock<'a>],
    krate: &str,
    tree: &ModTree,
    harvest: &mut Harvest,
) -> (Vec<Vertex>, Vec<Edge>, Vec<AttrRef>, Vec<BodyItem<'a>>) {
    let mut parts = impls_with_identities(
        blocks,
        krate,
        tree,
        &BTreeSet::new(),
        harvest,
        &mut identity::Registry::default(),
    );
    parts.bodies.append(&mut parts.foreign_bodies);
    (parts.vertices, parts.edges, parts.attr_refs, parts.bodies)
}

/// [`impls_with_identities`]의 산출물 — 공개 [`impls`]의 네 묶음에 impl 메서드 진입점 루트를 더한다.
pub(crate) struct ImplParts<'a> {
    pub vertices: Vec<Vertex>,
    pub edges: Vec<Edge>,
    pub attr_refs: Vec<AttrRef>,
    pub bodies: Vec<BodyItem<'a>>,
    /// `#[no_mangle]` 같은 진입점 속성이 붙은 impl 메서드 — 항상 보존 루트다.
    pub entry_roots: Vec<String>,
    /// self 타입이 워크스페이스 정점이 아닌 impl의 메서드 본문 — 소유자는 impl이 선언된 모듈이거나, 구현한
    /// 워크스페이스 트레이트의 선언 메서드다([`foreign_impl_bodies`] — 메서드마다 모듈 소유 하나와 트레이트
    /// 대안마다 선언 메서드 소유 하나). 호출자는 선언 메서드 소유자가 정점으로 남았는지 확인한 뒤 쓴다.
    pub foreign_bodies: Vec<BodyItem<'a>>,
    /// 그런 impl이 구현한 워크스페이스 트레이트의 선언 메서드 — 메서드에서 트레이트로 가는 references 간선의
    /// 후보다([`ForeignTraitMethod`]).
    pub foreign_trait_methods: Vec<ForeignTraitMethod>,
    /// 연관 상수의 초기식(`impl Limits { const MAX: usize = max_value(); }`) — 상수 자신의 정점이 없어 self
    /// 타입이(워크스페이스 밖 타입이면 impl이 선언된 모듈이) 소유한다. 호출자는 소유 정점이 남았는지 보고,
    /// 자기 자신으로 가는 간선(`const ZERO: Self = Self(0);`)은 재귀 타입 정의가 아니니 버린다.
    pub assoc_bodies: Vec<BodyItem<'a>>,
    /// impl 헤더의 제네릭 bound·where 절과 연관 타입(소유자는 self 타입, 워크스페이스 밖 타입이면 impl이 선언된
    /// 모듈), 메서드 제네릭의 bound(소유자는 그 메서드 정점, 없으면 그 모듈)가 담은 경로.
    pub decl_refs: Vec<DeclRef>,
    /// 다른 크레이트의 타입에 단 impl(`impl Has for model::S`)의 연관 상수 초기식 가운데 그 타입이 소유한 사본 —
    /// 확정 간선은 `assoc_bodies`의 impl 모듈 소유 항목이 낸다. 호출자는 추정 간선으로만 싣는다.
    pub proxy_assoc_bodies: Vec<BodyItem<'a>>,
    /// 그런 impl의 헤더 제네릭과 연관 타입이 담은 경로 가운데 그 타입이 소유한 사본 — 역시 추정 간선 재료다.
    pub proxy_decl_refs: Vec<DeclRef>,
}

/// self 타입이 워크스페이스 정점이 아닌 impl(`impl Tr for String`)이 구현한 워크스페이스 트레이트의 선언 메서드
/// 하나. self 타입 정점이 없어 implements 간선을 둘 수 없으니 호출자가 선언 메서드에서 트레이트로 references
/// 간선을 둔다 — 그 메서드를 부르면(이름 팬아웃 포함) 이 impl을 거쳐 트레이트를 쓰는 것이다. impl이 재정의한
/// 메서드와 재정의하지 않아 기본 구현을 쓰는 메서드 모두다. 이것이 없으면 워크스페이스 밖 타입에만 구현한 확장
/// 트레이트가 메서드를 써도 unreachable이었다. 두 정점이 남았는지는 호출자가 본다(소스 인스턴스 ID로 바뀐
/// 선언은 남지 않는다 — 유령 정점 금지).
pub(crate) struct ForeignTraitMethod {
    /// 트레이트의 선언 메서드 ID(`Tr::m`).
    pub method: String,
    /// 트레이트 정점 ID — 트레이트 경로가 `#[cfg]`로 갈린 대안 임포트를 지나면 대안마다 하나씩이다.
    pub trait_id: String,
    /// 간선 조건 — impl(재정의한 메서드면 그 메서드도)의 `#[cfg]`와 트레이트에 닿은 임포트의 조건을 합친 것.
    pub cfg: Option<String>,
}

/// 소스 수확의 전역 충돌 판정에 선언 위치를 넘긴다. 공개 수확 API는 그대로 둔다.
/// `methods`는 이미 수확한 메서드 정점 ID다 — self 타입이 워크스페이스 밖인 impl의 본문을 구현한
/// 트레이트의 선언 메서드가 소유하게 할 때 그 정점이 있는지 본다.
pub(crate) fn impls_with_identities<'a>(
    blocks: &[ImplBlock<'a>],
    krate: &str,
    tree: &ModTree,
    methods: &BTreeSet<String>,
    harvest: &mut Harvest,
    identities: &mut identity::Registry,
) -> ImplParts<'a> {
    let mut parts = ImplParts {
        vertices: Vec::new(),
        edges: Vec::new(),
        attr_refs: Vec::new(),
        bodies: Vec::new(),
        entry_roots: Vec::new(),
        foreign_bodies: Vec::new(),
        foreign_trait_methods: Vec::new(),
        assoc_bodies: Vec::new(),
        decl_refs: Vec::new(),
        proxy_assoc_bodies: Vec::new(),
        proxy_decl_refs: Vec::new(),
    };
    for b in blocks {
        // self 타입을 해석한다 — 모듈 로컬이면 정점이 있다. `#[cfg]`로 갈린 대안 임포트(`#[cfg(unix)] use
        // unix_impl::Sys;`와 windows 쪽 옆의 `impl Sys {..}`)면 그 impl은 빌드마다 다른 타입의 것이라 대안마다 한 번씩
        // 수확한다 — 메서드 정점은 그 대안 타입 아래이고 조건은 impl의 것과 그 임포트의 것이다. 하나만 수확하면
        // (예전에는 뒤의 `use`) 다른 빌드에서 쓰이는 메서드가 `--target`에서 거짓 unreachable이 됐다.
        // impl 헤더의 타입 매개변수(`impl<T> Ext for T`)는 모듈의 같은 이름 타입(`struct T;`)보다 먼저다 —
        // 그 blanket impl을 구조체의 것으로 읽으면 매개변수 철자 하나로 소유자와 dead 결과가 바뀌었다.
        let generic_self = matches!(b.self_ty.as_slice(), [only]
            if b.generics.type_params().any(|param| param.ident == only));
        let selves = if generic_self {
            Vec::new()
        } else {
            tree.resolve_all(
                &b.items_module,
                &b.self_ty,
                &DepCrates::new(),
                Some(Ns::Type),
            )
        };
        if selves.is_empty() {
            harvest.unresolved_paths += usize::from(!generic_self);
            harvest.foreign_self_impls += 1;
            parts
                .assoc_bodies
                .extend(b.consts.iter().map(|c| assoc_const_body(b, c, None)));
            impl_header_refs(b, None, &mut parts.decl_refs);
            impl_method_bounds(b, None, &mut parts.decl_refs);
            parts.foreign_bodies.extend(foreign_impl_bodies(
                b,
                tree,
                methods,
                harvest,
                &mut parts.attr_refs,
                &mut parts.foreign_trait_methods,
            ));
            continue;
        }
        let split = selves.len() > 1;
        for (i, self_res) in selves.into_iter().enumerate() {
            let (self_ty, cfg) = if split {
                (
                    canonical_path(&self_res.target, &b.items_module),
                    with_import_cfg(&b.cfg, &self_res.cfg),
                )
            } else {
                (b.self_ty.clone(), b.cfg.clone())
            };
            let site = ImplSite {
                self_ty,
                type_cfg: declared_under(tree, &b.items_module, &self_res.target, &cfg),
                cfg,
                foreign: crate_of(&self_res.target) != crate_of(&b.items_module),
                self_id: self_res.target,
                first: i == 0,
            };
            impl_block_parts(b, &site, krate, tree, harvest, identities, &mut parts);
        }
    }
    parts
}

/// impl 블록 하나를 self 타입 하나로 수확하는 자리 — `#[cfg]`로 갈린 대안 self 타입이면 대안마다 하나다.
struct ImplSite {
    /// self 타입 정점 ID.
    self_id: String,
    /// 본문의 `Self`가 가리키는 경로 — 대안이면 그 정점의 정규 경로다(소스 경로는 대안 모두로 풀린다).
    self_ty: Vec<String>,
    /// impl의 `#[cfg]`와 그 self 타입에 닿은 임포트의 조건을 합친 것.
    cfg: Option<String>,
    /// `cfg`에 impl이 선언된 모듈의 조건까지 더한 것([`declared_under`]) — self 타입 정점이 소유하는 간선은 그 모듈을
    /// 지나지 않아 조건을 스스로 실어야 한다.
    type_cfg: Option<String>,
    /// self 타입이 impl과 다른 크레이트에 있는가 — 그러면 연관 타입·상수와 헤더 제네릭의 의존은 impl을 적은 크레이트의
    /// 것이다. self 타입이 확정 간선으로 소유하면 `impl Has for model::S { type X = wire::Row; }`를 적은 크레이트의
    /// `wire`가 unused로 나오고, `wire`를 쓰지 않는 `model`은 쓴 것이 됐다.
    foreign: bool,
    /// 이 블록의 첫 자리인가 — 수확 계수(cfg 아이템·미해석 경로)는 블록마다 한 번만 센다.
    first: bool,
}

/// 정점 ID `target`을 모듈 `from`에서 다시 해석되는 경로로 — 같은 크레이트면 `crate::..`, 아니면 크레이트 루트
/// 이름부터다(다른 워크스페이스 크레이트 루트로 걷는 해석이 받는다).
fn canonical_path(target: &str, from: &str) -> Vec<String> {
    let mut segs: Vec<String> = target.split("::").map(str::to_string).collect();
    if segs.first().is_some_and(|root| *root == crate_of(from)) {
        segs[0] = "crate".to_string();
    }
    segs
}

/// impl 블록 `b`를 자리 `site`의 self 타입으로 수확해 `parts`에 더한다 — implements 간선, 메서드 정점·contains 간선,
/// 메서드 속성 참조, 본문.
fn impl_block_parts<'a>(
    b: &ImplBlock<'a>,
    site: &ImplSite,
    krate: &str,
    tree: &ModTree,
    harvest: &mut Harvest,
    identities: &mut identity::Registry,
    parts: &mut ImplParts<'a>,
) {
    let self_id = &site.self_id;
    if let Some(tp) = &b.trait_path {
        // 트레이트 경로가 `#[cfg]`로 갈린 대안 임포트를 지나면(`#[cfg(unix)] use unix_impl as plat;`와 windows 쪽 옆의
        // `impl plat::Tr for X`) 대안마다 implements 간선이고 그 임포트의 조건을 싣는다 — 하나만 이으면 다른 빌드의
        // 트레이트가 거짓 unreachable이었다. 메서드 ID는 트레이트 경로의 마지막 세그먼트만 쓰니 그대로다.
        let traits = tree.resolve_all(&b.items_module, tp, &DepCrates::new(), Some(Ns::Type));
        if traits.is_empty() && site.first {
            harvest.unresolved_paths += 1;
        }
        for trait_res in traits {
            // unsafe impl의 implements는 경계의 일부다.
            let mut e = Edge::new(self_id.clone(), trait_res.target, EdgeKind::Implements);
            e.cfg = with_import_cfg(&site.type_cfg, &trait_res.cfg);
            e.unsafe_ = b.unsafe_;
            parts.edges.push(e);
        }
    }
    for c in &b.consts {
        if site.first {
            harvest.cfg_items += usize::from(cfg_of(&c.attrs).is_some());
        }
        let owned = assoc_const_body(b, c, Some(site));
        if site.foreign {
            parts.assoc_bodies.push(BodyItem {
                id: b.items_module.clone(),
                ..owned.clone()
            });
            parts.proxy_assoc_bodies.push(owned);
        } else {
            parts.assoc_bodies.push(owned);
        }
    }
    if site.foreign {
        let first = parts.decl_refs.len();
        impl_header_refs(b, Some(site), &mut parts.decl_refs);
        parts
            .proxy_decl_refs
            .extend_from_slice(&parts.decl_refs[first..]);
        for r in &mut parts.decl_refs[first..] {
            r.owner.clone_from(&b.items_module);
        }
    } else {
        impl_header_refs(b, Some(site), &mut parts.decl_refs);
    }
    impl_method_bounds(b, Some(site), &mut parts.decl_refs);
    for &m in &b.methods {
        let own_cfg = cfg_of(&m.attrs);
        if site.first {
            harvest.cfg_items += usize::from(own_cfg.is_some());
        }
        let mcfg = match own_cfg {
            Some(ref condition) => conjoin(&site.cfg, condition),
            None => site.cfg.clone(),
        };
        let mid = method_id(b, self_id, m);
        let body = Body::Stmts(&m.block.stmts);
        // unsafe impl의 메서드, unsafe fn 메서드, unsafe 본문 모두 경계다.
        let unsafe_ = b.unsafe_ || m.sig.unsafety.is_some() || body_has_unsafe(body);
        parts.vertices.push(Vertex {
            id: mid.clone(),
            kind: Kind::Method,
            krate: krate.to_string(),
            module: b.items_module.clone(),
            position: Some(format!("{}:{}", b.file.display(), line_of(&m.sig.ident))),
            exported: matches!(m.vis, syn::Visibility::Public(_)),
            generated: b.generated,
            cfg: mcfg.clone(),
            unsafe_,
        });
        identities.note(
            parts
                .vertices
                .last()
                .expect("method vertex was just inserted"),
            &b.file,
            m.span().byte_range().start,
        );
        if is_extern_entry(&m.attrs) {
            parts.entry_roots.push(mid.clone());
            identities.note_root(
                &mid,
                &b.items_module,
                false,
                &b.file,
                m.span().byte_range().start,
            );
        }
        let mut contains = Edge::new(self_id.clone(), mid.clone(), EdgeKind::Contains);
        contains.cfg = mcfg.clone();
        contains.unsafe_ = b.unsafe_;
        parts.edges.push(contains);
        // 메서드 속성의 경로 참조 — #[dep::attr] fn m()도 사용 증거다.
        // impl과 메서드 자신의 cfg를 둘 다 물린다 — 둘 다 성립해야
        // 이 참조가 존재한다.
        let first_attr = parts.attr_refs.len();
        let unparsed = collect_attr_refs(
            &m.attrs,
            &mid,
            &b.items_module,
            false,
            &mcfg,
            &mut parts.attr_refs,
        );
        if site.first {
            harvest.unparsed_attrs += unparsed;
        }
        identities.note_attrs(
            &parts.attr_refs[first_attr..],
            &b.file,
            m.span().byte_range().start,
        );
        parts.bodies.push(BodyItem {
            generic_scopes: generic_scopes([b.generics, &m.sig.generics]),
            id: mid,
            module: b.items_module.clone(),
            self_ty: Some(site.self_ty.clone()),
            body,
            params: locals::param_bindings(&m.sig),
            signature_surface: fn_signature_types(&m.sig),
            cfg: mcfg,
            file: b.file.clone(),
            range: m.span().byte_range(),
        });
    }
}

/// impl 블록 `b`의 헤더 제네릭의 bound·기본값·where 절과 연관 타입(`type X = infra::Row;`)이 담은 경로를 `out`에
/// 모은다. `site`가 있으면 그 self 타입이, 없으면(self 타입이 워크스페이스 정점이 아니면) impl이 선언된 모듈이
/// 소유한다. 모으지 않으면 그 자리에서만 쓰는 의존을 deps가 unused로 내고 rules가 그 의존을 놓쳤다. 헤더의
/// 트레이트·self 타입의 제네릭 인자는 보지 않는다.
fn impl_header_refs(b: &ImplBlock<'_>, site: Option<&ImplSite>, out: &mut Vec<DeclRef>) {
    let id = site.map_or(&b.items_module, |s| &s.self_id);
    let cfg = site.map_or(&b.cfg, |s| &s.type_cfg);
    let owned = |scopes: &[&syn::Generics]| impl_decl_owner(b, site, id, scopes, b.range.start);
    owned(&[b.generics]).push_generics(b.generics, cfg, out);
    for ty in &b.types {
        let own = with_attr_cfg(&ty.attrs, cfg);
        let owner = owned(&[b.generics, &ty.generics]);
        owner.push_generics(&ty.generics, &own, out);
        owner.push_type(&ty.ty, &own, out);
    }
}

/// impl 블록 `b`의 메서드 제네릭 bound를 `out`에 모은다 — 메서드 정점이, 정점이 없으면 impl이 선언된 모듈이 소유한다.
fn impl_method_bounds(b: &ImplBlock<'_>, site: Option<&ImplSite>, out: &mut Vec<DeclRef>) {
    let cfg = site.map_or(&b.cfg, |s| &s.cfg);
    for m in &b.methods {
        let id = site.map_or_else(|| b.items_module.clone(), |s| method_id(b, &s.self_id, m));
        let start = m.span().byte_range().start;
        impl_decl_owner(b, site, &id, &[b.generics, &m.sig.generics], start)
            .push_signature_generics(&m.sig.generics, &with_attr_cfg(&m.attrs, cfg), out);
    }
}

/// impl 블록 안 선언 하나의 소유자 `id` — `Self`는 `site`의 self 타입이다.
fn impl_decl_owner<'o>(
    b: &'o ImplBlock<'_>,
    site: Option<&ImplSite>,
    id: &'o str,
    scopes: &[&syn::Generics],
    start: usize,
) -> DeclOwner<'o> {
    let self_ty = site.map(|s| s.self_ty.clone()).unwrap_or_default();
    DeclOwner::scoped(id, &b.items_module, self_ty, scopes, &b.file, start)
}

/// self 타입 정점 `self_id` 아래 메서드 `m`의 정점 ID — 트레이트 impl 메서드는 `Type::<Trait>::m`이라 고유 선언과
/// 겹치지 않는다.
fn method_id(b: &ImplBlock<'_>, self_id: &str, m: &syn::ImplItemFn) -> String {
    match &b.trait_path {
        Some(tp) => {
            let tname = tp.last().cloned().unwrap_or_default();
            format!("{self_id}::<{tname}>::{}", m.sig.ident)
        }
        None => format!("{self_id}::{}", m.sig.ident),
    }
}

/// impl 블록 `b`의 연관 상수 `c`의 초기식을 방문할 항목 — `site`가 있으면 그 self 타입이, 없으면(self 타입이
/// 워크스페이스 정점이 아니면) impl이 선언된 모듈이 소유한다. 상수 자신의 정점은 없다 — 초기식이 부르는 함수와
/// 타입 주석은 그 타입을 쓰는 것으로 닿는다.
fn assoc_const_body<'a>(
    b: &ImplBlock<'a>,
    c: &'a syn::ImplItemConst,
    site: Option<&ImplSite>,
) -> BodyItem<'a> {
    let outer = site.map_or(&b.cfg, |s| &s.type_cfg);
    BodyItem {
        generic_scopes: generic_scopes([b.generics, &c.generics]),
        id: site.map_or_else(|| b.items_module.clone(), |s| s.self_id.clone()),
        module: b.items_module.clone(),
        self_ty: site.map(|s| s.self_ty.clone()),
        body: Body::Expr(&c.expr),
        params: Vec::new(),
        signature_surface: vec![&c.ty],
        cfg: match cfg_of(&c.attrs) {
            Some(condition) => conjoin(outer, &condition),
            None => outer.clone(),
        },
        file: b.file.clone(),
        range: c.span().byte_range(),
    }
}

/// self 타입이 워크스페이스 정점이 아닌 impl 블록의 메서드 본문을 대신 소유시킨다.
///
/// 그런 impl(`impl Render for String`, blanket `impl<T: Tr> Greet for T`, `impl Tr for &Local`)의
/// 메서드에는 정점이 없다 — 예전에는 본문을 통째로 버려, 그 안에서만 부르는 함수가 unreachable로
/// 보였고 본문이 다른 모듈을 부르는 의존이 레이어 규칙에서 사라졌다. 확정 간선은 impl이 선언된
/// 모듈이 소유한다 — 의존이 실제로 나가는 곳이라 규칙·순환이 그 모듈의 의존으로 본다. 그래서 메서드마다
/// `id`가 impl 모듈인 항목이 하나 있다. 구현한 트레이트가 워크스페이스 트레이트이고 그 메서드를 선언했으면
/// 같은 본문을 `id`가 선언 메서드(`Trait::m`)인 항목으로 하나 더 준다 — 호출자([`crate::source`])가 그 소유로
/// 다시 풀어 추정 간선으로 싣는다. 그 메서드를 부르는 곳(이름 팬아웃 포함)에서 본문의 호출이 닿되, 트레이트
/// 모듈에서 impl 모듈로 가는 의존은 규칙·순환의 증거가 되지 않는다. 모듈은 `--retain-public`이면 `pub mod`가
/// 보존 루트라 그때는 모듈이 소유한 간선도 dead 판정을 넓힌다. impl 메서드의 `Self`는 워크스페이스 밖 타입이라
/// 바꾸지 않는다. 속성 경로 참조는 확정 의존이라 impl 모듈이 소유한다.
///
/// 트레이트 경로가 `#[cfg]`로 갈린 대안 임포트를 지나면(`#[cfg(unix)] use crate::unix::Tr;`와 windows 쪽 옆의
/// `impl Tr for String`) 대안 트레이트마다 선언 메서드 소유 항목을 주고 그 조건에 임포트의 조건을 더한다 —
/// self 타입이 워크스페이스 타입인 impl의 implements 간선과 같은 규칙이다. 예전에는 대안 하나만 이어 다른 빌드의
/// 트레이트가 거짓 unreachable이었다. 대안 트레이트마다 선언 메서드를 `trait_methods`에 더한다([`ForeignTraitMethod`]).
fn foreign_impl_bodies<'a>(
    b: &ImplBlock<'a>,
    tree: &ModTree,
    methods: &BTreeSet<String>,
    harvest: &mut Harvest,
    attr_refs: &mut Vec<AttrRef>,
    trait_methods: &mut Vec<ForeignTraitMethod>,
) -> Vec<BodyItem<'a>> {
    let traits = b
        .trait_path
        .as_ref()
        .map(|tp| tree.resolve_all(&b.items_module, tp, &DepCrates::new(), Some(Ns::Type)))
        .unwrap_or_default();
    let mut bodies = Vec::new();
    for &m in &b.methods {
        let own_cfg = cfg_of(&m.attrs);
        harvest.cfg_items += usize::from(own_cfg.is_some());
        let mcfg = match own_cfg {
            Some(ref condition) => conjoin(&b.cfg, condition),
            None => b.cfg.clone(),
        };
        harvest.unparsed_attrs += collect_attr_refs(
            &m.attrs,
            &b.items_module,
            &b.items_module,
            false,
            &mcfg,
            attr_refs,
        );
        let body = BodyItem {
            generic_scopes: generic_scopes([b.generics, &m.sig.generics]),
            id: b.items_module.clone(),
            module: b.items_module.clone(),
            self_ty: None,
            body: Body::Stmts(&m.block.stmts),
            params: locals::param_bindings(&m.sig),
            signature_surface: fn_signature_types(&m.sig),
            cfg: mcfg.clone(),
            file: b.file.clone(),
            range: m.span().byte_range(),
        };
        for tr in &traits {
            let declared = format!("{}::{}", tr.target, m.sig.ident);
            if !methods.contains(&declared) {
                continue;
            }
            let cfg = with_import_cfg(
                &declared_under(tree, &b.items_module, &tr.target, &mcfg),
                &tr.cfg,
            );
            trait_methods.push(ForeignTraitMethod {
                method: declared.clone(),
                trait_id: tr.target.clone(),
                cfg: cfg.clone(),
            });
            bodies.push(BodyItem {
                id: declared,
                cfg,
                ..body.clone()
            });
        }
        bodies.push(body);
    }
    for tr in &traits {
        let cfg = declared_under(tree, &b.items_module, &tr.target, &b.cfg);
        inherited_trait_methods(b, tr, &cfg, methods, trait_methods);
    }
    bodies
}

/// impl 블록 `b`가 재정의하지 않은 트레이트 `tr`의 선언 메서드 — 기본 구현을 그대로 쓰는 메서드다. 그 메서드를
/// 부르면 이 impl을 거쳐 트레이트를 쓰니 재정의한 메서드처럼 [`ForeignTraitMethod`]로 더한다(조건은 impl의 것 `cfg`와
/// 임포트의 것). `impl T1 for u8 {}` 옆의 `1u8.t1()`이 기본 메서드 `T1::t1`에만 닿아 트레이트 `T1`이 unreachable이던
/// 것을 막는다 — rustc는 쓰인 트레이트 아이템의 트레이트를 쓰인 것으로 본다.
///
/// 재정의가 모두 자기 `#[cfg]`를 달면(`#[cfg(unix)] fn m`) 그 조건이 거짓인 빌드에서는 기본 구현이 쓰이니 재정의하지
/// 않은 것으로 본다 — 재정의 쪽 간선만 남기면 그 조건을 단 간선뿐이라 `--target` windows가 쓰이는 트레이트를 냈다.
/// 조건 없는 재정의가 하나라도 있으면 기본 구현은 어느 빌드에서도 이 impl에 쓰이지 않는다.
fn inherited_trait_methods(
    b: &ImplBlock<'_>,
    tr: &Resolved,
    cfg: &Option<String>,
    methods: &BTreeSet<String>,
    trait_methods: &mut Vec<ForeignTraitMethod>,
) {
    let prefix = format!("{}::", tr.target);
    let cfg = with_import_cfg(cfg, &tr.cfg);
    let declared = methods
        .range(prefix.clone()..)
        .take_while(|id| id.starts_with(&prefix));
    for method in declared {
        let name = &method[prefix.len()..];
        let always_overridden = b
            .methods
            .iter()
            .any(|m| m.sig.ident == name && cfg_of(&m.attrs).is_none());
        if name.contains("::") || always_overridden {
            continue;
        }
        trait_methods.push(ForeignTraitMethod {
            method: method.clone(),
            trait_id: tr.target.clone(),
            cfg: cfg.clone(),
        });
    }
}

/// 시그니처 표면(파라미터·반환·where)의 타입 목록.
fn fn_signature_types(sig: &syn::Signature) -> Vec<&syn::Type> {
    let mut types: Vec<&syn::Type> = Vec::new();
    for arg in &sig.inputs {
        if let syn::FnArg::Typed(t) = arg {
            types.push(&t.ty);
        }
    }
    if let syn::ReturnType::Type(_, t) = &sig.output {
        types.push(t);
    }
    types
}

/// 모은 속성 경로 참조를 references 간선으로 해석한다(2패스).
/// 해석 실패는 unresolved_paths로 센다 — 외부 속성 경로는 그 자체로
/// 미해석 참조다. owner와 목적지가 같으면 자기 참조라 버린다.
pub fn attr_edges(
    refs: &[AttrRef],
    tree: &ModTree,
    dep_crates: &DepCrates,
    harvest: &mut Harvest,
) -> Vec<Edge> {
    let mut edges = Vec::new();
    for r in refs {
        // `mod x;` 선언에 단 속성의 owner는 모듈 정점 — 파일이 없어
        // 모듈이 트리에 없으면 그 정점은 존재하지 않으니 선언 모듈로
        // 폴백한다. 없는 정점에서 간선을내면 유령이 된다.
        let owner = if r.mod_decl && !tree.modules.contains_key(r.owner.as_str()) {
            r.module.as_str()
        } else {
            r.owner.as_str()
        };
        // 속성·derive 인자·아이템 위치 매크로 호출의 경로는 매크로 이름공간이다 — proc-macro 크레이트의 같은
        // 이름 비공개 struct가 아니라 derive 등록 이름으로 간다. 자리를 모르는 해석이 다른 정점이면 그쪽은
        // 추정 간선으로 남긴다([`macro_hedge`]).
        // `#[cfg]`로 갈린 대안 임포트를 지나면 대안마다 간선이고, 간선은 거쳐 온 임포트의 조건을 함께 싣는다.
        let firm = tree.resolve_all(&r.module, &r.path, dep_crates, Some(Ns::Macro));
        let any = tree.resolve_all(&r.module, &r.path, dep_crates, None);
        if firm.is_empty() && any.is_empty() {
            harvest.unresolved_paths += 1;
        }
        let hedge = macro_hedge(tree, &r.module, any, &firm);
        let firm = firm.into_iter().map(|to| (to, false));
        for (to, tentative) in firm.chain(hedge.into_iter().map(|to| (to, true))) {
            if to.target == owner {
                continue;
            }
            let mut e = if tentative {
                Edge::maybe(owner.to_string(), to.target, EdgeKind::References)
            } else {
                Edge::new(owner.to_string(), to.target, EdgeKind::References)
            };
            e.cfg = with_import_cfg(&r.cfg, &to.cfg);
            edges.push(e);
        }
    }
    edges
}

/// 모듈 `module`의 매크로 경로에서 자리를 모르는 해석 `any`의 대상 가운데 매크로 이름공간 해석 `firm`에 없는 것 —
/// 대개 이름공간을 나누기 전에 매크로 경로(속성·derive 인자·매크로 호출)가 가던 곳이다(같다는 보장은 없다 — 지금
/// 모델의 자리 모르는 해석이다). derive 매크로는 대개 같은 이름의 trait을 구현하는 코드를 만들고
/// (`#[derive(mylib::Hello)]` → `impl mylib::Hello for S`), 그 펼침은 구문 분석에 보이지 않는다. 매크로 이름공간의
/// 대상이 rustc가 고르는 것이라 확정 간선은 그쪽이고, `any`는 추정 간선(dead·도달성 전용 — cycles·rules는 제외하고
/// 센다)으로 남겨 보존을 좁히지 않는다.
///
/// `module`에서 보이지 않는 `any`(다른 크레이트의 비공개 아이템 — proc-macro 크레이트의 같은 이름 struct)는
/// 남기지 않는다. 그 모듈의 코드도, 거기서 펼친 매크로 출력도 그 이름을 쓸 수 없다. `#[cfg]`로 갈린 대안 임포트를
/// 지나면 대상이 여럿일 수 있어 목록으로 받는다.
fn macro_hedge(
    tree: &ModTree,
    module: &str,
    any: Vec<Resolved>,
    firm: &[Resolved],
) -> Vec<Resolved> {
    any.into_iter()
        .filter(|to| {
            !firm.iter().any(|f| f.target == to.target) && tree.visible_from(&to.target, module)
        })
        .collect()
}

/// 모은 선언 참조([`DeclRef`])를 references 간선으로(함수 시그니처의 bound는 signature 간선으로) 해석한다(2패스).
///
/// 본문 방문의 타입 경로처럼 해석 실패를 미해석으로 세지 않는다 — 필드 타입은 대부분 std 타입이고
/// 매크로 본문의 경로는 메타변수·외부 경로가 섞여 있어, 세면 외부 참조 카운터가 의미 없이 부푼다.
/// 같은 (소유자, 목적지, 종류, 조건, 추정 여부) 간선은 한 번만 낸다. 소유자 자신을 가리키는 참조
/// (`Option<Box<Self>>`)는 버린다.
///
/// 메서드 색인이 없어 `macro_rules!` 본문의 타입 상대 경로(`Made::build`)는 타입에만 닿고 메서드 호출(`.kick()`)은
/// 버린다 — 워크스페이스 수확은 색인을 주는 변형을 쓴다.
pub fn decl_edges(refs: &[DeclRef], tree: &ModTree, dep_crates: &DepCrates) -> Vec<Edge> {
    decl_edges_within(
        refs,
        tree,
        dep_crates,
        &BTreeMap::new(),
        &mut Harvest::default(),
    )
}

/// [`decl_edges`]와 같되 `macro_rules!` 본문의 `Made::build`를 `Made`의 같은 이름 메서드로, `.kick()`을 이름
/// 팬아웃으로 잇는다(모두 추정). 펼친 곳의 크레이트를 모르니 팬아웃 후보를 의존 폐포로 좁히지 않는다.
pub(crate) fn decl_edges_within(
    refs: &[DeclRef],
    tree: &ModTree,
    dep_crates: &DepCrates,
    method_index: &BTreeMap<String, Vec<String>>,
    harvest: &mut Harvest,
) -> Vec<Edge> {
    let mut seen = BTreeSet::new();
    let mut edges = Vec::new();
    let mut names = MacroNames::default();
    let mut fanned = BTreeSet::new();
    for r in refs {
        if r.slot == DeclSlot::Method {
            macro_method_edges(r, method_index, &mut fanned, harvest, &mut edges);
            continue;
        }
        // 이름공간은 경로의 자리가 정한다([`DeclSlot`]). `#[cfg]`로 갈린 대안 임포트를 지나면 대안마다 간선이고,
        // 간선은 거쳐 온 임포트의 조건을 함께 싣는다.
        let (resolve, module) = decl_resolver(tree, r);
        let mut found = resolve_decl_path(tree, resolve, &module, &r.path, dep_crates, r.slot);
        if r.tentative {
            if r.path.len() == 1 {
                // 한 세그먼트 이름은 모듈 아이템일 때만 잇는다 — 같은 이름의 모듈·크레이트는 호출 대상이 아니다.
                found.retain(|to| names_item(tree, &to.target));
            } else if found.is_empty() {
                found = macro_type_relative(tree, resolve, &module, &r.path, method_index);
            }
            if found.is_empty() && names.known(tree, method_index, &r.path) {
                harvest.unlinked_macro_names += 1;
            }
        }
        // 재노출을 거친 필드 타입(`facade::Config`)은 그 크레이트를 쓴 것이다([`ModTree::entry_crate`]).
        let targets = found.iter().map(|to| to.target.as_str());
        let head = tree
            .entry_crate(&module, &r.path, dep_crates, targets)
            .map(|target| Resolved { target, cfg: None });
        let kind = if r.origin == DeclOrigin::Signature {
            EdgeKind::Signature
        } else {
            EdgeKind::References
        };
        let found = found.into_iter().map(|to| (to, kind));
        for (to, kind) in found.chain(head.map(|head| (head, EdgeKind::References))) {
            let cfg = with_import_cfg(&r.cfg, &to.cfg);
            if to.target == r.owner
                || !seen.insert((
                    r.owner.as_str(),
                    to.target.clone(),
                    kind,
                    cfg.clone(),
                    r.tentative,
                ))
            {
                continue;
            }
            let mut e = if r.tentative {
                Edge::maybe(r.owner.clone(), to.target, kind)
            } else {
                Edge::new(r.owner.clone(), to.target, kind)
            };
            e.cfg = cfg;
            e.declaration = r.origin == DeclOrigin::Trait;
            edges.push(e);
        }
    }
    edges
}

/// 선언 참조 `r`을 풀 해석과 그 출발 모듈.
///
/// - 필드 타입·별칭 우변·매크로 본문([`DeclRef::root_fallback`])은 예전 해석 그대로 선언 모듈에서
///   [`ModTree::resolve_all`]이다.
/// - 제네릭 bound·기본값·where 절은 선언 모듈에서 크레이트 루트로 넘어가지 않는 [`ModTree::resolve_all_scoped`]다.
///   다만 앞 `::` 경로([`DeclRef::leading_colon`])는 판에 따라 다르다. 2015 판에서 `::Tr`·`::m::Tr`은 크레이트 루트
///   경로라 크레이트 루트 모듈에서 [`ModTree::resolve_all`]로 푼다(루트의 `extern crate`·`use`가 들인 이름도 루트에서
///   보인다). 2018 판 이후의 `::dep::Tr`은 외부 크레이트라 [`ModTree::resolve_all_extern`]이다 — 선언 모듈에 같은 이름의
///   `mod dep`이 있어도 그것이 아니다.
///
/// 판은 [`ModTree::edition_2015`]가 알려 준다(소스 수확은 cargo 메타데이터의 판으로 채운다 — 매니페스트에 판이 없으면
/// cargo가 2015로 준다).
fn decl_resolver(tree: &ModTree, r: &DeclRef) -> (ResolveFn, String) {
    if r.root_fallback {
        // 크레이트 루트로 넘어가기는 2015 판과 추정 간선(매크로 본문)에만 남긴다. 2018 판
        // 이후 `use`가 아닌 경로의 묶이지 않은 첫 이름은 외부 크레이트나 prelude다 —
        // 하위 모듈의 `Result<u32, io::Error>`가 루트의 `type Result<T>`로 확정 간선을
        // 달면 거짓 순환·거짓 규칙 위반이 된다.
        let resolve: ResolveFn = if r.tentative || legacy_root_paths(tree, &r.module) {
            ModTree::resolve_all
        } else {
            ModTree::resolve_all_scoped
        };
        return (resolve, r.module.clone());
    }
    if !r.leading_colon {
        return (ModTree::resolve_all_scoped, r.module.clone());
    }
    let root = crate_of(&r.module);
    if tree.edition_2015.contains(&root) {
        (ModTree::resolve_all, root)
    } else {
        (ModTree::resolve_all_extern, r.module.clone())
    }
}

/// 이 모듈의 크레이트가 2015 판인가 — 그 판에서만 `use`가 아닌 경로의 크레이트 루트
/// 넘어가기를 남긴다(앞 `::` 경로가 크레이트 루트 기준이고 세그먼트가 그 `::`를 버린다).
fn legacy_root_paths(tree: &ModTree, module: &str) -> bool {
    tree.edition_2015.contains(&crate_of(module))
}

/// 경로 하나를 이름공간 자리에서 해석하는 [`ModTree`] 메서드 — [`ModTree::resolve_all`]이나 크레이트 루트로 넘어가지
/// 않는 [`ModTree::resolve_all_scoped`]다.
type ResolveFn = fn(&ModTree, &str, &[String], &DepCrates, Option<Ns>) -> Vec<Resolved>;

/// 선언 경로([`DeclSlot`]의 자리)를 `resolve`로 해석한다 — 대상마다 거쳐 온 임포트의 조건을 싣는다
/// ([`ModTree::resolve_all`]).
fn resolve_decl_path(
    tree: &ModTree,
    resolve: ResolveFn,
    module: &str,
    path: &[String],
    dep_crates: &DepCrates,
    slot: DeclSlot,
) -> Vec<Resolved> {
    match slot {
        DeclSlot::Type => resolve(tree, module, path, dep_crates, Some(Ns::Type)),
        DeclSlot::Value => {
            let found = resolve(tree, module, path, dep_crates, Some(Ns::Value));
            if found.is_empty() {
                decl_type_relative_prefix(tree, resolve, module, path, dep_crates)
            } else {
                found
            }
        }
        // 타입 이름공간에 묶인 것이 없으면 해석이 다른 이름공간으로 넘어가니, 그렇게 얻은 대상은 버린다.
        DeclSlot::TypeOrConstParam => resolve(tree, module, path, dep_crates, Some(Ns::Type))
            .into_iter()
            .filter(|to| names_type(tree, dep_crates, &to.target))
            .collect(),
        DeclSlot::Any => resolve(tree, module, path, dep_crates, None),
        DeclSlot::Macro => resolve(tree, module, path, dep_crates, Some(Ns::Macro)),
        DeclSlot::Method => Vec::new(),
    }
}

/// `macro_rules!` 본문의 메서드 호출 `.m(..)` — 수신자를 모르니 같은 이름 메서드 전부로 추정 간선을 단다. 상한과
/// 총량 예산은 본문의 이름 팬아웃과 같다. `fanned`는 이미 펼친 (소유자, 이름, 조건)이다 — 같은 간선이 되는 호출은
/// 세기만 한다. 다시 펼치면 예산을 헛되이 써 뒤의 다른 메서드 호출이 간선을 잃는다(본문의 이름 팬아웃과 같은 규칙).
fn macro_method_edges<'r>(
    r: &'r DeclRef,
    method_index: &BTreeMap<String, Vec<String>>,
    fanned: &mut BTreeSet<(&'r str, &'r str, &'r Option<String>)>,
    harvest: &mut Harvest,
    edges: &mut Vec<Edge>,
) {
    let Some((name, ids)) = r.path.first().and_then(|n| Some((n, method_index.get(n)?))) else {
        return;
    };
    let call = (r.owner.as_str(), name.as_str(), &r.cfg);
    if fanned.contains(&call) {
        harvest.fanned_method_calls += 1;
        return;
    }
    match fanout::select(ids, None) {
        Fanned::Candidates(picked) if fanout::fits(harvest.fan_out_edges, picked.len()) => {
            harvest.fan_out_edges += picked.len();
            harvest.fanned_method_calls += 1;
            fanned.insert(call);
            for id in picked {
                let mut e = Edge::maybe(r.owner.clone(), id.to_string(), EdgeKind::References);
                e.cfg = r.cfg.clone();
                edges.push(e);
            }
        }
        Fanned::Candidates(_) => {
            harvest.over_budget_method_calls += 1;
            harvest.over_budget_method_names.insert(name.clone());
        }
        Fanned::OutOfReach => {}
        Fanned::Capped => {
            harvest.capped_method_calls += 1;
            harvest.capped_method_names.insert(name.clone());
        }
    }
}

/// `macro_rules!` 본문의 풀리지 않은 경로 `Made::build` — 앞부분이 타입이면 그 타입과, 그 타입의 같은 이름 메서드
/// (고유·트레이트 impl)다. 본문의 타입 상대 경로와 같은 앞부분 규칙이다([`is_prefix_type`]).
fn macro_type_relative(
    tree: &ModTree,
    resolve: ResolveFn,
    module: &str,
    path: &[String],
    method_index: &BTreeMap<String, Vec<String>>,
) -> Vec<Resolved> {
    let owners = decl_type_relative_prefix(tree, resolve, module, path, &DepCrates::new());
    let ids = path.last().and_then(|name| method_index.get(name));
    let mut out = Vec::new();
    for owner in owners {
        let prefix = owner_prefix(&owner.target);
        let methods = ids
            .into_iter()
            .flatten()
            .filter(|id| id.starts_with(&prefix));
        out.extend(methods.map(|id| Resolved {
            target: id.clone(),
            cfg: owner.cfg.clone(),
        }));
        out.push(owner);
    }
    out
}

/// 정점 `id`가 모듈이 선언한 값·타입·매크로 아이템인가 — 모듈과 크레이트는 아니다.
fn names_item(tree: &ModTree, id: &str) -> bool {
    id.rsplit_once("::").is_some_and(|(parent, name)| {
        tree.modules.get(parent).is_some_and(|m| {
            m.value_items.contains(name) || m.macro_items.contains(name) || is_prefix_type(tree, id)
        })
    })
}

/// 워크스페이스 아이템 이름 — 매크로 본문에서 풀리지 않은 이름이 워크스페이스의 것일 수 있는지 본다. 처음 물을 때
/// 한 번만 모은다.
#[derive(Default)]
struct MacroNames(Option<(BTreeSet<String>, BTreeSet<String>)>);

impl MacroNames {
    /// 풀리지 않은 `path`와 같은 이름의 아이템이 워크스페이스 어딘가에 있는가 — 한 세그먼트면 그 이름의 값·타입·
    /// 매크로 아이템, 두 세그먼트 이상이면 앞부분과 같은 이름의 타입과 마지막 이름의 아이템·메서드가 함께 있을
    /// 때다. `println!`·`Vec::new`처럼 워크스페이스에 없는 이름은 세지 않는다.
    fn known(
        &mut self,
        tree: &ModTree,
        method_index: &BTreeMap<String, Vec<String>>,
        path: &[String],
    ) -> bool {
        let (items, types) = self.0.get_or_insert_with(|| {
            let (mut items, mut types) = (BTreeSet::new(), BTreeSet::new());
            for (path, module) in &tree.modules {
                let own = |name: &&String| is_prefix_type(tree, &format!("{path}::{name}"));
                types.extend(module.type_items.iter().filter(own).cloned());
                items.extend(module.value_items.iter().cloned());
                items.extend(module.macro_items.iter().cloned());
            }
            (items, types)
        });
        match path {
            [name] => items.contains(name) || types.contains(name),
            [.., owner, name] => {
                types.contains(owner) && (items.contains(name) || method_index.contains_key(name))
            }
            [] => false,
        }
    }
}

/// 값 이름공간에서 풀리지 않은 표현식 자리 경로(`[u8; S::K]`의 연관 상수, `[u8; E::B as usize]`의 배리언트,
/// `[u8; S::len()]`의 연관 함수, `<S as Tr>::K`)의 앞부분 타입 — 마지막 세그먼트를 뺀 경로를 타입 이름공간에서
/// 해석해 타입 아이템([`is_prefix_type`])만 남긴다. rustc는 그 경로를 앞부분 타입의 사용으로 본다. 연관 상수·배리언트는
/// 정점이 없어 예전에는 아무것도 잇지 않았고, 그렇게만 쓰는 타입이 rustc 경고 없이 unreachable이었다. 본문의 타입
/// 상대 경로(`BodyVisitor::type_relative_value`·`type_relative_call`)와 같은 앞부분 규칙이다 — 다른 이름공간으로
/// 넘어간 해석(`use std::f64;` 옆 `fn f64`의 `f64::DIGITS`)은 버린다. 앞부분이 모듈이면(매크로가 만든 상수
/// `m::G`) 잇지 않는다 — 본문은 호출이 아닌 경로에서만 모듈을 잇는데, 선언의 표현식 자리는 호출과 경로를 가르지
/// 않는다. 앞부분 타입 아래의 메서드(`S::len`)는 잇지 않는다 — 선언 간선은 메서드 색인을 보지 않는다.
fn decl_type_relative_prefix(
    tree: &ModTree,
    resolve: ResolveFn,
    module: &str,
    path: &[String],
    dep_crates: &DepCrates,
) -> Vec<Resolved> {
    let Some((_, prefix)) = path.split_last().filter(|(_, prefix)| !prefix.is_empty()) else {
        return Vec::new();
    };
    resolve(tree, module, prefix, dep_crates, Some(Ns::Type))
        .into_iter()
        .filter(|owner| is_prefix_type(tree, &owner.target))
        .collect()
}

/// 정점 `id`가 타입 상대 경로(`Type::name`)의 앞부분으로 이을 타입인가 — 부모 모듈의 타입 이름공간 아이템
/// (struct·enum·union·trait·타입 별칭)이고 모듈이 아니다. 아이템 표의 타입 이름에는 `mod`도 있어, 정점이 있는
/// 모듈·순환이나 깊이로 건너뛴 모듈([`ModTree::skipped_mods`])·파일이 없어 싣지 않은 `mod`([`ModTree::unloaded_mods`])를
/// 뺀다 — 뒤의 둘은 정점이 없어 이으면 유령 정점으로 가는 간선이다.
fn is_prefix_type(tree: &ModTree, id: &str) -> bool {
    !tree.modules.contains_key(id)
        && !tree.skipped_mods.contains_key(id)
        && !tree.unloaded_mods.contains(id)
        && id.rsplit_once("::").is_some_and(|(parent, name)| {
            tree.modules
                .get(parent)
                .is_some_and(|m| m.type_items.contains(name))
        })
}

/// 정점 `id`가 타입 이름공간에 있을 수 있는가 — 부모 모듈의 타입 이름공간 아이템(struct·enum·union·trait·타입
/// 별칭)이거나, 안을 보지 못해 이름공간을 모르는 외부 크레이트 정점이다.
fn names_type(tree: &ModTree, dep_crates: &DepCrates, id: &str) -> bool {
    dep_crates.external.contains(id)
        || id.rsplit_once("::").is_some_and(|(parent, name)| {
            tree.modules
                .get(parent)
                .is_some_and(|m| m.type_items.contains(name))
        })
}

/// 필드 타입(별칭이면 우변) 참조를 모으는 소유 타입 — 정점 ID·모듈·제네릭·선언 위치를 한데 묶는다.
struct DeclOwner<'a> {
    id: &'a str,
    module: &'a str,
    /// `Self`가 가리키는 타입 경로 — 타입 선언이면 그 이름, impl이면 self 타입, 자유 함수면 비어 있다.
    self_ty: Vec<String>,
    /// 타입 이름공간을 가리는 제네릭 매개변수 — 필드의 `T`는 경로가 아니다.
    type_params: BTreeSet<String>,
    /// const 제네릭 매개변수 — 표현식 자리(배열 길이 `[u8; N]`, `{N}` 인자)의 `N`은 그 매개변수고, 맨 인자
    /// (`Buf<N>`)의 `N`은 같은 이름의 타입이 없으면 그 매개변수다.
    const_params: BTreeSet<String>,
    /// 모은 경로에 달 선언의 종류([`DeclRef::origin`]).
    origin: DeclOrigin,
    file: &'a PathBuf,
    start: usize,
}

impl<'a> DeclOwner<'a> {
    /// 타입 선언 하나의 소유자. `start`는 그 선언의 시작 위치다.
    fn new(
        id: &'a str,
        module: &'a str,
        ident: &syn::Ident,
        generics: &syn::Generics,
        file: &'a PathBuf,
        start: usize,
    ) -> DeclOwner<'a> {
        DeclOwner::scoped(
            id,
            module,
            vec![ident.to_string()],
            &[generics],
            file,
            start,
        )
    }

    /// 제네릭 스코프 `scopes`(impl과 그 메서드처럼 여럿일 수 있다) 안의 선언 하나의 소유자 — 그 매개변수들은
    /// 경로가 아니다. `start`는 소유 정점을 등록한 선언의 시작 위치다.
    fn scoped(
        id: &'a str,
        module: &'a str,
        self_ty: Vec<String>,
        scopes: &[&syn::Generics],
        file: &'a PathBuf,
        start: usize,
    ) -> DeclOwner<'a> {
        DeclOwner {
            id,
            module,
            self_ty,
            type_params: scopes
                .iter()
                .flat_map(|generics| generics.type_params())
                .map(|param| param.ident.to_string())
                .collect(),
            const_params: scopes
                .iter()
                .flat_map(|generics| generics.const_params())
                .map(|param| param.ident.to_string())
                .collect(),
            origin: DeclOrigin::Item,
            file,
            start,
        }
    }

    /// 이 소유자가 트레이트 선언이다 — 모은 경로에 [`DeclOrigin::Trait`]를 단다.
    fn of_trait(mut self) -> DeclOwner<'a> {
        self.origin = DeclOrigin::Trait;
        self
    }

    /// 함수·메서드의 제네릭 bound와 where 절을 시그니처의 경로로 넣는다([`DeclOrigin::Signature`]).
    fn push_signature_generics(
        mut self,
        generics: &syn::Generics,
        cfg: &Option<String>,
        out: &mut Vec<DeclRef>,
    ) {
        self.origin = DeclOrigin::Signature;
        self.push_generics(generics, cfg, out);
    }

    /// bound 목록(`trait Tr: A + B`, `type Item: C`)의 경로를 선언 참조로 넣는다.
    fn push_bounds<'b>(
        &self,
        bounds: impl IntoIterator<Item = &'b syn::TypeParamBound>,
        cfg: &Option<String>,
        out: &mut Vec<DeclRef>,
    ) {
        let mut paths = DeclTypeVisitor::default();
        for bound in bounds {
            paths.visit_type_param_bound(bound);
        }
        self.push_paths(paths.paths, cfg, false, out);
    }

    /// 연관 타입의 우변·기본값 `ty`의 경로를 선언 참조로 넣는다.
    fn push_type(&self, ty: &syn::Type, cfg: &Option<String>, out: &mut Vec<DeclRef>) {
        let mut paths = DeclTypeVisitor::default();
        paths.visit_type(ty);
        self.push_paths(paths.paths, cfg, false, out);
    }

    /// 필드 (타입, 조건) 목록의 경로를 선언 참조로 넣는다.
    fn push_fields(&self, fields: Vec<(&syn::Type, Option<String>)>, out: &mut Vec<DeclRef>) {
        for (ty, cfg) in fields {
            let mut paths = DeclTypeVisitor::default();
            paths.visit_type(ty);
            self.push_paths(paths.paths, &cfg, true, out);
        }
    }

    /// 제네릭 매개변수의 bound·기본값과 where 절의 경로를 선언 참조로 넣는다 — `type A<T: Tr> = ..`의 `Tr`,
    /// `type Result<T, E = Error> = ..`의 `Error`, `struct D<const N: usize = DEF>`의 `DEF`, `enum E<T> where T:
    /// OnlyWhere`의 `OnlyWhere`. const 매개변수의 타입(`usize`)은 이름 붙이는 아이템이 아니라 보지 않는다.
    /// 별칭·struct·enum·union과 트레이트·fn·impl(메서드·연관 타입 포함)이 모두 같은 규칙이다.
    ///
    /// 매개변수마다 자기 `#[cfg]`를 아이템 조건에 더한다 — `struct P<#[cfg(unix)] X: UnixOnly, #[cfg(windows)] X:
    /// WinOnly>`의 `WinOnly`는 windows 빌드에서만 쓰인다(필드의 `#[cfg]`와 같다). 버리면 `--target` 리눅스가 쓰이지 않는
    /// `WinOnly`를 내지 못했다. where 절은 아이템 조건이다. 첫 세그먼트가 묶이지 않은 경로는 크레이트 루트로 넘어가지
    /// 않는다([`DeclRef::root_fallback`]).
    fn push_generics(
        &self,
        generics: &syn::Generics,
        cfg: &Option<String>,
        out: &mut Vec<DeclRef>,
    ) {
        for param in &generics.params {
            let mut paths = DeclTypeVisitor::default();
            let attrs = match param {
                syn::GenericParam::Type(t) => {
                    for bound in &t.bounds {
                        paths.visit_type_param_bound(bound);
                    }
                    if let Some(default) = &t.default {
                        paths.visit_type(default);
                    }
                    &t.attrs
                }
                syn::GenericParam::Const(c) => {
                    if let Some(default) = &c.default {
                        paths.visit_expr(default);
                    }
                    &c.attrs
                }
                syn::GenericParam::Lifetime(_) => continue,
            };
            self.push_paths(paths.paths, &with_attr_cfg(attrs, cfg), false, out);
        }
        if let Some(clause) = &generics.where_clause {
            let mut paths = DeclTypeVisitor::default();
            paths.visit_where_clause(clause);
            self.push_paths(paths.paths, cfg, false, out);
        }
    }

    /// 모은 (경로, 자리)를 선언 참조로 넣는다 — 이 선언의 제네릭 매개변수는 빼고([`decl_slot`]), `Self`는 이
    /// 타입 이름으로 바꾼다. `root_fallback`은 [`DeclRef::root_fallback`]이다.
    fn push_paths(
        &self,
        paths: Vec<(Vec<String>, PathPos, bool)>,
        cfg: &Option<String>,
        root_fallback: bool,
        out: &mut Vec<DeclRef>,
    ) {
        for (path, pos, leading_colon) in paths {
            let Some(slot) = decl_slot(&path, pos, &self.type_params, &self.const_params) else {
                continue;
            };
            let path = substitute_self(&path, &self.self_ty).unwrap_or(path);
            out.push(DeclRef {
                owner: self.id.to_string(),
                module: self.module.to_string(),
                path,
                cfg: cfg.clone(),
                tentative: false,
                slot,
                root_fallback,
                leading_colon,
                origin: self.origin,
                file: self.file.clone(),
                start: self.start,
            });
        }
    }
}

/// 선언 타입 안 경로 하나를 해석할 자리 — 그 선언의 제네릭 매개변수면 `None`(경로가 아니다).
///
/// 타입 매개변수는 첫 세그먼트로 가린다(`T`, `T::Assoc`). const 매개변수는 값 이름공간이라 표현식 자리의 한
/// 세그먼트 경로만 가린다 — rustc도 `[u8; N]`의 `N`은 그 매개변수로 읽는다. 맨 제네릭 인자(`Buf<N>`)는 rustc가
/// 타입 이름공간부터 찾으니, 이름이 const 매개변수면 타입일 때만 잇는다([`DeclSlot::TypeOrConstParam`]). 가리지
/// 않으면 같은 이름의 모듈 아이템(`struct N`, `const N`)으로 거짓 간선이 붙었다. 나머지 표현식 자리는 값
/// 이름공간, 타입 자리는 타입 이름공간이 먼저다.
fn decl_slot(
    path: &[String],
    pos: PathPos,
    type_params: &BTreeSet<String>,
    const_params: &BTreeSet<String>,
) -> Option<DeclSlot> {
    if path.first().is_some_and(|name| type_params.contains(name)) {
        return None;
    }
    let const_param = matches!(path, [name] if const_params.contains(name));
    match pos {
        PathPos::Expr if const_param => None,
        PathPos::Expr => Some(DeclSlot::Value),
        PathPos::BareArg if const_param => Some(DeclSlot::TypeOrConstParam),
        PathPos::Type | PathPos::BareArg => Some(DeclSlot::Type),
    }
}

/// struct·배리언트 필드마다 (타입, 아이템 조건과 필드 `#[cfg]`를 합친 조건).
fn fields_with_cfg<'f>(
    fields: &'f syn::Fields,
    cfg: &Option<String>,
) -> Vec<(&'f syn::Type, Option<String>)> {
    fields.iter().map(|f| (&f.ty, field_cfg(f, cfg))).collect()
}

/// 필드 하나의 조건 — 필드 자신의 `#[cfg]`가 있으면 아이템 조건과 합친다.
fn field_cfg(field: &syn::Field, cfg: &Option<String>) -> Option<String> {
    with_attr_cfg(&field.attrs, cfg)
}

/// 아이템 안 구성 요소(필드·제네릭 매개변수)의 조건 — 그 속성의 `#[cfg]`가 있으면 아이템 조건 `cfg`와 합친다.
fn with_attr_cfg(attrs: &[syn::Attribute], cfg: &Option<String>) -> Option<String> {
    match cfg_of(attrs) {
        Some(condition) => conjoin(cfg, &condition),
        None => cfg.clone(),
    }
}

/// `macro_rules!` 정의 본문의 토큰에서 두 세그먼트 이상의 경로(`a::b`, `crate::a`, `$crate::a`,
/// `self::a`, `super::a`)를 모은다. `$crate`는 `crate`로 바꾼다. 메타변수(`$x`)로 시작하는 경로는
/// 펼친 곳의 토큰이라 건너뛴다. 한 세그먼트 이름은 지역 변수·키워드와 구별할 수 없어 모으지 않는다.
fn macro_body_paths(tokens: proc_macro2::TokenStream) -> Vec<Vec<String>> {
    token_paths(tokens, 2)
}

/// `macro_rules!` 정의의 펼침 쪽 토큰에서 쓰임이 드러나는 한 세그먼트 이름과 그 자리 — 호출(`helper()`,
/// `helper::<T>()`), 구조체 리터럴(`Made { .. }`), 매크로 호출(`other!(..)`), 메서드 호출(`.kick()`)이다. 그 밖의 한
/// 세그먼트 이름은 지역 변수·키워드와 구별할 수 없어 모으지 않는다. 본문이 새로 선언하는 이름(`fn helper()`)과
/// 메타변수, 두 세그먼트 이상의 경로([`macro_body_paths`])는 뺀다. 매처(`(foo ($x:expr)) =>`)의 토큰은 호출자가 적는
/// 문법이라 보지 않는다.
fn macro_body_uses(tokens: proc_macro2::TokenStream) -> Vec<(Vec<String>, DeclSlot)> {
    use proc_macro2::TokenTree;
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut out = Vec::new();
    for rule in trees.windows(3) {
        if let [TokenTree::Punct(eq), TokenTree::Punct(gt), TokenTree::Group(body)] = rule {
            if eq.as_char() == '=' && gt.as_char() == '>' {
                collect_macro_uses(body.stream(), &mut out);
            }
        }
    }
    out
}

/// [`macro_body_uses`]의 재귀 — 괄호 묶음 안까지 내려간다.
fn collect_macro_uses(tokens: proc_macro2::TokenStream, out: &mut Vec<(Vec<String>, DeclSlot)>) {
    use proc_macro2::{Delimiter, TokenTree};
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let punct = |at: Option<usize>, want: char| {
        at.and_then(|at| trees.get(at))
            .is_some_and(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == want))
    };
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(g) = &trees[i] {
            collect_macro_uses(g.stream(), out);
            i += 1;
            continue;
        }
        if is_metavariable(&trees, i) {
            i = skip_path_tail(&trees, i + 2);
            continue;
        }
        let (path, next) = token_path_at(&trees, i);
        let at = i;
        i = next.max(i + 1);
        if path.len() != 1 {
            continue;
        }
        let before = at.checked_sub(1);
        // `'a`와 `<T>::name`은 이름이 아니라 수명과 타입 상대 경로의 꼬리다.
        if punct(before, '\'') || punct(before, ':') && punct(at.checked_sub(2), ':') {
            continue;
        }
        let declares = |at: Option<usize>| {
            at.and_then(|at| trees.get(at)).is_some_and(|t| {
                matches!(t, TokenTree::Ident(id) if [
                    "fn", "struct", "enum", "union", "trait", "mod", "macro_rules",
                ].iter().any(|word| id == word))
            })
        };
        if declares(before) || punct(before, '!') && declares(at.checked_sub(2)) {
            continue;
        }
        // 터보피시(`helper::<T>()`)면 경로 읽기가 `::`까지 지나 `<`에서 멈춘다.
        let turbofish = next > at + 1 && punct(Some(next), '<');
        let slot = match trees.get(next) {
            Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis => DeclSlot::Value,
            Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace => DeclSlot::Type,
            Some(TokenTree::Punct(p)) if p.as_char() == '!' && !punct(Some(next + 1), '=') => {
                DeclSlot::Macro
            }
            _ if turbofish => DeclSlot::Value,
            _ => continue,
        };
        // `a.b()`의 `.`은 메서드 호출이고, `..helper()`의 `..`은 범위·구조체 갱신이다.
        let method = punct(before, '.') && !punct(at.checked_sub(2), '.');
        if !method {
            out.push((path, slot));
        } else if slot == DeclSlot::Value {
            out.push((path, DeclSlot::Method));
        }
    }
}

/// 토큰에서 세그먼트가 `min_segments` 이상인 경로를 모은다 — 규칙은 [`macro_body_paths`]와 같다.
fn token_paths(tokens: proc_macro2::TokenStream, min_segments: usize) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    collect_token_paths(tokens, min_segments, &mut out);
    out
}

/// [`token_paths`]의 재귀 — 괄호 묶음 안까지 내려간다.
fn collect_token_paths(
    tokens: proc_macro2::TokenStream,
    min_segments: usize,
    out: &mut Vec<Vec<String>>,
) {
    use proc_macro2::TokenTree;
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        if let TokenTree::Group(g) = &trees[i] {
            collect_token_paths(g.stream(), min_segments, out);
            i += 1;
            continue;
        }
        if is_metavariable(&trees, i) {
            i = skip_path_tail(&trees, i + 2);
            continue;
        }
        let (path, next) = token_path_at(&trees, i);
        if path.len() >= min_segments.max(1) {
            out.push(path);
        }
        i = next.max(i + 1);
    }
}

/// `i`가 `$crate`가 아닌 메타변수(`$x`)의 시작인가.
fn is_metavariable(trees: &[proc_macro2::TokenTree], i: usize) -> bool {
    use proc_macro2::TokenTree;
    matches!(
        (trees.get(i), trees.get(i + 1)),
        (Some(TokenTree::Punct(p)), Some(TokenTree::Ident(id))) if p.as_char() == '$' && id != "crate"
    )
}

/// 메타변수 뒤에 이어진 `::이름` 꼬리를 건너뛴 위치.
fn skip_path_tail(trees: &[proc_macro2::TokenTree], mut i: usize) -> usize {
    while is_path_separator(trees, i)
        && matches!(trees.get(i + 2), Some(proc_macro2::TokenTree::Ident(_)))
    {
        i += 3;
    }
    i
}

/// `i`에서 시작하는 경로의 세그먼트와 경로 다음 위치 — 경로가 아니면 빈 목록과 `i`.
fn token_path_at(trees: &[proc_macro2::TokenTree], mut i: usize) -> (Vec<String>, usize) {
    use proc_macro2::TokenTree;
    let mut segs = Vec::new();
    loop {
        match (trees.get(i), trees.get(i + 1)) {
            (Some(TokenTree::Punct(p)), Some(TokenTree::Ident(id)))
                if p.as_char() == '$' && id == "crate" =>
            {
                segs.push("crate".to_string());
                i += 2;
            }
            (Some(TokenTree::Ident(id)), _) => {
                segs.push(id.to_string());
                i += 1;
            }
            _ => break,
        }
        if !is_path_separator(trees, i) {
            break;
        }
        i += 2;
    }
    (segs, i)
}

/// `i`와 `i + 1`이 경로 구분자 `::`인가.
fn is_path_separator(trees: &[proc_macro2::TokenTree], i: usize) -> bool {
    use proc_macro2::{Spacing, TokenTree};
    matches!(
        (trees.get(i), trees.get(i + 1)),
        (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b)))
            if a.as_char() == ':' && a.spacing() == Spacing::Joint && b.as_char() == ':'
    )
}

/// 본문을 방문해 call/references/매크로 간선을 만든다(2패스).
/// 이름 팬아웃은 `method_index`의 같은 이름 메서드 전부를 후보로 삼는다(크레이트로 좁히지 않는다 —
/// 의존 그래프를 모른다). 후보가 팬아웃 폭 상한을 넘는 호출은 간선 없이 [`Harvest`]에 센다.
/// 워크스페이스 수확은 의존 폐포로 좁히는 변형을 쓴다.
pub fn bodies(
    items: &[BodyItem],
    tree: &ModTree,
    dep_crates: &DepCrates,
    method_index: &BTreeMap<String, Vec<String>>,
    harvest: &mut Harvest,
) -> Vec<Edge> {
    bodies_within(
        items,
        tree,
        dep_crates,
        method_index,
        &fanout::Reach::new(),
        harvest,
    )
}

/// [`bodies`]와 같되 이름 팬아웃의 고유·트레이트 선언 메서드 후보를 본문 크레이트의 의존 폐포
/// (`reach`)로 좁힌다 — 의존 관계가 없는 크레이트의 같은 이름 메서드로 간선이 퍼지지 않게 한다.
pub(crate) fn bodies_within(
    items: &[BodyItem],
    tree: &ModTree,
    dep_crates: &DepCrates,
    method_index: &BTreeMap<String, Vec<String>>,
    reach: &fanout::Reach,
    harvest: &mut Harvest,
) -> Vec<Edge> {
    let mut edges = Vec::new();
    for b in items {
        let visible = reach.get(&crate_of(&b.module));
        edges.extend(body_edges_within(
            b,
            tree,
            dep_crates,
            method_index,
            visible,
            harvest,
        ));
        edges.extend(signature_edges(b, tree, dep_crates));
    }
    edges
}

/// 본문 하나의 syn 방문 — 표현식 안의 호출·참조·매크로 간선.
/// semantic 엔진이 못 보는 본문(cfg 비활성·매크로 생성 정의)의 폴백이기도 하다.
/// 이름 팬아웃은 [`bodies`]와 같이 좁히지 않는다.
///
/// 본문 블록의 최상위 문장은 중첩 블록의 문장과 규칙이 다르다. 최상위에서는 지역 겹을 새로 열지
/// 않고(`let` 묶음은 매개변수 겹에 들어간다), `let .. else`의 else 블록을 초기식보다 먼저 보며,
/// 문장 매크로(`;`로 끝나거나 중괄호로 감싼 문장 위치 매크로 호출)는 표현식 매크로처럼 인자를
/// 파싱한다 — 중첩 블록의 문장 매크로도 같다. 함수 안 아이템(`fn` 안의 `fn`, 지역 `impl`)은
/// 최상위든 중첩 블록이든 본다 — 정점이 없는 그 아이템의 간선은 바깥 본문이 소유한다.
pub fn body_edges(
    b: &BodyItem,
    tree: &ModTree,
    dep_crates: &DepCrates,
    method_index: &BTreeMap<String, Vec<String>>,
    harvest: &mut Harvest,
) -> Vec<Edge> {
    body_edges_within(b, tree, dep_crates, method_index, None, harvest)
}

/// [`body_edges`]의 본체 — `visible`(본문 크레이트의 의존 폐포, None이면 좁히지 않음)로 이름
/// 팬아웃의 고유·트레이트 선언 메서드 후보를 좁힌다.
fn body_edges_within(
    b: &BodyItem,
    tree: &ModTree,
    dep_crates: &DepCrates,
    method_index: &BTreeMap<String, Vec<String>>,
    visible: Option<&BTreeSet<String>>,
    harvest: &mut Harvest,
) -> Vec<Edge> {
    let mut params = b.params.clone();
    params.extend(
        b.generic_scopes
            .iter()
            .flat_map(|scope| scope.const_params())
            .map(|param| param.ident.to_string()),
    );
    let mut vis = BodyVisitor {
        type_params: generic_type_parameters(b),
        bounds: generic_bounds(b),
        open_self: b.self_ty.is_none(),
        owner: &b.id,
        module: &b.module,
        self_ty: b.self_ty.as_deref(),
        tree,
        dep_crates,
        method_index,
        conditional_methods: &harvest.conditional_methods,
        visible,
        edge_cfg: &b.cfg,
        in_unsafe: 0,
        scopes: locals::Scopes::with_params(&params),
        block_items: Vec::new(),
        cond_locals: BTreeMap::new(),
        stmt_cfg: None,
        edges: Vec::new(),
        unresolved: 0,
        fanned: 0,
        out_of_reach: 0,
        capped: 0,
        capped_names: BTreeSet::new(),
        fan_out_edges: harvest.fan_out_edges,
        fanned_out: BTreeSet::new(),
        over_budget: 0,
        over_budget_names: BTreeSet::new(),
        ext_macros: 0,
    };
    vis.visit_body(b.body);
    harvest.unresolved_paths += vis.unresolved;
    harvest.fanned_method_calls += vis.fanned;
    harvest.out_of_reach_method_calls += vis.out_of_reach;
    harvest.capped_method_calls += vis.capped;
    harvest.capped_method_names.append(&mut vis.capped_names);
    harvest.fan_out_edges = vis.fan_out_edges;
    harvest.over_budget_method_calls += vis.over_budget;
    harvest
        .over_budget_method_names
        .append(&mut vis.over_budget_names);
    harvest.external_macros += vis.ext_macros;
    vis.edges
}

/// 시그니처 표면(파라미터·반환)의 타입 참조를 signature 간선으로 만든다.
/// semantic 엔진이 본문을 맡을 때도 이 부분은 syn이 권위다 — 두 경로가
/// 같은 간선을 내므로 엔진 선택과 무관하게 일관된다.
pub fn signature_edges(b: &BodyItem, tree: &ModTree, dep_crates: &DepCrates) -> Vec<Edge> {
    let mut edges = Vec::new();
    let type_params = generic_type_parameters(b);
    // `fn f<const N: usize>(a: [u8; N])`의 `N`은 그 매개변수다 — 필드·별칭 우변과 같은 규칙이다.
    let const_params: BTreeSet<String> = b
        .generic_scopes
        .iter()
        .flat_map(|scope| scope.const_params())
        .map(|param| param.ident.to_string())
        .collect();
    // 2018 판 이후에는 크레이트 루트로 넘어가지 않는다([`decl_resolver`]와 같은 규칙).
    let resolve: ResolveFn = if legacy_root_paths(tree, &b.module) {
        ModTree::resolve_all
    } else {
        ModTree::resolve_all_scoped
    };
    // 소유 아이템이 cfg면 시그니처 자체가 그 조건 아래 있으니 간선도 물려받는다.
    for t in &b.signature_surface {
        let mut sv = DeclTypeVisitor::default();
        sv.visit_type(t);
        for (p, pos, _) in sv.paths {
            let Some(slot) = decl_slot(&p, pos, &type_params, &const_params) else {
                continue;
            };
            // `-> Self`·`other: &Self`는 impl self 타입이다.
            let p = b
                .self_ty
                .as_deref()
                .and_then(|ty| substitute_self(&p, ty))
                .unwrap_or(p);
            // `#[cfg]`로 갈린 대안 임포트를 지나면 대안마다 간선이고, 간선은 거쳐 온 임포트의 조건을 함께 싣는다.
            let found = resolve_decl_path(tree, resolve, &b.module, &p, dep_crates, slot);
            // 재노출을 거친 타입(`facade::Config`)은 그 크레이트를 쓴 것이다([`ModTree::entry_crate`]).
            let targets = found.iter().map(|to| to.target.as_str());
            if let Some(head) = tree.entry_crate(&b.module, &p, dep_crates, targets) {
                let mut e = Edge::new(b.id.clone(), head, EdgeKind::References);
                e.cfg = b.cfg.clone();
                edges.push(e);
            }
            for to in found {
                if to.target != b.id {
                    let mut e = Edge::new(b.id.clone(), to.target, EdgeKind::Signature);
                    e.cfg = with_import_cfg(&b.cfg, &to.cfg);
                    edges.push(e);
                }
            }
        }
    }
    edges
}

/// 본문 방문자 — 호출·경로 참조·매크로 호출을 간선으로 옮긴다.
/// `unsafe {}` 블록 안에서 만든 간선은 경계 진입으로 표시한다.
struct BodyVisitor<'a> {
    type_params: BTreeSet<String>,
    /// 타입 매개변수(`T`)와 그 연관 타입(`T::Item`), 트레이트 안의 `Self`에 적힌 bound의 트레이트 경로 —
    /// `T::m()`의 후보를 그 트레이트로 좁힌다. 블록 안 아이템의 매개변수에는 없다(bound가 블록 `use`의 이름일 수 있어
    /// 좁히지 않는다).
    bounds: BTreeMap<String, Vec<Vec<String>>>,
    /// `Self`가 정해지지 않은 구현 타입인가 — 트레이트 기본 구현과 워크스페이스 밖 타입의 impl이다. 블록 안
    /// 아이템에서는 거짓이다.
    open_self: bool,
    owner: &'a str,
    module: &'a str,
    self_ty: Option<&'a [String]>,
    tree: &'a ModTree,
    dep_crates: &'a DepCrates,
    method_index: &'a BTreeMap<String, Vec<String>>,
    /// `#[cfg]`가 붙은 메서드 정점 → 조건([`Harvest::conditional_methods`]).
    conditional_methods: &'a BTreeMap<String, String>,
    /// 본문 크레이트의 의존 폐포 — 이름 팬아웃의 고유·트레이트 선언 메서드 후보를 좁힌다(None이면
    /// 좁히지 않는다).
    visible: Option<&'a BTreeSet<String>>,
    /// 소유 아이템의 cfg — 이 본문의 간선은 전부 그 조건 아래 있다.
    edge_cfg: &'a Option<String>,
    /// 현재 unsafe 블록 깊이 — 0보다 크면 간선에 unsafe를 찍는다.
    in_unsafe: usize,
    /// 지역 묶음 스택 — 단일 식별자 경로는 아이템보다 지역을 먼저 본다.
    scopes: locals::Scopes,
    /// 블록 안의 `use`·아이템 — 안쪽 블록이 뒤다. 블록 전체에서 모듈의 같은 이름을 가린다.
    block_items: Vec<BlockItems>,
    /// `#[cfg]`가 붙은 `let`이 묶은 이름 → 그 조건과 묶인 겹의 깊이([`locals::Scopes::top`]). 조건이 꺼진
    /// 빌드에서는 바깥의 같은 이름이 그대로 쓰이므로 가리지 않고, 그 이름의 간선에 조건의 부정을 싣는다 — 그
    /// `let`이 가리는 것(같은 겹과 바깥의 이름)에만이다([`CondLocal`]).
    cond_locals: BTreeMap<String, CondLocal>,
    /// 지금 방문 중인 문장·식에 붙은 `#[cfg]` — 그 안에서 만든 간선이 물려받는다.
    stmt_cfg: Option<String>,
    edges: Vec<Edge>,
    unresolved: usize,
    fanned: usize,
    out_of_reach: usize,
    capped: usize,
    capped_names: BTreeSet<String>,
    /// 수확이 지금까지 단 팬아웃 간선 수([`Harvest::fan_out_edges`]) — 총량 예산을 넘지 않게 본다.
    fan_out_edges: usize,
    /// 이 본문이 이미 펼친 호출 — 같은 호출을 다시 펼치면 같은 간선이다.
    fanned_out: BTreeSet<FanCall>,
    over_budget: usize,
    over_budget_names: BTreeSet<String>,
    ext_macros: usize,
}

impl BodyVisitor<'_> {
    /// 함수 안 `impl`·`trait`의 메서드 — 정점이 없어 바깥 본문이 소유한다. 매개변수는 그 본문에서
    /// 같은 이름의 아이템을 가리므로 `Item::Fn`처럼 묶는다(묶지 않으면 매개변수 호출이 모듈 함수로
    /// 읽혀 거짓 간선·순환이 생겼다). 시그니처의 타입 경로는 그대로 방문한다.
    fn visit_local_method(&mut self, sig: &syn::Signature, body: Option<&syn::Block>) {
        let saved_types = self.type_params.clone();
        self.type_params.extend(
            sig.generics
                .type_params()
                .map(|param| param.ident.to_string()),
        );
        self.scopes.push();
        for input in &sig.inputs {
            if let syn::FnArg::Typed(t) = input {
                self.scopes.bind(&t.pat);
            }
        }
        self.visit_signature(sig);
        if let Some(block) = body {
            self.visit_block(block);
        }
        self.scopes.pop();
        self.type_params = saved_types;
    }

    /// `<T>::X`·`<T as Tr>::X`를 호출이 아니라 값으로 쓴 경로 — `.map(<T>::new)`나 `let f = <T as Tr>::m;`.
    /// `<T>::X`는 타입 상대 경로라 `T::X`처럼 T의 연관 아이템을 가리킨다(`X`만 값 경로로 해석하면 같은
    /// 이름의 자유 아이템으로 오독한다). `<T as Tr>::m`은 트레이트 선언으로 가는 기존 해석에 더해, T가
    /// 그 트레이트를 구현한 `T::<Tr>::m`이 있으면 그것을 가리킨다 — 호출 위치와 같은 규칙이다. qself
    /// 타입과 경로의 타입 인자는 참조다.
    fn visit_qualified_value_path(&mut self, qself: &syn::QSelf, path: &syn::Path) {
        let segs = path_segments(path);
        let open = self.open_qself(&qself.ty);
        let dispatched = open && self.qualified_open_dispatch(qself, &segs, EdgeKind::References);
        let owners = match &*qself.ty {
            _ if open => Vec::new(),
            syn::Type::Path(ty) => self.resolve_in(&path_segments(&ty.path), Ns::Type),
            _ => Vec::new(),
        };
        if qself.position == 0 {
            match segs.last() {
                Some(name) if !owners.is_empty() => {
                    for ty in &owners {
                        self.push_associated(ty, name);
                    }
                }
                _ => self.unresolved += usize::from(!dispatched),
            }
        } else {
            let found = self.resolve_in(&segs[..qself.position], Ns::Type);
            self.push_all(found, EdgeKind::References);
            match self.resolve_value(&segs) {
                ValueRes::Item(ids) => self.push_all(ids, EdgeKind::References),
                ValueRes::Local => {}
                ValueRes::Unresolved => self.unresolved += 1,
            }
            if let Some(name) = segs.last() {
                for ty in &owners {
                    let exact = format!("{}::<{}>::{name}", ty.target, segs[qself.position - 1]);
                    if self
                        .method_index
                        .get(name)
                        .is_some_and(|ids| ids.contains(&exact))
                    {
                        self.push(exact, &ty.cfg, EdgeKind::References);
                    }
                }
            }
        }
        self.visit_type(&qself.ty);
        for segment in &path.segments {
            syn::visit::visit_path_arguments(self, &segment.arguments);
        }
    }

    /// 확정 간선 — `via`는 그 대상에 닿으려고 거친 `use` 임포트들의 조건이다([`Resolved::cfg`]). 간선은 소유
    /// 아이템의 조건과 그 조건이 모두 성립할 때만 있다.
    fn push(&mut self, to: String, via: &Option<String>, kind: EdgeKind) {
        // 외부 크레이트 정점으로의 간선 — 크레이트 안은 안 보이니
        // `dep::f()`의 call도 실은 "크레이트 경계 참조"다. 멤버 크레이트
        // 정점은 external에 없다 — 멤버 안은 실제 정점이다.
        let kind = if self.dep_crates.external.contains(to.as_str()) {
            EdgeKind::References
        } else {
            kind
        };
        if to != self.owner {
            let mut e = Edge::new(self.owner.to_string(), to, kind);
            e.cfg = self.edge_condition(via);
            e.unsafe_ = self.in_unsafe > 0;
            self.edges.push(e);
        }
    }

    /// 간선의 조건 — 소유 아이템의 조건, 지금 문장의 `#[cfg]`, 거쳐 온 임포트의 조건을 합친다.
    fn edge_condition(&self, via: &Option<String>) -> Option<String> {
        let own = with_import_cfg(self.edge_cfg, &self.stmt_cfg);
        with_import_cfg(&own, via)
    }

    /// `attrs`의 `#[cfg]` 아래에서 `visit`을 돈다 — 그 안의 간선은 조건을 물려받는다.
    fn under_cfg(&mut self, attrs: &[syn::Attribute], visit: impl FnOnce(&mut Self)) {
        let saved = self.stmt_cfg.clone();
        self.stmt_cfg = with_attr_cfg(attrs, &self.stmt_cfg);
        visit(self);
        self.stmt_cfg = saved;
    }

    /// `let`이 묶는 이름을 등록한다. `#[cfg]`가 붙은 `let`은 그 조건이 꺼진 빌드에 없다 —
    /// 이름을 가리지 않고 조건만 적어 둔다.
    fn bind_local(&mut self, l: &syn::Local) {
        match cfg_of(&l.attrs) {
            Some(condition) => {
                let mut names = Vec::new();
                locals::pat_bindings(&l.pat, &mut names);
                for name in names {
                    if !self.scopes.is_local(&name) {
                        let local = CondLocal {
                            condition: condition.clone(),
                            depth: self.scopes.top(),
                        };
                        self.cond_locals.insert(name, local);
                    }
                }
            }
            None => {
                let mut names = Vec::new();
                locals::pat_bindings(&l.pat, &mut names);
                for name in &names {
                    self.cond_locals.remove(name);
                }
                self.scopes.bind(&l.pat);
            }
        }
    }

    /// 블록의 `use`·아이템을 미리 모아 겹으로 쌓는다(뒤에 적힌 것도 블록 전체에서 보인다).
    fn push_block_items<'s>(&mut self, stmts: impl IntoIterator<Item = &'s syn::Stmt>) {
        let mut frame = BlockItems {
            locals: self.scopes.top(),
            ..BlockItems::default()
        };
        for stmt in stmts {
            if let syn::Stmt::Item(item) = stmt {
                frame.add(item);
            }
        }
        self.unresolved += self.settle_block_uses(&mut frame);
        // 블록 `use`는 묶은 이름을 경로로 다시 쓰지 않아도 그 크레이트 없이는 빌드되지 않는다 — `use facade::Ping
        // as _; 1u8.ping()`은 트레이트를 범위에 들이기만 한다. 모듈의 `use`처럼 들인 자리에서 의존 증거를 남긴다.
        // 다른 크레이트의 정점은 그 크레이트 루트로 잇는다(의존 증거일 뿐 그 아이템을 쓴 증거는 아니다).
        let own = crate_of(self.module);
        for leaf in std::mem::take(&mut frame.leaves) {
            let found = self
                .tree
                .resolve_all_use(self.module, &leaf.path, self.dep_crates, None);
            let targets = found.iter().map(|to| to.target.as_str());
            let entry = self
                .tree
                .entry_crate(self.module, &leaf.path, self.dep_crates, targets);
            let crates: BTreeSet<(String, Option<String>)> = found
                .iter()
                .map(|to| (crate_of(&to.target), to.cfg.clone()))
                .filter(|(krate, _)| *krate != own)
                .chain(entry.map(|head| (head, None)))
                .collect();
            for (krate, via) in crates {
                self.push(
                    krate,
                    &with_import_cfg(&leaf.cfg, &via),
                    EdgeKind::References,
                );
            }
        }
        self.block_items.push(frame);
    }

    /// 경로의 첫 이름이 블록 안의 아이템·`use`에 묶였으면 그 해석 — 모듈의 같은 이름보다
    /// 먼저다. `None`이면 블록에 묶이지 않았다. 블록 안 아이템 자체는 정점이 없어 빈 결과다.
    ///
    /// 같은 이름을 묶는 `use`가 여럿이면(`#[cfg(not(test))] use prod::run; #[cfg(test)] use mock::run;`)
    /// 후보마다 그 조건으로 해석한다 — 마지막 하나만 남기면 다른 빌드의 대상이 사라진다.
    ///
    /// 한 겹의 후보가 모든 빌드를 덮지 못하면 남은 조건으로 바깥 겹을 이어 찾는다 — `use crate::prod::run;
    /// { #[cfg(test)] use crate::mock::run; run(); }`의 일반 빌드는 바깥 블록의 `prod::run`이다. 안쪽 겹에서
    /// 곧장 모듈로 넘어가면 바깥 블록의 `use`가 사라졌다. 글롭과 조건부 지역 아이템도 같은 규칙이다.
    ///
    /// `floor`는 같은 이름의 지역 묶음(`let`·매개변수)이 있는 겹의 깊이다 — 그 겹과 그 바깥의 블록은 지역 묶음에
    /// 가려 보지 않고, 더 안쪽 블록의 `use`만 그 묶음을 가린다(`let run = || {}; { use crate::prod::run; run(); }`의
    /// 호출은 `prod::run`이다). 지역 묶음을 늘 먼저 보면 안쪽 `use`의 대상이 미도달이 됐다. 남은 빌드의 대상이
    /// 지역 묶음이나 정점 없는 블록 아이템이면 [`BlockHit::local`]이다.
    ///
    /// 글롭이 들이는 이름은 그 모듈의 선언이 있는 빌드에만 있다 — `mod mock { #[cfg(test)] pub fn run() {} }`의
    /// `use crate::mock::*;`는 일반 빌드에서 `run`을 내지 않으니 바깥의 `run`이 대상이다. 글롭의 조건만 보면 조건
    /// 없는 글롭이 모든 빌드를 덮는다고 읽혀 바깥의 `run`이 사라졌다. 글롭의 후보는 저마다 제 조건을 갖는다
    /// ([`Self::glob_candidates`]).
    ///
    /// `gate`는 같은 이름의 조건부 `let`이다 — 그 `let`이 묶인 겹과 그 바깥의 후보(모듈 포함)는 `let`이 꺼진
    /// 빌드에서만 대상이고, 더 안쪽 블록의 후보는 `let`을 가리니 그 조건과 무관하다.
    ///
    /// `use`는 경로가 가리키는 이름공간에만 이름을 묶는다([`Self::import_presence`]) — `use crate::mock::prod;`가
    /// 함수 `prod`를 들였으면 `prod::run()`의 `prod`(타입 이름공간)는 여전히 바깥의 모듈이다.
    fn resolve_block_item(
        &self,
        segs: &[String],
        ns: Option<Ns>,
        floor: Option<usize>,
        gate: Option<&CondLocal>,
    ) -> Option<BlockHit> {
        let first = segs.first()?;
        let single = segs.len() == 1;
        let mut hit = BlockHit::default();
        // 어느 겹에든 묶였는가, 그리고 지금까지 본 겹의 후보가 모두 꺼지는 조건(없으면 조건 없이 넘어온다).
        let mut bound = false;
        let mut remaining: Option<String> = None;
        let mut gate = gate;
        for frame in self.block_items.iter().rev() {
            if floor.is_some_and(|local| frame.locals <= local) {
                break;
            }
            // 조건부 `let`의 겹에 닿았다 — 여기부터의 후보는 그 `let`이 꺼진 빌드의 것이다.
            if let Some(local) = gate.filter(|local| frame.locals <= local.depth) {
                remaining = with_import_cfg(&remaining, &local.off());
                gate = None;
            }
            let named = |unconditional: &BTreeSet<String>,
                         conditional: &BTreeMap<String, Vec<String>>|
             -> (bool, Vec<String>) {
                (
                    unconditional.contains(first),
                    conditional.get(first).cloned().unwrap_or_default(),
                )
            };
            let (value, value_if) = named(&frame.values, &frame.cond_values);
            let (ty, type_if) = named(&frame.types, &frame.cond_types);
            let (mac, macro_if) = named(&frame.macros, &frame.cond_macros);
            let (local, local_if) = match (single, ns) {
                // 경로 앞부분은 타입 이름공간이다.
                (false, _) => (ty, type_if),
                (true, Some(Ns::Value)) => (value, value_if),
                (true, Some(Ns::Type)) => (ty, type_if),
                (true, Some(Ns::Macro)) => (mac, macro_if),
                (true, None) => (value || ty, [value_if, type_if].concat()),
            };
            if local {
                hit.local = true;
                return Some(hit);
            }
            // 조건부 지역 아이템(`#[cfg(test)] fn run() {}`)은 그 조건에서만 가린다.
            let mut off = BlockOff::default();
            for condition in &local_if {
                bound = true;
                off.add(&Some(condition.clone()));
            }
            // 경로 앞부분은 타입 이름공간에서 읽는다 — `use`는 경로가 가리키는 이름공간에만 이름을 묶는다.
            let member_ns = if single { ns } else { Some(Ns::Type) };
            for import in frame.uses.get(first).into_iter().flatten() {
                for (read, presence) in self.import_bindings(import, member_ns) {
                    bound = true;
                    let mut full = import.path.clone();
                    full.extend(segs[1..].iter().cloned());
                    let via = with_import_cfg(&presence, &remaining);
                    // 한 세그먼트 이름은 그 `use`가 묶은 이름공간에서 읽는다.
                    let want = if single { read } else { ns };
                    self.block_candidates(&full, want, &via, &mut hit);
                    off.add(&presence);
                }
            }
            if off.unconditional {
                return Some(hit);
            }
            // 명시 `use`가 꺼진 빌드에서는 같은 겹의 글롭이 그 이름을 낸다.
            let explicit_off = with_import_cfg(&remaining, &off.all_off);
            for glob in &frame.globs {
                let mut full = glob.path.clone();
                full.extend(segs.iter().cloned());
                // 바깥에 지역 묶음이 있으면, 안을 볼 수 없는 외부 크레이트의 글롭이 그 이름을 낸다고 보지 않는다 —
                // `fn f(x: u8) { use dep::*; x }`의 `x`는 매개변수다.
                if floor.is_some() && self.only_external(&full, ns) {
                    continue;
                }
                // 후보마다 글롭의 조건과 제 조건이 함께 성립해야 한다 — 글자로 모순이면 어느 빌드에도 없다.
                let visible = |mut found: Vec<Resolved>| {
                    found.retain_mut(|r| {
                        r.cfg = with_import_cfg(&glob.cfg, &r.cfg);
                        !r.cfg.as_deref().is_some_and(|c| cfg_contradicts([c]))
                    });
                    found
                };
                // 글롭은 그 이름공간에 선언된 이름만 낸다 — `mod types { pub type run = u8; }`의 `use
                // crate::types::*;`는 값 `run`을 내지 않으니 `run()`은 바깥의 함수다. 해석은 찾는 이름공간에 없으면
                // 다른 이름공간의 것을 주므로 선언한 모듈의 표로 다시 거른다.
                let in_space = |found: Vec<Resolved>, space: Option<Ns>| -> Vec<Resolved> {
                    let Some(space) = space else {
                        return found;
                    };
                    found
                        .into_iter()
                        .filter(|r| self.declared(&r.target, space) != Some(false))
                        .collect()
                };
                let mut found = visible(self.glob_candidates(&glob.path, segs, ns));
                if single {
                    found = in_space(found, ns);
                }
                if found.is_empty() {
                    continue;
                }
                bound = true;
                // 글롭이 이름 `first`를 내는 빌드 — 경로의 앞부분이면 그 앞부분의 후보로 본다(뒷부분이 일부
                // 빌드에만 있다고 앞부분의 이름이 바깥 것으로 바뀌지는 않는다).
                let members = if single {
                    Vec::new()
                } else {
                    in_space(
                        visible(self.glob_candidates(&glob.path, &segs[..1], member_ns)),
                        member_ns,
                    )
                };
                let present = if members.is_empty() { &found } else { &members };
                for member in present {
                    off.add(&member.cfg);
                }
                let targets = found.iter().map(|to| to.target.as_str());
                if let Some(head) =
                    self.tree
                        .entry_crate(self.module, &full, self.dep_crates, targets)
                {
                    hit.entries.push(Resolved {
                        target: head,
                        cfg: with_import_cfg(&glob.cfg, &explicit_off),
                    });
                }
                hit.found.extend(found.into_iter().map(|mut r| {
                    r.cfg = with_import_cfg(&r.cfg, &explicit_off);
                    r
                }));
            }
            if off.unconditional {
                return Some(hit);
            }
            remaining = with_import_cfg(&remaining, &off.all_off);
            // 후보들이 모든 빌드를 나눠 가졌다(`test`와 `not (test)`) — 바깥으로 넘어가는 빌드가 없다.
            if remaining.as_deref().is_some_and(|c| cfg_contradicts([c])) {
                return Some(hit);
            }
        }
        if floor.is_some() {
            // 안쪽 블록의 후보가 모두 꺼지는 빌드에서는 지역 묶음이다 — 모듈로 넘어가지 않는다.
            hit.local = true;
            return Some(hit);
        }
        if !bound {
            return None;
        }
        if let Some(local) = gate {
            remaining = with_import_cfg(&remaining, &local.off());
        }
        // 블록의 후보가 모두 꺼지는 빌드에서만 모듈의 이름이 쓰인다.
        let mut outer = self
            .tree
            .resolve_all_scoped(self.module, segs, self.dep_crates, ns);
        let targets = outer.iter().map(|to| to.target.as_str());
        if let Some(head) = self
            .tree
            .entry_crate(self.module, segs, self.dep_crates, targets)
        {
            hit.entries.push(Resolved {
                target: head,
                cfg: remaining.clone(),
            });
        }
        for r in &mut outer {
            r.cfg = with_import_cfg(&r.cfg, &remaining);
        }
        outer.retain(|r| !r.cfg.as_deref().is_some_and(|c| cfg_contradicts([c])));
        hit.found.extend(outer);
        Some(hit)
    }

    /// 경로의 대상이 모두 안을 볼 수 없는 외부 크레이트 정점인가 — 대상이 없어도 false다.
    fn only_external(&self, full: &[String], ns: Option<Ns>) -> bool {
        let found = self
            .tree
            .resolve_all_use(self.module, full, self.dep_crates, ns);
        !found.is_empty()
            && found
                .iter()
                .all(|to| self.dep_crates.external.contains(to.target.as_str()))
    }

    /// 정점 `target`이 이름공간 `space`에 선언됐는가 — 선언한 모듈의 아이템 표로 본다. 표가 모르는 정점
    /// (배리언트·연관 아이템·외부 크레이트)은 `None`이다.
    ///
    /// 정점 ID는 이름공간을 가리지 않는다 — `mod prod`와 `fn prod`는 같은 ID다. 그래서 "이 정점이 타입일 수
    /// 있는가"가 아니라 "이 이름공간에서 찾은 결과가 정말 이 이름공간의 선언인가"를 묻는다. 타입 이름공간은
    /// 모듈·struct·enum·union·trait·`type` 별칭이고, 값 이름공간은 fn·const·static과 생성자를 겸하는 튜플·유닛
    /// struct뿐이다 — `pub type run = u8;`은 값 자리 `run()`의 대상이 아니다.
    fn declared(&self, target: &str, space: Ns) -> Option<bool> {
        let module = self.tree.modules.contains_key(target);
        let owner = target
            .rsplit_once("::")
            .and_then(|(parent, name)| Some((self.tree.modules.get(parent)?, name)));
        let (value, ty, mac) = owner.map_or((false, false, false), |(m, name)| {
            (
                m.value_items.contains(name),
                m.type_items.contains(name),
                m.macro_items.contains(name),
            )
        });
        if !(module || value || ty || mac) {
            return None;
        }
        Some(match space {
            Ns::Value => value,
            Ns::Type => module || ty,
            Ns::Macro => mac,
        })
    }

    /// 블록 `use` 하나가 이름공간 `ns`에 이름을 묶는 조건들(`use`의 `#[cfg]` 포함) — 묶지 않으면 비어 있다.
    ///
    /// `use`는 경로가 가리키는 아이템이 있는 이름공간에만 이름을 묶는다. `mod mock { pub fn prod() {} }`의 `use
    /// crate::mock::prod;`는 값 이름 `prod`뿐이라, 그 블록의 `use prod::run;`·`prod::run()`의 `prod`는 여전히 바깥의
    /// 모듈이다 — 이름만 보고 묶였다고 하면 실제로 도는 `prod::run`이 미도달이 된다.
    ///
    /// 선언마다 (이름공간, 조건)을 따로 본다([`Self::declared`]). `mod mock { #[cfg(test)] pub mod prod {}
    /// #[cfg(not(test))] pub fn prod() {} }`의 `use crate::mock::prod;`는 테스트 빌드에서만 타입 이름 `prod`를
    /// 묶는다 — 두 선언이 같은 정점이라고 정점 단위로 보면 일반 빌드에서도 바깥의 `mod prod`를 가렸다. 다른
    /// 이름공간의 선언이 `ns`의 선언이 없는 조건에도 있을 때만 `ns`의 선언이 있는 조건으로 좁힌다. 그렇지 않으면
    /// (경로를 읽지 못했을 때 포함) `use`가 있는 빌드에서 늘 묶는다 — 컴파일되는 `use`는 대상이 있다.
    fn import_presence(&self, import: &BlockUse, ns: Ns) -> Vec<Option<String>> {
        if !import.spaces.has(ns) {
            return Vec::new();
        }
        let Some((last, owner)) = import.path.split_last() else {
            return vec![import.cfg.clone()];
        };
        // `ns`의 선언(표가 모르는 대상 포함)이 있는 조건들과, 다른 이름공간의 선언이 있는 조건들.
        let (mut here, mut elsewhere) = (BTreeSet::new(), BTreeSet::new());
        for space in Spaces::EACH {
            for r in self.glob_candidates(owner, std::slice::from_ref(last), Some(space)) {
                match self.declared(&r.target, space) {
                    // 찾는 이름공간에 없어 다른 이름공간에서 넘어온 결과다 — 그 이름공간을 볼 때 센다.
                    Some(false) => {}
                    Some(true) if space != ns => {
                        elsewhere.insert(r.cfg);
                    }
                    _ => {
                        here.insert(r.cfg);
                    }
                }
            }
        }
        if elsewhere.is_subset(&here) {
            return vec![import.cfg.clone()];
        }
        let presences: BTreeSet<Option<String>> = here
            .iter()
            .map(|cfg| with_import_cfg(&import.cfg, cfg))
            .filter(|cfg| !cfg.as_deref().is_some_and(|c| cfg_contradicts([c])))
            .collect();
        presences.into_iter().collect()
    }

    /// 블록 `use` 하나가 자리 `ns`의 이름을 묶는 (대상을 읽을 이름공간, 조건)들 — [`Self::import_presence`]를
    /// 자리를 모르는 이름(`ns`가 없다)까지 넓힌 것이다. 이름공간을 가리지 않는 `use`는 자리를 모르면 `use`가 있는
    /// 빌드에서 늘 묶고, 이름공간마다 갈린 `use`(한 세그먼트 `use run as go;`)는 묶는 이름공간마다 따로 본다.
    fn import_bindings(
        &self,
        import: &BlockUse,
        ns: Option<Ns>,
    ) -> Vec<(Option<Ns>, Option<String>)> {
        let spaces = match ns {
            Some(ns) => vec![ns],
            None if import.spaces == Spaces::ALL => return vec![(None, import.cfg.clone())],
            None => Spaces::EACH.to_vec(),
        };
        let mut out = Vec::new();
        for space in spaces {
            for presence in self.import_presence(import, space) {
                out.push((Some(space), presence));
            }
        }
        out
    }

    /// 글롭 `glob::*`을 거쳐 읽은 경로 `segs`의 대상들 — 대상마다 그 이름이 그 대상인 조건을 싣는다.
    ///
    /// 조건은 후보마다 다르다. 재노출로 들어온 대상(`#[cfg(not(test))] pub use crate::prod::run;`)은 해석 결과가
    /// 그 임포트의 조건을 이미 싣고, 그 모듈이 직접 선언한 아이템(`#[cfg(test)] pub fn run() {}`)과 그 안의 것은
    /// 선언의 조건([`Self::gated_glob_member`])을 여기서 단다. 직접 선언의 조건을 모든 후보에 달면 재노출한
    /// `prod::run`이 `test`와 `not (test)`를 함께 요구하는 간선이 돼, 일반 빌드에서 실제로 도는 대상이 미도달이
    /// 됐다. 선언이 여럿이면 선언마다 후보 하나다.
    fn glob_candidates(&self, glob: &[String], segs: &[String], ns: Option<Ns>) -> Vec<Resolved> {
        let mut full = glob.to_vec();
        full.extend(segs.iter().cloned());
        let found = self
            .tree
            .resolve_all_use(self.module, &full, self.dep_crates, ns);
        let Some(first) = segs.first() else {
            return found;
        };
        let member_ns = if segs.len() == 1 { ns } else { Some(Ns::Type) };
        let Some((direct, gates)) = self.gated_glob_member(glob, first, member_ns) else {
            return found;
        };
        let inside = format!("{direct}::");
        let mut out = Vec::new();
        for r in found {
            if r.target != direct && !r.target.starts_with(&inside) {
                out.push(r);
                continue;
            }
            for gate in &gates {
                out.push(Resolved {
                    cfg: with_import_cfg(&r.cfg, &Some(gate.clone())),
                    target: r.target.clone(),
                });
            }
        }
        out
    }

    /// 글롭 `glob::*`의 모듈이 이름 `name`을 `#[cfg]`를 단 선언으로만 직접 선언했으면 그 아이템의 정점 ID와
    /// 선언마다의 조건 — 조건 없는 선언이 있거나 직접 선언하지 않았거나 알 수 없으면 `None`이다
    /// ([`crate::modtree::Module::cfg_gated`]).
    fn gated_glob_member(
        &self,
        glob: &[String],
        name: &str,
        ns: Option<Ns>,
    ) -> Option<(String, Vec<String>)> {
        let owners = self
            .tree
            .resolve_all_use(self.module, glob, self.dep_crates, Some(Ns::Type));
        let [owner] = owners.as_slice() else {
            return None;
        };
        let module = self.tree.modules.get(&owner.target)?;
        let spaces = match ns {
            Some(space) => vec![space],
            None => vec![Ns::Value, Ns::Type],
        };
        let mut gates = BTreeSet::new();
        for space in spaces {
            let declared = match space {
                Ns::Value => module.value_items.contains(name),
                Ns::Type => module.type_items.contains(name),
                Ns::Macro => module.macro_items.contains(name),
            };
            if !declared {
                continue;
            }
            gates.extend(module.cfg_gated.get(name)?.get(&space)?.iter().cloned());
        }
        (!gates.is_empty()).then(|| {
            (
                format!("{}::{name}", owner.target),
                gates.into_iter().collect(),
            )
        })
    }

    /// 블록 `use` 경로의 첫 이름이 블록이 묶은 이름이면 그것이 가리키는 경로로 바꿔 둔다 — `use crate::prod;
    /// use prod::run;`의 둘째 경로는 `crate::prod::run`이다. 블록의 `use`·아이템은 적힌 순서와 무관하게 블록
    /// 전체에서 보이니 `use prod::run; use crate::prod;`도 같다.
    ///
    /// 그대로 두면 블록 `use`의 경로를 모듈에서 읽는다. 2018 판 이후 하위 모듈에서 `prod`는 모듈이 묶은 이름이
    /// 아니면 외부 크레이트일 뿐이라, 그 `use`가 들인 `run`의 호출이 미해석이 되고 실제로 도는 `prod::run`이
    /// 미도달이 됐다. 글롭의 앞부분과 의존 증거를 남기는 경로도 같이 바꾼다. 블록이 선언한 `mod`·타입의 이름으로
    /// 시작하면 대상은 정점 없는 지역 아이템이다 — 묶은 이름을 지역 아이템으로 둔다.
    ///
    /// 반환: 걸음 상한([`MAX_BLOCK_USE_DEPTH`])에서 멈춰 끝까지 바꾸지 못한 `use`의 수 — 미해석 경로로 센다.
    fn settle_block_uses(&self, frame: &mut BlockItems) -> usize {
        if frame.uses.is_empty() && frame.globs.is_empty() && frame.leaves.is_empty() {
            return 0;
        }
        let scope: &BlockItems = frame;
        let mut capped: BTreeSet<(&[String], &Option<String>, bool)> = BTreeSet::new();
        let settle = |import: &BlockUse, globs: &[BlockUse], state: &mut Settling| {
            let before = state.capped;
            let settled = self.settle_block_import(scope, globs, import, state);
            (settled, state.capped != before)
        };
        // 글롭의 앞부분부터 바꾼다 — 이름을 묶는 `use`의 첫 이름이 글롭이 들인 것일 수 있다(`use crate::prod;
        // use prod::*; use deep::run;`). 이때 이웃 글롭은 아직 바꾸기 전 것이라 결과를 뒤의 것과 섞지 않는다.
        let mut state = Settling::default();
        let mut globs = Vec::new();
        for import in &scope.globs {
            let (settled, cut) = settle(import, &scope.globs, &mut state);
            globs.extend(settled.paths);
            if cut {
                capped.insert((import.path.as_slice(), &import.cfg, import.glob));
            }
        }
        let mut state = Settling::default();
        let mut leaves = Vec::new();
        for import in &scope.leaves {
            let (settled, cut) = settle(import, &globs, &mut state);
            leaves.extend(settled.paths);
            if cut {
                capped.insert((import.path.as_slice(), &import.cfg, import.glob));
            }
        }
        let mut uses: BTreeMap<String, Vec<BlockUse>> = BTreeMap::new();
        let mut local: Vec<(String, Option<Ns>, Option<String>)> = Vec::new();
        for (name, imports) in &scope.uses {
            for import in imports {
                let (settled, cut) = settle(import, &globs, &mut state);
                if !settled.paths.is_empty() {
                    uses.entry(name.clone()).or_default().extend(settled.paths);
                }
                local.extend(
                    settled
                        .local
                        .into_iter()
                        .map(|(space, cfg)| (name.clone(), space, cfg)),
                );
                if cut {
                    capped.insert((import.path.as_slice(), &import.cfg, import.glob));
                }
            }
        }
        let capped = capped.len();
        frame.uses = uses;
        frame.globs = globs;
        frame.leaves = leaves;
        for (name, space, cfg) in local {
            // 지역 모듈의 아이템을 들인 이름은 값인지 타입인지 모른다 — 두 이름공간 모두에서 지역 아이템이다.
            let spaces = match space {
                Some(space) => vec![space],
                None => vec![Ns::Value, Ns::Type],
            };
            for space in spaces {
                let (unconditional, conditional) = match space {
                    Ns::Value => (&mut frame.values, &mut frame.cond_values),
                    Ns::Type => (&mut frame.types, &mut frame.cond_types),
                    Ns::Macro => (&mut frame.macros, &mut frame.cond_macros),
                };
                match &cfg {
                    Some(condition) => conditional
                        .entry(name.clone())
                        .or_default()
                        .push(condition.clone()),
                    None => {
                        unconditional.insert(name.clone());
                    }
                }
            }
        }
        capped
    }

    /// [`Self::settle_block_uses`]의 `use` 하나를 이름공간을 가려 바꾼다.
    ///
    /// 경로의 앞부분(둘 이상의 세그먼트, 글롭의 앞부분)은 타입 이름공간의 이름이다. 한 세그먼트 `use run as go;`의
    /// `run`은 끝 이름이라 값·타입·매크로 이름공간 모두에서 읽는다 — 이웃 `use crate::prod::run;`이 함수를 들였으면
    /// `go()`는 그 함수다. 앞부분처럼 타입 이름공간에서만 읽으면 그 `use`가 바깥의 `run`으로 읽혀 `go()`가
    /// 미해석이 되고 실제로 도는 `prod::run`이 미도달이 됐다. 이름공간마다 다른 것을 가리킬 수 있어(값은 이웃
    /// `use`의 함수, 타입은 바깥의 모듈) 따로 바꾸고, 같은 경로·조건으로 모인 결과만 하나로 합친다.
    fn settle_block_import(
        &self,
        frame: &BlockItems,
        globs: &[BlockUse],
        import: &BlockUse,
        state: &mut Settling,
    ) -> Settled {
        if !import.terminal() {
            return self.settle_block_use(frame, globs, import, Ns::Type, state);
        }
        let mut out = Settled::default();
        for space in Spaces::EACH {
            let part = self.settle_block_use(frame, globs, import, space, state);
            out.local.extend(part.local);
            for path in part.paths {
                let seen = out
                    .paths
                    .iter_mut()
                    .find(|seen| seen.path == path.path && seen.cfg == path.cfg);
                match seen {
                    Some(seen) => seen.spaces = seen.spaces.union(path.spaces),
                    None => out.paths.push(path),
                }
            }
        }
        out
    }

    /// [`Self::settle_block_import`]의 한 이름공간 — 지금 쌓는 겹 `frame`(이웃 `use`는 아직 바꾸지 않았다)과
    /// 바깥 겹들(쌓을 때 이미 바꿨다)에서 첫 이름을 이름공간 `space`로 찾아 바꾼 경로들과, 대상이 지역 아이템인
    /// 조건들을 준다. `globs`는 지금 쌓는 겹의 글롭이다 — 앞부분을 이미 바꿨으면 바꾼 것을 준다.
    ///
    /// 첫 이름을 묶은 `use`가 `#[cfg]`로 갈렸으면 후보마다 그 조건의 경로 하나고, 모두 꺼진 빌드에서는 바깥 겹과
    /// 모듈의 이름이다([`Self::resolve_block_item`]과 같은 규칙). 바깥 겹의 `use`가 쓴 이름은 그 겹에서 읽은
    /// 것이라, 안쪽 겹이 같은 이름을 다시 묶어도 바꾼 경로를 다시 바꾸지 않는다.
    ///
    /// 이웃 `use`가 그 이름공간에 이름을 묶는지는 선언마다 본다([`Self::import_presence`]). 이웃이 값만
    /// 들였으면(`use crate::mock::prod;`의 함수 `prod`) 경로 앞부분의 그 이름은 여전히 바깥의 모듈이고, 글롭이 내는
    /// 이름은 그 멤버가 있는 빌드에서만 바깥 이름을 가린다(`mod mock { #[cfg(test)] pub use crate::stub as prod; }`의
    /// `use crate::mock::*;`는 일반 빌드에서 `prod`를 내지 않는다). 이름이 있는지와 글롭의 조건만 보면 일반 빌드의
    /// `prod::run`이 사라진다.
    ///
    /// 이웃 `use`의 이름공간은 그 경로를 먼저 바꿔야 알 수 있어 그것부터 바꾼다. 한 번 바꾼 `use`는 `state`에
    /// 적어 두고 다시 쓴다 — `use crate::a; use a::b; use b::c; ..`처럼 길게 이어진 사슬도 `use`마다 한 번씩만
    /// 따라간다. 걸음 수로 끊던 때는 열 걸음짜리 유효한 사슬의 끝이 바뀌지 않은 채 모듈에서 읽혀, 실제로 도는
    /// 호출이 미해석·미도달이 됐다. 서로를 가리키는 `use`(`use a as b; use b as a;`)는 지금 따라가는 중인 `use`를
    /// 다시 만난 것으로 알아본다 — 그 이웃은 이름을 묶지 못한 것으로 두고 바깥에서 찾는다. 깊이가 상한
    /// ([`MAX_BLOCK_USE_DEPTH`])을 넘으면 그 이름은 정점 없는 것으로 두고 센다 — 다 바꾸지 못한 경로를 모듈에서
    /// 읽으면 우연히 같은 이름인 다른 아이템으로 확정 간선이 달릴 수 있다.
    fn settle_block_use(
        &self,
        frame: &BlockItems,
        globs: &[BlockUse],
        import: &BlockUse,
        space: Ns,
        state: &mut Settling,
    ) -> Settled {
        let top = self.block_items.len();
        let first = import.path.first().map(String::as_str).unwrap_or_default();
        if import.settled || matches!(first, "" | "crate" | "self" | "super") {
            let unchanged = BlockUse {
                settled: true,
                ..import.clone()
            };
            return Settled {
                paths: vec![unchanged],
                local: Vec::new(),
            };
        }
        let key = (import.path.clone(), import.cfg.clone(), import.glob, space);
        if let Some(done) = state.memo.get(&key) {
            return done.clone();
        }
        if state.active.contains(&key) {
            return Settled::default();
        }
        if state.active.len() >= MAX_BLOCK_USE_DEPTH {
            state.capped += 1;
            return Settled {
                paths: Vec::new(),
                local: vec![(None, import.cfg.clone())],
            };
        }
        state.active.push(key);
        let capped = state.capped;
        // 끝 이름은 읽은 이름공간에만 이름을 묶는다 — 그 밖의 `use`는 대상이 있는 이름공간 전부다.
        let terminal = import.terminal();
        let spaces = if terminal {
            Spaces::only(space)
        } else {
            Spaces::ALL
        };
        let local_space = terminal.then_some(space);
        let same = |other: &BlockUse| {
            other.glob == import.glob && other.path == import.path && other.cfg == import.cfg
        };
        let mut out = Settled::default();
        let mut remaining = Some(import.cfg.clone());
        for at in (0..=top).rev() {
            let Some(left) = remaining.take() else {
                break;
            };
            let scope = if at == top {
                frame
            } else {
                &self.block_items[at]
            };
            let (unconditional, conditional) = match space {
                Ns::Value => (&scope.values, &scope.cond_values),
                Ns::Type => (&scope.types, &scope.cond_types),
                Ns::Macro => (&scope.macros, &scope.cond_macros),
            };
            if unconditional.contains(first) {
                out.local.push((local_space, left));
                break;
            }
            let mut off = BlockOff::default();
            for condition in conditional.get(first).into_iter().flatten() {
                let gate = Some(condition.clone());
                out.local.push((local_space, with_import_cfg(&left, &gate)));
                off.add(&gate);
            }
            for binding in scope.uses.get(first).into_iter().flatten() {
                // `use`는 제 경로의 첫 이름을 스스로 묶지 못한다.
                if at == top && same(binding) {
                    continue;
                }
                let bound = if at == top {
                    let read = if binding.terminal() { space } else { Ns::Type };
                    self.settle_block_use(frame, globs, binding, read, state)
                } else {
                    Settled {
                        paths: vec![binding.clone()],
                        local: Vec::new(),
                    }
                };
                for (hidden, gate) in bound.local {
                    // 이웃이 지역 모듈의 아이템을 들였다 — 이름공간을 모르면 값·타입 이름으로 본다.
                    if hidden.map_or(space == Ns::Macro, |hidden| hidden != space) {
                        continue;
                    }
                    out.local.push((local_space, with_import_cfg(&left, &gate)));
                    off.add(&gate);
                }
                for settled in bound.paths {
                    for presence in self.import_presence(&settled, space) {
                        let mut next = settled.path.clone();
                        next.extend(import.path[1..].iter().cloned());
                        out.paths.push(BlockUse {
                            path: next,
                            cfg: with_import_cfg(&left, &presence),
                            settled: true,
                            glob: import.glob,
                            spaces,
                        });
                        off.add(&presence);
                    }
                }
            }
            if off.unconditional {
                break;
            }
            // 명시 `use`가 꺼진 빌드에서는 같은 겹의 글롭이 그 이름을 낸다 — 글롭은 제 앞부분을 스스로 내지 못한다.
            let explicit_off = with_import_cfg(&left, &off.all_off);
            let scope_globs = if at == top { globs } else { &scope.globs };
            for glob in scope_globs {
                if at == top && same(glob) {
                    continue;
                }
                // 멤버가 있는 조건마다 바꾼 경로 하나다 — 직접 선언한 멤버(`#[cfg(test)] pub mod prod`)의 조건은
                // 바꾼 경로를 읽을 때 해석이 싣지 않으니 여기서 단다(재노출의 조건은 겹쳐도 같은 표기다).
                for member in self.glob_members(glob, &import.path[..1], space) {
                    let mut next = glob.path.clone();
                    next.extend(import.path.iter().cloned());
                    out.paths.push(BlockUse {
                        path: next,
                        cfg: with_import_cfg(&explicit_off, &member),
                        settled: true,
                        glob: import.glob,
                        spaces,
                    });
                    off.add(&member);
                }
            }
            if off.unconditional {
                break;
            }
            let left = with_import_cfg(&left, &off.all_off);
            if left.as_deref().is_some_and(|c| cfg_contradicts([c])) {
                break;
            }
            remaining = Some(left);
        }
        // 어느 겹도 덮지 못한 빌드에서는 모듈의 이름이다.
        if let Some(left) = remaining {
            out.paths.push(BlockUse {
                path: import.path.clone(),
                cfg: left,
                settled: true,
                glob: import.glob,
                spaces,
            });
        }
        // 상한에서 끊긴 결과는 적어 두지 않는다 — 더 얕은 자리에서 다시 따라가면 끝까지 갈 수 있다.
        if let Some(key) = state.active.pop().filter(|_| state.capped == capped) {
            state.memo.insert(key, out.clone());
        }
        out
    }

    /// 블록 글롭 `glob`이 이름 `name`(한 세그먼트)을 이름공간 `space`에 내는 조건들(글롭의 `#[cfg]` 포함) — 내지
    /// 않으면 비어 있다.
    ///
    /// 멤버마다 제 조건이 있다([`Self::glob_candidates`]) — `#[cfg(test)] pub use crate::stub as prod;`는 테스트
    /// 빌드에서만 `prod`다. 다른 이름공간의 멤버(경로 앞부분을 찾는데 `pub fn prod`)는 그 이름을 내지 않고
    /// ([`Self::declared`]), 안을 볼 수 없는 외부 크레이트의 글롭은 어떤 이름이든 그 크레이트 정점으로 읽히니 그
    /// 이름을 낸다고 보지 않는다(바깥의 이름이 남는다).
    fn glob_members(&self, glob: &BlockUse, name: &[String], space: Ns) -> Vec<Option<String>> {
        let members: BTreeSet<Option<String>> = self
            .glob_candidates(&glob.path, name, Some(space))
            .into_iter()
            .filter(|r| !self.dep_crates.external.contains(r.target.as_str()))
            .filter(|r| self.declared(&r.target, space) != Some(false))
            .map(|r| with_import_cfg(&glob.cfg, &r.cfg))
            .filter(|cfg| !cfg.as_deref().is_some_and(|c| cfg_contradicts([c])))
            .collect();
        members.into_iter().collect()
    }

    /// 블록 `use`·글롭이 가리킨 전체 경로 `full`의 대상을 조건 `via` 아래 `hit`에 더한다. 대상은 정의 위치로
    /// 정규화되니 재노출을 제공한 크레이트를 쓴 증거도 같은 조건으로 남긴다. 반환: 대상이 있었는가.
    fn block_candidates(
        &self,
        full: &[String],
        ns: Option<Ns>,
        via: &Option<String>,
        hit: &mut BlockHit,
    ) -> bool {
        let mut found = self
            .tree
            .resolve_all_use(self.module, full, self.dep_crates, ns);
        if found.is_empty() {
            return false;
        }
        let targets = found.iter().map(|to| to.target.as_str());
        if let Some(head) = self
            .tree
            .entry_crate(self.module, full, self.dep_crates, targets)
        {
            hit.entries.push(Resolved {
                target: head,
                cfg: via.clone(),
            });
        }
        for r in &mut found {
            r.cfg = with_import_cfg(&r.cfg, via);
        }
        // 거쳐 온 조건이 글자로 모순이면(`test`와 `not (test)`) 그 대상은 어느 빌드에도 없다.
        found.retain(|r| !r.cfg.as_deref().is_some_and(|c| cfg_contradicts([c])));
        hit.found.extend(found);
        true
    }

    /// 타입 `owner` 범위의 이름 `name` 메서드 후보 — 후보마다 조건과 확정 여부를 싣는다.
    ///
    /// `S::m()`은 고유 메서드가 있으면 고유 메서드다 — 같은 이름의 트레이트 구현으로는
    /// 가지 않는다. 고유 메서드가 없고 트레이트 구현이 하나면 그것이고, 여럿이면 어느
    /// 트레이트인지 모르니 추정이다. 접두사만 맞으면 모두 확정으로 잇던 때는 부르지 않는
    /// 트레이트 구현이 살아 있고 그 구현이 부르는 함수와 거짓 순환이 생겼다.
    ///
    /// 고유 메서드에 `#[cfg]`가 붙었으면 그 조건이 켜진 빌드에서만 가린다. 꺼진 빌드에서는 트레이트
    /// 구현이 대상이다 — 조건부 고유 메서드만 남기면 `--exclude-tests`가 그 간선을 지워 실제로 도는
    /// 트레이트 구현과 그것이 부르는 함수가 unreachable이 된다.
    fn associated_methods(&self, owner: &str, name: &str) -> Vec<MethodPick> {
        let Some(ids) = self.method_index.get(name) else {
            return Vec::new();
        };
        // 접두사는 대상 타입마다 한 번 — 후보마다 만들면 같은 이름 정의가 수천 개일 때
        // 할당이 (호출 수 × 정의 수)다.
        let prefix = owner_prefix(owner);
        let inherent = format!("{prefix}{name}");
        let has_inherent = ids.contains(&inherent);
        let condition = self
            .conditional_methods
            .get(&inherent)
            .filter(|_| has_inherent);
        if has_inherent && condition.is_none() {
            return vec![MethodPick {
                id: inherent,
                cfg: None,
                firm: true,
            }];
        }
        let others: Vec<&String> = ids
            .iter()
            .filter(|mid| mid.starts_with(&prefix) && **mid != inherent)
            .collect();
        let firm = others.len() <= 1;
        let off = condition.map(|c| format!("not ({c})"));
        let mut picks: Vec<MethodPick> = others
            .into_iter()
            .map(|mid| MethodPick {
                id: mid.clone(),
                cfg: off.clone(),
                firm,
            })
            .collect();
        if let Some(c) = condition {
            picks.push(MethodPick {
                id: inherent,
                cfg: Some(c.clone()),
                firm: true,
            });
        }
        picks
    }

    /// [`Self::associated_methods`]의 후보로 간선을 단다. 반환: 하나라도 달았는가.
    fn push_associated_methods(&mut self, owner: &Resolved, name: &str, kind: EdgeKind) -> bool {
        let picks = self.associated_methods(&owner.target, name);
        let hit = !picks.is_empty();
        for pick in picks {
            let via = with_import_cfg(&owner.cfg, &pick.cfg);
            if pick.firm {
                self.push(pick.id, &via, kind);
            } else {
                self.push_maybe(pick.id, &via, kind);
            }
        }
        hit
    }

    /// 추정 간선 — 팬아웃의 "이 중 하나일 수 있다"는 확정이 아니다. `via`는 [`Self::push`]와 같다.
    fn push_maybe(&mut self, to: String, via: &Option<String>, kind: EdgeKind) {
        if to != self.owner {
            let mut e = Edge::maybe(self.owner.to_string(), to, kind);
            e.cfg = self.edge_condition(via);
            e.unsafe_ = self.in_unsafe > 0;
            self.edges.push(e);
        }
    }

    /// 경로를 해석한 대상 하나로 확정 간선 — 거쳐 온 임포트의 조건을 함께 싣는다.
    fn push_resolved(&mut self, to: Resolved, kind: EdgeKind) {
        let Resolved { target, cfg } = to;
        self.push(target, &cfg, kind);
    }

    /// 경로를 해석한 대상 전부로 확정 간선 — `#[cfg]`로 갈린 대안 임포트를 지나면 대안마다 하나다.
    fn push_all(&mut self, targets: Vec<Resolved>, kind: EdgeKind) {
        for to in targets {
            self.push_resolved(to, kind);
        }
    }

    /// 경로를 해석한 대상 전부로 추정 간선 — 문법을 모르는 매크로 인자·`macro_rules!` 본문의 이름이다.
    fn push_all_maybe(&mut self, targets: Vec<Resolved>, kind: EdgeKind) {
        for Resolved { target, cfg } in targets {
            self.push_maybe(target, &cfg, kind);
        }
    }

    /// 수신자를 모르는 `x.m()` — 같은 이름 메서드 중 이 본문 크레이트가 닿을 수 있는 후보에 추정
    /// 간선을 단다([`fanout::select`]). 같은 이름 메서드가 워크스페이스에 없으면 세지 않는다.
    fn fan_out(&mut self, name: String) {
        let Some(ids) = self.method_index.get(&name) else {
            return;
        };
        let call = self.fan_call(&name, None, EdgeKind::Call);
        if !self.already_spread(&call) {
            self.spread(ids, call);
        }
    }

    /// 지금 자리의 이름 팬아웃 하나.
    fn fan_call(&self, name: &str, traits: Option<Vec<String>>, kind: EdgeKind) -> FanCall {
        FanCall {
            name: name.to_string(),
            traits,
            kind,
            cfg: self.stmt_cfg.clone(),
            unsafe_: self.in_unsafe > 0,
        }
    }

    /// 이미 펼친 호출인가 — 그러면 세기만 한다.
    fn already_spread(&mut self, call: &FanCall) -> bool {
        let seen = self.fanned_out.contains(call);
        self.fanned += usize::from(seen);
        seen
    }

    /// `ids` 가운데 닿을 수 있는 후보에 추정 간선을 단다 — 폭 상한과 총량 예산을 지키고, 펼치지 못한 호출은 센다.
    fn spread<S: AsRef<str>>(&mut self, ids: &[S], call: FanCall) {
        match fanout::select(ids, self.visible) {
            Fanned::Candidates(picked) => {
                if !fanout::fits(self.fan_out_edges, picked.len()) {
                    self.over_budget += 1;
                    self.over_budget_names.insert(call.name);
                    return;
                }
                self.fan_out_edges += picked.len();
                for mid in picked {
                    self.push_maybe(mid.to_string(), &None, call.kind);
                }
                self.fanned_out.insert(call);
                self.fanned += 1;
            }
            Fanned::OutOfReach => self.out_of_reach += 1,
            Fanned::Capped => {
                self.capped += 1;
                self.capped_names.insert(call.name);
            }
        }
    }

    /// 경로의 앞부분이 부르는 쪽이 정하는 타입인가 — 타입 매개변수(`T`, `T::Item`)나 정해지지 않은 `Self`다
    /// ([`BodyVisitor::open_self`]).
    fn open_type(&self, prefix: &[String]) -> bool {
        prefix.first().is_some_and(|first| {
            self.type_params.contains(first) || (self.open_self && first == "Self")
        })
    }

    /// `T::m`·`T::Item::m`·`Self::m`(트레이트 기본 구현) — 어느 구현이 불릴지 부르는 쪽이 정하는 정적 디스패치다.
    /// 수신자를 모르는 `x.m()`처럼 추정 간선으로 펼친다. 간선이 없던 때는 그렇게만 부르는 구현과 그 안에서만 부르는
    /// 함수가 표시도 없이 unreachable이었다.
    ///
    /// 반환: 펼칠 후보가 있었는가 — 연관 상수이거나 같은 이름 트레이트 메서드가 워크스페이스에 없으면 거짓이다.
    fn open_dispatch(&mut self, segs: &[String], kind: EdgeKind) -> bool {
        let Some((name, prefix)) = segs.split_last() else {
            return false;
        };
        if !self.open_type(prefix) {
            return false;
        }
        let traits = self.bound_traits(prefix, name);
        self.trait_fan_out(name, traits, kind)
    }

    /// `<T as Tr>::m`·`<T>::m`의 [`Self::open_dispatch`] — 트레이트를 적었으면 그 트레이트로 좁힌다.
    fn qualified_open_dispatch(
        &mut self,
        qself: &syn::QSelf,
        segs: &[String],
        kind: EdgeKind,
    ) -> bool {
        let (Some(name), syn::Type::Path(ty)) = (segs.last(), &*qself.ty) else {
            return false;
        };
        let traits = if qself.position > 0 {
            let found = self.resolve_in(&segs[..qself.position], Ns::Type);
            self.declaring(found, name)
        } else if ty.qself.is_none() {
            self.bound_traits(&path_segments(&ty.path), name)
        } else {
            Vec::new()
        };
        self.trait_fan_out(name, traits, kind)
    }

    /// `<T as Tr>::m`의 `T`가 [`Self::open_type`]인가 — `<<T as A>::B as Tr>::m`처럼 겹친 것도 본다.
    fn open_qself(&self, ty: &syn::Type) -> bool {
        let syn::Type::Path(ty) = ty else {
            return false;
        };
        match &ty.qself {
            Some(inner) => self.open_qself(&inner.ty),
            None => self.open_type(&path_segments(&ty.path)),
        }
    }

    /// `prefix`에 적힌 bound(트레이트 기본 구현의 `Self`면 그 트레이트도) 가운데 메서드 `name`을 선언한 워크스페이스
    /// 트레이트. 비어 있으면 어느 트레이트의 것인지 모른다(supertrait의 메서드, 워크스페이스 밖 트레이트).
    fn bound_traits(&self, prefix: &[String], name: &str) -> Vec<String> {
        let mut found = Vec::new();
        for path in self.bounds.get(&prefix.join("::")).into_iter().flatten() {
            let resolve: ResolveFn = if legacy_root_paths(self.tree, self.module) {
                ModTree::resolve_all
            } else {
                ModTree::resolve_all_scoped
            };
            let ns = Some(Ns::Type);
            found.extend(resolve(self.tree, self.module, path, self.dep_crates, ns));
        }
        if matches!(prefix, [only] if only == "Self") {
            found.extend(parent_of(self.owner).map(|target| Resolved { target, cfg: None }));
        }
        self.declaring(found, name)
    }

    /// `found` 가운데 메서드 `name`을 선언한 워크스페이스 트레이트의 ID.
    fn declaring(&self, found: Vec<Resolved>, name: &str) -> Vec<String> {
        let ids = self.method_index.get(name);
        let declared = |id: &String| ids.is_some_and(|ids| ids.contains(id));
        let traits: BTreeSet<String> = found
            .into_iter()
            .map(|r| r.target)
            .filter(|id| self.tree.traits.contains(id) && declared(&format!("{id}::{name}")))
            .collect();
        traits.into_iter().collect()
    }

    /// 트레이트 메서드 `name`의 선언과 구현에 추정 간선을 단다. `traits`가 있으면 그 트레이트의 선언과, impl ID에 적힌
    /// 이름이 같은 메서드를 선언한 다른 워크스페이스 트레이트가 아닌 구현만이다 — impl ID는 적힌 이름(별칭일 수
    /// 있다)만 담아, 다른 트레이트임이 분명할 때만 뺀다. 고유 메서드는 타입 매개변수로 부를 수 없어 후보가 아니다.
    fn trait_fan_out(&mut self, name: &str, traits: Vec<String>, kind: EdgeKind) -> bool {
        let Some(ids) = self.method_index.get(name) else {
            return false;
        };
        let call = self.fan_call(name, Some(traits.clone()), kind);
        if self.already_spread(&call) {
            return true;
        }
        let known = &self.tree.traits;
        let declared_by = |id: &'_ str| -> Option<usize> {
            let end = id.rfind("::")?;
            known.contains(&id[..end]).then_some(end)
        };
        let last = |id: &str| id.rsplit("::").next().unwrap_or(id).to_string();
        let wanted: BTreeSet<String> = traits.iter().map(|id| last(id)).collect();
        let others: BTreeSet<String> = ids
            .iter()
            .filter(|_| !traits.is_empty())
            .filter_map(|id| declared_by(id).map(|end| last(&id[..end])))
            .filter(|tr| !wanted.contains(tr))
            .collect();
        let candidates: Vec<&String> = ids
            .iter()
            .filter(|id| match (implemented_trait(id), declared_by(id)) {
                (Some(tr), _) => !others.contains(tr),
                (None, Some(end)) => traits.is_empty() || traits.iter().any(|tr| *tr == id[..end]),
                // 소스 인스턴스 ID는 트레이트의 것인지 가릴 수 없다.
                (None, None) => id.contains("::@"),
            })
            .collect();
        if candidates.is_empty() {
            return false;
        }
        self.spread(&candidates, call);
        true
    }

    /// 경로를 이 본문의 모듈에서 해석한다. impl 본문의 `Self`는 impl self 타입 경로로 바꿔 해석한다
    /// ([`substitute_self`]) — `Self::f()`·`Self(..)`·`Self { .. }`·`Self::CONST`가 모두 그 타입을 가리킨다.
    /// 마지막 세그먼트의 이름공간을 모르는 자리(`macro_rules!` 본문)용이다 — 자리를 알면 [`Self::resolve_in`].
    /// 대상은 `#[cfg]`로 갈린 대안 임포트를 지나면 대안마다 하나고, 거쳐 온 임포트의 조건을 싣는다
    /// ([`ModTree::resolve_all`]). 비어 있으면 해석되지 않았다.
    fn resolve(&mut self, segs: &[String]) -> Vec<Resolved> {
        self.resolve_at(segs, None)
    }

    /// [`Self::resolve`]와 같되 마지막 세그먼트를 이름공간 `ns`에서 먼저 찾는다 — 타입 자리·구조체 리터럴·
    /// 연관 아이템의 타입 접두사는 타입, 호출·값 경로는 값, 매크로 호출은 매크로 이름공간이다.
    fn resolve_in(&mut self, segs: &[String], ns: Ns) -> Vec<Resolved> {
        self.resolve_at(segs, Some(ns))
    }

    /// [`Self::resolve`]·[`Self::resolve_in`]의 본체 — `ns`가 없으면 자리를 모른다.
    fn resolve_at(&mut self, segs: &[String], ns: Option<Ns>) -> Vec<Resolved> {
        self.resolve_under(segs, ns, None, None).0
    }

    /// [`Self::resolve_at`]과 같되 같은 이름의 지역 묶음이 있는 겹의 깊이 `floor`를 받는다
    /// ([`Self::resolve_block_item`])와 같은 이름의 조건부 `let` `gate`를 받는다 — 그 `let`이 가리는 대상(같은 겹과
    /// 바깥의 블록, 모듈)에는 조건의 부정을 싣는다. 둘째 값은 남은 빌드의 대상이 지역 묶음이나 정점 없는 블록
    /// 아이템인가다.
    fn resolve_under(
        &mut self,
        segs: &[String],
        ns: Option<Ns>,
        floor: Option<usize>,
        gate: Option<&CondLocal>,
    ) -> (Vec<Resolved>, bool) {
        let substituted = self.self_ty.and_then(|ty| substitute_self(segs, ty));
        let segs = substituted.as_deref().unwrap_or(segs);
        if let Some(hit) = self.resolve_block_item(segs, ns, floor, gate) {
            // 블록 `use`가 다른 크레이트의 재노출을 거쳤으면 그 크레이트를 쓴 것이다 — 모듈 `use`와 같다.
            if ns.is_some() {
                for entry in hit.entries {
                    self.push(entry.target, &entry.cfg, EdgeKind::References);
                }
            }
            return (hit.found, hit.local);
        }
        // 크레이트 루트로 넘어가기는 2015 판과, 자리를 모르는 이름(매크로 본문·인자 —
        // 추정 간선만 낸다)에만 남긴다. 2018 판 이후 `use`가 아닌 경로의 묶이지 않은 첫
        // 이름은 외부 크레이트나 prelude다 — 하위 모듈의 `drop(x)`가 루트의 `fn drop`으로
        // 확정 간선을 달면 안 된다.
        let mut found = if ns.is_none() || legacy_root_paths(self.tree, self.module) {
            self.tree
                .resolve_all(self.module, segs, self.dep_crates, ns)
        } else {
            self.tree
                .resolve_all_scoped(self.module, segs, self.dep_crates, ns)
        };
        // 모듈의 이름은 조건부 `let`이 꺼진 빌드에서만 쓰인다.
        if let Some(local) = gate {
            for r in &mut found {
                r.cfg = with_import_cfg(&r.cfg, &local.off());
            }
        }
        // 자리를 아는 경로가 다른 크레이트의 재노출을 거쳤으면 그 크레이트를 쓴 것이다 — 대상은 정의
        // 위치로 정규화되니 따로 남긴다([`ModTree::entry_crate`]).
        if ns.is_some() {
            let targets = found.iter().map(|to| to.target.as_str());
            let entry = self
                .tree
                .entry_crate(self.module, segs, self.dep_crates, targets);
            if let Some(head) = entry {
                self.push(head, &None, EdgeKind::References);
            }
        }
        (found, false)
    }

    /// 값 자리(표현식 경로·호출 대상·포맷 캡처)의 경로를 해석한다.
    ///
    /// rustc의 값 이름공간 규칙 두 가지를 지킨다. 단일 식별자가 지역
    /// 묶음이거나 `self` 수신자면 아이템을 찾지 않는다(지역이 먼저다) — 다만
    /// 그 묶음보다 안쪽 블록의 `use`·아이템은 묶음을 가린다.
    /// 해석 결과가 워크스페이스 모듈이면 버린다 — 모듈은 타입 이름공간에만
    /// 있어 값이 될 수 없으므로, 그런 해석은 지역 변수를 같은 이름의
    /// 모듈로 오독한 것이다. 외부 크레이트로 붕괴한 정점은 모듈 표에 없어
    /// 그대로 남는다(`dep::f()`는 크레이트 경계 증거다).
    fn resolve_value(&mut self, segs: &[String]) -> ValueRes {
        self.resolve_value_at(segs, Some(Ns::Value))
    }

    /// 문법을 모르는 매크로 인자 토큰 안의 경로를 해석한다 — 값인지 타입인지 모르니 이름공간을 가리지 않고
    /// 찾는다(로컬 아이템이 먼저). `unsafe_impl!(T: Unaligned => Unaligned for [T])`의 `Unaligned`는 trait인데,
    /// 값 이름공간에서 찾으면 같은 이름의 derive 재노출로 가 trait 간선을 잃었다. 지역 묶음·모듈을 버리는 규칙은
    /// [`Self::resolve_value`]와 같다.
    fn resolve_mention(&mut self, segs: &[String]) -> ValueRes {
        self.resolve_value_at(segs, None)
    }

    /// [`Self::resolve_value`]·[`Self::resolve_mention`]의 본체 — `ns`가 없으면 자리를 모른다.
    fn resolve_value_at(&mut self, segs: &[String], ns: Option<Ns>) -> ValueRes {
        if segs.len() > 1
            && segs
                .first()
                .is_some_and(|name| self.type_params.contains(name))
        {
            return ValueRes::Local;
        }
        let mut floor = None;
        if let [only] = segs {
            if only == "self" {
                return ValueRes::Local;
            }
            floor = self.scopes.depth_of(only);
        }
        // `#[cfg]`가 붙은 `let`이 묶은 이름 — 그 조건이 켜진 빌드에서는 지역이고, 꺼진 빌드에서만 그 `let`이
        // 가리던 바깥 아이템이다. 더 안쪽 블록이 들인 이름은 `let`을 가리니 그 조건과 무관하다.
        let conditional = match segs {
            [only] => self.cond_locals.get(only).cloned(),
            _ => None,
        };
        let (found, local) = self.resolve_under(segs, ns, floor, conditional.as_ref());
        // 가장 가까운 것이 지역 묶음이나 정점 없는 블록 아이템뿐이다.
        if (local || conditional.is_some()) && found.is_empty() {
            return ValueRes::Local;
        }
        if found.is_empty() {
            return ValueRes::Unresolved;
        }
        // 값이 될 수 없는 워크스페이스 모듈로 해석된 대상은 버린다 — 대안마다 따로 본다.
        let items: Vec<Resolved> = found
            .into_iter()
            .filter(|r| !self.tree.modules.contains_key(&r.target) || self.value_item(&r.target))
            .collect();
        if items.is_empty() {
            ValueRes::Local
        } else {
            ValueRes::Item(items)
        }
    }

    /// 모듈 경로가 같은 이름의 값 아이템(fn·const·static)과도 겹치는가 — 그때 값
    /// 자리의 해석은 그 아이템이다(모듈과 값은 이름공간이 다르다).
    fn value_item(&self, id: &str) -> bool {
        let Some((parent, name)) = id.rsplit_once("::") else {
            return false;
        };
        self.tree
            .modules
            .get(parent)
            .is_some_and(|m| m.value_items.contains(name))
    }

    /// 정점 `id`가 부모 모듈의 타입 이름공간 아이템(struct·enum·union·trait·타입 별칭·`mod`)인가 — [`Self::value_item`]의
    /// 짝이다.
    fn type_item(&self, id: &str) -> bool {
        let Some((parent, name)) = id.rsplit_once("::") else {
            return false;
        };
        self.tree
            .modules
            .get(parent)
            .is_some_and(|m| m.type_items.contains(name))
    }

    /// 타입 상대 경로(`Type::assoc`, `E::V`, `m::X`)의 앞부분을 타입 이름공간에서 해석한 대상 가운데 그 자리에 올 수
    /// 있는 것 — 타입 이름공간 아이템·모듈(크레이트 루트 포함)·외부 크레이트 정점이다. 타입 이름공간에 묶인 것이
    /// 없으면 해석은 다른 이름공간으로 넘어가는데([`ModTree::resolve_in`]), 그러면 `use std::process;` 옆의 로컬
    /// `fn process`가 `process::exit`의 앞부분으로 잡혔다. 함수·상수·static은 경로 앞부분이 될 수 없으니 버린다 —
    /// 이으면 rustc가 미사용으로 경고하는 그 fn이 살아 있고, 같은 이름의 재노출(`pub use crate::a::env`) 옆
    /// `env::var(..)`는 거짓 심볼 순환이 됐다. 정점 없이 건너뛴 `mod` 선언(파일이 없는 `mod target;` —
    /// [`ModTree::unloaded_mods`], 순환·깊이로 건너뛴 [`ModTree::skipped_mods`])도 아이템 표의 타입 이름이지만 정점이
    /// 없으니 버린다 — 이으면 유령 정점으로 가는 간선이었다.
    fn path_prefix_owners(&mut self, prefix: &[String]) -> Vec<Resolved> {
        let found = self.resolve_in(prefix, Ns::Type);
        found
            .into_iter()
            .filter(|r| {
                self.tree.modules.contains_key(&r.target)
                    || (self.type_item(&r.target)
                        && !self.tree.skipped_mods.contains_key(&r.target)
                        && !self.tree.unloaded_mods.contains(&r.target))
                    || self.dep_crates.external.contains(r.target.as_str())
            })
            .collect()
    }

    /// 타입 `owner` 범위에서 이름이 `name`인 메서드(고유·트레이트 impl)로 references 간선을 단다 —
    /// 연관 함수를 값으로 넘긴 경로(`Type::new`)다. 같은 이름 메서드가 없으면(배리언트·연관 상수)
    /// 아무것도 하지 않는다. 간선은 타입에 닿으려고 거친 임포트의 조건을 싣는다. 반환: 간선을 달았는가.
    fn push_associated(&mut self, owner: &Resolved, name: &str) -> bool {
        self.push_associated_methods(owner, name, EdgeKind::References)
    }

    /// `<T as Tr>::m(..)`·`<T>::m(..)` — self 타입이 적힌 정적 호출이다. `T`가 워크스페이스 타입이면
    /// 그 타입의 메서드로 call 간선을 단다: 트레이트를 적었으면 그 트레이트 impl의 `T::<Tr>::m`(정확히
    /// 없으면 같은 이름 impl 메서드 후보를 추정 간선으로), 적지 않았으면 `T` 범위의 같은 이름 메서드다.
    /// 예전에는 트레이트 선언(`Tr::m`)에만 닿아 impl 메서드와 그 안에서만 부르는 함수가 unreachable이었다.
    ///
    /// 반환: 경로 해석을 이것으로 대신했는가 — `<T>::m`은 타입 상대 경로라 값 경로로 해석하면 같은
    /// 이름의 자유 함수로 오독한다. `<T as Tr>::m`은 트레이트 선언으로 가는 기존 해석도 그대로 둔다.
    fn qualified_self_call(&mut self, qself: &syn::QSelf, segs: &[String]) -> bool {
        let type_relative = qself.position == 0;
        let (Some(method), syn::Type::Path(ty)) = (segs.last(), &*qself.ty) else {
            return type_relative;
        };
        if self.open_qself(&qself.ty) {
            let hit = self.qualified_open_dispatch(qself, segs, EdgeKind::Call);
            self.unresolved += usize::from(type_relative && !hit);
            return type_relative;
        }
        let index = self.method_index;
        let owners = self.resolve_in(&path_segments(&ty.path), Ns::Type);
        let Some(ids) = index.get(method).filter(|_| !owners.is_empty()) else {
            self.unresolved += usize::from(type_relative);
            return type_relative;
        };
        if type_relative {
            let mut hit = false;
            for owner in &owners {
                hit |= self.push_associated_methods(owner, method, EdgeKind::Call);
            }
            self.unresolved += usize::from(!hit);
            return true;
        }
        let trait_name = &segs[qself.position - 1];
        for owner in &owners {
            let exact = format!("{}::<{trait_name}>::{method}", owner.target);
            if ids.contains(&exact) {
                self.push(exact, &owner.cfg, EdgeKind::Call);
                continue;
            }
            // 별칭·재노출 이름으로 적은 트레이트 — 같은 타입의 같은 이름 impl 메서드 중 하나다.
            let (prefix, suffix) = (format!("{}::<", owner.target), format!(">::{method}"));
            for mid in ids
                .iter()
                .filter(|mid| mid.starts_with(&prefix) && mid.ends_with(&suffix))
            {
                self.push_maybe(mid.clone(), &owner.cfg, EdgeKind::Call);
            }
        }
        false
    }

    /// 값 경로로 풀리지 않은 호출 `Type::assoc(..)`·`Enum::Variant(..)` — 마지막 세그먼트가 연관 함수나
    /// 배리언트이고 앞부분이 타입이다. 앞부분을 타입 이름공간에서 해석해(`#[cfg]`로 갈린 대안 임포트면 대안
    /// 타입마다) 그 타입 범위의 같은 이름 메서드로 call 간선을 단다.
    ///
    /// 타입 자체로도 references 간선을 단다 — 경로가 그 타입을 이름 붙인다. rustc는 `S::m()`의 `S`를
    /// struct의 사용으로 보고 `E::V(..)`는 enum의 사용이다(둘 다 dead_code 경고가 없다). 메서드에만 잇던 때는
    /// 그렇게만 쓰는 struct·enum이 unreachable이었다. 호출이 아닌 값 경로(`E::W`, `.map(Type::new)`)는
    /// [`Visit::visit_expr_path`]가 같은 규칙으로 타입을 잇는다.
    ///
    /// 앞부분은 타입 이름공간 아이템일 때만 잇는다([`Self::path_prefix_owners`]에서 모듈을 뺀 것). 다른 이름공간으로
    /// 넘어간 해석(`use std::process;` 옆 `fn process`의 `process::exit()`)은 거짓 확정 간선이었다. 앞부분이
    /// 워크스페이스 모듈이면(매크로가 만든 함수 `m::generated()`) 타입도 메서드 후보도 잇지 않는다 — `m::gen()`은
    /// `m` 안 아무 타입의 같은 이름 메서드(`m::S::gen`)를 부를 수 없다.
    ///
    /// 반환: 경로 전체가 풀렸는가 — 아니면 호출자가 미해석으로 센다([`Self::type_relative_resolved`]).
    fn type_relative_call(&mut self, segs: &[String]) -> bool {
        let Some((name, prefix_segs)) = segs.split_last().filter(|(_, p)| !p.is_empty()) else {
            return false;
        };
        let types = self.path_prefix_types(prefix_segs);
        let resolved = !types.is_empty();
        let mut hit = false;
        for ty in types {
            hit |= self.push_associated_methods(&ty, name, EdgeKind::Call);
            self.push_resolved(ty, EdgeKind::References);
        }
        self.type_relative_resolved(resolved, hit, name)
    }

    /// 타입 상대 경로(`Type::name`)를 미해석으로 세지 않아도 되는가 — 앞부분이 타입으로 풀렸고(`resolved`), 그 타입의
    /// 같은 이름 메서드에 닿았거나(`hit`) 워크스페이스에 그 이름의 메서드가 아예 없을 때다. 뒤의 것은 메서드 정점이
    /// 없는 배리언트·derive가 만든 연관 함수·외부 트레이트 메서드(`E::V(1)`, `D::default()`)로, 타입 간선이 경로의
    /// 워크스페이스 쪽 전부다. 같은 이름의 워크스페이스 메서드가 있는데 그 타입 아래에서 닿지 못했으면(트레이트 기본
    /// 메서드를 타입으로 부른 `S::d()`, 타입 별칭을 거친 `A::new()`) 이은 것이 없는 워크스페이스 대상이라 센다 — 세지
    /// 않으면 그렇게만 쓰는 메서드가 limitation 없이 unreachable이었다.
    fn type_relative_resolved(&self, resolved: bool, hit: bool, name: &str) -> bool {
        resolved && (hit || !self.method_index.contains_key(name))
    }

    /// 값 경로로 풀리지 않은 호출이 아닌 경로 `Type::name`·`E::W`·`m::X` — 앞부분 대상([`Self::path_prefix_owners`])으로
    /// references 간선을 단다. 앞부분이 타입이면 그 타입 범위의 같은 이름 메서드도 잇는다 — `.map(Type::new)`·
    /// `.ok_or_else(Type::err)`처럼 연관 함수를 값으로 넘긴 경로다(타입만 잇던 때는 그렇게만 쓰는 연관 함수가
    /// unreachable이었다). 앞부분이 모듈이면 메서드 후보를 찾지 않는다 — `let f = m::gen;`(매크로가 만든 함수)은
    /// `m::S::gen`이 아니다. 예전에는 그 메서드로 확정 간선이 붙어 rustc가 경고하는 `S::gen`이 살아 있고 그 메서드가
    /// 부르는 함수 사이에 거짓 심볼 순환이 생겼다. 모듈로 가는 간선은 그대로 두되 이름은 풀리지 않았으니 센다 — 셈 기준은
    /// 호출과 같다([`Self::type_relative_resolved`]).
    fn type_relative_value(&mut self, prefix: &[String], name: &str) {
        let mut resolved = false;
        let mut hit = false;
        for owner in self.path_prefix_owners(prefix) {
            if self.dep_crates.external.contains(owner.target.as_str()) {
                resolved = true;
            } else if is_prefix_type(self.tree, &owner.target) {
                resolved = true;
                hit |= self.push_associated(&owner, name);
            }
            self.push_resolved(owner, EdgeKind::References);
        }
        if !self.type_relative_resolved(resolved, hit, name) {
            self.unresolved += 1;
        }
    }

    /// [`Self::path_prefix_owners`] 가운데 타입(모듈·외부 크레이트가 아닌 타입 이름공간 아이템 — [`is_prefix_type`])만
    /// — 타입 상대 경로의 메서드 후보와 타입 간선을 다는 대상이다. 선언의 표현식 자리도 같은 판정을 쓴다
    /// ([`decl_type_relative_prefix`]).
    fn path_prefix_types(&mut self, prefix: &[String]) -> Vec<Resolved> {
        self.resolve_in(prefix, Ns::Type)
            .into_iter()
            .filter(|ty| is_prefix_type(self.tree, &ty.target))
            .collect()
    }

    /// 본문을 아레나에서 바로 방문한다 — 최상위 문장 규칙은 [`body_edges`] 문서에 있다.
    /// 최상위를 [`Visit::visit_block`]으로 돌리면 겹이 하나 더 열리고 `let .. else`의 방문 순서가
    /// 달라져 간선이 달라진다.
    fn visit_body(&mut self, body: Body<'_>) {
        let stmts = match body {
            Body::Expr(e) => return self.visit_expr(e),
            Body::Stmts(stmts) => stmts,
        };
        // 본문의 `let`은 매개변수와 다른 겹이다 — 본문의 `use`·아이템은 매개변수를 가리고, 앞선 `let`에는 가린다.
        self.scopes.push();
        self.push_block_items(stmts.iter());
        for stmt in stmts {
            match stmt {
                syn::Stmt::Expr(e, _) => self.under_cfg(expr_attrs(e), |v| v.visit_expr(e)),
                syn::Stmt::Local(l) => self.visit_top_local(l),
                // `println!(..);`·`name! { .. }` 같은 문장 매크로 — 표현식 매크로와 같은 처리다.
                syn::Stmt::Macro(m) => self.under_cfg(&m.attrs, |v| {
                    v.visit_macro_call(&m.mac);
                    syn::visit::visit_stmt_macro(v, m);
                }),
                // 함수 안 아이템(`fn inner`, 지역 `impl`, 지역 `macro_rules!`)은 바깥 함수가 소유한
                // 것으로 본다 — 그 아이템에는 정점이 없어, 보지 않으면 그 본문에서만 부르는
                // 함수가 unreachable로 보였다. 규칙은 중첩 블록의 아이템과 같다([`Visit::visit_item`]).
                syn::Stmt::Item(i) => self.under_cfg(attrs_of(i), |v| v.visit_item(i)),
            }
        }
        self.block_items.pop();
        self.scopes.pop();
    }

    /// 최상위 `let` — else 블록, 초기식, 패턴 순으로 보고 이름을 매개변수 겹에 묶는다. else
    /// 블록은 새 묶음이 보이지 않는 곳이라 묶기 전에 보고, 초기식도 새 묶음을 못 본다
    /// (`let x = x + 1`의 오른쪽은 바깥 x). 속성은 보지 않는다.
    fn visit_top_local(&mut self, l: &syn::Local) {
        self.under_cfg(&l.attrs, |v| {
            if let Some(init) = &l.init {
                if let Some((_, diverge)) = &init.diverge {
                    v.visit_expr(diverge);
                }
                v.visit_expr(&init.expr);
            }
            v.visit_pat(&l.pat);
        });
        self.bind_local(l);
    }

    /// 매크로 호출 하나 — 크레이트 안 매크로면 call 간선, std/외부면 실측 생략으로 센다.
    /// 매크로 인자는 토큰 스트림이라 방문자가 못 내린다 — write!·format!·assert_eq! 같은 흔한
    /// 형태는 쉼표로 나뉜 표현식 목록이라 직접 파싱을 시도한다. 파싱이 안 되면 매크로 문법이
    /// 독자적이라는 뜻이다(`json!({..})`·`matches!(x, P)`) — 토큰 안의 이름이 지역 묶음이 아닌
    /// 아이템으로 해석되면 추정 간선만 단다. 문법을 모르니 호출인지 단순 언급인지 가릴 수 없다.
    fn visit_macro_call(&mut self, mac: &syn::Macro) {
        let segs = path_segments(&mac.path);
        let firm = self.resolve_in(&segs, Ns::Macro);
        let any = self.resolve(&segs);
        let hedge = macro_hedge(self.tree, self.module, any, &firm);
        if firm.is_empty() && hedge.is_empty() {
            self.ext_macros += 1;
        }
        self.push_all(firm, EdgeKind::Call);
        self.push_all_maybe(hedge, EdgeKind::Call);
        let parsed = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated
            .parse2(mac.tokens.clone());
        let Ok(exprs) = parsed else {
            // 표현식 목록이 아닌 인자(`json!({"k": f()})`, `matches!(x, P)`) — 토큰 안의 이름이
            // 아이템으로 해석되면 추정 간선을 단다. 문법을 모르니 확정 사용이 아니다(dead·도달성만).
            for path in token_paths(mac.tokens.clone(), 1) {
                if self.open_dispatch(&path, EdgeKind::References) {
                    continue;
                }
                if let ValueRes::Item(ids) = self.resolve_mention(&path) {
                    self.push_all_maybe(ids, EdgeKind::References);
                }
            }
            return;
        };
        for ex in &exprs {
            self.visit_expr(ex);
            // 포맷 문자열의 `{name}` 캡처 — 토큰이 아니라 문자열 안에 있어
            // AST에 나타나지 않지만 실제 참조다.
            if let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) = ex
            {
                for name in format_captures(&s.value()) {
                    if let ValueRes::Item(ids) = self.resolve_value(&[name]) {
                        self.push_all(ids, EdgeKind::References);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// 타입 범위 메서드 후보 접두사를 만든 횟수 — 호출마다 한 번인지(후보마다가 아닌지)
    /// 단위 테스트가 센다(테스트 스레드마다 따로).
    static OWNER_PREFIXES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 테스트용 — 이 스레드에서 지금까지 만든 타입 범위 메서드 후보 접두사 수.
#[cfg(test)]
pub(crate) fn owner_prefixes() -> usize {
    OWNER_PREFIXES.with(std::cell::Cell::get)
}

/// 타입 범위 메서드 후보를 고르는 접두사 `{owner}::`다. 고유 메서드 `T::m`과 트레이트
/// impl 메서드 `T::<Tr>::m`이 모두 이 아래 있어, `Type::assoc()`·`self.m()`이 두 쪽을
/// 함께 잡는다. `::`까지 붙여야 이름이 접두사인 다른 타입(`T1`과 `T10`)을 거른다.
fn owner_prefix(owner: &str) -> String {
    #[cfg(test)]
    OWNER_PREFIXES.with(|c| c.set(c.get() + 1));
    format!("{owner}::")
}

/// 블록 하나가 정의한 이름 — `use`와 아이템은 적힌 자리와 무관하게 블록 전체에서 보인다.
#[derive(Default)]
struct BlockItems {
    /// `use`가 묶은 이름 → 임포트들. `#[cfg]`로 갈린 `use`가 같은 이름을 묶을 수 있어 모두 둔다 —
    /// 하나만 두면 적힌 순서의 마지막 것이 다른 빌드의 대상을 지운다.
    uses: BTreeMap<String, Vec<BlockUse>>,
    /// 글롭 `use`의 앞부분 경로와 조건 — `#[cfg(test)] use mock::*; #[cfg(not(test))] use prod::*;`는 조건마다
    /// 다른 모듈의 이름을 낸다.
    globs: Vec<BlockUse>,
    /// 값 이름공간의 지역 아이템(fn·const·static).
    values: BTreeSet<String>,
    /// 타입 이름공간의 지역 아이템(struct·enum·union·trait·type·mod).
    types: BTreeSet<String>,
    /// 지역 `macro_rules!`.
    macros: BTreeSet<String>,
    /// `#[cfg]`가 붙은 지역 아이템 → 선언마다의 조건. 조건 없는 선언이 함께 있으면 위의 집합에만 둔다 —
    /// 조건부 아이템은 그 조건이 켜진 빌드에서만 바깥의 같은 이름을 가린다.
    cond_values: BTreeMap<String, Vec<String>>,
    cond_types: BTreeMap<String, Vec<String>>,
    cond_macros: BTreeMap<String, Vec<String>>,
    /// `use`가 가리킨 경로 전부 — 이름을 묶지 않는 `as _`와 글롭의 앞부분도 든다. 겹을 쌓을 때 의존 증거를
    /// 남기고 비운다([`BodyVisitor::push_block_items`]).
    leaves: Vec<BlockUse>,
    /// 이 블록의 `let`이 묶이는 지역 겹의 깊이([`locals::Scopes::top`]) — 그보다 얕은 겹의 지역 묶음은 이 블록의
    /// `use`·아이템에 가린다.
    locals: usize,
}

/// 한 겹의 후보들이 모두 꺼지는 조건을 모은다 — 조건 없는 후보가 하나라도 있으면 그런 빌드는 없다.
#[derive(Default)]
struct BlockOff {
    unconditional: bool,
    all_off: Option<String>,
}

impl BlockOff {
    fn add(&mut self, cfg: &Option<String>) {
        match cfg {
            Some(condition) => {
                self.all_off = with_import_cfg(&self.all_off, &Some(format!("not ({condition})")));
            }
            None => self.unconditional = true,
        }
    }
}

/// 블록에 묶인 이름의 해석 — 대상들과, 재노출을 거쳐 들어선 다른 크레이트(직접 의존을 쓴 증거).
#[derive(Default)]
struct BlockHit {
    found: Vec<Resolved>,
    entries: Vec<Resolved>,
    /// 후보가 모두 꺼지는 빌드의 대상이 정점 없는 것(지역 묶음·블록 안 아이템)이다.
    local: bool,
}

/// 트레이트 impl 메서드 ID `X::<Tr>::m`에 적힌 트레이트 이름 — 고유·트레이트 선언 메서드면 None이다.
fn implemented_trait(id: &str) -> Option<&str> {
    let (owner, _) = id.rsplit_once("::")?;
    Some(owner.strip_suffix('>')?.rsplit_once("::<")?.1)
}

/// 이름 팬아웃 하나 — 이 값이 같으면 펼친 간선도 같다.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FanCall {
    name: String,
    /// `T::m`처럼 타입 매개변수로 부른 것이면 좁힌 트레이트들(좁히지 못했으면 빈 목록), `x.m()`이면 None.
    traits: Option<Vec<String>>,
    kind: EdgeKind,
    /// 문장 조건과 unsafe 안인가.
    cfg: Option<String>,
    unsafe_: bool,
}

/// 연관 함수 호출의 후보 하나 — 대상 메서드, 그 후보가 성립하는 조건, 확정인가.
struct MethodPick {
    id: String,
    cfg: Option<String>,
    firm: bool,
}

/// 블록 안 `use` 하나가 묶은 이름.
#[derive(Clone)]
struct BlockUse {
    path: Vec<String>,
    /// `use`에 붙은 `#[cfg]` — 첫 이름을 블록의 다른 `use`로 바꿨으면 그 `use`의 조건도 든다.
    cfg: Option<String>,
    /// 경로를 모듈에서 읽는다 — 앞 `::`가 있거나, 첫 이름을 블록이 묶은 이름으로 이미 바꿨다
    /// ([`BodyVisitor::settle_block_uses`]).
    settled: bool,
    /// 글롭(`use a::*;`)의 앞부분인가 — 앞부분은 한 세그먼트여도 타입 이름공간의 이름이다.
    glob: bool,
    /// 이 `use`가 이름을 묶을 수 있는 이름공간. 한 세그먼트 `use run as go;`는 이름공간마다 다른 것을 가리킬 수
    /// 있어 바꾼 경로마다 그 이름공간만 싣고([`BodyVisitor::settle_block_import`]), 그 밖의 `use`는 전부다 —
    /// 실제로 묶는 이름공간은 대상의 선언으로 가린다([`BodyVisitor::import_presence`]).
    spaces: Spaces,
}

impl BlockUse {
    /// 경로 전체가 끝 이름 하나인 `use`인가(`use run as go;`) — 그 이름은 세 이름공간 모두에서 읽는다.
    fn terminal(&self) -> bool {
        !self.glob && self.path.len() == 1
    }
}

/// 이름공간의 집합.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Spaces {
    value: bool,
    ty: bool,
    mac: bool,
}

impl Spaces {
    const ALL: Spaces = Spaces {
        value: true,
        ty: true,
        mac: true,
    };
    const EACH: [Ns; 3] = [Ns::Value, Ns::Type, Ns::Macro];

    fn only(ns: Ns) -> Self {
        Spaces {
            value: ns == Ns::Value,
            ty: ns == Ns::Type,
            mac: ns == Ns::Macro,
        }
    }

    fn has(self, ns: Ns) -> bool {
        match ns {
            Ns::Value => self.value,
            Ns::Type => self.ty,
            Ns::Macro => self.mac,
        }
    }

    fn union(self, other: Spaces) -> Self {
        Spaces {
            value: self.value || other.value,
            ty: self.ty || other.ty,
            mac: self.mac || other.mac,
        }
    }
}

/// [`BodyVisitor::settle_block_use`]가 바꾼 `use` 하나의 결과.
#[derive(Clone, Default)]
struct Settled {
    /// 바꾼 경로들 — 첫 이름을 묶은 후보마다 그 조건의 경로 하나다.
    paths: Vec<BlockUse>,
    /// 대상이 정점 없는 지역 아이템인 (이름공간, 조건)들 — 이름공간을 모르면 `None`이다.
    local: Vec<(Option<Ns>, Option<String>)>,
}

/// [`BodyVisitor::settle_block_uses`]가 한 겹의 `use`를 바꾸는 동안의 상태.
#[derive(Default)]
struct Settling {
    /// 이미 바꾼 `use`(경로, 조건, 글롭인가, 첫 이름을 읽은 이름공간)의 결과 — 긴 사슬도 `use`마다 한 번만 따라간다.
    memo: BTreeMap<SettleKey, Settled>,
    /// 지금 따라가는 중인 `use`들 — 다시 만나면 서로를 가리키는 `use`다.
    active: Vec<SettleKey>,
    /// 깊이 상한에서 멈춘 횟수.
    capped: usize,
}

type SettleKey = (Vec<String>, Option<String>, bool, Ns);

/// [`BodyVisitor::settle_block_use`]가 이웃 `use`를 따라 들어가는 깊이의 상한. 한 번 바꾼 `use`는 다시 따라가지
/// 않으니 유효한 코드는 사슬의 길이만큼만 들어간다 — 상한은 스택을 지키는 안전망이다.
const MAX_BLOCK_USE_DEPTH: usize = 128;

/// `#[cfg]`가 붙은 `let`이 묶은 이름 하나.
#[derive(Clone)]
struct CondLocal {
    condition: String,
    /// 묶인 지역 겹의 깊이 — 그 겹과 바깥의 블록이 묶은 같은 이름만 이 `let`에 가린다.
    depth: usize,
}

impl CondLocal {
    /// 이 `let`이 없는 빌드의 조건.
    fn off(&self) -> Option<String> {
        Some(format!("not ({})", self.condition))
    }
}

impl BlockItems {
    fn add(&mut self, item: &syn::Item) {
        let (mut value, mut ty, mut mac) = (None, None, None);
        match item {
            syn::Item::Use(u) => {
                let cfg = cfg_of(&u.attrs);
                let absolute = u.leading_colon.is_some();
                self.add_use(&u.tree, &mut Vec::new(), &(cfg, absolute));
            }
            syn::Item::ExternCrate(x) => self.add_extern_crate(x),
            syn::Item::Fn(f) => value = Some(f.sig.ident.to_string()),
            syn::Item::Const(c) => value = Some(c.ident.to_string()),
            syn::Item::Static(s) => value = Some(s.ident.to_string()),
            syn::Item::Struct(s) => {
                ty = Some(s.ident.to_string());
                // 튜플·유닛 구조체는 값 이름공간에도 생성자를 둔다.
                if !matches!(s.fields, syn::Fields::Named(_)) {
                    value = Some(s.ident.to_string());
                }
            }
            syn::Item::Enum(e) => ty = Some(e.ident.to_string()),
            syn::Item::Union(u) => ty = Some(u.ident.to_string()),
            syn::Item::Trait(t) => ty = Some(t.ident.to_string()),
            syn::Item::Type(t) => ty = Some(t.ident.to_string()),
            syn::Item::Mod(m) => ty = Some(m.ident.to_string()),
            syn::Item::Macro(m) => mac = m.ident.as_ref().map(ToString::to_string),
            _ => {}
        }
        let cfg = cfg_of(attrs_of(item));
        for (name, unconditional, conditional) in [
            (value, &mut self.values, &mut self.cond_values),
            (ty, &mut self.types, &mut self.cond_types),
            (mac, &mut self.macros, &mut self.cond_macros),
        ] {
            let Some(name) = name else { continue };
            match &cfg {
                Some(condition) => conditional.entry(name).or_default().push(condition.clone()),
                None => {
                    unconditional.insert(name);
                }
            }
        }
    }

    /// 블록 안 `extern crate x as y;` — `use x as y;`처럼 `y`를 묶고 그 크레이트를 쓴 증거를 남긴다. `x`는 늘 외부
    /// 크레이트 이름이라([`EXTERN_ROOT`]) 모듈에 같은 이름의 `mod x`가 있어도 그것이 아니다.
    fn add_extern_crate(&mut self, x: &syn::ItemExternCrate) {
        let name = x.ident.to_string();
        let import = BlockUse {
            path: if name == "self" {
                vec!["crate".to_string()]
            } else {
                vec![EXTERN_ROOT.to_string(), name.clone()]
            },
            cfg: cfg_of(&x.attrs),
            settled: true,
            glob: false,
            spaces: Spaces::only(Ns::Type),
        };
        let bound = x.rename.as_ref().map_or(name, |(_, name)| name.to_string());
        self.leaves.push(import.clone());
        if bound != "_" {
            self.uses.entry(bound).or_default().push(import);
        }
    }

    /// `use` 트리의 잎마다 묶은 이름을 넣는다. `origin`은 그 `use`의 `#[cfg]`와 앞 `::`가 있는가다.
    fn add_use(
        &mut self,
        tree: &syn::UseTree,
        prefix: &mut Vec<String>,
        origin: &(Option<String>, bool),
    ) {
        let (cfg, absolute) = origin;
        let import = |path: Vec<String>, glob: bool| BlockUse {
            path,
            cfg: cfg.clone(),
            settled: *absolute,
            glob,
            spaces: Spaces::ALL,
        };
        let leaf = |path: Vec<String>| import(path, false);
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.add_use(&p.tree, prefix, origin);
                prefix.pop();
            }
            syn::UseTree::Name(n) => {
                let name = n.ident.to_string();
                let mut path = prefix.clone();
                // `use a::b::{self}`는 `b`를 묶는다.
                let bound = if name == "self" {
                    match prefix.last() {
                        Some(last) => last.clone(),
                        None => return,
                    }
                } else {
                    path.push(name.clone());
                    name
                };
                self.leaves.push(leaf(path.clone()));
                self.uses.entry(bound).or_default().push(leaf(path));
            }
            syn::UseTree::Rename(r) => {
                let mut path = prefix.clone();
                if r.ident != "self" {
                    path.push(r.ident.to_string());
                }
                self.leaves.push(leaf(path.clone()));
                // `as _`는 이름을 묶지 않는다(트레이트를 범위에 들일 뿐이다).
                if r.rename == "_" {
                    return;
                }
                self.uses
                    .entry(r.rename.to_string())
                    .or_default()
                    .push(leaf(path));
            }
            syn::UseTree::Glob(_) => {
                for list in [&mut self.globs, &mut self.leaves] {
                    list.push(import(prefix.clone(), true));
                }
            }
            syn::UseTree::Group(g) => {
                for t in &g.items {
                    self.add_use(t, prefix, origin);
                }
            }
        }
    }
}

/// 식에 붙은 속성 — 문장 자리의 `#[cfg(..)] f();`·`#[cfg(..)] { .. }`를 읽는다.
pub(crate) fn expr_attrs(e: &syn::Expr) -> &[syn::Attribute] {
    match e {
        syn::Expr::Array(x) => &x.attrs,
        syn::Expr::Assign(x) => &x.attrs,
        syn::Expr::Async(x) => &x.attrs,
        syn::Expr::Await(x) => &x.attrs,
        syn::Expr::Binary(x) => &x.attrs,
        syn::Expr::Block(x) => &x.attrs,
        syn::Expr::Break(x) => &x.attrs,
        syn::Expr::Call(x) => &x.attrs,
        syn::Expr::Cast(x) => &x.attrs,
        syn::Expr::Closure(x) => &x.attrs,
        syn::Expr::Const(x) => &x.attrs,
        syn::Expr::Continue(x) => &x.attrs,
        syn::Expr::Field(x) => &x.attrs,
        syn::Expr::ForLoop(x) => &x.attrs,
        syn::Expr::Group(x) => &x.attrs,
        syn::Expr::If(x) => &x.attrs,
        syn::Expr::Index(x) => &x.attrs,
        syn::Expr::Let(x) => &x.attrs,
        syn::Expr::Lit(x) => &x.attrs,
        syn::Expr::Loop(x) => &x.attrs,
        syn::Expr::Macro(x) => &x.attrs,
        syn::Expr::Match(x) => &x.attrs,
        syn::Expr::MethodCall(x) => &x.attrs,
        syn::Expr::Paren(x) => &x.attrs,
        syn::Expr::Path(x) => &x.attrs,
        syn::Expr::Range(x) => &x.attrs,
        syn::Expr::Reference(x) => &x.attrs,
        syn::Expr::Repeat(x) => &x.attrs,
        syn::Expr::Return(x) => &x.attrs,
        syn::Expr::Struct(x) => &x.attrs,
        syn::Expr::Try(x) => &x.attrs,
        syn::Expr::TryBlock(x) => &x.attrs,
        syn::Expr::Tuple(x) => &x.attrs,
        syn::Expr::Unary(x) => &x.attrs,
        syn::Expr::Unsafe(x) => &x.attrs,
        syn::Expr::While(x) => &x.attrs,
        syn::Expr::Yield(x) => &x.attrs,
        _ => &[],
    }
}

/// 값 자리 경로의 해석 결과다.
enum ValueRes {
    /// 크레이트 아이템(또는 외부 크레이트 경계 정점) — 비어 있지 않고, `#[cfg]`로 갈린 대안 임포트를 지나면
    /// 대안마다 하나다.
    Item(Vec<Resolved>),
    /// 지역 묶음·`self`·값이 될 수 없는 모듈 — 간선도 미해석 계수도 없다.
    Local,
    /// 아이템 표에서 찾지 못함.
    Unresolved,
}

impl Visit<'_> for BodyVisitor<'_> {
    fn visit_type_path(&mut self, ty: &syn::TypePath) {
        // 타입 경로만 추가하고 기본 방문을 유지해야 배열 길이·const 인자도 사라지지 않는다.
        let path = path_segments(&ty.path);
        if !path
            .first()
            .is_some_and(|name| self.type_params.contains(name))
        {
            let found = self.resolve_in(&path, Ns::Type);
            self.push_all(found, EdgeKind::References);
        }
        syn::visit::visit_type_path(self, ty);
    }

    fn visit_type_macro(&mut self, ty: &syn::TypeMacro) {
        self.visit_macro_call(&ty.mac);
    }

    fn visit_expr_call(&mut self, e: &syn::ExprCall) {
        // foo::bar() — 경로 호출은 정확히 해석된다.
        if let syn::Expr::Path(p) = &*e.func {
            let segs = path_segments(&p.path);
            let type_relative = match &p.qself {
                Some(qself) => self.qualified_self_call(qself, &segs),
                None => self.open_dispatch(&segs, EdgeKind::Call),
            };
            match if type_relative {
                ValueRes::Local
            } else {
                self.resolve_value(&segs)
            } {
                ValueRes::Item(ids) => self.push_all(ids, EdgeKind::Call),
                // 지역 클로저·함수 값 호출 — 아이템 호출이 아니다.
                ValueRes::Local => {}
                ValueRes::Unresolved => {
                    if !self.type_relative_call(&segs) {
                        self.unresolved += 1;
                    }
                }
            }
            // 호출 경로 자체는 중복 계수하지 않되, 그 안의 타입 인자와 qself는 참조다.
            if let Some(qself) = &p.qself {
                self.visit_type(&qself.ty);
                let path = path_segments(&p.path);
                if qself.position > 0 {
                    let found = self.resolve_in(&path[..qself.position], Ns::Type);
                    self.push_all(found, EdgeKind::References);
                }
            }
            for segment in &p.path.segments {
                syn::visit::visit_path_arguments(self, &segment.arguments);
            }
            // func 경로는 call로 처리했으니 references로 이중 계수하지 않는다.
            for arg in &e.args {
                self.visit_expr(arg);
            }
        } else {
            syn::visit::visit_expr_call(self, e);
        }
    }

    fn visit_expr_method_call(&mut self, e: &syn::ExprMethodCall) {
        // x.m() — 수신자 타입을 모르므로 이름 팬아웃으로 과대 근사한다.
        // self.m()은 enclosing 타입의 메서드로만 좁힐 수 있다.
        let name = e.method.to_string();
        let mut scoped = false;
        if let Some(self_ty) = self.self_ty {
            if matches!(&*e.receiver, syn::Expr::Path(p) if p.path.is_ident("self")) {
                let owners = self.resolve_in(self_ty, Ns::Type);
                if let Some(ids) = self.method_index.get(&name) {
                    for sid in &owners {
                        let prefix = owner_prefix(&sid.target);
                        for mid in ids {
                            if mid.starts_with(&prefix) {
                                self.push_maybe(mid.clone(), &sid.cfg, EdgeKind::Call);
                                // 타입을 찾은 것과 후보를 이은 것은 다르다 — 그 타입 아래
                                // 같은 이름 메서드가 없으면(트레이트 기본 메서드, `Deref`
                                // 대상의 메서드) 이름 팬아웃으로 보존한다.
                                scoped = true;
                            }
                        }
                    }
                }
            }
        }
        if !scoped {
            self.fan_out(name);
        }
        syn::visit::visit_expr_method_call(self, e);
    }

    fn visit_expr_macro(&mut self, e: &syn::ExprMacro) {
        // name!() — 표현식 위치 매크로(최상위 문장 매크로도 같은 처리를 탄다).
        self.visit_macro_call(&e.mac);
        syn::visit::visit_expr_macro(self, e);
    }

    fn visit_stmt_macro(&mut self, m: &syn::StmtMacro) {
        // 중첩 블록(`for`·`if`·`match` 팔 본문)의 문장 매크로 — 최상위 문장 매크로와 같이 인자를
        // 파싱한다. 예전에는 syn 기본 순회만 따라 `for x in xs { println!("{}", f(x)); }`의 `f`가
        // 간선 없이 사라졌다. 최상위 문장은 [`BodyVisitor::visit_body`]가 따로 처리한다.
        self.visit_macro_call(&m.mac);
        syn::visit::visit_stmt_macro(self, m);
    }

    fn visit_expr_struct(&mut self, e: &syn::ExprStruct) {
        // S{..} 구조체 리터럴 — 생성자 호출과 같은 의미의 참조다.
        let segs = path_segments(&e.path);
        let found = self.resolve_in(&segs, Ns::Type);
        if found.is_empty() && segs.len() >= 2 {
            self.unresolved += 1;
        }
        self.push_all(found, EdgeKind::References);
        syn::visit::visit_expr_struct(self, e);
    }

    fn visit_expr_unsafe(&mut self, e: &syn::ExprUnsafe) {
        // unsafe 블록 안의 호출·참조는 경계를 넘는 진입이다 — 깊이를 세어
        // 이 블록에서 나오는 동안 만드는 간선 전부에 표시한다.
        self.in_unsafe += 1;
        syn::visit::visit_expr_unsafe(self, e);
        self.in_unsafe -= 1;
    }

    // ── 지역 스코프 관리 — 묶음을 만드는 구문마다 겹을 열고 닫는다. ──

    fn visit_expr_let(&mut self, e: &syn::ExprLet) {
        // 초기식은 새 묶음을 못 본다(`let x = x + 1`의 오른쪽은 바깥 x).
        self.visit_expr(&e.expr);
        syn::visit::visit_pat(self, &e.pat);
        self.scopes.bind(&e.pat);
    }

    fn visit_block(&mut self, b: &syn::Block) {
        self.scopes.push();
        self.push_block_items(b.stmts.iter());
        let saved_cond = self.cond_locals.clone();
        for stmt in &b.stmts {
            match stmt {
                syn::Stmt::Local(l) => {
                    self.under_cfg(&l.attrs, |v| {
                        if let Some(init) = &l.init {
                            v.visit_expr(&init.expr);
                            if let Some((_, diverge)) = &init.diverge {
                                v.visit_expr(diverge);
                            }
                        }
                        v.visit_pat(&l.pat);
                    });
                    self.bind_local(l);
                }
                syn::Stmt::Expr(e, _) => self.under_cfg(expr_attrs(e), |v| v.visit_expr(e)),
                syn::Stmt::Macro(m) => self.under_cfg(&m.attrs, |v| v.visit_stmt_macro(m)),
                syn::Stmt::Item(i) => self.under_cfg(attrs_of(i), |v| v.visit_item(i)),
            }
        }
        self.cond_locals = saved_cond;
        self.block_items.pop();
        self.scopes.pop();
    }

    fn visit_pat_ident(&mut self, p: &syn::PatIdent) {
        // `match x { MAX => .. }`·`if let LIMIT = x` — 표시(`ref`·`mut`·`@`) 없는 대문자
        // 식별자 패턴은 상수·유닛 구조체·유닛 배리언트와의 비교다([`locals::pat_bindings`]와
        // 같은 명명 관례). 묶음으로만 보면 그렇게만 쓰는 상수가 unreachable이었다.
        let name = p.ident.to_string();
        let marked = p.by_ref.is_some() || p.mutability.is_some() || p.subpat.is_some();
        if !marked && name.chars().next().is_some_and(char::is_uppercase) {
            if let ValueRes::Item(ids) = self.resolve_value(&[name]) {
                self.push_all(ids, EdgeKind::References);
            }
        }
        syn::visit::visit_pat_ident(self, p);
    }

    fn visit_item(&mut self, i: &syn::Item) {
        // 블록 안 아이템은 바깥 지역을 캡처하지 않는다. 블록 안 fn은 자기
        // 매개변수를 첫 겹으로 가진다.
        let saved = self.scopes.take();
        let saved_cond = std::mem::take(&mut self.cond_locals);
        let saved_types = self.type_params.clone();
        let saved_bounds = std::mem::take(&mut self.bounds);
        let saved_open = std::mem::take(&mut self.open_self);
        // 안쪽 아이템은 바깥 impl의 `Self`를 쓸 수 없다(rustc E0401) — 안쪽 `impl`의 `Self`는
        // 그 impl의 타입이라, 바깥 self 타입으로 바꾸면 거짓 간선이 된다. 안쪽에서는 바꾸지 않는다.
        let saved_self = self.self_ty.take();
        let generics = match i {
            syn::Item::Fn(item) => Some(&item.sig.generics),
            syn::Item::Struct(item) => Some(&item.generics),
            syn::Item::Enum(item) => Some(&item.generics),
            syn::Item::Union(item) => Some(&item.generics),
            syn::Item::Trait(item) => Some(&item.generics),
            syn::Item::TraitAlias(item) => Some(&item.generics),
            syn::Item::Impl(item) => Some(&item.generics),
            syn::Item::Type(item) => Some(&item.generics),
            _ => None,
        };
        let mut params = Vec::new();
        if let syn::Item::Fn(f) = i {
            params = locals::param_bindings(&f.sig);
        }
        if let Some(generics) = generics {
            self.type_params
                .extend(generics.type_params().map(|param| param.ident.to_string()));
            params.extend(generics.const_params().map(|param| param.ident.to_string()));
        }
        self.scopes.set_params(&params);
        if let syn::Item::Macro(m) = i {
            if m.ident.is_some() && m.mac.path.is_ident("macro_rules") {
                // 지역 `macro_rules!` 정의 본문의 경로 — 펼친 곳에서 쓰이는 이름이라 추정 간선이다.
                for path in macro_body_paths(m.mac.tokens.clone()) {
                    let found = self.resolve(&path);
                    self.push_all_maybe(found, EdgeKind::References);
                }
            }
        }
        syn::visit::visit_item(self, i);
        self.scopes.restore(saved);
        self.cond_locals = saved_cond;
        self.type_params = saved_types;
        self.bounds = saved_bounds;
        self.open_self = saved_open;
        self.self_ty = saved_self;
    }

    fn visit_expr_if(&mut self, e: &syn::ExprIf) {
        // `if let` 묶음은 조건과 then 블록에서만 보이고 else에서는 안 보인다.
        self.scopes.push();
        self.visit_expr(&e.cond);
        self.visit_block(&e.then_branch);
        self.scopes.pop();
        if let Some((_, els)) = &e.else_branch {
            self.visit_expr(els);
        }
    }

    fn visit_expr_while(&mut self, e: &syn::ExprWhile) {
        self.scopes.push();
        self.visit_expr(&e.cond);
        self.visit_block(&e.body);
        self.scopes.pop();
    }

    fn visit_expr_for_loop(&mut self, e: &syn::ExprForLoop) {
        self.visit_expr(&e.expr);
        self.scopes.push();
        syn::visit::visit_pat(self, &e.pat);
        self.scopes.bind(&e.pat);
        self.visit_block(&e.body);
        self.scopes.pop();
    }

    fn visit_expr_match(&mut self, e: &syn::ExprMatch) {
        self.visit_expr(&e.expr);
        for arm in &e.arms {
            self.under_cfg(&arm.attrs, |v| {
                v.scopes.push();
                v.visit_pat(&arm.pat);
                v.scopes.bind(&arm.pat);
                if let Some((_, guard)) = &arm.guard {
                    v.visit_expr(guard);
                }
                v.visit_expr(&arm.body);
                v.scopes.pop();
            });
        }
    }

    fn visit_impl_item_fn(&mut self, f: &syn::ImplItemFn) {
        for attr in &f.attrs {
            self.visit_attribute(attr);
        }
        self.visit_local_method(&f.sig, Some(&f.block));
    }

    fn visit_trait_item_fn(&mut self, f: &syn::TraitItemFn) {
        for attr in &f.attrs {
            self.visit_attribute(attr);
        }
        self.visit_local_method(&f.sig, f.default.as_ref());
    }

    fn visit_expr_closure(&mut self, e: &syn::ExprClosure) {
        self.scopes.push();
        for input in &e.inputs {
            syn::visit::visit_pat(self, input);
            self.scopes.bind(input);
        }
        if let syn::ReturnType::Type(_, ty) = &e.output {
            self.visit_type(ty);
        }
        self.visit_expr(&e.body);
        self.scopes.pop();
    }

    fn visit_expr_path(&mut self, e: &syn::ExprPath) {
        if let Some(qself) = &e.qself {
            return self.visit_qualified_value_path(qself, &e.path);
        }
        // 호출이 아닌 경로 참조 — filter_map(f) 같은 함수 값 포함.
        // 단일 식별자는 모듈 아이템이면 잡고 지역 변수면 조용히 넘긴다.
        let segs = path_segments(&e.path);
        let resolved = if self.open_dispatch(&segs, EdgeKind::References) {
            ValueRes::Local
        } else {
            self.resolve_value(&segs)
        };
        match resolved {
            ValueRes::Item(ids) => self.push_all(ids, EdgeKind::References),
            ValueRes::Local => {}
            ValueRes::Unresolved => {
                // E::V 형태 — 마지막 세그먼트가 열거형 배리언트/상수면
                // 앞부분 타입에의 참조다. 그것도 안 되면 진짜 미해석.
                if let Some((name, prefix)) = segs.split_last().filter(|(_, p)| !p.is_empty()) {
                    self.type_relative_value(prefix, name);
                }
            }
        }
        syn::visit::visit_expr_path(self, e);
    }
}

/// 빈 제네릭 스코프는 저장하지 않아 일반 함수의 본문 메타데이터를 늘리지 않는다.
fn generic_scopes<'a>(
    scopes: impl IntoIterator<Item = &'a syn::Generics>,
) -> Vec<&'a syn::Generics> {
    scopes
        .into_iter()
        .filter(|scope| !scope.params.is_empty())
        .collect()
}

/// 타입 이름 공간을 가리는 제네릭 매개변수다. const는 값 묶음에서 따로 다룬다.
fn generic_type_parameters(body: &BodyItem<'_>) -> BTreeSet<String> {
    body.generic_scopes
        .iter()
        .flat_map(|scope| scope.type_params())
        .map(|param| param.ident.to_string())
        .collect()
}

/// 본문을 감싸는 제네릭 스코프가 타입 매개변수·연관 타입·`Self`에 적은 bound의 트레이트 경로([`BodyVisitor::bounds`]).
fn generic_bounds(body: &BodyItem<'_>) -> BTreeMap<String, Vec<Vec<String>>> {
    let mut out: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
    let mut add = |bounded: String, bounds: &mut dyn Iterator<Item = &syn::TypeParamBound>| {
        let paths = bounds.filter_map(|bound| match bound {
            syn::TypeParamBound::Trait(tr) => Some(path_segments(&tr.path)),
            _ => None,
        });
        out.entry(bounded).or_default().extend(paths);
    };
    for scope in &body.generic_scopes {
        for param in scope.type_params() {
            add(param.ident.to_string(), &mut param.bounds.iter());
        }
        for predicate in scope.where_clause.iter().flat_map(|w| &w.predicates) {
            if let syn::WherePredicate::Type(p) = predicate {
                if let syn::Type::Path(ty) = &p.bounded_ty {
                    if ty.qself.is_none() {
                        add(path_segments(&ty.path).join("::"), &mut p.bounds.iter());
                    }
                }
            }
        }
    }
    out
}

/// 선언 타입 안 경로의 자리 — [`DeclTypeVisitor`]가 경로마다 적고 [`decl_slot`]이 해석할 자리로 바꾼다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathPos {
    /// 타입 자리(필드 타입, 참조·튜플·배열 원소, bound의 트레이트 경로).
    Type,
    /// 표현식 자리(배열 길이, `{ .. }` const 인자, const 매개변수 기본값).
    Expr,
    /// 맨 제네릭 인자 — 인자 없는 한 세그먼트 경로(`Buf<N>`의 `N`)라 타입인지 const인지 구문으로는 모른다.
    BareArg,
}

/// 선언 타입(필드·별칭 우변·시그니처) 안의 경로를 모으는 방문자 — 제네릭 인자까지 재귀하고, 경로마다 자리
/// ([`PathPos`])를 함께 적는다. 표현식 안의 타입(`size_of::<N>()`의 `N`)은 다시 타입 자리다.
#[derive(Default)]
struct DeclTypeVisitor {
    /// (경로 세그먼트, 자리, 앞 `::`로 시작하는가).
    paths: Vec<(Vec<String>, PathPos, bool)>,
    /// 지금 방문 중인 자리가 표현식 안인가.
    in_expr: bool,
}

/// 제네릭 인자가 맨 한 세그먼트 경로(`N` — 앞 `::`·제네릭 인자·qself 없음)면 그 이름.
fn bare_argument(arg: &syn::GenericArgument) -> Option<String> {
    let syn::GenericArgument::Type(syn::Type::Path(ty)) = arg else {
        return None;
    };
    if ty.qself.is_some() || ty.path.leading_colon.is_some() || ty.path.segments.len() != 1 {
        return None;
    }
    let seg = &ty.path.segments[0];
    seg.arguments.is_none().then(|| seg.ident.to_string())
}

impl Visit<'_> for DeclTypeVisitor {
    fn visit_type(&mut self, t: &syn::Type) {
        let outer = std::mem::replace(&mut self.in_expr, false);
        syn::visit::visit_type(self, t);
        self.in_expr = outer;
    }

    fn visit_expr(&mut self, e: &syn::Expr) {
        let outer = std::mem::replace(&mut self.in_expr, true);
        syn::visit::visit_expr(self, e);
        self.in_expr = outer;
    }

    fn visit_generic_argument(&mut self, arg: &syn::GenericArgument) {
        match bare_argument(arg) {
            Some(name) => self.paths.push((vec![name], PathPos::BareArg, false)),
            None => syn::visit::visit_generic_argument(self, arg),
        }
    }

    fn visit_path(&mut self, p: &syn::Path) {
        let pos = if self.in_expr {
            PathPos::Expr
        } else {
            PathPos::Type
        };
        self.paths
            .push((path_segments(p), pos, p.leading_colon.is_some()));
        syn::visit::visit_path(self, p);
    }
}

/// `Self`로 시작하는 경로를 impl self 타입 경로로 바꾼다 — `Self`로 시작하지 않거나 self 타입
/// 경로가 비었으면(참조·튜플 같은 이름 없는 타입) None이다. `Self`는 본문이 속한 impl 모듈에서
/// self 타입과 같은 이름이므로, 바꾼 경로도 같은 모듈에서 해석한다.
fn substitute_self(segs: &[String], self_ty: &[String]) -> Option<Vec<String>> {
    let (first, rest) = segs.split_first()?;
    if first != "Self" || self_ty.is_empty() {
        return None;
    }
    Some(self_ty.iter().chain(rest).cloned().collect())
}

/// `a::b::C` 경로를 세그먼트 목록으로 — 제네릭 인자는 버린다.
pub fn path_segments(p: &syn::Path) -> Vec<String> {
    p.segments.iter().map(|s| s.ident.to_string()).collect()
}

/// 타입을 경로 세그먼트로 — Named 타입만 경로가 된다.
fn type_path(t: &syn::Type) -> Vec<String> {
    match t {
        syn::Type::Path(tp) => path_segments(&tp.path),
        _ => Vec::new(),
    }
}

/// 구문 아이템의 속성 목록을 꺼낸다.
pub(crate) fn attrs_of(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Fn(x) => &x.attrs,
        syn::Item::Struct(x) => &x.attrs,
        syn::Item::Enum(x) => &x.attrs,
        syn::Item::Trait(x) => &x.attrs,
        syn::Item::Union(x) => &x.attrs,
        syn::Item::Type(x) => &x.attrs,
        syn::Item::Const(x) => &x.attrs,
        syn::Item::Static(x) => &x.attrs,
        syn::Item::Mod(x) => &x.attrs,
        syn::Item::Impl(x) => &x.attrs,
        syn::Item::Macro(x) => &x.attrs,
        _ => &[],
    }
}

/// `pub`만 exported로 본다 — pub(crate)/pub(super)는 공개 API가 아니다.
fn is_pub(v: &syn::Visibility) -> bool {
    matches!(v, syn::Visibility::Public(_))
}

/// 두 cfg 조건을 `all(...)`로 결합한다 — 둘 다 성립해야 참조가 존재한다.
fn conjoin(a: &Option<String>, b: &str) -> Option<String> {
    match a {
        Some(a) => Some(format!("all({a} , {b})")),
        None => Some(b.to_string()),
    }
}

/// 아이템 속성에서 경로 참조를 모은다 — 해석은 임포트 완성 뒤 2패스에서.
/// 한 세그먼트 이름(test·cfg·derive·allow...)은 내장이거나 임포트로
/// 이미 잡히므로 두 세그먼트 이상만 모은다. cfg_attr 안쪽 속성은
/// 그 술어를 cfg로 물려받는다 — 조건 없이 성립한다고 속이면 안 된다.
/// 반환값: 속성 목록을 읽지 못한 cfg_attr 수(unparsed_attrs로 간다).
fn collect_attr_refs(
    attrs: &[syn::Attribute],
    owner: &str,
    module: &str,
    mod_decl: bool,
    cfg: &Option<String>,
    out: &mut Vec<AttrRef>,
) -> usize {
    let mut unparsed = 0;
    let push = |segs: Vec<String>, cfg: &Option<String>, out: &mut Vec<AttrRef>| {
        if segs.len() >= 2
            // 도구 네임스페이스 속성(rustfmt·clippy·diagnostic)은 크레이트
            // 참조가 아니다 — 해석은 항상 실패하니 수집하면 미해석
            // 카운터만 부푼다.
            && !matches!(
                segs[0].as_str(),
                "rustfmt" | "clippy" | "diagnostic"
            )
        {
            out.push(AttrRef {
                owner: owner.to_string(),
                mod_decl,
                module: module.to_string(),
                path: segs,
                cfg: cfg.clone(),
            });
        }
    };
    for a in attrs {
        if a.path().is_ident("derive") {
            // #[derive(a::b::C, D)] — 다중 세그먼트 인자만 참조다.
            let args = a.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            );
            if let Ok(paths) = args {
                for p in paths {
                    push(path_segments(&p), cfg, out);
                }
            }
        } else if a.path().is_ident("cfg_attr") {
            // #[cfg_attr(pred, meta, ...)] — 첫 인자는 술어, 나머지는 속성.
            if let syn::Meta::List(l) = &a.meta {
                match split_cfg_attr(&l.tokens) {
                    Some((pred, Ok(metas))) => {
                        for m in metas {
                            unparsed +=
                                collect_meta_refs(&m, owner, module, mod_decl, &pred, cfg, out);
                        }
                    }
                    // 속성 목록이 Meta 문법이 아니면 안쪽 경로를 읽을 수 없다.
                    Some((_, Err(_))) => unparsed += 1,
                    // 쉼표 없는 cfg_attr(pred)는 적용할 속성이 없는 형태다.
                    None => {}
                }
            }
        } else {
            push(path_segments(a.path()), cfg, out);
        }
    }
    unparsed
}

/// cfg_attr 안쪽 메타 하나를 참조로 모은다 — 술어와 아이템 자신의
/// cfg를 all()로 합성해 단다. `derive(dep::T)` 인자와 중첩 `cfg_attr`도
/// 재귀로 파낸다 — 그 안의 경로도 실제 참조다.
/// 반환값: 중첩 cfg_attr 중 속성 목록을 읽지 못한 수.
fn collect_meta_refs(
    m: &syn::Meta,
    owner: &str,
    module: &str,
    mod_decl: bool,
    pred: &str,
    cfg: &Option<String>,
    out: &mut Vec<AttrRef>,
) -> usize {
    // 이 참조가 성립하는 조건 — 아이템 cfg와 cfg_attr 술어의 합성.
    let cond = conjoin(cfg, pred);
    match m {
        // cfg_attr(pred, derive(dep::T)) — derive 인자가 진짜 참조다.
        syn::Meta::List(l) if l.path.is_ident("derive") => {
            let args = l.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            );
            if let Ok(paths) = args {
                for p in paths {
                    let segs = path_segments(&p);
                    if segs.len() >= 2 {
                        out.push(AttrRef {
                            owner: owner.to_string(),
                            mod_decl,
                            module: module.to_string(),
                            path: segs,
                            cfg: cond.clone(),
                        });
                    }
                }
            }
        }
        // 중첩 cfg_attr — 바깥 술어와 안쪽 술어를 둘 다 성립 조건으로 쌓는다.
        syn::Meta::List(l) if l.path.is_ident("cfg_attr") => {
            return match split_cfg_attr(&l.tokens) {
                Some((inner_pred, Ok(metas))) => metas
                    .iter()
                    .map(|m| collect_meta_refs(m, owner, module, mod_decl, &inner_pred, &cond, out))
                    .sum(),
                Some((_, Err(_))) => 1,
                None => 0,
            };
        }
        _ => {
            let path = match m {
                syn::Meta::Path(p) => p,
                syn::Meta::List(l) => &l.path,
                syn::Meta::NameValue(nv) => &nv.path,
            };
            let segs = path_segments(path);
            if segs.len() >= 2 {
                out.push(AttrRef {
                    owner: owner.to_string(),
                    mod_decl,
                    module: module.to_string(),
                    path: segs,
                    cfg: cond,
                });
            }
        }
    }
    0
}

/// cfg_attr의 인자를 (술어 원문, 적용 메타 목록)으로 쪼갠다.
/// 첫 최상위 쉼표가 술어와 속성의 경계다. 술어는 토큰 원문 그대로
/// 간다 — `Meta`로 재파싱해 LitStr의 value()를 다시 따옴표로 감싸면
/// `\\x6c` 같은 이스케이프가 디코드된 채 남아 거짓 조건이 참으로
/// 뒤집힌다. 속성 목록의 파싱 실패는 Err로 남긴다 — 호출자가 세야
/// 안쪽 경로의 유실이 limitation으로 드러난다.
fn split_cfg_attr(
    tokens: &proc_macro2::TokenStream,
) -> Option<(String, syn::Result<Vec<syn::Meta>>)> {
    let mut pred_ts = proc_macro2::TokenStream::new();
    let mut rest_ts = proc_macro2::TokenStream::new();
    let mut seen_comma = false;
    for tt in tokens.clone() {
        if !seen_comma && matches!(&tt, proc_macro2::TokenTree::Punct(p) if p.as_char() == ',') {
            seen_comma = true;
            continue;
        }
        if seen_comma {
            rest_ts.extend(std::iter::once(tt));
        } else {
            pred_ts.extend(std::iter::once(tt));
        }
    }
    if !seen_comma {
        return None;
    }
    use syn::parse::Parser;
    let metas = syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated
        .parse2(rest_ts)
        .map(|m| m.into_iter().collect());
    Some((pred_ts.to_string(), metas))
}

/// `file:line` 위치 — 아이템의 이름 span 줄을 쓴다.
fn position_of(file: &Path, item: &syn::Item) -> Option<String> {
    let line = item.ident().map(line_of).unwrap_or(0);
    Some(format!("{}:{line}", file.display()))
}

/// 식별자의 소스 줄 — span-locations로 얻는다. 없으면 0.
fn line_of(ident: &syn::Ident) -> usize {
    ident.span().start().line
}

/// 아이템의 이름 식별자를 꺼낸다.
trait ItemIdent {
    fn ident(&self) -> Option<&syn::Ident>;
}

impl ItemIdent for syn::Item {
    fn ident(&self) -> Option<&syn::Ident> {
        Some(match self {
            syn::Item::Fn(x) => &x.sig.ident,
            syn::Item::Struct(x) => &x.ident,
            syn::Item::Enum(x) => &x.ident,
            syn::Item::Trait(x) => &x.ident,
            syn::Item::Union(x) => &x.ident,
            syn::Item::Type(x) => &x.ident,
            syn::Item::Const(x) => &x.ident,
            syn::Item::Static(x) => &x.ident,
            syn::Item::Mod(x) => &x.ident,
            _ => return None,
        })
    }
}

/// 파일 헤더에 생성 코드 마커가 있는지 본다 — 표시하되 숨기지 않는다.
fn file_has_generated_marker(file: &Path) -> bool {
    let Ok(src) = std::fs::read_to_string(file) else {
        return false;
    };
    text_has_generated_marker(&src)
}

#[cfg(test)]
thread_local! {
    /// 생성 코드 마커를 판정한 횟수 — 모듈마다가 아니라 파싱한 파일마다 한 번인지 단위
    /// 테스트가 센다(테스트 스레드마다 따로).
    static GENERATED_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 테스트용 — 이 스레드에서 지금까지 생성 코드 마커를 판정한 횟수.
#[cfg(test)]
pub(crate) fn generated_marker_scans() -> usize {
    GENERATED_SCANS.with(std::cell::Cell::get)
}

/// 원문 앞 10줄에 생성 코드 마커가 있는지 본다 — 모든 정점(모듈·크레이트, 아이템, impl 메서드)의
/// generated 규칙 하나다. 한 줄에 'generated'와 함께 'do not edit'·'@generated'가 있거나,
/// 'auto-generated'·'autogenerated'가 있어야 참이다(대소문자 무시). 'do not edit'만으로는 참이
/// 아니다 — "DO NOT EDIT: keep in sync by hand"처럼 손으로 관리하는 파일도 그렇게 쓴다. 예전에는
/// 모듈 정점이 다른 규칙('do not edit'만 있어도 참, 'autogenerated'는 거짓)을 써서 같은 파일의
/// 모듈과 아이템이 서로 반대로 나왔다.
pub(crate) fn text_has_generated_marker(src: &str) -> bool {
    #[cfg(test)]
    GENERATED_SCANS.with(|c| c.set(c.get() + 1));
    src.lines().take(10).any(|l| {
        let l = l.to_lowercase();
        l.contains("generated") && (l.contains("do not edit") || l.contains("@generated"))
            || l.contains("auto-generated")
            || l.contains("autogenerated")
    })
}

/// 본문 안에 중첩 아이템(블록 안의 `fn`·`impl`·`struct` 등)이 있는가 — 매크로 토큰 안은 보지 않는다. 중첩
/// 아이템에는 정점이 없어 그 간선은 바깥 본문이 소유한다. 보존 루트인 이름 없는 상수(`const _: () = { fn f() {..} };`)
/// 에서는 그 아이템을 아무도 쓰지 않아도 그것이 쓰는 것이 닿은 것으로 남으므로 source가 이것으로 센다.
pub(crate) fn has_nested_items(body: Body<'_>) -> bool {
    struct Finder(bool);
    impl Visit<'_> for Finder {
        fn visit_item(&mut self, _i: &syn::Item) {
            self.0 = true;
        }
    }
    let mut f = Finder(false);
    match body {
        Body::Expr(e) => f.visit_expr(e),
        Body::Stmts(stmts) => {
            for stmt in stmts {
                f.visit_stmt(stmt);
            }
        }
    }
    f.0
}

/// 본문 안에 `unsafe {}` 블록이 있는지 본다 — 재귀 방문. 본문 방문([`body_edges`])처럼 최상위
/// 아이템은 보지 않는다. 매크로 토큰 안도 보지 않는다(syn 기본 순회는 토큰을 내리지 않는다).
fn body_has_unsafe(body: Body<'_>) -> bool {
    struct Finder(bool);
    impl Visit<'_> for Finder {
        fn visit_expr_unsafe(&mut self, _e: &syn::ExprUnsafe) {
            self.0 = true;
        }
    }
    let mut f = Finder(false);
    match body {
        Body::Expr(e) => f.visit_expr(e),
        Body::Stmts(stmts) => {
            for stmt in stmts {
                if f.0 {
                    break;
                }
                match stmt {
                    syn::Stmt::Item(_) => {}
                    // let은 속성·패턴·초기식·else 블록, 문장 매크로는 속성·경로를 본다.
                    other => f.visit_stmt(other),
                }
            }
        }
    }
    f.0
}

/// 포맷 문자열의 `{ident}`·`{ident:spec}` 캡처 이름을 뽑는다.
/// `{{`/`}}`는 이스케이프라 건너뛰고, 숫자 위치 인자(`{0}`)는 제외한다.
fn format_captures(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '{' => {
                let name: String = chars
                    .by_ref()
                    .take_while(|&c| c != '}' && c != ':' && c != '?')
                    .collect();
                if name
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    out.push(name);
                }
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
            }
            _ => {}
        }
    }
    out
}

/// 테스트·외부 노출 속성으로 보존 루트 후보인지 본다.
pub fn is_test_entry(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "test" || s.ident == "bench")
    })
}

/// 이름 없는 상수(`const _: T = ..;`)인가 — 이름으로 쓸 수 없고 컴파일러가 늘 평가하니 보존 루트다.
fn is_anonymous_const(c: &syn::ItemConst) -> bool {
    c.ident == "_"
}

/// 링커·런타임·매크로 확장기가 부르는 진입점 속성 — 이 속성이 붙은 fn·static·impl 메서드는 그래프
/// 밖에서 불리므로 보존 루트다.
const ENTRY_ATTRIBUTES: &[&str] = &[
    "no_mangle",
    "export_name",
    "used",
    "proc_macro",
    "proc_macro_derive",
    "proc_macro_attribute",
    "global_allocator",
    "panic_handler",
];

/// no_mangle/export_name/used/proc_macro/global_allocator 계열 — 링커·런타임·매크로가 부르는 진입점.
///
/// Rust 2024가 요구하는 `#[unsafe(no_mangle)]`·`#[unsafe(export_name = "..")]`와
/// `#[cfg_attr(pred, no_mangle)]`의 안쪽 속성도 본다. 속성 경로의 마지막 세그먼트만 보면 앞의 둘은
/// `unsafe`·`cfg_attr`로 읽혀 2024 판 FFI export 전부가 unreachable로 보였다. cfg_attr 술어는
/// 평가하지 않는다 — 거짓일 수 있지만 보존하는 쪽으로 기운다.
pub fn is_extern_entry(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| meta_is_entry(&a.meta))
}

/// 속성 메타 하나가 진입점 속성인가 — `unsafe(..)`·`cfg_attr(pred, ..)` 안쪽까지 내려간다.
fn meta_is_entry(meta: &syn::Meta) -> bool {
    let Some(name) = meta.path().segments.last().map(|s| s.ident.to_string()) else {
        return false;
    };
    if ENTRY_ATTRIBUTES.contains(&name.as_str()) {
        return true;
    }
    let syn::Meta::List(list) = meta else {
        return false;
    };
    match name.as_str() {
        "unsafe" => syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated
            .parse2(list.tokens.clone())
            .is_ok_and(|inner| inner.iter().any(meta_is_entry)),
        "cfg_attr" => matches!(
            split_cfg_attr(&list.tokens),
            Some((_, Ok(inner))) if inner.iter().any(meta_is_entry)
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `macro_rules!` 본문의 경로 — `$crate`는 `crate`로 바꾸고, 메타변수로 시작하는 경로와 한
    /// 세그먼트 이름은 버린다. 괄호 묶음 안까지 내려간다.
    #[test]
    fn macro_body_paths_keep_crate_paths_and_skip_metavariables() {
        let tokens: proc_macro2::TokenStream = syn::parse_str(
            "($t:ty, $e:expr) => { $crate::m::helper($e); <$t>::new(); $t::make(); \
             crate::a::b(); local(); { super::up::f() } }",
        )
        .unwrap();
        let paths = macro_body_paths(tokens);
        let paths: Vec<String> = paths.iter().map(|p| p.join("::")).collect();
        assert_eq!(paths, ["crate::m::helper", "crate::a::b", "super::up::f"]);
    }

    /// 총량 예산이 찬 뒤의 팬아웃은 간선 없이 센다 — 예산 안에서는 그대로 펼치고, 한 본문의 같은 호출은 예산을 한
    /// 번만 쓴다. 매크로 본문의 메서드 호출도 같은 예산을 쓴다.
    #[test]
    fn fan_out_stops_at_the_total_edge_budget() {
        let item: syn::ItemFn = syn::parse_quote!(
            fn call(x: Unknown) {
                x.go();
                x.go();
                x.stop();
            }
        );
        let body = BodyItem {
            generic_scopes: Vec::new(),
            id: "c::call".to_string(),
            module: "c".to_string(),
            self_ty: None,
            body: Body::Stmts(&item.block.stmts),
            params: vec!["x".to_string()],
            signature_surface: Vec::new(),
            cfg: None,
            file: PathBuf::new(),
            range: 0..0,
        };
        let index = BTreeMap::from([
            (
                "go".to_string(),
                vec!["c::A::go".to_string(), "c::B::go".to_string()],
            ),
            ("stop".to_string(), vec!["c::A::stop".to_string()]),
        ]);
        let run = |spent: usize| {
            let mut harvest = Harvest {
                fan_out_edges: spent,
                ..Harvest::default()
            };
            let edges = body_edges(
                &body,
                &ModTree::default(),
                &DepCrates::new(),
                &index,
                &mut harvest,
            );
            (edges.len(), harvest)
        };
        let (edges, free) = run(fanout::MAX_EDGES - 3);
        assert_eq!((edges, free.fan_out_edges), (3, fanout::MAX_EDGES));
        assert_eq!(
            (free.fanned_method_calls, free.over_budget_method_calls),
            (3, 0)
        );
        let (edges, full) = run(fanout::MAX_EDGES - 1);
        assert_eq!((edges, full.fan_out_edges), (1, fanout::MAX_EDGES));
        assert_eq!(
            (full.fanned_method_calls, full.over_budget_method_calls),
            (1, 2)
        );
        assert_eq!(
            full.over_budget_method_names,
            BTreeSet::from(["go".to_string()])
        );

        let from_macro = |owner: &str, name: &str, cfg: Option<&str>| DeclRef {
            owner: owner.to_string(),
            module: "c".to_string(),
            path: vec![name.to_string()],
            cfg: cfg.map(str::to_string),
            tentative: true,
            slot: DeclSlot::Method,
            root_fallback: true,
            leading_colon: false,
            origin: DeclOrigin::Item,
            file: PathBuf::new(),
            start: 0,
        };
        let expand = |refs: &[DeclRef], harvest: &mut Harvest| {
            decl_edges_within(
                refs,
                &ModTree::default(),
                &DepCrates::new(),
                &index,
                harvest,
            )
        };
        let mut harvest = full;
        let edges = expand(&[from_macro("c::m", "go", None)], &mut harvest);
        assert!(edges.is_empty());
        assert_eq!(harvest.over_budget_method_calls, 3);

        // 매크로 본문의 같은 호출도 예산을 한 번만 쓴다 — 되풀이가 뒤의 다른 메서드를 밀어내지 않는다.
        let spent = |spent: usize| Harvest {
            fan_out_edges: spent,
            ..Harvest::default()
        };
        let mut harvest = spent(fanout::MAX_EDGES - 4);
        let refs = ["go", "go", "stop"].map(|name| from_macro("c::m", name, None));
        let targets: Vec<String> = expand(&refs, &mut harvest)
            .into_iter()
            .map(|e| e.to)
            .collect();
        assert_eq!(targets, ["c::A::go", "c::B::go", "c::A::stop"]);
        assert_eq!(harvest.fan_out_edges, fanout::MAX_EDGES - 1);
        assert_eq!(
            (
                harvest.fanned_method_calls,
                harvest.over_budget_method_calls
            ),
            (3, 0)
        );
        // 소유 매크로나 조건이 다르면 다른 간선이라 따로 펼친다.
        let mut harvest = spent(0);
        let refs = [
            from_macro("c::m", "go", None),
            from_macro("c::m", "go", Some("unix")),
            from_macro("c::n", "go", None),
        ];
        assert_eq!(expand(&refs, &mut harvest).len(), 6);
        assert_eq!(harvest.fan_out_edges, 6);
    }

    /// 선언 전체의 범위는 배리언트·연관 타입·매크로 경로 수와 무관하게 아이템마다 한 번만 구한다 — 그 계산은 아이템
    /// 크기에 비례해, 되풀이하면 판별값이 많은 생성 enum의 수확 시간이 제곱으로 늘었다.
    #[test]
    fn a_declaration_measures_its_range_once() {
        let mut src = String::from("enum Code {");
        for i in 0..200 {
            src.push_str(&format!("V{i} = {i},"));
        }
        src.push_str("}\ntrait Many {");
        for i in 0..200 {
            src.push_str(&format!("type T{i}: Copy; fn m{i}();"));
        }
        src.push_str("}\nmacro_rules! calls { () => {");
        for i in 0..200 {
            src.push_str(&format!("f{i}();"));
        }
        src.push_str("}; }");
        let file = syn::parse_file(&src).unwrap();
        let before = DECLARED_RANGES.with(std::cell::Cell::get);
        let out = decls_with_markers(
            "c",
            "c",
            &[(PathBuf::from("lib.rs"), file.items.as_slice())],
            None,
            &|_| false,
            &mut Harvest::default(),
            &mut identity::Registry::default(),
        );
        let measured = DECLARED_RANGES.with(std::cell::Cell::get) - before;
        assert!(measured <= file.items.len(), "{measured} range scans");
        // 배리언트 본문은 저마다 enum 전체의 범위를 갖는다.
        assert_eq!(out.assoc_bodies.len(), 200);
        let whole = file.items[0].span().byte_range();
        assert!(out.assoc_bodies.iter().all(|b| b.range == whole));
    }

    /// cfg_attr 술어의 문자열 리터럴은 이스케이프 원문 그대로 보존된다 —
    /// `feature = "a\x62c"`를 Meta로 재파싱해 value()를 다시 감싸면
    /// "abc"로 바뀌어 거짓 조건이 참으로 평가될 수 있다.
    #[test]
    fn split_cfg_attr_preserves_predicate_escapes() {
        let attr: syn::Attribute =
            syn::parse_quote!(#[cfg_attr(feature = "a\x62c", derive(Debug))]);
        let syn::Meta::List(l) = attr.meta else {
            panic!("cfg_attr is a list meta")
        };
        let (pred, metas) = split_cfg_attr(&l.tokens).expect("split");
        let metas = metas.expect("derive(Debug) is a valid meta list");
        // 원문 이스케이프가 남고 디코드된 값이 섞이지 않아야 한다.
        assert!(pred.contains("\\x62"), "predicate lost escape: {pred}");
        assert!(!pred.contains("\"abc\""), "predicate decoded: {pred}");
        assert_eq!(metas.len(), 1);
        // 쉼표 없는 cfg_attr는 술어/속성 경계가 없다 — None.
        let attr2: syn::Attribute = syn::parse_quote!(#[cfg_attr(test)]);
        let syn::Meta::List(l2) = attr2.meta else {
            panic!("cfg_attr is a list meta")
        };
        assert!(split_cfg_attr(&l2.tokens).is_none());
    }

    /// 속성 목록이 Meta 문법이 아닌 cfg_attr는 안쪽 경로를 읽을 수 없다 —
    /// 조용히 버리지 않고 unparsed_attrs로 센다. 중첩 cfg_attr도 같다.
    /// 정상 목록은 세지 않고 참조를 그대로 모은다.
    #[test]
    fn unparsable_cfg_attr_list_is_counted() {
        let file: syn::File = syn::parse_str(
            "#[cfg_attr(test, 1 + 2)] fn a() {}
             #[cfg_attr(unix, cfg_attr(test, 1 + 2))] fn b() {}
             #[cfg_attr(test, dep::keep)] fn c() {}",
        )
        .expect("fixture parses as a file");
        let groups = [(PathBuf::from("lib.rs"), file.items.as_slice())];
        let mut h = Harvest::default();
        let d = decls("k", "k", &groups, &mut h);
        assert_eq!(h.unparsed_attrs, 2);
        assert_eq!(d.attr_refs.len(), 1, "valid cfg_attr still harvested");
        assert_eq!(d.attr_refs[0].path, ["dep", "keep"]);
    }
}
