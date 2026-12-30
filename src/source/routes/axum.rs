//! axum 0.7·0.8 라우터 선언 추출.
//!
//! 규칙과 근거(axum·matchit 소스 줄 번호)는 docs/HTTP-ROUTES.md에 있다. 요약:
//!
//! - 경로 문법은 버전마다 다르다. 0.7(matchit 0.7)은 `:name`·`*name`, 0.8(matchit
//!   0.8)은 `{name}`·`{*name}`과 `{{`·`}}` 이스케이프다. 0.8은 `:`·`*`로 시작하는
//!   세그먼트를 기동 시 panic으로 거부한다.
//! - matchit은 정적 > 파라미터 > catch-all 우선순위와 되돌아가기로 고른다 →
//!   `dispatch: "specificity"`. 끝 슬래시는 엄격하다(`/a`와 `/a/`는 다른 경로).
//! - `nest`는 `path_for_nested_route` 규칙으로 문자열을 잇는다.
//! - 라우터 값은 한 함수 안의 `let`·재대입, 크레이트 함수 호출(반환식)을 따라
//!   정적으로 평가한다. 조건·반복 등록, 외부 함수가 만든 라우터는 한계다.

use super::common::{
    handler_ref, is_api, is_api_in, pat_ident, path_arg, prefix_template, unevaluated_constructors,
    Anchor, CrateFns, Ctx, Decl, DeclPath, FnSite, Handler, HandlerRef, Imports, JPath, Loc,
    Output, PathArg, ScopeSpec, Trailing,
};
use super::flow::{self, Flow, Region};
use super::macros::MacroKind;
use super::scope::{Looked, Scopes, Slot};
use super::template::{normalize_uri_path, render, template_problem, Seg};
use crate::harvest::path_segments;
use proc_macro2::Span;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use syn::spanned::Spanned;
use syn::visit::Visit;

/// 경로 문법 버전이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Version {
    /// matchit 0.7 문법(`:name`·`*name`) — axum 0.7.x(0.6.x도 같은 문법).
    V07,
    /// matchit 0.8 문법(`{name}`·`{*name}`) — axum 0.8.x.
    V08,
}

/// 메서드 라우터 생성자·체인 메서드 이름과 동사다.
const METHOD_FNS: &[(&str, &str)] = &[
    ("get", "GET"),
    ("post", "POST"),
    ("put", "PUT"),
    ("delete", "DELETE"),
    ("patch", "PATCH"),
    ("head", "HEAD"),
    ("options", "OPTIONS"),
    ("trace", "TRACE"),
    ("connect", "CONNECT"),
];

/// 편 항목 수의 상한 — 같은 하위 라우터를 여러 번 nest·merge하면 선언이 곱으로 는다.
const MAX_FLAT_ENTRIES: usize = 20_000;

/// 한 번의 평탄화가 살피는 항목 수의 상한 — 선언이 0건이어도 중첩만으로 지수가 된다.
const MAX_FLATTEN_VISITS: usize = 200_000;

/// 한 크레이트의 axum 라우트를 추출한다.
pub(super) fn extract(ctx: &Ctx, krate: &str, version: Version, out: &mut Output) {
    let fns = ctx.crate_fns(krate);
    let mut ev = Eval {
        ctx,
        fns: &fns,
        memo: BTreeMap::new(),
        stack: Vec::new(),
        imports: BTreeMap::new(),
        cur: Cur::default(),
        scopes: Scopes::default(),
        returns: Vec::new(),
        roots: Vec::new(),
        escaped: Vec::new(),
        root_keys: BTreeSet::new(),
        rooted_fns: BTreeSet::new(),
        param_serves: BTreeMap::new(),
        instantiated: BTreeSet::new(),
        gaps: Vec::new(),
    };
    // 1) 서빙 지점이 있거나 라우터를 만드는 함수를 구문 순서대로 평가한다. 서빙되는
    //    라우터(루트)는 서빙 지점에서 그 시점의 값으로 기록된다.
    let candidates: Vec<String> = fns
        .iter()
        .filter(|(_, sites)| sites.iter().any(|s| ev.is_candidate(s)))
        .map(|(id, _)| id.clone())
        .collect();
    for id in &candidates {
        let _ = ev.eval_fn(id);
    }
    let builders: Vec<String> = candidates
        .iter()
        .filter(|id| fns[*id].iter().any(|s| ev.builds_router(s)))
        .cloned()
        .collect();
    let crate_normalize = normalize_evidence(&fns);
    let mut flat: Vec<(Flat, Normalize, bool)> = Vec::new();
    let mut fl = Flattener::default();
    // 매개변수 라우터를 서빙하지만 호출 지점을 찾지 못한 함수 — 매개변수 자리를 한계로 낸다.
    let unbound: Vec<RouterVal> = ev
        .param_serves
        .iter()
        .filter(|(id, _)| !ev.instantiated.contains(*id))
        .flat_map(|(_, templates)| templates.iter().cloned())
        .collect();
    ev.roots.extend(unbound);
    for root in std::mem::take(&mut ev.roots) {
        let mut own = Vec::new();
        fl.flatten(&root, &mut own);
        flat.extend(own.into_iter().map(|f| (f, root.normalize, false)));
    }
    let escaped = std::mem::take(&mut ev.escaped);
    for r in &escaped {
        fl.mark_consumed(r);
    }
    // 2) 라우터를 만드는 함수 중 서빙되는 라우터에도 다른 라우터 함수에도 쓰이지 않은
    //    것 — 어디에 붙는지 모른다. 먼저 전부 살펴 쓰인 함수를 표시한 뒤 남은 것만 낸다.
    let mut results: Vec<(String, RouterVal)> = Vec::new();
    for id in &builders {
        if let Some(Val::Router(r)) = ev.eval_fn(id) {
            fl.mark_consumed(&r);
            results.push((id.clone(), r));
        } else if !ev.rooted_fns.contains(id) {
            let at = fns[id]
                .first()
                .map(|s| {
                    ev.at(&Loc {
                        file: s.file.clone(),
                        span: s.item.sig.ident.span(),
                    })
                })
                .unwrap_or_default();
            ev.gaps.push(format!(
                "a Router built in the function at {at} is neither returned nor served in a form the analyzer can follow; its routes are not extracted"
            ));
        }
    }
    let unrooted = escaped
        .iter()
        .map(|r| (None, r))
        .chain(results.iter().map(|(id, r)| (Some(id.as_str()), r)));
    for (id, r) in unrooted {
        if id.is_some_and(|id| fl.consumed.contains(id)) || r.entries.is_empty() {
            continue;
        }
        let mut own = Vec::new();
        fl.flatten(r, &mut own);
        for f in &mut own {
            f.path = rebase(std::mem::replace(&mut f.path, JPath::Lit(String::new())));
        }
        // 서빙 지점을 못 찾은 라우터가 정규화 레이어에 감싸였는지는 알 수 없다.
        let normalize = match (r.normalize, crate_normalize) {
            (Normalize::None, false) => Normalize::None,
            (Normalize::None, true) => Normalize::Unknown,
            (other, _) => other,
        };
        flat.extend(own.into_iter().map(|f| (f, normalize, true)));
    }
    for loc in unevaluated_constructors(ctx, krate, "axum", &["Router", "new"])
        .into_iter()
        .chain(unevaluated_constructors(
            ctx,
            krate,
            "axum",
            &["Router", "default"],
        ))
    {
        let at = ctx
            .locate(&loc)
            .map(|l| format!("{}:{}", l.path, l.line))
            .unwrap_or_default();
        out.gap(
            "route-coverage:",
            format!("a Router built inside a method at {at} is not evaluated; its routes are not extracted"),
        );
    }
    let mut gaps = std::mem::take(&mut ev.gaps);
    gaps.sort();
    gaps.dedup();
    for text in gaps {
        out.gap("route-coverage:", text);
    }
    if fl.capped {
        out.gap(
            "route-template-expansion-capped:",
            format!(
                "router flattening stopped at {MAX_FLAT_ENTRIES} entries or {MAX_FLATTEN_VISITS} visited registrations; routers nested or merged repeatedly multiply their routes, so the remaining routes are not extracted"
            ),
        );
    }
    let mut emit = Emit {
        ctx,
        version,
        normalize: Normalize::None,
        out,
        bases: Vec::new(),
        variants: Vec::new(),
    };
    for (f, normalize, unrooted) in &flat {
        emit.normalize = *normalize;
        emit.flat(f, *unrooted);
    }
    emit.drop_shadowed_variants();
    emit.finish_bases();
}

/// 경로 정규화 미들웨어의 효과다(Router 바깥을 감쌀 때만 라우팅 전에 동작한다).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Normalize {
    #[default]
    None,
    Trim,
    Append,
    Unknown,
}

impl Normalize {
    /// 정규화 레이어를 하나 더 감싼다 — 방향이 다르면 결과를 모른다.
    fn then(self, outer: Normalize) -> Normalize {
        match (self, outer) {
            (a, Normalize::None) => a,
            (Normalize::None, b) => b,
            (a, b) if a == b => a,
            _ => Normalize::Unknown,
        }
    }
}

/// 라우터 값 — 등록 순서대로의 항목과, 이 값을 바깥에서 감싼 경로 정규화.
///
/// 항목은 `Rc`로 공유한다. 함수 반환 값을 호출마다 깊은 복사하면 같은 하위 라우터를
/// 두 번 nest하는 함수 사슬에서 값 크기가 지수로 는다. 공유한 항목은 주소로 같은지
/// 볼 수 있어 갈라진 제어 흐름의 공통 앞부분도 싸게 찾는다.
#[derive(Clone, Debug, Default)]
struct RouterVal {
    entries: Vec<Rc<Entry>>,
    normalize: Normalize,
    /// 함수 매개변수로 받은 라우터([`Entry::Param`])가 안에 있다 — 호출 지점의 인자로
    /// 바꿔 넣어야 값이 정해진다.
    params: bool,
}

impl RouterVal {
    /// 같은 등록 목록인가(항목의 주소로 비교한다).
    fn same(&self, other: &RouterVal) -> bool {
        self.normalize == other.normalize
            && self.entries.len() == other.entries.len()
            && self
                .entries
                .iter()
                .zip(&other.entries)
                .all(|(a, b)| Rc::ptr_eq(a, b))
    }

    fn push(&mut self, e: Entry) {
        self.params |= match &e {
            Entry::Param { .. } => true,
            Entry::Nest { inner, .. } | Entry::Merge(inner) | Entry::FromFn { inner, .. } => {
                inner.params
            }
            _ => false,
        };
        self.entries.push(Rc::new(e));
    }

    /// 매개변수 자리를 호출 지점의 인자 값으로 바꾼 라우터.
    fn substitute(
        &self,
        args: &[(Option<Val>, Loc)],
        call: &Loc,
        memo: &mut BTreeMap<*const Entry, Rc<Entry>>,
    ) -> RouterVal {
        if !self.params {
            return self.clone();
        }
        let mut out = RouterVal {
            entries: Vec::new(),
            normalize: self.normalize,
            params: false,
        };
        for entry in &self.entries {
            let key = Rc::as_ptr(entry);
            if let Some(done) = memo.get(&key) {
                out.params |= matches!(&**done, Entry::Param { .. });
                out.entries.push(done.clone());
                continue;
            }
            let replaced = match &**entry {
                Entry::Param { index, .. } => match args.get(*index) {
                    Some((Some(Val::Router(r)), _)) => Entry::Merge(r.clone()),
                    Some((_, loc)) => Entry::Unknown {
                        loc: loc.clone(),
                        what: "a router argument the analyzer could not evaluate".to_string(),
                    },
                    None => Entry::Unknown {
                        loc: call.clone(),
                        what: "a router argument the analyzer could not evaluate".to_string(),
                    },
                },
                Entry::Nest { prefix, inner } if inner.params => Entry::Nest {
                    prefix: prefix.clone(),
                    inner: inner.substitute(args, call, memo),
                },
                Entry::Merge(inner) if inner.params => {
                    Entry::Merge(inner.substitute(args, call, memo))
                }
                Entry::FromFn { id, inner } if inner.params => Entry::FromFn {
                    id: id.clone(),
                    inner: inner.substitute(args, call, memo),
                },
                _ => {
                    out.entries.push(entry.clone());
                    continue;
                }
            };
            let before = out.entries.len();
            out.push(replaced);
            memo.insert(key, out.entries[before].clone());
        }
        out
    }
}

/// 라우터 항목 하나.
#[derive(Clone, Debug)]
enum Entry {
    Route {
        path: PathArg,
        method: MethodVal,
    },
    Nest {
        prefix: PathArg,
        inner: RouterVal,
    },
    NestService {
        prefix: PathArg,
    },
    RouteService {
        path: PathArg,
    },
    Merge(RouterVal),
    /// 크레이트 함수가 돌려준 라우터 — 이 값이 서빙되거나 다른 라우터에 들어가면 그
    /// 함수는 따로 내지 않는다.
    FromFn {
        id: String,
        inner: RouterVal,
    },
    Fallback {
        loc: Loc,
    },
    /// 함수 매개변수로 받은 라우터 — 호출 지점에서 `index`번째 인자로 바뀐다.
    Param {
        index: usize,
        loc: Loc,
    },
    /// 평가하지 못한 라우터 조각(외부 함수·조건 등) — 그 자리의 접두사 아래 한계다.
    Unknown {
        loc: Loc,
        what: String,
    },
}

/// 메서드 라우터 값.
#[derive(Clone, Debug, Default)]
struct MethodVal {
    routes: Vec<Rc<MRoute>>,
    /// 평가하지 못한 메서드 라우터 식이 섞였다.
    unknown: bool,
}

impl MethodVal {
    fn same(&self, other: &MethodVal) -> bool {
        self.unknown == other.unknown
            && self.routes.len() == other.routes.len()
            && self
                .routes
                .iter()
                .zip(&other.routes)
                .all(|(a, b)| Rc::ptr_eq(a, b))
    }

    fn push(&mut self, r: MRoute) {
        self.routes.push(Rc::new(r));
    }
}

/// 메서드 라우터 항목 — `methods`가 None이면 모든 method(ANY)다.
#[derive(Clone, Debug)]
struct MRoute {
    methods: Option<Vec<String>>,
    handler: HandlerRef,
}

/// 평가 값.
#[derive(Clone, Debug)]
enum Val {
    Router(RouterVal),
    Method(MethodVal),
    /// 이미 서빙 지점으로 기록한 서비스(`app.into_make_service()`의 값).
    Served,
}

/// 지금 걷는 함수.
#[derive(Clone, Default)]
struct Cur {
    id: String,
    module: String,
    file: PathBuf,
}

/// 평가기 — 함수 반환 라우터를 기억하고 순환 호출을 막는다.
struct Eval<'a> {
    ctx: &'a Ctx<'a>,
    fns: &'a CrateFns,
    memo: BTreeMap<String, Option<Val>>,
    stack: Vec<String>,
    imports: BTreeMap<String, Rc<Imports>>,
    cur: Cur,
    scopes: Scopes<Val>,
    returns: Vec<Option<Val>>,
    /// 서빙 지점에서 기록한 라우터.
    roots: Vec<RouterVal>,
    /// 기록한 서빙 식의 (읽은 모듈, 파일, 바이트 위치) — 같은 식을 두 번 세지 않는다. 같은 파일을 두 모듈로
    /// 실으면 그 식은 모듈마다의 서빙이다.
    root_keys: BTreeSet<(String, PathBuf, usize)>,
    /// 따라가지 못하는 호출에 넘어간 라우터 — 어디에 붙는지 모른다.
    escaped: Vec<RouterVal>,
    /// 서빙 지점을 가졌거나 라우터를 다른 호출에 넘긴 함수.
    rooted_fns: BTreeSet<String>,
    /// 매개변수로 받은 라우터를 서빙하는 함수와 그 서빙 값 — 호출 지점의 인자로 바꿔
    /// 루트를 만든다(`async fn run(app: Router) { axum::serve(l, app).await }`).
    param_serves: BTreeMap<String, Vec<RouterVal>>,
    /// 호출 지점에서 인자를 받아 풀린 함수 — 풀리지 않은 것만 매개변수째 낸다.
    instantiated: BTreeSet<String>,
    /// `route-coverage:` 한계 문장.
    gaps: Vec<String>,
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
                self.scopes.value(&name).cloned()
            }
            syn::Expr::Call(c) => self.eval_call(c),
            syn::Expr::MethodCall(m) => self.eval_method(m),
            other => {
                flow::children(self, other);
                None
            }
        }
    }

    fn merge(
        &mut self,
        pre: Option<&Val>,
        branches: &[Option<&Val>],
        at: Span,
        region: Region,
    ) -> Option<Val> {
        let routers: Vec<&RouterVal> = branches
            .iter()
            .filter_map(|b| match b {
                Some(Val::Router(r)) => Some(r),
                _ => None,
            })
            .collect();
        let pre_router = match pre {
            Some(Val::Router(r)) => Some(r),
            _ => None,
        };
        if !routers.is_empty() || pre_router.is_some() {
            if routers.len() == branches.len() && routers.windows(2).all(|w| w[0].same(w[1])) {
                return Some(Val::Router(routers[0].clone()));
            }
            // 값이 갈린다 — 공통 앞부분, 가지마다의 나머지, 그리고 한계를 남긴다. 가지의
            // 등록은 조건에 따라 있을 수도 없을 수도 있다.
            let basis: Vec<&RouterVal> = if routers.is_empty() {
                pre_router.into_iter().collect()
            } else {
                routers
            };
            let first = basis[0];
            let mut common = first.entries.len();
            for r in &basis[1..] {
                let shared = first
                    .entries
                    .iter()
                    .zip(&r.entries)
                    .take_while(|(a, b)| Rc::ptr_eq(a, b))
                    .count();
                common = common.min(shared);
            }
            let mut out = RouterVal {
                entries: first.entries[..common].to_vec(),
                normalize: first.normalize,
                params: basis.iter().any(|r| r.params),
            };
            for r in &basis {
                out.entries.extend(r.entries[common..].iter().cloned());
                if r.normalize != out.normalize {
                    out.normalize = Normalize::Unknown;
                }
            }
            let what = match region {
                Region::Branch => "a conditional router registration",
                Region::Loop => "a repeated router registration",
                Region::Deferred => "a router changed inside a closure or async block",
                Region::Cfg => "a router function with cfg-dependent definitions",
            };
            out.push(Entry::Unknown {
                loc: self.loc(at),
                what: what.to_string(),
            });
            return Some(Val::Router(out));
        }
        let methods: Vec<&MethodVal> = branches
            .iter()
            .filter_map(|b| match b {
                Some(Val::Method(m)) => Some(m),
                _ => None,
            })
            .collect();
        if !methods.is_empty() || matches!(pre, Some(Val::Method(_))) {
            if methods.len() == branches.len() && methods.windows(2).all(|w| w[0].same(w[1])) {
                return Some(Val::Method(methods[0].clone()));
            }
            let mut out = MethodVal {
                routes: Vec::new(),
                unknown: true,
            };
            for m in methods {
                for r in &m.routes {
                    if !out.routes.iter().any(|x| Rc::ptr_eq(x, r)) {
                        out.routes.push(r.clone());
                    }
                }
            }
            return Some(Val::Method(out));
        }
        None
    }

    fn macro_kind(&self, m: &syn::Macro) -> MacroKind {
        self.ctx.macro_kind(&self.cur.module, m)
    }

    fn opaque_macro(&mut self, m: &syn::Macro) {
        // 펼치지 않는 매크로 안에서 추적 중인 라우터나 서빙 호출이 쓰였으면 놓쳤을 수 있다.
        let touches = m.tokens.clone().into_iter().any(|t| {
            token_mentions(&t, &mut |name| {
                name == "serve"
                    || name == "into_make_service"
                    || name == "into_make_service_with_connect_info"
                    || self.scopes.value(name).is_some()
            })
        });
        if touches {
            let at = self.at(&self.loc(m.span()));
            self.gaps.push(format!(
                "a macro at {at} is not expanded; a router used or served inside it is not followed"
            ));
        }
    }
}

/// 토큰(그룹 안까지)에 조건을 만족하는 식별자가 있는가.
fn token_mentions(t: &proc_macro2::TokenTree, hit: &mut dyn FnMut(&str) -> bool) -> bool {
    match t {
        proc_macro2::TokenTree::Ident(i) => hit(&i.to_string()),
        proc_macro2::TokenTree::Group(g) => g.stream().into_iter().any(|t| token_mentions(&t, hit)),
        _ => false,
    }
}

impl<'a> Eval<'a> {
    /// 모듈의 `use` 표(캐시).
    fn imports(&mut self, module: &str) -> Rc<Imports> {
        if let Some(i) = self.imports.get(module) {
            return i.clone();
        }
        let groups = self.ctx.parts.module_items(module);
        let imports = Rc::new(Imports::of(&groups));
        self.imports.insert(module.to_string(), imports.clone());
        imports
    }

    /// 지금 함수의 스코프에서 경로가 axum API(`tail`로 끝나는 axum 경로)인가.
    fn is_axum(&mut self, segs: &[String], tail: &[&str]) -> bool {
        let module = self.cur.module.clone();
        let imports = self.imports(&module);
        is_api_in(&self.scopes, &imports, segs, "axum", tail)
    }

    fn loc(&self, span: Span) -> Loc {
        Loc {
            file: self.cur.file.clone(),
            span,
        }
    }

    /// `파일:줄` 표기.
    fn at(&self, loc: &Loc) -> String {
        match self.ctx.locate(loc) {
            Some(l) => format!("{}:{}", l.path, l.line),
            None => "<unknown location>".to_string(),
        }
    }

    /// 함수가 평가할 가치가 있는가 — 라우터를 만들거나 서빙 지점을 가진다.
    fn is_candidate(&mut self, site: &FnSite) -> bool {
        self.builds_router(site) || has_serve_point(site)
    }

    /// 함수가 `Router::new()`·`Router::default()`를 부르는가(라우터를 만드는 함수 후보).
    fn builds_router(&mut self, site: &FnSite) -> bool {
        struct Finder<'b> {
            imports: &'b Imports,
            found: bool,
        }
        impl Visit<'_> for Finder<'_> {
            fn visit_expr_call(&mut self, c: &syn::ExprCall) {
                if let syn::Expr::Path(p) = &*c.func {
                    let segs = path_segments(&p.path);
                    if is_api(self.imports, &segs, "axum", &["Router", "new"])
                        || is_api(self.imports, &segs, "axum", &["Router", "default"])
                    {
                        self.found = true;
                    }
                }
                syn::visit::visit_expr_call(self, c);
            }
            fn visit_item_use(&mut self, u: &syn::ItemUse) {
                // 블록 안에서 axum을 들여오면 모듈 표로는 판정할 수 없다 — 후보로 둔다.
                let mut local = Imports::default();
                local.add(u);
                if local.globbed_from("axum") || local.binding("Router").is_some() {
                    self.found = true;
                }
            }
        }
        // 라우터를 받아 등록을 더하는 함수도 라우터를 만드는 함수다.
        if site.item.sig.inputs.iter().any(|i| match i {
            syn::FnArg::Typed(t) => is_router_type(&t.ty),
            syn::FnArg::Receiver(_) => false,
        }) {
            return true;
        }
        let imports = self.imports(&site.module);
        let mut f = Finder {
            imports: &imports,
            found: false,
        };
        f.visit_block(&site.item.block);
        f.found
    }

    /// 크레이트 함수의 반환 값을 평가한다(기억·순환 방지). `#[cfg]`로 갈린 동명 정의는
    /// 모두 평가해 합친다.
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
            results.push(self.eval_site(site));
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

    /// 함수 정의 하나를 구문 순서대로 걷는다.
    fn eval_site(&mut self, site: &FnSite) -> Option<Val> {
        let saved_cur = std::mem::replace(&mut self.cur, Cur::of(site));
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_returns = std::mem::take(&mut self.returns);
        // 이 함수의 코드를 감싸는 조건 — 블록 안 선언의 `#[cfg]`를 여기에 견준다.
        let own = crate::modtree::cfg_of(&site.item.attrs);
        for cfg in self.ctx.module_cfgs(&site.module).into_iter().chain(own) {
            self.scopes.enter_cfg(cfg);
        }
        self.scopes.push();
        for (index, input) in site.item.sig.inputs.iter().enumerate() {
            let syn::FnArg::Typed(t) = input else {
                continue;
            };
            self.scopes.bind_pat(&t.pat);
            // 라우터를 받는 매개변수는 호출 지점의 인자로 바뀔 자리로 따라간다.
            if let (Some(name), true) = (pat_ident(&t.pat), is_router_type(&t.ty)) {
                let mut r = RouterVal::default();
                r.push(Entry::Param {
                    index,
                    loc: self.loc(t.pat.span()),
                });
                self.scopes.bind(name, Slot::Val(Val::Router(r)));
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

    /// 인자를 효과(서빙 지점·대입)만 보고 걷는다.
    fn effects<'e>(&mut self, args: impl IntoIterator<Item = &'e syn::Expr>) {
        for a in args {
            flow::eval(self, a);
        }
    }

    /// 따라가지 못하는 호출의 인자를 걷는다 — 라우터가 넘어가면 거기서 서빙될 수 있다.
    ///
    /// 경로 정규화로 감싼 서비스는 서빙하려고 만든 값이니 서빙되는 라우터로 센다. 그냥
    /// 라우터는 어디에 붙는지 모르는 라우터로 남긴다 — 버리면 그 등록이 조용히 사라진다.
    fn escaping<'e>(&mut self, args: impl IntoIterator<Item = &'e syn::Expr>) {
        for a in args {
            let Some(Val::Router(r)) = flow::eval(self, a) else {
                continue;
            };
            let key = (
                self.cur.module.clone(),
                self.cur.file.clone(),
                a.span().byte_range().start,
            );
            if !self.root_keys.insert(key) {
                continue;
            }
            self.rooted_fns.insert(self.cur.id.clone());
            if r.normalize == Normalize::None {
                self.escaped.push(r);
            } else {
                self.roots.push(r);
            }
        }
    }

    /// 서빙 지점 — 이 시점의 라우터 값을 루트로 기록한다.
    fn serve_point(&mut self, service: &syn::Expr, at: Span) {
        let value = flow::eval(self, service);
        match value {
            Some(Val::Router(r)) => {
                let key = (
                    self.cur.module.clone(),
                    self.cur.file.clone(),
                    service.span().byte_range().start,
                );
                if self.root_keys.insert(key) {
                    if r.params {
                        self.param_serves
                            .entry(self.cur.id.clone())
                            .or_default()
                            .push(r);
                    } else {
                        self.roots.push(r);
                    }
                }
                self.rooted_fns.insert(self.cur.id.clone());
            }
            Some(Val::Served) => {
                self.rooted_fns.insert(self.cur.id.clone());
            }
            _ => {
                let at = self.at(&self.loc(at));
                self.gaps.push(format!(
                    "the service served at {at} could not be evaluated; the routes it serves are not attributed to a served router"
                ));
            }
        }
    }

    /// 함수 호출 — `Router::new()`, 메서드 라우터 생성자, 서빙, 크레이트 함수.
    fn eval_call(&mut self, c: &syn::ExprCall) -> Option<Val> {
        let syn::Expr::Path(p) = &*c.func else {
            flow::eval(self, &c.func);
            self.effects(&c.args);
            return None;
        };
        let segs = path_segments(&p.path);
        // 지역 이름(클로저·지역 fn)을 부르면 모듈의 동명 함수가 아니다.
        let target = match self.scopes.lookup(&segs) {
            Looked::Slot(_) | Looked::Shadowed => {
                self.escaping(&c.args);
                return None;
            }
            Looked::Use(full) => full,
            Looked::Free => segs.clone(),
        };
        if c.args.len() == 1 && (p.path.is_ident("Ok") || p.path.is_ident("Some")) {
            return flow::eval(self, &c.args[0]);
        }
        if c.args.len() == 1 && matches!(segs.last().map(String::as_str), Some("drop" | "forget")) {
            // 버린 라우터는 어디에도 서빙되지 않는다.
            self.effects(&c.args);
            return None;
        }
        // 크레이트 함수가 먼저다 — 사용자가 `get`이라는 함수를 정의했을 수 있다.
        let module = self.cur.module.clone();
        if let Some(id) = self.ctx.resolve_item(&module, &target) {
            if self.fns.contains_key(&id) {
                // 라우터를 돌려주지 않는 크레이트 함수면 아래 axum API 판정으로 넘긴다.
                let result = self.eval_fn(&id);
                let templates = self.param_serves.get(&id).cloned().unwrap_or_default();
                let takes_router =
                    !templates.is_empty() || matches!(&result, Some(Val::Router(r)) if r.params);
                if takes_router {
                    // 라우터를 매개변수로 받는 함수 — 인자 값을 매개변수 자리에 넣는다.
                    let args: Vec<(Option<Val>, Loc)> = c
                        .args
                        .iter()
                        .map(|a| (flow::eval(self, a), self.loc(a.span())))
                        .collect();
                    let call = self.loc(c.span());
                    self.instantiated.insert(id.clone());
                    for (n, template) in templates.iter().enumerate() {
                        let root = template.substitute(&args, &call, &mut BTreeMap::new());
                        let key = (
                            self.cur.module.clone(),
                            self.cur.file.clone(),
                            c.span().byte_range().start + n,
                        );
                        if !self.root_keys.insert(key) {
                            continue;
                        }
                        self.rooted_fns.insert(self.cur.id.clone());
                        if root.params {
                            self.param_serves
                                .entry(self.cur.id.clone())
                                .or_default()
                                .push(root);
                        } else {
                            self.roots.push(root);
                        }
                    }
                    return match result {
                        Some(Val::Router(inner)) => {
                            let inner = inner.substitute(&args, &call, &mut BTreeMap::new());
                            let mut r = RouterVal {
                                normalize: inner.normalize,
                                ..RouterVal::default()
                            };
                            r.push(Entry::FromFn { id, inner });
                            Some(Val::Router(r))
                        }
                        other => other,
                    };
                }
                match result {
                    Some(Val::Router(inner)) => {
                        self.escaping(&c.args);
                        let mut r = RouterVal {
                            normalize: inner.normalize,
                            ..RouterVal::default()
                        };
                        r.push(Entry::FromFn { id, inner });
                        return Some(Val::Router(r));
                    }
                    Some(Val::Method(mv)) => {
                        self.escaping(&c.args);
                        return Some(Val::Method(mv));
                    }
                    _ => {}
                }
            }
        }
        if self.is_axum(&segs, &["Router", "new"]) || self.is_axum(&segs, &["Router", "default"]) {
            return Some(Val::Router(RouterVal::default()));
        }
        if self.is_axum(&segs, &["MethodRouter", "new"]) {
            return Some(Val::Method(MethodVal::default()));
        }
        if self.is_axum(&segs, &["serve"]) && c.args.len() == 2 {
            flow::eval(self, &c.args[0]);
            self.serve_point(&c.args[1], c.span());
            return Some(Val::Served);
        }
        let name = segs.last()?.clone();
        if is_make_service(&name) && c.args.len() == 1 {
            // UFCS — `ServiceExt::<Request>::into_make_service(svc)`.
            self.serve_point(&c.args[0], c.span());
            return Some(Val::Served);
        }
        if segs.iter().any(|s| s == "NormalizePath") && c.args.len() == 1 {
            // `NormalizePath::trim_trailing_slash(router)` — 라우터 바깥을 감싼다.
            return match flow::eval(self, &c.args[0]) {
                Some(Val::Router(mut r)) => {
                    r.normalize = r.normalize.then(normalize_mode(&c.func));
                    Some(Val::Router(r))
                }
                other => other,
            };
        }
        if self.is_axum(&segs, &[name.as_str()]) {
            let mut mv = MethodVal::default();
            let args: Vec<&syn::Expr> = c.args.iter().collect();
            if self.apply_method(&mut mv, &name, &args) {
                return Some(Val::Method(mv));
            }
        }
        self.escaping(&c.args);
        None
    }

    /// 체인 메서드 — 수신자 값에 등록을 더한다.
    fn eval_method(&mut self, m: &syn::ExprMethodCall) -> Option<Val> {
        let name = m.method.to_string();
        let args: Vec<&syn::Expr> = m.args.iter().collect();
        if is_make_service(&name) {
            self.serve_point(&m.receiver, m.span());
            return Some(Val::Served);
        }
        if let [inner] = args.as_slice() {
            // 레이어가 서비스를 감싸는 모양 — 정규화 레이어면 그 라우터에만 효과를 싣는다.
            if name == "layer" && chain_root_mentions(&m.receiver, "NormalizePathLayer") {
                return match flow::eval(self, inner) {
                    Some(Val::Router(mut r)) => {
                        r.normalize = r.normalize.then(normalize_mode(&m.receiver));
                        Some(Val::Router(r))
                    }
                    other => other,
                };
            }
            if name == "service" && chain_root_mentions(&m.receiver, "ServiceBuilder") {
                return match flow::eval(self, inner) {
                    Some(Val::Router(mut r)) => {
                        let mut chain: &syn::Expr = &m.receiver;
                        while let syn::Expr::MethodCall(mc) = chain {
                            if mc.method == "layer" {
                                if let Some(arg) = mc
                                    .args
                                    .first()
                                    .filter(|a| mentions(a, "NormalizePathLayer"))
                                {
                                    r.normalize = r.normalize.then(normalize_mode(arg));
                                }
                            }
                            chain = &mc.receiver;
                        }
                        Some(Val::Router(r))
                    }
                    other => other,
                };
            }
        }
        match flow::eval(self, &m.receiver) {
            Some(Val::Router(mut r)) => {
                self.apply_router(&mut r, &name, &args);
                Some(Val::Router(r))
            }
            Some(Val::Method(mut mv)) => {
                // 레이어·상태 등 등록을 바꾸지 않는 메서드는 투명하다.
                self.apply_method(&mut mv, &name, &args);
                Some(Val::Method(mv))
            }
            Some(Val::Served) => {
                self.effects(args);
                Some(Val::Served)
            }
            None => {
                // 모르는 수신자 — `SomeLayer::new().layer(router)`는 라우트를 바꾸지 않고
                // 라우터를 감싼다. 그 밖의 인자는 효과만 본다.
                if let ("layer", [inner]) = (name.as_str(), args.as_slice()) {
                    return match flow::eval(self, inner) {
                        Some(Val::Router(r)) => Some(Val::Router(r)),
                        _ => None,
                    };
                }
                self.escaping(args);
                None
            }
        }
    }

    /// Router 체인 메서드 하나를 적용한다. 모르는 메서드(`layer`·`with_state` 등)는 투명.
    fn apply_router(&mut self, r: &mut RouterVal, name: &str, args: &[&syn::Expr]) {
        let module = self.cur.module.clone();
        let file = self.cur.file.clone();
        match (name, args) {
            ("route", [p, mr]) => {
                let path = path_arg(self.ctx, &self.scopes, &module, &file, p);
                let method = match flow::eval(self, mr) {
                    Some(Val::Method(mv)) => mv,
                    _ => MethodVal {
                        routes: Vec::new(),
                        unknown: true,
                    },
                };
                r.push(Entry::Route { path, method });
            }
            ("nest", [p, inner]) => {
                let prefix = path_arg(self.ctx, &self.scopes, &module, &file, p);
                let inner = match flow::eval(self, inner) {
                    Some(Val::Router(ir)) => ir,
                    _ => {
                        let mut unknown = RouterVal::default();
                        unknown.push(Entry::Unknown {
                            loc: self.loc(inner.span()),
                            what: "a nested router the analyzer could not evaluate".to_string(),
                        });
                        unknown
                    }
                };
                r.push(Entry::Nest { prefix, inner });
            }
            ("merge", [inner]) => match flow::eval(self, inner) {
                Some(Val::Router(ir)) => r.push(Entry::Merge(ir)),
                _ => r.push(Entry::Unknown {
                    loc: self.loc(inner.span()),
                    what: "a merged router the analyzer could not evaluate".to_string(),
                }),
            },
            ("nest_service", [p, svc]) => {
                self.effects([*svc]);
                r.push(Entry::NestService {
                    prefix: path_arg(self.ctx, &self.scopes, &module, &file, p),
                });
            }
            ("route_service", [p, svc]) => {
                self.effects([*svc]);
                r.push(Entry::RouteService {
                    path: path_arg(self.ctx, &self.scopes, &module, &file, p),
                });
            }
            ("fallback" | "fallback_service", [h]) => r.push(Entry::Fallback {
                loc: self.loc(h.span()),
            }),
            _ => {}
        }
    }

    /// 메서드 라우터 생성자·체인 메서드를 적용한다. 등록을 바꿨으면 true.
    fn apply_method(&mut self, mv: &mut MethodVal, name: &str, args: &[&syn::Expr]) -> bool {
        let verb = |n: &str| {
            METHOD_FNS
                .iter()
                .find(|(f, _)| *f == n)
                .map(|(_, v)| v.to_string())
        };
        let module = self.cur.module.clone();
        let file = self.cur.file.clone();
        let service = name.strip_suffix("_service");
        match (name, args) {
            ("any", [h]) | ("fallback", [h]) => mv.push(MRoute {
                methods: None,
                handler: handler_ref(&self.scopes, &module, &file, h),
            }),
            ("on", [filter, h]) => {
                let methods = self.method_filter(filter);
                // 필터를 읽지 못하면 동사를 지어내지 않는다 — ANY로 두고 한계를 남긴다.
                mv.unknown |= methods.is_none();
                mv.push(MRoute {
                    methods,
                    handler: handler_ref(&self.scopes, &module, &file, h),
                });
            }
            ("on_service", [filter, _]) => {
                let methods = self.method_filter(filter);
                mv.unknown |= methods.is_none();
                mv.push(MRoute {
                    methods,
                    handler: HandlerRef::Unknown,
                });
            }
            ("any_service" | "fallback_service", [_]) => mv.push(MRoute {
                methods: None,
                handler: HandlerRef::Unknown,
            }),
            ("merge", [other]) => match flow::eval(self, other) {
                Some(Val::Method(o)) => {
                    mv.routes.extend(o.routes);
                    mv.unknown |= o.unknown;
                }
                _ => mv.unknown = true,
            },
            (n, [h]) if verb(n).is_some() => mv.push(MRoute {
                methods: verb(n).map(|v| vec![v]),
                handler: handler_ref(&self.scopes, &module, &file, h),
            }),
            (_, [_]) if service.and_then(verb).is_some() => mv.push(MRoute {
                methods: service.and_then(verb).map(|v| vec![v]),
                handler: HandlerRef::Unknown,
            }),
            _ => return false,
        }
        true
    }

    /// `MethodFilter::GET.or(MethodFilter::POST)` 같은 필터의 동사들. 모르면 None.
    ///
    /// 이름의 마지막 철자로 정하지 않는다 — `const GET: MethodFilter = MethodFilter::POST;`의
    /// 동사는 POST다. 경로를 `use`로 펼쳐 axum의 `MethodFilter` 상수인지 확인하고, 크레이트
    /// 상수면 초기식을 제한된 깊이로 따라간다.
    fn method_filter(&mut self, e: &syn::Expr) -> Option<Vec<String>> {
        let module = self.cur.module.clone();
        self.filter_expr(&module, e, true, 0)
    }

    fn filter_expr(
        &mut self,
        module: &str,
        e: &syn::Expr,
        local: bool,
        depth: usize,
    ) -> Option<Vec<String>> {
        match e {
            syn::Expr::Paren(p) => self.filter_expr(module, &p.expr, local, depth),
            syn::Expr::Group(g) => self.filter_expr(module, &g.expr, local, depth),
            syn::Expr::MethodCall(m) if m.method == "or" && m.args.len() == 1 => {
                let mut a = self.filter_expr(module, &m.receiver, local, depth)?;
                a.extend(self.filter_expr(module, &m.args[0], local, depth)?);
                a.sort();
                a.dedup();
                Some(a)
            }
            syn::Expr::Path(p) if p.qself.is_none() => {
                let segs = path_segments(&p.path);
                // 초기식을 따라간 상수의 모듈에서는 지금 함수의 지역 이름이 보이지 않는다.
                let (target, globbed) = if local {
                    match self.scopes.lookup(&segs) {
                        Looked::Slot(_) | Looked::Shadowed => return None,
                        Looked::Use(full) => (full, false),
                        Looked::Free => (segs, self.scopes.globbed_from("axum")),
                    }
                } else {
                    (segs, false)
                };
                let imports = self.imports(module);
                let full = imports.expand(&target);
                if let [.., ty, verb] = full.as_slice() {
                    let known = METHOD_FNS.iter().any(|(_, v)| v == verb);
                    let from_axum = full[0] == "axum"
                        || (full.len() == 2 && (globbed || imports.globbed_from("axum")));
                    if ty == "MethodFilter" && known && from_axum {
                        return Some(vec![verb.clone()]);
                    }
                }
                if depth >= 8 {
                    return None;
                }
                // 선언이 `#[cfg]`로 갈렸으면 모든 선언이 같은 동사 집합이어야 한다 — 하나라도 다르거나 읽지 못하면
                // 동사를 지어내지 않는다.
                let (inits, home) = self.ctx.const_exprs(module, &target)?;
                let home = home.to_string();
                let mut verbs: Option<Vec<String>> = None;
                for init in inits {
                    let found = self.filter_expr(&home, init, false, depth + 1)?;
                    if verbs.as_ref().is_some_and(|seen| *seen != found) {
                        return None;
                    }
                    verbs = Some(found);
                }
                verbs
            }
            _ => None,
        }
    }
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

/// 매개변수 타입이 라우터인가 — `Router`·`Router<S>`·`axum::Router`(참조는 아니다: 빌려
/// 준 라우터에는 등록을 더할 수 없다).
fn is_router_type(ty: &syn::Type) -> bool {
    match ty {
        syn::Type::Path(p) => p.path.segments.last().is_some_and(|s| s.ident == "Router"),
        syn::Type::Paren(p) => is_router_type(&p.elem),
        _ => false,
    }
}

/// 서비스를 make-service로 바꾸는 메서드 이름인가 — 서버에 넘기기 직전의 서빙 지점이다.
fn is_make_service(name: &str) -> bool {
    name == "into_make_service" || name == "into_make_service_with_connect_info"
}

/// 함수 본문에 서빙 지점(`serve(..)`·`into_make_service`)처럼 보이는 호출이 있는가.
fn has_serve_point(site: &FnSite) -> bool {
    struct Finder(bool);
    impl Visit<'_> for Finder {
        fn visit_path(&mut self, p: &syn::Path) {
            if p.segments
                .last()
                .is_some_and(|s| s.ident == "serve" || is_make_service(&s.ident.to_string()))
            {
                self.0 = true;
            }
            syn::visit::visit_path(self, p);
        }
        fn visit_expr_method_call(&mut self, m: &syn::ExprMethodCall) {
            if is_make_service(&m.method.to_string()) {
                self.0 = true;
            }
            syn::visit::visit_expr_method_call(self, m);
        }
        fn visit_macro(&mut self, m: &syn::Macro) {
            // 매크로 인자는 syn이 식으로 걷지 않는다.
            if m.tokens
                .clone()
                .into_iter()
                .any(|t| token_mentions(&t, &mut |n| n == "serve" || is_make_service(n)))
            {
                self.0 = true;
            }
        }
    }
    let mut f = Finder(false);
    f.visit_block(&site.item.block);
    f.0
}

/// 라우터 값을 (결합된 경로, 항목) 목록으로 펴는 일 — 예산과 빈 하위 트리 기억을 든다.
#[derive(Default)]
struct Flattener {
    /// 서빙되는 라우터나 다른 라우터 함수의 반환 값에 들어간 라우터 함수.
    consumed: BTreeSet<String>,
    /// 펴도 항목이 없다고 확인한 항목(주소) — 같은 하위 라우터를 다시 내려가지 않는다.
    empty: BTreeSet<*const Entry>,
    /// 쓰인 함수를 표시하며 이미 지난 항목(주소).
    marked: BTreeSet<*const Entry>,
    emitted: usize,
    visits: usize,
    capped: bool,
}

impl Flattener {
    /// 라우터 값에 들어 있는 라우터 함수를 쓰인 것으로 표시한다(값 자신은 빼고).
    fn mark_consumed(&mut self, r: &RouterVal) {
        for entry in &r.entries {
            if !self.marked.insert(Rc::as_ptr(entry)) {
                continue;
            }
            match &**entry {
                Entry::FromFn { id, inner } => {
                    self.consumed.insert(id.clone());
                    self.mark_consumed(inner);
                }
                Entry::Nest { inner, .. } | Entry::Merge(inner) => self.mark_consumed(inner),
                _ => {}
            }
        }
    }

    /// 라우터 값을 편다. nest 접두사는 axum과 같은 규칙(`path_for_nested_route`)으로
    /// 안쪽 경로에 잇는다. 예산을 넘으면 멈추고 `capped`를 세운다.
    fn flatten(&mut self, r: &RouterVal, out: &mut Vec<Flat>) {
        for entry in &r.entries {
            if self.capped {
                return;
            }
            self.visits += 1;
            if self.visits > MAX_FLATTEN_VISITS || self.emitted > MAX_FLAT_ENTRIES {
                self.capped = true;
                return;
            }
            let ptr = Rc::as_ptr(entry);
            if self.empty.contains(&ptr) {
                continue;
            }
            let before = out.len();
            match &**entry {
                Entry::Route { path, method } => out.push(Flat {
                    path: JPath::of(path),
                    kind: FlatKind::Route(method.clone(), path.loc().clone()),
                }),
                Entry::RouteService { path } => out.push(Flat {
                    path: JPath::of(path),
                    kind: FlatKind::RouteService(path.loc().clone()),
                }),
                Entry::NestService { prefix } => out.push(Flat {
                    path: JPath::of(prefix),
                    kind: FlatKind::NestService(prefix.loc().clone()),
                }),
                Entry::Fallback { loc } => out.push(Flat {
                    path: JPath::Lit("/".to_string()),
                    kind: FlatKind::Fallback(loc.clone(), false),
                }),
                Entry::Unknown { loc, what } => out.push(Flat {
                    path: JPath::Lit("/".to_string()),
                    kind: FlatKind::Unknown(loc.clone(), what.clone()),
                }),
                Entry::Param { loc, .. } => out.push(Flat {
                    path: JPath::Lit("/".to_string()),
                    kind: FlatKind::Unknown(
                        loc.clone(),
                        "a router passed in as a function parameter".to_string(),
                    ),
                }),
                Entry::Merge(inner) => self.flatten(inner, out),
                Entry::FromFn { id, inner } => {
                    self.consumed.insert(id.clone());
                    self.flatten(inner, out);
                }
                Entry::Nest { prefix, inner } => {
                    let mut own = Vec::new();
                    self.flatten(inner, &mut own);
                    let p = JPath::of(prefix);
                    for mut f in own {
                        f.kind = f.kind.nested();
                        let prefix_item = f.kind.is_prefix_item();
                        let glue = |a: &str, b: &str| {
                            if prefix_item {
                                nest_prefix_join(a, b)
                            } else {
                                path_for_nested_route(a, b)
                            }
                        };
                        f.path = p.join(&f.path, glue, f.kind.loc());
                        out.push(f);
                    }
                }
            }
            let added = out.len() - before;
            if added == 0 && !self.capped {
                self.empty.insert(ptr);
            }
            // 중첩 안에서 센 항목은 바깥에서 다시 세지 않는다 — 잎 항목만 센다.
            if matches!(
                &**entry,
                Entry::Route { .. }
                    | Entry::RouteService { .. }
                    | Entry::NestService { .. }
                    | Entry::Fallback { .. }
                    | Entry::Param { .. }
                    | Entry::Unknown { .. }
            ) {
                self.emitted += added;
            }
        }
    }
}

/// 식이 이름 `name`을 경로 세그먼트나 메서드 이름으로 담는가 — 레이어 판별용.
fn mentions(e: &syn::Expr, name: &str) -> bool {
    struct Finder<'n>(&'n str, bool);
    impl Visit<'_> for Finder<'_> {
        fn visit_path(&mut self, p: &syn::Path) {
            if p.segments.iter().any(|s| s.ident == self.0) {
                self.1 = true;
            }
            syn::visit::visit_path(self, p);
        }
        fn visit_expr_method_call(&mut self, m: &syn::ExprMethodCall) {
            if m.method == self.0 {
                self.1 = true;
            }
            syn::visit::visit_expr_method_call(self, m);
        }
    }
    let mut f = Finder(name, false);
    f.visit_expr(e);
    f.1
}

/// 메서드 체인의 뿌리가 경로에 `name`을 담은 호출인가(`NormalizePathLayer::…()`).
fn chain_root_mentions(e: &syn::Expr, name: &str) -> bool {
    let mut root = e;
    while let syn::Expr::MethodCall(mc) = root {
        root = &mc.receiver;
    }
    matches!(root, syn::Expr::Call(c) if matches!(&*c.func,
        syn::Expr::Path(p) if p.path.segments.iter().any(|s| s.ident == name)))
}

/// 정규화 레이어 식의 방향 — 둘 다 보이거나 어느 쪽도 아니면 모른다.
fn normalize_mode(e: &syn::Expr) -> Normalize {
    match (
        mentions(e, "trim_trailing_slash"),
        mentions(e, "append_trailing_slash"),
    ) {
        (true, false) => Normalize::Trim,
        (false, true) => Normalize::Append,
        _ => Normalize::Unknown,
    }
}

/// axum `path_for_nested_route`(0.7.9 path_router.rs:496, 0.8.9 path_router.rs:535).
fn path_for_nested_route(prefix: &str, path: &str) -> String {
    if prefix.ends_with('/') {
        format!("{prefix}{}", path.trim_start_matches('/'))
    } else if path == "/" {
        prefix.to_string()
    } else {
        format!("{prefix}{path}")
    }
}

/// 접두사 자리 항목(중첩 fallback·nest_service)의 접두사 결합 — 안쪽 접두사가
/// `/`면 바깥 접두사 그대로다.
fn nest_prefix_join(prefix: &str, inner: &str) -> String {
    if inner == "/" {
        prefix.to_string()
    } else {
        path_for_nested_route(prefix, inner)
    }
}

/// 루트에서 닿지 않은 라우터의 경로는 알 수 없는 접두사 뒤다.
fn rebase(p: JPath) -> JPath {
    match p {
        JPath::Lit(s) => JPath::Base(s),
        other => other,
    }
}

/// 편 항목 하나.
#[derive(Clone, Debug)]
struct Flat {
    path: JPath,
    kind: FlatKind,
}

/// 편 항목의 종류 — bool은 nest 아래(접두사 자리)인지다.
#[derive(Clone, Debug)]
enum FlatKind {
    Route(MethodVal, Loc),
    RouteService(Loc),
    NestService(Loc),
    Fallback(Loc, bool),
    Unknown(Loc, String),
}

impl FlatKind {
    /// nest 안으로 들어간 항목 표시.
    fn nested(self) -> FlatKind {
        match self {
            FlatKind::Fallback(l, _) => FlatKind::Fallback(l, true),
            other => other,
        }
    }

    /// 항목의 소스 위치.
    fn loc(&self) -> &Loc {
        match self {
            FlatKind::Route(_, l)
            | FlatKind::RouteService(l)
            | FlatKind::NestService(l)
            | FlatKind::Fallback(l, _)
            | FlatKind::Unknown(l, _) => l,
        }
    }

    /// 경로가 아니라 접두사를 뜻하는 항목인가.
    fn is_prefix_item(&self) -> bool {
        matches!(
            self,
            FlatKind::NestService(_) | FlatKind::Fallback(..) | FlatKind::Unknown(..)
        )
    }
}

/// 크레이트 어디든 경로 정규화 레이어가 서비스를 감싸는 모양이 있는가.
///
/// 효과는 서빙 지점에서 감싼 라우터에만 싣는다([`RouterVal::normalize`]) — 크레이트
/// 전체의 출현 횟수로 정하면 무관한 라우터의 끝 슬래시 규칙까지 바뀐다. 이 증거는
/// 서빙 지점을 찾지 못한 라우터의 끝 슬래시를 `strict`로 단정하지 않는 데만 쓴다.
fn normalize_evidence(fns: &CrateFns) -> bool {
    struct Finder(bool);
    impl Visit<'_> for Finder {
        fn visit_path(&mut self, p: &syn::Path) {
            if p.segments
                .iter()
                .any(|s| s.ident == "NormalizePathLayer" || s.ident == "NormalizePath")
            {
                self.0 = true;
            }
            syn::visit::visit_path(self, p);
        }
    }
    let mut f = Finder(false);
    for site in fns.values().flatten() {
        f.visit_block(&site.item.block);
    }
    f.0
}

/// 편 항목을 선언·한계로 바꾼다.
struct Emit<'a, 'o> {
    ctx: &'a Ctx<'a>,
    version: Version,
    normalize: Normalize,
    out: &'o mut Output,
    /// base 선언의 (접미사 스코프 원소, 루트에서 닿지 않은 라우터인가) — 한계용.
    bases: Vec<(Option<String>, bool)>,
    /// 빈 값 변형 선언의 `out.decls` 위치.
    variants: Vec<usize>,
}

impl Emit<'_, '_> {
    fn flat(&mut self, f: &Flat, unrooted: bool) {
        match &f.kind {
            FlatKind::Route(mv, loc) => self.route(&f.path, mv, loc, unrooted),
            FlatKind::RouteService(loc) => {
                let mv = MethodVal {
                    routes: vec![Rc::new(MRoute {
                        methods: None,
                        handler: HandlerRef::Unknown,
                    })],
                    unknown: false,
                };
                self.route(&f.path, &mv, loc, unrooted);
            }
            FlatKind::NestService(loc) => self.prefix_gap(
                "framework-provided-routes:",
                format!(
                    "a nested tower service at {} may serve any path under its prefix",
                    self.at(loc)
                ),
                &f.path,
            ),
            FlatKind::Fallback(loc, nested) => {
                let text = format!(
                    "a router fallback at {} receives requests that no route matches",
                    self.at(loc)
                );
                if *nested {
                    self.prefix_gap("route-coverage:", text, &f.path);
                } else {
                    self.out.gap("route-coverage:", text);
                }
            }
            FlatKind::Unknown(loc, what) => {
                let text = format!("{} at {} may register routes", what, self.at(loc));
                self.prefix_gap("route-coverage:", text, &f.path);
            }
        }
    }

    /// `파일:줄` 표기.
    fn at(&self, loc: &Loc) -> String {
        match self.ctx.locate(loc) {
            Some(l) => format!("{}:{}", l.path, l.line),
            None => "<unknown location>".to_string(),
        }
    }

    /// 접두사 아래 전부를 덮는 한계 — 접두사가 리터럴 root일 때만 스코프를 단다.
    fn prefix_gap(&mut self, prefix: &'static str, text: String, path: &JPath) {
        if let JPath::Lit(raw) = path {
            if let Ok(segs) = parse(self.version, raw) {
                if let Some(t) = prefix_template(&segs) {
                    if t != "/" {
                        self.out.scoped_gap(
                            prefix,
                            text,
                            ScopeSpec {
                                prefixes: vec![t],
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

    /// 경로 등록 하나를 method별 선언으로 낸다.
    fn route(&mut self, path: &JPath, mv: &MethodVal, loc: &Loc, unrooted: bool) {
        if mv.unknown {
            self.out.gap(
                "route-coverage:",
                format!(
                    "a method router at {} could not be evaluated; its methods are unknown",
                    self.at(loc)
                ),
            );
        }
        let (paths, anchor) = match path {
            JPath::Lit(raw) | JPath::Base(raw) => {
                let anchor = if matches!(path, JPath::Base(_)) {
                    Anchor::Base
                } else {
                    Anchor::Root
                };
                let raw = if raw.is_empty() { "/" } else { raw.as_str() };
                match parse(self.version, raw) {
                    Ok(segs) => match self.empty_variants(segs, loc) {
                        Some(vs) => (vs, anchor),
                        None => (vec![DeclPath::Dynamic(raw.to_string())], Anchor::Root),
                    },
                    Err(e) => match self.parse_failure(raw, loc, e) {
                        Some(p) => (vec![p], Anchor::Root),
                        None => return,
                    },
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
                // 루트에서 닿지 않은 라우터의 dynamic 선언도 붙는 곳을 모른다.
                (
                    vec![DeclPath::Dynamic(self.ctx.source_text(&dl.file, dl.span))],
                    if unrooted { Anchor::Base } else { Anchor::Root },
                )
            }
        };
        if anchor == Anchor::Base {
            for p in &paths {
                let suffix = match p {
                    DeclPath::Template { segs, .. } => base_suffix(segs),
                    DeclPath::Dynamic(_) => None,
                };
                self.bases.push((suffix, unrooted));
            }
        }
        for r in &mv.routes {
            let methods = match &r.methods {
                None => vec!["ANY".to_string()],
                Some(ms) => {
                    let mut keep = Vec::new();
                    for m in ms {
                        if m == "CONNECT" {
                            self.out.gap(
                                "route-coverage:",
                                format!(
                                    "a CONNECT route at {} has no http-domain method",
                                    self.at(loc)
                                ),
                            );
                        } else {
                            keep.push(m.clone());
                        }
                    }
                    keep
                }
            };
            if methods.is_empty() {
                continue;
            }
            for (i, p) in paths.iter().enumerate() {
                // 빈 값 변형(첫 원소 뒤)은 나중에 같은 템플릿의 진짜 선언과 겹치는지 본다.
                if i > 0 {
                    self.variants.push(self.out.decls.len());
                }
                self.out.decls.push(Decl {
                    methods: methods.clone(),
                    path: p.clone(),
                    anchor,
                    trailing: self.trailing(p),
                    handler: self.handler(&r.handler),
                    loc: loc.clone(),
                    order: None,
                    narrowed: false,
                });
            }
        }
    }

    /// 빈 값 변형 — matchit은 마지막이 아닌 세그먼트의 파라미터(세그먼트 전체·앞
    /// 글자 붙은 파라미터)가 빈 값과도 맞는다(오라클 실측: `/items//tags/x`,
    /// `/v/status`). 계약의 `{}`는 비어 있지 않으므로 빈 값 자리를 리터럴로 채운
    /// 변형을 함께 낸다. 16개를 넘으면 None(dynamic과 펼침 상한 한계).
    fn empty_variants(&mut self, segs: Vec<Seg>, loc: &Loc) -> Option<Vec<DeclPath>> {
        let last = segs.len().saturating_sub(1);
        let slots: Vec<usize> = segs
            .iter()
            .enumerate()
            .filter(|(i, s)| *i < last && matches!(s, Seg::Param { .. }))
            .map(|(i, _)| i)
            .collect();
        if slots.len() > 4 {
            self.out.gap(
                "route-template-expansion-capped:",
                format!(
                    "a route at {} has {} parameters that also match an empty value; more than 16 variants, so the declaration is dynamic",
                    self.at(loc),
                    slots.len()
                ),
            );
            return None;
        }
        let mut out = Vec::new();
        for mask in 0u32..(1 << slots.len()) {
            let mut v = segs.clone();
            for (bit, &i) in slots.iter().enumerate() {
                if mask & (1 << bit) != 0 {
                    if let Seg::Param { prefix, suffix, .. } = &v[i] {
                        v[i] = Seg::Lit(format!("{prefix}{suffix}"));
                    }
                }
            }
            out.push(DeclPath::Template {
                segs: v,
                empty_tail: None,
            });
        }
        Some(out)
    }

    /// 템플릿으로 못 바꾼 경로의 처리 — 기동 시 panic하는 경로는 선언이 아니고
    /// 서버 전체가 뜨지 않으므로 스코프 없는 한계, 원문 경로로만 닿는 경로는 그
    /// 정규 템플릿 스코프의 한계, 세그먼트를 넘는 catch-all은 dynamic 선언이다.
    fn parse_failure(&mut self, raw: &str, loc: &Loc, e: PathError) -> Option<DeclPath> {
        let at = self.at(loc);
        match e {
            PathError::Panic(why) => {
                self.out.gap(
                    "route-coverage:",
                    format!("route path {raw:?} at {at} {why}"),
                );
                None
            }
            PathError::Encoded(canonical) => {
                let text = format!(
                    "route path {raw:?} at {at} has characters that clients percent-encode; axum matches the raw request path, so encoded requests do not reach it"
                );
                match canonical {
                    Some(t) => self.out.scoped_gap(
                        "route-coverage:",
                        text,
                        ScopeSpec {
                            templates: vec![t],
                            ..Default::default()
                        },
                    ),
                    None => self.out.gap("route-coverage:", text),
                }
                None
            }
            PathError::NoTemplate(why) => {
                self.out.gap(
                    "route-coverage:",
                    format!("route path {raw:?} at {at} {why}; the declaration is dynamic"),
                );
                Some(DeclPath::Dynamic(raw.to_string()))
            }
        }
    }

    /// 같은 앵커·템플릿의 진짜 선언이 있는 빈 값 변형을 뺀다. matchit은 정적 경로를
    /// 파라미터보다 먼저 고르고 경로가 맞으면 method가 달라도 거기서 끝나므로(405),
    /// 그 경로의 요청은 method와 무관하게 변형의 핸들러에 닿지 않는다(오라클 실측).
    fn drop_shadowed_variants(&mut self) {
        let key = |d: &Decl| match &d.path {
            DeclPath::Template { segs, .. } => Some((d.anchor, render(segs))),
            DeclPath::Dynamic(_) => None,
        };
        let variants: BTreeSet<usize> = self.variants.iter().copied().collect();
        let real: BTreeSet<(Anchor, String)> = self
            .out
            .decls
            .iter()
            .enumerate()
            .filter(|(i, _)| !variants.contains(i))
            .filter_map(|(_, d)| key(d))
            .collect();
        let mut i = 0;
        self.out.decls.retain(|d| {
            let shadowed = variants.contains(&i) && key(d).is_some_and(|k| real.contains(&k));
            i += 1;
            !shadowed
        });
        self.variants.clear();
    }

    /// 핸들러 식을 정점 ID로 해석한다.
    fn handler(&self, h: &HandlerRef) -> Handler {
        h.resolve(self.ctx)
    }

    /// 끝 슬래시 판정 — axum은 엄격하다. 바깥 경로 정규화 레이어가 있으면 바뀐다.
    fn trailing(&self, p: &DeclPath) -> Trailing {
        let DeclPath::Template { segs, .. } = p else {
            return Trailing::Unknown;
        };
        if matches!(segs.last(), Some(Seg::CatchAll)) {
            return Trailing::Unknown;
        }
        let rendered = render(segs);
        let ends_slash = rendered.len() > 1 && rendered.ends_with('/');
        match self.normalize {
            Normalize::None => Trailing::Strict,
            Normalize::Trim if rendered == "/" => Trailing::Strict,
            Normalize::Trim if !ends_slash => Trailing::Optional,
            Normalize::Append if ends_slash => Trailing::Optional,
            Normalize::Trim | Normalize::Append => Trailing::Strict,
            Normalize::Unknown => Trailing::Unknown,
        }
    }

    /// base 선언의 공백을 사유별로 한 번씩 낸다 — 스코프는 모든 base 템플릿을
    /// 접미사로 쓸 수 있을 때만 단다.
    fn finish_bases(&mut self) {
        for unrooted in [true, false] {
            let group: Vec<&Option<String>> = self
                .bases
                .iter()
                .filter(|(_, u)| *u == unrooted)
                .map(|(s, _)| s)
                .collect();
            if group.is_empty() {
                continue;
            }
            let n = group.len();
            let text = if unrooted {
                format!("{n} route declaration(s) come from routers that are not reachable from a served router (axum::serve or into_make_service); they are emitted with pathAnchor base")
            } else {
                format!("{n} route declaration(s) sit under a nest prefix that is not a literal; they are emitted with pathAnchor base")
            };
            if group.iter().all(|s| s.is_some()) {
                let mut suffixes: Vec<String> = group.iter().filter_map(|s| (*s).clone()).collect();
                suffixes.sort();
                suffixes.dedup();
                self.out.scoped_gap(
                    "unresolved-route-prefix:",
                    text,
                    ScopeSpec {
                        suffixes,
                        ..Default::default()
                    },
                );
            } else {
                self.out.gap("unresolved-route-prefix:", text);
            }
        }
    }
}

/// base 선언을 덮는 접미사 스코프 원소 — `{**}`·루트는 접미사로 쓸 수 없다.
fn base_suffix(segs: &[Seg]) -> Option<String> {
    if segs.iter().any(|s| matches!(s, Seg::CatchAll)) {
        return None;
    }
    let t = render(segs);
    (t != "/").then_some(t)
}

/// 템플릿으로 못 바꾼 axum 경로의 사유.
#[derive(Debug)]
pub(super) enum PathError {
    /// axum이 기동 시 panic으로 거부한다.
    Panic(String),
    /// 리터럴에 클라이언트가 인코딩하는 글자가 있다 — 정규 템플릿(있으면).
    Encoded(Option<String>),
    /// 라우트는 있지만 정규 템플릿으로 쓸 수 없다.
    NoTemplate(String),
}

/// 버전별 axum 경로 문법을 세그먼트로 바꾼다.
///
/// matchit은 요청의 원문(퍼센트 인코딩된) 경로를 바이트로 비교한다. 그래서 리터럴이
/// 정규형(`normalize_uri_path`)과 다르면(중괄호·공백·ASCII 밖 글자·인코딩된
/// unreserved) 정규 템플릿으로 보낸 요청은 닿지 않는다 — `Encoded`로 돌려준다.
pub(super) fn parse(version: Version, raw: &str) -> Result<Vec<Seg>, PathError> {
    if !raw.starts_with('/') {
        return Err(PathError::Panic(
            "does not start with `/` (axum panics at startup)".to_string(),
        ));
    }
    let body = &raw[1..];
    let parts: Vec<&str> = body.split('/').collect();
    let mut segs = Vec::with_capacity(parts.len());
    for (i, part) in parts.iter().enumerate() {
        let last = i == parts.len() - 1;
        let seg = match version {
            Version::V07 => segment_v07(part, last),
            Version::V08 => segment_v08(part, last),
        };
        segs.push(seg?);
    }
    let raw_literal = |t: &str| normalize_uri_path(t) == t;
    let encoded = segs.iter().any(|s| match s {
        Seg::Lit(t) => !raw_literal(t),
        Seg::Param { prefix, suffix, .. } => !raw_literal(prefix) || !raw_literal(suffix),
        Seg::CatchAll => false,
    });
    if encoded {
        let t = render(&segs);
        return Err(PathError::Encoded(
            template_problem(&t).is_none().then_some(t),
        ));
    }
    Ok(segs)
}

/// matchit 0.7 세그먼트: `:`·`*`는 세그먼트 어디서든 와일드카드를 시작해 다음
/// `/`까지 이어진다(tree.rs:651-670). `:name` 뒤 글자는 이름에 흡수되므로 파라미터는
/// 항상 세그먼트 끝까지다. `*name`은 `/` 바로 뒤, 경로 끝에만 온다.
fn segment_v07(part: &str, last: bool) -> Result<Seg, PathError> {
    let Some(at) = part.find([':', '*']) else {
        return Ok(Seg::Lit(part.to_string()));
    };
    let name = &part[at + 1..];
    if name.is_empty() {
        return Err(PathError::Panic(
            "has an unnamed parameter (axum panics at startup)".to_string(),
        ));
    }
    if name.contains([':', '*']) {
        return Err(PathError::Panic(
            "has two parameters in one segment (axum panics at startup)".to_string(),
        ));
    }
    if part.as_bytes()[at] == b'*' {
        if at != 0 || !last {
            return Err(PathError::Panic(
                "has a catch-all that is not a whole last segment (axum panics at startup)"
                    .to_string(),
            ));
        }
        return Ok(Seg::CatchAll);
    }
    Ok(Seg::Param {
        prefix: part[..at].to_string(),
        suffix: String::new(),
        constraint: None,
    })
}

/// matchit 0.8 세그먼트: `{name}`은 앞에 정적 글자를 둘 수 있지만 뒤에는 못 둔다
/// (tree.rs:783-788 InvalidParamSegment). `{*name}`은 경로 끝에만 온다(372-374).
/// `{{`·`}}`는 리터럴 중괄호다(escape.rs). `:`·`*`로 시작하는 세그먼트는 axum이
/// 기동 시 panic한다(path_router.rs:53-73 validate_v07_paths).
fn segment_v08(part: &str, last: bool) -> Result<Seg, PathError> {
    if part.starts_with(':') || part.starts_with('*') {
        return Err(PathError::Panic(
            "starts a segment with `:` or `*`, which axum 0.8 rejects at startup".to_string(),
        ));
    }
    let mut lit = String::new();
    let mut chars = part.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '{' if chars.peek().map(|(_, n)| *n) == Some('{') => {
                chars.next();
                lit.push('{');
            }
            '}' if chars.peek().map(|(_, n)| *n) == Some('}') => {
                chars.next();
                lit.push('}');
            }
            '{' => {
                let rest = &part[i + 1..];
                let Some(close) = rest.find('}') else {
                    return Err(PathError::Panic(
                        "has an unclosed `{` (axum panics at startup)".to_string(),
                    ));
                };
                let name = &rest[..close];
                let after = &rest[close + 1..];
                if name.is_empty() || name == "*" {
                    return Err(PathError::Panic(
                        "has an unnamed parameter (axum panics at startup)".to_string(),
                    ));
                }
                if !after.is_empty() {
                    return Err(PathError::Panic(
                        "has text after a parameter in one segment (axum panics at startup)"
                            .to_string(),
                    ));
                }
                if name.starts_with('*') {
                    if !last {
                        return Err(PathError::Panic(
                            "has a catch-all before the end (axum panics at startup)".to_string(),
                        ));
                    }
                    if !lit.is_empty() {
                        return Err(PathError::NoTemplate(
                            "has a catch-all after static text in one segment; the capture can span segments, so it has no canonical template"
                                .to_string(),
                        ));
                    }
                    return Ok(Seg::CatchAll);
                }
                return Ok(Seg::Param {
                    prefix: lit,
                    suffix: String::new(),
                    constraint: None,
                });
            }
            '}' => {
                return Err(PathError::Panic(
                    "has an unmatched `}` (axum panics at startup)".to_string(),
                ))
            }
            other => lit.push(other),
        }
    }
    Ok(Seg::Lit(lit))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(v: Version, raw: &str) -> String {
        match parse(v, raw) {
            Ok(segs) => render(&segs),
            Err(e) => format!("ERR {e:?}"),
        }
    }

    #[test]
    fn v07_syntax() {
        assert_eq!(t(Version::V07, "/items/:id"), "/items/{}");
        assert_eq!(t(Version::V07, "/user_:id"), "/user_{}");
        assert_eq!(t(Version::V07, "/f/:id.json"), "/f/{}");
        assert_eq!(t(Version::V07, "/files/*rest"), "/files/{**}");
        assert!(t(Version::V07, "/{id}").starts_with("ERR Encoded"));
        assert!(t(Version::V07, "/a/:x:y").starts_with("ERR"));
        assert!(t(Version::V07, "/a*x").starts_with("ERR"));
    }

    #[test]
    fn v08_syntax() {
        assert_eq!(t(Version::V08, "/items/{id}"), "/items/{}");
        assert_eq!(t(Version::V08, "/v{version}/x"), "/v{}/x");
        assert_eq!(t(Version::V08, "/files/{*rest}"), "/files/{**}");
        assert!(t(Version::V08, "/{{x}}").starts_with("ERR Encoded"));
        assert_eq!(t(Version::V08, "/a:b"), "/a:b");
        assert!(t(Version::V08, "/:id").starts_with("ERR"));
        assert!(t(Version::V08, "/{id}.json").starts_with("ERR"));
        assert!(t(Version::V08, "/pre{*rest}").starts_with("ERR"));
    }

    #[test]
    fn nest_join_matches_axum() {
        assert_eq!(path_for_nested_route("/api", "/"), "/api");
        assert_eq!(path_for_nested_route("/api", "/x"), "/api/x");
        assert_eq!(path_for_nested_route("/api/", "/x"), "/api/x");
        assert_eq!(path_for_nested_route("/api/", "/"), "/api/");
        assert_eq!(path_for_nested_route("/", "/x"), "/x");
    }
}
