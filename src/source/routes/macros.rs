//! 라우터·URL 값을 넘겨받은 매크로를 믿어도 되는가.
//!
//! 매크로는 펼치지 않는다. 인자를 읽기만 한다고 알려진 매크로(`println!`·`tracing::info!`)만 예외인데, 이름만 보면
//! 워크스페이스의 `macro_rules! info { ($s:ident) => { $s.push_str("/y") }; }`가 바꾼 URL이나 등록한 라우트를 놓친 채
//! 바뀌기 전 값을 확정한다. 그래서 이름의 출처를 함께 본다 — 워크스페이스가 정의한 이름이면 믿지 않고, std
//! prelude에 없는 이름은 알려진 크레이트에서 왔다는 근거(경로·`use`·`#[macro_use]`)가 있을 때만 믿는다.

use super::common::{is_test_item, Imports};
use crate::modtree::crate_of;
use crate::source::Parts;
use std::collections::{BTreeMap, BTreeSet};
use syn::visit::Visit;

/// 어디서나 보이는 std 매크로 가운데 인자를 읽거나 옮기기만 하는 것. `write!`·`writeln!`은 첫 인자를 바꾸므로
/// 호출자가 따로 다룬다.
const STD_READING: &[&str] = &[
    "format",
    "format_args",
    "print",
    "println",
    "eprint",
    "eprintln",
    "write",
    "writeln",
    "panic",
    "todo",
    "unimplemented",
    "unreachable",
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "dbg",
    "vec",
    "matches",
    "concat",
    "stringify",
    "env",
    "option_env",
    "include_str",
    "include_bytes",
    "cfg",
    "line",
    "file",
    "module_path",
];

/// 알려진 크레이트의 매크로 가운데 인자를 읽거나 옮기기만 하는 것 — tokio·futures의 합류, log·tracing, anyhow, json.
const CRATE_READING: &[&str] = &[
    "join",
    "try_join",
    "select",
    "log",
    "trace",
    "debug",
    "info",
    "warn",
    "error",
    "event",
    "span",
    "trace_span",
    "debug_span",
    "info_span",
    "warn_span",
    "error_span",
    "anyhow",
    "bail",
    "ensure",
    "json",
];

/// 위 이름의 매크로가 인자를 바꾸지 않는다고 아는 크레이트.
const KNOWN_CRATES: &[&str] = &[
    "std",
    "core",
    "alloc",
    "log",
    "tracing",
    "slog",
    "tokio",
    "futures",
    "futures_util",
    "anyhow",
    "eyre",
    "color_eyre",
    "serde_json",
    "pretty_assertions",
];

/// 매크로 호출을 어떻게 읽을 것인가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MacroKind {
    /// `tokio::select!`·`futures::select!` — 가지마다 본문을 읽는다.
    Select,
    /// 인자를 읽거나 옮기기만 한다.
    Reading,
    /// 펼친 본문이 인자를 바꿀 수 있다.
    Opaque,
}

/// 워크스페이스의 테스트가 아닌 코드가 정의하거나 들여온 매크로 이름의 출처.
#[derive(Default)]
pub(super) struct MacroOrigins {
    /// 워크스페이스가 정의한 매크로 — 모듈·블록의 `macro_rules!`와 `#[proc_macro]` 함수. 어디서 보이는지는 가리지
    /// 않는다: 보이지 않는 정의 때문에 값을 확정하지 못하는 것이 틀린 값을 확정하는 것보다 낫다.
    defined: BTreeSet<String>,
    /// 알려지지 않은 크레이트에서 온 이름 — (모듈, 이름).
    foreign: BTreeSet<(String, String)>,
    /// 그 가운데 다시 내보낸 것(`pub use mylib::info;`) — 글롭으로 다른 모듈에도 온다.
    reexported: BTreeSet<String>,
    /// 알려진 크레이트에서 온 이름.
    known: BTreeSet<String>,
    /// 알려진 크레이트의 글롭이나 `#[macro_use]`가 있는가 — 어느 이름이 왔는지는 모른다.
    known_wholesale: bool,
    /// (모듈, 경로의 첫 이름) → 그 이름이 가리키는 크레이트(`use tracing as t;`, `extern crate x as log;`).
    /// `extern crate`의 이름은 크레이트 어디서나 보이므로 모듈이 크레이트 루트다.
    aliases: BTreeMap<(String, String), String>,
    /// 워크스페이스의 모듈 경로(크레이트 루트 포함).
    modules: BTreeSet<String>,
}

impl MacroOrigins {
    /// 테스트가 아닌 모듈 `modules`의 소스에서 출처를 모은다.
    pub fn of(parts: &Parts, modules: &[&str]) -> MacroOrigins {
        let mut origins = MacroOrigins {
            modules: parts.tree.modules.keys().cloned().collect(),
            ..MacroOrigins::default()
        };
        let mut uses = Vec::new();
        for &module in modules {
            for (_, items) in parts.module_items(module) {
                for item in items {
                    let mut collect = Collect {
                        module,
                        origins: &mut origins,
                        uses: &mut uses,
                    };
                    collect.visit_item(item);
                }
            }
        }
        // 별칭을 모두 모은 뒤에 판정한다 — `use`가 `extern crate`보다 앞에 있을 수 있다.
        for (module, u) in uses {
            let exported = !matches!(u.vis, syn::Visibility::Inherited);
            let (bound, globs) = Imports::bound_by(u);
            for (local, full) in bound {
                origins.import(module, exported, local, &full);
            }
            let known = |prefix: &Vec<String>| {
                let head = prefix.first();
                head.is_some_and(|head| origins.known_crate(module, head, false))
            };
            let wholesale = globs.iter().any(known);
            origins.known_wholesale |= wholesale;
        }
        origins
    }

    /// 모듈 `module`에서 부른 매크로 `m`의 종류.
    pub fn kind(&self, module: &str, m: &syn::Macro) -> MacroKind {
        let Some(name) = m.path.segments.last().map(|s| s.ident.to_string()) else {
            return MacroKind::Opaque;
        };
        let head = (m.path.segments.len() > 1).then(|| m.path.segments[0].ident.to_string());
        let known_path = head
            .as_deref()
            .is_some_and(|head| self.known_crate(module, head, m.path.leading_colon.is_some()));
        if self.defined.contains(&name) && !known_path {
            return MacroKind::Opaque;
        }
        if name == "select" {
            return MacroKind::Select;
        }
        let std = STD_READING.contains(&name.as_str());
        if !std && !CRATE_READING.contains(&name.as_str()) {
            return MacroKind::Opaque;
        }
        let local_path = matches!(head.as_deref(), Some("crate" | "self" | "super"));
        let trusted = known_path
            || (head.is_none() || local_path)
                && !self.reexported.contains(&name)
                && !self.foreign.contains(&(module.to_string(), name.clone()))
                && (std || self.known_wholesale || self.known.contains(&name));
        if trusted {
            MacroKind::Reading
        } else {
            MacroKind::Opaque
        }
    }

    /// `module`에서 경로의 첫 이름 `head`가 알려진 크레이트인가 — 별칭을 풀고, 같은 이름의 워크스페이스 크레이트나
    /// 모듈이면 아니다. 앞 `::` 경로는 별칭과 모듈을 보지 않는다.
    fn known_crate(&self, module: &str, head: &str, absolute: bool) -> bool {
        let alias = |module: &str| self.aliases.get(&(module.to_string(), head.to_string()));
        let target = match alias(module).or_else(|| alias(&crate_of(module))) {
            Some(target) if !absolute => target.as_str(),
            _ if !absolute && self.modules.contains(&format!("{module}::{head}")) => return false,
            _ => head,
        };
        KNOWN_CRATES.contains(&target) && !self.modules.contains(target)
    }

    /// `use`가 묶은 이름 하나.
    fn import(&mut self, module: &str, exported: bool, local: String, full: &[String]) {
        let Some(head) = full.first() else { return };
        let reading = |name: &str| STD_READING.contains(&name) || CRATE_READING.contains(&name);
        if !reading(&local) || full.len() == 1 {
            return;
        }
        let renamed_from_reading = full.last().is_some_and(|name| reading(name));
        let inside = matches!(head.as_str(), "crate" | "self" | "super")
            || self.modules.contains(head)
            || self.modules.contains(&format!("{module}::{head}"));
        if renamed_from_reading && self.known_crate(module, head, false) {
            self.known.insert(local);
        } else if !(inside && full.last() == Some(&local)) {
            // 워크스페이스 안의 같은 이름은 그 정의나 `use`가 따로 판정한다.
            if exported {
                self.reexported.insert(local.clone());
            }
            self.foreign.insert((module.to_string(), local));
        }
    }
}

/// 모듈 하나의 아이템과 본문에서 매크로 정의와 크레이트 별칭, `use`를 모은다. 자식 모듈은 제 차례에 따로 본다.
struct Collect<'c, 'm, 'ast> {
    module: &'m str,
    origins: &'c mut MacroOrigins,
    uses: &'c mut Vec<(&'m str, &'ast syn::ItemUse)>,
}

impl<'ast> Visit<'ast> for Collect<'_, '_, 'ast> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !is_test_item(crate::harvest::attrs_of(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, _: &'ast syn::ItemMod) {}

    fn visit_item_macro(&mut self, m: &'ast syn::ItemMacro) {
        if m.mac.path.is_ident("macro_rules") {
            self.origins
                .defined
                .extend(m.ident.as_ref().map(ToString::to_string));
        }
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if f.attrs.iter().any(|a| a.path().is_ident("proc_macro")) {
            self.origins.defined.insert(f.sig.ident.to_string());
        }
        syn::visit::visit_item_fn(self, f);
    }

    fn visit_item_use(&mut self, u: &'ast syn::ItemUse) {
        for (local, full) in Imports::bound_by(u).0 {
            if let [krate] = full.as_slice() {
                if *krate != local {
                    self.origins
                        .aliases
                        .insert((self.module.to_string(), local), krate.clone());
                }
            }
        }
        self.uses.push((self.module, u));
    }

    fn visit_item_extern_crate(&mut self, e: &'ast syn::ItemExternCrate) {
        let target = e.ident.to_string();
        let wholesale = e.attrs.iter().any(|a| a.path().is_ident("macro_use"));
        self.origins.known_wholesale |= wholesale
            && KNOWN_CRATES.contains(&target.as_str())
            && !self.origins.modules.contains(&target);
        if let Some((_, alias)) = &e.rename {
            let name = (crate_of(self.module), alias.to_string());
            self.origins.aliases.insert(name, target);
        }
    }
}
