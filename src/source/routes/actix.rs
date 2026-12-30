//! actix-web 4 라우트 선언 추출.
//!
//! 규칙과 근거(actix-web 4.15.0·actix-router 0.5.4·actix-web-codegen 4.4.0 소스
//! 줄 번호)는 docs/HTTP-ROUTES.md에 있다. 요약:
//!
//! - App·Scope 라우터는 서비스를 등록 순서대로 시도하고 첫 매치가 이긴다(정렬
//!   없음, app_service.rs:302-311·router.rs:54-58) → `dispatch: "registration-order"`.
//!   리소스 하나가 등록 하나(`order.index`)이고 App마다 group 하나다.
//! - `#[get]` 매크로·`App::route`·`Scope::route`는 method 가드를 리소스 수준에
//!   붙여(route.rs:456-463, app.rs:227-233) method가 안 맞으면 다음 리소스로
//!   넘어간다. `web::resource().route(web::get())`은 라우트 수준이라 405다.
//! - 스코프는 접두사를 소비하고 안쪽은 나머지로 정확 매치한다 — 결합은 문자열
//!   연결과 같다(resource.rs:503-519 `join`, introspection.rs:576-594).
//! - 끝 슬래시는 엄격하고 App·Scope의 `NormalizePath` 미들웨어가 바꾼다.

use super::common::{
    handler_ref, is_api, is_api_in, order_group, pat_ident, path_arg, prefix_template, str_lit,
    unevaluated_constructors, Anchor, CrateFns, Ctx, Decl, DeclPath, FnSite, Handler, HandlerRef,
    Imports, JPath, Loc, Output, PathArg, ScopeSpec, Trailing,
};
use super::flow::{self, Flow, Region};
use super::macros::MacroKind;
use super::pattern::parse_actix;
use super::scope::{Looked, Scopes, Slot};
use super::template::{render, Seg};
use crate::harvest::path_segments;
use proc_macro2::Span;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::Visit;

/// method 매크로 이름과 동사(actix-web-codegen route.rs:94-104).
const METHOD_MACROS: &[(&str, &str)] = &[
    ("get", "GET"),
    ("post", "POST"),
    ("put", "PUT"),
    ("delete", "DELETE"),
    ("head", "HEAD"),
    ("connect", "CONNECT"),
    ("options", "OPTIONS"),
    ("trace", "TRACE"),
    ("patch", "PATCH"),
];

/// isthmus가 받는 동사(CONNECT·사용자 동사는 http 도메인에 없다).
const HTTP_METHODS: &[&str] = &[
    "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "TRACE",
];

/// 한 번의 추출이 펴는 서비스 항목 수의 상한 — 같은 스코프를 여러 번 등록하는 함수
/// 사슬은 선언이 지수로 는다.
const MAX_EMIT_VISITS: usize = 100_000;

/// 한 크레이트의 actix-web 라우트를 추출한다.
pub(super) fn extract(ctx: &Ctx, krate: &str, out: &mut Output) {
    let fns = ctx.crate_fns(krate);
    let mut ev = Eval {
        ctx,
        fns: &fns,
        imports: BTreeMap::new(),
        macros: BTreeMap::new(),
        registered: BTreeSet::new(),
        memo: BTreeMap::new(),
        stack: Vec::new(),
        out_gaps: Vec::new(),
        cur: Cur::default(),
        scopes: Scopes::default(),
        returns: Vec::new(),
        accs: Vec::new(),
        regions: Vec::new(),
        next_region: 0,
        join: None,
        reads: Vec::new(),
        arm_reads: Vec::new(),
    };
    for site in fns.values().flatten() {
        let regs = ev.macro_regs(site);
        if !regs.is_empty() {
            ev.macros.entry(site.id.clone()).or_default().extend(regs);
        }
    }
    // 모든 함수를 구문 순서대로 걷는다 — `App::new()`마다 누적기 하나가 생기고, 그 App에
    // 닿는 등록은 변수 이름이 아니라 그 누적기에 쌓인다.
    for id in fns.keys() {
        let _ = ev.eval_fn(id);
    }
    let mut roots: Vec<&Acc> = ev
        .accs
        .iter()
        .filter(|a| a.app.is_some() && !a.instantiated && !a.superseded)
        .collect();
    roots.sort_by(|a, b| a.app.cmp(&b.app));
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    let mut apps: Vec<(String, &Acc)> = Vec::new();
    for acc in roots {
        let Some((fn_id, _, _)) = &acc.app else {
            continue;
        };
        let n = seen.entry(fn_id.as_str()).or_insert(0);
        *n += 1;
        let id = if *n > 1 {
            format!("{fn_id}#{n}")
        } else {
            fn_id.clone()
        };
        apps.push((order_group("actix:", &id), acc));
    }
    let mut gaps = std::mem::take(&mut ev.out_gaps);
    gaps.sort();
    gaps.dedup();
    out.gaps.extend(gaps);
    for loc in unevaluated_constructors(ctx, krate, "actix_web", &["App", "new"]) {
        let at = ctx
            .locate(&loc)
            .map(|l| format!("{}:{}", l.path, l.line))
            .unwrap_or_default();
        out.gap(
            "route-coverage:",
            format!("an App built inside a method at {at} is not evaluated; its routes are not extracted"),
        );
    }
    let macros = &ev.macros;
    let mut emit = Emit {
        ctx,
        out,
        macros,
        bases: Vec::new(),
        visits: 0,
        capped: false,
    };
    for (group, app) in &apps {
        let mut index = 0u64;
        emit.services(
            &app.services,
            &JPath::Lit(String::new()),
            &Guard::default(),
            app.normalize,
            Some((group.as_str(), &mut index)),
        );
        for loc in &app.defaults {
            emit.out.gap(
                "route-coverage:",
                format!(
                    "an App default service at {} receives requests that no route matches",
                    emit.at(loc)
                ),
            );
        }
    }
    if emit.capped {
        emit.out.gap(
            "route-template-expansion-capped:",
            format!(
                "service expansion stopped after {MAX_EMIT_VISITS} registrations; scopes registered repeatedly multiply their routes, so the remaining routes are not extracted"
            ),
        );
    }
    // 어느 App에도 등록되지 않은 매크로 핸들러 — 어디에 붙는지 모른다.
    let unregistered: Vec<(String, Vec<MacroReg>)> = macros
        .iter()
        .filter(|(id, _)| !ev.registered.contains(*id))
        .map(|(id, regs)| (id.clone(), regs.clone()))
        .collect();
    for (_, regs) in &unregistered {
        for reg in regs {
            emit.resource_decls(
                std::slice::from_ref(&reg.path),
                &reg.loc,
                &Guard {
                    methods: reg.methods.clone(),
                    narrowed: reg.narrowed,
                },
                &[RouteVal::any(HandlerRef::Unknown)],
                &JPath::Dyn(reg.loc.clone()),
                Normalize::None,
                None,
                reg.usr.clone().map(Handler::Usr),
            );
        }
    }
    emit.finish_bases();
}

/// 수신자 App을 값으로 받아 돌려주는 빌더 메서드(actix-web `App`의 `self` 메서드) — 이 메서드의 수신자 이름은
/// 옮겨 간 이름이다([`Flow::consumes`]).
const APP_BUILDERS: &[&str] = &[
    "app_data",
    "configure",
    "data",
    "data_factory",
    "default_service",
    "external_resource",
    "route",
    "service",
    "wrap",
    "wrap_fn",
];

/// `NormalizePath` 모드(normalize.rs:44-50, 174-228).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Normalize {
    #[default]
    None,
    Trim,
    Always,
    MergeOnly,
    Unknown,
}

/// 가드 요약 — method 제한(None = 모두)과 그 밖의 조건(narrowed).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Guard {
    methods: Option<BTreeSet<String>>,
    narrowed: bool,
}

impl Guard {
    /// 두 가드를 모두 통과해야 한다(교집합).
    fn and(&self, o: &Guard) -> Guard {
        let methods = match (&self.methods, &o.methods) {
            (None, m) | (m, None) => m.clone(),
            (Some(a), Some(b)) => Some(a.intersection(b).cloned().collect()),
        };
        Guard {
            methods,
            narrowed: self.narrowed || o.narrowed,
        }
    }

    /// method를 읽지 못한 가드.
    fn narrowed() -> Guard {
        Guard {
            methods: None,
            narrowed: true,
        }
    }
}

/// 매크로 등록 하나(`#[get("/x")]` 하나 = 리소스 하나).
#[derive(Clone, Debug)]
struct MacroReg {
    path: PathArg,
    loc: Loc,
    methods: Option<BTreeSet<String>>,
    narrowed: bool,
    /// 이 매크로가 붙은 함수 정의의 그래프 정점([`Ctx::site_vertex`]). 표의 키는 논리 이름(`모듈::이름`)이라
    /// `#[cfg]`로 갈린 모듈·함수에서는 정점 ID(`api::@..::h`)와 다르다 — 논리 이름을 `symbol.usr`로 내면
    /// `reach --roots-from`이 그 루트를 찾지 못한다. 정점을 찾지 못하면 usr 없이 낸다.
    usr: Option<String>,
}

/// 라우트 하나 — 라우트 수준 가드와 핸들러.
#[derive(Clone, Debug)]
struct RouteVal {
    guard: Guard,
    handler: HandlerRef,
}

impl RouteVal {
    fn any(handler: HandlerRef) -> RouteVal {
        RouteVal {
            guard: Guard::default(),
            handler,
        }
    }
}

/// 리소스 — 경로(여러 개일 수 있다), 리소스 수준 가드, 라우트들.
#[derive(Clone, Debug)]
struct ResourceVal {
    paths: Vec<PathArg>,
    loc: Loc,
    guard: Guard,
    routes: Vec<RouteVal>,
}

/// 스코프 — 접두사, 가드, 안쪽 서비스, 정규화, 기본 서비스.
///
/// 안쪽 서비스는 `Rc`로 공유한다 — 같은 스코프를 두 번 등록하는 함수 사슬에서 값을
/// 깊은 복사하면 크기가 지수로 는다.
#[derive(Clone, Debug)]
struct ScopeVal {
    prefix: PathArg,
    guard: Guard,
    services: Vec<Rc<Svc>>,
    normalize: Option<Normalize>,
    defaults: Vec<Loc>,
}

/// 등록된 서비스 하나.
#[derive(Clone, Debug)]
enum Svc {
    Resource(ResourceVal),
    Scope(ScopeVal),
    Macro(String),
    Files { prefix: PathArg },
    Unknown { loc: Loc, what: String },
}

/// 등록 누적기 — `App` 하나 또는 `configure`가 채우는 `ServiceConfig` 하나.
///
/// App을 지역 변수 이름으로 따라가면 `let b = a.route(..)`처럼 옮겨 간 App의 과거 상태가
/// 서버 하나로 더 나오고, 같은 이름을 다시 쓴 두 App은 하나만 남는다. 등록은 생성자
/// 위치로 만든 누적기에 쌓고 값은 그 누적기를 가리키는 손잡이만 든다.
#[derive(Debug, Default)]
struct Acc {
    services: Vec<Rc<Svc>>,
    defaults: Vec<Loc>,
    normalize: Normalize,
    /// App이면 (만든 함수, 파일, 생성자의 바이트 위치) — order group 이름의 재료다.
    app: Option<(String, PathBuf, usize)>,
    /// 만들어질 때 열려 있던 조건 영역 — 그 뒤에 열린 영역 안의 등록만 조건부다.
    regions: Vec<u32>,
    /// 이미 한계 항목을 넣은 조건 영역.
    marked: BTreeSet<u32>,
    /// 팩토리 함수가 돌려준 App이고 호출 지점이 복사해 갔다 — 따로 내지 않는다.
    instantiated: bool,
    /// 합류점에서 합친 App으로 이어졌다 — 그 App이 등록을 모두 가져갔으니 따로 내지 않는다. 팩토리 복사와 달리
    /// 되돌릴 수 있다: 다른 가지가 이 누적기를 그대로 들고 있다가 뒤에서 다시 쓰면([`Eval::revive`]) 살아 있는
    /// App이다. 한번 붙인 표시를 그대로 두면, 안쪽 식이 소비한 누적기를 바깥 합류점이 결과로 다시 고를 때
    /// 함수의 App이 하나도 남지 않는다.
    superseded: bool,
    /// 가지마다 다른 App을 합친 누적기면 든 등록의 ID(`Rc` 주소) — 같은 등록을 두 번 싣지 않는 색인이다.
    /// 합친 누적기에만 있고, 그 뒤의 등록은 [`Acc::push`]가 함께 올린다.
    ids: Option<HashSet<*const Svc>>,
    /// 합친 누적기면 여기로 이어진 누적기들(그것들로 이어진 것까지) — 어느 가지의 값이 이 누적기면 그 가지에서
    /// 이 App들은 이리로 흘러온 것이다([`Eval::used_apart`]).
    absorbed: BTreeSet<usize>,
}

impl Acc {
    /// 등록 하나를 잇는다 — 합친 누적기면 색인에도 올린다.
    fn push(&mut self, svc: Rc<Svc>) {
        if let Some(ids) = &mut self.ids {
            ids.insert(Rc::as_ptr(&svc));
        }
        self.services.push(svc);
    }

    /// 다른 누적기의 등록 가운데 아직 없는 것만 잇는다. 목록을 훑어 찾으면 분기가 이어질 때마다
    /// (합친 등록 수 × 새 등록 수)를 다시 비교한다 — 색인으로 등록마다 한 번만 본다.
    fn absorb(&mut self, services: &[Rc<Svc>]) {
        let mut ids = self
            .ids
            .take()
            .unwrap_or_else(|| self.services.iter().map(Rc::as_ptr).collect());
        for svc in services {
            if ids.insert(Rc::as_ptr(svc)) {
                self.services.push(svc.clone());
            }
        }
        self.ids = Some(ids);
    }
}

/// 평가 값.
#[derive(Clone, Debug)]
enum Val {
    /// `App` — 누적기 번호.
    App(usize),
    /// `&mut ServiceConfig` — 채울 누적기 번호.
    Config(usize),
    Scope(Rc<ScopeVal>),
    Resource(Rc<ResourceVal>),
    Route(Rc<RouteVal>),
    Files(Rc<PathArg>),
}

impl Val {
    /// 같은 값인가 — 손잡이는 번호로, 그 밖은 주소로 본다.
    fn same(&self, other: &Val) -> bool {
        match (self, other) {
            (Val::App(a), Val::App(b)) | (Val::Config(a), Val::Config(b)) => a == b,
            (Val::Scope(a), Val::Scope(b)) => Rc::ptr_eq(a, b),
            (Val::Resource(a), Val::Resource(b)) => Rc::ptr_eq(a, b),
            (Val::Route(a), Val::Route(b)) => Rc::ptr_eq(a, b),
            (Val::Files(a), Val::Files(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// 지금 걷는 함수.
#[derive(Clone, Default)]
struct Cur {
    id: String,
    module: String,
    file: PathBuf,
}

impl Cur {
    fn of(site: &FnSite) -> Cur {
        Cur {
            id: site.id.clone(),
            module: site.module.clone(),
            file: site.file.clone(),
        }
    }
}

/// 열려 있는 조건 영역 하나.
#[derive(Clone)]
struct RegionAt {
    id: u32,
    loc: Loc,
    what: &'static str,
}

/// 평가기.
struct Eval<'a> {
    ctx: &'a Ctx<'a>,
    fns: &'a CrateFns,
    imports: BTreeMap<String, Rc<Imports>>,
    macros: BTreeMap<String, Vec<MacroReg>>,
    registered: BTreeSet<String>,
    memo: BTreeMap<String, Option<Val>>,
    stack: Vec<String>,
    out_gaps: Vec<super::common::Gap>,
    cur: Cur,
    scopes: Scopes<Val>,
    returns: Vec<Option<Val>>,
    accs: Vec<Acc>,
    regions: Vec<RegionAt>,
    next_region: u32,
    /// 지금 이름마다 합치는 합류점 — 스코프 합류 밖(식의 값을 합칠 때)에서는 None이다.
    join: Option<Join>,
    /// 이름으로 읽힌 App의 누적기를 읽힌 순서대로 적은 기록 — 가지가 남긴 구간([`Flow::mark`])으로 그 가지가
    /// 어느 App을 썼는지 본다.
    reads: Vec<usize>,
    /// 지금 합치는 가지마다 그 가지가 이름으로 읽은 누적기([`Flow::arms`]) — 합치는 중이 아니면 비어 있다.
    arm_reads: Vec<BTreeSet<usize>>,
}

/// 스코프 합류점 하나의 App 손잡이 상태.
#[derive(Default)]
struct Join {
    /// 이 합류점에서 둘 이상의 이름이 가리키는 누적기. 가지 안에서 두 App을 맞바꾸면
    /// (`let tmp = a; a = b; b = tmp;`) 두 이름의 후보가 같은 누적기 둘이다 — 이름 하나의 결과를 그런
    /// 누적기에 그대로 이으면 다른 이름의 결과와 한 App이 된다.
    shared: BTreeSet<usize>,
    /// 합친 결과로 이어진 후보 — 모든 이름을 합친 뒤에 따로 내지 않는다고 표시한다.
    consumed: Vec<usize>,
    /// 어느 이름의 합친 결과가 된 누적기 — 따로 내지 않는다고 표시하면 그 이름의 등록이 사라진다.
    results: BTreeSet<usize>,
    /// 합친 결과로 이어지지 않는 가지가 제 App으로 쓴 후보([`Eval::used_apart`]) — 따로 낸다.
    apart: BTreeSet<usize>,
}

impl Flow for Eval<'_> {
    type V = Val;

    fn scopes(&mut self) -> &mut Scopes<Val> {
        &mut self.scopes
    }

    fn returns(&mut self) -> &mut Vec<Option<Val>> {
        &mut self.returns
    }

    fn leaf(&mut self, e: &syn::Expr) -> Option<Val> {
        match e {
            syn::Expr::Path(p) => {
                let name = p.path.get_ident()?.to_string();
                let value = self.scopes.value(&name).cloned();
                // 이름으로 읽히는 App은 살아 있다 — 다른 가지나 빠져나간 가지가 소비했더라도 이 경로에서는 아니다.
                self.revive(value.as_ref());
                if let Some(Val::App(k)) = &value {
                    self.reads.push(*k);
                }
                value
            }
            syn::Expr::Call(c) => self.eval_call(c),
            syn::Expr::MethodCall(m) => self.eval_method(m),
            other => {
                flow::children(self, other);
                None
            }
        }
    }

    fn join_begin(&mut self, pre: &Scopes<Val>, states: &[Scopes<Val>]) {
        // 누적기마다 그것을 가리키는 이름(프레임 깊이, 이름)을 센다 — 갈라지기 전과 모든 가지에 걸쳐서다.
        let mut holders: BTreeMap<usize, BTreeSet<(usize, &str)>> = BTreeMap::new();
        for scopes in std::iter::once(pre).chain(states) {
            for (depth, name, value) in scopes.bound() {
                if let Val::App(k) | Val::Config(k) = value {
                    holders.entry(*k).or_default().insert((depth, name));
                }
            }
        }
        self.join = Some(Join {
            shared: holders
                .into_iter()
                .filter(|(_, names)| names.len() > 1)
                .map(|(k, _)| k)
                .collect(),
            ..Join::default()
        });
    }

    /// App은 `Copy`가 아니다 — `let mut b = a;` 뒤로 그 App을 든 이름은 `b`뿐이다. `a`를 그대로 두면 `b`의
    /// 갈린 대입이 그 누적기를 소비한 뒤에도 다음 합류점이 `a`가 여전히 그것을 든다고 보고 되살려, 감싼
    /// 미들웨어도 뒤의 등록도 없는 App이 서버 하나로 더 나왔다. 가지의 값으로 옮긴 이름(`let mut b = if y { a }
    /// else { App::new() };`)도 같다. 한 가지에서만 옮긴 이름(`if x { b = App::new(); } else { b = a; }`)도 그
    /// 뒤로는 옮겨 간 이름이다([`Slot::Moved`]) — 값을 모르는 이름으로만 두면 합류점이 다른 가지의 값으로
    /// 되살린다. `ServiceConfig`는 `&mut`로 넘기니 그대로 둔다.
    fn moved(&mut self, name: &str) {
        if matches!(self.scopes.value(name), Some(Val::App(_))) {
            self.scopes.assign(name, Slot::Moved);
        }
    }

    fn consumes(&self, method: &str) -> bool {
        APP_BUILDERS.contains(&method)
    }

    fn mark(&mut self) -> usize {
        self.reads.len()
    }

    fn arms(&mut self, spans: &[(usize, usize)]) {
        self.arm_reads = spans
            .iter()
            .map(|&(start, end)| self.reads[start..end].iter().copied().collect())
            .collect();
    }

    fn join_end(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        for k in join.consumed {
            if !join.results.contains(&k) && !join.apart.contains(&k) {
                self.accs[k].superseded = true;
            }
        }
    }

    fn merge(
        &mut self,
        pre: Option<&Val>,
        branches: &[Option<&Val>],
        at: Span,
        _region: Region,
    ) -> Option<Val> {
        let present: Vec<&Val> = branches.iter().filter_map(|b| *b).collect();
        // 손잡이는 값이 아니라 누적기를 가리킨다 — 조건부 등록은 누적기에 이미 표시됐다.
        if let Some(handle @ (Val::App(_) | Val::Config(_))) = present.first().copied().or(pre) {
            if present.iter().all(|v| v.same(handle)) {
                // 합류점을 지나도 이름이 그대로 가리키는 누적기다.
                self.revive(Some(handle));
                return Some(handle.clone());
            }
            return self.merge_apps(&present, branches, at);
        }
        let first = *present.first()?;
        if present.len() == branches.len() && present.iter().all(|v| v.same(first)) {
            return Some(first.clone());
        }
        // 스코프가 가지마다 다르게 채워졌다 — 공통 앞부분, 가지별 나머지, 한계를 남긴다.
        let scopes: Vec<&Rc<ScopeVal>> = present
            .iter()
            .filter_map(|v| match v {
                Val::Scope(s) => Some(s),
                _ => None,
            })
            .collect();
        if scopes.len() != present.len() {
            return None;
        }
        let head = scopes[0];
        if !scopes
            .iter()
            .all(|s| s.prefix.loc() == head.prefix.loc() && s.guard == head.guard)
        {
            return None;
        }
        let mut common = head.services.len();
        for s in &scopes[1..] {
            let shared = head
                .services
                .iter()
                .zip(&s.services)
                .take_while(|(a, b)| Rc::ptr_eq(a, b))
                .count();
            common = common.min(shared);
        }
        let mut out = (**head).clone();
        out.services.truncate(common);
        out.defaults.clear();
        for s in &scopes {
            out.services.extend(s.services[common..].iter().cloned());
            for d in &s.defaults {
                if !out.defaults.contains(d) {
                    out.defaults.push(d.clone());
                }
            }
            if s.normalize != out.normalize {
                out.normalize = Some(Normalize::Unknown);
            }
        }
        out.services.push(Rc::new(Svc::Unknown {
            loc: self.loc(at),
            what: "a conditional or repeated registration".to_string(),
        }));
        Some(Val::Scope(Rc::new(out)))
    }

    fn macro_kind(&self, m: &syn::Macro) -> MacroKind {
        self.ctx.macro_kind(&self.cur.module, m)
    }

    fn opaque_macro(&mut self, m: &syn::Macro) {
        // 펼치지 않는 매크로가 추적 중인 App·ServiceConfig를 쓰면 그 안의 등록을 놓친다.
        let mut touched: Vec<usize> = Vec::new();
        collect_idents(m.tokens.clone(), &mut |name| {
            if let Some(Val::App(k) | Val::Config(k)) = self.scopes.value(name) {
                if !touched.contains(k) {
                    touched.push(*k);
                }
            }
        });
        let loc = self.loc(m.span());
        for k in touched {
            self.accs[k].push(Rc::new(Svc::Unknown {
                loc: loc.clone(),
                what: "a macro the analyzer does not expand".to_string(),
            }));
        }
    }

    fn region(&mut self, enter: bool, region: Region, at: Span) {
        if !enter {
            self.regions.pop();
            return;
        }
        let what = match region {
            Region::Deferred => "a registration inside a closure or async block",
            _ => "a conditional or repeated registration",
        };
        self.next_region += 1;
        self.regions.push(RegionAt {
            id: self.next_region,
            loc: self.loc(at),
            what,
        });
    }
}

/// 토큰(그룹 안까지)의 식별자마다 `visit`를 부른다.
fn collect_idents(tokens: proc_macro2::TokenStream, visit: &mut dyn FnMut(&str)) {
    for t in tokens {
        match t {
            proc_macro2::TokenTree::Ident(i) => visit(&i.to_string()),
            proc_macro2::TokenTree::Group(g) => collect_idents(g.stream(), visit),
            _ => {}
        }
    }
}

impl<'a> Eval<'a> {
    fn imports(&mut self, module: &str) -> Rc<Imports> {
        if let Some(i) = self.imports.get(module) {
            return i.clone();
        }
        let groups = self.ctx.parts.module_items(module);
        let imports = Rc::new(Imports::of(&groups));
        self.imports.insert(module.to_string(), imports.clone());
        imports
    }

    /// 지금 함수의 스코프에서 경로가 `krate`의 `tail` API인가.
    fn is_api(&mut self, segs: &[String], krate: &str, tail: &[&str]) -> bool {
        let module = self.cur.module.clone();
        let imports = self.imports(&module);
        is_api_in(&self.scopes, &imports, segs, krate, tail)
    }

    fn is_actix(&mut self, segs: &[String], tail: &[&str]) -> bool {
        self.is_api(segs, "actix_web", tail)
    }

    fn loc(&self, span: Span) -> Loc {
        Loc {
            file: self.cur.file.clone(),
            span,
        }
    }

    fn at(&self, loc: &Loc) -> String {
        self.ctx
            .locate(loc)
            .map(|l| format!("{}:{}", l.path, l.line))
            .unwrap_or_default()
    }

    /// 함수에 붙은 라우트 매크로 등록들(`#[routes]`면 속성 순서대로 여럿).
    fn macro_regs(&mut self, site: &FnSite) -> Vec<MacroReg> {
        let mut regs = Vec::new();
        let imports = self.imports(&site.module);
        // `#[routes]` 아래의 method 속성은 그 매크로가 읽는 도우미라 import가 없어도
        // 된다(codegen route.rs:509-550) — actix `routes`가 붙었으면 이름만으로 받는다.
        let under_routes = site.item.attrs.iter().any(|a| {
            let segs = path_segments(a.path());
            segs.last().is_some_and(|l| l == "routes")
                && is_api(&imports, &segs, "actix_web", &["routes"])
        });
        for attr in &site.item.attrs {
            let segs = path_segments(attr.path());
            let Some(name) = segs.last().cloned() else {
                continue;
            };
            let verb = METHOD_MACROS
                .iter()
                .find(|(m, _)| *m == name)
                .map(|(_, v)| v.to_string());
            if verb.is_none() && name != "route" {
                continue;
            }
            let helper = under_routes && verb.is_some() && segs.len() == 1;
            if !helper && !is_api(&imports, &segs, "actix_web", &[name.as_str()]) {
                continue;
            }
            match parse_macro(site, attr, verb) {
                Ok(mut reg) => {
                    reg.usr = self.ctx.site_vertex(site);
                    regs.push(reg);
                }
                Err(why) => self.out_gaps.push(super::common::Gap {
                    prefix: "route-coverage:",
                    text: format!("route macro on {} {why}", site.id),
                    scope: None,
                }),
            }
        }
        regs
    }

    /// 새 누적기 — App이면 생성자 위치를 단다.
    fn new_acc(&mut self, app_at: Option<Span>) -> usize {
        self.accs.push(Acc {
            app: app_at.map(|s| {
                (
                    self.cur.id.clone(),
                    self.cur.file.clone(),
                    s.byte_range().start,
                )
            }),
            regions: self.regions.iter().map(|r| r.id).collect(),
            ..Acc::default()
        });
        self.accs.len() - 1
    }

    /// 가지마다 다른 App(`let mut app = App::new(); if debug { app = App::new(); }`) — 어느 쪽이 남든 뒤따르는
    /// 등록을 받는다. 후보들의 등록을 모은 새 누적기로 잇고 한계를 남긴다. 예전에는 값을 버려 뒤의
    /// `app.route("/always", ..)`가 사실도 한계도 없이 사라졌다. App이 아닌 손잡이가 섞이면 합치지 못한다 —
    /// 그 자리를 `route-coverage:`로 남긴다.
    ///
    /// 후보에 이미 합친 누적기가 있고 이 합류점에서 그것을 가리키는 이름이 하나뿐이면 새로 만들지 않고
    /// 거기에 잇는다. 분기가 이어지는 함수(`if a { app = App::new()… } if b { app = App::new()… } …`)에서
    /// 분기마다 지금까지의 목록을 통째로 복사하면 등록 수의 제곱만큼 일한다 — 앞 목록은 그대로 두고 새 후보의
    /// 등록만 옮긴다. 다른 이름도 가리키는 누적기(가지 안에서 맞바꾼 두 App)에 이으면 두 이름이 서로의 결과를
    /// 후보로 삼아 둘 다 "따로 내지 않는다"가 되고 등록이 모두 사라진다 — 그때와 식의 값을 합칠 때는 새
    /// 누적기를 만든다. 후보를 따로 내지 않는다는 표시(`superseded`)는 합류점의 모든 이름을 합친 뒤에 하고,
    /// 결과로 고른 누적기의 표시는 거둔다.
    ///
    /// `branches`는 가지마다의 값이다(`present`는 그중 값이 있는 것) — 합친 결과로 이어지지 않는 가지가 제
    /// App으로 쓴 후보는 따로 내지 않는다고 표시하지 않는다([`Self::used_apart`]).
    fn merge_apps(&mut self, present: &[&Val], branches: &[Option<&Val>], at: Span) -> Option<Val> {
        let mut candidates: Vec<usize> = Vec::new();
        let mut listed = BTreeSet::new();
        for value in present {
            match value {
                Val::App(k) if listed.insert(*k) => candidates.push(*k),
                Val::App(_) => {}
                _ => {
                    let at = self.at(&self.loc(at));
                    self.out_gaps.push(super::common::Gap {
                        prefix: "route-coverage:",
                        text: format!(
                            "a ServiceConfig or App at {at} is one of several conditional values; registrations made through it after that point are not extracted"
                        ),
                        scope: None,
                    });
                    return None;
                }
            }
        }
        let reused = self.join.as_ref().and_then(|join| {
            candidates
                .iter()
                .copied()
                .find(|k| self.accs[*k].ids.is_some() && !join.shared.contains(k))
        });
        let merged = reused.unwrap_or_else(|| self.new_acc(Some(at)));
        let mut normalize = reused.map(|k| self.accs[k].normalize);
        for &k in candidates.iter().filter(|&&k| k != merged) {
            // 후보는 합친 App으로 이어진다 — 따로 내면 같은 등록이 두 App의 것이 된다. 다른 가지가 제 App으로 쓴
            // 후보만 따로 남는다.
            let apart = self.used_apart(k, branches);
            match &mut self.join {
                Some(join) if apart => {
                    join.apart.insert(k);
                }
                Some(join) => join.consumed.push(k),
                None if apart => {}
                None => self.accs[k].superseded = true,
            }
            let mut sources = self.accs[k].absorbed.clone();
            sources.insert(k);
            self.accs[merged].absorbed.extend(sources);
            // 후보의 목록은 잠깐 꺼냈다가 돌려놓는다 — 복사하지 않고 두 누적기를 함께 본다.
            let services = std::mem::take(&mut self.accs[k].services);
            let defaults = std::mem::take(&mut self.accs[k].defaults);
            let acc = &mut self.accs[merged];
            acc.absorb(&services);
            // default_service는 App마다 한두 개다 — 색인 없이 새 후보의 것만 견준다.
            for default in &defaults {
                if !acc.defaults.contains(default) {
                    acc.defaults.push(default.clone());
                }
            }
            let own = self.accs[k].normalize;
            normalize = Some(match normalize {
                Some(seen) if seen != own => Normalize::Unknown,
                _ => own,
            });
            self.accs[k].services = services;
            self.accs[k].defaults = defaults;
        }
        if let Some(join) = &mut self.join {
            join.results.insert(merged);
        }
        let loc = self.loc(at);
        let acc = &mut self.accs[merged];
        // 결과가 된 누적기는 안쪽 식이나 앞선 합류점이 소비했더라도 이제 그 이름의 App이다.
        acc.superseded = false;
        acc.normalize = normalize.unwrap_or_default();
        acc.absorb(&[Rc::new(Svc::Unknown {
            loc,
            what: "a conditional or repeated registration".to_string(),
        })]);
        Some(Val::App(merged))
    }

    /// 합치는 가지 가운데 누적기 `k`를 이름으로 읽고도 그 가지의 값이 `k`에서 이어진 것이 아닌 가지가 있는가 —
    /// 그 가지에서 `k`는 합친 결과와 다른 제 App이다.
    ///
    /// `let a = App::new()…; if x { b = App::new(); HttpServer::new(move || a); } else { b = a; }`의 `a`는 `x`인
    /// 경로에서 제 서버로 쓰이고 아닌 경로에서만 `b`로 이어진다 — 합친 `b`로 이어졌다고 `a`의 App을 내지 않으면
    /// 실제로 서빙되는 App 하나가 사라진다. 어느 가지도 읽지 않은 후보(`if x { b = App::new(); } else { b = a; }`)는
    /// 합친 결과로만 이어지니 따로 내지 않는다 — 따로 내면 같은 등록이 서버 둘의 것이 된다. 가지의 값이 `k`를
    /// 이미 합친 누적기여도 그 가지에서 `k`는 그리로 이어진 것이다([`Acc::absorbed`]).
    fn used_apart(&self, k: usize, branches: &[Option<&Val>]) -> bool {
        self.arm_reads.len() == branches.len()
            && branches.iter().zip(&self.arm_reads).any(|(value, reads)| {
                let flows = matches!(value, Some(Val::App(v))
                    if *v == k || self.accs[*v].absorbed.contains(&k));
                reads.contains(&k) && !flows
            })
    }

    /// 합친 App으로 이어졌다는 표시를 거둔다 — 표시는 "이 누적기를 가리키는 이름이 더 없다"는 뜻인데, 가지마다
    /// 스코프를 따로 걷는 동안 누적기는 함께 쓰므로 한 가지의 소비가 다른 가지의 이름에도 보인다. 그 이름으로
    /// 읽히거나 합류점의 결과가 되면 여전히 App이다. 소비한 뒤 같은 경로에서 다시 읽는 코드는 옮겨 간 값을 쓰는
    /// 것이라 컴파일되지 않으니, 되살아나는 것은 다른 경로의 이름뿐이다.
    fn revive(&mut self, value: Option<&Val>) {
        if let Some(Val::App(k)) = value {
            self.accs[*k].superseded = false;
        }
    }

    /// 팩토리 함수가 돌려준 App을 호출 지점의 App으로 복사한다 — 호출 지점마다 이어지는
    /// 등록이 다르니 누적기를 나눈다.
    fn instantiate(&mut self, k: usize, at: Span) -> usize {
        let n = self.new_acc(Some(at));
        self.accs[k].instantiated = true;
        self.accs[n].services = self.accs[k].services.clone();
        self.accs[n].defaults = self.accs[k].defaults.clone();
        self.accs[n].normalize = self.accs[k].normalize;
        n
    }

    /// 누적기가 만들어진 뒤에 열린 조건 영역 안이면 한계 항목을 (영역마다 한 번) 넣는다.
    fn mark_conditional(&mut self, k: usize) {
        let extra = self
            .regions
            .iter()
            .find(|r| !self.accs[k].regions.contains(&r.id))
            .cloned();
        if let Some(r) = extra {
            if self.accs[k].marked.insert(r.id) {
                self.accs[k].push(Rc::new(Svc::Unknown {
                    loc: r.loc,
                    what: r.what.to_string(),
                }));
            }
        }
    }

    /// 누적기에 서비스를 등록한다.
    fn register(&mut self, k: usize, svcs: Vec<Svc>) {
        self.mark_conditional(k);
        for svc in svcs {
            self.accs[k].push(Rc::new(svc));
        }
    }

    fn register_unknown(&mut self, k: usize, span: Span, what: &str) {
        let loc = self.loc(span);
        self.register(
            k,
            vec![Svc::Unknown {
                loc,
                what: what.to_string(),
            }],
        );
    }

    /// 크레이트 함수의 반환 값(스코프·리소스·App 등)을 평가한다. `#[cfg]`로 갈린 동명
    /// 정의는 모두 걷는다.
    fn eval_fn(&mut self, id: &str) -> Option<Val> {
        if let Some(v) = self.memo.get(id) {
            return v.clone();
        }
        if self.stack.iter().any(|s| s == id) {
            return None;
        }
        let fns = self.fns;
        let sites = fns.get(id)?;
        self.stack.push(id.to_string());
        let mut results: Vec<Option<Val>> = Vec::new();
        for site in sites {
            results.push(self.eval_site(site, None));
        }
        self.stack.pop();
        let result = if results.len() == 1 {
            results.pop().flatten()
        } else if results.iter().any(Option::is_some) {
            let saved = std::mem::replace(&mut self.cur, Cur::of(&sites[0]));
            let refs: Vec<Option<&Val>> = results.iter().map(Option::as_ref).collect();
            let merged = self.merge(None, &refs, sites[0].item.sig.ident.span(), Region::Cfg);
            self.cur = saved;
            merged
        } else {
            None
        };
        self.memo.insert(id.to_string(), result.clone());
        result
    }

    /// 함수 정의 하나를 구문 순서대로 걷는다. `bind`는 호출 지점이 넘긴 손잡이를 받을
    /// 매개변수 위치다(`fn install(v: u8, cfg: &mut ServiceConfig)`의 1).
    fn eval_site(&mut self, site: &FnSite, bind: Option<(usize, Val)>) -> Option<Val> {
        let saved_cur = std::mem::replace(&mut self.cur, Cur::of(site));
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_returns = std::mem::take(&mut self.returns);
        // 이 함수의 코드를 감싸는 조건 — 블록 안 선언의 `#[cfg]`를 여기에 견준다.
        let own = crate::modtree::cfg_of(&site.item.attrs);
        for cfg in self.ctx.module_cfgs(&site.module).into_iter().chain(own) {
            self.scopes.enter_cfg(cfg);
        }
        self.scopes.push();
        for (i, input) in site.item.sig.inputs.iter().enumerate() {
            let syn::FnArg::Typed(t) = input else {
                continue;
            };
            self.scopes.bind_pat(&t.pat);
            if let Some((at, v)) = &bind {
                if *at == i {
                    if let Some(name) = pat_ident(&t.pat) {
                        self.scopes.bind(name, Slot::Val(v.clone()));
                    }
                }
            }
        }
        let tail = flow::block(self, &site.item.block);
        let ends_in_return = matches!(
            site.item.block.stmts.last(),
            Some(syn::Stmt::Expr(syn::Expr::Return(_), _))
        );
        let mut values = std::mem::replace(&mut self.returns, saved_returns);
        if !ends_in_return {
            values.push(tail);
        }
        let result = match values.len() {
            0 => None,
            1 => values.pop().flatten(),
            _ if values.iter().any(Option::is_some) => {
                let refs: Vec<Option<&Val>> = values.iter().map(Option::as_ref).collect();
                self.merge(None, &refs, site.item.sig.ident.span(), Region::Branch)
            }
            _ => None,
        };
        self.scopes = saved_scopes;
        self.cur = saved_cur;
        result
    }

    /// 인자를 평가한다 — 값은 손잡이가 넘어가는지 보는 데 쓴다.
    fn arg_values<'e>(
        &mut self,
        args: impl IntoIterator<Item = &'e syn::Expr>,
    ) -> Vec<Option<Val>> {
        args.into_iter().map(|a| flow::eval(self, a)).collect()
    }

    /// 따라가지 못하는 호출에 App·ServiceConfig가 넘어갔다 — 거기서 등록이 더 붙을 수 있다.
    fn handles_escaped(&mut self, values: &[Option<Val>], span: Span) {
        for v in values {
            match v {
                Some(Val::Config(k)) => self.register_unknown(
                    *k,
                    span,
                    "a configuration call the analyzer could not resolve",
                ),
                Some(Val::App(_)) => {
                    let at = self.at(&self.loc(span));
                    self.out_gaps.push(super::common::Gap {
                        prefix: "route-coverage:",
                        text: format!(
                            "an App passed to a function at {at} may receive more registrations there"
                        ),
                        scope: None,
                    });
                }
                _ => {}
            }
        }
    }

    /// 생성 호출 — App·Scope·Resource·Route 생성자와 크레이트 함수.
    fn eval_call(&mut self, c: &syn::ExprCall) -> Option<Val> {
        let syn::Expr::Path(p) = &*c.func else {
            flow::eval(self, &c.func);
            let values = self.arg_values(&c.args);
            self.handles_escaped(&values, c.span());
            return None;
        };
        let segs = path_segments(&p.path);
        let target = match self.scopes.lookup(&segs) {
            // 지역 이름(클로저·지역 fn)을 부른다 — 모듈의 동명 함수가 아니다.
            Looked::Slot(_) | Looked::Shadowed => {
                let values = self.arg_values(&c.args);
                self.handles_escaped(&values, c.span());
                return None;
            }
            Looked::Use(full) => full,
            Looked::Free => segs.clone(),
        };
        if c.args.len() == 1 && (p.path.is_ident("Ok") || p.path.is_ident("Some")) {
            return flow::eval(self, &c.args[0]);
        }
        let module = self.cur.module.clone();
        let file = self.cur.file.clone();
        let mut values: Option<Vec<Option<Val>>> = None;
        if let Some(id) = self.ctx.resolve_item(&module, &target) {
            if self.fns.contains_key(&id) {
                let vals = self.arg_values(&c.args);
                // 설정 함수에 ServiceConfig를 넘기는 호출 — 넘긴 인자 위치의 매개변수에 묶는다.
                let passed = vals.iter().enumerate().find_map(|(i, v)| match v {
                    Some(Val::Config(k)) => Some((i, *k)),
                    _ => None,
                });
                if let Some((i, k)) = passed {
                    self.config_fn(&id, k, Some(i), c.span());
                    return None;
                }
                match self.eval_fn(&id) {
                    Some(Val::App(k)) => return Some(Val::App(self.instantiate(k, c.span()))),
                    Some(v) => return Some(v),
                    None => {}
                }
                values = Some(vals);
            }
        }
        let args: Vec<&syn::Expr> = c.args.iter().collect();
        if self.is_actix(&segs, &["App", "new"]) {
            return Some(Val::App(self.new_acc(Some(c.span()))));
        }
        if self.is_actix(&segs, &["scope"]) || self.is_actix(&segs, &["Scope", "new"]) {
            if let [prefix] = args.as_slice() {
                return Some(Val::Scope(Rc::new(ScopeVal {
                    prefix: path_arg(self.ctx, &self.scopes, &module, &file, prefix),
                    guard: Guard::default(),
                    services: Vec::new(),
                    normalize: None,
                    defaults: Vec::new(),
                })));
            }
        }
        if self.is_actix(&segs, &["resource"])
            || self.is_actix(&segs, &["Resource", "new"])
            || self.is_actix(&segs, &["service"])
        {
            if let [paths] = args.as_slice() {
                return Some(Val::Resource(Rc::new(ResourceVal {
                    paths: self.resource_paths(paths),
                    loc: self.loc(paths.span()),
                    guard: Guard::default(),
                    routes: Vec::new(),
                })));
            }
        }
        if self.is_actix(&segs, &["redirect"]) || self.is_actix(&segs, &["Redirect", "new"]) {
            if let [from, _] = args.as_slice() {
                return Some(Val::Resource(Rc::new(ResourceVal {
                    paths: vec![path_arg(self.ctx, &self.scopes, &module, &file, from)],
                    loc: self.loc(from.span()),
                    guard: Guard::default(),
                    routes: vec![RouteVal::any(HandlerRef::Unknown)],
                })));
            }
        }
        if self.is_api(&segs, "actix_files", &["Files", "new"]) {
            if let [prefix, _] = args.as_slice() {
                return Some(Val::Files(Rc::new(path_arg(
                    self.ctx,
                    &self.scopes,
                    &module,
                    &file,
                    prefix,
                ))));
            }
        }
        let name = segs.last()?.clone();
        if let Some((_, verb)) = METHOD_MACROS.iter().find(|(m, _)| *m == name) {
            if self.is_actix(&segs, &["web", name.as_str()]) && args.is_empty() {
                return Some(Val::Route(Rc::new(RouteVal {
                    guard: Guard {
                        methods: Some([verb.to_string()].into()),
                        narrowed: false,
                    },
                    handler: HandlerRef::Unknown,
                })));
            }
        }
        if self.is_actix(&segs, &["web", "route"]) || self.is_actix(&segs, &["Route", "new"]) {
            return Some(Val::Route(Rc::new(RouteVal::any(HandlerRef::Unknown))));
        }
        if self.is_actix(&segs, &["web", "method"]) {
            if let [m] = args.as_slice() {
                return Some(Val::Route(Rc::new(RouteVal {
                    guard: self.method_guard(m),
                    handler: HandlerRef::Unknown,
                })));
            }
        }
        if self.is_actix(&segs, &["web", "to"]) {
            if let [h] = args.as_slice() {
                return Some(Val::Route(Rc::new(RouteVal::any(handler_ref(
                    &self.scopes,
                    &module,
                    &file,
                    h,
                )))));
            }
        }
        let values = match values {
            Some(v) => v,
            None => self.arg_values(&c.args),
        };
        self.handles_escaped(&values, c.span());
        None
    }

    /// 메서드 호출 — 수신자 값에 체인 메서드를 적용한다.
    fn eval_method(&mut self, m: &syn::ExprMethodCall) -> Option<Val> {
        let args: Vec<&syn::Expr> = m.args.iter().collect();
        match flow::eval(self, &m.receiver) {
            Some(recv) => {
                // App의 빌더 메서드는 `self`를 받는다 — `let mut b = a.wrap(..);` 뒤로 `a`는 옮겨 간 이름이다.
                // 빌려 보기만 하는 메서드(`a.type_id()`)까지 옮겼다고 보면 뒤의 `a.route(..)`가 사라진다.
                let method = m.method.to_string();
                if self.consumes(&method) {
                    if let Some(source) = flow::whole_name(&m.receiver) {
                        self.moved(&source);
                    }
                }
                Some(self.apply(recv, &method, &args, m.span()))
            }
            None => {
                let values = self.arg_values(args);
                self.handles_escaped(&values, m.span());
                None
            }
        }
    }

    /// `web::resource`의 경로 — 리터럴 하나 또는 배열·`vec!` 원소들.
    fn resource_paths(&mut self, e: &syn::Expr) -> Vec<PathArg> {
        let module = self.cur.module.clone();
        let file = self.cur.file.clone();
        let parsed;
        let elems: Vec<&syn::Expr> = match e {
            syn::Expr::Array(a) => a.elems.iter().collect(),
            syn::Expr::Reference(r) => return self.resource_paths(&r.expr),
            syn::Expr::Paren(p) => return self.resource_paths(&p.expr),
            syn::Expr::Macro(m) if m.mac.path.is_ident("vec") => {
                let parser = Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
                match m.mac.parse_body_with(parser) {
                    Ok(list) => {
                        parsed = list;
                        parsed.iter().collect()
                    }
                    Err(_) => vec![e],
                }
            }
            _ => vec![e],
        };
        elems
            .into_iter()
            .map(|x| path_arg(self.ctx, &self.scopes, &module, &file, x))
            .collect()
    }

    /// 체인 메서드를 값에 적용한다. 모르는 메서드는 투명하다(`wrap`·`app_data` 등).
    fn apply(&mut self, recv: Val, name: &str, args: &[&syn::Expr], span: Span) -> Val {
        let loc = self.loc(span);
        let module = self.cur.module.clone();
        let file = self.cur.file.clone();
        match recv {
            Val::App(k) | Val::Config(k) => {
                match (name, args) {
                    ("service", [x]) => {
                        let svcs = self.services_of(x);
                        self.register(k, svcs);
                    }
                    ("route", [p, r]) => {
                        let svc = self.route_resource(p, r);
                        self.register(k, vec![svc]);
                    }
                    ("configure", [f]) => self.configure_into(k, f),
                    ("default_service", [x]) => {
                        self.arg_values([*x]);
                        self.mark_conditional(k);
                        self.accs[k].defaults.push(loc);
                    }
                    ("wrap", [mw]) if matches!(recv, Val::App(_)) => {
                        if let Some(n) = normalize_of(mw) {
                            self.accs[k].normalize = n;
                        }
                    }
                    _ => {
                        let values = self.arg_values(args.iter().copied());
                        // 자기 자신에게 다시 넘기는 손잡이는 없다 — 다른 손잡이만 본다.
                        self.handles_escaped(&values, span);
                    }
                }
                recv
            }
            Val::Scope(rc) => {
                let mut s = Rc::unwrap_or_clone(rc);
                match (name, args) {
                    ("service", [x]) => {
                        let svcs = self.services_of(x);
                        s.services.extend(svcs.into_iter().map(Rc::new));
                    }
                    ("route", [p, r]) => {
                        let svc = self.route_resource(p, r);
                        s.services.push(Rc::new(svc));
                    }
                    ("configure", [f]) => {
                        let k = self.new_acc(None);
                        self.configure_into(k, f);
                        let acc = std::mem::take(&mut self.accs[k]);
                        s.services.extend(acc.services);
                        s.defaults.extend(acc.defaults);
                    }
                    ("default_service", [_]) => s.defaults.push(loc),
                    ("guard", [g]) => s.guard = s.guard.and(&self.guard_of(g)),
                    ("wrap", [mw]) => {
                        if let Some(n) = normalize_of(mw) {
                            s.normalize = Some(n);
                        }
                    }
                    _ => {}
                }
                Val::Scope(Rc::new(s))
            }
            Val::Resource(rc) => {
                let mut r = Rc::unwrap_or_clone(rc);
                match (name, args) {
                    ("route", [x]) => match flow::eval(self, x) {
                        Some(Val::Route(rv)) => r.routes.push((*rv).clone()),
                        _ => r.routes.push(RouteVal::any(HandlerRef::Unknown)),
                    },
                    ("to" | "finish", [h]) => {
                        r.routes
                            .push(RouteVal::any(handler_ref(&self.scopes, &module, &file, h)))
                    }
                    ("default_service", [x]) => {
                        let route = self.default_route(x);
                        r.routes.push(route);
                    }
                    ("guard", [g]) => r.guard = r.guard.and(&self.guard_of(g)),
                    (m, [h]) => {
                        if let Some((_, verb)) = METHOD_MACROS
                            .iter()
                            .find(|(n, _)| *n == m && *n != "connect" && *n != "options")
                        {
                            r.routes.push(RouteVal {
                                guard: Guard {
                                    methods: Some([verb.to_string()].into()),
                                    narrowed: false,
                                },
                                handler: handler_ref(&self.scopes, &module, &file, h),
                            });
                        }
                    }
                    _ => {}
                }
                Val::Resource(Rc::new(r))
            }
            Val::Route(rc) => {
                let mut rv = Rc::unwrap_or_clone(rc);
                match (name, args) {
                    ("to", [h]) => rv.handler = handler_ref(&self.scopes, &module, &file, h),
                    ("method", [m]) => rv.guard = rv.guard.and(&self.method_guard(m)),
                    ("guard", [g]) => rv.guard = rv.guard.and(&self.guard_of(g)),
                    _ => {}
                }
                Val::Route(Rc::new(rv))
            }
            other => other,
        }
    }

    /// `default_service(web::to(h))`처럼 핸들러가 보이면 그 핸들러의 ANY 라우트.
    fn default_route(&mut self, x: &syn::Expr) -> RouteVal {
        match flow::eval(self, x) {
            Some(Val::Route(rv)) => RouteVal::any(rv.handler.clone()),
            _ => RouteVal::any(HandlerRef::Unknown),
        }
    }

    /// `App::route(path, route)` — 라우트 가드를 리소스 수준으로 옮긴다(app.rs:227-233).
    fn route_resource(&mut self, p: &syn::Expr, r: &syn::Expr) -> Svc {
        let route = match flow::eval(self, r) {
            Some(Val::Route(rv)) => (*rv).clone(),
            _ => RouteVal::any(HandlerRef::Unknown),
        };
        let module = self.cur.module.clone();
        let file = self.cur.file.clone();
        Svc::Resource(ResourceVal {
            paths: vec![path_arg(self.ctx, &self.scopes, &module, &file, p)],
            loc: self.loc(p.span()),
            guard: route.guard.clone(),
            routes: vec![RouteVal::any(route.handler)],
        })
    }

    /// 평가한 값을 등록할 서비스로 바꾼다.
    fn svc_of(&self, v: Option<Val>, loc: Loc) -> Vec<Svc> {
        match v {
            Some(Val::Resource(r)) => vec![Svc::Resource((*r).clone())],
            Some(Val::Scope(s)) => vec![Svc::Scope((*s).clone())],
            Some(Val::Files(p)) => vec![Svc::Files {
                prefix: (*p).clone(),
            }],
            _ => vec![Svc::Unknown {
                loc,
                what: "a service the analyzer could not evaluate".to_string(),
            }],
        }
    }

    /// `.service(x)`의 서비스들 — 매크로 핸들러, 리소스·스코프 식, 튜플.
    fn services_of(&mut self, x: &syn::Expr) -> Vec<Svc> {
        let loc = self.loc(x.span());
        match x {
            syn::Expr::Tuple(t) => {
                return t.elems.iter().flat_map(|e| self.services_of(e)).collect()
            }
            syn::Expr::Paren(p) => return self.services_of(&p.expr),
            syn::Expr::Path(p) if p.qself.is_none() => {
                let segs = path_segments(&p.path);
                let unresolved = |loc: Loc| {
                    vec![Svc::Unknown {
                        loc,
                        what: "a service the analyzer could not resolve".to_string(),
                    }]
                };
                // 지역 이름이 먼저다 — 지역 값이면 그 값, 값을 모르는 지역 이름이면 모듈의
                // 동명 매크로 핸들러가 아니다.
                let target = match self.scopes.lookup(&segs) {
                    Looked::Slot(Slot::Val(v)) => {
                        let v = v.clone();
                        return self.svc_of(Some(v), loc);
                    }
                    Looked::Slot(Slot::Alias(target)) => target.clone(),
                    Looked::Slot(_) | Looked::Shadowed => return unresolved(loc),
                    Looked::Use(full) => full,
                    Looked::Free => segs,
                };
                let module = self.cur.module.clone();
                if let Some(id) = self.ctx.resolve_item(&module, &target) {
                    if self.macros.contains_key(&id) {
                        self.registered.insert(id.clone());
                        return vec![Svc::Macro(id)];
                    }
                }
                return unresolved(loc);
            }
            _ => {}
        }
        let v = flow::eval(self, x);
        self.svc_of(v, loc)
    }

    /// `.configure(f)` — `fn f(cfg: &mut ServiceConfig)` 또는 클로저 본문의 등록을
    /// 누적기 `k`에 쌓는다.
    fn configure_into(&mut self, k: usize, f: &syn::Expr) {
        match f {
            syn::Expr::Paren(p) => self.configure_into(k, &p.expr),
            syn::Expr::Reference(r) => self.configure_into(k, &r.expr),
            syn::Expr::Closure(c) => {
                let Some(param) = c.inputs.first().and_then(pat_ident) else {
                    self.register_unknown(
                        k,
                        f.span(),
                        "a configure closure without a named parameter",
                    );
                    return;
                };
                let kept = self.returns.len();
                self.scopes.push();
                for input in &c.inputs {
                    self.scopes.bind_pat(input);
                }
                self.scopes.bind(param, Slot::Val(Val::Config(k)));
                flow::eval(self, &c.body);
                self.scopes.pop();
                self.returns.truncate(kept);
            }
            syn::Expr::Path(p) => {
                let segs = path_segments(&p.path);
                let target = match self.scopes.lookup(&segs) {
                    Looked::Slot(Slot::Alias(target)) => Some(target.clone()),
                    Looked::Slot(_) | Looked::Shadowed => None,
                    Looked::Use(full) => Some(full),
                    Looked::Free => Some(segs),
                };
                let module = self.cur.module.clone();
                let id = target.and_then(|t| self.ctx.resolve_item(&module, &t));
                match id {
                    Some(id) if self.fns.contains_key(&id) => {
                        self.config_fn(&id, k, None, f.span())
                    }
                    _ => self.register_unknown(
                        k,
                        f.span(),
                        "a configure function the analyzer could not resolve",
                    ),
                }
            }
            _ => self.register_unknown(
                k,
                f.span(),
                "a configure argument the analyzer could not evaluate",
            ),
        }
    }

    /// 설정 함수의 본문을 걸어 등록을 누적기 `k`에 쌓는다. `at`은 호출 지점이
    /// ServiceConfig를 넘긴 인자 위치다 — 없으면 타입이 `ServiceConfig`인 첫 매개변수다.
    fn config_fn(&mut self, id: &str, k: usize, at: Option<usize>, call: Span) {
        if self.stack.iter().any(|s| s == id) {
            self.register_unknown(
                k,
                call,
                "a recursive configuration call the analyzer does not follow",
            );
            return;
        }
        let fns = self.fns;
        let Some(sites) = fns.get(id) else { return };
        self.stack.push(id.to_string());
        // `#[cfg]`로 갈린 정의가 여럿이면 어느 쪽 등록이 있을지는 빌드에 달렸다.
        let conditional = sites.len() > 1;
        for site in sites {
            let typed = |i: &syn::FnArg| matches!(i, syn::FnArg::Typed(_));
            let by_type = site.item.sig.inputs.iter().position(|i| match i {
                syn::FnArg::Typed(t) => type_mentions(&t.ty, "ServiceConfig"),
                syn::FnArg::Receiver(_) => false,
            });
            let index = at
                .or(by_type)
                .or_else(|| site.item.sig.inputs.iter().position(typed));
            let Some(index) = index else {
                self.register_unknown(
                    k,
                    call,
                    "a configuration function without a parameter to bind",
                );
                continue;
            };
            if conditional {
                self.region(true, Region::Cfg, site.item.sig.ident.span());
            }
            self.eval_site(site, Some((index, Val::Config(k))));
            if conditional {
                self.region(false, Region::Cfg, site.item.sig.ident.span());
            }
        }
        self.stack.pop();
    }

    /// `Method::GET`·`http::Method::POST` 같은 method 식. 지역 이름이나 사용자 상수는
    /// 철자로 동사를 정하지 않는다(narrowed).
    fn method_guard(&mut self, e: &syn::Expr) -> Guard {
        let syn::Expr::Path(p) = e else {
            return Guard::narrowed();
        };
        let segs = path_segments(&p.path);
        let target = match self.scopes.lookup(&segs) {
            Looked::Slot(_) | Looked::Shadowed => return Guard::narrowed(),
            Looked::Use(full) => full,
            Looked::Free => segs,
        };
        let module = self.cur.module.clone();
        let full = self.imports(&module).expand(&target);
        match full.as_slice() {
            [.., ty, verb]
                if ty == "Method"
                    && (HTTP_METHODS.contains(&verb.as_str()) || verb == "CONNECT") =>
            {
                Guard {
                    methods: Some([verb.clone()].into()),
                    narrowed: false,
                }
            }
            _ => Guard::narrowed(),
        }
    }

    /// 가드 식 — `guard::Get()`·`guard::Method(..)`·`guard::Any(a).or(b)`·`guard::All(a).and(b)`.
    /// method가 아닌 가드(`Header`·`Host`·`fn_guard` 등)는 narrowed다.
    ///
    /// 가드 생성자는 `use`로 펼친 원래 이름으로 읽는다 — `use actix_web::guard::Post as Get;`
    /// 뒤의 `Get()`은 POST다. actix의 `guard` 모듈로 확인되지 않는 이름은 narrowed다.
    fn guard_of(&mut self, e: &syn::Expr) -> Guard {
        match e {
            syn::Expr::Call(c) => {
                let syn::Expr::Path(p) = &*c.func else {
                    return Guard::narrowed();
                };
                let segs = path_segments(&p.path);
                let (target, local_glob) = match self.scopes.lookup(&segs) {
                    Looked::Slot(_) | Looked::Shadowed => return Guard::narrowed(),
                    Looked::Use(full) => (full, false),
                    Looked::Free => (segs, self.scopes.globbed_from("actix_web")),
                };
                let module = self.cur.module.clone();
                let imports = self.imports(&module);
                let full = imports.expand(&target);
                let from_guard = match full.as_slice() {
                    [krate, .., module, _] => krate == "actix_web" && module == "guard",
                    [_] => local_glob || imports.globbed_from("actix_web"),
                    _ => false,
                };
                let Some(last) = full.last().filter(|_| from_guard) else {
                    return Guard::narrowed();
                };
                let upper = last.to_ascii_uppercase();
                match last.as_str() {
                    "Method" if c.args.len() == 1 => self.method_guard(&c.args[0]),
                    "Any" | "All" if c.args.len() == 1 => self.guard_of(&c.args[0]),
                    _ if c.args.is_empty()
                        && (HTTP_METHODS.contains(&upper.as_str()) || upper == "CONNECT") =>
                    {
                        Guard {
                            methods: Some([upper].into()),
                            narrowed: false,
                        }
                    }
                    _ => Guard::narrowed(),
                }
            }
            syn::Expr::MethodCall(m)
                if m.args.len() == 1 && (m.method == "or" || m.method == "and") =>
            {
                let a = self.guard_of(&m.receiver);
                let b = self.guard_of(&m.args[0]);
                if m.method == "and" {
                    return a.and(&b);
                }
                match (a.methods, b.methods) {
                    (Some(x), Some(y)) if !a.narrowed && !b.narrowed => Guard {
                        methods: Some(x.union(&y).cloned().collect()),
                        narrowed: false,
                    },
                    _ => Guard::narrowed(),
                }
            }
            syn::Expr::Paren(p) => self.guard_of(&p.expr),
            _ => Guard::narrowed(),
        }
    }
}

/// 타입이 이름 `name`인 경로 세그먼트를 담는가(`&mut web::ServiceConfig`).
fn type_mentions(ty: &syn::Type, name: &str) -> bool {
    struct Finder<'n>(&'n str, bool);
    impl Visit<'_> for Finder<'_> {
        fn visit_path(&mut self, p: &syn::Path) {
            if p.segments.iter().any(|s| s.ident == self.0) {
                self.1 = true;
            }
            syn::visit::visit_path(self, p);
        }
    }
    let mut f = Finder(name, false);
    f.visit_type(ty);
    f.1
}

/// `NormalizePath::trim()`·`NormalizePath::new(TrailingSlash::X)`·`::default()`.
fn normalize_of(e: &syn::Expr) -> Option<Normalize> {
    let syn::Expr::Call(c) = e else {
        return None;
    };
    let syn::Expr::Path(p) = &*c.func else {
        return None;
    };
    let segs = path_segments(&p.path);
    let pos = segs.iter().position(|s| s == "NormalizePath")?;
    Some(match segs.get(pos + 1).map(String::as_str) {
        Some("trim") | Some("default") => Normalize::Trim,
        Some("new") => match c.args.first() {
            Some(syn::Expr::Path(a)) => match a
                .path
                .segments
                .last()
                .map(|s| s.ident.to_string())
                .as_deref()
            {
                Some("Trim") => Normalize::Trim,
                Some("Always") => Normalize::Always,
                Some("MergeOnly") => Normalize::MergeOnly,
                _ => Normalize::Unknown,
            },
            _ => Normalize::Unknown,
        },
        _ => Normalize::Unknown,
    })
}

/// 라우트 매크로 속성 하나를 읽는다(codegen route.rs:148-313).
fn parse_macro(
    site: &FnSite,
    attr: &syn::Attribute,
    verb: Option<String>,
) -> Result<MacroReg, String> {
    let args = attr
        .parse_args_with(Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated)
        .map_err(|_| "has arguments the analyzer cannot read".to_string())?;
    let mut iter = args.iter();
    let Some((path, span)) = iter.next().and_then(str_lit) else {
        return Err("has no literal path".to_string());
    };
    let loc = Loc {
        file: site.file.clone(),
        span,
    };
    let mut methods: BTreeSet<String> = verb.into_iter().collect();
    let mut narrowed = false;
    for arg in iter {
        let syn::Expr::Assign(a) = arg else { continue };
        let key = match &*a.left {
            syn::Expr::Path(p) => p.path.get_ident().map(|i| i.to_string()),
            _ => None,
        };
        match key.as_deref() {
            Some("method") => {
                let Some((m, _)) = str_lit(&a.right) else {
                    return Err("has a non-literal method".to_string());
                };
                if !HTTP_METHODS.contains(&m.as_str()) {
                    return Err(format!(
                        "uses method {m}, which the http domain has no verb for"
                    ));
                }
                methods.insert(m);
            }
            Some("guard") => narrowed = true,
            _ => {}
        }
    }
    if methods.iter().any(|m| m == "CONNECT") {
        return Err("is a CONNECT route, which the http domain has no verb for".to_string());
    }
    Ok(MacroReg {
        path: PathArg::Lit(path, loc.clone()),
        loc,
        methods: Some(methods),
        narrowed,
        usr: None,
    })
}

/// 스코프 접두사 결합 — `ResourceDef::root_prefix`는 비어 있지 않은 경로에 앞 `/`를
/// 붙이고(resource.rs:327-329), 안쪽 리소스는 `ensure_leading_slash`(dev.rs:30-47)다.
fn actix_join(prefix: &str, path: &str) -> String {
    if path.is_empty() || path.starts_with('/') {
        format!("{prefix}{path}")
    } else {
        format!("{prefix}/{path}")
    }
}

/// 서비스를 선언·한계로 바꾼다.
struct Emit<'a, 'o> {
    ctx: &'a Ctx<'a>,
    out: &'o mut Output,
    /// 매크로 핸들러 ID → 등록들.
    macros: &'a BTreeMap<String, Vec<MacroReg>>,
    /// base 선언의 접미사 스코프 원소(없으면 스코프 불가).
    bases: Vec<Option<String>>,
    /// 지금까지 편 서비스 항목 수와, 상한을 넘어 멈췄는지.
    visits: usize,
    capped: bool,
}

impl Emit<'_, '_> {
    fn at(&self, loc: &Loc) -> String {
        match self.ctx.locate(loc) {
            Some(l) => format!("{}:{}", l.path, l.line),
            None => "<unknown location>".to_string(),
        }
    }

    /// 서비스 목록을 등록 순서대로 편다. `order`가 있으면 리소스마다 index 하나.
    fn services(
        &mut self,
        svcs: &[Rc<Svc>],
        prefix: &JPath,
        guard: &Guard,
        normalize: Normalize,
        mut order: Option<(&str, &mut u64)>,
    ) {
        for svc in svcs {
            self.visits += 1;
            if self.visits > MAX_EMIT_VISITS {
                self.capped = true;
                return;
            }
            match &**svc {
                Svc::Resource(r) => {
                    let idx = order.as_mut().map(|(g, i)| {
                        let n = **i;
                        **i += 1;
                        (g.to_string(), n)
                    });
                    self.resource_decls(
                        &r.paths,
                        &r.loc,
                        &guard.and(&r.guard),
                        &r.routes,
                        prefix,
                        normalize,
                        idx,
                        None,
                    );
                }
                Svc::Macro(id) => {
                    let regs = self.macro_regs_of(id);
                    for reg in regs {
                        let idx = order.as_mut().map(|(g, i)| {
                            let n = **i;
                            **i += 1;
                            (g.to_string(), n)
                        });
                        self.resource_decls(
                            std::slice::from_ref(&reg.path),
                            &reg.loc,
                            &guard.and(&Guard {
                                methods: reg.methods.clone(),
                                narrowed: reg.narrowed,
                            }),
                            &[RouteVal::any(HandlerRef::Unknown)],
                            prefix,
                            normalize,
                            idx,
                            reg.usr.clone().map(Handler::Usr),
                        );
                    }
                }
                Svc::Scope(s) => {
                    let inner = self.scope_prefix(prefix, &s.prefix);
                    for d in &s.defaults {
                        let text = format!(
                            "a scope default service at {} receives requests under the scope that no route matches",
                            self.at(d)
                        );
                        self.prefix_gap("route-coverage:", text, &inner);
                    }
                    let n = s.normalize.unwrap_or(normalize);
                    let reborrow = order.as_mut().map(|(g, i)| (*g, &mut **i));
                    self.services(&s.services, &inner, &guard.and(&s.guard), n, reborrow);
                }
                Svc::Files { prefix: p } => {
                    let inner = self.scope_prefix(prefix, p);
                    let text = format!(
                        "an actix-files service at {} serves files under its prefix",
                        self.at(p.loc())
                    );
                    self.prefix_gap_methods(
                        "framework-provided-routes:",
                        text,
                        &inner,
                        &["GET", "HEAD"],
                    );
                }
                Svc::Unknown { loc, what } => {
                    let text = format!("{what} at {} may register routes", self.at(loc));
                    self.prefix_gap("route-coverage:", text, prefix);
                }
            }
        }
    }

    /// 매크로 핸들러의 등록 목록.
    fn macro_regs_of(&self, id: &str) -> Vec<MacroReg> {
        self.macros.get(id).cloned().unwrap_or_default()
    }

    /// 스코프 접두사를 잇는다.
    fn scope_prefix(&self, prefix: &JPath, p: &PathArg) -> JPath {
        let raw = JPath::of(p);
        let raw = match raw {
            JPath::Lit(s) if !s.is_empty() && !s.starts_with('/') => JPath::Lit(format!("/{s}")),
            other => other,
        };
        prefix.join(&raw, |a, b| format!("{a}{b}"), p.loc())
    }

    /// 접두사 아래 전부를 덮는 한계.
    fn prefix_gap(&mut self, prefix: &'static str, text: String, path: &JPath) {
        self.prefix_gap_methods(prefix, text, path, &[]);
    }

    fn prefix_gap_methods(
        &mut self,
        prefix: &'static str,
        text: String,
        path: &JPath,
        methods: &[&str],
    ) {
        if let JPath::Lit(raw) = path {
            let raw = if raw.is_empty() { "/" } else { raw.as_str() };
            if let Ok(p) = parse_actix(raw) {
                if let Some(t) = prefix_template(&p.segs) {
                    if t != "/" || !methods.is_empty() {
                        self.out.scoped_gap(
                            prefix,
                            text,
                            ScopeSpec {
                                prefixes: vec![t],
                                methods: methods.iter().map(|m| m.to_string()).collect(),
                                ..Default::default()
                            },
                        );
                        return;
                    }
                }
            }
        }
        self.out.gap(prefix, text);
    }

    /// 리소스 하나(경로 여러 개 × 라우트들)를 선언으로 낸다.
    #[allow(clippy::too_many_arguments)]
    fn resource_decls(
        &mut self,
        paths: &[PathArg],
        loc: &Loc,
        guard: &Guard,
        routes: &[RouteVal],
        prefix: &JPath,
        normalize: Normalize,
        order: Option<(String, u64)>,
        fixed_handler: Option<Handler>,
    ) {
        for p in paths {
            let joined = prefix.join(&JPath::of(p), actix_join, p.loc());
            let (path, anchor) = match &joined {
                JPath::Lit(raw) if raw.is_empty() => continue,
                JPath::Lit(raw) | JPath::Base(raw) => {
                    let base = matches!(joined, JPath::Base(_));
                    let raw = if raw.is_empty() {
                        "/".to_string()
                    } else {
                        raw.clone()
                    };
                    match parse_actix(&raw) {
                        Ok(parsed) => (
                            DeclPath::Template {
                                segs: parsed.segs,
                                empty_tail: parsed
                                    .empty_tail
                                    .then(|| empty_tail_trailing(normalize))
                                    .flatten(),
                            },
                            if base { Anchor::Base } else { Anchor::Root },
                        ),
                        Err(why) => {
                            self.out.gap(
                                "route-coverage:",
                                format!(
                                    "route pattern {raw:?} at {} {why}; the declaration is dynamic",
                                    self.at(loc)
                                ),
                            );
                            (DeclPath::Dynamic(raw.clone()), Anchor::Root)
                        }
                    }
                }
                JPath::Dyn(dl) => {
                    self.out.gap(
                        "route-coverage:",
                        format!(
                            "a route path at {} is not a literal; the declaration is dynamic",
                            self.at(dl)
                        ),
                    );
                    (
                        DeclPath::Dynamic(self.ctx.source_text(&dl.file, dl.span)),
                        Anchor::Root,
                    )
                }
            };
            if anchor == Anchor::Base {
                self.bases.push(match &path {
                    DeclPath::Template { segs, .. } => base_suffix(segs),
                    DeclPath::Dynamic(_) => None,
                });
            }
            let trailing = trailing_of(&path, normalize);
            for r in routes {
                let g = guard.and(&r.guard);
                let methods: Vec<String> = match &g.methods {
                    None => vec!["ANY".to_string()],
                    Some(ms) => {
                        if ms.contains("CONNECT") {
                            self.out.gap(
                                "route-coverage:",
                                format!(
                                    "a CONNECT route at {} has no http-domain method",
                                    self.at(loc)
                                ),
                            );
                        }
                        ms.iter().filter(|m| *m != "CONNECT").cloned().collect()
                    }
                };
                if methods.is_empty() {
                    continue;
                }
                let handler = match &fixed_handler {
                    Some(h) => h.clone(),
                    None => r.handler.resolve(self.ctx),
                };
                self.out.decls.push(Decl {
                    methods,
                    path: path.clone(),
                    anchor,
                    trailing,
                    handler,
                    loc: loc.clone(),
                    order: if anchor == Anchor::Root {
                        order.clone()
                    } else {
                        None
                    },
                    narrowed: g.narrowed,
                });
            }
        }
    }

    /// base 선언 공백 — `unresolved-route-prefix:`와 순서 미상.
    fn finish_bases(&mut self) {
        if self.bases.is_empty() {
            return;
        }
        let n = self.bases.len();
        let scope = self.bases.iter().all(Option::is_some).then(|| {
            let mut suffixes: Vec<String> = self.bases.iter().flatten().cloned().collect();
            suffixes.sort();
            suffixes.dedup();
            ScopeSpec {
                suffixes,
                ..Default::default()
            }
        });
        let texts = [
            (
                "unresolved-route-prefix:",
                format!("{n} route declaration(s) are not registered on an App the analyzer could follow, or sit under a non-literal scope prefix; they are emitted with pathAnchor base"),
            ),
            (
                "route-dispatch-order-unknown:",
                format!("{n} base-anchored route declaration(s) carry no registration order"),
            ),
        ];
        for (prefix, text) in texts {
            match &scope {
                Some(s) => self.out.scoped_gap(prefix, text, s.clone()),
                None => self.out.gap(prefix, text),
            }
        }
    }
}

/// base 선언을 덮는 접미사 스코프 원소.
fn base_suffix(segs: &[Seg]) -> Option<String> {
    if segs.iter().any(|s| matches!(s, Seg::CatchAll)) {
        return None;
    }
    let t = render(segs);
    (t != "/").then_some(t)
}

/// 빈 끝 변형(`/files/`)의 끝 슬래시 판정. Trim은 그 요청을 `/files`로 바꿔 꼬리
/// 파라미터에 닿지 않게 하므로 변형이 없고, Always는 `/files`도 `/files/`로 바꿔 닿게 한다.
fn empty_tail_trailing(n: Normalize) -> Option<Trailing> {
    match n {
        Normalize::None | Normalize::MergeOnly => Some(Trailing::Strict),
        Normalize::Trim => None,
        Normalize::Always => Some(Trailing::Optional),
        Normalize::Unknown => Some(Trailing::Unknown),
    }
}

/// 끝 슬래시 판정 — 정규화 미들웨어가 없으면 엄격(resource.rs 문서 196-208).
fn trailing_of(p: &DeclPath, n: Normalize) -> Trailing {
    let DeclPath::Template { segs, .. } = p else {
        return Trailing::Unknown;
    };
    if matches!(segs.last(), Some(Seg::CatchAll)) {
        return Trailing::Unknown;
    }
    let t = render(segs);
    let ends_slash = t.len() > 1 && t.ends_with('/');
    match n {
        Normalize::None | Normalize::MergeOnly => Trailing::Strict,
        Normalize::Trim if t == "/" => Trailing::Strict,
        Normalize::Trim if !ends_slash => Trailing::Optional,
        Normalize::Always if ends_slash => Trailing::Optional,
        Normalize::Trim | Normalize::Always => Trailing::Strict,
        Normalize::Unknown => Trailing::Unknown,
    }
}
