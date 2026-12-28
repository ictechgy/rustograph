//! 함수 본문을 구문 순서대로 걷는 공용 평가 골격.
//!
//! 추출기(axum·actix)는 라우터·앱 값을 지역 변수로 따라간다. 최상위 `let`·대입만
//! 읽고 함수 끝의 환경으로 서빙 식을 평가하면 서빙 뒤에 다시 묶은 라우터가 서빙된
//! 것으로 나오고, `if`·`match`·반복·`unsafe`·클로저 안의 등록은 조용히 사라진다.
//! 이 모듈은 문장을 순서대로 걸으며 블록마다 스코프를 쌓고, 갈라지는 제어 흐름은
//! 가지마다 따로 평가한 뒤 [`Flow::merge`]로 합친다 — 합칠 때 값이 갈리면 도메인이
//! 한계를 남긴다. 도메인(프레임워크)은 제어 흐름이 아닌 식([`Flow::leaf`])만 안다.

use super::common::{pat_ident, str_lit, Presence};
use super::scope::{Looked, Scopes, Slot};
use crate::harvest::path_segments;
use proc_macro2::Span;
use syn::spanned::Spanned;

/// 값이 갈라지는 이유 — 도메인이 한계 문장을 고르는 데 쓴다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Region {
    /// `if`·`match`·`let … else`·`select!`의 가지, `#[cfg]`가 붙은 문장.
    Branch,
    /// `for`·`while`·`loop` 본문(0회 이상 반복).
    Loop,
    /// 클로저·`async` 블록 본문(나중에, 몇 번이든 실행될 수 있다).
    Deferred,
    /// `#[cfg]`로 갈린 동명 함수 정의.
    Cfg,
}

/// 프레임워크별 평가기가 구현하는 면.
pub(super) trait Flow: Sized {
    /// 추적하는 값.
    type V: Clone;

    /// 지금 걷는 함수의 스코프.
    fn scopes(&mut self) -> &mut Scopes<Self::V>;

    /// 지금 걷는 함수가 `return`으로 돌려준 값들.
    fn returns(&mut self) -> &mut Vec<Option<Self::V>>;

    /// 제어 흐름이 아닌 식(경로·호출·메서드 호출 등)을 평가한다. 하위 식은
    /// [`eval`]로 다시 걷는다.
    fn leaf(&mut self, e: &syn::Expr) -> Option<Self::V>;

    /// 갈라진 경로의 값을 합친다. `pre`는 갈라지기 전 값(식의 값을 합칠 때는 None),
    /// `branches`는 경로별 값이다. 값이 갈리면 도메인이 한계를 남기고 근사 값을 준다.
    fn merge(
        &mut self,
        pre: Option<&Self::V>,
        branches: &[Option<&Self::V>],
        at: Span,
        region: Region,
    ) -> Option<Self::V>;

    /// 펼치지 않는 매크로(인자를 식으로 읽지 못했거나 [`is_reading_macro`]가 아니다) — 추적 값이 안에서
    /// 쓰였을 수 있다.
    fn opaque_macro(&mut self, _m: &syn::Macro) {}

    /// 클로저 본문의 값(`HttpServer::new(|| App::new()…)`의 앱 등).
    fn closure_value(&mut self, _value: Option<&Self::V>, _c: &syn::ExprClosure) {}

    /// 갈라지는 영역에 들어가고 나온다 — 스코프 밖의 누적 상태를 가진 도메인용.
    fn region(&mut self, _enter: bool, _region: Region, _at: Span) {}

    /// 갈라진 경로의 스코프를 이름마다 합치기 직전이다 — 그 뒤의 [`Flow::merge`]들은 [`Flow::join_end`]까지 한
    /// 합류점의 것이다. 값이 스코프 밖의 상태를 가리키는 도메인은 같은 합류점의 다른 이름이 같은 상태를
    /// 가리키는지 여기서 본다.
    fn join_begin(&mut self, _pre: &Scopes<Self::V>, _states: &[Scopes<Self::V>]) {}

    /// 합류점의 모든 이름을 합쳤다.
    fn join_end(&mut self) {}

    /// `let b = a;`·`b = a;`가 이름 `name`의 값을 통째로 다른 이름으로 옮겼다([`Walk::walk_moved`]). 값이 스코프
    /// 밖의 상태를 가리키는 도메인은 옮겨 간 이름을 여기서 거둔다 — 그대로 두면 더는 쓸 수 없는 이름이 그 상태를
    /// 붙들고 있는 것으로 보인다. 추적 값이 아닌 이름으로도 부른다.
    fn moved(&mut self, _name: &str) {}

    /// 메서드 `method`가 수신자를 값으로 받아 가는가 — `a.route(..)`는 `a`를 받아 돌려주지만 `a.type_id()`는
    /// 빌려 볼 뿐이라 `a`가 그대로 남는다. 옮겨 간 이름을 거두는 도메인([`Flow::moved`])이 제 빌더 메서드를 가린다.
    fn consumes(&self, _method: &str) -> bool {
        true
    }

    /// 스코프 밖 누적 상태의 지금 위치 — 가지 하나가 그 상태에 남긴 구간(시작·끝 위치)을 [`Flow::arms`]로
    /// 돌려받는다.
    fn mark(&mut self) -> usize {
        0
    }

    /// 곧 합칠 가지들이 누적 상태에 남긴 구간 — 이어지는 [`Flow::merge`]의 `branches`와 같은 순서다. 합치기가
    /// 끝나면 빈 목록으로 다시 부른다. 값이 스코프 밖의 상태를 가리키는 도메인은 가지가 그 상태를 어떻게 썼는지
    /// 여기서 본다.
    fn arms(&mut self, _spans: &[(usize, usize)]) {}

    /// 함수 매개변수·패턴이 아닌 `let x = <init>`에서 추적 값이 아닌 초기식의 분류를
    /// 도메인이 바꿀 수 있다(기본은 문자열·별칭·불명).
    fn classify(&mut self, _init: &syn::Expr) -> Option<Slot<Self::V>> {
        None
    }
}

/// 갈라지기 전 스코프와 가지별 결과.
struct Fork<V> {
    pre: Scopes<V>,
    states: Vec<Scopes<V>>,
    /// `states`의 가지마다 도메인의 누적 상태에 남긴 구간([`Flow::mark`]).
    spans: Vec<(usize, usize)>,
}

impl<V: Clone> Fork<V> {
    fn new<F: Flow<V = V>>(f: &mut F) -> Fork<V> {
        Fork {
            pre: f.scopes().clone(),
            states: Vec::new(),
            spans: Vec::new(),
        }
    }

    /// 가지 하나를 갈라지기 전 스코프에서 평가한다. `diverges`면 그 가지는 뒤로
    /// 이어지지 않으니 합칠 상태에서 뺀다.
    fn arm<F: Flow<V = V>, R>(
        &mut self,
        f: &mut F,
        diverges: bool,
        run: impl FnOnce(&mut F) -> R,
    ) -> R {
        *f.scopes() = self.pre.clone();
        let start = f.mark();
        let r = run(f);
        let state = std::mem::replace(f.scopes(), self.pre.clone());
        if !diverges {
            self.states.push(state);
            self.spans.push((start, f.mark()));
        }
        r
    }

    /// 가지들을 합쳐 스코프를 잇는다. `with_pre`면 아무 가지도 타지 않는 경로가 있다.
    fn join<F: Flow<V = V>>(mut self, f: &mut F, at: Span, region: Region, with_pre: bool) {
        if with_pre {
            // 아무 가지도 타지 않는 경로는 누적 상태에 남긴 것이 없다.
            let here = f.mark();
            self.states.push(self.pre.clone());
            self.spans.push((here, here));
        }
        if self.states.is_empty() {
            // 모든 가지가 빠져나간다 — 뒤의 코드는 실행되지 않지만 스코프는 그대로 둔다.
            *f.scopes() = self.pre;
            return;
        }
        f.arms(&self.spans);
        f.join_begin(&self.pre, &self.states);
        let merged = self.pre.merged(&self.states, |pre, branches| {
            f.merge(pre, branches, at, region)
        });
        f.join_end();
        f.arms(&[]);
        *f.scopes() = merged;
    }
}

/// 가지 값들을 하나로 합친다 — 추적 값이 하나도 없으면 None이다. `spans`는 값마다 그 가지가 도메인의 누적
/// 상태에 남긴 구간이다([`Flow::arms`]).
fn merge_values<F: Flow>(
    f: &mut F,
    values: &[Option<F::V>],
    spans: &[(usize, usize)],
    at: Span,
    region: Region,
) -> Option<F::V> {
    if values.iter().all(Option::is_none) {
        return None;
    }
    let refs: Vec<Option<&F::V>> = values.iter().map(Option::as_ref).collect();
    f.arms(spans);
    let merged = f.merge(None, &refs, at, region);
    f.arms(&[]);
    merged
}

/// 문장 자리 식에 붙은 속성 — `#[cfg]`가 붙을 수 있는 흔한 모양만 본다.
fn expr_attrs(e: &syn::Expr) -> &[syn::Attribute] {
    match e {
        syn::Expr::Block(x) => &x.attrs,
        syn::Expr::Assign(x) => &x.attrs,
        syn::Expr::Call(x) => &x.attrs,
        syn::Expr::MethodCall(x) => &x.attrs,
        syn::Expr::If(x) => &x.attrs,
        syn::Expr::Match(x) => &x.attrs,
        syn::Expr::Macro(x) => &x.attrs,
        syn::Expr::Unsafe(x) => &x.attrs,
        syn::Expr::Await(x) => &x.attrs,
        syn::Expr::Try(x) => &x.attrs,
        syn::Expr::ForLoop(x) => &x.attrs,
        syn::Expr::While(x) => &x.attrs,
        syn::Expr::Loop(x) => &x.attrs,
        syn::Expr::Return(x) => &x.attrs,
        _ => &[],
    }
}

/// `x`·`mut x`·`x: T` 패턴의 식별자 노드.
fn binding_of(p: &syn::Pat) -> Option<&syn::PatIdent> {
    match p {
        syn::Pat::Ident(i) => Some(i),
        syn::Pat::Type(t) => binding_of(&t.pat),
        _ => None,
    }
}

/// 패턴이 값을 옮겨 받지 않는가 — `_`와 `ref`·`ref mut` 묶음은 자리 식(`let _ = a;`·`let ref r = a;`)의 값을
/// 그대로 둔다. 타입 표기(`let _: T = a;`)가 붙어도 같다.
fn keeps_place(p: &syn::Pat) -> bool {
    match p {
        syn::Pat::Wild(_) => true,
        syn::Pat::Ident(i) => i.by_ref.is_some() && i.subpat.is_none(),
        syn::Pat::Type(t) => keeps_place(&t.pat),
        syn::Pat::Paren(p) => keeps_place(&p.pat),
        _ => false,
    }
}

/// 식 전체가 이름 하나(`a`·`(a)`)면 그 이름 — 값을 통째로 옮기는 자리다.
pub(super) fn whole_name(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Paren(p) => whole_name(&p.expr),
        syn::Expr::Group(g) => whole_name(&g.expr),
        syn::Expr::Path(p) if p.qself.is_none() => p.path.get_ident().map(ToString::to_string),
        _ => None,
    }
}

/// 조건식의 `let` 패턴(let 체인 포함)이 묶는 이름들.
fn condition_names(cond: &syn::Expr, out: &mut Vec<String>) {
    match cond {
        syn::Expr::Let(l) => super::scope::pat_names(&l.pat, out),
        syn::Expr::Binary(b) => {
            condition_names(&b.left, out);
            condition_names(&b.right, out);
        }
        syn::Expr::Paren(p) => condition_names(&p.expr, out),
        _ => {}
    }
}

/// 블록의 값이 되는 끝 식 — 블록의 `let`이 묶은 이름을 `shadowed`에 더한다(끝 식에서 그 이름은 블록의 것이다).
fn block_value<'b>(block: &'b syn::Block, shadowed: &mut Vec<String>) -> Option<&'b syn::Expr> {
    for stmt in &block.stmts {
        if let syn::Stmt::Local(l) = stmt {
            super::scope::pat_names(&l.pat, shadowed);
        }
    }
    match block.stmts.last() {
        Some(syn::Stmt::Expr(e, None)) => Some(e),
        _ => None,
    }
}

/// 불변 `let`의 초기식이 고정 문자열이나 다른 이름의 별칭이면 그렇게 묶는다.
fn fixed_slot<V: Clone>(scopes: &Scopes<V>, init: &syn::Expr) -> Slot<V> {
    if let Some((v, _)) = str_lit(init) {
        return Slot::Str(v);
    }
    let inner = match init {
        syn::Expr::Paren(p) => &*p.expr,
        syn::Expr::Group(g) => &*g.expr,
        other => other,
    };
    let syn::Expr::Path(p) = inner else {
        return Slot::Opaque;
    };
    if p.qself.is_some() {
        return Slot::Opaque;
    }
    let segs = path_segments(&p.path);
    match scopes.lookup(&segs) {
        Looked::Slot(Slot::Str(v)) => Slot::Str(v.clone()),
        Looked::Slot(Slot::Alias(a)) => Slot::Alias(a.clone()),
        Looked::Slot(_) | Looked::Shadowed => Slot::Opaque,
        Looked::Use(full) => Slot::Alias(full),
        Looked::Free => Slot::Alias(segs),
    }
}

/// 식이 뒤로 이어지지 않는가(구문만 본다) — `return`·`break`·`continue`, 패닉 매크로,
/// 그런 식으로 끝나는 블록. 블록의 끝 식을 따라 내려가는 반복이다.
pub(super) fn diverges(e: &syn::Expr) -> bool {
    let mut cur = e;
    loop {
        let block = match cur {
            syn::Expr::Return(_) | syn::Expr::Break(_) | syn::Expr::Continue(_) => return true,
            syn::Expr::Macro(m) => return panics(&m.mac),
            syn::Expr::Block(b) => &b.block,
            syn::Expr::Unsafe(u) => &u.block,
            syn::Expr::Paren(p) => {
                cur = &p.expr;
                continue;
            }
            syn::Expr::Call(c) => {
                return matches!(&*c.func, syn::Expr::Path(p)
                    if p.path.segments.len() >= 2
                        && p.path.segments.last().is_some_and(|s| s.ident == "exit" || s.ident == "abort"));
            }
            _ => return false,
        };
        match block.stmts.last() {
            Some(syn::Stmt::Expr(e, _)) => cur = e,
            Some(syn::Stmt::Macro(m)) => return panics(&m.mac),
            _ => return false,
        }
    }
}

/// 블록이 뒤로 이어지지 않는 문장으로 끝나는가.
fn block_diverges(b: &syn::Block) -> bool {
    match b.stmts.last() {
        Some(syn::Stmt::Expr(e, _)) => diverges(e),
        Some(syn::Stmt::Macro(m)) => panics(&m.mac),
        _ => false,
    }
}

/// 돌아오지 않는 매크로인가(`panic!`·`unreachable!`·`todo!`·`unimplemented!`·`bail!`).
fn panics(m: &syn::Macro) -> bool {
    m.path.segments.last().is_some_and(|s| {
        matches!(
            s.ident.to_string().as_str(),
            "panic" | "unreachable" | "todo" | "unimplemented" | "bail"
        )
    })
}

/// `return`의 값이 추적 값일 리 없는 모양인가 — 오류·없음·리터럴.
fn plainly_untracked(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Lit(_) | syn::Expr::Macro(_) => true,
        syn::Expr::Tuple(t) => t.elems.is_empty(),
        syn::Expr::Path(p) => p.path.is_ident("None"),
        syn::Expr::Call(c) => matches!(&*c.func, syn::Expr::Path(p) if p.path.is_ident("Err")),
        syn::Expr::Paren(p) => plainly_untracked(&p.expr),
        _ => false,
    }
}

/// 반복 본문 — 0회일 수도 있으니 반복 전 상태와 합친다.
fn repeat<F: Flow>(f: &mut F, at: Span, body: impl FnOnce(&mut F)) {
    let mut fork = Fork::new(f);
    f.region(true, Region::Loop, at);
    fork.arm(f, false, |f| {
        f.scopes().push();
        body(f);
        f.scopes().pop();
    });
    f.region(false, Region::Loop, at);
    fork.join(f, at, Region::Loop, true);
}

/// 대입식 왼쪽(튜플·구조체·역참조)에 나오는 단일 이름들.
fn assigned_names(e: &syn::Expr, out: &mut Vec<String>) {
    match e {
        syn::Expr::Path(p) => {
            if let Some(i) = p.path.get_ident() {
                out.push(i.to_string());
            }
        }
        syn::Expr::Tuple(t) => t.elems.iter().for_each(|x| assigned_names(x, out)),
        syn::Expr::Array(a) => a.elems.iter().for_each(|x| assigned_names(x, out)),
        syn::Expr::Struct(s) => s.fields.iter().for_each(|x| assigned_names(&x.expr, out)),
        syn::Expr::Call(c) => c.args.iter().for_each(|x| assigned_names(x, out)),
        syn::Expr::Unary(u) => assigned_names(&u.expr, out),
        syn::Expr::Paren(p) => assigned_names(&p.expr, out),
        syn::Expr::Reference(r) => assigned_names(&r.expr, out),
        _ => {}
    }
}

/// 블록·식·`let`·매크로를 걷는 재귀 하강 — 서로를 부르는 다섯 걸음을 한 트레이트의
/// 메서드로 둔다.
///
/// `Flow`를 구현한 평가기는 모두 이 걸음을 그대로 쓴다. 평가기의 `leaf`가 다시 `eval`을
/// 부르므로 걸음과 평가기는 한 재귀를 이룬다 — 걸음을 `Flow`의 확장으로 두면 그 재귀가
/// 평가기 타입 하나의 메서드 사이에 머문다.
trait Walk: Flow + Sized {
    /// 블록을 순서대로 평가하고 꼬리식 값을 돌려준다.
    fn walk_block(&mut self, b: &syn::Block) -> Option<Self::V> {
        let f = self;
        f.scopes().push_block(&b.stmts);
        let mut tail = None;
        for stmt in &b.stmts {
            tail = None;
            match stmt {
                syn::Stmt::Local(l) => f.walk_local(l),
                syn::Stmt::Expr(e, semi) => {
                    if let Some(cfg) = crate::modtree::cfg_of(expr_attrs(e)) {
                        // `#[cfg(..)] { app = app.route(..); }` — 성립하는 빌드에서만 실행된다. 테스트 전용이거나
                        // 감싸는 조건과 함께 성립하지 않으면 어느 빌드에서도 실행되지 않는다.
                        if f.scopes().presence(expr_attrs(e)) != Presence::Never {
                            let mut fork = Fork::new(f);
                            f.region(true, Region::Branch, e.span());
                            fork.arm(f, diverges(e), |f| {
                                f.scopes().enter_cfg(cfg);
                                f.walk_eval(e);
                                f.scopes().leave_cfg();
                            });
                            f.region(false, Region::Branch, e.span());
                            fork.join(f, e.span(), Region::Branch, true);
                        }
                        continue;
                    }
                    let v = f.walk_eval(e);
                    if semi.is_none() {
                        tail = v;
                    }
                    if matches!(e, syn::Expr::Return(_)) {
                        // 뒤의 문장은 실행되지 않는다.
                        break;
                    }
                }
                syn::Stmt::Macro(m) => {
                    f.walk_mac(&m.mac);
                }
                syn::Stmt::Item(_) => {}
            }
        }
        f.scopes().pop();
        tail
    }

    /// `let`·대입의 오른쪽 식이 값을 통째로 옮겨 온 이름마다 [`Flow::moved`]를 부른다 — 식을 평가한 뒤다.
    fn walk_moves(&mut self, e: &syn::Expr) {
        let mut sources = Vec::new();
        self.walk_moved(e, &mut Vec::new(), &mut sources);
        for source in sources {
            self.moved(&source);
        }
    }

    /// 식의 값이 통째로 옮겨 오는 바깥 이름들 — 이름 자체(`a`), 블록의 끝 식, `if`·`match` 가지의 값, 메서드 사슬의
    /// 뿌리 수신자(`a.route(..)`는 `a`를 받아 돌려준다)다. 가지 하나만 옮겨도 그 뒤로는 쓸 수 없는 이름이다
    /// (컴파일러가 옮겨 갔을 수 있는 값의 사용을 막는다). 수신자를 빌려 보기만 하는 메서드(`a.type_id()`)는
    /// 옮기지 않는다([`Flow::consumes`]).
    ///
    /// 식 안에서 묶은 이름(`shadowed` — 블록의 `let`, `if let`·`match` 팔의 패턴)은 바깥 이름이 아니다:
    /// `let b = { let a = App::new(); a };`는 바깥의 `a`를 옮기지 않는다. 어느 빌드에도 없는 `match` 팔도 뺀다.
    fn walk_moved(&mut self, e: &syn::Expr, shadowed: &mut Vec<String>, out: &mut Vec<String>) {
        let depth = shadowed.len();
        match e {
            syn::Expr::Paren(p) => self.walk_moved(&p.expr, shadowed, out),
            syn::Expr::Group(g) => self.walk_moved(&g.expr, shadowed, out),
            syn::Expr::Path(_) => {
                if let Some(name) = whole_name(e).filter(|name| !shadowed.contains(name)) {
                    out.push(name);
                }
            }
            syn::Expr::MethodCall(m) => {
                if self.consumes(&m.method.to_string()) {
                    self.walk_moved(&m.receiver, shadowed, out);
                }
            }
            syn::Expr::Block(b) => {
                if let Some(value) = block_value(&b.block, shadowed) {
                    self.walk_moved(value, shadowed, out);
                }
            }
            syn::Expr::Unsafe(u) => {
                if let Some(value) = block_value(&u.block, shadowed) {
                    self.walk_moved(value, shadowed, out);
                }
            }
            syn::Expr::If(i) => {
                condition_names(&i.cond, shadowed);
                if let Some(value) = block_value(&i.then_branch, shadowed) {
                    self.walk_moved(value, shadowed, out);
                }
                shadowed.truncate(depth);
                if let Some((_, otherwise)) = &i.else_branch {
                    self.walk_moved(otherwise, shadowed, out);
                }
            }
            syn::Expr::Match(m) => {
                for arm in &m.arms {
                    if self.scopes().presence(&arm.attrs) == Presence::Never {
                        continue;
                    }
                    super::scope::pat_names(&arm.pat, shadowed);
                    self.walk_moved(&arm.body, shadowed, out);
                    shadowed.truncate(depth);
                }
            }
            _ => {}
        }
        shadowed.truncate(depth);
    }

    /// `let` 문 하나 — 초기식을 평가하고 패턴의 이름을 묶는다.
    fn walk_local(&mut self, l: &syn::Local) {
        let f = self;
        if let Some(cfg) = crate::modtree::cfg_of(&l.attrs) {
            if f.scopes().presence(&l.attrs) == Presence::Never {
                return;
            }
            // 조건부 `let` — 성립하지 않는 빌드에서는 바깥의 같은 이름이 그대로다.
            let mut fork = Fork::new(f);
            f.region(true, Region::Branch, l.span());
            fork.arm(f, false, |f| {
                f.scopes().enter_cfg(cfg);
                f.walk_bind_local(l);
                f.scopes().leave_cfg();
            });
            f.region(false, Region::Branch, l.span());
            fork.join(f, l.span(), Region::Branch, true);
            return;
        }
        f.walk_bind_local(l);
    }

    fn walk_bind_local(&mut self, l: &syn::Local) {
        let f = self;
        let Some(init) = &l.init else {
            f.scopes().bind_pat(&l.pat);
            return;
        };
        let value = f.walk_eval(&init.expr);
        // `let _ = a;`·`let ref r = a;`는 자리 식 `a`를 옮기지 않는다 — 옮겼다고 보면 뒤의 `a.route(..)`가 모르는
        // 이름의 것이 돼 사라진다. 값 식(`let _ = a.route(..);`·`let _ = { a };`)은 임시 값으로 옮겨 간다.
        if !(keeps_place(&l.pat) && whole_name(&init.expr).is_some()) {
            f.walk_moves(&init.expr);
        }
        if let Some((_, otherwise)) = &init.diverge {
            // `let … else { .. }` — else 블록은 빠져나간다. 안의 서빙·return만 본다.
            let mut fork = Fork::new(f);
            fork.arm(f, true, |f| {
                f.walk_eval(otherwise);
            });
            fork.join(f, l.span(), Region::Branch, true);
        }
        let Some(name) = pat_ident(&l.pat) else {
            f.scopes().bind_pat(&l.pat);
            return;
        };
        let mutable =
            matches!(binding_of(&l.pat), Some(i) if i.mutability.is_some() || i.by_ref.is_some());
        let slot = match value {
            Some(v) => Slot::Val(v),
            None => match f.classify(&init.expr) {
                Some(slot) => slot,
                None if mutable => Slot::Opaque,
                None => fixed_slot(f.scopes(), &init.expr),
            },
        };
        f.scopes().bind(name, slot);
    }

    /// 식을 평가한다 — 제어 흐름은 여기서, 나머지는 도메인이 본다.
    fn walk_eval(&mut self, e: &syn::Expr) -> Option<Self::V> {
        let f = self;
        match e {
            syn::Expr::Paren(p) => f.walk_eval(&p.expr),
            syn::Expr::Group(g) => f.walk_eval(&g.expr),
            syn::Expr::Reference(r) => f.walk_eval(&r.expr),
            syn::Expr::Await(a) => f.walk_eval(&a.base),
            syn::Expr::Try(t) => f.walk_eval(&t.expr),
            syn::Expr::Block(b) => f.walk_block(&b.block),
            syn::Expr::Unsafe(u) => f.walk_block(&u.block),
            syn::Expr::Const(c) => f.walk_block(&c.block),
            syn::Expr::TryBlock(t) => f.walk_block(&t.block),
            syn::Expr::If(i) => {
                let mut fork = Fork::new(f);
                let at = i.span();
                f.region(true, Region::Branch, at);
                let then_v = fork.arm(f, block_diverges(&i.then_branch), |f| {
                    f.scopes().push();
                    f.walk_eval(&i.cond);
                    let v = f.walk_block(&i.then_branch);
                    f.scopes().pop();
                    v
                });
                let mut values = Vec::new();
                if !block_diverges(&i.then_branch) {
                    values.push(then_v);
                }
                let has_else = i.else_branch.is_some();
                if let Some((_, otherwise)) = &i.else_branch {
                    let gone = diverges(otherwise);
                    let v = fork.arm(f, gone, |f| f.walk_eval(otherwise));
                    if !gone {
                        values.push(v);
                    }
                }
                f.region(false, Region::Branch, at);
                let spans = fork.spans.clone();
                fork.join(f, at, Region::Branch, !has_else);
                if has_else {
                    merge_values(f, &values, &spans, at, Region::Branch)
                } else {
                    None
                }
            }
            syn::Expr::Match(m) => {
                f.walk_eval(&m.expr);
                let at = m.span();
                let mut fork = Fork::new(f);
                let mut values = Vec::new();
                f.region(true, Region::Branch, at);
                for arm in &m.arms {
                    // 운영 빌드에 없는 팔(`#[cfg(test)] true => ..`)은 읽지 않는다 — 읽으면 테스트용 등록이
                    // 운영 라우트로 나간다. 조건부 팔은 그 조건 아래에서 읽는다.
                    if f.scopes().presence(&arm.attrs) == Presence::Never {
                        continue;
                    }
                    let cfg = crate::modtree::cfg_of(&arm.attrs);
                    let gone = diverges(&arm.body);
                    let v = fork.arm(f, gone, |f| {
                        f.scopes().push();
                        if let Some(cfg) = cfg.clone() {
                            f.scopes().enter_cfg(cfg);
                        }
                        f.scopes().bind_pat(&arm.pat);
                        if let Some((_, guard)) = &arm.guard {
                            f.walk_eval(guard);
                        }
                        let v = f.walk_eval(&arm.body);
                        if cfg.is_some() {
                            f.scopes().leave_cfg();
                        }
                        f.scopes().pop();
                        v
                    });
                    if !gone {
                        values.push(v);
                    }
                }
                f.region(false, Region::Branch, at);
                let spans = fork.spans.clone();
                fork.join(f, at, Region::Branch, m.arms.is_empty());
                merge_values(f, &values, &spans, at, Region::Branch)
            }
            syn::Expr::ForLoop(l) => {
                f.walk_eval(&l.expr);
                repeat(f, l.span(), |f| {
                    f.scopes().bind_pat(&l.pat);
                    f.walk_block(&l.body);
                });
                None
            }
            syn::Expr::While(w) => {
                repeat(f, w.span(), |f| {
                    f.walk_eval(&w.cond);
                    f.walk_block(&w.body);
                });
                None
            }
            syn::Expr::Loop(l) => {
                repeat(f, l.span(), |f| {
                    f.walk_block(&l.body);
                });
                None
            }
            syn::Expr::Closure(c) => {
                let at = c.span();
                let kept = f.returns().len();
                let mut fork = Fork::new(f);
                f.region(true, Region::Deferred, at);
                let value = fork.arm(f, false, |f| {
                    f.scopes().push();
                    for input in &c.inputs {
                        f.scopes().bind_pat(input);
                    }
                    let v = f.walk_eval(&c.body);
                    f.scopes().pop();
                    v
                });
                f.region(false, Region::Deferred, at);
                // 클로저의 `return`은 바깥 함수의 반환이 아니다.
                f.returns().truncate(kept);
                fork.join(f, at, Region::Deferred, true);
                f.closure_value(value.as_ref(), c);
                None
            }
            syn::Expr::Async(a) => {
                let at = a.span();
                let kept = f.returns().len();
                let mut fork = Fork::new(f);
                f.region(true, Region::Deferred, at);
                fork.arm(f, false, |f| {
                    f.walk_block(&a.block);
                });
                f.region(false, Region::Deferred, at);
                f.returns().truncate(kept);
                fork.join(f, at, Region::Deferred, true);
                None
            }
            syn::Expr::Return(r) => {
                if let Some(inner) = &r.expr {
                    let v = f.walk_eval(inner);
                    if v.is_some() || !plainly_untracked(inner) {
                        f.returns().push(v);
                    }
                }
                None
            }
            syn::Expr::Assign(a) => {
                let v = f.walk_eval(&a.right);
                // `_ = a;`는 `let _ = a;`처럼 자리 식 `a`를 옮기지 않는다.
                if !(matches!(&*a.left, syn::Expr::Infer(_)) && whole_name(&a.right).is_some()) {
                    f.walk_moves(&a.right);
                }
                match &*a.left {
                    syn::Expr::Path(p) if p.path.get_ident().is_some() => {
                        let name = p.path.segments[0].ident.to_string();
                        let slot = match v {
                            Some(v) => Slot::Val(v),
                            None => Slot::Opaque,
                        };
                        f.scopes().assign(&name, slot);
                    }
                    other => {
                        // 구조 분해 대입 `(a, b) = ..`의 왼쪽 이름은 값을 모르게 된다.
                        let mut names = Vec::new();
                        assigned_names(other, &mut names);
                        for name in names {
                            f.scopes().assign(&name, Slot::Opaque);
                        }
                    }
                }
                None
            }
            syn::Expr::Let(l) => {
                f.walk_eval(&l.expr);
                f.scopes().bind_pat(&l.pat);
                None
            }
            syn::Expr::Binary(b) => {
                // let 체인은 왼쪽부터 묶는다 — 오른쪽은 왼쪽의 바인딩을 본다.
                f.walk_eval(&b.left);
                f.walk_eval(&b.right);
                None
            }
            syn::Expr::Macro(m) => f.walk_mac(&m.mac),
            other => f.leaf(other),
        }
    }

    /// 매크로 호출 — 인자를 식으로 읽을 수 있으면 걷는다.
    ///
    /// `tokio::select!`는 가지마다 퓨처와 본문을 읽고, 그 밖은 쉼표로 나뉜 식 목록
    /// (`tokio::join!`·`vec!`·`println!`·`assert!`)으로 읽는다. 못 읽으면 도메인에 알린다.
    fn walk_mac(&mut self, m: &syn::Macro) -> Option<Self::V> {
        let f = self;
        if is_select(m) {
            let Ok(SelectArms(arms)) = m.parse_body::<SelectArms>() else {
                f.opaque_macro(m);
                return None;
            };
            let at = m.span();
            // 모든 가지의 퓨처는 먼저 만들어진다 — 그 뒤 한 가지의 본문만 실행된다.
            for arm in &arms {
                if let Some(fut) = &arm.future {
                    f.walk_eval(fut);
                }
            }
            let mut fork = Fork::new(f);
            f.region(true, Region::Branch, at);
            for arm in &arms {
                let gone = diverges(&arm.body);
                fork.arm(f, gone, |f| {
                    f.scopes().push();
                    if let Some(pat) = &arm.pat {
                        f.scopes().bind_pat(pat);
                    }
                    if let Some(guard) = &arm.guard {
                        f.walk_eval(guard);
                    }
                    f.walk_eval(&arm.body);
                    f.scopes().pop();
                });
            }
            f.region(false, Region::Branch, at);
            fork.join(f, at, Region::Branch, arms.is_empty());
            return None;
        }
        let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        match m.parse_body_with(parser) {
            Ok(args) => {
                // `add!(router)`는 인자가 식이어도 본문이 등록을 더할 수 있다.
                if !is_reading_macro(m) {
                    f.opaque_macro(m);
                }
                for a in &args {
                    f.walk_eval(a);
                }
            }
            Err(_) => f.opaque_macro(m),
        }
        None
    }
}

impl<F: Flow> Walk for F {}

/// 블록을 평가한다 — 끝 식의 값.
pub(super) fn block<F: Flow>(f: &mut F, b: &syn::Block) -> Option<F::V> {
    f.walk_block(b)
}

/// 식을 평가한다.
pub(super) fn eval<F: Flow>(f: &mut F, e: &syn::Expr) -> Option<F::V> {
    f.walk_eval(e)
}

/// 도메인이 모르는 식의 하위 식을 효과(서빙 지점·대입)만 보고 걷는다.
pub(super) fn children<F: Flow>(f: &mut F, e: &syn::Expr) {
    match e {
        syn::Expr::Array(a) => a.elems.iter().for_each(|x| {
            f.walk_eval(x);
        }),
        syn::Expr::Tuple(t) => t.elems.iter().for_each(|x| {
            f.walk_eval(x);
        }),
        syn::Expr::Struct(s) => {
            for field in &s.fields {
                f.walk_eval(&field.expr);
            }
            if let Some(rest) = &s.rest {
                f.walk_eval(rest);
            }
        }
        syn::Expr::Cast(c) => {
            f.walk_eval(&c.expr);
        }
        syn::Expr::Field(x) => {
            f.walk_eval(&x.base);
        }
        syn::Expr::Index(i) => {
            f.walk_eval(&i.expr);
            f.walk_eval(&i.index);
        }
        syn::Expr::Unary(u) => {
            f.walk_eval(&u.expr);
        }
        syn::Expr::Range(r) => {
            if let Some(s) = &r.start {
                f.walk_eval(s);
            }
            if let Some(s) = &r.end {
                f.walk_eval(s);
            }
        }
        syn::Expr::Repeat(r) => {
            f.walk_eval(&r.expr);
        }
        syn::Expr::Break(b) => {
            if let Some(x) = &b.expr {
                f.walk_eval(x);
            }
        }
        syn::Expr::Call(c) => {
            f.walk_eval(&c.func);
            for a in &c.args {
                f.walk_eval(a);
            }
        }
        syn::Expr::MethodCall(m) => {
            f.walk_eval(&m.receiver);
            for a in &m.args {
                f.walk_eval(a);
            }
        }
        _ => {}
    }
}

/// `tokio::select!`의 가지 하나 — 퓨처 식(없으면 `else`)과 본문.
pub(super) struct SelectArm {
    pub pat: Option<syn::Pat>,
    pub future: Option<syn::Expr>,
    pub guard: Option<syn::Expr>,
    pub body: syn::Expr,
}

/// `select!` 본문 — `[biased;] (pat = fut [, if cond] => body [,])* [else => body]`.
pub(super) struct SelectArms(pub Vec<SelectArm>);

impl syn::parse::Parse for SelectArms {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        fn body(input: syn::parse::ParseStream) -> syn::Result<syn::Expr> {
            // 블록 본문 뒤에 쉼표 없이 다음 가지가 올 수 있다 — 식으로 읽으면 `{..}(a, b)`가
            // 호출로 붙는다.
            if input.peek(syn::token::Brace) {
                let b: syn::Block = input.parse()?;
                Ok(syn::Expr::Block(syn::ExprBlock {
                    attrs: Vec::new(),
                    label: None,
                    block: b,
                }))
            } else {
                input.parse()
            }
        }
        let mut arms = Vec::new();
        if input.peek(syn::Ident) && input.peek2(syn::Token![;]) {
            let _: syn::Ident = input.parse()?;
            let _: syn::Token![;] = input.parse()?;
        }
        while !input.is_empty() {
            if input.peek(syn::Token![else]) {
                let _: syn::Token![else] = input.parse()?;
                let _: syn::Token![=>] = input.parse()?;
                arms.push(SelectArm {
                    pat: None,
                    future: None,
                    guard: None,
                    body: body(input)?,
                });
            } else {
                let pat = syn::Pat::parse_multi_with_leading_vert(input)?;
                let _: syn::Token![=] = input.parse()?;
                let future: syn::Expr = input.parse()?;
                let mut guard = None;
                if input.peek(syn::Token![,]) && input.peek2(syn::Token![if]) {
                    let _: syn::Token![,] = input.parse()?;
                    let _: syn::Token![if] = input.parse()?;
                    guard = Some(input.parse()?);
                }
                let _: syn::Token![=>] = input.parse()?;
                arms.push(SelectArm {
                    pat: Some(pat),
                    future: Some(future),
                    guard,
                    body: body(input)?,
                });
            }
            if input.peek(syn::Token![,]) {
                let _: syn::Token![,] = input.parse()?;
            }
        }
        Ok(SelectArms(arms))
    }
}

/// 매크로 이름이 `select`로 끝나는가(`tokio::select!`·`futures::select!`).
pub(super) fn is_select(m: &syn::Macro) -> bool {
    m.path.segments.last().is_some_and(|s| s.ident == "select")
}

/// 인자를 읽거나 옮기기만 한다고 알려진 매크로인가 — 이름만 본다(std, tokio·futures의 합류, log·tracing, anyhow).
/// 그 밖의 매크로는 `$s.push_str(..)`처럼 넘겨받은 지역을 바꿀 수 있다. `write!`·`writeln!`은 첫 인자를 바꾸므로
/// 호출자가 따로 다룬다.
pub(super) fn is_reading_macro(m: &syn::Macro) -> bool {
    m.path.segments.last().is_some_and(|s| {
        matches!(
            s.ident.to_string().as_str(),
            "format"
                | "format_args"
                | "print"
                | "println"
                | "eprint"
                | "eprintln"
                | "write"
                | "writeln"
                | "panic"
                | "todo"
                | "unimplemented"
                | "unreachable"
                | "assert"
                | "assert_eq"
                | "assert_ne"
                | "debug_assert"
                | "debug_assert_eq"
                | "debug_assert_ne"
                | "dbg"
                | "vec"
                | "matches"
                | "concat"
                | "stringify"
                | "env"
                | "option_env"
                | "include_str"
                | "include_bytes"
                | "cfg"
                | "line"
                | "file"
                | "module_path"
                | "join"
                | "try_join"
                | "select"
                | "log"
                | "trace"
                | "debug"
                | "info"
                | "warn"
                | "error"
                | "event"
                | "span"
                | "trace_span"
                | "debug_span"
                | "info_span"
                | "warn_span"
                | "error_span"
                | "anyhow"
                | "bail"
                | "ensure"
                | "json"
        )
    })
}
