//! 프레임워크 추출기가 공유하는 모델과 syn 도우미.
//!
//! 추출기(axum·actix)는 선언을 [`Decl`]로, 서버 측 공백을 [`Gap`]으로 낸다. 문서
//! 조립(템플릿 렌더링·usr·위치·스코프 검증)은 상위 모듈이 한 곳에서 한다 — 두
//! 프레임워크가 계약 규칙을 따로 구현하면 갈라진다.

use super::macros::{MacroKind, MacroOrigins};
use super::scope::{Looked, Scopes, Slot};
use super::template::{render, Seg};
use crate::source::schema::{utf8_column, BridgeLocation};
use crate::source::Parts;
use proc_macro2::Span;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use syn::spanned::Spanned;

/// 소스 위치 — 파일과 syn 스팬. 줄·열은 문서를 조립할 때 계산한다.
#[derive(Clone, Debug)]
pub(super) struct Loc {
    pub file: PathBuf,
    pub span: Span,
}

/// 선언의 핸들러다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Handler {
    /// 그래프 정점 ID로 해석된 함수·메서드.
    Usr(String),
    /// 클로저 핸들러 — usr는 감싸는 정점으로 근사하고 한계로 센다. 뒤는 그 클로저를 읽은 모듈이다(같은 파일을
    /// 두 모듈로 실으면 감싸는 정점이 모듈마다 따로다).
    Closure(Loc, String),
    /// 서비스·팩토리 호출 등 정점으로 해석하지 못한 핸들러.
    Unknown,
}

impl PartialEq for Loc {
    fn eq(&self, other: &Self) -> bool {
        self.file == other.file && self.span.byte_range() == other.span.byte_range()
    }
}
impl Eq for Loc {}

/// 끝 슬래시 판정이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Trailing {
    /// 끝 슬래시가 다르면 이 핸들러에 닿지 않는다.
    Strict,
    /// 끝 슬래시가 있든 없든 닿는다(경로 정규화 미들웨어).
    Optional,
    /// 알 수 없음 — `trailingSlash`를 싣지 않는다.
    Unknown,
}

/// 템플릿이 서버 루트부터 확정됐는지(`root`) 알 수 없는 접두사 뒤인지(`base`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Anchor {
    Root,
    Base,
}

/// 해석한 경로 — 세그먼트 또는 템플릿으로 확정하지 못한 원문.
#[derive(Clone, Debug)]
pub(super) enum DeclPath {
    Template {
        segs: Vec<Seg>,
        /// 끝 catch-all이 빈 나머지도 받으면 마지막 세그먼트를 비운 변형을 그 끝
        /// 슬래시 판정으로 함께 낸다. None이면 변형이 없다(받지 않거나, 경로
        /// 정규화가 그 요청을 다른 경로로 바꿔 닿지 않는다).
        empty_tail: Option<Trailing>,
    },
    Dynamic(String),
}

/// 추출기가 낸 선언 하나 — method마다 사실 하나가 된다.
#[derive(Clone, Debug)]
pub(super) struct Decl {
    /// 대문자 동사 또는 `ANY`.
    pub methods: Vec<String>,
    pub path: DeclPath,
    pub anchor: Anchor,
    pub trailing: Trailing,
    pub handler: Handler,
    pub loc: Loc,
    pub order: Option<(String, u64)>,
    pub narrowed: bool,
}

/// 한계 스코프 — 그 한계가 가릴 수 있는 요청의 상한이다.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ScopeSpec {
    pub templates: Vec<String>,
    pub prefixes: Vec<String>,
    pub suffixes: Vec<String>,
    pub methods: Vec<String>,
}

/// 서버 측 공백 하나 — 접두사는 계약의 닫힌 목록에서 고른다.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Gap {
    pub prefix: &'static str,
    pub text: String,
    pub scope: Option<ScopeSpec>,
}

/// 추출 결과.
#[derive(Default)]
pub(super) struct Output {
    pub decls: Vec<Decl>,
    pub gaps: Vec<Gap>,
}

impl Output {
    /// 스코프 없는 공백을 더한다.
    pub fn gap(&mut self, prefix: &'static str, text: String) {
        self.gaps.push(Gap {
            prefix,
            text,
            scope: None,
        });
    }

    /// 스코프 있는 공백을 더한다.
    pub fn scoped_gap(&mut self, prefix: &'static str, text: String, scope: ScopeSpec) {
        self.gaps.push(Gap {
            prefix,
            text,
            scope: Some(scope),
        });
    }
}

/// 크레이트의 모듈 수준 함수 하나.
pub(super) struct FnSite {
    pub id: String,
    pub module: String,
    pub file: PathBuf,
    pub item: &'static syn::ItemFn,
}

#[cfg(test)]
thread_local! {
    /// `resolve_vertex`가 트레이트 impl 메서드 후보를 찾으며 살핀 정점 ID 수 — 호출마다
    /// 정점 집합 전체를 훑지 않는지 단위 테스트가 센다(테스트 스레드마다 따로).
    static EXAMINED_IDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    /// [`OwnerIndex::innermost`]가 살핀 범위 수 — 호출마다 파일의 범위를 모두 훑지 않는지 본다.
    static EXAMINED_SPANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 테스트용 — 이 스레드에서 지금까지 `resolve_vertex`가 살핀 정점 ID 수.
#[cfg(test)]
fn examined_ids() -> usize {
    EXAMINED_IDS.with(std::cell::Cell::get)
}

/// 추출기 공용 문맥 — 수확 산출물, 정점 집합, 파일 원문 캐시.
pub(super) struct Ctx<'a> {
    pub parts: &'a Parts,
    pub ids: BTreeSet<&'a str>,
    /// 문서 경로의 기준(정규화된 워크스페이스 루트).
    pub root: PathBuf,
    sources: RefCell<BTreeMap<PathBuf, Option<String>>>,
    owners: BTreeMap<PathBuf, OwnerIndex>,
    consts: BTreeMap<String, ConstDef>,
    macros: MacroOrigins,
}

/// 파일 하나의 정점 범위 색인 — 바이트 자리를 감싸는 가장 안쪽 정점을 이진 탐색과 조상 사슬로 찾는다.
///
/// 예전에는 호출마다 그 파일의 범위를 모두 훑어, 호출과 정점이 함께 많은 파일에서 제곱으로 늘었다. 범위는
/// AST의 것이라 서로 겹치지 않거나 한쪽이 다른 쪽을 감싼다. 같은 파일을 두 모듈로 실으면
/// (`#[path = "same.rs"] mod a;`와 `mod b;`) 같은 범위를 두 정점이 나눠 가진다.
struct OwnerIndex {
    /// (시작, 끝의 역순, ID) 순 — 감싸는 범위가 감싸인 범위보다 앞에 온다.
    spans: Vec<(std::ops::Range<usize>, String)>,
    /// 자리마다 그 범위를 감싸는 가장 가까운 범위의 자리(같은 범위도 감싼다고 본다).
    parents: Vec<Option<usize>>,
}

impl OwnerIndex {
    fn new(mut spans: Vec<(std::ops::Range<usize>, String)>) -> OwnerIndex {
        spans.sort_by(|(ra, ia), (rb, ib)| {
            (ra.start, std::cmp::Reverse(ra.end), ia).cmp(&(
                rb.start,
                std::cmp::Reverse(rb.end),
                ib,
            ))
        });
        let mut parents = Vec::with_capacity(spans.len());
        let mut open: Vec<usize> = Vec::new();
        for (range, _) in &spans {
            while open.last().is_some_and(|&top| spans[top].0.end < range.end) {
                open.pop();
            }
            parents.push(open.last().copied());
            open.push(parents.len() - 1);
        }
        OwnerIndex { spans, parents }
    }

    /// `byte`를 감싸는 가장 안쪽 범위의 정점들 — 그 범위를 나눠 가진 정점이 여럿이면 모두(ID 내림차순).
    fn innermost(&self, byte: usize) -> Vec<&str> {
        let upto = self.spans.partition_point(|(r, _)| r.start <= byte);
        let mut at = upto.checked_sub(1);
        while let Some(i) = at {
            #[cfg(test)]
            EXAMINED_SPANS.with(|c| c.set(c.get() + 1));
            if byte < self.spans[i].0.end {
                break;
            }
            at = self.parents[i];
        }
        let mut out = Vec::new();
        let Some(first) = at else { return out };
        let range = &self.spans[first].0;
        while let Some(i) = at.filter(|&i| self.spans[i].0 == *range) {
            out.push(self.spans[i].1.as_str());
            at = self.parents[i];
        }
        out
    }
}

/// 모듈 수준 `const`·`static` 하나의 테스트가 아닌 선언들 — `#[cfg]`로 갈린 동명 선언이 모두 남는다.
///
/// 마지막 선언만 남기면 `#[cfg(unix)]`·`#[cfg(windows)]`로 갈린 값 중 하나를 확정해
/// 다른 타깃에서 틀린 사실이 된다. 선언이 여럿이면 값이 모두 같을 때만 확정한다. `const`와 `static`은 같은
/// 이름을 나눠 쓸 수 있어(`#[cfg(windows)] const F` 옆 `#[cfg(not(windows))] static F`) 한 표에 모은다 —
/// `const`만 모으면 갈린 선언의 한쪽이 유일한 선언으로 보인다.
struct ConstDef {
    module: String,
    exprs: Vec<&'static syn::Expr>,
    /// 선언들이 덮는 빌드 — 덮지 못하면 이 이름은 일부 빌드에만 있다.
    coverage: Coverage,
    /// `static mut` 선언이 있는가 — 초기식이 실행 시점의 값이 아니다.
    mutable: bool,
}

impl ConstDef {
    /// 선언들이 테스트가 아닌 모든 빌드를 덮는가([`Coverage::proven`]) — 덮지 못하면 나머지 빌드에서 그 이름은
    /// 다른 것이다. 조건부 선언들로만 덮을 때는 꺼진 빌드에서 그 이름을 대신하는 임포트(`alternative`)도 없어야
    /// 한다. 값이 서로 같은지는 호출자가 본다.
    fn covers_builds(&self, alternative: bool) -> bool {
        !self.mutable && (self.coverage.always || (!alternative && self.coverage.proven()))
    }
}

/// 한 이름의 선언들이 테스트가 아닌 빌드를 얼마나 덮는가.
///
/// 선언이 둘 이상이라는 것은 증명이 아니다. `#[cfg(windows)] const FILTER`와 `#[cfg(target_os = "android")]
/// const FILTER`는 linux에 없고, 그 빌드의 `FILTER`는 글롭이 들인 다른 상수일 수 있다 — 두 선언의 값이 같다고
/// 확정하면 linux의 라우트가 틀린 메서드로 나간다. 덮는다고 보는 것은 조건 없는 선언이 있거나, 조건들이 모든
/// 빌드를 나눠 가짐이 증명될 때(`cfg(X)`와 `cfg(not(X))`)뿐이다.
#[derive(Default)]
pub(super) struct Coverage {
    /// 테스트가 아닌 모든 빌드에 있는 선언이 하나라도 있는가.
    pub always: bool,
    /// 조건부 선언마다의 조건.
    conditions: Vec<String>,
}

impl Coverage {
    /// 선언 하나를 더한다. `in_all_builds`는 선언이 놓인 묶음이 테스트가 아닌 모든 빌드에 있는가고, `cfg`는
    /// 선언(과 그것을 감싼 `impl`)의 조건이다. 일부 빌드에만 있는 묶음의 선언은 그 묶음의 조건을 모르니 덮는
    /// 빌드가 없다고 본다.
    pub fn add(&mut self, in_all_builds: bool, cfg: Option<String>) {
        if !in_all_builds {
            return;
        }
        match cfg {
            None => self.always = true,
            Some(cfg) if cfg_is_always(&cfg) => self.always = true,
            Some(cfg) => self.conditions.push(cfg),
        }
    }

    /// 선언들이 테스트가 아닌 모든 빌드를 덮음이 증명되는가([`crate::cfgeval::exhaustive`]).
    pub fn proven(&self) -> bool {
        self.always
            || crate::cfgeval::exhaustive(
                self.conditions.iter().map(String::as_str),
                &[("test", false)],
            )
    }
}

/// 크레이트의 모듈 수준 함수 — ID마다 `#[cfg]`로 갈린 동명 정의를 전부 담는다.
pub(super) type CrateFns = BTreeMap<String, Vec<FnSite>>;

impl<'a> Ctx<'a> {
    /// 수확 산출물로 문맥을 만든다. 정점 범위는 그래프에 실제로 있는 ID만 담는다.
    pub fn new(parts: &'a Parts, root: PathBuf) -> Ctx<'a> {
        let ids: BTreeSet<&str> = parts.vertex_ids.iter().map(String::as_str).collect();
        let mut spans: BTreeMap<PathBuf, Vec<(std::ops::Range<usize>, String)>> = BTreeMap::new();
        for sp in &parts.spans {
            if ids.contains(sp.id.as_str()) && !sp.range.is_empty() {
                spans
                    .entry(sp.file.clone())
                    .or_default()
                    .push((sp.range.clone(), sp.id.clone()));
            }
        }
        let owners = spans
            .into_iter()
            .map(|(file, spans)| (file, OwnerIndex::new(spans)))
            .collect();
        let mut ctx = Ctx {
            parts,
            ids,
            root,
            sources: RefCell::new(BTreeMap::new()),
            owners,
            consts: BTreeMap::new(),
            macros: MacroOrigins::default(),
        };
        ctx.consts = collect_consts(parts);
        let modules = parts.tree.modules.keys();
        let modules: Vec<&str> = modules
            .filter(|module| !ctx.module_is_test(module))
            .map(String::as_str)
            .collect();
        ctx.macros = MacroOrigins::of(parts, &modules);
        ctx
    }

    /// 모듈 `module`에서 부른 매크로를 어떻게 읽을 것인가 — 이름과 그 출처를 본다([`MacroOrigins::kind`]).
    pub fn macro_kind(&self, module: &str, m: &syn::Macro) -> MacroKind {
        self.macros.kind(module, m)
    }

    /// 크레이트(루트 모듈 이름)의 테스트가 아닌 모듈 경로들이다.
    pub fn crate_modules(&self, krate: &str) -> Vec<String> {
        let prefix = format!("{krate}::");
        self.parts
            .tree
            .modules
            .keys()
            .filter(|m| (*m == krate || m.starts_with(&prefix)) && !self.module_is_test(m))
            .cloned()
            .collect()
    }

    /// 모듈과 그 조상 모듈의 `mod` 선언에 단 `#[cfg]` 조건들 — 그 모듈의 코드를 감싸는 조건이다.
    pub fn module_cfgs(&self, module: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = Some(module.to_string());
        while let Some(m) = cur {
            out.extend(self.parts.tree.modules.get(&m).and_then(|x| x.cfg.clone()));
            cur = crate::modtree::parent_of(&m);
        }
        out
    }

    /// `#[cfg(test)]` 모듈(또는 그 자손)인가 — 테스트 소스는 선언에서 뺀다.
    fn module_is_test(&self, module: &str) -> bool {
        let mut cur = Some(module.to_string());
        while let Some(m) = cur {
            let cfg = self
                .parts
                .tree
                .modules
                .get(&m)
                .and_then(|x| x.cfg.as_deref());
            if cfg.is_some_and(cfg_is_test_only) {
                return true;
            }
            cur = crate::modtree::parent_of(&m);
        }
        false
    }

    /// 크레이트의 테스트가 아닌 모듈 수준 함수 — ID는 수확과 같은 `모듈::이름`이다.
    /// `#[cfg]`로 갈린 동명 함수는 전부 남긴다 — 하나만 고르면 다른 조건의 등록을 잃는다.
    pub fn crate_fns(&self, krate: &str) -> CrateFns {
        let mut out = CrateFns::new();
        for module in self.crate_modules(krate) {
            for (file, items) in self.parts.module_items(&module) {
                for item in items {
                    let syn::Item::Fn(f) = item else { continue };
                    if is_test_item(&f.attrs) {
                        continue;
                    }
                    let id = format!("{module}::{}", f.sig.ident);
                    out.entry(id.clone()).or_default().push(FnSite {
                        id,
                        module: module.clone(),
                        file: file.clone(),
                        item: f,
                    });
                }
            }
        }
        out
    }

    /// 식 자리의 경로를 모듈 기준으로 해석한 후보들 — 크레이트 루트로 넘어가지 않는다.
    ///
    /// 식·타입 자리의 경로는 어느 에디션에서도 현재 모듈 기준이다. 루트로 넘어가면
    /// 모듈에 없는 이름이 루트의 동명 항목으로 바뀌어 틀린 핸들러·상수가 확정된다.
    /// 테스트에서만 성립하는 임포트는 뺀다. 이름공간이 다른 동명 항목(크레이트 이름과
    /// 같은 함수 등)이 함께 나올 수 있으니 호출 측이 원하는 종류로 거른다.
    fn resolve_candidates(&self, module: &str, segs: &[String]) -> Vec<String> {
        let dep = crate::modtree::DepCrates::new();
        let mut targets: Vec<String> = self
            .parts
            .tree
            .resolve_all_scoped(module, segs, &dep, None)
            .into_iter()
            .filter(|r| !r.cfg.as_deref().is_some_and(cfg_is_test_only))
            .map(|r| r.target)
            .collect();
        targets.sort();
        targets.dedup();
        targets
    }

    /// 후보 중 `keep`을 만족하는 것이 정확히 하나면 그것 — `#[cfg]` 대안이 서로 다른
    /// 대상을 가리키면 하나를 고르지 않는다(None).
    fn resolve_unique(
        &self,
        module: &str,
        segs: &[String],
        keep: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let mut hits = self
            .resolve_candidates(module, segs)
            .into_iter()
            .filter(|t| keep(t));
        match (hits.next(), hits.next()) {
            (Some(one), None) => Some(one),
            _ => None,
        }
    }

    /// 모듈 기준으로 경로가 가리키는 대상(모듈·타입·항목·외부 크레이트 정점) — 후보가
    /// 하나일 때만. 클라이언트 색인이 타입·상수 경로를 풀 때 쓴다.
    pub fn resolve_any(&self, module: &str, segs: &[String]) -> Option<String> {
        self.resolve_unique(module, segs, |_| true)
    }

    /// 모듈 기준으로 경로가 가리키는 모듈 수준 항목의 `모듈::이름` — 정점 집합은 보지
    /// 않는다. `#[cfg]`로 갈린 동명 함수는 정점 ID가 정의마다 따로라 이 이름으로
    /// [`Ctx::crate_fns`]의 표를 찾는다.
    pub fn resolve_item(&self, module: &str, segs: &[String]) -> Option<String> {
        self.resolve_unique(module, segs, |t| !self.parts.tree.modules.contains_key(t))
    }

    /// 모듈 기준으로 경로를 해석해 그래프 정점 ID를 돌려준다. 연관 함수
    /// (`Type::f`, 트레이트 impl의 `Type::<Trait>::f`)도 정점 집합에서 찾는다.
    pub fn resolve_vertex(&self, module: &str, segs: &[String]) -> Option<String> {
        // 값 자리의 경로는 모듈이 아니다 — 크레이트와 이름이 같은 함수(`app::app`)를
        // 크레이트 루트 모듈과 헷갈리지 않는다.
        let is_item = |t: &str| self.ids.contains(t) && !self.parts.tree.modules.contains_key(t);
        if let Some(id) = self.resolve_unique(module, segs, is_item) {
            return Some(id);
        }
        let (name, head) = segs.split_last()?;
        if head.is_empty() {
            return None;
        }
        let ty = self.resolve_unique(module, head, |_| true)?;
        self.assoc_vertex(&ty, name)
    }

    /// 이미 해석한 항목 ID의 그래프 정점 — ID가 정점이면 그대로, 연관 함수면 [`Ctx::assoc_vertex`]다.
    /// 경로를 다시 해석하지 않는다: 블록 안의 `use crate::other::send;`로 푼 `other::send`를 짧은 이름
    /// `send`로 다시 찾으면 모듈의 다른 `send`가 된다.
    pub fn vertex_of(&self, id: &str) -> Option<String> {
        if self.ids.contains(id) {
            return Some(id.to_string());
        }
        let (ty, name) = id.rsplit_once("::")?;
        self.assoc_vertex(ty, name)
    }

    /// 타입 `ty`의 연관 함수 `name`의 정점 — 고유 구현이면 `ty::name`, 아니면 하나뿐인 트레이트 구현의
    /// `ty::<Trait>::name`이다.
    fn assoc_vertex(&self, ty: &str, name: &str) -> Option<String> {
        let inherent = format!("{ty}::{name}");
        if self.ids.contains(inherent.as_str()) {
            return Some(inherent);
        }
        let prefix = format!("{ty}::<");
        let suffix = format!(">::{name}");
        // 접두사가 같은 ID는 사전순으로 붙어 있다 — 접두사부터 범위로 읽고 벗어나면 멈춘다.
        // 집합 전체를 훑으면 워크스페이스 경로 호출마다 O(V)라 client 스캔이 제곱으로 는다.
        let mut hits = self
            .ids
            .range::<str, _>((Bound::Included(prefix.as_str()), Bound::Unbounded))
            .take_while(|id| {
                #[cfg(test)]
                EXAMINED_IDS.with(|c| c.set(c.get() + 1));
                id.starts_with(&prefix)
            })
            .filter(|id| id.ends_with(&suffix));
        match (hits.next(), hits.next()) {
            (Some(one), None) => Some(one.to_string()),
            _ => None,
        }
    }

    /// 정점 ID가 정의마다 따로인 모듈 수준 함수(`#[cfg]`로 갈린 모듈·함수의 것)의 정점 — 테스트가 아닌 정의가
    /// 하나뿐일 때 그 정의의 정점이다. `#[cfg(test)] mod api`와 `#[cfg(not(test))] mod api`가 함께 있으면
    /// `api::h`라는 ID의 정점은 없지만, 문서가 싣는 운영 선언의 핸들러는 하나로 정해진다.
    pub fn sole_fn_vertex(&self, module: &str, segs: &[String]) -> Option<String> {
        let id = self.resolve_item(module, segs)?;
        let (owner, name) = id.rsplit_once("::")?;
        if self.module_is_test(owner) {
            return None;
        }
        let mut sites = Vec::new();
        for (file, items) in self.parts.module_items(owner) {
            for item in items {
                if let syn::Item::Fn(f) = item {
                    if f.sig.ident == name && !is_test_item(&f.attrs) {
                        sites.push((file.clone(), f.sig.ident.span()));
                    }
                }
            }
        }
        let [(file, span)] = <[(PathBuf, Span); 1]>::try_from(sites).ok()?;
        let vertex = self.owner_of(&Loc { file, span })?;
        vertex.ends_with(&format!("::{name}")).then_some(vertex)
    }

    /// 함수 정의 `site`의 그래프 정점 — 논리 이름(`모듈::이름`)이 정점이면 그것이고, `#[cfg]`로 갈린 모듈·함수라
    /// 정점 ID가 정의마다 따로면(`api::@..::h`) 그 정의의 자리를 감싸는 정점이다. 사실의 `symbol.usr`은 그래프에
    /// 실제로 있는 ID여야 한다 — 아니면 문서를 받은 쪽이 그 루트에서 도달성을 이을 수 없다.
    pub fn site_vertex(&self, site: &FnSite) -> Option<String> {
        if self.ids.contains(site.id.as_str()) {
            return Some(site.id.clone());
        }
        let loc = Loc {
            file: site.file.clone(),
            span: site.item.sig.ident.span(),
        };
        let vertex = self.owner_in(&loc, &site.module)?;
        vertex
            .ends_with(&format!("::{}", site.item.sig.ident))
            .then_some(vertex)
    }

    /// 경로가 가리키는 `&str` 상수의 리터럴 값이다. `#[cfg]`로 갈린 선언의 값이 서로
    /// 다르거나 하나라도 리터럴이 아니면 None이다 — 한쪽만 확정하면 다른 조건에서 틀린다.
    ///
    /// 그 이름이 가리킬 수 있는 것을 모두 본다. `#[cfg(windows)] const ALT` 옆 `#[cfg(not(windows))] use
    /// defaults::ALT;`의 `ALT`는 windows 밖에서 다른 크레이트의 상수다 — 상수 표에 있는 후보 하나만 고르면 그
    /// 빌드에 없는 값이 사실이 된다. 선언이 하나뿐이고 조건부인 상수도 값을 확정하지 않는다: 조건이 꺼진 빌드에서
    /// 그 이름이 무엇인지(글롭이 들인 이름일 수 있다) 증명하지 못한다. 선언이 둘이어도 조건들이 모든 빌드를
    /// 나눠 갖지 않으면(`windows`와 `target_os = "android"`) 같다. 확정하는 것은 조건 없는 선언이 있거나, 모든
    /// 빌드를 덮는 조건부 선언들([`ConstDef::covers_builds`])이 같은 리터럴이고 다른 임포트 대안이 없을 때뿐이다.
    pub fn const_str(&self, module: &str, segs: &[String]) -> Option<String> {
        let candidates: Vec<String> = self
            .resolve_candidates(module, segs)
            .into_iter()
            .filter(|t| !self.parts.tree.modules.contains_key(t))
            .collect();
        let defs: Vec<(&String, &ConstDef)> = candidates
            .iter()
            .map(|id| Some((id, self.consts.get(id)?)))
            .collect::<Option<_>>()?;
        let mut values = defs
            .iter()
            .flat_map(|(_, def)| def.exprs.iter())
            .map(|e| str_lit(e).map(|(v, _)| v));
        let first = values.next()??;
        if !values.all(|v| v.as_deref() == Some(first.as_str())) {
            return None;
        }
        let proven = !defs.iter().any(|(_, def)| def.mutable)
            && defs
                .iter()
                .any(|(id, def)| def.covers_builds(self.has_import_alternative(id)));
        proven.then_some(first)
    }

    /// 모듈 수준 항목 `id`(`모듈::이름`)의 선언이 꺼진 빌드에서 같은 이름을 대신하는 임포트가 있는가 —
    /// `#[cfg(windows)] const ALT` 옆의 `#[cfg(not(windows))] use defaults::ALT;`.
    pub fn has_import_alternative(&self, id: &str) -> bool {
        id.rsplit_once("::").is_some_and(|(module, name)| {
            self.parts
                .tree
                .modules
                .get(module)
                .is_some_and(|m| m.local_alternatives.contains_key(name))
        })
    }

    /// 값 자리의 경로가 서로 다른 항목 여럿을 가리킬 수 있는가 — `#[cfg]`로 갈린 지역 항목과 임포트 대안이다.
    /// 모듈은 값이 아니라 세지 않는다.
    pub fn is_ambiguous(&self, module: &str, segs: &[String]) -> bool {
        self.resolve_candidates(module, segs)
            .into_iter()
            .filter(|t| !self.parts.tree.modules.contains_key(t))
            .count()
            > 1
    }

    /// 경로가 가리키는 상수·static의 모든 선언의 초기식과 선언된 모듈 — 선언들이 테스트가 아닌 모든 빌드를
    /// 덮을 때만이다([`ConstDef::covers_builds`]). 값 자리의 후보가 그 항목 하나여야 한다(임포트 대안이 있으면
    /// 다른 빌드에서는 다른 항목이다). 메서드 필터 상수(`const READ: MethodFilter = MethodFilter::GET;`)를
    /// 따라갈 때 쓴다 — 초기식이 여럿이면 호출자가 모두 같은 값인지 본다.
    ///
    /// 선언이 하나인지만 보면 `#[cfg(windows)] const FILTER = GET` 옆 `#[cfg(not(windows))] static FILTER =
    /// POST`의 `const`가 유일한 선언으로 읽혀, unix에서 POST로 등록되는 라우트가 GET으로 확정됐다.
    pub fn const_exprs(
        &self,
        module: &str,
        segs: &[String],
    ) -> Option<(&[&'static syn::Expr], &str)> {
        let id = self.resolve_unique(module, segs, |t| !self.parts.tree.modules.contains_key(t))?;
        let def = self.consts.get(&id)?;
        def.covers_builds(self.has_import_alternative(&id))
            .then_some((def.exprs.as_slice(), def.module.as_str()))
    }

    /// 바이트 오프셋을 감싸는 가장 안쪽 정점 — 클로저 핸들러의 usr 근사다. 그 범위를 여러 정점이 나눠 가지면
    /// ID가 가장 앞선 것이다 — 읽은 모듈을 알면 [`Ctx::owner_in`]을 쓴다.
    pub fn owner_of(&self, loc: &Loc) -> Option<String> {
        let byte = loc.span.byte_range().start;
        let hits = self.owners.get(&loc.file)?.innermost(byte);
        hits.into_iter().min().map(str::to_string)
    }

    /// [`Ctx::owner_of`]와 같되, 그 범위를 여러 정점이 나눠 가지면 `module` 아래의 정점을 고른다. 같은 파일을
    /// 두 모듈로 실으면(`#[path = "same.rs"] mod a;`와 `mod b;`) 스캐너는 그 파일을 모듈마다 한 번씩 읽는다 —
    /// 자리만으로 고르면 `b`로 읽은 호출도 `a::read`의 것이 돼 `b::read`의 사실이 사라진다.
    pub fn owner_in(&self, loc: &Loc, module: &str) -> Option<String> {
        let byte = loc.span.byte_range().start;
        let hits = self.owners.get(&loc.file)?.innermost(byte);
        let prefix = format!("{module}::");
        let mine = hits
            .iter()
            .filter(|id| **id == module || id.starts_with(&prefix))
            .min();
        mine.or(hits.iter().min()).map(|id| id.to_string())
    }

    /// 계약의 위치(루트 기준 경로, 1 기반 줄, UTF-8 바이트 열)다.
    pub fn locate(&self, loc: &Loc) -> Option<BridgeLocation> {
        self.locate_with(loc)
    }

    /// 계약의 위치 — 열은 GRAPH-EXCHANGE가 정한 UTF-8 바이트 오프셋 + 1이다.
    /// 호출 측 사실(`wrapper.location`)이 이 열을 쓴다.
    pub fn locate_utf8(&self, loc: &Loc) -> Option<BridgeLocation> {
        self.locate_with(loc)
    }

    /// 위치를 계산한다 — 열 환산은 schema 사실과 같은 `utf8_column`이다.
    fn locate_with(&self, loc: &Loc) -> Option<BridgeLocation> {
        let start = loc.span.start();
        if start.line == 0 {
            return None;
        }
        let file = loc.file.canonicalize().unwrap_or_else(|_| loc.file.clone());
        let rel = file.strip_prefix(&self.root).ok()?;
        let mut cache = self.sources.borrow_mut();
        let text = cache
            .entry(loc.file.clone())
            .or_insert_with(|| std::fs::read_to_string(&loc.file).ok())
            .as_ref()?;
        let line_text = text.lines().nth(start.line - 1)?;
        Some(BridgeLocation {
            path: rel.to_string_lossy().replace('\\', "/"),
            line: start.line as u32,
            // proc-macro2의 열은 문자 수다 — UTF-8 바이트 열로 바꾼다.
            column: utf8_column(line_text, start.column),
            byte: loc.span.byte_range().start,
        })
    }

    /// 식의 원문 — dynamic 선언 channel의 재료다. 정화와 길이 절단은 문서를 조립할 때
    /// 모든 dynamic 선언에 한 번에 건다(리터럴 원문 경로도 같은 규칙을 받아야 한다).
    pub fn source_text(&self, file: &Path, span: Span) -> String {
        let mut cache = self.sources.borrow_mut();
        let text = cache
            .entry(file.to_path_buf())
            .or_insert_with(|| std::fs::read_to_string(file).ok());
        text.as_deref()
            .and_then(|t| t.get(span.byte_range()))
            .unwrap_or("<expression>")
            .to_string()
    }
}

/// `test` 없이는 성립할 수 없는 cfg 조건인가 — `test`·`all(test, unix)`는 그렇고
/// `not(test)`·`any(test, unix)`는 아니다.
///
/// 토큰에 `test`라는 단어가 있는지만 보면 `#[cfg(not(test))]` 운영 코드를 버리고
/// 문서의 `sourceSets.tests: "excluded"`가 거짓이 된다. 그래프의 `--exclude-tests`와
/// 같은 판정([`crate::cfgeval::Facts::test_off`])을 쓴다.
pub(super) fn cfg_is_test_only(cfg: &str) -> bool {
    crate::cfgeval::eval(cfg, &crate::cfgeval::Facts::test_off()) == Some(false)
}

/// 테스트가 아닌 모든 빌드에 있는 항목인가 — `#[cfg]`가 없거나 `not(test)`처럼 테스트 밖에서 늘 참이다.
///
/// 함수 안의 `#[cfg(unix)] const URL`은 unix가 아닌 빌드에서 바깥의 같은 이름을 가리지 않는다 — 조건을 증명하지
/// 못한 지역 선언의 값을 확정하면 다른 빌드의 요청·경로를 사실로 낸다.
pub(super) fn is_unconditional(attrs: &[syn::Attribute]) -> bool {
    crate::modtree::cfg_of(attrs).is_none_or(|cfg| cfg_is_always(&cfg))
}

/// 조건이 테스트 밖에서 늘 참인가(`not(test)`).
fn cfg_is_always(cfg: &str) -> bool {
    crate::cfgeval::eval(cfg, &crate::cfgeval::Facts::test_off()) == Some(true)
}

/// 블록이 직접 선언한 테스트가 아닌 `const`·`static` 이름마다의 선언 수와, 그 선언이 모두 무조건인가.
/// 값을 확정해도 되는 이름은 선언이 하나이고 무조건인 것뿐이다 — 선언 순서와 무관하게 먼저 센다.
pub(super) fn local_const_decls(stmts: &[syn::Stmt]) -> BTreeMap<String, (usize, bool)> {
    let mut out: BTreeMap<String, (usize, bool)> = BTreeMap::new();
    for stmt in stmts {
        let (ident, attrs) = match stmt {
            syn::Stmt::Item(syn::Item::Const(c)) => (&c.ident, &c.attrs),
            syn::Stmt::Item(syn::Item::Static(s)) => (&s.ident, &s.attrs),
            _ => continue,
        };
        if is_test_item(attrs) {
            continue;
        }
        let entry = out.entry(ident.to_string()).or_insert((0, true));
        entry.0 += 1;
        entry.1 &= is_unconditional(attrs);
    }
    out
}

/// 테스트 항목(`#[test]`·`#[tokio::test]`·`#[actix_web::test]`·테스트 전용 `#[cfg]`)인가.
pub(super) fn is_test_item(attrs: &[syn::Attribute]) -> bool {
    if crate::harvest::is_test_entry(attrs) {
        return true;
    }
    crate::modtree::cfg_of(attrs).is_some_and(|c| cfg_is_test_only(&c))
}

/// 워크스페이스의 테스트가 아닌 모듈 수준 `const`·`static` 선언 — 라우트 경로·메서드 필터 상수 해석용.
fn collect_consts(parts: &Parts) -> BTreeMap<String, ConstDef> {
    let mut out: BTreeMap<String, ConstDef> = BTreeMap::new();
    for module in parts.tree.modules.keys() {
        for (_, items, in_all_builds) in parts.module_bundles(module) {
            for item in items {
                let (ident, attrs, expr, mutable) = match item {
                    syn::Item::Const(c) => (&c.ident, &c.attrs, &*c.expr, false),
                    syn::Item::Static(s) => (
                        &s.ident,
                        &s.attrs,
                        &*s.expr,
                        !matches!(s.mutability, syn::StaticMutability::None),
                    ),
                    _ => continue,
                };
                if is_test_item(attrs) {
                    continue;
                }
                let def = out
                    .entry(format!("{module}::{ident}"))
                    .or_insert_with(|| ConstDef {
                        module: module.clone(),
                        exprs: Vec::new(),
                        coverage: Coverage::default(),
                        mutable: false,
                    });
                def.exprs.push(expr);
                def.coverage
                    .add(in_all_builds, crate::modtree::cfg_of(attrs));
                def.mutable |= mutable;
            }
        }
    }
    out
}

/// 문자열 리터럴 식이면 값과 스팬.
pub(super) fn str_lit(expr: &syn::Expr) -> Option<(String, Span)> {
    match expr {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some((s.value(), s.span())),
        syn::Expr::Paren(p) => str_lit(&p.expr),
        syn::Expr::Group(g) => str_lit(&g.expr),
        _ => None,
    }
}

/// 경로 인자 — 리터럴(또는 `&str` 상수)이면 값, 아니면 원문 스팬.
#[derive(Clone, Debug)]
pub(super) enum PathArg {
    Lit(String, Loc),
    Dyn(Loc),
}

impl PathArg {
    /// 인자의 위치.
    pub fn loc(&self) -> &Loc {
        match self {
            PathArg::Lit(_, l) | PathArg::Dyn(l) => l,
        }
    }
}

/// 경로 식을 읽는다 — 리터럴, 지역·크레이트의 `&str` 상수 경로, 그 밖은 dynamic.
///
/// 이름은 호출 지점의 어휘 스코프에서 먼저 찾는다. 함수 안의 `const P`·`let p`·매개변수가
/// 모듈의 동명 상수를 가리는데 모듈 표만 보면 가려진 값이 `dynamic: false`로 확정된다.
/// 가려졌는데 값을 모르면 dynamic이다.
pub(super) fn path_arg<V: Clone>(
    ctx: &Ctx,
    scopes: &Scopes<V>,
    module: &str,
    file: &Path,
    expr: &syn::Expr,
) -> PathArg {
    if let Some((value, span)) = str_lit(expr) {
        return PathArg::Lit(
            value,
            Loc {
                file: file.to_path_buf(),
                span,
            },
        );
    }
    let loc = Loc {
        file: file.to_path_buf(),
        span: expr.span(),
    };
    let inner = match expr {
        syn::Expr::Reference(r) => &*r.expr,
        other => other,
    };
    if let syn::Expr::Path(p) = inner {
        let segs = crate::harvest::path_segments(&p.path);
        let value = match scopes.lookup(&segs) {
            Looked::Slot(Slot::Str(v)) => Some(v.clone()),
            Looked::Slot(Slot::Alias(target)) => ctx.const_str(module, target),
            Looked::Slot(_) | Looked::Shadowed => None,
            Looked::Use(full) => ctx.const_str(module, &full),
            Looked::Free => ctx.const_str(module, &segs),
        };
        if let Some(value) = value {
            return PathArg::Lit(value, loc);
        }
    }
    PathArg::Dyn(loc)
}

/// `use`가 묶은 이름과 그 이름이 가리키는 경로.
pub type BoundName = (String, Vec<String>);

/// 이름 해석 전에 `use`로 들여온 이름을 원래 경로로 펼친다.
///
/// 모듈 트리의 import 표는 워크스페이스 안만 해석하므로 외부 크레이트(axum·
/// actix_web) 경로는 모듈의 `use` 선언을 직접 읽는다. 글롭은 접두사로 남긴다.
/// 테스트 전용 `use`는 읽지 않고, `#[cfg]`로 갈린 같은 이름이 서로 다른 경로를
/// 가리키면 그 이름은 어느 쪽으로도 펼치지 않는다(None) — 마지막 선언을 고르면
/// 다른 조건의 API를 확정한다.
#[derive(Clone, Default, Debug)]
pub(super) struct Imports {
    names: BTreeMap<String, Option<Vec<String>>>,
    globs: Vec<Vec<String>>,
}

/// 서로 다른 경로로 갈린 이름을 펼친 자리에 두는 세그먼트 — 식별자가 될 수 없어
/// 어떤 API·정점과도 맞지 않는다.
pub(super) const AMBIGUOUS_IMPORT: &str = "<ambiguous import>";

/// 감싸는 조건(`enclosing`) 아래에서 `#[cfg]`가 붙은 선언이 어떤 빌드에 있는가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Presence {
    /// 감싸는 코드가 있는 모든 (테스트가 아닌) 빌드에 있다.
    Always,
    /// 감싸는 코드가 있는 어느 빌드에도 없다 — 테스트 전용이거나 감싸는 조건과 함께 성립하지 않는다.
    Never,
    /// 일부 빌드에만 있다.
    Sometimes,
}

/// 선언의 `#[cfg]`를 감싸는 조건들과 견준다.
///
/// 선언의 조건만 보면 `#[cfg(not(windows))] fn f() { #[cfg(windows)] use crate::send; .. }`의 `use`가 "어떤
/// 빌드에는 있는" 선언으로 읽힌다 — 함수와 함께 있는 빌드는 없다. 모순은 글자로 보이는 것만 본다
/// ([`crate::modtree::cfg_contradicts`]): 놓친 모순은 [`Presence::Sometimes`]로 남아 값을 확정하지 않는 쪽이다.
pub(super) fn presence(attrs: &[syn::Attribute], enclosing: &[String]) -> Presence {
    if is_test_item(attrs) {
        return Presence::Never;
    }
    let Some(own) = crate::modtree::cfg_of(attrs) else {
        return Presence::Always;
    };
    if crate::cfgeval::eval(&own, &crate::cfgeval::Facts::test_off()) == Some(true) {
        return Presence::Always;
    }
    let with = |extra: &str| {
        crate::modtree::cfg_contradicts(
            enclosing
                .iter()
                .map(String::as_str)
                .chain(std::iter::once(extra)),
        )
    };
    if with(&own) {
        Presence::Never
    } else if with(&format!("not ({own})")) {
        // 감싸는 조건이 이 조건을 이미 요구한다.
        Presence::Always
    } else {
        Presence::Sometimes
    }
}

impl Imports {
    /// 모듈 아이템(여러 파일일 수 있다)의 `use` 선언을 모은다.
    pub fn of(groups: &[(PathBuf, &'static [syn::Item])]) -> Imports {
        let mut out = Imports::default();
        for (_, items) in groups {
            for item in *items {
                if let syn::Item::Use(u) = item {
                    out.add(u);
                }
            }
        }
        out
    }

    /// `use` 선언 하나를 더한다 — 테스트 전용이면 건너뛴다.
    pub fn add(&mut self, u: &syn::ItemUse) {
        if !is_test_item(&u.attrs) {
            self.collect(&u.tree, &mut Vec::new());
        }
    }

    /// 일부 빌드에만 있는 `use` 선언 — 묶는 이름을 갈린 이름으로 둔다. 그 빌드에서는 임포트한 항목이고 나머지
    /// 빌드에서는 바깥의 같은 이름이라, 어느 경로로도 펼치지 않는다.
    pub fn add_conditional(&mut self, u: &syn::ItemUse) {
        let mut bound = Imports::default();
        bound.collect(&u.tree, &mut Vec::new());
        for name in bound.names.into_keys() {
            self.names.insert(name, None);
        }
    }

    /// `use` 선언 하나가 묶는 (이름, 경로) 목록과 글롭 접두사 목록.
    pub fn bound_by(u: &syn::ItemUse) -> (Vec<BoundName>, Vec<Vec<String>>) {
        let mut bound = Imports::default();
        bound.collect(&u.tree, &mut Vec::new());
        let names = bound.names.into_iter();
        (
            names
                .filter_map(|(name, full)| Some((name, full?)))
                .collect(),
            bound.globs,
        )
    }

    fn bind(&mut self, local: String, full: Vec<String>) {
        match self.names.get_mut(&local) {
            Some(Some(prev)) if *prev == full => {}
            Some(slot) => *slot = None,
            None => {
                self.names.insert(local, Some(full));
            }
        }
    }

    fn collect(&mut self, tree: &syn::UseTree, prefix: &mut Vec<String>) {
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.collect(&p.tree, prefix);
                prefix.pop();
            }
            syn::UseTree::Name(n) => {
                let name = n.ident.to_string();
                let mut full = prefix.clone();
                if name != "self" {
                    full.push(name.clone());
                }
                let local = if name == "self" {
                    prefix.last().cloned().unwrap_or_default()
                } else {
                    name
                };
                self.bind(local, full);
            }
            syn::UseTree::Rename(r) => {
                let mut full = prefix.clone();
                if r.ident != "self" {
                    full.push(r.ident.to_string());
                }
                // `use T as _;`는 이름을 묶지 않는다.
                if r.rename != "_" {
                    self.bind(r.rename.to_string(), full);
                }
            }
            syn::UseTree::Glob(_) => self.globs.push(prefix.clone()),
            syn::UseTree::Group(g) => {
                for t in &g.items {
                    self.collect(t, prefix);
                }
            }
        }
    }

    /// 이름이 이 표에 묶였는가 — 바깥 Some은 묶임, 안쪽 None은 갈린 이름이다.
    pub fn binding(&self, name: &str) -> Option<Option<&[String]>> {
        self.names.get(name).map(|b| b.as_deref())
    }

    /// 경로의 첫 세그먼트를 `use` 원래 경로로 펼친다. `::a::b` 선행 콜론은 없다고 본다.
    pub fn expand(&self, segs: &[String]) -> Vec<String> {
        let Some((first, rest)) = segs.split_first() else {
            return Vec::new();
        };
        match self.names.get(first) {
            Some(Some(full)) => full.iter().chain(rest.iter()).cloned().collect(),
            Some(None) => std::iter::once(AMBIGUOUS_IMPORT.to_string())
                .chain(rest.iter().cloned())
                .collect(),
            None => segs.to_vec(),
        }
    }

    /// 단일 이름이 `krate`로 시작하는 글롭에서 왔을 수 있는가.
    pub fn globbed_from(&self, krate: &str) -> bool {
        self.globs
            .iter()
            .any(|g| g.first().is_some_and(|f| f == krate))
    }
}

/// 펼친 경로가 `tail`로 끝나는가.
fn ends_with(full: &[String], tail: &[&str]) -> bool {
    full.len() >= tail.len()
        && full[full.len() - tail.len()..]
            .iter()
            .zip(tail)
            .all(|(a, b)| a == b)
}

/// 크레이트 루트 모듈 이름 `krate`의 외부 API 경로인가 — 펼친 경로가 그 크레이트로
/// 시작하고 `tail`로 끝나거나, 한 세그먼트 이름이 그 크레이트 글롭에서 왔다.
pub(super) fn is_api(imports: &Imports, segs: &[String], krate: &str, tail: &[&str]) -> bool {
    let full = imports.expand(segs);
    if !ends_with(&full, tail) {
        return false;
    }
    if full.first().is_some_and(|f| f == krate) {
        return true;
    }
    // 글롭으로 들여온 이름(`use axum::routing::*;` 뒤 `get`)은 펼쳐지지 않는다.
    full.len() == tail.len() && imports.globbed_from(krate)
}

/// [`is_api`]와 같되 호출 지점의 어휘 스코프를 먼저 본다 — 지역 변수·매개변수·지역
/// 항목이 가린 이름은 API가 아니고, 블록 안의 `use`는 모듈의 `use`보다 먼저다.
pub(super) fn is_api_in<V: Clone>(
    scopes: &Scopes<V>,
    imports: &Imports,
    segs: &[String],
    krate: &str,
    tail: &[&str],
) -> bool {
    match scopes.lookup(segs) {
        Looked::Slot(_) | Looked::Shadowed => false,
        // 지역 `use`가 모듈의 별칭(`use axum::routing as r;`)에서 시작할 수 있다.
        Looked::Use(full) => {
            let full = imports.expand(&full);
            ends_with(&full, tail) && full.first().is_some_and(|f| f == krate)
        }
        Looked::Free => {
            is_api(imports, segs, krate, tail)
                || (segs.len() == tail.len()
                    && ends_with(segs, tail)
                    && imports.binding(&segs[0]).is_none()
                    && scopes.globbed_from(krate))
        }
    }
}

/// 템플릿을 스코프 원소로 쓸 수 있게 렌더링한다(접두사는 끝 `/`를 뗀다).
pub(super) fn prefix_template(segs: &[Seg]) -> Option<String> {
    if segs.iter().any(|s| matches!(s, Seg::CatchAll)) {
        return None;
    }
    let t = render(segs);
    if t == "/" {
        return Some(t);
    }
    let trimmed = t.trim_end_matches('/');
    Some(if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    })
}

/// `x`·`mut x`·`x: T` 패턴의 이름.
pub(super) fn pat_ident(p: &syn::Pat) -> Option<String> {
    match p {
        syn::Pat::Ident(i) if i.subpat.is_none() => Some(i.ident.to_string()),
        syn::Pat::Type(t) => pat_ident(&t.pat),
        _ => None,
    }
}

/// 해석 전 핸들러 식.
#[derive(Clone, Debug)]
pub(super) enum HandlerRef {
    Path { module: String, segs: Vec<String> },
    Closure(Loc, String),
    Unknown,
}

impl HandlerRef {
    /// 정점 ID로 해석한다 — 못 하면 Unknown(usr 없음).
    pub fn resolve(&self, ctx: &Ctx) -> Handler {
        match self {
            HandlerRef::Path { module, segs } => {
                let vertex = ctx
                    .resolve_vertex(module, segs)
                    .or_else(|| ctx.sole_fn_vertex(module, segs));
                match vertex {
                    Some(id) => Handler::Usr(id),
                    None => Handler::Unknown,
                }
            }
            HandlerRef::Closure(l, module) => Handler::Closure(l.clone(), module.clone()),
            HandlerRef::Unknown => Handler::Unknown,
        }
    }
}

/// 핸들러 식 — 경로, `h.layer(..)`·`h.with_state(..)`의 수신자, 클로저.
///
/// 경로의 첫 이름은 호출 지점의 어휘 스코프에서 먼저 찾는다. `let h = actual;`은
/// 별칭으로 따라가고, 값을 모르는 지역 이름(매개변수·클로저 인자·지역 fn)은
/// Unknown이다 — 모듈의 동명 함수로 바꾸면 틀린 정점에 SQL·호출이 이어진다.
pub(super) fn handler_ref<V: Clone>(
    scopes: &Scopes<V>,
    module: &str,
    file: &Path,
    e: &syn::Expr,
) -> HandlerRef {
    match e {
        syn::Expr::Path(p) => {
            let segs = crate::harvest::path_segments(&p.path);
            let segs = match scopes.lookup(&segs) {
                Looked::Slot(Slot::Alias(target)) => target.clone(),
                Looked::Slot(_) | Looked::Shadowed => return HandlerRef::Unknown,
                Looked::Use(full) => full,
                Looked::Free => segs,
            };
            HandlerRef::Path {
                module: module.to_string(),
                segs,
            }
        }
        syn::Expr::MethodCall(m) => handler_ref(scopes, module, file, &m.receiver),
        syn::Expr::Paren(p) => handler_ref(scopes, module, file, &p.expr),
        syn::Expr::Group(g) => handler_ref(scopes, module, file, &g.expr),
        syn::Expr::Reference(r) => handler_ref(scopes, module, file, &r.expr),
        syn::Expr::Closure(c) => HandlerRef::Closure(
            Loc {
                file: file.to_path_buf(),
                span: c.span(),
            },
            module.to_string(),
        ),
        _ => HandlerRef::Unknown,
    }
}

/// 결합된 경로 — 리터럴, 알 수 없는 앞부분 뒤의 리터럴(base), 템플릿 불가.
#[derive(Clone, Debug)]
pub(super) enum JPath {
    Lit(String),
    Base(String),
    Dyn(Loc),
}

impl JPath {
    /// 경로 인자에서 만든다.
    pub fn of(p: &PathArg) -> JPath {
        match p {
            PathArg::Lit(s, _) => JPath::Lit(s.clone()),
            PathArg::Dyn(l) => JPath::Dyn(l.clone()),
        }
    }

    /// 접두사(self)에 안쪽 경로를 `glue`로 잇는다. 알 수 없는 조각이 맨 앞이면
    /// 나머지를 base로, 가운데면 템플릿을 포기한다(dynamic, 위치는 `loc`).
    pub fn join(&self, inner: &JPath, glue: impl Fn(&str, &str) -> String, loc: &Loc) -> JPath {
        match (self, inner) {
            (JPath::Lit(p), JPath::Lit(q)) => JPath::Lit(glue(p, q)),
            (JPath::Base(p), JPath::Lit(q)) => JPath::Base(glue(p, q)),
            (JPath::Dyn(_), JPath::Lit(q)) => JPath::Base(q.clone()),
            (JPath::Dyn(l), _) | (_, JPath::Dyn(l)) => JPath::Dyn(l.clone()),
            (JPath::Lit(_) | JPath::Base(_), JPath::Base(_)) => JPath::Dyn(loc.clone()),
        }
    }
}

/// 추출기가 평가하지 않는 자리(impl·trait 메서드 본문)의 라우터 생성 호출 위치.
///
/// 추출기는 모듈 수준 함수만 평가한다. 메서드 안에서 `Router::new()`·`App::new()`로
/// 라우터를 만들면 그 선언을 놓치므로, 조용히 0건이 되지 않게 위치를 센다.
pub(super) fn unevaluated_constructors(
    ctx: &Ctx,
    krate: &str,
    api_crate: &str,
    tail: &[&str],
) -> Vec<Loc> {
    struct Finder<'b> {
        imports: &'b Imports,
        api_crate: &'b str,
        tail: &'b [&'b str],
        file: &'b Path,
        out: Vec<Loc>,
    }
    impl syn::visit::Visit<'_> for Finder<'_> {
        fn visit_expr_call(&mut self, c: &syn::ExprCall) {
            if let syn::Expr::Path(p) = &*c.func {
                let segs = crate::harvest::path_segments(&p.path);
                if is_api(self.imports, &segs, self.api_crate, self.tail) {
                    self.out.push(Loc {
                        file: self.file.to_path_buf(),
                        span: c.span(),
                    });
                }
            }
            syn::visit::visit_expr_call(self, c);
        }
    }
    let mut out = Vec::new();
    for module in ctx.crate_modules(krate) {
        let groups = ctx.parts.module_items(&module);
        let imports = Imports::of(&groups);
        for (file, items) in &groups {
            let mut f = Finder {
                imports: &imports,
                api_crate,
                tail,
                file,
                out: Vec::new(),
            };
            for item in *items {
                match item {
                    syn::Item::Impl(i) if !is_test_item(&i.attrs) => {
                        syn::visit::Visit::visit_item_impl(&mut f, i)
                    }
                    syn::Item::Trait(t) if !is_test_item(&t.attrs) => {
                        syn::visit::Visit::visit_item_trait(&mut f, t)
                    }
                    _ => {}
                }
            }
            out.extend(f.out);
        }
    }
    out
}

/// order group 문자열 — 계약의 256자 상한을 넘으면 앞부분과 지문으로 줄인다.
pub(super) fn order_group(prefix: &str, id: &str) -> String {
    let full = format!("{prefix}{id}");
    if full.encode_utf16().count() <= 256 {
        return full;
    }
    let mut h = 0xcbf29ce484222325u64;
    for b in full.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
    }
    // `#` + 16자리 지문을 뺀 나머지를 UTF-16 단위로 채운다(BMP 밖 글자는 2단위).
    let head = take_utf16(&full, 256 - 17);
    format!("{}#{h:016x}", head.trim_end())
}

/// 앞에서부터 UTF-16 코드 단위 `budget` 이하가 되도록 자른다 — 소비자의 길이 상한은
/// UTF-16 기준이라 문자 수로 자르면 BMP 밖 글자에서 넘친다.
pub(super) fn take_utf16(text: &str, budget: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|c| {
            used += c.len_utf16();
            used <= budget
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_groups_and_texts_fit_utf16_budgets() {
        let id = "\u{10300}".repeat(300);
        let g = order_group("actix:", &id);
        assert!(
            g.encode_utf16().count() <= 256,
            "{}",
            g.encode_utf16().count()
        );
        assert_eq!(order_group("actix:", "a::b"), "actix:a::b");
        assert_eq!(take_utf16("a\u{10300}b", 2), "a");
    }

    /// 범위 색인은 모든 범위를 훑던 예전 판정(가장 짧은 범위, 같으면 앞선 ID)과 같은 정점을 고르고, 조회 하나가
    /// 살피는 범위는 중첩 깊이에 묶인다 — 형제 정점이 아무리 많아도 늘지 않는다.
    #[test]
    fn owner_index_matches_the_linear_scan_without_scanning_siblings() {
        // 모듈 하나(0..40_010) 안에 형제 함수 2,000개(각 20바이트, 그 안에 중첩 함수 하나)와 같은 범위를 나눠
        // 가진 두 정점.
        let mut spans = vec![(0..40_010, "m".to_string())];
        for i in 0..2_000usize {
            let start = i * 20;
            spans.push((start..start + 18, format!("m::f{i}")));
            spans.push((start + 5..start + 10, format!("m::f{i}::inner")));
        }
        spans.push((40_000..40_008, "b::read".to_string()));
        spans.push((40_000..40_008, "a::read".to_string()));
        let linear = |byte: usize| {
            spans
                .iter()
                .filter(|(r, _)| r.start <= byte && byte < r.end)
                .min_by(|(ra, ia), (rb, ib)| (ra.len(), ia).cmp(&(rb.len(), ib)))
                .map(|(_, id)| id.as_str())
        };
        let index = OwnerIndex::new(spans.clone());
        let before = EXAMINED_SPANS.with(std::cell::Cell::get);
        let probes: Vec<usize> = (0..40_020).step_by(3).collect();
        for &byte in &probes {
            assert_eq!(
                index.innermost(byte).into_iter().min(),
                linear(byte),
                "{byte}"
            );
        }
        let examined = EXAMINED_SPANS.with(std::cell::Cell::get) - before;
        assert!(
            examined <= probes.len() * 3,
            "{examined} spans examined for {} lookups",
            probes.len()
        );
        assert_eq!(index.innermost(40_003), ["b::read", "a::read"]);
        assert!(index.innermost(50_000).is_empty());
    }

    /// 의존 없는 임시 크레이트 `app`(lib.rs 하나) — 자기 `[workspace]`라 바깥 워크스페이스에
    /// 끌려 들어가지 않는다.
    fn temp_app(tag: &str, lib_rs: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rustograph-common-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/lib.rs"), lib_rs).unwrap();
        dir
    }

    /// `resolve_vertex`가 받는 경로 세그먼트 목록.
    fn owned_segments(path: &[&str]) -> Vec<String> {
        path.iter().map(|s| s.to_string()).collect()
    }

    /// 트레이트 impl 메서드 조회는 그 타입 접두사의 정점 ID만 본다 — 정점 집합 전체를 훑으면
    /// 워크스페이스 경로 호출(열거형 variant 생성 등)마다 O(V)라 client 스캔이 제곱으로
    /// 늘었다. 후보가 하나면 그 ID, 둘이면 모호해 None, 접두사만 닮은 `T2`는 후보가 아니다.
    #[test]
    fn trait_method_lookup_reads_only_the_type_prefix() {
        let mut src = String::from(
            "pub trait Tr { fn f(); fn g(); }\n\
             pub trait Tr2 { fn g(); }\n\
             pub struct T;\n\
             impl Tr for T { fn f() {} fn g() {} }\n\
             impl Tr2 for T { fn g() {} }\n\
             pub struct T2;\n\
             impl Tr for T2 { fn f() {} fn g() {} }\n\
             pub enum E { V(u8) }\n",
        );
        for i in 0..200 {
            src.push_str(&format!("pub fn f{i}() {{}}\n"));
        }
        let dir = temp_app("lookup", &src);
        let meta = crate::cargo_meta::load(&dir).unwrap();
        let parts = crate::source::harvest_parts(&dir, &meta, false).unwrap();
        let ctx = Ctx::new(&parts, dir.canonicalize().unwrap());
        let before = examined_ids();
        let found = ctx.resolve_vertex("app", &owned_segments(&["T", "f"]));
        assert_eq!(found.as_deref(), Some("app::T::<Tr>::f"));
        // `app::T::<`로 시작하는 정점 셋(Tr::f·Tr::g·Tr2::g)과 범위를 끝내는 다음 ID 하나.
        let examined = examined_ids() - before;
        assert!(examined <= 4, "{examined} ids examined for 3 candidates");
        assert_eq!(
            ctx.resolve_vertex("app", &owned_segments(&["T", "g"])),
            None
        );
        let found = ctx.resolve_vertex("app", &owned_segments(&["T2", "g"]));
        assert_eq!(found.as_deref(), Some("app::T2::<Tr>::g"));
        let before = examined_ids();
        assert_eq!(
            ctx.resolve_vertex("app", &owned_segments(&["E", "V"])),
            None
        );
        let examined = examined_ids() - before;
        assert!(examined <= 1, "{examined} ids examined for no candidate");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// client 스캔은 함수·연관 함수 래퍼 선언이 없으면 워크스페이스 경로 호출의 정점을
    /// 찾지 않는다 — 찾은 정점은 래퍼 표 조회에만 쓰여 버려졌다. 선언이 있으면 찾는다(대조군).
    #[test]
    fn client_scan_skips_vertex_lookup_without_function_wrappers() {
        use crate::source::routes::client::{client_routes, ClientOptions};
        let src = "pub enum E { V(u32) }\n\
                   pub struct Api;\n\
                   impl Api { pub fn call(&self, path: &str) {} }\n\
                   pub fn go(api: &Api) { let _ = E::V(1); let _ = E::V(2); api.call(\"/a\"); }\n";
        let dir = temp_app("wrappers", src);
        let before = examined_ids();
        client_routes(&dir, "test", &ClientOptions::default()).unwrap();
        assert_eq!(examined_ids() - before, 0);
        let wrappers = crate::source::routes::wrappers::parse(
            r#"{"format":"http-wrappers","version":1,"wrappers":[{"language":"rust","kind":"function","owner":"app::Api","name":"call","pathArg":{"index":0},"defaultMethod":"GET","pathAnchor":"root"}]}"#,
        )
        .unwrap();
        let opts = ClientOptions {
            wrappers,
            service: None,
        };
        let before = examined_ids();
        let doc = client_routes(&dir, "test", &opts).unwrap();
        assert!(examined_ids() - before > 0);
        assert_eq!(doc.facts.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
