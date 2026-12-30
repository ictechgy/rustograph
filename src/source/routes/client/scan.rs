//! 함수 본문 스캐너 — 문자열·URL 값과 수신자 타입을 따라가며 HTTP 요청 호출을 찾는다.
//!
//! 두 번 돈다. `Collect`는 구조체 리터럴의 필드 값(생성자에서 base URL을 리터럴·
//! 상수로 채우는지)을 모으고, `Emit`은 그 표로 `self.base_url` 같은 필드를 풀어
//! 호출 사실을 낸다. 해석은 구문 수준이다 — 증명하지 못한 값은 [`Origin`]을 단
//! 값 조각으로 남고, 조립 규칙(`compose`)이 dynamic으로 판정한다.

use super::super::common::{
    is_test_item, is_unconditional, local_const_decls, presence, Ctx, Imports, Loc, Presence,
    AMBIGUOUS_IMPORT,
};
use super::super::compose::{Origin, Outcome, PathAnchor, Piece, UrlVal};
use super::super::flow::SelectArms;
use super::super::macros::MacroKind;
use super::super::wrappers::{self, ArgValue, CallArg, Wrapper, WrapperKind};
use super::index::{module_groups, workspace_resolve, Index};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use syn::spanned::Spanned;
use syn::visit::Visit;

/// 계약 동사.
const VERBS: &[&str] = wrappers::VERBS;

/// RequestBuilder에서 요청을 보내는 메서드 — 수신자를 증명하지 못한 요청 모양 호출을 센다.
const SEND_METHODS: &[&str] = &[
    "send",
    "call",
    "send_string",
    "send_json",
    "send_form",
    "send_bytes",
    "send_empty",
];

/// 요청 빌더를 이어 가는 메서드 — 보내기 호출에서 동사 호출까지 거슬러 오를 때 건넌다.
const BUILDER_METHODS: &[&str] = &[
    "header",
    "headers",
    "query",
    "json",
    "form",
    "body",
    "timeout",
    "basic_auth",
    "bearer_auth",
    "multipart",
    "version",
    "set",
    "config",
    "content_type",
];

/// 수신자를 바꾸지 않는다고 아는 메서드 — 문자열·URL·클라이언트의 읽기와 요청 빌더.
///
/// 바꾸는 메서드를 나열하면 목록에 없는 것(`pop`·`clone_from`·…)이 값을 바꿔도 옛 값을
/// 확정한다. 그래서 반대로 읽기만 하는 메서드를 나열하고, 그 밖의 메서드를 받은 가변
/// 지역·필드의 값은 믿지 않는다.
const READ_ONLY: &[&str] = &[
    "to_string",
    "to_owned",
    "into",
    "as_str",
    "as_ref",
    "clone",
    "borrow",
    "as_deref",
    "into_owned",
    "unwrap",
    "expect",
    "len",
    "is_empty",
    "starts_with",
    "ends_with",
    "contains",
    "find",
    "rfind",
    "trim",
    "trim_end",
    "trim_start",
    "trim_end_matches",
    "trim_start_matches",
    "trim_matches",
    "strip_prefix",
    "strip_suffix",
    "to_lowercase",
    "to_uppercase",
    "to_ascii_lowercase",
    "to_ascii_uppercase",
    "eq_ignore_ascii_case",
    "split",
    "rsplit",
    "splitn",
    "split_once",
    "rsplit_once",
    "split_whitespace",
    "chars",
    "char_indices",
    "bytes",
    "as_bytes",
    "lines",
    "matches",
    "replace",
    "replacen",
    "repeat",
    "parse",
    "eq",
    "ne",
    "cmp",
    "partial_cmp",
    "hash",
    "fmt",
    "join",
    "path",
    "host",
    "host_str",
    "domain",
    "scheme",
    "port",
    "port_or_known_default",
    "origin",
    "query",
    "query_pairs",
    "fragment",
    "path_segments",
    "get",
    "post",
    "put",
    "patch",
    "delete",
    "head",
    "options",
    "trace",
    "request",
    "request_url",
    "execute",
    "iter",
    "map",
    "and_then",
    "ok",
    "ok_or",
    "is_some",
    "is_none",
    "is_ok",
    "is_err",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "copied",
    "cloned",
    "first",
    "last",
    "display",
    "to_str",
    "to_string_lossy",
    "as_path",
    "lock",
    "read",
    "get_or_init",
    "get_or_try_init",
    "deref",
    "await",
];

/// 값을 그대로 넘기는 메서드(문자열·URL·Result).
const PASS_THROUGH: &[&str] = &[
    "to_string",
    "to_owned",
    "into",
    "as_str",
    "as_ref",
    "clone",
    "borrow",
    "as_deref",
    "into_owned",
    "unwrap",
    "expect",
];

/// 스캔 단계.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Collect,
    Emit,
}

/// 크레이트 하나가 직접 의존하는 HTTP 클라이언트 라이브러리(lib 이름).
#[derive(Clone, Debug, Default)]
pub(super) struct Libs {
    pub reqwest: Option<String>,
    /// (lib 이름, 메이저 버전) — 2.x는 `url::Url`, 3.x는 `http::Uri`로 해석한다.
    pub ureq: Option<(String, u64)>,
    /// 모델링하지 않는 클라이언트 크레이트의 lib 이름.
    pub unmodelled: Vec<String>,
}

/// 요청 라이브러리 종류.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Client {
    Reqwest,
    Ureq,
}

/// 식을 평가한 값.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Val {
    /// 문자열 조각과 앞머리의 `baseRef` 후보(필드·상수 id).
    Str(Vec<Piece>, Option<String>),
    /// `url::Url` 값.
    Url(UrlVal, Option<String>),
    /// 문자열·URL로 모르는 값.
    Other(Origin),
}

impl Val {
    /// 문자열 문맥의 조각.
    fn pieces(&self) -> Vec<Piece> {
        match self {
            Val::Str(p, _) => p.clone(),
            Val::Url(u, _) => u.to_pieces(),
            Val::Other(o) => vec![Piece::Value(o.clone())],
        }
    }

    /// 앞머리 값의 `baseRef`.
    fn base_ref(&self) -> Option<String> {
        match self {
            Val::Str(_, r) | Val::Url(_, r) => r.clone(),
            Val::Other(Origin::Base(id)) => Some(id.clone()),
            Val::Other(_) => None,
        }
    }

    /// `baseRef`를 바꾼 값.
    fn with_ref(self, r: Option<String>) -> Val {
        match self {
            Val::Str(p, _) => Val::Str(p, r),
            Val::Url(u, _) => Val::Url(u, r),
            other => other,
        }
    }

    fn unknown() -> Val {
        Val::Other(Origin::Unknown)
    }
}

#[cfg(test)]
thread_local! {
    /// [`Scanner::method_ty`]가 푼 고리 수 — 사슬 길이에 비례하는지 단위 테스트가 센다(테스트 스레드마다 따로).
    static METHOD_TYPE_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// [`mutations`]가 뿌리 이름을 찾으며 내려간 식 수.
    static ROOT_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 찾은 호출 하나.
#[derive(Clone, Debug)]
pub(super) struct CallSite {
    pub loc: Loc,
    /// 이 호출을 읽은 모듈 — 같은 파일을 두 모듈로 실으면 호출은 모듈마다 하나씩이고 소유 정점도 따로다.
    pub module: String,
    /// None이면 `methodDynamic`.
    pub method: Option<String>,
    pub outcome: Outcome,
    pub base_ref: Option<String>,
    pub service: Option<String>,
}

/// 스캔 결과와 계수.
#[derive(Default)]
pub(super) struct Collected {
    pub calls: Vec<CallSite>,
    /// 수신자를 reqwest·ureq 클라이언트로 증명하지 못한 요청 모양 호출.
    pub unproven: usize,
    /// base 없는 상대 URL이라 요청이 되지 않는 호출.
    pub unrequestable: usize,
    /// 모델링하지 않는 클라이언트 lib 이름 → 사용 위치 수.
    pub unmodelled: BTreeMap<String, usize>,
    /// 선언 위치 → 찾은 호출 수.
    pub wrapper_calls: BTreeMap<usize, usize>,
    /// 매개변수를 URL·동사로 흘려보내는 선언되지 않은 래퍼 싱크.
    pub undeclared: usize,
    /// 값을 하나로 정할 수 없는 상수·static(`#[cfg]`로 갈린 값, `static mut`) 중 URL에 쓰인 것.
    pub unstable_consts: BTreeSet<String>,
    /// 인자를 읽지 못했는데 요청 호출처럼 보이는 토큰이 든 매크로 호출.
    pub unparsed_macros: usize,
    /// 어느 트레이트 구현으로 갈지 모르는 래퍼 이름의 메서드 호출.
    pub ambiguous_wrapper_calls: usize,
    /// 일부 빌드에만 있는 블록 `use`가 묶은 이름 중 호출·값으로 읽힌 것 — 그 빌드에서는 임포트한 항목이고
    /// 나머지 빌드에서는 바깥의 같은 이름이다.
    pub conditional_imports: BTreeSet<String>,
}

/// 필드 값 누적 — 모든 생성 위치가 같은 값이어야 확정이다.
#[derive(Default)]
struct FieldAcc {
    value: Option<Val>,
    conflict: bool,
}

/// 스캔 전체가 공유하는 상태.
pub(super) struct Shared<'a> {
    pub ctx: &'a Ctx<'a>,
    pub index: &'a Index,
    pub wrappers: &'a [Wrapper],
    /// 함수·연관 함수 래퍼: 정점 ID → 선언 순번.
    fn_wrappers: BTreeMap<String, usize>,
    /// 구조체 리터럴·튜플 생성 래퍼: 구조체 ID → 선언 순번.
    ctor_wrappers: BTreeMap<String, usize>,
    fields: RefCell<BTreeMap<(String, String), FieldAcc>>,
    /// 확정한 필드 값(`Emit` 단계).
    resolved: RefCell<BTreeMap<(String, String), Val>>,
    /// 어디선가 제자리 수정되는 필드 — (소유 구조체, 이름). 소유 타입을 모르면 None이라
    /// 그 이름의 모든 필드를 믿지 않는다.
    poisoned: RefCell<BTreeSet<(Option<String>, String)>>,
    consts: RefCell<BTreeMap<String, Option<Val>>>,
    pub out: RefCell<Collected>,
}

impl<'a> Shared<'a> {
    /// 선언 순번 표를 만든다. `rust` 선언 중 정점에 닿는 것만 매칭 대상이다.
    pub fn new(ctx: &'a Ctx<'a>, index: &'a Index, wrappers: &'a [Wrapper]) -> Shared<'a> {
        let mut fn_wrappers = BTreeMap::new();
        let mut ctor_wrappers = BTreeMap::new();
        for (i, w) in wrappers.iter().enumerate() {
            let type_name = w.owner.rsplit("::").next().unwrap_or(&w.owner);
            if w.kind == WrapperKind::Constructor && w.name == type_name {
                if index.structs.contains_key(&w.owner) {
                    ctor_wrappers.insert(w.owner.clone(), i);
                }
                continue;
            }
            let id = format!("{}::{}", w.owner, w.name);
            if ctx.ids.contains(id.as_str()) {
                fn_wrappers.insert(id, i);
            }
        }
        let mut fields: BTreeMap<(String, String), FieldAcc> = BTreeMap::new();
        for (id, s) in &index.structs {
            if s.built_elsewhere {
                for f in s.fields.keys() {
                    fields.entry((id.clone(), f.clone())).or_default().conflict = true;
                }
            }
        }
        Shared {
            ctx,
            index,
            wrappers,
            fn_wrappers,
            ctor_wrappers,
            fields: RefCell::new(fields),
            resolved: RefCell::new(BTreeMap::new()),
            poisoned: RefCell::new(BTreeSet::new()),
            consts: RefCell::new(BTreeMap::new()),
            out: RefCell::new(Collected::default()),
        }
    }

    /// 선언이 정점·구조체에 닿았는가.
    pub fn wrapper_resolved(&self, i: usize) -> bool {
        self.fn_wrappers.values().any(|&j| j == i) || self.ctor_wrappers.values().any(|&j| j == i)
    }

    /// `Collect` 결과를 확정 표로 바꾼다.
    pub fn finish_collect(&self) {
        let poisoned = self.poisoned.borrow();
        let mut resolved = self.resolved.borrow_mut();
        for ((s, f), acc) in self.fields.borrow().iter() {
            let hit = poisoned.contains(&(None, f.clone()))
                || poisoned.contains(&(Some(s.clone()), f.clone()));
            if acc.conflict || hit {
                continue;
            }
            if let Some(v) = &acc.value {
                if is_constant(v) {
                    resolved.insert((s.clone(), f.clone()), v.clone());
                }
            }
        }
    }

    /// 필드 값 하나를 누적한다(생성 위치마다).
    fn add_field(&self, owner: &str, field: &str, v: Val) {
        let v = v.with_ref(None);
        let mut fields = self.fields.borrow_mut();
        let acc = fields
            .entry((owner.to_string(), field.to_string()))
            .or_default();
        match &acc.value {
            None => acc.value = Some(v),
            Some(prev) if *prev == v => {}
            Some(_) => acc.conflict = true,
        }
    }
}

/// 크레이트 하나를 스캔한다.
pub(super) fn scan_crate(sh: &Shared, krate: &str, libs: &Libs, mode: Mode) {
    for (module, file, items) in module_groups(sh.ctx, krate) {
        let imports = sh.index.imports(sh.ctx, &module);
        let mut s = Scanner {
            sh,
            mode,
            module,
            file,
            imports,
            libs,
            self_ty: None,
            env: Env::default(),
            mutated: BTreeSet::new(),
            touched: BTreeSet::new(),
            ref_params: BTreeMap::new(),
            chain_types: RefCell::new(BTreeMap::new()),
            chain_depth: 0,
            in_wrapper: false,
            cfgs: Vec::new(),
        };
        s.cfgs = sh.ctx.module_cfgs(&s.module);
        for item in items {
            s.scan_item(item);
        }
    }
}

/// 이름 하나의 바인딩.
#[derive(Clone, Debug)]
struct Binding {
    val: Val,
    ty: Option<String>,
}

impl Binding {
    /// 이름은 묶였지만 값은 모른다.
    fn unknown(ty: Option<String>) -> Binding {
        Binding {
            val: Val::unknown(),
            ty,
        }
    }
}

/// 어휘 스코프 스택 — 블록마다 값 이름과 블록 안의 `use`를 든다.
#[derive(Default)]
struct Env {
    scopes: Vec<BTreeMap<String, Binding>>,
    uses: Vec<Imports>,
    /// 스코프마다, 일부 빌드에만 있는 블록 `use`(`#[cfg(windows)] use crate::send;`)가 묶는 이름 — 그 이름은
    /// 임포트한 항목일 수도 바깥의 같은 이름일 수도 있어 어느 쪽으로도 확정하지 않는다.
    cond_uses: Vec<Imports>,
    /// 스코프마다, 선언이 `#[cfg]`에 달려 값을 확정하지 않은 지역 `const`·`static` 이름 — 그 이름을 읽으면
    /// 한계로 센다.
    cfg_split: Vec<BTreeSet<String>>,
}

impl Env {
    fn push(&mut self) {
        self.scopes.push(BTreeMap::new());
        self.uses.push(Imports::default());
        self.cond_uses.push(Imports::default());
        self.cfg_split.push(BTreeSet::new());
    }

    fn pop(&mut self) {
        self.scopes.pop();
        self.uses.pop();
        self.cond_uses.pop();
        self.cfg_split.pop();
    }

    fn bind(&mut self, name: String, b: Binding) {
        if self.scopes.is_empty() {
            self.push();
        }
        // 같은 스코프의 새 바인딩(`let`)은 앞의 조건부 상수를 가린다.
        if let Some(split) = self.cfg_split.last_mut() {
            split.remove(&name);
        }
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name, b);
        }
    }

    /// 값을 모르는 조건부 지역 상수 `name`을 가장 안쪽 스코프에 묶는다.
    fn bind_cfg_split(&mut self, name: String, ty: Option<String>) {
        self.bind(name.clone(), Binding::unknown(ty));
        if let Some(split) = self.cfg_split.last_mut() {
            split.insert(name);
        }
    }

    /// `name`의 가장 안쪽 바인딩이 조건부 지역 상수인가.
    fn is_cfg_split(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .zip(&self.cfg_split)
            .rev()
            .find(|(scope, _)| scope.contains_key(name))
            .is_some_and(|(_, split)| split.contains(name))
    }

    /// 블록의 `use` 하나 — `sometimes`면 일부 빌드에만 있는 선언이다.
    fn add_use(&mut self, u: &syn::ItemUse, sometimes: bool) {
        if self.uses.is_empty() {
            self.push();
        }
        let table = if sometimes {
            &mut self.cond_uses
        } else {
            &mut self.uses
        };
        if let Some(top) = table.last_mut() {
            top.add(u);
        }
    }

    /// 프레임을 안쪽부터 — (값 이름, 늘 있는 `use`, 일부 빌드에만 있는 `use`).
    fn frames(&self) -> impl Iterator<Item = (&BTreeMap<String, Binding>, &Imports, &Imports)> {
        self.scopes
            .iter()
            .zip(&self.uses)
            .zip(&self.cond_uses)
            .rev()
            .map(|((scope, uses), cond)| (scope, uses, cond))
    }

    /// 경로의 첫 이름을 가장 안쪽에서 묶은 것이 일부 빌드에만 있는 블록 `use`인가.
    fn conditional_use(&self, segs: &[String]) -> bool {
        let Some(first) = segs.first() else {
            return false;
        };
        for (scope, uses, cond) in self.frames() {
            if (segs.len() == 1 && scope.contains_key(first)) || uses.binding(first).is_some() {
                return false;
            }
            if cond.binding(first).is_some() {
                return true;
            }
        }
        false
    }

    /// 값 이름 `name`의 가장 안쪽 바인딩 — 값 이름과 블록 `use`를 같은 깊이 기준으로 안쪽부터 찾는다.
    ///
    /// 값 스택만 따로 훑으면 바깥 매개변수 `send: fn(&str)`가 더 안쪽 블록의 `use crate::send;`를 가린 것으로
    /// 읽혀, 실제로는 루트의 래퍼를 부르는 `send("/x")`가 지역 호출로 빠진다. 같은 깊이에서는 값이 먼저다
    /// (`let`은 같은 블록의 `use`를 그 뒤 문장에서 가린다).
    ///
    /// 일부 빌드에만 있는 `use`가 먼저 나오면 바깥의 값도 돌려주지 않는다 — 그 빌드에서는 그 값이 아니다.
    fn get(&self, name: &str) -> Option<&Binding> {
        for (scope, uses, cond) in self.frames() {
            if let Some(b) = scope.get(name) {
                return Some(b);
            }
            if uses.binding(name).is_some() || cond.binding(name).is_some() {
                return None;
            }
        }
        None
    }

    /// 경로의 첫 이름이 블록 안의 `use`에 묶였으면 펼친 경로. 한 세그먼트 경로는 값 이름공간도 본다 —
    /// 더 안쪽의 `let`·매개변수가 바깥 블록의 `use`를 가린다([`Env::get`]과 같은 깊이 기준).
    ///
    /// 일부 빌드에만 있는 `use`에 묶인 이름은 어떤 항목·API와도 맞지 않는 경로로 펼친다 — 임포트한 항목으로도
    /// 모듈의 같은 이름으로도 풀리지 않는다.
    fn local_use(&self, segs: &[String]) -> Option<Vec<String>> {
        let (first, rest) = segs.split_first()?;
        for (scope, uses, cond) in self.frames() {
            if segs.len() == 1 && scope.contains_key(first) {
                return None;
            }
            if uses.binding(first).is_some() {
                return Some(uses.expand(segs));
            }
            if cond.binding(first).is_some() {
                return Some(
                    std::iter::once(AMBIGUOUS_IMPORT.to_string())
                        .chain(rest.iter().cloned())
                        .collect(),
                );
            }
        }
        None
    }
}

/// 모듈 파일 하나를 훑는 방문자.
struct Scanner<'s, 'a> {
    sh: &'s Shared<'a>,
    mode: Mode,
    module: String,
    file: PathBuf,
    imports: Rc<Imports>,
    libs: &'s Libs,
    self_ty: Option<String>,
    env: Env,
    /// 지금 함수에서 제자리 수정되는 지역 변수 이름.
    mutated: BTreeSet<String>,
    /// 지금 함수에서 수정일 수 있는 쓰임(읽기 전용으로 알려지지 않은 메서드의 수신자 등)이 있는 이름 —
    /// `mut` 선언 여부와 무관하다. `&mut` 참조를 패턴으로 푼 이름은 `mut` 없이도 가리키는 필드를 바꾼다.
    touched: BTreeSet<String>,
    /// 지금 함수가 참조로 받은 이름 — `&self`·`&mut self`의 `self`와 `x: &mut T` 매개변수.
    ref_params: BTreeMap<String, Borrow>,
    /// 걷고 있는 메서드 사슬의 고리(메서드 이름의 바이트 범위)마다 푼 타입([`Scanner::chain_ty`]).
    chain_types: RefCell<BTreeMap<(usize, usize), Option<String>>>,
    /// 지금 안에 있는 메서드 호출 방문의 겹 수 — 0으로 돌아오면 `chain_types`를 비운다.
    chain_depth: usize,
    /// 지금 함수가 선언된 래퍼 본문인가 — 그 안의 dynamic 호출은 래퍼 호출 사실이 대신한다.
    in_wrapper: bool,
    /// 지금 자리를 감싸는 `#[cfg]` 조건들 — 모듈 선언, impl, 함수, 문장. 안쪽 선언의 조건을 여기에 견준다
    /// ([`presence`]).
    cfgs: Vec<String>,
}

impl Scanner<'_, '_> {
    /// `attrs`의 `#[cfg]`를 감싸는 조건에 더한 채 `run`을 돈다.
    fn within<R>(&mut self, attrs: &[syn::Attribute], run: impl FnOnce(&mut Self) -> R) -> R {
        let depth = self.cfgs.len();
        self.cfgs.extend(crate::modtree::cfg_of(attrs));
        let r = run(self);
        self.cfgs.truncate(depth);
        r
    }

    /// 선언이 지금 자리를 감싸는 조건 아래 어떤 빌드에 있는가.
    fn presence(&self, attrs: &[syn::Attribute]) -> Presence {
        presence(attrs, &self.cfgs)
    }

    /// 모듈 수준 아이템 하나.
    fn scan_item(&mut self, item: &syn::Item) {
        match item {
            syn::Item::Fn(f) if !is_test_item(&f.attrs) => {
                self.within(&f.attrs, |s| s.scan_fn(None, &f.sig, &f.block));
            }
            syn::Item::Impl(i) if !is_test_item(&i.attrs) => self.scan_impl(i),
            syn::Item::Trait(t) if !is_test_item(&t.attrs) => {
                for ti in &t.items {
                    let syn::TraitItem::Fn(f) = ti else {
                        continue;
                    };
                    // 테스트 전용 기본 메서드(`#[cfg(test)] fn helper(&self) { get("…/fixture") }`)의 본문은
                    // impl 메서드와 같이 읽지 않는다 — 읽으면 `tests: excluded`인 문서에 테스트 요청이 나간다.
                    if is_test_item(&f.attrs) {
                        continue;
                    }
                    if let Some(body) = &f.default {
                        self.within(&t.attrs, |s| {
                            s.within(&f.attrs, |s| s.scan_fn(None, &f.sig, body))
                        });
                    }
                }
            }
            syn::Item::Const(c) if !is_test_item(&c.attrs) => self.scan_detached(&c.expr),
            syn::Item::Static(s) if !is_test_item(&s.attrs) => self.scan_detached(&s.expr),
            _ => {}
        }
    }

    /// impl 블록의 메서드들.
    fn scan_impl(&mut self, i: &syn::ItemImpl) {
        let self_ty = self
            .sh
            .index
            .resolve_type(self.sh.ctx, &self.module, None, &i.self_ty);
        for item in &i.items {
            if let syn::ImplItem::Fn(f) = item {
                if !is_test_item(&f.attrs) {
                    self.within(&i.attrs, |s| {
                        s.within(&f.attrs, |s| s.scan_fn(self_ty.clone(), &f.sig, &f.block))
                    });
                }
            }
        }
    }

    /// 함수 밖의 식(상수·static 초기식) — 빈 환경으로 본다.
    fn scan_detached(&mut self, e: &syn::Expr) {
        let saved = (
            std::mem::take(&mut self.env),
            self.self_ty.take(),
            self.in_wrapper,
        );
        self.in_wrapper = false;
        self.env.push();
        self.visit_expr(e);
        (self.env, self.self_ty, self.in_wrapper) = saved;
    }

    /// 함수 하나 — 매개변수를 바인딩하고 본문을 방문한다. 중첩 함수도 여기로 온다.
    fn scan_fn(&mut self, self_ty: Option<String>, sig: &syn::Signature, block: &syn::Block) {
        let saved_env = std::mem::take(&mut self.env);
        let saved_ty = std::mem::replace(&mut self.self_ty, self_ty);
        let (mutated, touched) = {
            let kind = |m: &syn::Macro| self.sh.ctx.macro_kind(&self.module, m);
            mutations(sig, block, &self.cfgs, &kind)
        };
        let saved_mut = (
            std::mem::replace(&mut self.mutated, mutated),
            std::mem::replace(&mut self.touched, touched),
            std::mem::replace(&mut self.ref_params, ref_params(sig)),
        );
        let saved_wrapper = self.in_wrapper;
        let own = Loc {
            file: self.file.clone(),
            span: sig.ident.span(),
        };
        self.in_wrapper = self
            .sh
            .ctx
            .owner_in(&own, &self.module)
            .is_some_and(|id| self.sh.fn_wrappers.contains_key(&id));
        self.env.push();
        for input in &sig.inputs {
            if let syn::FnArg::Typed(t) = input {
                self.poison_pat(&t.pat, borrow_of_type(&t.ty));
                let ty = self.resolve_type(&t.ty);
                for name in pat_names(&t.pat) {
                    let b = Binding {
                        val: Val::Other(Origin::Param(name.clone())),
                        ty: ty.clone(),
                    };
                    self.env.bind(name, b);
                }
            }
        }
        self.visit_block(block);
        self.env = saved_env;
        self.self_ty = saved_ty;
        (self.mutated, self.touched, self.ref_params) = saved_mut;
        self.in_wrapper = saved_wrapper;
    }

    /// 패턴이 맞춰 보는 식의 빌림 — 명시적 `&`·`&mut` 말고도, 참조로 받은 이름 그대로면 그 빌림을 따른다.
    /// `self`는 다시 묶을 수 없으니 `&self`면 공유 참조가 확실하다. 다른 이름의 공유 참조는 같은 이름의 지역
    /// 변수에 가려졌을 수 있어 모르는 것으로 둔다. 가변 참조를 그대로 옮겨 받은 지역 이름(`let alias = self;`)도
    /// 참조로 받은 이름이다([`Scanner::note_alias`]).
    fn scrutinee_borrow(&self, e: &syn::Expr) -> Borrow {
        let explicit = borrow_of_expr(e);
        if explicit != Borrow::Unknown {
            return explicit;
        }
        let syn::Expr::Path(p) = strip(e) else {
            return Borrow::Unknown;
        };
        let Some(name) = p.path.get_ident().map(ToString::to_string) else {
            return Borrow::Unknown;
        };
        match self.ref_params.get(&name) {
            Some(Borrow::Mutable) => Borrow::MutableBinding,
            Some(Borrow::Shared) if name == "self" => Borrow::Shared,
            _ => Borrow::Unknown,
        }
    }

    /// `let alias = self;`·`let alias = &mut *self;`·`let alias: &mut Api = ..;`처럼 가변 참조를 이름 하나로
    /// 받으면 그 이름도 가변 참조다 — `let Api { base } = alias; base.pop();`이 원래 필드를 바꾼다. 별칭을 잊으면
    /// 바뀌기 전 필드 값으로 URL을 확정한다. 별칭의 별칭도 같은 표로 이어진다.
    fn note_alias(&mut self, l: &syn::Local) {
        let (pat, annotated) = match &l.pat {
            syn::Pat::Type(t) => (&*t.pat, borrow_of_type(&t.ty)),
            other => (other, Borrow::Unknown),
        };
        let syn::Pat::Ident(i) = pat else { return };
        if i.subpat.is_some() || i.by_ref.is_some() {
            return;
        }
        let from_init = l
            .init
            .as_ref()
            .map_or(Borrow::Unknown, |init| self.scrutinee_borrow(&init.expr));
        if [annotated, from_init]
            .iter()
            .any(|b| matches!(b, Borrow::Mutable | Borrow::MutableBinding))
        {
            self.ref_params.insert(i.ident.to_string(), Borrow::Mutable);
        }
    }

    fn resolve_type(&self, ty: &syn::Type) -> Option<String> {
        self.sh
            .index
            .resolve_type(self.sh.ctx, &self.module, self.self_ty.as_deref(), ty)
    }

    /// 블록 안의 `use`가 묶은 이름이면 그 경로로 펼친다 — 모듈의 `use`·항목보다 먼저다. 일부 빌드에만 있는
    /// `use`에 묶인 이름을 읽으면 한계로 센다(그 호출·값은 어느 쪽으로도 확정하지 않는다).
    fn canon(&self, segs: &[String]) -> Vec<String> {
        if self.env.conditional_use(segs) {
            if let Some(first) = segs.first() {
                self.sh
                    .out
                    .borrow_mut()
                    .conditional_imports
                    .insert(format!("{}::{first}", self.module));
            }
        }
        self.env.local_use(segs).unwrap_or_else(|| segs.to_vec())
    }

    /// 한 세그먼트 경로가 지역 값·지역 fn에 가려졌는가 — 그러면 모듈 항목도 외부 API도
    /// 아니다(`let get = |..| ..; get(url)`).
    fn shadowed(&self, segs: &[String]) -> bool {
        matches!(segs, [one] if self.env.get(one).is_some())
    }

    fn resolve_path(&self, segs: &[String]) -> Option<String> {
        self.sh.index.resolve_path(
            self.sh.ctx,
            &self.module,
            self.self_ty.as_deref(),
            &self.canon(segs),
        )
    }

    /// 경로를 `use`로 펼친다(외부 API 판정).
    fn expand(&self, segs: &[String]) -> Vec<String> {
        self.imports.expand(&self.canon(segs))
    }

    /// 경로가 워크스페이스 아이템을 가리키는가 — 같은 이름의 외부 API로 읽지 않기 위해서다.
    fn is_workspace(&self, segs: &[String]) -> bool {
        let dep = crate::modtree::DepCrates::new();
        let segs = &self.canon(segs)[..];
        segs.first().is_some_and(|f| f == "Self")
            || (1..=segs.len()).any(|cut| {
                workspace_resolve(self.sh.ctx, self.sh.index, &self.module, &segs[..cut], &dep)
                    .is_some()
            })
    }

    // ── 타입 ─────────────────────────────────────────────

    /// 식의 타입(경로 문자열) — 수신자 판정에 필요한 만큼만 추론한다.
    fn ty(&self, e: &syn::Expr) -> Option<String> {
        match e {
            syn::Expr::Path(p) => {
                let segs = crate::harvest::path_segments(&p.path);
                if let [one] = segs.as_slice() {
                    if one == "self" {
                        return self.self_ty.clone();
                    }
                    if let Some(b) = self.env.get(one) {
                        return b.ty.clone();
                    }
                }
                let id = self.resolve_path(&segs)?;
                let c = self.sh.index.consts.get(&id)?;
                self.sh
                    .index
                    .resolve_type(self.sh.ctx, &c.module, c.self_ty.as_deref(), c.ty)
            }
            syn::Expr::Field(f) => {
                let owner = self.ty(&f.base)?;
                let syn::Member::Named(name) = &f.member else {
                    return None;
                };
                self.sh
                    .index
                    .field_type(self.sh.ctx, &owner, &name.to_string())
            }
            syn::Expr::Reference(r) => self.ty(&r.expr),
            syn::Expr::Paren(p) => self.ty(&p.expr),
            syn::Expr::Group(g) => self.ty(&g.expr),
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => self.ty(&u.expr),
            syn::Expr::Try(t) => self.ty(&t.expr),
            syn::Expr::Await(a) => self.ty(&a.base),
            syn::Expr::Struct(s) => self.resolve_path(&crate::harvest::path_segments(&s.path)),
            syn::Expr::Call(c) => self.call_ty(c),
            syn::Expr::MethodCall(m) => self.chain_ty(m),
            _ => None,
        }
    }

    /// 호출식의 타입 — 알려진 생성자와 워크스페이스 함수의 반환 타입.
    fn call_ty(&self, c: &syn::ExprCall) -> Option<String> {
        let syn::Expr::Path(p) = &*c.func else {
            return None;
        };
        let segs = crate::harvest::path_segments(&p.path);
        if self.shadowed(&segs) {
            return None;
        }
        if !self.is_workspace(&segs) {
            let full = self.expand(&segs);
            if let Some(t) = self.library_ctor(&full) {
                return Some(t);
            }
            if matches!(full.as_slice(), [.., w, n] if n == "new" && matches!(w.as_str(), "Arc" | "Rc" | "Box"))
            {
                return c.args.first().and_then(|a| self.ty(a));
            }
        }
        let id = self.resolve_path(&segs)?;
        if let Some(f) = self.sh.index.fns.get(&id) {
            return self.sh.index.return_type(self.sh.ctx, f);
        }
        let (owner, name) = id.rsplit_once("::")?;
        if let Some(fs) = self
            .sh
            .index
            .methods
            .get(&(owner.to_string(), name.to_string()))
        {
            return fs
                .iter()
                .find_map(|f| self.sh.index.return_type(self.sh.ctx, f));
        }
        // 외부 타입의 `T::new()`·`T::default()`는 T다.
        if matches!(name, "new" | "default") && !self.is_workspace(&segs) {
            return Some(owner.to_string());
        }
        None
    }

    /// 라이브러리 생성자 경로의 타입(reqwest·ureq).
    fn library_ctor(&self, full: &[String]) -> Option<String> {
        let parts: Vec<&str> = full.iter().map(String::as_str).collect();
        if let Some(lib) = &self.libs.reqwest {
            let tail = match parts.split_first() {
                Some((first, tail)) if first == lib => tail,
                _ => &[][..],
            };
            let t = match tail {
                ["Client", "new" | "default"] => Some("Client"),
                ["blocking", "Client", "new" | "default"] => Some("blocking::Client"),
                ["Client", "builder"] | ["ClientBuilder", "new"] => Some("ClientBuilder"),
                ["blocking", "Client", "builder"] | ["blocking", "ClientBuilder", "new"] => {
                    Some("blocking::ClientBuilder")
                }
                _ => None,
            };
            if let Some(t) = t {
                return Some(format!("{lib}::{t}"));
            }
        }
        if let Some((lib, _)) = &self.libs.ureq {
            let tail = match parts.split_first() {
                Some((first, tail)) if first == lib => tail,
                _ => &[][..],
            };
            let t = match tail {
                ["agent"] | ["Agent", "new" | "new_with_defaults" | "new_with_config"] => {
                    Some("Agent")
                }
                ["builder"] | ["AgentBuilder", "new"] => Some("AgentBuilder"),
                ["Agent", "config_builder"] | ["config", "Config", "builder"] => {
                    Some("ConfigBuilder")
                }
                _ => None,
            };
            if let Some(t) = t {
                return Some(format!("{lib}::{t}"));
            }
        }
        None
    }

    /// 메서드 호출식의 타입.
    /// 메서드 호출의 타입 — 메서드 사슬을 걷는 동안에는 고리마다 한 번만 푼다.
    ///
    /// 방문자는 사슬의 고리마다 수신자 타입을 묻고, 수신자 타입은 사슬의 뿌리까지 내려가야 나온다 — 그대로면
    /// 고리 수의 제곱이다(12,000고리에 100초). 가장 바깥 고리에서 한 번 내려가며 고리마다의 답을 적어 두고
    /// 안쪽 고리는 그것을 읽는다. 답은 그 사슬을 걷는 동안만 둔다(바깥 고리의 방문이 끝나면 비운다) — 고리는
    /// 메서드 이름의 스팬으로 가린다(식 전체의 스팬은 재는 데 식 크기만큼 든다).
    fn chain_ty(&self, m: &syn::ExprMethodCall) -> Option<String> {
        let range = m.method.span().byte_range();
        let keyed = self.chain_depth > 0 && range.start < range.end;
        if keyed {
            if let Some(known) = self.chain_types.borrow().get(&(range.start, range.end)) {
                return known.clone();
            }
        }
        let ty = self.method_ty(m);
        if keyed {
            self.chain_types
                .borrow_mut()
                .insert((range.start, range.end), ty.clone());
        }
        ty
    }

    fn method_ty(&self, m: &syn::ExprMethodCall) -> Option<String> {
        #[cfg(test)]
        METHOD_TYPE_STEPS.with(|c| c.set(c.get() + 1));
        let name = m.method.to_string();
        let recv = self.ty(&m.receiver);
        let pass = PASS_THROUGH.contains(&name.as_str())
            || matches!(
                name.as_str(),
                "get_or_init" | "get_or_try_init" | "lock" | "read"
            )
            || (name == "get" && m.args.is_empty());
        if pass {
            return recv;
        }
        let recv = recv?;
        if let Some(t) = self.builder_step(&recv, &name) {
            return Some(t);
        }
        self.sh
            .index
            .methods
            .get(&(recv, name))?
            .iter()
            .find_map(|f| self.sh.index.return_type(self.sh.ctx, f))
    }

    /// 클라이언트 빌더 체인의 다음 타입.
    fn builder_step(&self, recv: &str, method: &str) -> Option<String> {
        if let Some(lib) = &self.libs.reqwest {
            for (builder, client) in [
                ("ClientBuilder", "Client"),
                ("blocking::ClientBuilder", "blocking::Client"),
            ] {
                if recv == format!("{lib}::{builder}") {
                    return Some(if method == "build" {
                        format!("{lib}::{client}")
                    } else {
                        recv.to_string()
                    });
                }
            }
        }
        if let Some((lib, _)) = &self.libs.ureq {
            if recv == format!("{lib}::AgentBuilder") {
                return Some(if method == "build" {
                    format!("{lib}::Agent")
                } else {
                    recv.to_string()
                });
            }
            if recv == format!("{lib}::ConfigBuilder") {
                return Some(if method == "build" {
                    format!("{lib}::Config")
                } else {
                    recv.to_string()
                });
            }
            if recv == format!("{lib}::Config") && method == "new_agent" {
                return Some(format!("{lib}::Agent"));
            }
        }
        None
    }

    /// 타입이 요청 클라이언트인가.
    fn client_of(&self, ty: Option<&str>) -> Option<Client> {
        let ty = ty?;
        if let Some(lib) = &self.libs.reqwest {
            if ty == format!("{lib}::Client") || ty == format!("{lib}::blocking::Client") {
                return Some(Client::Reqwest);
            }
        }
        if let Some((lib, _)) = &self.libs.ureq {
            if ty == format!("{lib}::Agent") {
                return Some(Client::Ureq);
            }
        }
        None
    }

    // ── 값 ───────────────────────────────────────────────

    /// 식의 문자열·URL 값.
    fn eval(&self, e: &syn::Expr) -> Val {
        self.eval_depth(e, 0)
    }

    fn eval_depth(&self, e: &syn::Expr, depth: usize) -> Val {
        if depth > 32 {
            return Val::unknown();
        }
        let d = depth + 1;
        match e {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) => Val::Str(vec![Piece::Lit(s.value())], None),
            syn::Expr::Path(p) => self.eval_path(&crate::harvest::path_segments(&p.path), d),
            syn::Expr::Field(f) => self.eval_field(f),
            syn::Expr::Macro(m) => self.eval_macro(&m.mac, d),
            syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::Add(_)) => {
                concat(self.eval_depth(&b.left, d), self.eval_depth(&b.right, d))
            }
            syn::Expr::Reference(r) => self.eval_depth(&r.expr, d),
            syn::Expr::Paren(p) => self.eval_depth(&p.expr, d),
            syn::Expr::Group(g) => self.eval_depth(&g.expr, d),
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                self.eval_depth(&u.expr, d)
            }
            syn::Expr::Try(t) => self.eval_depth(&t.expr, d),
            syn::Expr::MethodCall(m) => self.eval_method(m, d),
            syn::Expr::Call(c) => self.eval_call(c, d),
            _ => Val::unknown(),
        }
    }

    /// 경로 값 — 지역 변수, 문자열 상수·static. `depth`는 상수가 상수를 가리키는 사슬에도
    /// 이어져 깊은 사슬이 스택을 넘기지 않게 한다.
    fn eval_path(&self, segs: &[String], depth: usize) -> Val {
        if let [one] = segs {
            if let Some(b) = self.env.get(one) {
                if self.env.is_cfg_split(one) {
                    self.sh
                        .out
                        .borrow_mut()
                        .unstable_consts
                        .insert(format!("{}::{{local}}::{one}", self.module));
                }
                return b.val.clone();
            }
        }
        // 이름이 `#[cfg]`로 갈린 서로 다른 항목을 가리킬 수 있으면 어느 값도 확정하지 않는다 —
        // `#[cfg(windows)] const ALT` 옆 `#[cfg(not(windows))] use defaults::ALT;`에서 한쪽을 고르면 다른
        // 빌드의 요청이 사실이 된다.
        let canon = self.canon(segs);
        if self.sh.ctx.is_ambiguous(&self.module, &canon) {
            self.sh.out.borrow_mut().unstable_consts.insert(format!(
                "{}::{}",
                self.module,
                segs.join("::")
            ));
            return Val::unknown();
        }
        match self.resolve_path(segs) {
            Some(id) if self.sh.index.consts.contains_key(&id) => self.eval_const(&id, depth),
            _ => Val::unknown(),
        }
    }

    /// 상수·static의 값(순환 방지 캐시). 깊이 상한에 닿은 사슬은 모르는 값(`baseRef`)이다.
    fn eval_const(&self, id: &str, depth: usize) -> Val {
        if let Some(cached) = self.sh.consts.borrow().get(id) {
            return cached
                .clone()
                .unwrap_or_else(|| Val::Other(Origin::Base(id.to_string())));
        }
        self.sh.consts.borrow_mut().insert(id.to_string(), None);
        let Some(c) = self.sh.index.consts.get(id) else {
            return Val::unknown();
        };
        if c.unstable {
            // `#[cfg]`로 갈린 값이나 `static mut` — 한 값을 확정하지 않고 base로 남긴다.
            self.sh
                .out
                .borrow_mut()
                .unstable_consts
                .insert(id.to_string());
            return Val::Other(Origin::Base(id.to_string()));
        }
        let scanner = Scanner {
            sh: self.sh,
            mode: self.mode,
            module: c.module.clone(),
            file: self.file.clone(),
            imports: self.sh.index.imports(self.sh.ctx, &c.module),
            libs: self.libs,
            self_ty: c.self_ty.clone(),
            env: Env::default(),
            mutated: BTreeSet::new(),
            touched: BTreeSet::new(),
            ref_params: BTreeMap::new(),
            chain_types: RefCell::new(BTreeMap::new()),
            chain_depth: 0,
            in_wrapper: false,
            cfgs: self.sh.ctx.module_cfgs(&c.module),
        };
        let v = scanner.eval_depth(c.expr, depth);
        let known = match v {
            Val::Str(..) | Val::Url(..) => Some(v.with_ref(Some(id.to_string()))),
            Val::Other(_) => None,
        };
        self.sh
            .consts
            .borrow_mut()
            .insert(id.to_string(), known.clone());
        known.unwrap_or_else(|| Val::Other(Origin::Base(id.to_string())))
    }

    /// 필드 값 — 생성자들이 모두 같은 리터럴·상수로 채운 필드만 값이 있다.
    fn eval_field(&self, f: &syn::ExprField) -> Val {
        let syn::Member::Named(name) = &f.member else {
            return Val::unknown();
        };
        let Some(owner) = self.ty(&f.base) else {
            return Val::unknown();
        };
        if !self.sh.index.structs.contains_key(&owner) {
            return Val::unknown();
        }
        let name = name.to_string();
        let id = format!("{owner}::{name}");
        match self.sh.resolved.borrow().get(&(owner, name)) {
            Some(v) => v.clone().with_ref(Some(id)),
            None => Val::Other(Origin::Base(id)),
        }
    }

    /// 메서드 호출 값 — 문자열 변환, `Url::join`.
    fn eval_method(&self, m: &syn::ExprMethodCall, d: usize) -> Val {
        let name = m.method.to_string();
        if PASS_THROUGH.contains(&name.as_str()) {
            return self.eval_depth(&m.receiver, d);
        }
        if name == "join" && m.args.len() == 1 {
            if let Val::Url(u, r) = self.eval_depth(&m.receiver, d) {
                let arg = self.eval_depth(&m.args[0], d);
                return Val::Url(u.join(&arg.pieces()), r);
            }
        }
        Val::unknown()
    }

    /// 호출 값 — `Url::parse`, `String::from`, `String::new`.
    fn eval_call(&self, c: &syn::ExprCall, d: usize) -> Val {
        let syn::Expr::Path(p) = &*c.func else {
            return Val::unknown();
        };
        let segs = crate::harvest::path_segments(&p.path);
        if self.shadowed(&segs) || self.is_workspace(&segs) {
            return Val::unknown();
        }
        let full = self.expand(&segs);
        let parts: Vec<&str> = full.iter().map(String::as_str).collect();
        let url_lib = |l: &str| l == "url" || self.libs.reqwest.as_deref() == Some(l);
        match parts.as_slice() {
            [lib, "Url", "parse"] if url_lib(lib) && c.args.len() == 1 => {
                let arg = self.eval_depth(&c.args[0], d);
                let r = arg.base_ref();
                Val::Url(UrlVal::parse(&arg.pieces(), true), r)
            }
            ["String", "from"] | ["std", "string", "String", "from"] if c.args.len() == 1 => {
                self.eval_depth(&c.args[0], d)
            }
            ["String", "new"] | ["String", "default"] => Val::Str(Vec::new(), None),
            _ => Val::unknown(),
        }
    }

    /// 매크로 값 — `format!` 계열과 `concat!`.
    fn eval_macro(&self, mac: &syn::Macro, d: usize) -> Val {
        let name = mac
            .path
            .segments
            .last()
            .map(|s| s.ident.to_string())
            .unwrap_or_default();
        let args = mac.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        );
        let Ok(args) = args else {
            return Val::unknown();
        };
        let args: Vec<syn::Expr> = args.into_iter().collect();
        match name.as_str() {
            "format" | "format_args" => self.eval_format(&args, d),
            "concat" => {
                let mut pieces = Vec::new();
                for a in &args {
                    match a {
                        syn::Expr::Lit(l) => match &l.lit {
                            syn::Lit::Str(s) => pieces.push(Piece::Lit(s.value())),
                            syn::Lit::Int(i) => pieces.push(Piece::Lit(i.base10_digits().into())),
                            syn::Lit::Char(c) => pieces.push(Piece::Lit(c.value().to_string())),
                            syn::Lit::Bool(b) => pieces.push(Piece::Lit(b.value.to_string())),
                            _ => pieces.push(Piece::Value(Origin::Unknown)),
                        },
                        _ => pieces.push(Piece::Value(Origin::Unknown)),
                    }
                }
                Val::Str(pieces, None)
            }
            _ => Val::unknown(),
        }
    }

    /// `format!("..", args)` — Display 자리표시자만 값을 잇고, 서식 지정이 있으면 모르는
    /// 값이다(`{:?}`는 따옴표를 붙인다).
    fn eval_format(&self, args: &[syn::Expr], d: usize) -> Val {
        let Some((fmt, rest)) = args.split_first() else {
            return Val::unknown();
        };
        let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(fmt),
            ..
        }) = fmt
        else {
            return Val::unknown();
        };
        let mut positional: Vec<&syn::Expr> = Vec::new();
        let mut named: BTreeMap<String, &syn::Expr> = BTreeMap::new();
        for a in rest {
            match a {
                syn::Expr::Assign(asg) => {
                    if let syn::Expr::Path(p) = &*asg.left {
                        if let Some(id) = p.path.get_ident() {
                            named.insert(id.to_string(), &asg.right);
                            continue;
                        }
                    }
                    return Val::unknown();
                }
                other => positional.push(other),
            }
        }
        let Some(segments) = parse_format(&fmt.value()) else {
            return Val::unknown();
        };
        let mut pieces = Vec::new();
        let mut next = 0usize;
        let mut lead_ref = None;
        for (i, seg) in segments.into_iter().enumerate() {
            match seg {
                FmtSeg::Lit(t) => pieces.push(Piece::Lit(t)),
                FmtSeg::Arg { key, spec } => {
                    let v = match key {
                        FmtKey::Next => {
                            next += 1;
                            positional.get(next - 1).map(|e| self.eval_depth(e, d))
                        }
                        FmtKey::Index(n) => positional.get(n).map(|e| self.eval_depth(e, d)),
                        FmtKey::Name(n) => match named.get(&n) {
                            Some(e) => Some(self.eval_depth(e, d)),
                            None => Some(self.eval_path(&[n], d)),
                        },
                    };
                    let Some(v) = v else {
                        return Val::unknown();
                    };
                    if i == 0 {
                        lead_ref = v.base_ref();
                    }
                    if spec.is_empty() {
                        pieces.extend(v.pieces());
                    } else {
                        let origin = match v {
                            Val::Other(o) => o,
                            _ => Origin::Unknown,
                        };
                        pieces.push(Piece::Value(origin));
                    }
                }
            }
        }
        Val::Str(pieces, lead_ref)
    }

    /// 지역 변수 초기식 — 모든 가지가 `?`로 시작하거나 빈 문자열이면 query 꼬리다.
    fn eval_local(&self, e: &syn::Expr) -> Val {
        if matches!(e, syn::Expr::If(_) | syn::Expr::Match(_)) {
            let mut branches = Vec::new();
            // 가지의 끝 식은 바깥 환경에서 평가한다. 가지가 묶은 이름(패턴·`if let`)을 쓰는
            // 끝 식은 그 평가가 바깥의 동명 값을 읽으므로, 식 자체가 `?` 리터럴로 시작할
            // 때만 받는다. 끝 식 앞에 문장이 있는 가지는 받지 않는다.
            if branch_tails(e, &mut Vec::new(), &mut branches)
                && !branches.is_empty()
                && branches.iter().all(|(b, bound)| {
                    if mentions(b, bound) {
                        leads_with_query(b)
                    } else {
                        self.is_query_like(b)
                    }
                })
            {
                return Val::Str(vec![Piece::QueryTail], None);
            }
            return Val::unknown();
        }
        self.eval(e)
    }

    /// 값이 빈 문자열이거나 `?` 리터럴로 시작하는가.
    fn is_query_like(&self, e: &syn::Expr) -> bool {
        match self.eval(e) {
            Val::Str(p, _) => match p.first() {
                None => true,
                Some(Piece::Lit(l)) => l.is_empty() || l.starts_with('?'),
                Some(_) => false,
            },
            _ => false,
        }
    }

    // ── 호출 사실 ─────────────────────────────────────────

    /// 호출 위치의 CallSite를 기록한다(`Emit` 단계만).
    ///
    /// `method_param`은 동사 식이 매개변수인지다 — 동사를 흘려보내는 함수도 선언되지
    /// 않은 래퍼 싱크다.
    fn record(
        &self,
        span: proc_macro2::Span,
        method: Option<String>,
        v: &Val,
        lib: Client,
        method_param: bool,
    ) {
        let dots = !(lib == Client::Ureq && self.libs.ureq.as_ref().is_some_and(|(_, m)| *m >= 3));
        let outcome = match v {
            Val::Str(p, _) => UrlVal::parse(p, dots).outcome(),
            Val::Url(u, _) => u.outcome(),
            Val::Other(_) => dynamic(),
        };
        let dynamic_path = matches!(outcome, Outcome::Dynamic { .. });
        let param_driven = (dynamic_path && passes_param(&v.pieces())) || method_param;
        self.push_call(
            span,
            method,
            outcome,
            v.base_ref(),
            None,
            None,
            param_driven,
        );
    }

    /// 식이 감싸는 함수의 매개변수 그대로인가.
    fn is_param(&self, e: &syn::Expr) -> bool {
        match strip(e) {
            syn::Expr::Path(p) => p.path.get_ident().is_some_and(|id| {
                matches!(
                    self.env.get(&id.to_string()),
                    Some(Binding {
                        val: Val::Other(Origin::Param(_)),
                        ..
                    })
                )
            }),
            _ => false,
        }
    }

    /// 사실 하나를 결과에 넣는다. 선언된 래퍼 본문의 dynamic 호출은 싣지 않는다.
    #[allow(clippy::too_many_arguments)]
    fn push_call(
        &self,
        span: proc_macro2::Span,
        method: Option<String>,
        outcome: Outcome,
        base_ref: Option<String>,
        service: Option<String>,
        wrapper: Option<usize>,
        param_driven: bool,
    ) {
        if self.mode != Mode::Emit {
            return;
        }
        let mut out = self.sh.out.borrow_mut();
        if let Some(i) = wrapper {
            *out.wrapper_calls.entry(i).or_default() += 1;
        }
        if outcome == Outcome::Unrequestable {
            out.unrequestable += 1;
            return;
        }
        let unproven = matches!(outcome, Outcome::Dynamic { .. }) || method.is_none();
        if unproven && self.in_wrapper && wrapper.is_none() {
            return;
        }
        if unproven && param_driven && wrapper.is_none() {
            out.undeclared += 1;
        }
        out.calls.push(CallSite {
            loc: Loc {
                file: self.file.clone(),
                span,
            },
            module: self.module.clone(),
            method,
            outcome,
            base_ref,
            service,
        });
    }

    /// `reqwest::Method::GET`·`http::Method::GET` 경로의 동사 — 라이브러리 상수만 푼다.
    fn library_method(&self, e: &syn::Expr) -> Option<String> {
        let syn::Expr::Path(p) = strip(e) else {
            return None;
        };
        let full = self.expand(&crate::harvest::path_segments(&p.path));
        let parts: Vec<&str> = full.iter().map(String::as_str).collect();
        let lib_ok = |l: &str| l == "http" || self.libs.reqwest.as_deref() == Some(l);
        match parts.as_slice() {
            [lib, "Method", v] if lib_ok(lib) && VERBS.contains(v) => Some(v.to_string()),
            _ => None,
        }
    }

    /// 문자열 리터럴(상수 포함) 동사 — ureq `request("GET", url)`.
    fn literal_method(&self, e: &syn::Expr) -> Option<String> {
        match self.eval(e) {
            Val::Str(p, _) => match p.as_slice() {
                [Piece::Lit(s)] if VERBS.contains(&s.as_str()) => Some(s.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// 자유 함수·연관 함수 호출이 요청·래퍼 호출인가.
    fn check_call(&mut self, c: &syn::ExprCall) {
        let syn::Expr::Path(p) = &*c.func else {
            return;
        };
        let segs = crate::harvest::path_segments(&p.path);
        if self.shadowed(&segs) {
            // 지역 클로저·지역 fn 호출 — 같은 이름의 임포트(`use reqwest::get;`)가 아니다.
            return;
        }
        if self.is_workspace(&segs) {
            self.check_wrapper_call(c, &segs);
            return;
        }
        let full = self.expand(&segs);
        let parts: Vec<&str> = full.iter().map(String::as_str).collect();
        let args: Vec<&syn::Expr> = c.args.iter().collect();
        // 식의 스팬은 요청으로 판정된 자리에서만 잰다 — `span()`은 식 전체를 토큰으로 다시 펴므로 중첩된
        // 호출마다 재면 깊이의 제곱이 든다.
        if let Some(lib) = self.libs.reqwest.clone() {
            match (parts.as_slice(), args.as_slice()) {
                ([l, "get"] | [l, "blocking", "get"], [url]) if *l == lib => {
                    let v = self.eval(url);
                    self.record(c.span(), Some("GET".into()), &v, Client::Reqwest, false);
                }
                ([l, "Request", "new"] | [l, "blocking", "Request", "new"], [m, url])
                    if *l == lib =>
                {
                    let method = self.library_method(m);
                    let v = self.eval(url);
                    self.record(c.span(), method, &v, Client::Reqwest, self.is_param(m));
                }
                _ => {}
            }
        }
        if let Some((lib, _)) = self.libs.ureq.clone() {
            match (parts.as_slice(), args.as_slice()) {
                ([l, verb], [url]) if *l == lib && is_verb_method(Client::Ureq, verb) => {
                    let v = self.eval(url);
                    self.record(
                        c.span(),
                        Some(verb.to_ascii_uppercase()),
                        &v,
                        Client::Ureq,
                        false,
                    );
                }
                ([l, "request" | "request_url"], [m, url]) if *l == lib => {
                    let method = self.literal_method(m);
                    let v = self.eval(url);
                    self.record(c.span(), method, &v, Client::Ureq, self.is_param(m));
                }
                _ => {}
            }
        }
    }

    /// 메서드 호출이 클라이언트 요청·래퍼 호출인가. 보내기 메서드면 수신자를
    /// 증명하지 못한 요청 모양 호출을 센다.
    fn check_method(&mut self, m: &syn::ExprMethodCall) {
        let name = m.method.to_string();
        let recv_ty = self.ty(&m.receiver);
        let client = self.client_of(recv_ty.as_deref());
        let args: Vec<&syn::Expr> = m.args.iter().collect();
        match (client, name.as_str(), args.as_slice()) {
            (Some(k), verb, [url]) if is_verb_method(k, verb) => {
                let v = self.eval(url);
                self.record(m.span(), Some(verb.to_ascii_uppercase()), &v, k, false);
                return;
            }
            (Some(k), "request", [method_expr, url]) => {
                let method = match k {
                    Client::Reqwest => self.library_method(method_expr),
                    Client::Ureq => self.literal_method(method_expr),
                };
                let v = self.eval(url);
                self.record(m.span(), method, &v, k, self.is_param(method_expr));
                return;
            }
            _ => {}
        }
        if SEND_METHODS.contains(&name.as_str()) && self.mode == Mode::Emit {
            if let Some(verb_call) = request_call_in_chain(&m.receiver) {
                if self
                    .client_of(self.ty(&verb_call.receiver).as_deref())
                    .is_none()
                    && (self.libs.reqwest.is_some() || self.libs.ureq.is_some())
                {
                    self.sh.out.borrow_mut().unproven += 1;
                }
            }
        }
        if let Some(owner) = recv_ty {
            self.check_wrapper_method(m, &owner, &name);
        }
    }

    /// 워크스페이스 함수·연관 함수·튜플 구조체 생성이 선언된 래퍼인가.
    fn check_wrapper_call(&mut self, c: &syn::ExprCall, segs: &[String]) {
        let Some(id) = self.resolve_path(segs) else {
            return;
        };
        let args: Vec<CallArg> = c.args.iter().map(|a| self.call_arg(None, a)).collect();
        let exprs: Vec<&syn::Expr> = c.args.iter().collect();
        if let Some(&i) = self.sh.ctor_wrappers.get(&id) {
            self.emit_wrapper(i, c.span(), &args, &exprs);
            return;
        }
        // 찾은 정점은 아래 함수 래퍼 표 조회에만 쓰인다 — 표가 비면 찾지 않는다. 인자 평가
        // (call_arg)는 상수 평가 캐시를 채우는 순서가 출력에 닿을 수 있어 위에 그대로 둔다.
        if self.sh.fn_wrappers.is_empty() {
            return;
        }
        // 처음 해석한 ID를 끝까지 쓴다 — 짧은 이름을 모듈 기준으로 다시 찾으면 블록 안의 `use`가 가리킨
        // 함수 대신 모듈의 같은 이름(선언된 래퍼)이 잡힌다.
        let vertex = self.sh.ctx.vertex_of(&id).unwrap_or(id);
        let Some(&i) = self.sh.fn_wrappers.get(&vertex) else {
            return;
        };
        // 메서드를 경로로 부르면(UFCS) 첫 인자가 수신자다 — 선언 index는 수신자를 뺀다.
        let skip = usize::from(self.has_receiver(&vertex));
        self.emit_wrapper(
            i,
            c.span(),
            &args[skip.min(args.len())..],
            &exprs[skip.min(exprs.len())..],
        );
    }

    /// 정점 ID가 self 수신자를 받는 메서드인가.
    fn has_receiver(&self, vertex: &str) -> bool {
        let Some((owner, name)) = vertex.rsplit_once("::") else {
            return false;
        };
        let owner = owner.split("::<").next().unwrap_or(owner);
        self.sh
            .index
            .methods
            .get(&(owner.to_string(), name.to_string()))
            .is_some_and(|fs| fs.iter().any(|f| f.sig.receiver().is_some()))
    }

    /// 수신자 타입이 래퍼 소유 타입인 메서드 호출.
    ///
    /// 호출이 실제로 가는 메서드를 먼저 정한다. 같은 이름의 고유 메서드가 있으면 메서드
    /// 호출은 고유 메서드로 간다 — 트레이트 구현만 래퍼로 선언됐다면 이 호출은 래퍼가
    /// 아니다. 고유 메서드가 없고 그 이름을 가진 트레이트 구현이 여럿이면 어느 쪽인지
    /// 모르므로 래퍼 호출로 세지 않고 한계로 남긴다.
    fn check_wrapper_method(&mut self, m: &syn::ExprMethodCall, owner: &str, name: &str) {
        let inherent = format!("{owner}::{name}");
        let trait_prefix = format!("{owner}::<");
        let suffix = format!(">::{name}");
        let known = self
            .sh
            .index
            .methods
            .get(&(owner.to_string(), name.to_string()));
        let has_inherent = known.is_some_and(|fs| fs.iter().any(|f| !f.in_trait));
        let trait_impls = known.map_or(0, |fs| fs.iter().filter(|f| f.in_trait).count());
        let hit = if has_inherent {
            self.sh.fn_wrappers.get(&inherent).copied()
        } else {
            let mut hits = self
                .sh
                .fn_wrappers
                .iter()
                .filter(|(id, _)| {
                    **id == inherent || (id.starts_with(&trait_prefix) && id.ends_with(&suffix))
                })
                .map(|(_, &i)| i);
            match (hits.next(), hits.next()) {
                (Some(one), None) if trait_impls <= 1 => Some(one),
                (None, _) => None,
                _ => {
                    if self.mode == Mode::Emit {
                        self.sh.out.borrow_mut().ambiguous_wrapper_calls += 1;
                    }
                    None
                }
            }
        };
        let Some(i) = hit else {
            return;
        };
        let args: Vec<CallArg> = m.args.iter().map(|a| self.call_arg(None, a)).collect();
        let exprs: Vec<&syn::Expr> = m.args.iter().collect();
        self.emit_wrapper(i, m.span(), &args, &exprs);
    }

    /// 구조체 리터럴 생성 래퍼(`Endpoint { method, path }`).
    fn check_wrapper_struct(&mut self, s: &syn::ExprStruct) {
        let Some(id) = self.resolve_path(&crate::harvest::path_segments(&s.path)) else {
            return;
        };
        let Some(&i) = self.sh.ctor_wrappers.get(&id) else {
            return;
        };
        let mut args = Vec::new();
        let mut exprs = Vec::new();
        for fv in &s.fields {
            let label = match &fv.member {
                syn::Member::Named(n) => Some(n.to_string()),
                syn::Member::Unnamed(_) => None,
            };
            args.push(self.call_arg(label, &fv.expr));
            exprs.push(&fv.expr);
        }
        self.emit_wrapper(i, s.span(), &args, &exprs);
    }

    /// 호출 인자 하나를 바인딩 입력으로 바꾼다.
    fn call_arg(&self, label: Option<String>, e: &syn::Expr) -> CallArg {
        let value = match strip(e) {
            syn::Expr::Path(p) => {
                let segs = crate::harvest::path_segments(&p.path);
                let local = matches!(segs.as_slice(), [one] if self.env.get(one).is_some());
                match self.eval_path(&segs, 0) {
                    Val::Str(pieces, _) if !local => match pieces.as_slice() {
                        [Piece::Lit(s)] => ArgValue::Literal(s.clone()),
                        _ => ArgValue::Other,
                    },
                    _ if local => ArgValue::Other,
                    _ => segs
                        .last()
                        .map_or(ArgValue::Other, |s| ArgValue::EnumCase(s.clone())),
                }
            }
            other => match self.eval(other) {
                Val::Str(pieces, _) => match pieces.as_slice() {
                    [Piece::Lit(s)] => ArgValue::Literal(s.clone()),
                    _ => ArgValue::Other,
                },
                _ => ArgValue::Other,
            },
        };
        CallArg { label, value }
    }

    /// 선언된 래퍼 호출을 사실로 낸다.
    fn emit_wrapper(
        &mut self,
        i: usize,
        span: proc_macro2::Span,
        args: &[CallArg],
        exprs: &[&syn::Expr],
    ) {
        let w = &self.sh.wrappers[i];
        let method = wrappers::bind_method(&w.method_spec(), args);
        let path_pos = wrappers::find_arg(&w.path_arg, args)
            .and_then(|a| args.iter().position(|x| std::ptr::eq(x, a)));
        let anchor = if w.path_anchor == "root" {
            PathAnchor::Root
        } else {
            PathAnchor::Base
        };
        // 래퍼 경로 인자는 base 뒤의 경로라 baseRef를 싣지 않는다(base는 래퍼 안에 있다).
        let outcome = match path_pos.and_then(|p| exprs.get(p)) {
            Some(e) => wrapper_outcome(&self.eval(e).pieces(), anchor),
            None => dynamic(),
        };
        let service = w.service.clone();
        self.push_call(span, method, outcome, None, service, Some(i), false);
    }

    /// 모델링하지 않는 클라이언트 크레이트 경로의 사용을 센다.
    fn check_unmodelled(&mut self, segs: &[String]) {
        if self.mode != Mode::Emit || self.libs.unmodelled.is_empty() || self.is_workspace(segs) {
            return;
        }
        let full = self.expand(segs);
        let Some(first) = full.first() else { return };
        if !self.libs.unmodelled.contains(first) {
            return;
        }
        // hyper·hyper-util은 서버에도 쓰인다 — client 경로만 센다.
        let server_capable = first == "hyper" || first == "hyper_util";
        if server_capable && !full.iter().any(|s| s == "client" || s == "Client") {
            return;
        }
        *self
            .sh
            .out
            .borrow_mut()
            .unmodelled
            .entry(first.clone())
            .or_default() += 1;
    }

    /// 패턴의 이름들을 바인딩한다. 단순 이름이면 값·타입을 싣고, 분해 패턴은 모르는 값이다.
    fn bind_pat(&mut self, pat: &syn::Pat, val: Val, ty: Option<String>) {
        match pat {
            syn::Pat::Ident(i) if i.subpat.is_none() => {
                let name = i.ident.to_string();
                let val = if self.mutated.contains(&name) {
                    Val::unknown()
                } else {
                    val
                };
                self.env.bind(name, Binding { val, ty });
            }
            syn::Pat::Type(t) => {
                let ty = self.resolve_type(&t.ty).or(ty);
                self.bind_pat(&t.pat, val, ty);
            }
            other => {
                for name in pat_names(other) {
                    self.env.bind(
                        name,
                        Binding {
                            val: Val::unknown(),
                            ty: None,
                        },
                    );
                }
            }
        }
    }

    /// 조건식을 왼쪽부터 걷는다 — let 체인의 `let` 패턴은 그 오른쪽 식과 본문에서 보인다.
    ///
    /// 조건 전체를 먼저 방문하고 나중에 묶으면 `if let Some(url) = arg && { get(url); true }`의
    /// 오른쪽이 바깥 `url`을 읽는다.
    fn visit_cond(&mut self, cond: &syn::Expr) {
        match cond {
            syn::Expr::Let(l) => {
                self.visit_expr(&l.expr);
                self.poison_pat(&l.pat, self.scrutinee_borrow(&l.expr));
                self.bind_pat(&l.pat, Val::unknown(), None);
            }
            syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => {
                self.visit_cond(&b.left);
                self.visit_cond(&b.right);
            }
            syn::Expr::Paren(p) => self.visit_cond(&p.expr),
            other => self.visit_expr(other),
        }
    }

    /// 블록 안의 항목을 미리 올린다 — 지역 `fn`·`const`·`static`·`use`는 블록 전체에서
    /// 모듈의 동명 항목을 가린다.
    ///
    /// 지역 `const`·`static`의 값은 테스트가 아닌 선언이 하나이고 무조건일 때만 확정한다. `#[cfg(unix)]`와
    /// `#[cfg(windows)]`로 갈린 같은 이름의 마지막 선언을 고르면 다른 타깃의 URL이 사실이 되고, 하나뿐인
    /// `#[cfg(unix)]` 선언도 unix가 아닌 빌드에서는 바깥의 같은 이름에 자리를 내준다.
    ///
    /// 이름을 모두 묶은 뒤에 초기식을 평가한다 — 블록의 항목은 적힌 순서와 무관하게 서로를 본다. 적힌 순서대로
    /// 묶으며 평가하면 `const TARGET: &str = URL;` 뒤에 적힌 지역 `URL`이 아직 없어 바깥 모듈의 `URL`이 값이
    /// 된다. 앞을 가리키는 사슬은 두 바퀴까지 풀고, 그래도 모르는 값은 모르는 채로 둔다.
    fn hoist_items(&mut self, b: &syn::Block) {
        let decls = local_const_decls(&b.stmts);
        let sole = |name: &str| decls.get(name) == Some(&(1, true));
        // (이름, 초기식, 타입) — 값을 확정해도 되는 선언만.
        let mut fixed: Vec<(String, &syn::Expr, Option<String>)> = Vec::new();
        for stmt in &b.stmts {
            let syn::Stmt::Item(item) = stmt else {
                continue;
            };
            match item {
                // 감싸는 조건과 함께 성립하지 않는 `use`는 없는 선언이다 — 바깥 바인딩이 그대로 보인다.
                syn::Item::Use(u) => match self.presence(&u.attrs) {
                    Presence::Always => self.env.add_use(u, false),
                    Presence::Sometimes => self.env.add_use(u, true),
                    Presence::Never => {}
                },
                syn::Item::Fn(f) if self.presence(&f.attrs) != Presence::Never => {
                    self.env
                        .bind(f.sig.ident.to_string(), Binding::unknown(None));
                }
                syn::Item::Const(c) if !is_test_item(&c.attrs) => {
                    let name = c.ident.to_string();
                    let ty = self.resolve_type(&c.ty);
                    if sole(&name) {
                        fixed.push((name.clone(), &c.expr, ty.clone()));
                        self.env.bind(name, Binding::unknown(ty));
                    } else {
                        self.env.bind_cfg_split(name, ty);
                    }
                }
                syn::Item::Static(st) if !is_test_item(&st.attrs) => {
                    let name = st.ident.to_string();
                    let ty = self.resolve_type(&st.ty);
                    if !sole(&name) {
                        self.env.bind_cfg_split(name, ty);
                        continue;
                    }
                    if matches!(st.mutability, syn::StaticMutability::None) {
                        fixed.push((name.clone(), &st.expr, ty.clone()));
                    }
                    self.env.bind(name, Binding::unknown(ty));
                }
                _ => {}
            }
        }
        // 값을 확정하지 않는 이름(조건부 선언, `static mut`)은 위에서 묶은 채로 남는다.
        for _ in 0..2 {
            for (name, expr, ty) in &fixed {
                let b = Binding {
                    val: self.eval(expr),
                    ty: ty.clone(),
                };
                self.env.bind(name.clone(), b);
            }
        }
    }

    /// 읽지 못한 매크로에 요청 호출처럼 보이는 토큰이 있는가 — 클라이언트 타입의 지역
    /// 이름, HTTP 라이브러리 이름, 보내기 메서드.
    fn macro_may_request(&self, mac: &syn::Macro) -> bool {
        fn idents(ts: proc_macro2::TokenStream, out: &mut Vec<String>) {
            for t in ts {
                match t {
                    proc_macro2::TokenTree::Ident(i) => out.push(i.to_string()),
                    proc_macro2::TokenTree::Group(g) => idents(g.stream(), out),
                    _ => {}
                }
            }
        }
        let mut names = Vec::new();
        idents(mac.tokens.clone(), &mut names);
        names.iter().any(|n| {
            SEND_METHODS.contains(&n.as_str())
                || self.libs.reqwest.as_deref() == Some(n.as_str())
                || self.libs.ureq.as_ref().is_some_and(|(l, _)| l == n)
                || self
                    .env
                    .get(n)
                    .is_some_and(|b| self.client_of(b.ty.as_deref()).is_some())
        })
    }
}

impl<'ast> Visit<'ast> for Scanner<'_, '_> {
    fn visit_block(&mut self, b: &'ast syn::Block) {
        self.env.push();
        self.hoist_items(b);
        syn::visit::visit_block(self, b);
        self.env.pop();
    }

    /// 테스트 전용 문장(`#[cfg(test)] let url = ..;`, `#[cfg(test)] get(..);`, `#[cfg(test)] { .. }`)은 읽지
    /// 않는다 — 초기식의 요청도, 그 `let`이 묶는 이름도 `tests: excluded`인 문서에 없다. 묶으면 테스트 값이
    /// 운영 `url`을 가려 운영 빌드에 없는 URL이 사실로 나간다.
    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        let attrs: &[syn::Attribute] = match stmt {
            syn::Stmt::Local(l) => &l.attrs,
            syn::Stmt::Expr(e, _) => crate::harvest::expr_attrs(e),
            syn::Stmt::Macro(m) => &m.attrs,
            // 항목은 저마다의 방문과 [`Scanner::hoist_items`]가 거른다.
            syn::Stmt::Item(_) => &[],
        };
        if self.presence(attrs) != Presence::Never {
            self.within(attrs, |s| syn::visit::visit_stmt(s, stmt));
        }
    }

    fn visit_local(&mut self, l: &'ast syn::Local) {
        if let Some(init) = &l.init {
            self.visit_expr(&init.expr);
            if let Some((_, div)) = &init.diverge {
                self.visit_expr(div);
            }
            self.poison_pat(&l.pat, self.scrutinee_borrow(&init.expr));
        }
        self.note_alias(l);
        // 조건을 증명하지 못한 `let`(`#[cfg(unix)] let url = ..;`)은 꺼진 빌드에서 바깥의 같은 이름을 그대로
        // 둔다 — 이름은 가리되 값은 확정하지 않는다.
        let (val, ty) = match &l.init {
            Some(init) if init.diverge.is_none() && is_unconditional(&l.attrs) => {
                (self.eval_local(&init.expr), self.ty(&init.expr))
            }
            _ => (Val::unknown(), None),
        };
        self.bind_pat(&l.pat, val, ty);
    }

    fn visit_expr_closure(&mut self, c: &'ast syn::ExprClosure) {
        self.env.push();
        for input in &c.inputs {
            self.bind_pat(input, Val::unknown(), None);
        }
        self.visit_expr(&c.body);
        self.env.pop();
    }

    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        self.env.push();
        self.visit_cond(&e.cond);
        self.visit_block(&e.then_branch);
        self.env.pop();
        if let Some((_, other)) = &e.else_branch {
            self.visit_expr(other);
        }
    }

    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        self.env.push();
        self.visit_cond(&e.cond);
        self.visit_block(&e.body);
        self.env.pop();
    }

    /// 테스트 전용이거나 감싸는 조건과 함께 성립하지 않는 팔(`#[cfg(test)] true => get("…/fixture")`)은 패턴도
    /// 가드도 본문도 읽지 않는다 — 읽으면 운영 빌드에 없는 요청이 `tests: excluded`인 문서의 사실이 된다.
    fn visit_expr_match(&mut self, e: &'ast syn::ExprMatch) {
        let borrow = self.scrutinee_borrow(&e.expr);
        self.visit_expr(&e.expr);
        for arm in &e.arms {
            if self.presence(&arm.attrs) == Presence::Never {
                continue;
            }
            self.poison_pat(&arm.pat, borrow);
            self.within(&arm.attrs, |s| s.visit_arm(arm));
        }
    }

    fn visit_expr_for_loop(&mut self, e: &'ast syn::ExprForLoop) {
        self.visit_expr(&e.expr);
        self.env.push();
        self.bind_pat(&e.pat, Val::unknown(), None);
        self.visit_block(&e.body);
        self.env.pop();
    }

    fn visit_arm(&mut self, a: &'ast syn::Arm) {
        self.env.push();
        self.bind_pat(&a.pat, Val::unknown(), None);
        if let Some((_, g)) = &a.guard {
            self.visit_expr(g);
        }
        self.visit_expr(&a.body);
        self.env.pop();
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if self.presence(&f.attrs) != Presence::Never {
            self.within(&f.attrs, |s| s.scan_fn(None, &f.sig, &f.block));
        }
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        if !is_test_item(&i.attrs) {
            self.scan_impl(i);
        }
    }

    fn visit_item_mod(&mut self, _: &'ast syn::ItemMod) {
        // 모듈은 모듈 트리가 따로 훑는다(테스트 모듈 제외 규칙 포함).
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let kind = self.sh.ctx.macro_kind(&self.module, mac);
        if kind == MacroKind::Select {
            // `tokio::select!` — 가지마다 퓨처·가드·본문을 본다.
            if let Ok(SelectArms(arms)) = mac.parse_body::<SelectArms>() {
                for arm in &arms {
                    self.env.push();
                    if let Some(fut) = &arm.future {
                        self.visit_expr(fut);
                    }
                    if let Some(pat) = &arm.pat {
                        self.bind_pat(pat, Val::unknown(), None);
                    }
                    if let Some(guard) = &arm.guard {
                        self.visit_expr(guard);
                    }
                    self.visit_expr(&arm.body);
                    self.env.pop();
                }
                return;
            }
        }
        // 매크로 인자가 쉼표로 나뉜 식이면 그 안의 요청도 본다(`tokio::join!` 등).
        let parsed = mac.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        );
        match parsed {
            Ok(exprs) => {
                let name = mac.path.segments.last().map(|s| s.ident.to_string());
                if kind == MacroKind::Opaque {
                    // `add!(self.url)`은 펼친 본문이 필드를 바꿀 수 있다. `&self.url`로 넘겨도 `(&$s:expr)` 매처가
                    // `$s.push_str(..)`를 펼칠 수 있으니 공유 참조라고 믿지 않는다.
                    for e in &exprs {
                        self.poison_targets(e);
                    }
                } else if matches!(name.as_deref(), Some("write" | "writeln")) {
                    // `write!(self.url, ..)`는 `&mut` 없이 첫 인자를 바꾼다.
                    if let Some(target) = exprs.first() {
                        self.poison_targets(target);
                    }
                }
                for e in &exprs {
                    self.visit_expr(e);
                }
            }
            // 읽지 못한 매크로 — 안에 요청이 있으면 놓친다. 조용히 버리지 않는다.
            Err(_) => {
                if self.mode == Mode::Emit && self.macro_may_request(mac) {
                    self.sh.out.borrow_mut().unparsed_macros += 1;
                }
            }
        }
    }

    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        self.check_call(c);
        syn::visit::visit_expr_call(self, c);
    }

    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        self.chain_depth += 1;
        if !READ_ONLY.contains(&m.method.to_string().as_str()) {
            self.poison_field(&m.receiver);
        }
        self.check_method(m);
        syn::visit::visit_expr_method_call(self, m);
        self.chain_depth -= 1;
        if self.chain_depth == 0 {
            self.chain_types.borrow_mut().clear();
        }
    }

    fn visit_expr_struct(&mut self, s: &'ast syn::ExprStruct) {
        match self.mode {
            Mode::Collect => self.collect_struct(s),
            Mode::Emit => self.check_wrapper_struct(s),
        }
        syn::visit::visit_expr_struct(self, s);
    }

    fn visit_expr_path(&mut self, p: &'ast syn::ExprPath) {
        self.check_unmodelled(&crate::harvest::path_segments(&p.path));
        syn::visit::visit_expr_path(self, p);
    }

    fn visit_expr_assign(&mut self, a: &'ast syn::ExprAssign) {
        self.poison_targets(&a.left);
        syn::visit::visit_expr_assign(self, a);
    }

    fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
        if is_compound_assign(&b.op) {
            self.poison_field(&b.left);
        }
        syn::visit::visit_expr_binary(self, b);
    }

    fn visit_expr_reference(&mut self, r: &'ast syn::ExprReference) {
        if r.mutability.is_some() {
            self.poison_field(&r.expr);
        }
        syn::visit::visit_expr_reference(self, r);
    }
}

impl Scanner<'_, '_> {
    /// 구조체 리터럴의 필드 값을 누적한다(`Collect`).
    fn collect_struct(&self, s: &syn::ExprStruct) {
        let Some(id) = self.resolve_path(&crate::harvest::path_segments(&s.path)) else {
            return;
        };
        let Some(info) = self.sh.index.structs.get(&id) else {
            return;
        };
        let mut listed = BTreeSet::new();
        for fv in &s.fields {
            if let syn::Member::Named(n) = &fv.member {
                let name = n.to_string();
                self.sh.add_field(&id, &name, self.eval(&fv.expr));
                listed.insert(name);
            }
        }
        if s.rest.is_some() {
            for f in info.fields.keys().filter(|f| !listed.contains(*f)) {
                self.sh.add_field(&id, f, Val::unknown());
            }
        }
    }

    /// 필드를 제자리 수정하는 식이면 그 필드 이름을 믿지 않는다(`Collect`). 역참조와
    /// 메서드 체인(`*self.base`, `self.base.as_mut()`)을 벗겨 필드에 닿는다.
    fn poison_field(&self, target: &syn::Expr) {
        if self.mode != Mode::Collect {
            return;
        }
        match strip(target) {
            syn::Expr::Field(f) => {
                if let syn::Member::Named(n) = &f.member {
                    let owner = self.ty(&f.base);
                    self.sh.poisoned.borrow_mut().insert((owner, n.to_string()));
                }
            }
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                self.poison_field(&u.expr)
            }
            syn::Expr::Index(i) => self.poison_field(&i.expr),
            _ => {}
        }
    }

    /// 대입식 왼쪽의 모든 대입 대상 — 튜플·구조체·배열 분해 대입을 재귀로 푼다
    /// (`(a.base,) = (..)`, `S { base: a.base } = ..`).
    fn poison_targets(&self, target: &syn::Expr) {
        match strip(target) {
            syn::Expr::Tuple(t) => t.elems.iter().for_each(|e| self.poison_targets(e)),
            syn::Expr::Array(a) => a.elems.iter().for_each(|e| self.poison_targets(e)),
            syn::Expr::Struct(s) => s.fields.iter().for_each(|f| self.poison_targets(&f.expr)),
            syn::Expr::Call(c) => c.args.iter().for_each(|e| self.poison_targets(e)),
            other => self.poison_field(other),
        }
    }

    /// 구조체 패턴으로 필드를 꺼내 바꿀 수 있으면 그 필드를 믿지 않는다(`Collect`).
    ///
    /// `let S { base, .. } = &mut s;`나 `let Api { base, .. } = self; *base = b;`는 필드
    /// 식(`s.base`)을 거치지 않고 필드를 바꾼다. `&mut`로 빌린 값의 패턴은 적힌 필드
    /// 전부를, 공유 참조(`&s`)는 아무것도, 그 밖(값·`self`)은 `ref mut`이거나 꺼낸 이름이
    /// 이 함수에서 바뀌는 필드를 표시한다.
    ///
    /// `&mut self`나 `&mut T` 매개변수를 그대로 패턴에 맞추면(`let Api { base } = self;`) 꺼낸 이름은 `mut` 없이도
    /// 필드를 가리키는 가변 참조다 — `base.pop()`이 필드를 바꾼다. 그런 이름은 수정일 수 있는 쓰임이 하나라도
    /// 있으면 표시한다. `&self`에서 꺼낸 이름은 공유 참조라 표시하지 않는다.
    fn poison_pat(&self, pat: &syn::Pat, borrow: Borrow) {
        if self.mode != Mode::Collect || borrow == Borrow::Shared {
            return;
        }
        match pat {
            syn::Pat::Struct(ps) => {
                let owner = self.resolve_path(&crate::harvest::path_segments(&ps.path));
                for f in &ps.fields {
                    let syn::Member::Named(name) = &f.member else {
                        continue;
                    };
                    let touched = borrow == Borrow::Mutable
                        || has_ref_mut(&f.pat)
                        || pat_names(&f.pat).iter().any(|n| {
                            self.mutated.contains(n)
                                || (borrow == Borrow::MutableBinding && self.touched.contains(n))
                        });
                    if touched {
                        self.sh
                            .poisoned
                            .borrow_mut()
                            .insert((owner.clone(), name.to_string()));
                    }
                    self.poison_pat(&f.pat, borrow);
                }
            }
            syn::Pat::TupleStruct(t) => t.elems.iter().for_each(|p| self.poison_pat(p, borrow)),
            syn::Pat::Tuple(t) => t.elems.iter().for_each(|p| self.poison_pat(p, borrow)),
            syn::Pat::Slice(t) => t.elems.iter().for_each(|p| self.poison_pat(p, borrow)),
            syn::Pat::Or(o) => o.cases.iter().for_each(|p| self.poison_pat(p, borrow)),
            syn::Pat::Reference(r) => {
                let inner = if r.mutability.is_some() {
                    Borrow::Mutable
                } else {
                    Borrow::Shared
                };
                self.poison_pat(&r.pat, inner);
            }
            syn::Pat::Paren(p) => self.poison_pat(&p.pat, borrow),
            syn::Pat::Type(t) => self.poison_pat(&t.pat, borrow),
            syn::Pat::Ident(i) => {
                if let Some((_, sub)) = &i.subpat {
                    self.poison_pat(sub, borrow);
                }
            }
            _ => {}
        }
    }
}

/// 패턴이 맞춰 보는 값이 어떻게 빌려졌는가.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Borrow {
    /// `&expr`·`&T` — 패턴으로 꺼낸 이름으로는 바꿀 수 없다.
    Shared,
    /// `&mut expr`·`&mut T`.
    Mutable,
    /// `&mut` 참조로 받은 이름을 그대로 맞춘다(`let Api { base } = self;`, `&mut self`) — 꺼낸 이름이 `mut`
    /// 없이도 필드를 가리키는 가변 참조다. 적힌 필드 전부가 아니라 수정일 수 있는 쓰임이 있는 이름만 본다.
    MutableBinding,
    /// 값이거나 알 수 없다.
    Unknown,
}

/// 함수가 참조로 받은 이름과 그 빌림 — `self` 수신자와 이름 하나로 받은 참조 매개변수.
fn ref_params(sig: &syn::Signature) -> BTreeMap<String, Borrow> {
    let mut out = BTreeMap::new();
    for input in &sig.inputs {
        let (name, borrow) = match input {
            syn::FnArg::Receiver(r) => ("self".to_string(), borrow_of_type(&r.ty)),
            syn::FnArg::Typed(t) => match &*t.pat {
                syn::Pat::Ident(i) if i.subpat.is_none() => {
                    (i.ident.to_string(), borrow_of_type(&t.ty))
                }
                _ => continue,
            },
        };
        if borrow != Borrow::Unknown {
            out.insert(name, borrow);
        }
    }
    out
}

/// 식이 명시적으로 빌린 참조인가.
fn borrow_of_expr(e: &syn::Expr) -> Borrow {
    match e {
        syn::Expr::Reference(r) if r.mutability.is_some() => Borrow::Mutable,
        syn::Expr::Reference(_) => Borrow::Shared,
        syn::Expr::Paren(p) => borrow_of_expr(&p.expr),
        syn::Expr::Group(g) => borrow_of_expr(&g.expr),
        _ => Borrow::Unknown,
    }
}

/// 타입이 참조인가.
fn borrow_of_type(ty: &syn::Type) -> Borrow {
    match ty {
        syn::Type::Reference(r) if r.mutability.is_some() => Borrow::Mutable,
        syn::Type::Reference(_) => Borrow::Shared,
        syn::Type::Paren(p) => borrow_of_type(&p.elem),
        _ => Borrow::Unknown,
    }
}

/// 패턴에 `ref mut` 바인딩이 있는가.
fn has_ref_mut(p: &syn::Pat) -> bool {
    struct Finder(bool);
    impl<'ast> Visit<'ast> for Finder {
        fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
            if i.by_ref.is_some() && i.mutability.is_some() {
                self.0 = true;
            }
            syn::visit::visit_pat_ident(self, i);
        }
    }
    let mut f = Finder(false);
    f.visit_pat(p);
    f.0
}

/// 리터럴·상수만으로 된 값인가 — 생성 위치의 매개변수·지역 값에서 온 필드는
/// 인스턴스마다 다르므로 필드 값으로 확정하지 않는다.
fn is_constant(v: &Val) -> bool {
    let all_lit = |p: &[Piece]| p.iter().all(|x| matches!(x, Piece::Lit(_)));
    match v {
        Val::Str(p, _) => all_lit(p),
        Val::Url(u, _) => {
            u.authority.is_some()
                && matches!(&u.path, super::super::compose::UrlPath::Known { anchor: PathAnchor::Root, pieces } if all_lit(pieces))
        }
        Val::Other(_) => false,
    }
}

/// 매개변수를 URL로 그대로 흘려보내는 모양인가 — URL 전체가 매개변수이거나, 끝의
/// 매개변수가 `/` 없이 앞 리터럴(보통 base)에 붙는다. 세그먼트 일부를 채우는
/// 매개변수(`/files/{name}.json`)는 래퍼 선언으로 풀리지 않으므로 세지 않는다.
fn passes_param(pieces: &[Piece]) -> bool {
    match pieces {
        [Piece::Value(Origin::Param(_))] => true,
        [.., Piece::Lit(prev), Piece::Value(Origin::Param(_))] => !prev.ends_with('/'),
        [.., Piece::Value(_), Piece::Value(Origin::Param(_))] => true,
        _ => false,
    }
}

/// 요청 라이브러리가 그 동사 메서드를 갖는가.
fn is_verb_method(k: Client, name: &str) -> bool {
    let reqwest = ["get", "post", "put", "patch", "delete", "head"];
    let ureq = [
        "get", "post", "put", "patch", "delete", "head", "options", "trace",
    ];
    match k {
        Client::Reqwest => reqwest.contains(&name),
        Client::Ureq => ureq.contains(&name),
    }
}

/// 보내기 호출의 수신자 체인에서 빌더 메서드를 건너 동사·`request` 호출을 찾는다.
fn request_call_in_chain(e: &syn::Expr) -> Option<&syn::ExprMethodCall> {
    let syn::Expr::MethodCall(m) = strip(e) else {
        return None;
    };
    let name = m.method.to_string();
    let verb = ["get", "post", "put", "patch", "delete", "head"].contains(&name.as_str())
        && m.args.len() == 1;
    if verb || (name == "request" && m.args.len() == 2) {
        return Some(m);
    }
    if BUILDER_METHODS.contains(&name.as_str()) {
        return request_call_in_chain(&m.receiver);
    }
    None
}

/// 래퍼 경로 인자의 조립 결과 — 전체 URL이면 절대 해석, `/`로 시작하면 선언
/// 앵커, 상대 경로는 결합 방식을 모르므로 dynamic(base 앵커면 `ambiguous-base-join:`).
fn wrapper_outcome(pieces: &[Piece], anchor: PathAnchor) -> Outcome {
    match pieces.first() {
        Some(Piece::Lit(l)) if l.contains("://") => UrlVal::parse(pieces, true).outcome(),
        Some(Piece::Lit(l)) if l.starts_with('/') => {
            super::super::compose::compose_path(anchor, pieces, None, false)
        }
        Some(Piece::Lit(_)) => Outcome::Dynamic {
            prefix: None,
            anchor,
            ambiguous: anchor == PathAnchor::Base,
            masked_segments: 0,
        },
        _ => Outcome::Dynamic {
            prefix: None,
            anchor,
            ambiguous: false,
            masked_segments: 0,
        },
    }
}

/// 접두사 없는 dynamic.
fn dynamic() -> Outcome {
    Outcome::Dynamic {
        prefix: None,
        anchor: PathAnchor::Base,
        ambiguous: false,
        masked_segments: 0,
    }
}

/// 두 값을 문자열로 잇는다(`a + b`).
fn concat(a: Val, b: Val) -> Val {
    let r = match &a {
        Val::Str(p, _) if p.is_empty() => b.base_ref(),
        _ => a.base_ref(),
    };
    let mut pieces = a.pieces();
    pieces.extend(b.pieces());
    Val::Str(pieces, r)
}

/// 괄호·참조·그룹을 벗긴다.
fn strip(e: &syn::Expr) -> &syn::Expr {
    match e {
        syn::Expr::Paren(p) => strip(&p.expr),
        syn::Expr::Reference(r) => strip(&r.expr),
        syn::Expr::Group(g) => strip(&g.expr),
        other => other,
    }
}

/// 복합 대입 연산자인가(`+=` 등).
fn is_compound_assign(op: &syn::BinOp) -> bool {
    use syn::BinOp::*;
    matches!(
        op,
        AddAssign(_)
            | SubAssign(_)
            | MulAssign(_)
            | DivAssign(_)
            | RemAssign(_)
            | BitXorAssign(_)
            | BitAndAssign(_)
            | BitOrAssign(_)
            | ShlAssign(_)
            | ShrAssign(_)
    )
}

/// 패턴이 묶는 모든 이름.
fn pat_names(p: &syn::Pat) -> Vec<String> {
    struct Names(Vec<String>);
    impl<'ast> Visit<'ast> for Names {
        fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
            self.0.push(i.ident.to_string());
            syn::visit::visit_pat_ident(self, i);
        }
    }
    let mut n = Names(Vec::new());
    n.visit_pat(p);
    n.0
}

/// 함수 본문에서 제자리 수정되는 지역 변수 이름.
///
/// 대입(분해·역참조 대입 포함)·복합 대입·`&mut` 차용·`write!`의 첫 인자는 확실한 수정이다.
/// `mut`로 선언된 이름이 읽기 전용으로 알려지지 않은 메서드의 수신자가 되거나 읽지 못한
/// 매크로에 나오면 그것도 수정으로 본다 — 수정 메서드를 나열하는 대신 읽기 메서드를
/// 나열해, 목록에 없는 `pop`·`clone_from` 같은 수정을 놓치지 않는다.
///
/// 둘째 값은 `mut` 선언과 무관하게 수정일 수 있는 쓰임이 있는 이름 전부다 — `&mut` 참조를 패턴으로 푼 이름의
/// 판정에 쓴다([`Scanner::poison_pat`]).
///
/// 값을 그대로 옮겨 받은 이름의 수정은 원래 이름의 수정이기도 하다 — `let Api { base } = self; let alias = base;
/// alias.pop();`은 `base`가 가리키는 필드를 바꾼다. `alias`만 표시하면 `base`는 읽기만 한 이름으로 남아 바뀌기 전
/// 필드 값이 사실이 됐다. 옮김(`let`·대입·`if let`·`match`·`for`)을 모아 수정 표시를 원래 이름으로 되돌린다.
///
/// 테스트 전용이거나 감싸는 조건(`enclosing`)과 함께 성립하지 않는 문장·`match` 팔·지역 아이템은 읽지 않는다
/// ([`presence`]) — 본문을 읽는 쪽([`Scanner`])과 같은 규칙이다. 읽으면 `#[cfg(test)] true => base.clear()`
/// 같은 테스트 전용 수정이 운영 빌드에서 바뀌지 않는 값까지 모르는 값으로 만든다.
fn mutations(
    sig: &syn::Signature,
    block: &syn::Block,
    enclosing: &[String],
    macro_kind: &dyn Fn(&syn::Macro) -> MacroKind,
) -> (BTreeSet<String>, BTreeSet<String>) {
    struct Finder<'k> {
        macro_kind: &'k dyn Fn(&syn::Macro) -> MacroKind,
        /// 지금 자리를 감싸는 `#[cfg]` 조건들.
        cfgs: Vec<String>,
        /// 확실히 수정되는 이름.
        hard: BTreeSet<String>,
        /// `mut`로 선언됐을 때만 수정으로 보는 이름.
        soft: BTreeSet<String>,
        /// `mut`·`ref mut`로 선언된 이름.
        mutable: BTreeSet<String>,
        /// 메서드 호출(메서드 이름의 바이트 범위)마다 그 수신자의 뿌리 이름 — 사슬의 고리마다 뿌리까지 다시
        /// 내려가면 고리 수의 제곱이 든다.
        chains: BTreeMap<(usize, usize), Vec<String>>,
        /// 옮김 하나 — 받은 이름들과 그 값이 온 이름들.
        moves: Vec<(Vec<String>, Vec<String>)>,
    }
    impl Finder<'_> {
        /// 식의 값이 그대로(또는 다시 빌려) 옮겨 오는 이름들. 새 값을 만드는 호출(`base.clone()`,
        /// `build(base)`)은 따라가지 않는다 — 그 결과의 수정은 원래 값과 무관하고, 따라가면 `let mut url =
        /// base.clone(); url.push_str(..)`마다 필드를 잃는다. 가변 참조를 그대로 돌려주는 메서드와 값을 감싸기만
        /// 하는 생성자는 따라간다. 블록·가지 식은 그 값이 되는 식들을 따라간다([`Self::values`]).
        fn moved(&mut self, e: &syn::Expr, out: &mut Vec<String>) {
            match e {
                syn::Expr::Path(p) => {
                    if let Some(id) = p.path.get_ident() {
                        out.push(id.to_string());
                    }
                }
                syn::Expr::Paren(p) => self.moved(&p.expr, out),
                syn::Expr::Group(g) => self.moved(&g.expr, out),
                syn::Expr::Reference(r) => self.moved(&r.expr, out),
                syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                    self.moved(&u.expr, out);
                }
                syn::Expr::Cast(c) => self.moved(&c.expr, out),
                syn::Expr::Field(f) => self.moved(&f.base, out),
                syn::Expr::Index(i) => self.moved(&i.expr, out),
                syn::Expr::Tuple(t) => t.elems.iter().for_each(|x| self.moved(x, out)),
                syn::Expr::Array(a) => a.elems.iter().for_each(|x| self.moved(x, out)),
                syn::Expr::Struct(s) => s.fields.iter().for_each(|x| self.moved(&x.expr, out)),
                syn::Expr::Call(c) if is_wrapping_ctor(&c.func) => {
                    c.args.iter().for_each(|x| self.moved(x, out));
                }
                syn::Expr::MethodCall(m)
                    if REBORROWING.contains(&m.method.to_string().as_str()) =>
                {
                    self.moved(&m.receiver, out);
                }
                _ => {
                    for (value, cfg) in self.values(e).unwrap_or_default() {
                        let depth = self.cfgs.len();
                        self.cfgs.extend(cfg);
                        self.moved(value, out);
                        self.cfgs.truncate(depth);
                    }
                }
            }
        }
        /// 블록·가지 식(`{ ..; x }`·`unsafe { .. }`·`if`·`match`)의 값이 되는 식들 — 식마다 그 가지에 붙은
        /// `#[cfg]`를 함께 준다. 블록·가지 식이 아니면 None이다.
        ///
        /// 블록의 값은 마지막 식이다 — 앞에 문장이 있어도(`{ log(); base }`) 같다. 가지는 어느 쪽이 남을지
        /// 모르니 가지가 내는 식 모두다: `let alias = if flag { base } else { return };`의 `alias`는 `base`다.
        /// 어느 빌드에도 없는 `match` 팔(`#[cfg(test)] true => base`)의 값은 뺀다 — 넣으면 운영 빌드에서 `base`와
        /// 무관한 별칭의 수정이 `base`의 수정이 돼, 바뀌지 않는 필드 값을 모르는 값으로 만든다.
        fn values<'e>(&self, e: &'e syn::Expr) -> Option<Vec<(&'e syn::Expr, Option<String>)>> {
            let mut out = Vec::new();
            match e {
                syn::Expr::Block(b) if b.label.is_none() => {
                    out.extend(last_value(&b.block).map(|tail| (tail, None)));
                }
                syn::Expr::Unsafe(u) => out.extend(last_value(&u.block).map(|tail| (tail, None))),
                syn::Expr::If(i) => {
                    out.extend(last_value(&i.then_branch).map(|tail| (tail, None)));
                    out.extend(i.else_branch.as_ref().map(|(_, other)| (&**other, None)));
                }
                syn::Expr::Match(m) => {
                    for arm in &m.arms {
                        if !self.absent(&arm.attrs) {
                            out.push((&*arm.body, crate::modtree::cfg_of(&arm.attrs)));
                        }
                    }
                }
                _ => return None,
            }
            Some(out)
        }
        /// 선언이 감싸는 조건 아래 어느 빌드에도 없는가 — 테스트 전용이거나 조건이 서로 어긋난다.
        fn absent(&self, attrs: &[syn::Attribute]) -> bool {
            presence(attrs, &self.cfgs) == Presence::Never
        }
        /// 패턴이 식의 값을 받는다.
        fn note_move(&mut self, pat: &syn::Pat, from: &syn::Expr) {
            let mut sources = Vec::new();
            self.moved(from, &mut sources);
            let names = pat_names(pat);
            if !names.is_empty() && !sources.is_empty() {
                self.moves.push((names, sources));
            }
        }
        /// 수정 표시를 옮김을 거슬러 원래 이름까지 넓힌다 — 별칭의 별칭도 이어지도록 더 늘지 않을 때까지다.
        /// `mut`로 받은 이름의 약한 수정은 확실한 수정이라 원래 이름에도 확실한 수정으로 간다.
        fn spread(&mut self) {
            loop {
                let before = (self.hard.len(), self.soft.len());
                for (names, sources) in &self.moves {
                    let hard = names.iter().any(|n| {
                        self.hard.contains(n) || (self.soft.contains(n) && self.mutable.contains(n))
                    });
                    let soft = names.iter().any(|n| self.soft.contains(n));
                    if hard {
                        self.hard.extend(sources.iter().cloned());
                    }
                    if soft {
                        self.soft.extend(sources.iter().cloned());
                    }
                }
                if before == (self.hard.len(), self.soft.len()) {
                    return;
                }
            }
        }
        /// 수정 대상 식의 뿌리 이름들(`*x`, `x.f`, `x[i]`, `(a, b)`, `S { f: a }`).
        ///
        /// 블록·가지 식이 대상이면 그 값이 되는 식들의 뿌리다([`Self::values`]) — `(if flag { base } else {
        /// return }).pop()`은 `let alias = if flag { base } else { return }; alias.pop();`과 같은 수정이다. 이름을
        /// 거치지 않았다고 건너뛰면 `base`가 가리키는 필드의 바뀌기 전 값이 사실이 된다. 캐스트(`(base as &mut
        /// String).pop()`)도 같은 자리를 가리킨다 — [`Self::moved`]처럼 안쪽 식을 따라간다.
        ///
        /// 새 값을 만드는 호출(`base.clone()`·`base.to_owned()`·`String::from(base)`)에서는 멈춘다 — 그 결과의
        /// 수정은 사본의 것이라 원래 값과 무관하다. 가지의 값까지 따라가면서 여기서 멈추지 않으면 `(if flag {
        /// base.clone() } else { return }).pop()`이 바뀌지 않는 필드 값을 모르는 값으로 만든다.
        fn roots(&mut self, e: &syn::Expr, out: &mut Vec<String>) {
            #[cfg(test)]
            ROOT_STEPS.with(|c| c.set(c.get() + 1));
            match e {
                syn::Expr::Path(p) => {
                    if let Some(id) = p.path.get_ident() {
                        out.push(id.to_string());
                    }
                }
                syn::Expr::Paren(p) => self.roots(&p.expr, out),
                syn::Expr::Group(g) => self.roots(&g.expr, out),
                syn::Expr::Reference(r) => self.roots(&r.expr, out),
                syn::Expr::Unary(u) => self.roots(&u.expr, out),
                syn::Expr::Cast(c) => self.roots(&c.expr, out),
                syn::Expr::Field(f) => self.roots(&f.base, out),
                syn::Expr::Index(i) => self.roots(&i.expr, out),
                syn::Expr::Tuple(t) => t.elems.iter().for_each(|x| self.roots(x, out)),
                syn::Expr::Array(a) => a.elems.iter().for_each(|x| self.roots(x, out)),
                syn::Expr::Struct(s) => s.fields.iter().for_each(|x| self.roots(&x.expr, out)),
                syn::Expr::Call(c) if is_copying_call(&c.func) => {}
                syn::Expr::Call(c) => c.args.iter().for_each(|x| self.roots(x, out)),
                syn::Expr::MethodCall(m) if COPYING.contains(&m.method.to_string().as_str()) => {}
                syn::Expr::MethodCall(m) => {
                    let range = m.method.span().byte_range();
                    let key = (range.start, range.end);
                    let keyed = range.start < range.end;
                    if let Some(known) = self.chains.get(&key).filter(|_| keyed) {
                        out.extend(known.iter().cloned());
                        return;
                    }
                    let mut found = Vec::new();
                    self.roots(&m.receiver, &mut found);
                    out.extend(found.iter().cloned());
                    if keyed {
                        self.chains.insert(key, found);
                    }
                }
                _ => {
                    for (value, cfg) in self.values(e).unwrap_or_default() {
                        let depth = self.cfgs.len();
                        self.cfgs.extend(cfg);
                        self.roots(value, out);
                        self.cfgs.truncate(depth);
                    }
                }
            }
        }
        fn hard(&mut self, e: &syn::Expr) {
            let mut names = Vec::new();
            self.roots(e, &mut names);
            self.hard.extend(names);
        }
        fn soft(&mut self, e: &syn::Expr) {
            let mut names = Vec::new();
            self.roots(e, &mut names);
            self.soft.extend(names);
        }
    }
    impl<'ast> Visit<'ast> for Finder<'_> {
        fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
            if i.mutability.is_some() {
                self.mutable.insert(i.ident.to_string());
            }
            syn::visit::visit_pat_ident(self, i);
        }
        fn visit_expr_assign(&mut self, a: &'ast syn::ExprAssign) {
            self.hard(&a.left);
            // `let alias; alias = base;` — 나중에 받은 이름도 같은 값을 가리킨다.
            let mut names = Vec::new();
            let mut sources = Vec::new();
            self.moved(&a.left, &mut names);
            self.moved(&a.right, &mut sources);
            if !names.is_empty() && !sources.is_empty() {
                self.moves.push((names, sources));
            }
            syn::visit::visit_expr_assign(self, a);
        }
        fn visit_local(&mut self, l: &'ast syn::Local) {
            if let Some(init) = &l.init {
                self.note_move(&l.pat, &init.expr);
            }
            syn::visit::visit_local(self, l);
        }
        fn visit_expr_let(&mut self, l: &'ast syn::ExprLet) {
            self.note_move(&l.pat, &l.expr);
            syn::visit::visit_expr_let(self, l);
        }
        fn visit_expr_match(&mut self, m: &'ast syn::ExprMatch) {
            for arm in &m.arms {
                if !self.absent(&arm.attrs) {
                    self.note_move(&arm.pat, &m.expr);
                }
            }
            syn::visit::visit_expr_match(self, m);
        }
        fn visit_arm(&mut self, arm: &'ast syn::Arm) {
            if self.absent(&arm.attrs) {
                return;
            }
            let depth = self.cfgs.len();
            self.cfgs.extend(crate::modtree::cfg_of(&arm.attrs));
            syn::visit::visit_arm(self, arm);
            self.cfgs.truncate(depth);
        }
        fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
            let attrs: &[syn::Attribute] = match stmt {
                syn::Stmt::Local(l) => &l.attrs,
                syn::Stmt::Expr(e, _) => crate::harvest::expr_attrs(e),
                syn::Stmt::Macro(m) => &m.attrs,
                syn::Stmt::Item(i) => crate::harvest::attrs_of(i),
            };
            if self.absent(attrs) {
                return;
            }
            let depth = self.cfgs.len();
            self.cfgs.extend(crate::modtree::cfg_of(attrs));
            syn::visit::visit_stmt(self, stmt);
            self.cfgs.truncate(depth);
        }
        fn visit_expr_for_loop(&mut self, l: &'ast syn::ExprForLoop) {
            self.note_move(&l.pat, &l.expr);
            syn::visit::visit_expr_for_loop(self, l);
        }
        fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
            if is_compound_assign(&b.op) {
                self.hard(&b.left);
            }
            syn::visit::visit_expr_binary(self, b);
        }
        fn visit_expr_reference(&mut self, r: &'ast syn::ExprReference) {
            if r.mutability.is_some() {
                self.hard(&r.expr);
            }
            syn::visit::visit_expr_reference(self, r);
        }
        fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
            if !READ_ONLY.contains(&m.method.to_string().as_str()) {
                self.soft(&m.receiver);
            }
            syn::visit::visit_expr_method_call(self, m);
        }
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            // syn은 매크로 인자를 식으로 걷지 않는다 — 여기서 직접 읽는다.
            let kind = (self.macro_kind)(mac);
            if kind == MacroKind::Select {
                if let Ok(SelectArms(arms)) = mac.parse_body::<SelectArms>() {
                    for arm in &arms {
                        if let Some(pat) = &arm.pat {
                            self.visit_pat(pat);
                        }
                        for e in [arm.future.as_ref(), arm.guard.as_ref(), Some(&arm.body)]
                            .into_iter()
                            .flatten()
                        {
                            self.visit_expr(e);
                        }
                    }
                    return;
                }
            }
            let parsed = mac.parse_body_with(
                syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
            );
            match parsed {
                Ok(exprs) => {
                    let name = mac.path.segments.last().map(|s| s.ident.to_string());
                    if kind == MacroKind::Opaque {
                        // `add!(u)`는 펼친 본문이 `u.push_str(..)`일 수 있다 — `mut`로 받은 이름이면 수정이다.
                        // `add!(&u)`도 같다: `(&$s:ident)` 매처는 `u` 자체를 받는다.
                        for e in &exprs {
                            self.soft(e);
                        }
                    } else if matches!(name.as_deref(), Some("write" | "writeln")) {
                        if let Some(target) = exprs.first() {
                            self.hard(target);
                        }
                    }
                    for e in &exprs {
                        self.visit_expr(e);
                    }
                }
                Err(_) => {
                    fn idents(ts: proc_macro2::TokenStream, out: &mut BTreeSet<String>) {
                        for t in ts {
                            match t {
                                proc_macro2::TokenTree::Ident(i) => {
                                    out.insert(i.to_string());
                                }
                                proc_macro2::TokenTree::Group(g) => idents(g.stream(), out),
                                _ => {}
                            }
                        }
                    }
                    idents(mac.tokens.clone(), &mut self.soft);
                }
            }
        }
    }
    let mut f = Finder {
        macro_kind,
        cfgs: enclosing.to_vec(),
        hard: BTreeSet::new(),
        soft: BTreeSet::new(),
        mutable: BTreeSet::new(),
        chains: BTreeMap::new(),
        moves: Vec::new(),
    };
    for input in &sig.inputs {
        if let syn::FnArg::Typed(t) = input {
            f.visit_pat(&t.pat);
        }
    }
    f.visit_block(block);
    f.spread();
    let Finder {
        mut hard,
        soft,
        mutable,
        ..
    } = f;
    let touched: BTreeSet<String> = hard.union(&soft).cloned().collect();
    hard.extend(soft.into_iter().filter(|n| mutable.contains(n)));
    (hard, touched)
}

/// 받은 가변 참조(또는 그 안의 참조)를 그대로 돌려주는 메서드 — 결과를 받은 이름은 같은 값을 가리킨다.
const REBORROWING: &[&str] = &[
    "as_mut",
    "as_deref_mut",
    "as_mut_str",
    "as_mut_slice",
    "borrow_mut",
    "by_ref",
    "deref_mut",
    "get_mut",
    "iter_mut",
    "unwrap",
    "expect",
];

/// 수신자의 사본을 새 값으로 돌려주는 메서드 — 결과를 바꿔도 수신자는 그대로다([`mutations`]의 뿌리 찾기가
/// 여기서 멈춘다).
const COPYING: &[&str] = &[
    "clone",
    "cloned",
    "copied",
    "to_owned",
    "to_string",
    "to_vec",
];

/// 인자의 사본을 새 값으로 돌려주는 호출인가 — `String::from(x)`와 표준 사본 메서드의 경로 호출(`Clone::clone(x)`·
/// `ToOwned::to_owned(x)`·`ToString::to_string(x)`·`String::clone(x)`·`str::to_owned(x)`)이다. 그 밖의 타입에 붙은
/// 같은 이름의 함수(`helpers::clone(x)`)는 무엇을 돌려주는지 모르니 사본으로 보지 않는다.
fn is_copying_call(func: &syn::Expr) -> bool {
    let syn::Expr::Path(p) = func else {
        return false;
    };
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    match segs.as_slice() {
        [.., "String", "from"] => true,
        [.., "Clone", "clone"] | [.., "ToOwned", "to_owned"] | [.., "ToString", "to_string"] => {
            true
        }
        [.., "String" | "str", method] => COPYING.contains(method),
        _ => false,
    }
}

/// 인자를 감싸기만 하는 생성자인가(`Some(x)`·`Ok(x)`·`Err(x)`·`Box::new(x)`) — 패턴이나 역참조로 다시 꺼낸
/// 이름은 인자와 같은 값이다.
fn is_wrapping_ctor(func: &syn::Expr) -> bool {
    let syn::Expr::Path(p) = func else {
        return false;
    };
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
    matches!(
        segs.as_slice(),
        [.., "Some" | "Ok" | "Err"] | [.., "Box", "new"]
    )
}

/// `if`/`match` 식의 가지 끝 식들과, 그 가지에서 패턴이 묶은 이름들. 끝 식이 없는 가지가
/// 있으면 false.
fn branch_tails<'e>(
    e: &'e syn::Expr,
    bound: &mut Vec<String>,
    out: &mut Vec<(&'e syn::Expr, Vec<String>)>,
) -> bool {
    match e {
        syn::Expr::If(i) => {
            let Some((_, other)) = &i.else_branch else {
                return false;
            };
            let depth = bound.len();
            cond_names(&i.cond, bound);
            let then_ok = block_tail(&i.then_branch).is_some_and(|t| branch_tails(t, bound, out));
            bound.truncate(depth);
            then_ok && branch_tails(other, bound, out)
        }
        syn::Expr::Match(m) => m.arms.iter().all(|a| {
            let depth = bound.len();
            bound.extend(pat_names(&a.pat));
            let ok = branch_tails(&a.body, bound, out);
            bound.truncate(depth);
            ok
        }),
        syn::Expr::Block(b) => block_tail(&b.block).is_some_and(|t| branch_tails(t, bound, out)),
        syn::Expr::Paren(p) => branch_tails(&p.expr, bound, out),
        other => {
            out.push((other, bound.clone()));
            true
        }
    }
}

/// 조건식의 `let` 패턴이 묶는 이름.
fn cond_names(cond: &syn::Expr, out: &mut Vec<String>) {
    match cond {
        syn::Expr::Let(l) => out.extend(pat_names(&l.pat)),
        syn::Expr::Binary(b) => {
            cond_names(&b.left, out);
            cond_names(&b.right, out);
        }
        syn::Expr::Paren(p) => cond_names(&p.expr, out),
        _ => {}
    }
}

/// 식에 이 이름들 중 하나가 나오는가(매크로 인자와 서식 문자열의 `{name}` 포함).
fn mentions(e: &syn::Expr, names: &[String]) -> bool {
    struct Finder<'n> {
        names: &'n [String],
        hit: bool,
    }
    impl Finder<'_> {
        fn tokens(&mut self, ts: proc_macro2::TokenStream) {
            for t in ts {
                match t {
                    proc_macro2::TokenTree::Ident(i) => {
                        self.hit |= self.names.iter().any(|n| i == n);
                    }
                    proc_macro2::TokenTree::Group(g) => self.tokens(g.stream()),
                    proc_macro2::TokenTree::Literal(l) => {
                        let text = l.to_string();
                        self.hit |= self.names.iter().any(|n| text.contains(n.as_str()));
                    }
                    proc_macro2::TokenTree::Punct(_) => {}
                }
            }
        }
    }
    impl<'ast> Visit<'ast> for Finder<'_> {
        fn visit_ident(&mut self, i: &'ast proc_macro2::Ident) {
            self.hit |= self.names.iter().any(|n| i == n);
        }
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            self.tokens(mac.tokens.clone());
        }
    }
    if names.is_empty() {
        return false;
    }
    let mut f = Finder { names, hit: false };
    f.visit_expr(e);
    f.hit
}

/// 식이 환경과 무관하게 빈 문자열이거나 `?`로 시작하는 문자열인가 — 리터럴, `format!`의
/// 서식 문자열, `String::new()`, 그리고 그것들을 그대로 넘기는 메서드.
fn leads_with_query(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => {
            let v = s.value();
            v.is_empty() || v.starts_with('?')
        }
        syn::Expr::Macro(m) if m.mac.path.is_ident("format") => m
            .mac
            .parse_body_with(|input: syn::parse::ParseStream| {
                let lit: syn::LitStr = input.parse()?;
                let _: proc_macro2::TokenStream = input.parse()?;
                Ok(lit)
            })
            .is_ok_and(|lit| lit.value().starts_with('?')),
        syn::Expr::Call(c) => {
            let syn::Expr::Path(p) = &*c.func else {
                return false;
            };
            let segs = crate::harvest::path_segments(&p.path);
            match (segs.as_slice(), c.args.first()) {
                ([.., ty, f], None) if ty == "String" && f == "new" => true,
                ([.., ty, f], Some(arg)) if ty == "String" && f == "from" => leads_with_query(arg),
                _ => false,
            }
        }
        syn::Expr::MethodCall(m) if PASS_THROUGH.contains(&m.method.to_string().as_str()) => {
            leads_with_query(&m.receiver)
        }
        syn::Expr::Reference(r) => leads_with_query(&r.expr),
        syn::Expr::Paren(p) => leads_with_query(&p.expr),
        _ => false,
    }
}

/// 블록이 끝 식 하나뿐이면 그 식 — 앞에 문장이 있으면 그 문장이 이름을 묶거나 값을
/// 바꿀 수 있어 끝 식을 바깥 환경에서 평가할 수 없다.
fn block_tail(b: &syn::Block) -> Option<&syn::Expr> {
    match b.stmts.as_slice() {
        [syn::Stmt::Expr(e, None)] => Some(e),
        _ => None,
    }
}

/// 블록의 값이 되는 마지막 식 — 앞의 문장 수와 무관하다([`block_tail`]은 식 하나뿐인 블록만 본다).
fn last_value(b: &syn::Block) -> Option<&syn::Expr> {
    match b.stmts.last() {
        Some(syn::Stmt::Expr(e, None)) => Some(e),
        _ => None,
    }
}

/// `format!` 서식 문자열 조각.
enum FmtSeg {
    Lit(String),
    Arg { key: FmtKey, spec: String },
}

/// 자리표시자가 가리키는 인자.
enum FmtKey {
    Next,
    Index(usize),
    Name(String),
}

/// 서식 문자열을 읽는다. 너비·정밀도를 인자로 받는 `$`·`*` 지정처럼 인자 순서를
/// 바꾸는 서식은 None(값 전체를 모른다).
fn parse_format(fmt: &str) -> Option<Vec<FmtSeg>> {
    let mut out = Vec::new();
    let mut lit = String::new();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                lit.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                lit.push('}');
            }
            '{' => {
                let mut inner = String::new();
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                    inner.push(c);
                }
                if !lit.is_empty() {
                    out.push(FmtSeg::Lit(std::mem::take(&mut lit)));
                }
                let (name, spec) = inner.split_once(':').unwrap_or((&inner, ""));
                if spec.contains(['$', '*']) {
                    return None;
                }
                let name = name.trim();
                let key = if name.is_empty() {
                    FmtKey::Next
                } else if let Ok(n) = name.parse::<usize>() {
                    FmtKey::Index(n)
                } else {
                    FmtKey::Name(name.to_string())
                };
                out.push(FmtSeg::Arg {
                    key,
                    spec: spec.to_string(),
                });
            }
            other => lit.push(other),
        }
    }
    if !lit.is_empty() {
        out.push(FmtSeg::Lit(lit));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 뿌리 이름 찾기는 메서드 사슬 길이에 비례한다 — 고리마다 뿌리까지 다시 내려가면 제곱이다. 사슬이 필드·
    /// 괄호·색인으로 끊겨 있어도 같고, 결과(수정되는 이름)는 그대로다.
    #[test]
    fn mutation_roots_are_linear_in_the_chain_length() {
        let steps = |links: usize| {
            let chain = ".push(1).0[0]".repeat(links);
            let source = format!("fn f(mut s: S, t: T) {{ (s{chain}).done(); t.len(); }}");
            let item: syn::ItemFn = syn::parse_str(&source).unwrap();
            let before = ROOT_STEPS.with(std::cell::Cell::get);
            let (mutated, touched) = mutations(&item.sig, &item.block, &[], &|_| MacroKind::Opaque);
            assert_eq!(mutated, BTreeSet::from(["s".to_string()]), "{links}");
            assert_eq!(touched, BTreeSet::from(["s".to_string()]), "{links}");
            ROOT_STEPS.with(std::cell::Cell::get) - before
        };
        let (short, long) = (steps(200), steps(400));
        assert!(
            long <= short * 2 + 16,
            "{short} steps for 200 links, {long} for 400"
        );
        assert!(short <= 200 * 8, "{short} steps for 200 links");
    }

    /// 의존 `reqwest` 스텁을 둔 임시 워크스페이스에서 클라이언트 추출을 돌리고, 그동안 푼 메서드 타입 고리 수를
    /// 돌려준다.
    fn method_type_steps(tag: &str, lib_rs: &str) -> (usize, usize) {
        let dir =
            std::env::temp_dir().join(format!("rg-client-chain-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, text) in [
            (
                "ws/Cargo.toml",
                "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
            ),
            (
                "ws/app/Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nreqwest = { path = \"../../stub-reqwest\" }\n",
            ),
            ("ws/app/src/lib.rs", lib_rs),
            (
                "stub-reqwest/Cargo.toml",
                "[package]\nname = \"reqwest\"\nversion = \"0.13.5\"\nedition = \"2021\"\n",
            ),
            ("stub-reqwest/src/lib.rs", ""),
        ] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let before = METHOD_TYPE_STEPS.with(std::cell::Cell::get);
        let doc = super::super::client_routes(
            &dir.join("ws"),
            "test",
            &super::super::ClientOptions::default(),
        );
        let _ = std::fs::remove_dir_all(&dir);
        let facts = doc.expect("client extraction").facts.len();
        (METHOD_TYPE_STEPS.with(std::cell::Cell::get) - before, facts)
    }

    /// 수신자 타입 풀기도 사슬 길이에 비례한다. 방문자가 고리마다 수신자 타입을 묻는데, 답이 사슬의 뿌리까지
    /// 내려가야 나와 고리 수의 제곱이었다(12,000고리에 100초). 사슬 끝의 요청은 그대로 사실이 된다.
    #[test]
    fn receiver_types_are_linear_in_the_chain_length() {
        let run = |links: usize| {
            let chain = ".header(\"a\", \"b\")".repeat(links);
            method_type_steps(
                &format!("links{links}"),
                &format!(
                    "pub async fn f(c: reqwest::Client) {{ let _ = c.get(\"http://h.test/x\"){chain}.send().await; }}\n"
                ),
            )
        };
        let ((short, short_facts), (long, long_facts)) = (run(200), run(400));
        assert_eq!((short_facts, long_facts), (1, 1));
        assert!(
            long <= short * 2 + 16,
            "{short} steps for 200 links, {long} for 400"
        );
        assert!(short <= 200 * 8, "{short} steps for 200 links");
    }
}
