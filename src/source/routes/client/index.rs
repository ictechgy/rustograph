//! 클라이언트 추출기의 워크스페이스 색인 — 구조체 필드 타입, impl 메서드, 자유
//! 함수, 문자열 상수·static, 모듈별 `use` 표.
//!
//! 타입은 경로 문자열로 다룬다. 워크스페이스 아이템은 rustograph 정점 ID
//! (`app::api::ApiClient`), 외부 타입은 `use`를 펼친 경로(`reqwest::Client`)다.
//! 제네릭은 버리고, 역참조로 같은 메서드를 부르는 포장(`&`·`Arc`·`Rc`·`Box`·
//! `Lazy`·`LazyLock`·`OnceLock`·`Result`)은 벗긴다 — 수신자가 reqwest 클라이언트인지
//! 가리는 데 필요한 만큼만 본다.

use super::super::common::{is_test_item, str_lit, Coverage, Ctx, Imports};
use crate::modtree::{cfg_of, with_import_cfg};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// 역참조·언랩으로 안쪽 타입의 메서드를 그대로 부르는 포장 타입 이름.
const TRANSPARENT: &[&str] = &[
    "Arc", "Rc", "Box", "Lazy", "LazyLock", "LazyCell", "OnceLock", "OnceCell", "Result", "Cow",
];

/// 함수 하나의 서명과 위치.
pub(super) struct FnInfo {
    pub module: String,
    pub sig: &'static syn::Signature,
    /// impl 메서드면 그 self 타입 ID.
    pub self_ty: Option<String>,
    /// 트레이트 impl의 메서드인가 — 같은 이름의 고유 메서드가 있으면 메서드 호출은
    /// 고유 메서드로 간다.
    pub in_trait: bool,
}

/// 문자열 상수·static 하나.
pub(super) struct ConstInfo {
    pub module: String,
    pub expr: &'static syn::Expr,
    pub ty: &'static syn::Type,
    pub self_ty: Option<String>,
    /// 값을 하나로 정할 수 없다 — `#[cfg]`로 갈린 동명 선언의 값이 다르거나
    /// `static mut`다. 마지막 선언의 값을 확정하면 다른 조건·실행 시점에서 틀린다. 선언이 하나뿐이고
    /// 조건부일 때, 조건부 선언들이 모든 빌드를 덮지 못할 때(`windows`와 `target_os = "android"`), 조건부 선언 옆에
    /// 같은 이름의 임포트 대안이 있을 때도 그렇다([`Index::build`]가 닫는다).
    pub unstable: bool,
    /// 테스트가 아닌 선언들이 덮는 빌드.
    coverage: Coverage,
}

/// 타입 별칭 하나(`type BillingClient = ApiClient;`).
struct AliasInfo {
    module: String,
    ty: &'static syn::Type,
}

/// 구조체 하나 — 이름 붙은 필드의 타입과 선언 모듈.
pub(super) struct StructInfo {
    pub module: String,
    pub fields: BTreeMap<String, &'static syn::Type>,
    /// 구조체 리터럴 밖의 생성 경로가 있을 수 있다 — `Default`·`Deserialize`·
    /// `clap::Parser`처럼 값을 소스 밖에서 채우는 derive가 붙었다.
    pub built_elsewhere: bool,
}

/// 워크스페이스 색인.
pub(super) struct Index {
    pub structs: BTreeMap<String, StructInfo>,
    /// (self 타입 ID, 메서드 이름) → 서명들(고유 impl과 트레이트 impl).
    pub methods: BTreeMap<(String, String), Vec<FnInfo>>,
    pub fns: BTreeMap<String, FnInfo>,
    pub consts: BTreeMap<String, ConstInfo>,
    /// 타입 별칭 ID → 별칭이 가리키는 타입.
    aliases: BTreeMap<String, AliasInfo>,
    /// 스캔하는 멤버 크레이트 루트 이름.
    pub roots: std::collections::BTreeSet<String>,
    imports: RefCell<BTreeMap<String, std::rc::Rc<Imports>>>,
}

impl Index {
    /// 크레이트 루트들의 테스트가 아닌 모듈을 훑어 색인을 만든다.
    pub fn build(ctx: &Ctx, krates: &[String]) -> Index {
        let mut index = Index {
            structs: BTreeMap::new(),
            methods: BTreeMap::new(),
            fns: BTreeMap::new(),
            consts: BTreeMap::new(),
            aliases: BTreeMap::new(),
            roots: krates.iter().cloned().collect(),
            imports: RefCell::new(BTreeMap::new()),
        };
        // 별칭을 먼저 모은다 — impl의 self 타입과 구조체 리터럴이 별칭으로 적힐 수 있다.
        for krate in krates {
            for module in ctx.crate_modules(krate) {
                for (_, items) in ctx.parts.module_items(&module) {
                    for item in items {
                        if let syn::Item::Type(t) = item {
                            if !is_test_item(&t.attrs) {
                                index.aliases.insert(
                                    format!("{module}::{}", t.ident),
                                    AliasInfo {
                                        module: module.clone(),
                                        ty: &t.ty,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
        for krate in krates {
            for module in ctx.crate_modules(krate) {
                for (_, items, in_all_builds) in ctx.parts.module_bundles(&module) {
                    for item in items {
                        index.add_item(ctx, &module, item, in_all_builds);
                    }
                }
            }
        }
        // 일부 빌드에만 있는 이름은 값을 확정하지 않는다. `#[cfg(windows)] const ALT` 하나뿐이면 windows 밖에서
        // 그 이름이 무엇인지 증명하지 못하고, 옆에 `#[cfg(not(windows))] use defaults::ALT;`가 있으면 그 빌드의
        // 값은 다른 크레이트의 것이다. 조건부 선언 여럿이 같은 리터럴이어도 조건들이 모든 빌드를 나눠 가짐이
        // 증명될 때만(대안 임포트 없이) 확정한다 — 선언이 둘이라는 것만으로는 나머지 빌드의 값을 모른다.
        for (id, c) in &mut index.consts {
            if c.coverage.always {
                continue;
            }
            let alternative = c.self_ty.is_none() && ctx.has_import_alternative(id);
            c.unstable |= alternative || !c.coverage.proven();
        }
        index
    }

    /// 모듈 수준 아이템 하나를 색인에 넣는다.
    ///
    /// `in_all_builds`는 아이템이 놓인 묶음이 테스트가 아닌 모든 빌드에 있는가다(`Parts::module_bundles`).
    fn add_item(&mut self, ctx: &Ctx, module: &str, item: &'static syn::Item, in_all_builds: bool) {
        match item {
            syn::Item::Struct(s) if !is_test_item(&s.attrs) => {
                let fields = match &s.fields {
                    syn::Fields::Named(n) => n
                        .named
                        .iter()
                        .filter_map(|f| Some((f.ident.as_ref()?.to_string(), &f.ty)))
                        .collect(),
                    _ => BTreeMap::new(),
                };
                self.structs.insert(
                    format!("{module}::{}", s.ident),
                    StructInfo {
                        module: module.to_string(),
                        fields,
                        built_elsewhere: built_elsewhere(&s.attrs),
                    },
                );
            }
            syn::Item::Fn(f) if !is_test_item(&f.attrs) => {
                self.fns.insert(
                    format!("{module}::{}", f.sig.ident),
                    FnInfo {
                        module: module.to_string(),
                        sig: &f.sig,
                        self_ty: None,
                        in_trait: false,
                    },
                );
            }
            syn::Item::Const(c) if !is_test_item(&c.attrs) => self.insert_const(
                format!("{module}::{}", c.ident),
                module,
                (&c.expr, &c.ty),
                None,
                false,
                (in_all_builds, cfg_of(&c.attrs)),
            ),
            syn::Item::Static(s) if !is_test_item(&s.attrs) => self.insert_const(
                format!("{module}::{}", s.ident),
                module,
                (&s.expr, &s.ty),
                None,
                matches!(s.mutability, syn::StaticMutability::Mut(_)),
                (in_all_builds, cfg_of(&s.attrs)),
            ),
            syn::Item::Impl(i) if !is_test_item(&i.attrs) => {
                self.add_impl(ctx, module, i, in_all_builds);
            }
            _ => {}
        }
    }

    /// impl 블록의 메서드와 연관 상수를 넣는다.
    fn add_impl(
        &mut self,
        ctx: &Ctx,
        module: &str,
        i: &'static syn::ItemImpl,
        in_all_builds: bool,
    ) {
        let Some(self_ty) = self.resolve_type(ctx, module, None, &i.self_ty) else {
            return;
        };
        for item in &i.items {
            match item {
                syn::ImplItem::Fn(f) if !is_test_item(&f.attrs) => {
                    self.methods
                        .entry((self_ty.clone(), f.sig.ident.to_string()))
                        .or_default()
                        .push(FnInfo {
                            module: module.to_string(),
                            sig: &f.sig,
                            self_ty: Some(self_ty.clone()),
                            in_trait: i.trait_.is_some(),
                        });
                }
                syn::ImplItem::Const(c) if !is_test_item(&c.attrs) => self.insert_const(
                    format!("{self_ty}::{}", c.ident),
                    module,
                    (&c.expr, &c.ty),
                    Some(self_ty.clone()),
                    false,
                    (
                        in_all_builds,
                        with_import_cfg(&cfg_of(&c.attrs), &cfg_of(&i.attrs)),
                    ),
                ),
                _ => {}
            }
        }
    }

    /// 선언 하나(초기식과 타입)를 넣는다. `presence`는 그 선언이 놓인 묶음이 테스트가 아닌 모든 빌드에 있는가와
    /// 선언(연관 상수면 `impl`의 것까지)의 `#[cfg]` 조건이다([`Coverage::add`]).
    fn insert_const(
        &mut self,
        id: String,
        module: &str,
        (expr, ty): (&'static syn::Expr, &'static syn::Type),
        self_ty: Option<String>,
        mutable: bool,
        (in_all_builds, cfg): (bool, Option<String>),
    ) {
        if let Some(prev) = self.consts.get_mut(&id) {
            prev.coverage.add(in_all_builds, cfg);
            // 같은 ID의 선언이 또 있다(`#[cfg]`로 갈림) — 둘 다 같은 문자열 리터럴일 때만
            // 값이 하나다.
            let same = match (str_lit(prev.expr), str_lit(expr)) {
                (Some((a, _)), Some((b, _))) => a == b,
                _ => false,
            };
            prev.unstable |= mutable || !same;
            return;
        }
        let mut coverage = Coverage::default();
        coverage.add(in_all_builds, cfg);
        self.consts.insert(
            id,
            ConstInfo {
                module: module.to_string(),
                expr,
                ty,
                self_ty,
                unstable: mutable,
                coverage,
            },
        );
    }

    /// 별칭 사슬을 따라 가리키는 타입 ID를 돌려준다. 별칭이 아니면 그대로다.
    fn dealias(&self, ctx: &Ctx, id: String, depth: usize) -> String {
        if depth >= 8 {
            return id;
        }
        let Some(alias) = self.aliases.get(&id) else {
            return id;
        };
        match self.resolve_type_at(ctx, &alias.module, None, alias.ty, depth + 1) {
            Some(target) => target,
            None => id,
        }
    }

    /// 모듈의 `use` 표(캐시).
    pub fn imports(&self, ctx: &Ctx, module: &str) -> std::rc::Rc<Imports> {
        if let Some(i) = self.imports.borrow().get(module) {
            return i.clone();
        }
        let groups = ctx.parts.module_items(module);
        let imports = std::rc::Rc::new(Imports::of(&groups));
        self.imports
            .borrow_mut()
            .insert(module.to_string(), imports.clone());
        imports
    }

    /// 경로를 타입 문자열로 — 워크스페이스 아이템이면 정점 ID, 아니면 `use`를 펼친
    /// 외부 경로. `Self`는 self 타입이다.
    pub fn resolve_path(
        &self,
        ctx: &Ctx,
        module: &str,
        self_ty: Option<&str>,
        segs: &[String],
    ) -> Option<String> {
        self.resolve_path_at(ctx, module, self_ty, segs, 0)
    }

    fn resolve_path_at(
        &self,
        ctx: &Ctx,
        module: &str,
        self_ty: Option<&str>,
        segs: &[String],
        depth: usize,
    ) -> Option<String> {
        let (first, rest) = segs.split_first()?;
        if first == "Self" {
            let mut out = self_ty?.to_string();
            for s in rest {
                out.push_str("::");
                out.push_str(s);
            }
            return Some(out);
        }
        let dep = crate::modtree::DepCrates::new();
        // 가장 긴 워크스페이스 접두사를 찾는다 — `ApiClient::new`는 타입까지만 모듈
        // 트리에 있고 연관 함수 이름은 그 뒤에 붙는다.
        for cut in (1..=segs.len()).rev() {
            if let Some(id) = workspace_resolve(ctx, self, module, &segs[..cut], &dep) {
                // 타입 별칭이면 가리키는 타입으로 — 별칭으로 쓴 구조체 리터럴·연관 함수가
                // 원래 구조체에 귀속된다.
                let mut out = self.dealias(ctx, id, depth);
                for s in &segs[cut..] {
                    out.push_str("::");
                    out.push_str(s);
                }
                return Some(out);
            }
        }
        let full = self.imports(ctx, module).expand(segs);
        (!full.is_empty()).then(|| full.join("::"))
    }

    /// 타입 식을 타입 문자열로 — 참조·괄호·포장 타입을 벗긴다.
    pub fn resolve_type(
        &self,
        ctx: &Ctx,
        module: &str,
        self_ty: Option<&str>,
        ty: &syn::Type,
    ) -> Option<String> {
        self.resolve_type_at(ctx, module, self_ty, ty, 0)
    }

    fn resolve_type_at(
        &self,
        ctx: &Ctx,
        module: &str,
        self_ty: Option<&str>,
        ty: &syn::Type,
        depth: usize,
    ) -> Option<String> {
        match ty {
            syn::Type::Reference(r) => self.resolve_type_at(ctx, module, self_ty, &r.elem, depth),
            syn::Type::Paren(p) => self.resolve_type_at(ctx, module, self_ty, &p.elem, depth),
            syn::Type::Group(g) => self.resolve_type_at(ctx, module, self_ty, &g.elem, depth),
            syn::Type::Path(p) => {
                let last = p.path.segments.last()?;
                if TRANSPARENT.contains(&last.ident.to_string().as_str()) {
                    if let syn::PathArguments::AngleBracketed(a) = &last.arguments {
                        let inner = a.args.iter().find_map(|g| match g {
                            syn::GenericArgument::Type(t) => Some(t),
                            _ => None,
                        })?;
                        return self.resolve_type_at(ctx, module, self_ty, inner, depth);
                    }
                }
                let segs = crate::harvest::path_segments(&p.path);
                self.resolve_path_at(ctx, module, self_ty, &segs, depth)
            }
            _ => None,
        }
    }

    /// 서명의 반환 타입.
    pub fn return_type(&self, ctx: &Ctx, f: &FnInfo) -> Option<String> {
        match &f.sig.output {
            syn::ReturnType::Type(_, ty) => {
                self.resolve_type(ctx, &f.module, f.self_ty.as_deref(), ty)
            }
            syn::ReturnType::Default => None,
        }
    }

    /// 구조체 필드의 타입.
    pub fn field_type(&self, ctx: &Ctx, owner: &str, field: &str) -> Option<String> {
        let s = self.structs.get(owner)?;
        let ty = s.fields.get(field)?;
        self.resolve_type(ctx, &s.module, Some(owner), ty)
    }
}

/// 경로를 모듈 트리로 풀되 스캔하는 멤버 크레이트 안의 ID만 받는다 — 트리는 외부
/// 크레이트 이름(`reqwest`)도 크레이트 정점으로 풀고, 워크스페이스 밖 path 의존도
/// 모듈로 담을 수 있다.
pub(super) fn workspace_resolve(
    ctx: &Ctx,
    index: &Index,
    module: &str,
    segs: &[String],
    _dep: &crate::modtree::DepCrates,
) -> Option<String> {
    // 식·타입 자리의 경로는 현재 모듈 기준이다 — 크레이트 루트로 넘어가면 가려진
    // 이름이 루트의 동명 항목으로 바뀐다.
    let id = ctx.resolve_any(module, segs)?;
    index
        .roots
        .contains(&crate::modtree::crate_of(&id))
        .then_some(id)
}

/// 값이 구조체 리터럴 밖에서 채워질 수 있는 derive가 붙었는가.
///
/// `Default`는 빈 값으로, `Deserialize`·`FromRow`·`clap::Parser` 등은 설정 파일·DB·명령줄
/// 값으로 인스턴스를 만든다. 리터럴 생성 위치만 보고 필드 값을 확정하면 그 값이 틀린다.
/// 값을 만들지 않는다고 아는 derive만 예외로 둔다 — 모르는 derive는 만든다고 본다.
fn built_elsewhere(attrs: &[syn::Attribute]) -> bool {
    const INERT: &[&str] = &[
        "Clone",
        "Debug",
        "PartialEq",
        "Eq",
        "Hash",
        "PartialOrd",
        "Ord",
        "Copy",
        "Serialize",
    ];
    attrs.iter().any(|a| {
        a.path().is_ident("derive")
            && a.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )
            .map_or(true, |list| {
                list.iter().any(|p| {
                    p.segments
                        .last()
                        .is_none_or(|s| !INERT.contains(&s.ident.to_string().as_str()))
                })
            })
    })
}

/// 모듈 파일 목록(테스트 모듈 제외) — 스캐너가 아이템을 훑는 단위다.
pub(super) fn module_groups(
    ctx: &Ctx,
    krate: &str,
) -> Vec<(String, PathBuf, &'static [syn::Item])> {
    let mut out = Vec::new();
    for module in ctx.crate_modules(krate) {
        for (file, items) in ctx.parts.module_items(&module) {
            out.push((module.clone(), file, items));
        }
    }
    out
}
