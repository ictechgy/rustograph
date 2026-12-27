//! 함수 본문의 어휘 스코프.
//!
//! 라우트 추출기는 경로 상수·핸들러·프레임워크 API를 이름으로 찾는다. 모듈 표만 보면
//! 함수 안의 `let`·매개변수·클로저 인자·블록 안의 `const`·`fn`·`use`가 가린 이름이
//! 모듈의 동명 항목으로 바뀌어, 실제로 등록되지 않은 경로와 핸들러가 `dynamic: false`로
//! 나간다. 이 모듈은 블록마다 프레임을 쌓아 가장 안쪽 바인딩부터 찾는다.

use super::common::{is_test_item, local_const_decls, presence, str_lit, Imports, Presence};
use std::collections::{BTreeMap, BTreeSet};

/// 지역 이름 하나가 뜻하는 것.
#[derive(Clone, Debug)]
pub(super) enum Slot<V> {
    /// 추출기가 따라가는 값(라우터·앱·스코프 등).
    Val(V),
    /// 값이 고정된 문자열 — 지역 `const P: &str = ".."`, 불변 `let p = "..";`.
    Str(String),
    /// 다른 경로의 별칭(불변 `let h = actual;`) — 묶을 때 스코프로 펼친 경로다.
    Alias(Vec<String>),
    /// 이름은 가려졌지만 값은 모른다(매개변수·클로저 인자·지역 fn·가변 지역 등).
    Opaque,
    /// 값을 다른 이름으로 옮겨 보낸 이름 — 다시 묶거나 대입하기 전에는 쓸 수 없다. 값을 모르는 이름과 달리
    /// 갈라진 경로 하나만 옮겼어도 합친 뒤에 옮겨 간 이름이다([`Scopes::merged`]).
    Moved,
}

/// 블록 하나의 이름들.
#[derive(Clone, Debug)]
struct Frame<V> {
    /// 값 이름공간 — `let`·매개변수·지역 `const`·`static`·`fn`.
    vars: BTreeMap<String, Slot<V>>,
    /// 블록 안의 `use` 선언.
    uses: Imports,
    /// 타입 이름공간의 지역 항목(`struct`·`enum`·`mod`·`type`·`trait`) — 뜻은 모른다.
    types: BTreeSet<String>,
}

impl<V> Default for Frame<V> {
    fn default() -> Self {
        Frame {
            vars: BTreeMap::new(),
            uses: Imports::default(),
            types: BTreeSet::new(),
        }
    }
}

/// 이름을 찾은 결과.
pub(super) enum Looked<'s, V> {
    /// 지역 값 이름에 묶였다.
    Slot(&'s Slot<V>),
    /// 블록 안의 `use`로 들여온 이름 — 펼친 전체 경로다.
    Use(Vec<String>),
    /// 지역 항목이 가렸지만 무엇인지 모른다.
    Shadowed,
    /// 지역에 없다 — 모듈 수준에서 찾는다.
    Free,
}

/// 함수 본문을 걷는 동안의 프레임 스택.
#[derive(Clone, Debug)]
pub(super) struct Scopes<V> {
    frames: Vec<Frame<V>>,
    /// 지금 자리를 감싸는 `#[cfg]` 조건들(모듈 선언, 함수, 문장) — 블록 안 선언의 조건을 여기에 견준다.
    enclosing: Vec<String>,
}

impl<V> Default for Scopes<V> {
    fn default() -> Self {
        Scopes {
            frames: Vec::new(),
            enclosing: Vec::new(),
        }
    }
}

impl<V: Clone> Scopes<V> {
    /// 빈 프레임을 쌓는다(매개변수·패턴 바인딩용).
    pub fn push(&mut self) {
        self.frames.push(Frame::default());
    }

    /// 감싸는 조건 하나를 더한다 — 함수에 들어서거나 `#[cfg]`가 붙은 문장을 걸을 때다.
    pub fn enter_cfg(&mut self, cfg: String) {
        self.enclosing.push(cfg);
    }

    /// 가장 안쪽의 감싸는 조건을 뺀다.
    pub fn leave_cfg(&mut self) {
        self.enclosing.pop();
    }

    /// `#[cfg]`가 붙은 선언·문장이 지금 자리에서 어떤 빌드에 있는가.
    pub fn presence(&self, attrs: &[syn::Attribute]) -> Presence {
        presence(attrs, &self.enclosing)
    }

    /// 블록의 프레임을 쌓고 그 블록의 항목을 미리 올린다 — 블록 안의 항목은 선언
    /// 위치와 무관하게 블록 전체에서 보인다.
    pub fn push_block(&mut self, stmts: &[syn::Stmt]) {
        let mut frame = Frame::default();
        // 같은 이름이 `#[cfg]`로 갈려 두 번 나오거나 하나뿐인 선언이 조건부면 값을 확정하지 않는다 — 조건이
        // 꺼진 빌드에서 그 이름은 다른 선언이나 바깥의 같은 이름이다. 이름은 가려 둔다.
        let decls = local_const_decls(stmts);
        let sole = |name: &str| decls.get(name) == Some(&(1, true));
        for stmt in stmts {
            let syn::Stmt::Item(item) = stmt else {
                continue;
            };
            match item {
                // 감싸는 조건과 함께 성립하지 않는 `use`(`#[cfg(not(windows))] fn` 안의 `#[cfg(windows)] use`)는
                // 없는 선언이라 바깥 바인딩이 그대로 보이고, 일부 빌드에만 있는 `use`는 갈린 이름이다.
                syn::Item::Use(u) => match presence(&u.attrs, &self.enclosing) {
                    Presence::Always => frame.uses.add(u),
                    Presence::Sometimes => frame.uses.add_conditional(u),
                    Presence::Never => {}
                },
                syn::Item::Const(c) if !is_test_item(&c.attrs) => {
                    let name = c.ident.to_string();
                    let slot = match str_lit(&c.expr) {
                        Some((v, _)) if sole(&name) => Slot::Str(v),
                        _ => Slot::Opaque,
                    };
                    frame.vars.insert(name, slot);
                }
                syn::Item::Static(s) if !is_test_item(&s.attrs) => {
                    let fixed = matches!(s.mutability, syn::StaticMutability::None);
                    let name = s.ident.to_string();
                    let slot = match str_lit(&s.expr) {
                        Some((v, _)) if fixed && sole(&name) => Slot::Str(v),
                        _ => Slot::Opaque,
                    };
                    frame.vars.insert(name, slot);
                }
                syn::Item::Fn(f) => {
                    frame.vars.insert(f.sig.ident.to_string(), Slot::Opaque);
                }
                syn::Item::Struct(s) => {
                    // 단위·튜플 구조체는 값 이름공간에도 이름을 둔다.
                    frame.types.insert(s.ident.to_string());
                }
                syn::Item::Enum(e) => {
                    frame.types.insert(e.ident.to_string());
                }
                syn::Item::Union(u) => {
                    frame.types.insert(u.ident.to_string());
                }
                syn::Item::Mod(m) => {
                    frame.types.insert(m.ident.to_string());
                }
                syn::Item::Type(t) => {
                    frame.types.insert(t.ident.to_string());
                }
                syn::Item::Trait(t) => {
                    frame.types.insert(t.ident.to_string());
                }
                _ => {}
            }
        }
        self.frames.push(frame);
    }

    /// 가장 안쪽 프레임을 내린다.
    pub fn pop(&mut self) {
        self.frames.pop();
    }

    /// 가장 안쪽 프레임에 이름을 묶는다(바깥의 같은 이름을 가린다).
    pub fn bind(&mut self, name: String, slot: Slot<V>) {
        if self.frames.is_empty() {
            self.push();
        }
        if let Some(frame) = self.frames.last_mut() {
            frame.vars.insert(name, slot);
        }
    }

    /// 패턴이 묶는 모든 이름을 값을 모르는 지역으로 묶는다.
    pub fn bind_pat(&mut self, pat: &syn::Pat) {
        let mut names = Vec::new();
        pat_names(pat, &mut names);
        for name in names {
            self.bind(name, Slot::Opaque);
        }
    }

    /// `x = ..` 재대입 — 이름이 묶인 가장 안쪽 프레임의 값을 바꾼다. 지역에 없으면 false.
    pub fn assign(&mut self, name: &str, slot: Slot<V>) -> bool {
        for frame in self.frames.iter_mut().rev() {
            if let Some(cur) = frame.vars.get_mut(name) {
                *cur = slot;
                return true;
            }
        }
        false
    }

    /// 경로의 첫 이름을 가장 안쪽 프레임부터 찾는다. 한 세그먼트 경로는 값 이름을,
    /// 여러 세그먼트 경로는 `use`·지역 타입 항목을 본다.
    pub fn lookup(&self, segs: &[String]) -> Looked<'_, V> {
        let Some((first, rest)) = segs.split_first() else {
            return Looked::Free;
        };
        for frame in self.frames.iter().rev() {
            if rest.is_empty() {
                if let Some(slot) = frame.vars.get(first) {
                    return Looked::Slot(slot);
                }
            }
            match frame.uses.binding(first) {
                Some(Some(full)) => {
                    return Looked::Use(full.iter().chain(rest.iter()).cloned().collect())
                }
                Some(None) => return Looked::Shadowed,
                None => {}
            }
            if frame.types.contains(first) {
                return Looked::Shadowed;
            }
        }
        Looked::Free
    }

    /// 지역 값 이름에 묶인 추적 값.
    pub fn value(&self, name: &str) -> Option<&V> {
        for frame in self.frames.iter().rev() {
            if let Some(slot) = frame.vars.get(name) {
                return match slot {
                    Slot::Val(v) => Some(v),
                    _ => None,
                };
            }
        }
        None
    }

    /// 추적 값을 든 바인딩들 — (프레임 깊이, 이름, 값).
    pub fn bound(&self) -> impl Iterator<Item = (usize, &str, &V)> {
        self.frames.iter().enumerate().flat_map(|(depth, frame)| {
            frame
                .vars
                .iter()
                .filter_map(move |(name, slot)| match slot {
                    Slot::Val(v) => Some((depth, name.as_str(), v)),
                    _ => None,
                })
        })
    }

    /// 어느 프레임이든 블록 안의 `use krate::..::*;` 글롭이 있는가.
    pub fn globbed_from(&self, krate: &str) -> bool {
        self.frames.iter().any(|f| f.uses.globbed_from(krate))
    }

    /// 갈라진 실행 경로들의 스코프를 하나로 합친다.
    ///
    /// `self`는 갈라지기 전, `states`는 각 경로가 끝난 뒤의 스코프다(프레임 깊이가 같다).
    /// 갈라지기 전이나 어느 경로에서든 추적 값이었던 이름마다 `merge`를 부른다 —
    /// 돌려준 값이 합친 값이고, None이면 값을 모르는 지역이 된다.
    ///
    /// 어느 경로든 값을 옮겨 보낸 이름([`Slot::Moved`])은 합친 뒤에도 옮겨 간 이름이다 — 컴파일러는 옮겨 갔을 수
    /// 있는 값의 사용을 막으니 그 이름으로 추적 값이 다시 읽힐 일이 없다. 다른 경로의 값으로 합치면
    /// (`if x { b = App::new(); } else { b = a; }` 뒤의 `a`) 더는 쓸 수 없는 이름이 그 값을 계속 붙든다.
    pub fn merged(
        &self,
        states: &[Scopes<V>],
        mut merge: impl FnMut(Option<&V>, &[Option<&V>]) -> Option<V>,
    ) -> Scopes<V> {
        let mut out = self.clone();
        for (depth, frame) in out.frames.iter_mut().enumerate() {
            let mut names: BTreeSet<&String> = frame.vars.keys().collect();
            for state in states {
                if let Some(f) = state.frames.get(depth) {
                    names.extend(f.vars.keys());
                }
            }
            let names: Vec<String> = names.into_iter().cloned().collect();
            for name in names {
                let moved = states.iter().any(|s| {
                    matches!(
                        s.frames.get(depth).and_then(|f| f.vars.get(&name)),
                        Some(Slot::Moved)
                    )
                });
                if moved {
                    frame.vars.insert(name, Slot::Moved);
                    continue;
                }
                let pre = match frame.vars.get(&name) {
                    Some(Slot::Val(v)) => Some(v.clone()),
                    _ => None,
                };
                let branches: Vec<Option<&V>> = states
                    .iter()
                    .map(
                        |s| match s.frames.get(depth).and_then(|f| f.vars.get(&name)) {
                            Some(Slot::Val(v)) => Some(v),
                            _ => None,
                        },
                    )
                    .collect();
                if pre.is_none() && branches.iter().all(Option::is_none) {
                    // 추적 값이 아닌 이름 — 어느 경로든 새로 묶었으면 값을 모른다.
                    let rebound = states.iter().any(|s| {
                        s.frames
                            .get(depth)
                            .is_some_and(|f| f.vars.contains_key(&name))
                    });
                    if rebound && !frame.vars.contains_key(&name) {
                        frame.vars.insert(name, Slot::Opaque);
                    }
                    continue;
                }
                let slot = match merge(pre.as_ref(), &branches) {
                    Some(v) => Slot::Val(v),
                    None => Slot::Opaque,
                };
                frame.vars.insert(name, slot);
            }
        }
        out
    }
}

/// 패턴이 묶는 이름들.
pub(super) fn pat_names(pat: &syn::Pat, out: &mut Vec<String>) {
    match pat {
        syn::Pat::Ident(i) => {
            out.push(i.ident.to_string());
            if let Some((_, sub)) = &i.subpat {
                pat_names(sub, out);
            }
        }
        syn::Pat::Type(t) => pat_names(&t.pat, out),
        syn::Pat::Reference(r) => pat_names(&r.pat, out),
        syn::Pat::Paren(p) => pat_names(&p.pat, out),
        syn::Pat::Tuple(t) => t.elems.iter().for_each(|p| pat_names(p, out)),
        syn::Pat::TupleStruct(t) => t.elems.iter().for_each(|p| pat_names(p, out)),
        syn::Pat::Slice(s) => s.elems.iter().for_each(|p| pat_names(p, out)),
        syn::Pat::Struct(s) => s.fields.iter().for_each(|f| pat_names(&f.pat, out)),
        syn::Pat::Or(o) => o.cases.iter().for_each(|p| pat_names(p, out)),
        _ => {}
    }
}
