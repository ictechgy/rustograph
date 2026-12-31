//! `reach`·`impact --format agent` — 순회 문서를 에이전트 컨텍스트에 맞춰 한 심볼당 한 줄로 줄인다.
//!
//! 입력은 `--format language-traversal`과 같은 [`TraversalDocument`]다. 여기서 버리는 것(상한 밖의
//! 심볼, limitation 문구)은 개수로 남기고, 전체를 주는 형식을 안내한다.

use super::{Location, RootEntry, Symbol, TraversalDocument};
use crate::config::{self, FileKinds};
use crate::graph::is_forbidden_id_char;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 도달 심볼을 싣는 줄 수의 상한이다.
const MAX_LINES: usize = 20;
/// 소스 미리보기의 최대 길이(문자).
const MAX_PREVIEW_CHARS: usize = 72;
/// 머리줄에 이름을 싣는 root 수 — 나머지는 개수로 적는다.
const MAX_HEAD_ROOTS: usize = 2;
/// 정점이 아닌 root의 id를 싣는 수 — 나머지는 개수로 적는다.
const MAX_MISSING_ROOTS: usize = 5;
/// 줄이지 않은 결과를 주는 형식 — 두 명령이 모두 받는 값이라야 안내대로 다시 실행할 수 있다.
const FULL_FORMAT: &str = "--format language-traversal";

/// 순회 문서를 압축 텍스트로 낸다. `preview`는 위치의 소스 줄을 준다(읽지 못하면 `None`).
pub(super) fn render(
    doc: &TraversalDocument,
    mut preview: impl FnMut(&Location) -> Option<String>,
) -> String {
    let label = if doc.direction == "dependents" {
        "IMPACT"
    } else {
        "REACH"
    };
    let depth = doc.reached.iter().map(|r| r.depth).max().unwrap_or(0);
    let mut head = format!(
        "[{label}] {} | reached:{} | depth:{depth}",
        root_summary(&doc.roots),
        doc.reached.len()
    );
    if doc.truncated {
        head.push_str(&format!(
            " | truncated:{}",
            doc.truncation_reasons.join(",")
        ));
    }
    let mut lines = vec![head];
    for r in doc.reached.iter().take(MAX_LINES) {
        let place = match &r.symbol.location {
            Some(l) => place_of(l),
            // 위치가 없으면(project 밖의 파일) 전체 id가 유일한 단서다.
            None => r.symbol.usr.clone(),
        };
        let mut line = format!(
            "  d{} {place} {} [{}]",
            r.depth,
            short_name(&r.symbol),
            r.evidence
        );
        let source = r.symbol.location.as_ref().and_then(&mut preview);
        if let Some(text) = source.map(|s| clip(&s)).filter(|s| !s.is_empty()) {
            line.push_str(&format!(" | {text}"));
        }
        lines.push(line);
    }
    let omitted = doc.reached.len().saturating_sub(MAX_LINES);
    if omitted > 0 {
        lines.push(format!(
            "  ... +{omitted} more (re-run with {FULL_FORMAT} for full list)"
        ));
    }
    let missing: Vec<&str> = doc
        .roots
        .iter()
        .filter(|r| r.symbol.is_none())
        .map(|r| r.id.as_str())
        .collect();
    if !missing.is_empty() {
        lines.push(format!(
            "not-found: {}",
            listed(&missing, MAX_MISSING_ROOTS)
        ));
    }
    if !doc.limitations.is_empty() {
        lines.push(format!(
            "unknown: {} repo-wide limitation(s) (see {FULL_FORMAT})",
            doc.limitations.len()
        ));
    }
    lines.iter().map(|l| one_line(l) + "\n").collect()
}

/// 머리줄의 root 요약 — `이름 (경로:줄)`.
fn root_summary(roots: &[RootEntry]) -> String {
    let names: Vec<String> = roots
        .iter()
        .map(|r| match &r.symbol {
            None => format!("{} (not-found)", r.id),
            Some(s) => match &s.location {
                Some(l) => format!("{} ({})", short_name(s), place_of(l)),
                None => short_name(s),
            },
        })
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    listed(&names, MAX_HEAD_ROOTS)
}

/// 앞의 `max`개를 쉼표로 잇고 나머지는 `+N`으로 적는다.
fn listed(items: &[&str], max: usize) -> String {
    let shown = items[..items.len().min(max)].join(", ");
    match items.len().saturating_sub(max) {
        0 => shown,
        rest => format!("{shown} +{rest}"),
    }
}

fn place_of(l: &Location) -> String {
    match l.line {
        Some(n) => format!("{}:{n}", l.path),
        None => l.path.clone(),
    }
}

/// 크레이트·모듈 경로를 뺀 이름. 메서드는 이름만으로 구분되지 않아 타입부터 싣는다
/// (`Used::<Greet>::greet`). 같은 경로의 선언을 가르는 `@파일#…` 조각은 위치와 겹쳐 뺀다.
fn short_name(s: &Symbol) -> String {
    let parts: Vec<&str> = s
        .qualified_name
        .split("::")
        .filter(|p| !p.starts_with('@'))
        .collect();
    let last = parts.len().saturating_sub(1);
    let start = if s.kind == "method" {
        parts[..last]
            .iter()
            .rposition(|p| !p.starts_with('<'))
            .unwrap_or(last)
    } else {
        last
    };
    parts[start..].join("::")
}

/// 미리보기 한 줄 — 양끝 공백을 떼고 [`MAX_PREVIEW_CHARS`]자까지만 남긴다.
fn clip(source: &str) -> String {
    source.trim().chars().take(MAX_PREVIEW_CHARS).collect()
}

/// 제어 문자를 공백으로 바꾼다 — 파일 이름과 소스 줄은 신뢰하지 않는 입력이라 줄을 나누거나
/// 터미널을 조작하게 두지 않는다.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if is_forbidden_id_char(c) { ' ' } else { c })
        .collect()
}

/// project 안의 소스 줄을 읽는다 — 한 파일의 여러 심볼이 파일을 다시 읽지 않게 본문을 들고 있다.
pub(super) struct SourceLines {
    project: PathBuf,
    files: BTreeMap<String, Option<String>>,
}

impl SourceLines {
    pub(super) fn new(project: &Path) -> SourceLines {
        SourceLines {
            project: project.to_path_buf(),
            files: BTreeMap::new(),
        }
    }

    /// 줄 번호가 없거나 파일을 읽지 못하면 `None` — 미리보기는 부가 정보라 실패를 오류로 올리지 않는다.
    pub(super) fn line(&mut self, l: &Location) -> Option<String> {
        let index = usize::try_from(l.line?).ok()?.checked_sub(1)?;
        let project = &self.project;
        let text = self.files.entry(l.path.clone()).or_insert_with(|| {
            let path = project.join(&l.path);
            config::read_bounded_text(&path, config::MAX_FILE_BYTES, FileKinds::RegularOnly).ok()
        });
        text.as_ref()?.lines().nth(index).map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ReachedEntry, Tool};
    use super::*;

    fn symbol(id: &str, kind: &str, location: Option<(&str, Option<u64>)>) -> Symbol {
        Symbol {
            usr: id.to_string(),
            qualified_name: id.to_string(),
            kind: kind.to_string(),
            location: location.map(|(path, line)| Location {
                path: path.to_string(),
                line,
            }),
        }
    }

    fn root(id: &str) -> RootEntry {
        RootEntry {
            id: id.to_string(),
            symbol: Some(symbol(id, "fn", Some(("src/lib.rs", Some(5))))),
        }
    }

    /// `count`개의 호출자가 `app::target`에 닿는 impact 문서.
    fn document(count: usize) -> TraversalDocument {
        TraversalDocument {
            format: "language-traversal",
            version: 1,
            tool: Tool {
                name: "rustograph",
                version: "0.0.0",
            },
            generated_at: "2026-12-31T00:00:00Z".to_string(),
            platform: "rust",
            project: "/work/demo".to_string(),
            revision: None,
            graph_revision: "0".repeat(64),
            direction: "dependents",
            roots: vec![root("app::target")],
            reached: (0..count)
                .map(|i| ReachedEntry {
                    symbol: symbol(
                        &format!("app::calls::handle{i}"),
                        "fn",
                        Some(("src/calls.rs", Some(i as u64 + 10))),
                    ),
                    via: "app::target".to_string(),
                    depth: if i < 2 { 1 } else { 2 },
                    roots: vec![0],
                    relationships: vec!["call".to_string()],
                    evidence: "direct",
                })
                .collect(),
            roots_truncated: false,
            truncated: false,
            truncation_reasons: Vec::new(),
            limitations: Vec::new(),
        }
    }

    #[test]
    fn renders_one_line_per_symbol() {
        let mut doc = document(3);
        doc.reached[1].evidence = "candidate";
        doc.limitations = vec!["a".to_string(), "b".to_string()];
        let out = render(&doc, |l| {
            (l.line != Some(12)).then(|| format!("    fn at_{}() {{\t", l.line.unwrap()))
        });
        assert_eq!(
            out,
            "[IMPACT] target (src/lib.rs:5) | reached:3 | depth:2\n\
             \x20 d1 src/calls.rs:10 handle0 [direct] | fn at_10() {\n\
             \x20 d1 src/calls.rs:11 handle1 [candidate] | fn at_11() {\n\
             \x20 d2 src/calls.rs:12 handle2 [direct]\n\
             unknown: 2 repo-wide limitation(s) (see --format language-traversal)\n"
        );
    }

    #[test]
    fn caps_symbols_at_twenty_lines_and_counts_the_rest() {
        let full = render(&document(MAX_LINES), |_| None);
        assert_eq!(full.lines().count(), 1 + 20);
        assert!(!full.contains("more"), "{full}");

        let cut = render(&document(25), |_| None);
        assert_eq!(cut.lines().count(), 1 + 20 + 1);
        assert!(cut.starts_with("[IMPACT] target (src/lib.rs:5) | reached:25 |"));
        assert_eq!(
            cut.lines().last(),
            Some("  ... +5 more (re-run with --format language-traversal for full list)")
        );
    }

    #[test]
    fn reports_missing_roots_truncation_and_empty_results() {
        let mut doc = document(0);
        doc.direction = "dependencies";
        assert_eq!(
            render(&doc, |_| None),
            "[REACH] target (src/lib.rs:5) | reached:0 | depth:0\n"
        );
        doc.roots.extend((0..6).map(|i| RootEntry {
            id: format!("app::gone{i}"),
            symbol: None,
        }));
        doc.truncated = true;
        doc.truncation_reasons = vec!["depth", "root-not-found"];
        assert_eq!(
            render(&doc, |_| None),
            "[REACH] target (src/lib.rs:5), app::gone0 (not-found) +5 | reached:0 | depth:0 \
             | truncated:depth,root-not-found\n\
             not-found: app::gone0, app::gone1, app::gone2, app::gone3, app::gone4 +1\n"
        );
    }

    #[test]
    fn short_names_keep_the_type_of_a_method() {
        for (id, kind, want) in [
            ("app", "crate", "app"),
            ("app::api::list", "fn", "list"),
            ("app::api::Used::doubled", "method", "Used::doubled"),
            (
                "app::Used::<Greet>::greet",
                "method",
                "Used::<Greet>::greet",
            ),
            (
                "app::S::<Tr>::@src/lib.rs#11#Method#app%3A%3Aa::m",
                "method",
                "S::<Tr>::m",
            ),
            ("app::a::@src/a.rs#27#Fn#app%3A%3Aa::make", "fn", "make"),
        ] {
            assert_eq!(short_name(&symbol(id, kind, None)), want, "{id}");
        }
    }

    #[test]
    fn a_symbol_without_a_location_shows_its_id_and_no_preview() {
        let mut doc = document(1);
        doc.reached[0].symbol = symbol("dep::f", "fn", None);
        let out = render(&doc, |_| panic!("no location to read"));
        assert!(out.ends_with("\n  d1 dep::f f [direct]\n"), "{out}");
        doc.reached[0].symbol = symbol("app::m", "macro", Some(("src/lib.rs", None)));
        let out = render(&doc, |_| None);
        assert!(out.ends_with("\n  d1 src/lib.rs m [direct]\n"), "{out}");
    }

    #[test]
    fn untrusted_text_cannot_break_the_line() {
        let mut doc = document(1);
        doc.reached[0].symbol = symbol("app::f", "fn", Some(("src/a\nb.rs", Some(1))));
        let out = render(&doc, |_| Some(format!("\u{1b}[31m{}", "가".repeat(100))));
        assert_eq!(
            out.lines().nth(1),
            Some(format!("  d1 src/a b.rs:1 f [direct] |  [31m{}", "가".repeat(67)).as_str())
        );
        assert_eq!(out.lines().count(), 2);
    }

    #[test]
    fn source_lines_ignore_what_cannot_be_read() {
        let dir = std::env::temp_dir().join(format!("rustograph-agent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), "first\nsecond\n").unwrap();
        let mut lines = SourceLines::new(&dir);
        let mut at = |path: &str, line| {
            lines.line(&Location {
                path: path.to_string(),
                line,
            })
        };
        assert_eq!(at("a.rs", Some(2)).as_deref(), Some("second"));
        assert_eq!(at("a.rs", Some(1)).as_deref(), Some("first"));
        assert_eq!(at("a.rs", Some(9)), None);
        assert_eq!(at("a.rs", None), None);
        assert_eq!(at("absent.rs", Some(1)), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
