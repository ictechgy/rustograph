//! isthmus `bridge-facts` v1 — persistence 도메인의 Rust 생산자다.
//!
//! 계약의 정본은 ../isthmus의 docs/GRAPH-EXCHANGE.md다. 이 모듈은
//! 수확만 한다 — 이름 해석(한정·비한정·모호성)과 진단은 isthmus의 몫이다.
//!
//! 수확 범위는 이름 기반이다(타입 해석 없이):
//!   - SQL 형태의 문자열 리터럴 전부 — 변수에 담겨 호출로 이어지는 쿼리도
//!     문자열 자체가 관계 참조이므로 위치와 함께 낸다
//!   - `sqlx::query*` 계열 매크로·함수 호출의 SQL 인자 — 리터럴이 아니면
//!     원문을 실은 dynamic 사실로 보존한다
//!   - `sqlx::query*_file!` 계열은 SQL이 파일에 있으므로 dynamic 사실로 센다
//!   - diesel `table!` 매크로의 관계·컬럼 선언 참조
//!   - `#[diesel(table_name = ..)]`·`#[sea_orm(table_name = "..")]` 구조체와
//!     그 필드(또는 `column_name`/`sqlx::rename` 재명명)의 컬럼 참조
//!   - diesel DSL 경로 — `x::table`, `x::dsl::y`, `x::columns::y` 꼴.
//!     x가 워크스페이스의 `table!`·`table_name` 선언 이름과 맞을 때만
//!     정적 사실로 읽고, 아니면 동적 사실로 남긴다
//!
//! 한정되지 않은 이름(`query!`, `sql_query` 등)은 그 파일이 같은 크레이트에서
//! 해당 이름을 import할 때만 인정한다 — 이름만 같은 다른 크레이트 API를
//! 관계 참조로 오독하지 않기 위해서다. 산문 속 "update the .."·"into main"
//! 같은 키워드 모양은 문맥 규칙으로 걸러낸다.
//! 리터럴로 읽히지 않는 SQL 인자는 버리지 않고 dynamic 사실로 보존한다 —
//! 조인하지 못하는 이유를 소비자가 셀 수 있어야 한다.

use crate::cargo_meta;
use crate::cfgeval;
use crate::source::HarvestInputs;
use proc_macro2::{Span, TokenStream, TokenTree};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{Expr, LitStr, Meta, Token};

/// isthmus bridge-facts v1의 relation-use 사실이다.
/// 키 순서는 계약 문서의 나열 순서를 따라 diff 가능하게 유지한다.
#[derive(Serialize, Clone)]
pub struct RelationFact {
    pub kind: &'static str,
    pub channel: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub dynamic: bool,
    pub location: BridgeLocation,
    /// 사실을 감싸는 그래프 정점 — `usr`는 `impact`/`reach`와 같은 정점 ID다.
    /// 감싸는 정점이 없으면(최상위 매크로 호출·orphan 파일 등) 키가 빠지고
    /// `missing-relation-usrs:` limitation으로 센다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<FactSymbol>,
}

/// relation-use 사실의 `symbol` — 계약상 qualifiedName이 필수다.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct FactSymbol {
    #[serde(rename = "qualifiedName")]
    pub qualified_name: String,
    pub usr: String,
}

/// 계약의 1 기반 소스 위치다 — 열은 그 줄의 UTF-8 바이트 오프셋 + 1이다
/// (GRAPH-EXCHANGE). 환산은 생산자 모두 `utf8_column` 하나를 쓴다.
#[derive(Serialize, Clone)]
pub struct BridgeLocation {
    pub path: String,
    pub line: u32,
    pub column: u32,
    /// 파일 안 바이트 오프셋 — 직렬화하지 않고 감싸는 정점을 찾는 데만 쓴다.
    #[serde(skip)]
    pub byte: usize,
}

/// proc-macro2 열(줄 시작부터의 문자 수)을 계약 열(그 줄의 UTF-8 바이트 오프셋 + 1)로
/// 바꾼다. GRAPH-EXCHANGE는 문자 수·UTF-16 열을 그대로 내보내지 말라고 한다 — schema·
/// routes·client가 이 함수 하나를 써야 같은 줄의 사실 열이 갈라지지 않는다.
pub(crate) fn utf8_column(line_text: &str, chars: usize) -> u32 {
    line_text
        .chars()
        .take(chars)
        .map(|c| c.len_utf8() as u32)
        .sum::<u32>()
        + 1
}

/// 문서를 생산한 도구 식별자다.
#[derive(Serialize)]
pub struct BridgeFactsTool {
    pub name: &'static str,
    pub version: String,
}

/// isthmus bridge-facts v1 문서다. 키 순서는 계약 문서의 나열 순서를 따른다.
#[derive(Serialize)]
pub struct BridgeFactsDocument {
    pub format: &'static str,
    pub version: u8,
    pub tool: BridgeFactsTool,
    #[serde(rename = "generatedAt")]
    pub generated_at: String,
    #[serde(rename = "sourceModifiedAt", skip_serializing_if = "Option::is_none")]
    pub source_modified_at: Option<String>,
    pub platform: &'static str,
    /// 계약: target은 사실이 있을 때만 `persistence`다 — 빈 문서는 null.
    pub target: Option<&'static str>,
    pub project: String,
    pub facts: Vec<RelationFact>,
    /// 계약상 항상 배열이다 — 비어 있어도 키를 생략하면 파서가 거부한다.
    pub limitations: Vec<String>,
}

/// `dir`의 cargo 워크스페이스 아래 Rust 소스를 스캔해 persistence target의
/// bridge-facts 문서를 만든다.
/// 워크스페이스를 못 읽으면 오류다 — 빈 문서로 성공한 척하지 않는다.
pub fn facts(dir: &Path, tool_version: &str) -> Result<BridgeFactsDocument, String> {
    facts_with_inputs(dir, tool_version, false).map(|(doc, _, _)| doc)
}

/// [`facts`]와 같은 문서와, `want_inputs`면 정점 귀속 수확 및 스키마 스캔의 입력을 돌려준다 —
/// `schema --out`이 입력 보호 목록을 위해 cargo metadata와 모듈 트리 파싱을 한 번 더 하지
/// 않게 한다. 정점 귀속 수확이 실패하면(사실은 usr 없이 낸다) 입력은 None이다 — 호출자가
/// 싣지 못한 모듈 파일까지 적는 관대 모드로 다시 찾는다. 별도 스캔 목록은 이 경우에도
/// 남겨, 모듈 밖 tests/examples 및 읽거나 파싱하지 못한 .rs도 출력으로 바꾸지 않는다.
pub(crate) fn facts_with_inputs(
    dir: &Path,
    tool_version: &str,
    want_inputs: bool,
) -> Result<(BridgeFactsDocument, Option<HarvestInputs>, Vec<PathBuf>), String> {
    let root = dir
        .canonicalize()
        .map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
    let meta = cargo_meta::load(dir)?;
    let mut scan = SchemaScan {
        root: root.clone(),
        ..Default::default()
    };
    scan.limitations.extend(meta.limitations.iter().cloned());
    let schema_files = workspace_rs_files(&meta);
    let protected_schema_files = if want_inputs {
        schema_files.clone()
    } else {
        Vec::new()
    };
    let mut files: Vec<(PathBuf, String, syn::File)> = Vec::new();
    for file in schema_files {
        // 순회가 정규 파일만 모으지만 읽기도 상한을 둔다 — 못 읽거나 너무 큰 파일은
        // 지금처럼 unparsed로 센다.
        let Ok(src) = crate::source::read_source_bounded(&file, crate::source::MAX_SOURCE_BYTES)
        else {
            scan.unparsed += 1;
            continue;
        };
        if let Ok(modified) = std::fs::metadata(&file).and_then(|m| m.modified()) {
            if scan.latest.is_none_or(|t| modified > t) {
                scan.latest = Some(modified);
            }
        }
        // 중첩이 상한을 넘는 파일은 파싱하지 않는다 — 파서가 스택을 넘기면 문서 대신 SIGABRT다.
        if crate::source::syntax_depth::exceeds_limit(&src) {
            scan.unparsed += 1;
            continue;
        }
        match syn::parse_file(&src) {
            Ok(ast) => files.push((file, src, ast)),
            Err(_) => scan.unparsed += 1,
        }
    }
    // 0패스: 워크스페이스 전체의 diesel `table!`·`table_name` 선언 이름을
    // 모은다 — `x::table`·`x::dsl::y` 경로의 x를 이 목록으로만 관계에
    // 귀속해 같은 모양의 비diesel 경로를 정적 사실로 오독하지 않는다.
    for (_, _, ast) in &files {
        collect_diesel_names(ast, &mut scan.diesel_tables, &mut scan.diesel_decls);
    }
    let roots = CrateRoots::of(&meta, &files);
    for (file, src, ast) in &files {
        scan_file(&mut scan, file, src, ast, roots.names(file));
    }
    // 스캔한 원문·AST는 여기서 끝이다. 아래 정점 귀속 수확이 같은 파일을 다시 읽어
    // 파싱하므로, 쥔 채로 부르면 두 집합이 함께 살아 최대 메모리가 둘의 합이 된다.
    drop(files);
    let mut facts = std::mem::take(&mut scan.list);
    // 감싸는 정점 귀속 — impact와 같은 syn 수확을 돌려 정점 ID와 범위를
    // 얻는다(간선은 귀속에 필요 없어 만들지 않는다). 그래프를 못 만들면 사실은
    // 그대로 내되 usr는 싣지 않는다 — 사실 수확을 그래프 성공에 묶으면 파싱
    // 실패 하나로 문서 전체를 잃는다.
    let graph = crate::source::vertex_spans(dir, &meta, want_inputs);
    let index = match &graph {
        Ok((ids, spans, _)) => Some(OwnerIndex::new(ids, spans)),
        Err(_) => {
            scan.graph_failed = true;
            None
        }
    };
    scan.missing_usrs = attach_symbols(&mut facts, &root, index.as_ref());
    facts.sort_by(fact_cmp);
    let limitations = scan.limitations();
    let inputs = graph.ok().and_then(|(_, _, inputs)| inputs);
    let doc = BridgeFactsDocument {
        format: "bridge-facts",
        version: 1,
        tool: BridgeFactsTool {
            name: "rustograph",
            version: tool_version.to_string(),
        },
        generated_at: rfc3339_utc_now(),
        source_modified_at: scan.latest.map(rfc3339_utc),
        platform: "rust",
        target: if facts.is_empty() {
            None
        } else {
            Some("persistence")
        },
        project: root.display().to_string(),
        facts,
        limitations,
    };
    Ok((doc, inputs, protected_schema_files))
}

/// 파일별 정점 범위 색인 — 그래프에 실제로 있는 정점 ID만 담는다.
struct OwnerIndex {
    by_file: BTreeMap<PathBuf, Vec<(std::ops::Range<usize>, String)>>,
}

impl OwnerIndex {
    /// 범위의 파일 경로를 정규화해 사실 경로(정규화된 루트 기준)와 맞춘다.
    /// 정점 집합에 없는 ID는 버린다 — usr는 그래프 정점이어야 한다.
    fn new(ids: &BTreeSet<String>, spans: &[crate::harvest::OwnerSpan]) -> OwnerIndex {
        let mut canon: BTreeMap<&Path, PathBuf> = BTreeMap::new();
        let mut by_file: BTreeMap<PathBuf, Vec<(std::ops::Range<usize>, String)>> = BTreeMap::new();
        for sp in spans {
            if !ids.contains(sp.id.as_str()) || sp.range.is_empty() {
                continue;
            }
            let file = canon
                .entry(sp.file.as_path())
                .or_insert_with(|| sp.file.canonicalize().unwrap_or_else(|_| sp.file.clone()))
                .clone();
            by_file
                .entry(file)
                .or_default()
                .push((sp.range.clone(), sp.id.clone()));
        }
        OwnerIndex { by_file }
    }

    /// 바이트 오프셋을 감싸는 가장 안쪽 정점들이다(사전순, 중복 없음).
    ///
    /// 범위가 같은 후보가 여럿이면 한 소스 파일을 여러 모듈이 싣는 경우다
    /// (`#[path = "same.rs"] mod a;` + `mod b;`) — 본문 하나가 `a::read`이자 `b::read`다.
    /// 사전순 하나만 고르면 실제 호출(`b::read`)에서 사실이 끊긴다. 모두 돌려준다.
    fn owners(&self, file: &Path, byte: usize) -> Vec<&str> {
        let Some(spans) = self.by_file.get(file) else {
            return Vec::new();
        };
        let inside = || {
            spans
                .iter()
                .filter(|(r, _)| r.start <= byte && byte < r.end)
        };
        let Some(len) = inside().map(|(r, _)| r.len()).min() else {
            return Vec::new();
        };
        let ids: BTreeSet<&str> = inside()
            .filter(|(r, _)| r.len() == len)
            .map(|(_, id)| id.as_str())
            .collect();
        ids.into_iter().collect()
    }
}

/// 사실마다 감싸는 그래프 정점을 symbol로 단다. 못 단 사실 수를 돌려준다. 소유 정점이
/// 여럿이면(여러 모듈이 실은 파일) 정점마다 사실을 하나씩 둔다.
/// 매개변수 이름을 `facts`로 두면 이름 해석이 fn facts로 읽어 거짓 순환이 된다.
fn attach_symbols(list: &mut Vec<RelationFact>, root: &Path, index: Option<&OwnerIndex>) -> usize {
    let mut missing = 0;
    let mut extra: Vec<RelationFact> = Vec::new();
    for f in list.iter_mut() {
        let file = root.join(&f.location.path);
        let owners = index.map_or_else(Vec::new, |ix| ix.owners(&file, f.location.byte));
        let Some((first, rest)) = owners.split_first() else {
            missing += 1;
            continue;
        };
        for id in rest {
            let mut copy = f.clone();
            copy.symbol = Some(FactSymbol {
                qualified_name: id.to_string(),
                usr: id.to_string(),
            });
            extra.push(copy);
        }
        f.symbol = Some(FactSymbol {
            qualified_name: first.to_string(),
            usr: first.to_string(),
        });
    }
    list.append(&mut extra);
    missing
}

/// 워크스페이스 멤버 각 패키지 루트 아래의 .rs 파일 목록이다 —
/// src·tests·examples를 모두 커버하되 `target`과 숨김 디렉터리는 건너뛴다.
/// cargo가 아는 패키지만 스캔해 벤더·빌드 산출물을 제외한다.
fn workspace_rs_files(meta: &cargo_meta::Metadata) -> Vec<PathBuf> {
    let mut roots: BTreeSet<PathBuf> = BTreeSet::new();
    for p in meta.packages.iter().filter(|p| p.workspace_member) {
        for t in &p.targets {
            if let Some(root) = package_root(&t.src) {
                roots.insert(root);
            }
        }
    }
    let mut state = RsWalk::within(&meta.workspace_root);
    for root in roots {
        walk_rs(&root, &mut state);
    }
    state.sources.into_iter().collect()
}

/// 타깃 소스의 조상 중 Cargo.toml을 가진 디렉터리가 패키지 루트다.
fn package_root(target_src: &Path) -> Option<PathBuf> {
    for dir in target_src.ancestors().skip(1) {
        if dir.join("Cargo.toml").exists() {
            return Some(dir.to_path_buf());
        }
    }
    None
}

/// .rs 순회 상태 — 링크 순환과 루트 밖 탈출을 끊는 데 필요한 것만 든다.
///
/// 링크를 따라가는 순회는 `src/a -> .`·`src/b -> .` 두 개만으로 단계마다 경로가 두 배가
/// 되어 OS 링크 한도(macOS 32단계)까지 사실상 끝나지 않는다. 루트 밖 링크는 locate가
/// 어차피 버릴 파일을 읽어 unlocated·unparsed·`sourceModifiedAt`만 흐린다. 그래서 링크는
/// 대상이 워크스페이스 루트 안이고 처음 보는 디렉터리일 때만 따른다 — 루트 안 링크로만
/// 닿는 공유 소스는 전처럼 사실의 출처다.
struct RsWalk {
    /// 정규화한 워크스페이스 루트 — 링크 대상이 이 아래여야 따른다.
    boundary: PathBuf,
    /// 이미 걸은 디렉터리(정규 경로) — 같은 디렉터리를 두 번 걷지 않는다.
    seen_dirs: BTreeSet<PathBuf>,
    /// 모은 .rs 파일(정규 경로).
    sources: BTreeSet<PathBuf>,
}

impl RsWalk {
    /// 워크스페이스 루트를 경계로 쓰는 빈 순회 상태다. 루트를 정규화하지 못하면 그대로
    /// 쓴다 — 정규 경로인 링크 대상과 맞지 않아 링크를 덜 따를 뿐 더 따르지는 않는다.
    fn within(workspace_root: &Path) -> RsWalk {
        RsWalk {
            boundary: workspace_root
                .canonicalize()
                .unwrap_or_else(|_| workspace_root.to_path_buf()),
            seen_dirs: BTreeSet::new(),
            sources: BTreeSet::new(),
        }
    }
}

/// 순회 항목 하나의 판정이다.
enum RsEntry {
    /// 걸을 디렉터리(정규 경로).
    Dir(PathBuf),
    /// 모을 .rs 정규 파일(정규 경로).
    Source(PathBuf),
    /// 건너뛸 항목 — .rs가 아닌 파일, 정규 파일이 아닌 항목, 끊기거나 루트 밖인 링크.
    Skip,
}

/// 디렉터리를 명시 스택으로 훑어 .rs를 모은다 — `target`·숨김 디렉터리 제외.
/// 디렉터리마다 한 번만 걷는다. 이름 규칙은 링크든 아니든 항목 이름에 건다(전과 같다).
fn walk_rs(start: &Path, state: &mut RsWalk) {
    let mut stack = vec![start.canonicalize().unwrap_or_else(|_| start.to_path_buf())];
    while let Some(dir) = stack.pop() {
        if !state.seen_dirs.insert(dir.clone()) {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            match rs_entry(&e, &state.boundary) {
                RsEntry::Dir(next) => {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    if name != "target" && !name.starts_with('.') {
                        stack.push(next);
                    }
                }
                RsEntry::Source(file) => {
                    state.sources.insert(file);
                }
                RsEntry::Skip => continue,
            }
        }
    }
}

/// 항목의 종류를 `file_type`(링크를 따라가지 않는다)으로 판정한다 — fingerprint·
/// scan_orphans와 같은 규칙이다. 링크만 대상을 정규화해, 그 대상이 `boundary` 안일 때
/// 대상의 종류로 본다. 정규 파일이 아닌 .rs(FIFO·장치)는 모으지 않는다 — 읽으면 영원히
/// 막히거나 끝없이 읽힌다. 종류를 못 읽은 항목은 읽는 사이 사라진 것이라 건너뛴다.
fn rs_entry(e: &std::fs::DirEntry, boundary: &Path) -> RsEntry {
    let path = e.path();
    let is_rs = path.extension().is_some_and(|x| x == "rs");
    let Ok(kind) = e.file_type() else {
        return RsEntry::Skip;
    };
    if kind.is_dir() {
        // 정규 경로 디렉터리 아래의 실제 디렉터리라 이 경로도 정규 경로다.
        return RsEntry::Dir(path);
    }
    if kind.is_file() && is_rs {
        return path.canonicalize().map_or(RsEntry::Skip, RsEntry::Source);
    }
    if !kind.is_symlink() {
        return RsEntry::Skip;
    }
    // 끊긴 링크와 루트 밖 링크는 따르지 않는다.
    let Some(real) = path
        .canonicalize()
        .ok()
        .filter(|real| real.starts_with(boundary))
    else {
        return RsEntry::Skip;
    };
    match std::fs::metadata(&real) {
        Ok(md) if md.is_dir() => RsEntry::Dir(real),
        Ok(md) if md.is_file() && is_rs => RsEntry::Source(real),
        _ => RsEntry::Skip,
    }
}

/// sqlx 계열 매크로의 SQL 인자 위치다 — `query_as` 계열은 첫 인자가
/// 결과 타입이라 SQL은 두 번째다.
fn sqlx_macro_arg(name: &str) -> Option<usize> {
    match name {
        "query" | "query_unchecked" | "query_scalar" | "query_scalar_unchecked" => Some(0),
        "query_as" | "query_as_unchecked" => Some(1),
        _ => None,
    }
}

/// SQL이 파일에 있는 sqlx 매크로다 — 내용을 읽을 수 없어 dynamic으로 센다.
/// 값은 SQL 파일 경로 인자의 위치다 — `query_file_as` 계열은 첫 인자가
/// 결과 타입이라 경로는 두 번째다.
fn sqlx_file_macro_arg(name: &str) -> Option<usize> {
    match name {
        "query_file"
        | "query_file_unchecked"
        | "query_scalar_file"
        | "query_scalar_file_unchecked" => Some(0),
        "query_file_as" | "query_file_as_unchecked" => Some(1),
        _ => None,
    }
}

/// SQL 텍스트를 첫 인자로 받는 sqlx 경로 함수다.
const SQLX_SQL_FNS: &[&str] = &[
    "query",
    "query_as",
    "query_unchecked",
    "query_as_unchecked",
    "query_scalar",
    "query_scalar_unchecked",
    "raw_sql",
];

/// diesel의 SQL 텍스트 함수다 — `sql_query`는 import해 쓰는 것이 관례다.
const DIESEL_SQL_FNS: &[&str] = &["sql_query"];

/// persistence 수확의 중간 상태다.
#[derive(Default)]
struct SchemaScan {
    root: PathBuf,
    list: Vec<RelationFact>,
    limitations: Vec<String>,
    unparsed: usize,                 // 파싱·읽기에 실패한 .rs 수
    unparsed_table_macros: usize,    // table! 문법에 맞지 않은 매크로 수
    unattributed: usize,             // 관계를 알 수 없는 컬럼 어트리뷰트 수
    unresolved_diesel: usize,        // 선언 이름과 맞지 않는 DSL 모양 경로 수
    unlocated: usize,                // span을 위치로 변환하지 못해 버린 사실 수
    dynamic: usize,                  // 리터럴로 읽히지 않아 조인 불가한 SQL 인자 수
    missing_usrs: usize,             // 감싸는 그래프 정점이 없어 usr를 못 단 사실 수
    graph_failed: bool,              // 심볼 그래프 수확 자체가 실패했는가
    unrepresentable: usize,          // 제어 문자·앞뒤 공백 때문에 정적 이름으로 못 낸 수
    diesel_tables: BTreeSet<String>, // 워크스페이스의 diesel 선언 이름
    /// `table!` 선언의 DSL 모듈 이름 → 실제 SQL 이름. 같은 모듈 이름의 선언이 서로
    /// 다르면 None이다(어느 쪽인지 모른다).
    diesel_decls: BTreeMap<String, Option<DieselDecl>>,
    latest: Option<std::time::SystemTime>, // 읽은 소스의 최신 mtime
    seen: BTreeSet<String>,
    /// 위치를 계산한 횟수 — 버릴 리터럴에 위치를 구하지 않는지 단위 테스트가 센다.
    #[cfg(test)]
    located: std::cell::Cell<usize>,
}

/// `table!` 선언 하나의 실제 SQL 이름이다 — `#[sql_name = ".."]`과 스키마 한정자를 반영한다.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
struct DieselDecl {
    /// escape한 관계 채널(`schema.name`).
    channel: String,
    /// Rust 컬럼 식별자 → SQL 컬럼 이름(`#[sql_name]`으로 바뀐 것만).
    columns: BTreeMap<String, String>,
}

/// 이름 해석 스코프 하나 — 모듈이나 블록이다.
///
/// `use`는 적힌 모듈·블록 안에서만 이름을 묶는다. 파일 전체의 `use`를 한 표에 모으면
/// 다른 모듈의 `use sqlx::query`가 이 모듈의 평범한 `fn query`를 SQL API로 만든다.
#[derive(Default)]
struct Scope {
    /// `#[cfg]`가 없는 아이템이 묶은 이름.
    items: Items,
    /// `#[cfg]`가 붙은 아이템이 묶은 이름 — 조건마다 한 층이다. 조건이 성립하는 빌드에서만 이름을 묶는다
    /// ([`Scope::layers`]).
    gated: Vec<Gated>,
    /// 이 스코프에서 **지금까지** 묶인 값 이름 — 함수·클로저 매개변수, 패턴 바인딩, 이미 지나온
    /// `let`. 아이템과 달리 적힌 자리 뒤에서만 보이고, 같은 스코프의 `use`·fn보다 먼저다(`use
    /// sqlx::query; let query = other;` 뒤의 `query(..)`는 지역 값이다).
    values: BTreeSet<String>,
    /// 함수 아이템의 매개변수 스코프인가 — 중첩 fn은 바깥 함수의 지역 값을 보지 못한다(아이템은 본다).
    fn_boundary: bool,
    /// 모듈 스코프인가 — 모듈은 바깥의 `use`를 물려받지 않는다.
    module: bool,
}

/// 스코프의 아이템들이 묶은 이름 — 아이템이라 블록 어디에 적혀도 블록 전체에서 보인다.
#[derive(Default)]
struct Items {
    binds: UseBindings,
    /// 정의한 fn 이름 — 글롭과 바깥 스코프의 임포트를 가린다.
    local_fns: BTreeSet<String>,
    /// 정의한 `macro_rules!` 이름.
    local_macros: BTreeSet<String>,
    /// 정의한 타입 이름공간의 이름(mod·struct·enum·union·trait·type) — 한정 경로의 첫 세그먼트가
    /// 이 이름이면 바깥의 크레이트 별칭이 아니다([`crate_name_scoped`]).
    local_types: BTreeSet<String>,
}

/// 같은 `#[cfg]` 조건이 붙은 아이템들의 층.
struct Gated {
    cfg: String,
    /// 테스트가 아닌 빌드와 테스트 빌드에서 이 조건의 아이템이 있는가([`build_facts`]).
    present: [Present; 2],
    items: Items,
}

impl Scope {
    /// 모듈의 항목들로 스코프를 만든다.
    fn of_items<'i>(items: impl IntoIterator<Item = &'i syn::Item>) -> Scope {
        let mut scope = Scope {
            module: true,
            ..Default::default()
        };
        for item in items {
            scope.add_item(item);
        }
        scope
    }

    /// 블록의 문장들로 스코프를 만든다 — 블록 안의 항목만 미리 모은다. `let` 이름은 그 문장을
    /// 지날 때 더한다([`FileCtx::visit_local`]): 미리 모으면 `query("…"); let query = other;`의 앞
    /// 호출까지 가려져 실제 SQL 호출이 사라진다.
    fn of_block(block: &syn::Block) -> Scope {
        let mut scope = Scope::default();
        for stmt in &block.stmts {
            if let syn::Stmt::Item(item) = stmt {
                scope.add_item(item);
            }
        }
        scope
    }

    /// 값 이름만 묶는 스코프 — 클로저 매개변수, match 팔·`if let`·`for`의 패턴.
    fn of_values(values: BTreeSet<String>) -> Scope {
        Scope {
            values,
            ..Default::default()
        }
    }

    /// 함수 아이템의 매개변수 스코프 — 바깥 함수의 지역 값을 끊는 경계다.
    fn of_signature(sig: &syn::Signature) -> Scope {
        Scope {
            values: signature_values(sig),
            fn_boundary: true,
            ..Default::default()
        }
    }

    /// 아이템 하나가 묶는 이름을 넣는다 — `#[cfg]`가 붙은 아이템은 그 조건의 층에 넣는다.
    ///
    /// 조건을 보지 않고 한 표에 넣으면 없는 선언이 이름을 가린다: `#[cfg(any())] mod sqlx {}`나 테스트가
    /// 아닌 코드에서 본 `#[cfg(test)] mod sqlx { .. }` 아래의 `sqlx::query(..)`가 없는 모듈의 것으로 읽혀 실제
    /// SQL 호출이 사라진다. 어느 빌드에도 없는 선언은 층도 만들지 않는다.
    fn add_item(&mut self, item: &syn::Item) {
        let Some(cfg) = crate::modtree::cfg_of(item_attrs(item)) else {
            return self.items.add(item);
        };
        let present = [false, true].map(|tests| present(Some(&cfg), &build_facts(tests)));
        if present == [Present::Never; 2] {
            return;
        }
        let at = match self.gated.iter().position(|layer| layer.cfg == cfg) {
            Some(at) => at,
            None => {
                self.gated.push(Gated {
                    cfg,
                    present,
                    items: Items::default(),
                });
                self.gated.len() - 1
            }
        };
        self.gated[at].items.add(item);
    }

    /// 이 스코프의 층들 — (`tests` 빌드에 있는가, 조건, 이름). 조건 없는 아이템의 층이 먼저다.
    fn layers(&self, tests: bool) -> impl Iterator<Item = (Present, Option<&str>, &Items)> {
        let gated = self.gated.iter().map(move |layer| {
            let present = layer.present[usize::from(tests)];
            (present, Some(layer.cfg.as_str()), &layer.items)
        });
        std::iter::once((Present::Always, None, &self.items)).chain(gated)
    }

    /// 이 스코프가 `macro_rules! name`을 정의했는가 — 조건이 붙은 것도 센다.
    fn defines_macro(&self, name: &str) -> bool {
        self.items.local_macros.contains(name)
            || self
                .gated
                .iter()
                .any(|layer| layer.items.local_macros.contains(name))
    }
}

impl Items {
    fn add(&mut self, item: &syn::Item) {
        match item {
            syn::Item::Use(u) => {
                let mut prefix = Vec::new();
                collect_use(&u.tree, &mut prefix, &mut self.binds);
            }
            syn::Item::Fn(f) => {
                self.local_fns.insert(f.sig.ident.to_string());
            }
            syn::Item::Macro(m) => {
                if let Some(name) = &m.ident {
                    self.local_macros.insert(name.to_string());
                }
            }
            other => self.local_types.extend(type_item_name(other)),
        }
    }

    /// 이 층이 직접 묶은 이름 `name` — SQL 크레이트에서 들였으면 그 (크레이트, 원래 이름), 다른 경로에서
    /// 들였거나 직접 정의했으면(지역 fn·`macro_rules!`) 안쪽 None이다. 묶지 않았으면 None이다.
    fn explicit(&self, name: &str, macro_position: bool) -> Option<Option<(&'static str, String)>> {
        if let Some((krate, orig)) = self.binds.db_imports.get(name) {
            return Some(Some((*krate, orig.clone())));
        }
        let defined = if macro_position {
            self.local_macros.contains(name)
        } else {
            self.local_fns.contains(name)
        };
        (defined || self.binds.other_imports.contains(name)).then_some(None)
    }
}

/// 아이템이 타입 이름공간에 묶는 이름(mod·struct·enum·union·trait·type).
fn type_item_name(item: &syn::Item) -> Option<String> {
    let ident = match item {
        syn::Item::Mod(m) => &m.ident,
        syn::Item::Struct(s) => &s.ident,
        syn::Item::Enum(e) => &e.ident,
        syn::Item::Union(u) => &u.ident,
        syn::Item::Trait(t) => &t.ident,
        syn::Item::Type(t) => &t.ident,
        _ => return None,
    };
    Some(ident.to_string())
}

/// 아이템의 속성 — `use`·`extern crate`까지 본다([`crate::harvest::attrs_of`]는 정점이 되는 아이템만 안다).
fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Use(u) => &u.attrs,
        syn::Item::ExternCrate(x) => &x.attrs,
        other => crate::harvest::attrs_of(other),
    }
}

/// `#[cfg]`가 붙은 선언이 있는 빌드.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Present {
    Always,
    Never,
    Sometimes,
}

/// 조건 `cfg`의 선언이 팩트 `facts`의 빌드에 있는가 — 조건이 없으면 늘 있고, 팩트로 증명하지 못한 조건
/// (feature·플랫폼)은 일부 빌드에만 있다.
fn present(cfg: Option<&str>, facts: &cfgeval::Facts) -> Present {
    match cfgeval::eval_opt(cfg, facts) {
        Some(true) => Present::Always,
        Some(false) => Present::Never,
        None => Present::Sometimes,
    }
}

/// 테스트 빌드인가만 아는 팩트 — 그 밖의 조건은 미지다.
fn build_facts(tests: bool) -> cfgeval::Facts {
    let mut facts = cfgeval::Facts::default();
    facts.flags.insert("test".to_string(), tests);
    facts
}

/// 함수 시그니처의 매개변수가 묶는 이름들.
fn signature_values(sig: &syn::Signature) -> BTreeSet<String> {
    let mut values = BTreeSet::new();
    for input in &sig.inputs {
        if let syn::FnArg::Typed(typed) = input {
            pat_idents(&typed.pat, &mut values);
        }
    }
    values
}

/// 조건식을 `&&` 사슬의 피연산자로 나눈다(왼쪽부터). `let` 패턴은 사슬의 최상위에만 올 수 있다.
fn chain_operands(cond: &Expr) -> Vec<&Expr> {
    let mut operands = Vec::new();
    let mut cur = cond;
    while let Expr::Binary(b) = cur {
        if !matches!(b.op, syn::BinOp::And(_)) {
            break;
        }
        operands.push(&*b.right);
        cur = &b.left;
    }
    operands.push(cur);
    operands.reverse();
    operands
}

/// 패턴이 묶는 이름들.
fn pat_idents(pat: &syn::Pat, out: &mut BTreeSet<String>) {
    struct Names<'o>(&'o mut BTreeSet<String>);
    impl<'ast> Visit<'ast> for Names<'_> {
        fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
            self.0.insert(i.ident.to_string());
            syn::visit::visit_pat_ident(self, i);
        }
    }
    Names(out).visit_pat(pat);
}

/// `use` 트리에서 모은 sqlx·diesel 바인딩 집합이다.
#[derive(Default)]
struct UseBindings {
    /// `use sqlx::x`·`use diesel::x`의 바인딩 → (크레이트, 원래 이름).
    /// `as` 별칭은 키가 별칭이고 값은 원래 이름이다 — 매크로·함수 규칙은
    /// 원래 이름으로 찾아야 `use sqlx::query as q`도 query의 규칙을 따른다.
    db_imports: BTreeMap<String, (&'static str, String)>,
    /// `use sqlx as db` 같은 크레이트 별칭 → 크레이트 이름.
    /// 한정 경로의 첫 세그먼트를 정규화할 때만 쓰고, 별칭 자체를
    /// 매크로·함수 이름으로 풀지는 않는다.
    crate_aliases: BTreeMap<String, &'static str>,
    sqlx_glob: bool,   // `use sqlx::...::*`
    diesel_glob: bool, // `use diesel::...::*`
    /// sqlx·diesel이 아닌 경로에서 들여온 이름 — 이 스코프에서는 그 이름이 SQL API가 아니다. 기록하지
    /// 않으면 블록의 `use crate::other::query;`를 지나쳐 바깥 `use sqlx::query;`로 풀린다. 어느
    /// 이름공간(함수·매크로)에 묶였는지는 구문만으로 알 수 없어 둘 다 가린다 — 가려진 호출의
    /// 리터럴은 맥락 없는 문자열로 문장 게이트를 거쳐 여전히 읽힌다.
    other_imports: BTreeSet<String>,
}

/// 한 파일의 사실을 모은다. 모듈·블록에 들어설 때마다 그 스코프의 `use`와 지역
/// 정의를 먼저 모아(뒤에 적힌 `use`도 앞의 사용처에 보인다) 이름을 그 스코프에서 푼다.
fn scan_file(scan: &mut SchemaScan, file: &Path, src: &str, ast: &syn::File, roots: RootNames<'_>) {
    let mut ctx = FileCtx {
        scan,
        lines: LineIndex::new(src),
        file,
        roots,
        tests: usize::from(test_only(&ast.attrs)),
        scopes: vec![Scope::of_items(&ast.items)],
        open: BTreeMap::new(),
        open_macros: BTreeMap::new(),
    };
    ctx.visit_file(ast);
}

/// 파일 원문과 줄 시작 바이트 오프셋 색인이다. 사실마다 `str::lines().nth()`로 파일
/// 앞에서부터 줄을 세면 파일 하나가 O(리터럴 × 줄)이 된다 — 문서 주석·문자열이 수만
/// 개인 생성 파일에서 제곱으로 커진다. 파일마다 한 번 만들어 줄을 바로 찾는다.
struct LineIndex<'a> {
    src: &'a str,
    /// 줄마다 시작 바이트 — 0과 모든 `\n` 바로 다음 자리다.
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    /// 원문을 한 번 훑어 줄 시작을 모은다 — proc-macro2처럼 `\n`만 줄 경계로 본다.
    fn new(src: &'a str) -> LineIndex<'a> {
        let mut starts = vec![0];
        starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
        LineIndex { src, starts }
    }

    /// 1 기반 줄의 본문 — `str::lines().nth(line - 1)`과 같은 규칙이다. 줄 끝 `\n`과
    /// 그 바로 앞 `\r`을 떼고, 개행 없는 마지막 줄의 `\r`은 남기며, 마지막 개행 뒤의
    /// 빈 꼬리는 줄이 아니다.
    fn line(&self, line: usize) -> Option<&'a str> {
        let start = *self.starts.get(line.checked_sub(1)?)?;
        match self.starts.get(line) {
            Some(&next) => {
                let text = &self.src[start..next - 1];
                Some(text.strip_suffix('\r').unwrap_or(text))
            }
            None => (start < self.src.len()).then(|| &self.src[start..]),
        }
    }

    /// proc-macro2 위치(1 기반 줄, 줄 시작부터의 문자 수)의 원문 바이트 오프셋이다 —
    /// 열은 문자 수라 그만큼의 문자를 바이트로 센다. 없는 줄은 원문 끝이다.
    fn offset(&self, line: usize, column: usize) -> usize {
        let start = line
            .checked_sub(1)
            .and_then(|i| self.starts.get(i))
            .copied()
            .unwrap_or(self.src.len());
        start
            + self.src[start..]
                .chars()
                .take(column)
                .map(char::len_utf8)
                .sum::<usize>()
    }
}

/// 파일 단위 스캔 문맥 — 스코프별 sqlx·diesel 바인딩과 누적 상태.
struct FileCtx<'a> {
    scan: &'a mut SchemaScan,
    lines: LineIndex<'a>,
    file: &'a Path,
    /// 이 파일을 실을 수 있는 크레이트 루트들 — 앞 `::`가 붙은 경로의 첫 이름을 읽는 데 쓴다.
    roots: RootNames<'a>,
    /// 지금 자리를 감싸는 테스트 전용 아이템(`#[cfg(test)]`·`#[test]`)의 수 — 0이 아니면 테스트 빌드의 코드로,
    /// 아니면 테스트가 아닌 빌드의 코드로 읽는다. `#[cfg(test)] mod sqlx { .. }`는 테스트 코드의 `sqlx`만 가린다.
    tests: usize,
    /// 안쪽이 뒤인 스코프 스택 — 맨 앞은 파일의 루트 모듈이다.
    scopes: Vec<Scope>,
    /// `+`로 이어 붙는 문자열 리터럴(시작 바이트) → 열린 경계.
    open: BTreeMap<usize, Open>,
    /// `+`로 이어 붙는 문자열 매크로(`concat!`·`format!`, 경로 시작 바이트) → 열린 경계. 매크로를
    /// 접은 결과도 리터럴처럼 바깥 값과 맞닿는다 — `concat!("… FROM logs_", "day").to_owned() + t`의
    /// `logs_day`는 완성된 이름이 아니다.
    open_macros: BTreeMap<usize, Open>,
}

impl<'ast> Visit<'ast> for FileCtx<'ast> {
    fn visit_attribute(&mut self, node: &'ast syn::Attribute) {
        // 문서 주석은 산문이다 — SQL 예문이 있어도 실행되는 SQL이 아니다.
        if node.path().is_ident("doc") {
            return;
        }
        syn::visit::visit_attribute(self, node);
    }

    fn visit_item(&mut self, node: &'ast syn::Item) {
        let tests = usize::from(test_only(item_attrs(node)));
        self.tests += tests;
        syn::visit::visit_item(self, node);
        self.tests -= tests;
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        match &node.content {
            Some((_, items)) => {
                self.scopes.push(Scope::of_items(items));
                syn::visit::visit_item_mod(self, node);
                self.scopes.pop();
            }
            None => syn::visit::visit_item_mod(self, node),
        }
    }

    fn visit_block(&mut self, node: &'ast syn::Block) {
        self.scopes.push(Scope::of_block(node));
        syn::visit::visit_block(self, node);
        self.scopes.pop();
    }

    fn visit_local(&mut self, node: &'ast syn::Local) {
        // 초기식은 이 `let`이 묶기 전의 이름으로 읽는다(`let query = query("…");`의 호출은 바깥
        // `query`다). 이름은 그 뒤 문장부터 보인다.
        syn::visit::visit_local(self, node);
        if let Some(scope) = self.scopes.last_mut() {
            pat_idents(&node.pat, &mut scope.values);
        }
    }

    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        self.scopes.push(Scope::of_signature(&node.sig));
        syn::visit::visit_item_fn(self, node);
        self.scopes.pop();
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        let tests = usize::from(test_only(&node.attrs));
        self.tests += tests;
        self.scopes.push(Scope::of_signature(&node.sig));
        syn::visit::visit_impl_item_fn(self, node);
        self.scopes.pop();
        self.tests -= tests;
    }

    fn visit_trait_item_fn(&mut self, node: &'ast syn::TraitItemFn) {
        self.scopes.push(Scope::of_signature(&node.sig));
        syn::visit::visit_trait_item_fn(self, node);
        self.scopes.pop();
    }

    fn visit_expr_closure(&mut self, node: &'ast syn::ExprClosure) {
        let mut values = BTreeSet::new();
        for input in &node.inputs {
            pat_idents(input, &mut values);
        }
        self.scopes.push(Scope::of_values(values));
        syn::visit::visit_expr_closure(self, node);
        self.scopes.pop();
    }

    fn visit_arm(&mut self, node: &'ast syn::Arm) {
        let mut values = BTreeSet::new();
        pat_idents(&node.pat, &mut values);
        self.scopes.push(Scope::of_values(values));
        syn::visit::visit_arm(self, node);
        self.scopes.pop();
    }

    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        // 반복 대상 식은 패턴이 묶기 전이다.
        self.visit_expr(&node.expr);
        let mut values = BTreeSet::new();
        pat_idents(&node.pat, &mut values);
        self.scopes.push(Scope::of_values(values));
        self.visit_block(&node.body);
        self.scopes.pop();
    }

    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        // `if let PAT = e { .. }` — 패턴 이름은 then 블록에서만 보인다(else에서는 안 보인다).
        self.visit_condition(&node.cond);
        self.visit_block(&node.then_branch);
        self.scopes.pop();
        if let Some((_, otherwise)) = &node.else_branch {
            self.visit_expr(otherwise);
        }
    }

    fn visit_expr_while(&mut self, node: &'ast syn::ExprWhile) {
        self.visit_condition(&node.cond);
        self.visit_block(&node.body);
        self.scopes.pop();
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        // `"… FROM logs_".to_owned() + t` — 왼쪽 끝 리터럴은 뒤가, 오른쪽 첫 리터럴은
        // 앞이 다른 값과 이어진다. `+=`의 오른쪽은 앞만 이어진다.
        let (add, assign) = match node.op {
            syn::BinOp::Add(_) => (true, false),
            syn::BinOp::AddAssign(_) => (true, true),
            _ => (false, false),
        };
        if add {
            if !assign {
                match edge_text(&node.left, true) {
                    Some(Edge::Literal(l)) => {
                        self.open
                            .entry(l.span().byte_range().start)
                            .or_default()
                            .end = true;
                    }
                    Some(Edge::Macro(m)) => {
                        self.open_macros.entry(macro_key(m)).or_default().end = true;
                    }
                    None => {}
                }
            }
            match edge_text(&node.right, false) {
                Some(Edge::Literal(r)) => {
                    self.open
                        .entry(r.span().byte_range().start)
                        .or_default()
                        .start = true;
                }
                Some(Edge::Macro(m)) => {
                    self.open_macros.entry(macro_key(m)).or_default().start = true;
                }
                None => {}
            }
        }
        syn::visit::visit_expr_binary(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        self.scan_macro(node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        self.scan_sql_call(node);
        syn::visit::visit_expr_call(self, node);
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        self.scan_diesel_path(&node.path);
        syn::visit::visit_expr_path(self, node);
    }

    fn visit_type_path(&mut self, node: &'ast syn::TypePath) {
        // diesel의 생성 타입 경로(`Select<users::table>` 안의 users::table)도
        // 같은 DSL 모양이다 — 식 위치와 같은 규칙으로 읽는다.
        self.scan_diesel_path(&node.path);
        syn::visit::visit_type_path(self, node);
    }

    fn visit_item_struct(&mut self, node: &'ast syn::ItemStruct) {
        self.scan_model_struct(node);
        syn::visit::visit_item_struct(self, node);
    }

    fn visit_lit_str(&mut self, node: &'ast LitStr) {
        // 맥락 없는 리터럴은 산문 오탐을 막는 문장 게이트를 적용한다 — 위치는 게이트를
        // 통과한 뒤에만 구한다.
        let (lines, file, span) = (&self.lines, self.file, node.span());
        let open = self
            .open
            .get(&span.byte_range().start)
            .copied()
            .unwrap_or_default();
        self.scan
            .push_sql_literal(&node.value(), false, open, |scan| {
                scan.locate(lines, span, file)
            });
        syn::visit::visit_lit_str(self, node);
    }
}

/// `+` 사슬의 끝에 놓인 문자열 조각 — 리터럴이거나 문자열을 만드는 매크로 호출이다.
enum Edge<'e> {
    Literal(&'e LitStr),
    Macro(&'e syn::Macro),
}

/// 매크로 호출을 가리키는 키 — 경로의 시작 바이트.
fn macro_key(m: &syn::Macro) -> usize {
    m.path.span().byte_range().start
}

/// 식의 맨 끝(`rightmost`) 또는 맨 앞에 놓인 문자열 조각 — `+` 사슬과 문자열을
/// 그대로 넘기는 호출(`.to_owned()`·`.to_string()`·`String::from(..)`)을 벗긴다.
fn edge_text(e: &Expr, rightmost: bool) -> Option<Edge<'_>> {
    match e {
        Expr::Lit(l) => match &l.lit {
            syn::Lit::Str(s) => Some(Edge::Literal(s)),
            _ => None,
        },
        Expr::Macro(m) => Some(Edge::Macro(&m.mac)),
        Expr::Binary(b) if matches!(b.op, syn::BinOp::Add(_)) => {
            edge_text(if rightmost { &b.right } else { &b.left }, rightmost)
        }
        Expr::MethodCall(m)
            if matches!(
                m.method.to_string().as_str(),
                "to_owned" | "to_string" | "into" | "clone" | "as_str"
            ) =>
        {
            edge_text(&m.receiver, rightmost)
        }
        Expr::Call(c) if c.args.len() == 1 => match &*c.func {
            Expr::Path(p)
                if p.path.segments.len() == 2
                    && p.path.segments[0].ident == "String"
                    && p.path.segments[1].ident == "from" =>
            {
                edge_text(&c.args[0], rightmost)
            }
            _ => None,
        },
        Expr::Reference(r) => edge_text(&r.expr, rightmost),
        Expr::Paren(p) => edge_text(&p.expr, rightmost),
        Expr::Group(g) => edge_text(&g.expr, rightmost),
        _ => None,
    }
}

/// `use` 트리를 걸어 sqlx·diesel에서 온 이름 바인딩을 모은다.
/// 첫 세그먼트가 sqlx/diesel일 때만 기록한다 — 이름 충돌 판별에 크레이트
/// 출처가 필요해서다. `use sqlx::prelude::*` 같은 중첩 글롭도 첫 세그먼트로
/// 귀속된다. `use sqlx as db` 같은 최상위 별칭은 크레이트 별칭으로 모은다.
fn collect_use(tree: &syn::UseTree, prefix: &mut Vec<String>, binds: &mut UseBindings) {
    let krate = db_crate(prefix.first().map(String::as_str));
    match tree {
        syn::UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            collect_use(&p.tree, prefix, binds);
            prefix.pop();
        }
        syn::UseTree::Name(n) => {
            let name = n.ident.to_string();
            if let Some(k) = krate {
                binds.db_imports.insert(name.clone(), (k, name));
            } else if let (Some(k), true) = (db_crate(Some(name.as_str())), prefix.is_empty()) {
                // `use sqlx;` — 크레이트 이름을 그 이름 그대로 들인다. 다른 경로의 임포트로 적으면 뒤따르는
                // `sqlx::query(..)`의 `sqlx`가 가려진 이름이 되어 SQL 호출이 사라진다.
                binds.crate_aliases.insert(name, k);
            } else if name == "self" {
                // `use a::query::{self};`는 앞 세그먼트 이름을 묶는다.
                binds.other_imports.extend(prefix.last().cloned());
            } else if prefix.len() != 1 || prefix[0] != "self" {
                // `use self::query;`는 이 모듈의 같은 이름을 다시 들인다 — 가리지 않고 모듈 스코프에서 찾게 둔다.
                binds.other_imports.insert(name);
            }
        }
        syn::UseTree::Rename(r) => {
            let bound = r.rename.to_string();
            if prefix.is_empty() {
                // `use sqlx as db` — 첫 세그먼트 자체가 별칭이 된다.
                match db_crate(Some(r.ident.to_string().as_str())) {
                    Some(k) => {
                        binds.crate_aliases.insert(bound, k);
                    }
                    None if bound != "_" => {
                        binds.other_imports.insert(bound);
                    }
                    None => {}
                }
            } else if let Some(k) = krate {
                binds.db_imports.insert(bound, (k, r.ident.to_string()));
            } else if bound != "_" {
                binds.other_imports.insert(bound);
            }
        }
        syn::UseTree::Glob(_) => match krate {
            Some("sqlx") => binds.sqlx_glob = true,
            Some("diesel") => binds.diesel_glob = true,
            _ => {}
        },
        syn::UseTree::Group(g) => {
            for t in &g.items {
                collect_use(t, prefix, binds);
            }
        }
    }
}

/// use 첫 세그먼트를 크레이트 이름으로 정규화한다 — sqlx·diesel만 안다.
fn db_crate(first: Option<&str>) -> Option<&'static str> {
    match first {
        Some("sqlx") => Some("sqlx"),
        Some("diesel") => Some("diesel"),
        _ => None,
    }
}

/// 비한정 이름을 바인딩으로 푼다 — 명시적 임포트가 먼저고, 없으면 글롭이다.
fn resolve_use_name(
    name: &str,
    binds: &UseBindings,
    macro_position: bool,
) -> Option<(&'static str, String)> {
    match binds.db_imports.get(name) {
        Some((k, orig)) => Some((*k, orig.clone())),
        None => resolve_use_glob(name, binds, macro_position),
    }
}

/// 비한정 이름을 글롭 임포트로 푼다 — `macro_position`이면 매크로 표, 아니면 함수 표로
/// 글롭 근거를 가른다. 글롭은 그 크레이트가 실제로 가진 이름일 때만 근거가 된다.
fn resolve_use_glob(
    name: &str,
    binds: &UseBindings,
    macro_position: bool,
) -> Option<(&'static str, String)> {
    if binds.sqlx_glob {
        let known = if macro_position {
            sqlx_macro_arg(name).is_some() || sqlx_file_macro_arg(name).is_some()
        } else {
            SQLX_SQL_FNS.contains(&name)
        };
        if known {
            return Some(("sqlx", name.to_string()));
        }
    }
    if binds.diesel_glob {
        let known = if macro_position {
            name == "table"
        } else {
            DIESEL_SQL_FNS.contains(&name)
        };
        if known {
            return Some(("diesel", name.to_string()));
        }
    }
    None
}

/// 비한정 이름을 스코프 스택에서 푼다 — 안쪽 블록부터 감싸는 모듈까지만 본다. 답은 (크레이트, 원래 이름,
/// 확실한가)다.
///
/// 명시적 `use`가 먼저고, 그 스코프가 같은 이름을 직접 정의했거나(지역 fn·변수·`macro_rules!`) 다른 경로에서
/// 들여왔으면 글롭과 바깥 스코프의 임포트는 가려진다. `tests`는 테스트 빌드의 코드에서 읽는가다 —
/// `#[cfg]`가 붙은 선언은 그 빌드에 있을 때만 이름을 묶는다([`Scope::layers`]).
///
/// 확실하지 않은 답은 빌드에 따라 SQL 크레이트의 것이기도 하고 아니기도 한 이름이다: 일부 빌드에만 있는 선언
/// (`#[cfg(feature = "mock")] fn query(..)`)이 가렸거나, 2015 판에서 `use sqlx::..`의 `sqlx`를 크레이트 루트가
/// 일부 빌드에서만 다른 것으로 묶었다([`RootNames::absolute`]). SQL API가 아니라고 버리면 실제 빌드의 SQL 호출이
/// 사실도 한계도 없이 사라지고, 맞다고 읽으면 평범한 함수에 넘긴 문자열이 테이블이 된다.
fn resolve_scoped(
    scopes: &[Scope],
    name: &str,
    macro_position: bool,
    tests: bool,
    roots: &RootNames<'_>,
) -> Option<(&'static str, String, bool)> {
    let mut answers = Answers::default();
    // 이 빌드에 없는 선언이 SQL 크레이트에서 들인 같은 이름 — 다른 답이 하나도 없을 때만 쓴다.
    let mut absent = None;
    // 함수 아이템 경계를 넘으면 바깥의 지역 값은 보이지 않는다 — `use`와 fn 아이템만 보인다.
    let mut values_visible = true;
    for scope in scopes.iter().rev() {
        // 지역 값(매개변수·지나온 `let`)은 같은 스코프의 `use`보다 먼저다 — 매크로 이름공간은 가리지 않는다.
        if !macro_position && values_visible && scope.values.contains(name) {
            answers.other = true;
            break;
        }
        values_visible &= !scope.fn_boundary;
        // 이 스코프가 모든 빌드에서 그 이름을 묶었는가 — 그러면 글롭과 바깥 스코프는 보이지 않는다.
        let mut closed = false;
        let mut conditions = Vec::new();
        for (present, cfg, items) in scope.layers(tests) {
            let Some(bound) = items.explicit(name, macro_position) else {
                continue;
            };
            match present {
                Present::Never => absent = absent.or(bound),
                Present::Always => {
                    answers.add(bound, tests, roots);
                    closed = true;
                }
                Present::Sometimes => {
                    answers.add(bound, tests, roots);
                    conditions.extend(cfg);
                }
            }
        }
        closed |= cfgeval::exhaustive(conditions, &[("test", tests)]);
        if closed {
            break;
        }
        for (present, _, items) in scope.layers(tests) {
            let Some(hit) = resolve_use_glob(name, &items.binds, macro_position) else {
                continue;
            };
            match present {
                Present::Never => absent = absent.or(Some(hit)),
                // 글롭의 크레이트 이름이 SQL 크레이트가 아니면(2015 판 루트의 `mod sqlx`) 그 글롭은 근거가
                // 아니다 — 이름을 가리지도 않는다.
                Present::Always | Present::Sometimes => {
                    closed |= answers.add_glob(hit, tests, roots) && present == Present::Always;
                }
            }
        }
        if closed || scope.module {
            break;
        }
    }
    match (answers.sql, answers.unsure, answers.other) {
        (Some((krate, orig)), None, false) => Some((krate, orig, true)),
        (Some((krate, orig)), _, _) | (None, Some((krate, orig)), _) => Some((krate, orig, false)),
        (None, None, true) => None,
        (None, None, false) => absent.map(|(krate, orig)| (krate, orig, false)),
    }
}

/// [`resolve_scoped`]가 스코프의 층들에서 모은 답.
#[derive(Default)]
struct Answers {
    /// SQL 크레이트의 아이템이라는 답.
    sql: Option<(&'static str, String)>,
    /// 빌드나 크레이트 루트에 따라 SQL 크레이트의 아이템이라는 답.
    unsure: Option<(&'static str, String)>,
    /// SQL API가 아니라는 답이 있었다.
    other: bool,
}

impl Answers {
    /// 층 하나가 직접 묶은 이름의 답을 더한다([`Items::explicit`]).
    fn add(&mut self, bound: Option<(&'static str, String)>, tests: bool, roots: &RootNames<'_>) {
        match bound {
            Some(hit) => self.other |= !self.add_glob(hit, tests, roots),
            None => self.other = true,
        }
    }

    /// SQL 크레이트 `krate`에서 들였다고 적힌 이름의 답을 더한다 — 그 `use` 경로의 `krate`가 이 빌드에서 외부
    /// 크레이트가 아니면(2015 판의 `use` 경로는 크레이트 루트부터 읽는다) 더하지 않고 false다.
    fn add_glob(
        &mut self,
        hit: (&'static str, String),
        tests: bool,
        roots: &RootNames<'_>,
    ) -> bool {
        let slot = match roots.absolute(hit.0, tests) {
            Named::Crate(named) if named == hit.0 => &mut self.sql,
            Named::Maybe(_) => &mut self.unsure,
            _ => return false,
        };
        slot.get_or_insert(hit);
        true
    }
}

/// 테스트 빌드에만 있는 아이템인가 — `#[test]`·`#[bench]`이거나 `#[cfg]`가 테스트 없이는 성립하지 않는다.
fn test_only(attrs: &[syn::Attribute]) -> bool {
    crate::harvest::is_test_entry(attrs)
        || present(
            crate::modtree::cfg_of(attrs).as_deref(),
            &build_facts(false),
        ) == Present::Never
}

/// 한정 경로의 첫 세그먼트를 크레이트 이름으로 정규화한다 —
/// `use sqlx as db` 별칭만 바꾸고 나머지는 그대로 둔다.
fn crate_name<'a>(seg: &'a str, binds: &UseBindings) -> &'a str {
    binds.crate_aliases.get(seg).copied().unwrap_or(seg)
}

/// 경로의 첫 이름이 가리키는 것.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Named<'s> {
    /// 늘 이 이름의 크레이트다.
    Crate(&'s str),
    /// 빌드나 크레이트 루트에 따라 이 SQL 크레이트이기도 하고 다른 것이기도 하다.
    Maybe(&'static str),
    /// 크레이트가 아닌 다른 것(지역 모듈, 다른 경로의 별칭)이다.
    Other,
}

/// 갈린 답들을 하나로 모은다 — 모두 같으면 그 답이고, 갈렸는데 SQL 크레이트일 수 있으면 [`Named::Maybe`]다.
fn blend<'s>(answers: &BTreeSet<Named<'s>>) -> Named<'s> {
    if let (Some(only), 1) = (answers.first(), answers.len()) {
        return *only;
    }
    answers
        .iter()
        .find_map(|answer| match answer {
            Named::Crate(krate) => db_crate(Some(krate)),
            Named::Maybe(krate) => Some(*krate),
            Named::Other => None,
        })
        .map_or(Named::Other, Named::Maybe)
}

/// [`crate_name`]의 스코프판 — 감싸는 모듈까지의 크레이트 별칭을 본다. 그 이름을 더 안쪽 스코프가 다른 경로에서
/// 들였거나(`use crate::other as sql;`) 직접 정의했으면(`mod sql { .. }`) 크레이트가 아니다.
///
/// 별칭 표만 보면 `use sqlx as sql;` 아래 `{ use crate::other as sql; sql::query("from ghost"); }`의 `sql`이
/// 안쪽 임포트를 지나쳐 바깥 별칭으로 풀려, 평범한 함수에 넘긴 문자열이 확인된 SQL 인자로 읽혔다. 비한정 이름의
/// [`resolve_scoped`]와 같은 규칙이다 — `#[cfg]`가 붙은 선언은 `tests` 빌드에 있을 때만 이름을 묶고, 일부
/// 빌드에만 있는 선언이 가린 이름은 나머지 빌드의 답과 섞어 [`Named::Maybe`]가 된다. 별칭이 가리키는 크레이트
/// 이름(`use sqlx as db;`의 `sqlx`)은 2015 판에서 크레이트 루트의 이름이다([`RootNames::absolute`]).
///
/// 앞 `::`가 붙은 경로는 이 스코프들에서 읽지 않는다([`FileCtx::crate_of`]).
fn crate_name_scoped<'a>(
    seg: &'a str,
    scopes: &[Scope],
    tests: bool,
    roots: &RootNames<'_>,
) -> Named<'a> {
    let mut answers = BTreeSet::new();
    // 이 빌드에 없는 선언이 그 이름으로 들인 SQL 크레이트 — 다른 답이 하나도 없을 때만 쓴다.
    let mut absent = None;
    for scope in scopes.iter().rev() {
        let mut conditions = Vec::new();
        for (present, cfg, items) in scope.layers(tests) {
            let alias = items.binds.crate_aliases.get(seg).copied();
            let bound = alias.is_some()
                || items.binds.other_imports.contains(seg)
                || items.local_types.contains(seg);
            if !bound {
                continue;
            }
            if present == Present::Never {
                absent = absent.or(alias);
                continue;
            }
            answers.insert(alias.map_or(Named::Other, |krate| roots.absolute(krate, tests)));
            if present == Present::Always {
                return blend(&answers);
            }
            conditions.extend(cfg);
        }
        if cfgeval::exhaustive(conditions, &[("test", tests)]) {
            return blend(&answers);
        }
        if scope.module {
            break;
        }
    }
    match absent {
        Some(krate) if answers.is_empty() && db_crate(Some(seg)).is_none() => Named::Maybe(krate),
        _ => {
            answers.insert(Named::Crate(seg));
            blend(&answers)
        }
    }
}

/// 2015 판 크레이트 루트 하나가 묶은 이름 — 그 판에서 앞 `::`가 붙은 경로와 `use` 경로의 첫 이름은 여기서 찾는다.
struct LegacyRoot {
    /// 루트의 선언이 이름마다 묶은 것 — 선언마다 하나다. `#[cfg]`로 갈린 선언이 같은 이름을 여러 번 묶는다.
    names: BTreeMap<String, Vec<RootBinding>>,
}

/// 루트의 선언 하나가 이름 하나에 묶은 것.
struct RootBinding {
    /// 선언의 `#[cfg]` 조건.
    cfg: Option<String>,
    bound: Bound,
}

/// 루트의 선언이 이름에 묶은 것의 종류.
#[derive(Clone, Copy)]
enum Bound {
    /// 외부 SQL 크레이트(`extern crate sqlx;`·`extern crate sqlx as db;`).
    Crate(&'static str),
    /// 루트의 이름 `sqlx`·`diesel`의 별칭(`use sqlx as db;`) — 루트가 그 이름을 무엇으로 묶었는지를 따른다.
    Alias(&'static str),
    /// 그 밖의 것(지역 모듈·타입, 다른 경로의 `use`, 다른 크레이트).
    Other,
}

impl LegacyRoot {
    fn of(ast: &syn::File) -> LegacyRoot {
        let mut names: BTreeMap<String, Vec<RootBinding>> = BTreeMap::new();
        for item in &ast.items {
            let cfg = crate::modtree::cfg_of(item_attrs(item));
            let mut bind = |name: String, bound: Bound| {
                names.entry(name).or_default().push(RootBinding {
                    cfg: cfg.clone(),
                    bound,
                });
            };
            match item {
                syn::Item::ExternCrate(x) => {
                    let real = db_crate(Some(x.ident.to_string().as_str()));
                    let name = match &x.rename {
                        Some((_, name)) => name.to_string(),
                        None => x.ident.to_string(),
                    };
                    bind(name, real.map_or(Bound::Other, Bound::Crate));
                }
                syn::Item::Use(u) => {
                    let mut binds = UseBindings::default();
                    collect_use(&u.tree, &mut Vec::new(), &mut binds);
                    for (name, krate) in binds.crate_aliases {
                        // `use sqlx;`는 루트의 그 이름을 다시 들일 뿐이다 — 새로 묶는 것이 없다.
                        if name != krate {
                            bind(name, Bound::Alias(krate));
                        }
                    }
                    for name in binds.other_imports {
                        bind(name, Bound::Other);
                    }
                }
                other => {
                    if let Some(name) = type_item_name(other) {
                        bind(name, Bound::Other);
                    }
                }
            }
        }
        LegacyRoot { names }
    }

    /// 루트에서 읽은 이름 `seg`가 가리키는 것 — `tests`면 테스트 빌드, 아니면 테스트가 아닌 빌드에서다.
    ///
    /// 선언의 `#[cfg]`를 그 빌드에서 본다. 어느 빌드에도 없는 선언(`#[cfg(any())] mod sqlx {}`)과 그 빌드에 없는
    /// 선언(테스트가 아닌 빌드의 `#[cfg(test)] mod sqlx {}`)은 이름을 묶지 않는다 — 묶었다고 보면 진짜 sqlx를
    /// 부르는 `::sqlx::query(..)`와 `use sqlx::query;`가 없는 모듈의 것으로 읽혀 SQL 호출이 사라진다. 일부
    /// 빌드에만 있는 선언(`#[cfg(feature = "mock")] mod sqlx { .. }`)은 그 빌드에서만 묶는다: 선언들이 모든 빌드를
    /// 덮지 못하면 남은 빌드에서는 그 이름의 외부 크레이트고, 빌드마다 답이 갈리면 [`Named::Maybe`]다.
    ///
    /// `follow`는 별칭(`use sqlx as db;`)이 가리키는 루트 이름을 다시 읽는가다 — 서로를 가리키는 별칭
    /// (`use sqlx as diesel; use diesel as sqlx;`)에서 멈추도록 한 번만 따라간다.
    fn named<'s>(&self, seg: &'s str, tests: bool, follow: bool) -> Named<'s> {
        let Some(bindings) = self.names.get(seg) else {
            return Named::Crate(seg);
        };
        let facts = build_facts(tests);
        let mut answers = BTreeSet::new();
        let mut conditions: Vec<&str> = Vec::new();
        let mut always = false;
        for binding in bindings {
            match present(binding.cfg.as_deref(), &facts) {
                Present::Never => continue,
                Present::Always => always = true,
                Present::Sometimes => conditions.extend(binding.cfg.as_deref()),
            }
            answers.insert(match binding.bound {
                Bound::Crate(krate) => Named::Crate(krate),
                Bound::Alias(krate) if follow => self.named(krate, tests, false),
                Bound::Alias(_) | Bound::Other => Named::Other,
            });
        }
        // 선언들이 덮지 못한 빌드에서는 그 이름의 외부 크레이트다.
        if !always && !cfgeval::exhaustive(conditions.iter().copied(), &[("test", tests)]) {
            answers.insert(Named::Crate(seg));
        }
        blend(&answers)
    }
}

/// 파일 하나를 실을 수 있는 크레이트 루트들 — 앞 `::`가 붙은 경로(`::sqlx::query`)를 읽는 데 쓴다.
///
/// 2018 판 이후 그 경로의 첫 이름은 스코프의 이름이 아니라 외부 크레이트다 — `use crate::other as sqlx;` 아래의
/// `::sqlx::query("from real")`은 진짜 sqlx를 부른다. 2015 판에서는 크레이트 루트의 이름이다: 루트가 `mod sqlx`를
/// 정의했으면 `::sqlx::query("from ghost")`는 그 지역 함수를 부른다. 판을 가리지 않고 외부 크레이트로 읽으면 2015
/// 판 크레이트의 평범한 함수에 넘긴 문자열이 테이블이 된다.
#[derive(Default)]
struct RootNames<'a> {
    /// 2015 판 타깃의 루트들 — 루트 파일을 읽지 못했으면 None이다.
    legacy: Vec<Option<&'a LegacyRoot>>,
    /// 2018 판 이후의 타깃도 이 파일을 실을 수 있다.
    modern: bool,
}

impl RootNames<'_> {
    /// 앞 `::`가 붙은 경로(2015 판에서는 `use` 경로도)의 첫 이름 `seg`가 가리키는 것 — `tests`면 테스트 빌드의
    /// 코드에서다. 이 파일을 실을 수 있는 루트들의 답이 갈리거나 2015 판 루트를 읽지 못했으면 어느 쪽인지
    /// 모른다 — SQL 크레이트일 수 있는 이름이면 [`Named::Maybe`]로 남겨, 호출 지점이 사실을 확정하지도 조용히
    /// 버리지도 않게 한다.
    fn absolute<'s>(&self, seg: &'s str, tests: bool) -> Named<'s> {
        let mut answers = BTreeSet::new();
        if self.modern || self.legacy.is_empty() {
            answers.insert(Named::Crate(seg));
        }
        for root in &self.legacy {
            answers.insert(match root {
                Some(root) => root.named(seg, tests, true),
                None => db_crate(Some(seg)).map_or(Named::Other, Named::Maybe),
            });
        }
        blend(&answers)
    }
}

/// 타깃 하나의 루트.
struct TargetRoot {
    /// 엔트리 소스 파일(정규 경로).
    src: PathBuf,
    /// 2015 판 타깃인가.
    legacy: bool,
    /// 2015 판 타깃의 루트가 묶은 이름 — 루트 파일을 읽지 못했으면 None이다.
    root: Option<LegacyRoot>,
}

/// 워크스페이스 멤버 패키지(루트 디렉터리)마다의 타깃 루트 — 파일이 어느 판의 어느 루트 아래인지 찾는 색인이다.
struct CrateRoots {
    packages: Vec<(PathBuf, Vec<TargetRoot>)>,
}

impl CrateRoots {
    fn of(meta: &cargo_meta::Metadata, files: &[(PathBuf, String, syn::File)]) -> CrateRoots {
        let mut packages: BTreeMap<PathBuf, Vec<TargetRoot>> = BTreeMap::new();
        for package in meta.packages.iter().filter(|p| p.workspace_member) {
            for target in &package.targets {
                let src = target
                    .src
                    .canonicalize()
                    .unwrap_or_else(|_| target.src.clone());
                let Some(dir) = package_root(&src) else {
                    continue;
                };
                let legacy = target.edition == "2015";
                let root = files
                    .iter()
                    .find(|(file, _, _)| legacy && *file == src)
                    .map(|(_, _, ast)| LegacyRoot::of(ast));
                packages
                    .entry(dir)
                    .or_default()
                    .push(TargetRoot { src, legacy, root });
            }
        }
        CrateRoots {
            packages: packages.into_iter().collect(),
        }
    }

    /// 파일 `file`을 실을 수 있는 루트들. 스키마 스캔은 모듈 트리 없이 파일을 훑으니 어느 타깃의 모듈인지는
    /// 자리로 가늠한다 — 타깃의 엔트리 파일이면 그 타깃이고, 아니면 엔트리가 놓인 디렉터리 아래에 있는 타깃들
    /// (`src/db.rs`는 `src/lib.rs`·`src/main.rs`의 것이지 `tests/it.rs`의 것이 아니다), 그런 타깃이 없으면 가장
    /// 가까운 패키지의 타깃 전부다.
    fn names(&self, file: &Path) -> RootNames<'_> {
        let package = self
            .packages
            .iter()
            .filter(|(dir, _)| file.starts_with(dir))
            .max_by_key(|(dir, _)| dir.components().count());
        let Some((_, targets)) = package else {
            return RootNames::default();
        };
        let own: Vec<&TargetRoot> = targets.iter().filter(|t| t.src == file).collect();
        let near: Vec<&TargetRoot> = targets
            .iter()
            .filter(|t| t.src.parent().is_some_and(|dir| file.starts_with(dir)))
            .collect();
        let chosen = if !own.is_empty() {
            own
        } else if !near.is_empty() {
            near
        } else {
            targets.iter().collect()
        };
        RootNames {
            legacy: chosen
                .iter()
                .filter(|t| t.legacy)
                .map(|t| t.root.as_ref())
                .collect(),
            modern: chosen.iter().any(|t| !t.legacy),
        }
    }
}

impl<'ast> FileCtx<'ast> {
    /// 한정 경로의 첫 세그먼트 `seg`가 가리키는 것 — 앞 `::`가 붙었으면(`absolute`) 크레이트 루트들에서
    /// ([`RootNames::absolute`]), 아니면 지금 스코프에서 읽는다([`crate_name_scoped`]). 앞 `::`가 붙은 이름은
    /// 스코프의 별칭도 풀지 않는다(2018 판 이후 `use sqlx as db;` 아래의 `::db`는 크레이트 `db`다).
    fn crate_of<'s>(&self, seg: &'s str, absolute: bool) -> Named<'s> {
        if absolute {
            self.roots.absolute(seg, self.tests > 0)
        } else {
            crate_name_scoped(seg, &self.scopes, self.tests > 0, &self.roots)
        }
    }

    /// 한두 세그먼트 경로가 가리키는 SQL 크레이트의 아이템 — (크레이트, 원래 이름, 확실한가). 비한정 이름은
    /// 스코프의 바인딩으로, 한정 경로는 첫 세그먼트의 크레이트로 푼다. `macro_position`이면 매크로 이름이다.
    ///
    /// 확실하지 않은 것은 빌드나 크레이트 루트에 따라 SQL 크레이트의 것이기도 하고 아니기도 한 이름이다
    /// (`#[cfg(feature = "mock")] mod sqlx { .. }`를 둔 2015 판 루트의 `::sqlx::query(..)`). SQL API가 아니라고
    /// 버리면 실제 빌드의 SQL 호출이 사실도 한계도 없이 사라지고, 맞다고 읽으면 평범한 함수에 넘긴 문자열이
    /// 테이블이 된다 — 호출 지점이 인자를 동적 사실로 남긴다.
    fn sql_item(
        &self,
        segs: &[String],
        absolute: bool,
        macro_position: bool,
    ) -> Option<(&'static str, String, bool)> {
        match segs {
            [name] => resolve_scoped(
                &self.scopes,
                name,
                macro_position,
                self.tests > 0,
                &self.roots,
            ),
            [krate, name] => {
                let (krate, sure) = match self.crate_of(krate, absolute) {
                    Named::Crate(krate) => (db_crate(Some(krate))?, true),
                    Named::Maybe(krate) => (krate, false),
                    Named::Other => return None,
                };
                Some((krate, name.clone(), sure))
            }
            _ => None,
        }
    }

    /// 문맥 없이도 SQL 문장으로 읽히는 문자열 리터럴인가 — 그런 리터럴은 어느 함수에 넘겼든 리터럴 스캔이
    /// 관계를 읽는다([`FileCtx::visit_lit_str`]).
    fn reads_alone(&self, expr: &Expr) -> bool {
        let Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(lit),
            ..
        }) = expr
        else {
            return false;
        };
        let open = self.open.get(&lit.span().byte_range().start);
        looks_like_sql(&lit.value(), open.is_some_and(|open| open.start))
    }

    /// `if`·`while`의 조건을 읽고, 조건이 묶은 이름의 스코프를 **쌓아 둔 채** 돌아온다 — 호출자가
    /// 본문을 읽은 뒤 내린다.
    ///
    /// let 체인의 패턴은 그 뒤 피연산자에서부터 보인다. 조건 전체를 먼저 읽고 이름을 나중에 묶으면
    /// `if let Some(query) = handler && { query("…"); true }`의 `query`가 바깥 `use sqlx::query`로
    /// 읽혀, 콜백에 넘긴 문자열이 테이블이 된다. 초기식은 그 패턴이 묶기 전의 이름으로 읽는다.
    fn visit_condition(&mut self, cond: &'ast Expr) {
        self.scopes.push(Scope::of_values(BTreeSet::new()));
        for operand in chain_operands(cond) {
            match operand {
                Expr::Let(l) => {
                    self.visit_expr(&l.expr);
                    self.visit_pat(&l.pat);
                    if let Some(scope) = self.scopes.last_mut() {
                        pat_idents(&l.pat, &mut scope.values);
                    }
                }
                other => self.visit_expr(other),
            }
        }
    }

    /// `table!`/`diesel::table!` 매크로를 읽는다. 처리한 매크로면 true다.
    fn scan_table_macro(&mut self, m: &syn::Macro) -> bool {
        let segs: Vec<String> = m
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        if segs.is_empty() {
            return false;
        }
        // 비한정 `table!`도 받되 바인딩이 diesel을 가리킬 때만이다 —
        // `use diesel::table`·`use diesel::*`·`use diesel::table as t`
        // 모두 여기로 온다. 출처를 모르는 같은 이름의 매크로는 건드리지
        // 않는다. 글롭은 그 크레이트가 실제로 가진 이름일 때만 근거가 된다 —
        // `use diesel::*`가 sqlx 매크로 이름을 열어주지 않게 한다.
        let sure = match self.sql_item(&segs, m.path.leading_colon.is_some(), true) {
            Some(("diesel", name, sure)) if name == "table" => sure,
            _ => return false,
        };
        if !sure {
            // 어느 빌드에서만 diesel의 `table!`이다 — 관계를 확정하지 않고 선언 원문을 동적 사실로 남긴다.
            match self.scan_locate(m.path.segments.last().unwrap().ident.span()) {
                Some(loc) => self.scan.push_dynamic_str(&m.tokens.to_string(), loc),
                None => self.scan.unlocated += 1,
            }
            return true;
        }
        match parse_table_macro(&m.tokens) {
            Some(TableMacro {
                channel, columns, ..
            }) => {
                let loc = self.scan_locate(m.path.segments.last().unwrap().ident.span());
                // 위치 없는 사실은 조인기가 쓸 수 없다 — 버린 만큼 센다.
                let loc = match loc {
                    Some(l) => l,
                    None => {
                        self.scan.unlocated += 1 + columns.len();
                        return true;
                    }
                };
                self.scan.push(RelationFact {
                    kind: "relation-use",
                    channel: channel.clone(),
                    method: None,
                    dynamic: false,
                    location: loc.clone(),
                    symbol: None,
                });
                for col in columns {
                    match self.scan_locate(col.span) {
                        Some(cloc) => self.scan.push(RelationFact {
                            kind: "relation-use",
                            channel: channel.clone(),
                            method: Some(col.name),
                            dynamic: false,
                            location: cloc,
                            symbol: None,
                        }),
                        None => self.scan.unlocated += 1,
                    }
                }
            }
            None => self.scan.unparsed_table_macros += 1,
        }
        true
    }

    /// 매크로 호출 하나를 읽는다 — `table!`, sqlx 매크로, `concat!`, 그 밖의 매크로.
    fn scan_macro(&mut self, m: &syn::Macro) {
        // 바깥에서 `+`로 이어 붙으면 합친 결과의 처음·끝도 열린 경계다.
        let joined = self
            .open_macros
            .get(&macro_key(m))
            .copied()
            .unwrap_or_default();
        if self.scan_table_macro(m) || self.scan_sqlx_macro(m) || self.scan_concat(m, joined) {
            return;
        }
        // 알려진 매크로가 아니면 토큰 안의 SQL 리터럴만 훑는다 —
        // format!("DELETE FROM {}", t) 같은 템플릿도 관계 참조다.
        // `format!("… FROM prefix_") + t` — 형식 문자열이 결과의 처음과 끝이라 바깥 결합이 그대로 닿는다.
        let outer = if is_format_macro(m) {
            joined
        } else {
            Open::default()
        };
        self.scan_macro_literals(m, outer);
    }

    /// 알려지지 않은 매크로의 토큰 안에서 SQL 리터럴을 찾는다 — format!·const concat 같은 템플릿 속
    /// SQL도 관계 참조다.
    ///
    /// `head`는 첫 인자가 문자열일 때 그 문자열의 열린 경계다 — `format!`의 형식 문자열이 바깥 `+`와
    /// 맞닿은 경우다. 인자 안의 `concat!`은 합친 뒤 읽는다: 조각마다 따로 읽으면
    /// `format!(concat!("… JOIN logs_", "{}"), t)`의 `logs_`가 보간 자리와 떨어져 완성된 이름이 된다.
    ///
    /// 형식 문자열에 들어가는 인자는 제 보간 자리의 앞뒤를 물려받는다([`Self::interpolated_opens`]) —
    /// `format!("{}{}", concat!("… JOIN whole", "_arg"), t)`의 첫 인자는 둘째 보간 자리와 맞닿아 끝이 열려
    /// 있다. 인자를 저마다 닫힌 문자열로 읽으면 실제 이름 `whole_arg2026`의 앞부분이 완성된 이름이 된다.
    ///
    /// 형식 문자열의 처음·끝이 보간 자리면 바깥 결합은 그 자리의 인자에 닿는다 — `format!("{}", "… JOIN part")
    /// + t`의 결과는 인자 그대로라 `part`가 `t`와 한 이름을 이룬다. `head`를 형식 문자열에만 주면 그 인자가 닫힌
    /// 문자열로 읽혀 `part`가 완성된 테이블 이름이 됐다.
    fn scan_macro_literals(&mut self, m: &syn::Macro, head: Open) {
        let args = split_top_level_commas(&m.tokens);
        let opens = self.interpolated_opens(m, &args, head);
        for (at, arg) in args.into_iter().enumerate() {
            match opens.get(at).copied().flatten() {
                // 보간되는 인자 — 그 식 안의 리터럴은 모두 같은 자리로 들어간다.
                Some(open) if open != Open::default() => self.scan_literal_tokens(arg, open, true),
                _ => {
                    let open = if at == 0 { head } else { Open::default() };
                    self.scan_literal_tokens(arg, open, false);
                }
            }
        }
    }

    /// 매크로 인자 하나의 토큰에서 SQL 리터럴을 찾는다. `open`은 맨 위 리터럴의 열린 경계이고, `interpolated`면
    /// 그룹 안의 리터럴에도 같다(어느 리터럴이 그 자리로 가는지 모른다). 보간되는 리터럴은 혼자서도 SQL일 때만
    /// 읽는다 — 열린 시작은 문장 머리 없는 조각도 받는데, 맞닿은 것만으로 산문 인자가 SQL이 되면 안 된다.
    fn scan_literal_tokens(&mut self, stream: TokenStream, open: Open, interpolated: bool) {
        let mut pending = vec![(stream, true)];
        while let Some((stream, top)) = pending.pop() {
            let tokens: Vec<TokenTree> = stream.into_iter().collect();
            let mut i = 0;
            while i < tokens.len() {
                // 인자의 머리인가 — 앞에는 경로 토큰(`std::`)만 있다.
                let leads = top
                    && tokens[..i].iter().all(|t| match t {
                        TokenTree::Ident(_) => true,
                        TokenTree::Punct(p) => p.as_char() == ':',
                        _ => false,
                    });
                let open = if leads || interpolated {
                    open
                } else {
                    Open::default()
                };
                if let Some(inner) = nested_concat(&tokens, i) {
                    let prose = interpolated
                        && self
                            .concat_text(&inner)
                            .is_some_and(|text| !looks_like_sql(&text, false));
                    if prose || self.scan_concat(&inner, open) {
                        i += 3;
                        continue;
                    }
                }
                match &tokens[i] {
                    TokenTree::Group(g) => pending.push((g.stream(), false)),
                    TokenTree::Literal(l) => {
                        if let Ok(lit) =
                            syn::parse2::<LitStr>(TokenStream::from(TokenTree::Literal(l.clone())))
                        {
                            let text = lit.value();
                            if !interpolated || looks_like_sql(&text, false) {
                                // 위치를 못 구한 SQL 리터럴도 push_sql_literal이 센다.
                                let (lines, file, span) = (&self.lines, self.file, lit.span());
                                self.scan.push_sql_literal(&text, false, open, |s| {
                                    s.locate(lines, span, file)
                                });
                            }
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
        }
    }

    /// 조각이 모두 리터럴인 `concat!`의 합친 텍스트.
    fn concat_text(&self, m: &syn::Macro) -> Option<String> {
        let mut text = String::new();
        for part in self.concat_parts(m)? {
            match part {
                ConcatPart::Text(piece, _) => text.push_str(&piece),
                ConcatPart::Hole(_) => return None,
            }
        }
        Some(text)
    }

    /// 인자 하나가 통째로 문자열 리터럴이거나 조각이 모두 리터럴인 `concat!`이면 그 텍스트.
    fn template_text(&self, arg: &TokenStream) -> Option<String> {
        let tokens: Vec<TokenTree> = arg.clone().into_iter().collect();
        if let [TokenTree::Literal(l)] = tokens.as_slice() {
            let lit = syn::parse2::<LitStr>(TokenStream::from(TokenTree::Literal(l.clone())));
            return lit.ok().map(|lit| lit.value());
        }
        let at = tokens.len().checked_sub(3)?;
        if at != 0 && at != 3 {
            return None;
        }
        let inner = nested_concat(&tokens, at)?;
        // `std::concat!(..)`은 앞의 경로까지가 인자 전체여야 한다.
        if at == 3 && inner.path.segments.len() != 2 {
            return None;
        }
        self.concat_text(&inner)
    }

    /// 매크로 인자마다, 형식 문자열에 보간되는 인자면 그 보간 자리의 열린 경계 — 보간되지 않는 인자와 형식
    /// 문자열 자신은 `None`이다.
    ///
    /// 형식 문자열은 통째로 문자열인 첫 인자다(`write!(f, "{}{}", a, b)`는 둘째) — `format!`만이 아니라 같은
    /// 문법을 받는 매크로 모두에 같다. 보간 자리가 글자나 다른 보간 자리와 맞닿으면 그쪽 경계가 열린다. 인자 수가
    /// 보간 자리와 맞지 않거나 형식 문자열을 읽지 못한 `format!`이면 어느 인자가 어디에 닿는지 모르니 모두 연다.
    ///
    /// `outer`는 매크로의 결과가 바깥 값과 맞닿은 경계다 — 형식 문자열의 맨 처음·맨 끝에 놓인 보간 자리가
    /// 물려받는다.
    fn interpolated_opens(
        &self,
        m: &syn::Macro,
        args: &[TokenStream],
        outer: Open,
    ) -> Vec<Option<Open>> {
        let mut opens = vec![None; args.len()];
        let both = Open {
            start: true,
            end: true,
        };
        let template = args
            .iter()
            .enumerate()
            .find_map(|(at, arg)| Some((at, self.template_text(arg)?)));
        let Some((at, text)) = template else {
            if is_format_macro(m) {
                opens.iter_mut().skip(1).for_each(|open| *open = Some(both));
            }
            return opens;
        };
        let slots = template_slots(&text);
        if slots.as_ref().is_some_and(Vec::is_empty) {
            return opens;
        }
        // 형식 문자열 뒤의 인자 — 이름 붙은 것(`name = expr`)과 자리로 세는 것.
        let mut positional = Vec::new();
        let mut named = BTreeMap::new();
        for (index, arg) in args.iter().enumerate().skip(at + 1) {
            match named_argument(arg) {
                Some(name) => {
                    named.insert(name, index);
                }
                None => positional.push(index),
            }
        }
        let needed = slots.as_ref().map(|slots| {
            slots
                .iter()
                .filter_map(|slot| match &slot.arg {
                    SlotArg::Position(n) => Some(n + 1),
                    SlotArg::Name(_) => None,
                })
                .max()
                .unwrap_or(0)
        });
        let Some(slots) = slots.filter(|_| needed == Some(positional.len())) else {
            opens
                .iter_mut()
                .skip(at + 1)
                .for_each(|open| *open = Some(both));
            return opens;
        };
        for slot in slots {
            let index = match &slot.arg {
                SlotArg::Position(n) => positional.get(*n).copied(),
                SlotArg::Name(name) => named.get(name).copied(),
            };
            let Some(index) = index else { continue };
            let open = opens[index].get_or_insert(Open::default());
            open.start |= slot.open.start || (slot.leads && outer.start);
            open.end |= slot.open.end || (slot.trails && outer.end);
        }
        opens
    }

    /// `concat!` 호출인가 — 같은 이름의 `macro_rules!`가 가리면 아니다.
    fn is_concat(&self, m: &syn::Macro) -> bool {
        let segs: Vec<String> = m
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        match segs.as_slice() {
            [name] => name == "concat" && !self.scopes.iter().any(|s| s.defines_macro(name)),
            [krate, name] => (krate == "std" || krate == "core") && name == "concat",
            _ => false,
        }
    }

    /// `concat!`의 인자를 순서대로 편다 — 안쪽 `concat!`은 그 조각들로 바꿔 넣는다. `concat!`이
    /// 아니거나 인자를 식으로 읽지 못하면 None이다.
    ///
    /// rustc는 안쪽 `concat!`을 먼저 펼쳐 한 리터럴로 만든다. 안쪽을 따로 읽으면
    /// `concat!(concat!("… FROM event", "s"), "_2026")`의 `events`가 완성된 이름이 된다.
    fn concat_parts(&self, m: &syn::Macro) -> Option<Vec<ConcatPart>> {
        if !self.is_concat(m) {
            return None;
        }
        let args = m
            .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
            .ok()?;
        let mut parts = Vec::new();
        for arg in &args {
            match (concat_piece(arg), arg) {
                (Some(text), _) => parts.push(ConcatPart::Text(text, arg.span())),
                (None, Expr::Macro(inner)) => match self.concat_parts(&inner.mac) {
                    Some(nested) => parts.extend(nested),
                    None => parts.push(ConcatPart::Hole(Some(inner.mac.clone()))),
                },
                (None, _) => parts.push(ConcatPart::Hole(None)),
            }
        }
        Some(parts)
    }

    /// `concat!`을 합친 뒤 읽는다. 처리한 매크로면 true다.
    ///
    /// 조각마다 따로 읽으면 `concat!("… FROM user", "s_archive")`의 `user`가 테이블이
    /// 된다. 리터럴이 아닌 인자(`env!(..)`, 중첩 매크로)에서 끊고, 끊긴 쪽 경계는 열린
    /// 것으로 표시한다.
    ///
    /// `outer`는 합친 결과가 바깥 값과 맞닿은 경계다 — `+` 사슬이나 감싸는 `format!`에서 온다.
    fn scan_concat(&mut self, m: &syn::Macro, outer: Open) -> bool {
        let Some(parts) = self.concat_parts(m) else {
            return false;
        };
        let mut run = String::new();
        let mut run_span: Option<Span> = None;
        let mut open_start = outer.start;
        for part in parts {
            match part {
                ConcatPart::Text(piece, span) => {
                    run_span.get_or_insert(span);
                    run.push_str(&piece);
                }
                ConcatPart::Hole(inner) => {
                    self.flush_concat(&mut run, &mut run_span, open_start, true);
                    open_start = true;
                    // `concat!`의 비리터럴 인자는 리터럴로 펼쳐지는 매크로다.
                    if let Some(inner) = inner {
                        self.scan_macro(&inner);
                    }
                }
            }
        }
        self.flush_concat(&mut run, &mut run_span, open_start, outer.end);
        true
    }

    /// 합친 리터럴 구간 하나를 낸다.
    fn flush_concat(
        &mut self,
        run: &mut String,
        run_span: &mut Option<Span>,
        open_start: bool,
        open_end: bool,
    ) {
        let text = std::mem::take(run);
        let Some(span) = run_span.take() else {
            return;
        };
        let (lines, file) = (&self.lines, self.file);
        let open = Open {
            start: open_start,
            end: open_end,
        };
        self.scan
            .push_sql_literal(&text, false, open, |scan| scan.locate(lines, span, file));
    }

    /// `sqlx::query!` 계열 매크로의 SQL 인자를 읽는다. 처리한 매크로면 true다.
    fn scan_sqlx_macro(&mut self, m: &syn::Macro) -> bool {
        let segs: Vec<String> = m
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        if segs.is_empty() {
            return false;
        }
        // 비한정·별칭 매크로는 바인딩의 크레이트가 sqlx일 때만 sqlx 규칙을
        // 적용한다 — `use diesel::x as q`의 q!는 sqlx가 아니다. 한정 경로의
        // 첫 세그먼트는 크레이트 별칭(`use sqlx as db`)을 풀어 판정한다.
        let (name, sure) = match self.sql_item(&segs, m.path.leading_colon.is_some(), true) {
            Some(("sqlx", name, sure)) => (name, sure),
            _ => return false,
        };
        let file_arg = sqlx_file_macro_arg(&name);
        let sql_arg = sqlx_macro_arg(&name);
        if file_arg.is_none() && sql_arg.is_none() {
            return false;
        }
        // 위치 표시는 매크로 이름 지점 — 인자 span은 파일 SQL 위치를 못 가리킨다.
        let loc = self
            .scan_locate(m.path.segments.last().unwrap().ident.span())
            .or_else(|| self.scan_locate(m.path.span()));
        let args = split_top_level_commas(&m.tokens);
        let is_file = file_arg.is_some();
        let pick = file_arg.or(sql_arg);
        let expr = pick
            .and_then(|i| args.get(i))
            .and_then(|ts| syn::parse2::<Expr>(ts.clone()).ok());
        if !sure {
            // 어느 빌드에서만 sqlx의 매크로다 — 리터럴 인자도 SQL로 확정하지 않고 동적 사실로 남긴다. 그것만으로
            // SQL 문장인 리터럴은 알려지지 않은 매크로의 것처럼 읽게 넘긴다.
            match (expr, loc) {
                (Some(e), _) if !is_file && self.reads_alone(&e) => return false,
                (Some(e), loc) => self.scan.push_dynamic(&self.lines, &e, loc, self.file),
                (None, Some(l)) => self.scan.push_dynamic_text(l),
                (None, None) => self.scan.unlocated += 1,
            }
            return true;
        }
        match (is_file, expr) {
            // 파일 매크로는 SQL이 파일에 있으므로 항상 dynamic이다 — 채널에는
            // 경로 리터럴의 원문을 실어 어느 호출인지 남긴다.
            (true, Some(e)) => self.scan.push_dynamic(&self.lines, &e, loc, self.file),
            (true, None) => match loc {
                Some(l) => self.scan.push_dynamic_text(l),
                None => self.scan.unlocated += 1,
            },
            (false, Some(Expr::Lit(el))) => {
                if let syn::Lit::Str(lit) = &el.lit {
                    // 확인된 sqlx 인자 자리의 리터럴은 SQL 컨텍스트가
                    // 확정됐다 — 동사 게이트를 건너뛴다.
                    let at = self.scan_locate(lit.span()).or(loc);
                    self.scan
                        .push_sql_literal(&lit.value(), true, Open::default(), |_| at);
                } else {
                    self.scan
                        .push_dynamic(&self.lines, &Expr::Lit(el.clone()), loc, self.file);
                }
            }
            (false, Some(e)) => self.scan.push_dynamic(&self.lines, &e, loc, self.file),
            (false, None) => match loc {
                Some(l) => self.scan.push_dynamic_text(l),
                None => self.scan.unlocated += 1,
            },
        }
        true
    }

    /// `sqlx::query("...")`·`diesel::sql_query("...")`·import된 비한정 호출의
    /// SQL 인자를 본다 — 리터럴은 lit 스캔이 따로 잡으므로 여기서는
    /// 비리터럴을 dynamic 사실로 보존한다.
    fn scan_sql_call(&mut self, call: &syn::ExprCall) {
        let syn::Expr::Path(fp) = call.func.as_ref() else {
            return;
        };
        let segs: Vec<String> = fp
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        if segs.is_empty() {
            return;
        }
        // 비한정 이름은 바인딩의 크레이트로 규칙을 고른다 — sqlx로 확인된
        // 이름은 sqlx 함수 표를, diesel로 확인된 이름은 diesel 표를 본다.
        // 한정 경로의 첫 세그먼트는 크레이트 별칭을 풀어 판정한다.
        let sure = match self.sql_item(&segs, fp.path.leading_colon.is_some(), false) {
            Some(("sqlx", name, sure)) if SQLX_SQL_FNS.contains(&name.as_str()) => sure,
            Some(("diesel", name, sure)) if DIESEL_SQL_FNS.contains(&name.as_str()) => sure,
            _ => return,
        };
        if !sure {
            // 어느 빌드에서만 SQL 함수다 — 리터럴 인자도 SQL로 확정하지 않고 동적 사실로 남긴다. 그것만으로
            // SQL 문장인 리터럴은 리터럴 스캔이 읽으니 여기서 더하지 않는다.
            if let Some(arg) = call.args.first().filter(|arg| !self.reads_alone(arg)) {
                let loc = self
                    .scan_locate(arg.span())
                    .or_else(|| self.scan_locate(fp.path.span()));
                self.scan.push_dynamic(&self.lines, arg, loc, self.file);
            }
            return;
        }
        if let Some(arg) = call.args.first() {
            match arg {
                // 확인된 SQL 인자 자리의 리터럴은 동사 게이트를 건너뛴다 —
                // SET·GRANT 같은 비관계 동사 구문도 스캔 대상이다.
                Expr::Lit(el) => {
                    if let syn::Lit::Str(lit) = &el.lit {
                        let loc = self
                            .scan_locate(lit.span())
                            .or_else(|| self.scan_locate(fp.path.span()));
                        self.scan
                            .push_sql_literal(&lit.value(), true, Open::default(), |_| loc);
                    }
                    // 비문자열 리터럴(`query(1)`)은 SQL 근거가 아니다 —
                    // 계약상 유일하게 계수하지 않고 버리는 예외다.
                }
                e => {
                    let loc = self.scan_locate(fp.path.span());
                    self.scan.push_dynamic(&self.lines, e, loc, self.file);
                }
            }
        }
    }

    /// diesel DSL 모양의 경로를 읽는다 — `x::table`은 관계 x,
    /// `x::dsl::y`·`x::columns::y`는 관계 x의 컬럼 y다. 식 위치와 타입
    /// 위치(`Select<users::table>` 같은) 모두 같은 규칙으로 읽는다.
    fn scan_diesel_path(&mut self, path: &syn::Path) {
        let segs: Vec<String> = path
            .segments
            .iter()
            .map(|s| s.ident.to_string().trim_start_matches("r#").to_string())
            .collect();
        let loc_of = |i: usize| {
            self.scan
                .locate(&self.lines, path.segments[i].ident.span(), self.file)
        };
        // `x::dsl::table`처럼 dsl·columns 아래의 `table`은 컬럼 이름이다 —
        // 끝 세그먼트가 table인 팔보다 이 팔을 먼저 맞춰야 한다.
        let (table, column, loc_idx) = match segs.as_slice() {
            [.., table, middle, col] if middle == "dsl" || middle == "columns" => {
                (table, Some(col.clone()), segs.len() - 2)
            }
            [.., table, tail] if tail == "table" => (table, None, segs.len() - 1),
            _ => return,
        };
        let Some(loc) = loc_of(loc_idx) else {
            self.scan.unlocated += 1;
            return;
        };
        if !self.scan.diesel_tables.contains(table) {
            // 선언된 table! 이름과 맞지 않는 같은 모양의 경로는 관계를
            // 확정하지 않고 동적 근거로만 남긴다 — 모듈이 다른 크레이트나
            // 매크로 생성물에서 왔을 수 있다.
            self.scan.unresolved_diesel += 1;
            self.scan.push_dynamic_str(&segs.join("::"), loc);
            return;
        }
        // `table!` 선언이 있으면 실제 SQL 이름(스키마 한정자·`#[sql_name]`)을 쓴다. 같은
        // 모듈 이름의 선언이 서로 다르면 어느 테이블인지 모른다 — 동적 근거로 남긴다.
        let decl = match self.scan.diesel_decls.get(table) {
            Some(None) => {
                self.scan.unresolved_diesel += 1;
                self.scan.push_dynamic_str(&segs.join("::"), loc);
                return;
            }
            Some(Some(d)) => Some(d.clone()),
            None => None,
        };
        let channel = decl
            .as_ref()
            .map_or_else(|| escape_name(table), |d| d.channel.clone());
        let column = column.map(|c| {
            decl.as_ref()
                .and_then(|d| d.columns.get(&c).cloned())
                .unwrap_or(c)
        });
        self.scan.push(RelationFact {
            kind: "relation-use",
            channel: channel.clone(),
            method: None,
            dynamic: false,
            location: loc.clone(),
            symbol: None,
        });
        if let Some(col) = column {
            self.scan.push(RelationFact {
                kind: "relation-use",
                channel,
                method: Some(col),
                dynamic: false,
                location: loc,
                symbol: None,
            });
        }
    }

    /// `#[diesel(table_name = x)]`·`#[sea_orm(table_name = "x")]` 구조체를
    /// 읽어 관계 참조와 필드별 컬럼 참조를 낸다.
    /// 관계 바인딩 없는 `column_name`/`sqlx::rename`은 귀속 불가 수로 센다.
    fn scan_model_struct(&mut self, st: &syn::ItemStruct) {
        // diesel·sea_orm 어트리뷰트가 한 구조체에 섞이면 마지막 것이
        // 이긴다 — 실제로는 한 ORM만 쓰는 것이 관례라 별도 귀속은 하지 않는다.
        let mut table: Option<MetaVal> = None;
        for attr in &st.attrs {
            if let Some(v) = meta_name_value(attr, &["diesel", "sea_orm"], "table_name") {
                table = Some(v);
            }
        }
        let Some(table) = table else {
            // 바인딩 없는 컬럼 어트리뷰트만 세어 둔다.
            for f in &st.fields {
                let col = f.attrs.iter().any(|a| {
                    meta_name_value(a, &["diesel", "sea_orm"], "column_name").is_some()
                        || meta_name_value(a, &["sqlx"], "rename").is_some()
                });
                if col {
                    self.scan.unattributed += 1;
                }
            }
            return;
        };
        let Some(rloc) = self
            .scan_locate(table.span)
            .or_else(|| self.scan_locate(st.ident.span()))
        else {
            self.scan.unlocated += 1;
            return;
        };
        // 문자열 table_name은 이름 그 자체다 — `table_name = "a.b"`는 한
        // 식별자지 한정자가 아니라 세그먼트 전체를 escape한다. 경로값
        // (`table_name = schema::name`)만 한정 이름으로 읽는다.
        // diesel의 경로값은 `table!`이 만든 DSL 모듈을 가리킨다 — 선언이 있으면 그 선언의
        // 실제 SQL 이름을 쓰고, 선언이 엇갈리면 관계를 확정하지 않는다.
        let decl = if !table.literal && table.krate == "diesel" {
            let module = table.text.rsplit('.').next().unwrap_or(&table.text);
            match self.scan.diesel_decls.get(module) {
                Some(None) => {
                    self.scan.unresolved_diesel += 1;
                    self.scan.push_dynamic_str(&table.text, rloc);
                    return;
                }
                Some(Some(d)) => Some(d.clone()),
                None => None,
            }
        } else {
            None
        };
        let channel = match &decl {
            Some(d) => d.channel.clone(),
            None if table.literal => escape_name(&table.text),
            None => escape_qualified(&table.text),
        };
        // sea-orm은 어트리뷰트 없는 필드를 snake_case 컬럼으로 매핑하고,
        // diesel은 필드 이름을 그대로 컬럼으로 쓴다 — 규약이 다르다.
        let sea_orm = table.krate == "sea_orm";
        self.scan.push(RelationFact {
            kind: "relation-use",
            channel: channel.clone(),
            method: None,
            dynamic: false,
            location: rloc,
            symbol: None,
        });
        for f in &st.fields {
            // DB 컬럼이 아닌 필드다 — sea-orm의 `ignore`, sqlx의 `skip`.
            if f.attrs
                .iter()
                .any(|a| meta_flag(a, "sea_orm", "ignore") || meta_flag(a, "sqlx", "skip"))
            {
                continue;
            }
            let mut col: Option<MetaVal> = None;
            for attr in &f.attrs {
                if let Some(v) = meta_name_value(attr, &["diesel", "sea_orm"], "column_name")
                    .or_else(|| meta_name_value(attr, &["sqlx"], "rename"))
                {
                    col = Some(v);
                }
            }
            let (column, col_span) = match col {
                Some(v) => (v.text, Some(v.span)),
                None => match &f.ident {
                    Some(i) => {
                        let raw = i.to_string().trim_start_matches("r#").to_string();
                        let name = if sea_orm {
                            to_snake_case(&raw)
                        } else {
                            // diesel 필드는 DSL 컬럼 식별자다 — 선언의 `#[sql_name]`을 따른다.
                            decl.as_ref()
                                .and_then(|d| d.columns.get(&raw).cloned())
                                .unwrap_or(raw)
                        };
                        (name, Some(i.span()))
                    }
                    None => continue,
                },
            };
            if column.is_empty() {
                continue;
            }
            match col_span.and_then(|s| self.scan_locate(s)) {
                Some(cloc) => self.scan.push(RelationFact {
                    kind: "relation-use",
                    channel: channel.clone(),
                    method: Some(column),
                    dynamic: false,
                    location: cloc,
                    symbol: None,
                }),
                None => self.scan.unlocated += 1,
            }
        }
    }

    /// 토큰 span을 프로젝트 상대의 계약 위치로 바꾼다.
    /// 프로젝트 밖 파일은 상대 경로가 없어 사실로 만들지 않는다.
    fn scan_locate(&self, span: Span) -> Option<BridgeLocation> {
        self.scan.locate(&self.lines, span, self.file)
    }
}

/// 편 `concat!` 인자 하나다.
enum ConcatPart {
    /// 리터럴 조각과 그 자리.
    Text(String, Span),
    /// 리터럴로 읽지 못한 인자 — 앞뒤 조각의 경계를 연다. 매크로면 따로 읽는다.
    Hole(Option<syn::Macro>),
}

/// 토큰 `i` 자리에서 시작하는 `concat!(..)` 호출 — `concat`, `!`, 그룹 세 토큰이다. 앞의 `std::`·
/// `core::`는 경로에 넣지 않는다: 비한정 이름과 같은 매크로이고, 지역 `macro_rules! concat`은 그런
/// 경로로 부를 수 없다.
fn nested_concat(tokens: &[TokenTree], i: usize) -> Option<syn::Macro> {
    let (TokenTree::Ident(name), TokenTree::Punct(bang), TokenTree::Group(_)) =
        (tokens.get(i)?, tokens.get(i + 1)?, tokens.get(i + 2)?)
    else {
        return None;
    };
    if name != "concat" || bang.as_char() != '!' {
        return None;
    }
    let qualified = i >= 3
        && matches!(&tokens[i - 3], TokenTree::Ident(k) if k == "std" || k == "core")
        && matches!(&tokens[i - 2], TokenTree::Punct(p) if p.as_char() == ':')
        && matches!(&tokens[i - 1], TokenTree::Punct(p) if p.as_char() == ':');
    let start = if qualified { i - 3 } else { i };
    syn::parse2(tokens[start..i + 3].iter().cloned().collect()).ok()
}

/// `concat!` 인자 하나가 리터럴이면 이어 붙을 텍스트.
fn concat_piece(e: &Expr) -> Option<String> {
    let Expr::Lit(l) = e else {
        return None;
    };
    match &l.lit {
        syn::Lit::Str(s) => Some(s.value()),
        syn::Lit::Char(c) => Some(c.value().to_string()),
        syn::Lit::Int(i) => Some(i.base10_digits().to_string()),
        syn::Lit::Float(f) => Some(f.base10_digits().to_string()),
        syn::Lit::Bool(b) => Some(b.value.to_string()),
        _ => None,
    }
}

/// `#[krate(..)]` 안에 값 없는 표시(`ignore`·`skip`)가 있는가.
fn meta_flag(attr: &syn::Attribute, krate: &str, flag: &str) -> bool {
    if !attr.path().is_ident(krate) {
        return false;
    }
    let Meta::List(list) = &attr.meta else {
        return false;
    };
    list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
        .is_ok_and(|items| {
            items
                .iter()
                .any(|m| matches!(m, Meta::Path(p) if p.is_ident(flag)))
        })
}

/// `#[krate(key = value)]` 메타에서 읽은 값이다.
struct MetaVal {
    text: String,
    span: Span,
    /// 문자열 리터럴이면 true — 경로값(`schema::name`)과 escape 규칙이
    /// 다르다: 문자열은 이름 그 자체, 경로는 한정 이름이다.
    literal: bool,
    /// 값을 실은 어트리뷰트의 크레이트 — sea_orm은 컬럼 명명 규약이 다르다.
    krate: &'static str,
}

/// `#[krate(key = value)]` 형태의 중첩 메타에서 값을 읽는다.
/// 식별자·경로·문자열 모두 받는다.
fn meta_name_value(attr: &syn::Attribute, crates: &[&'static str], key: &str) -> Option<MetaVal> {
    let seg = attr.path().segments.first()?.ident.to_string();
    let krate = *crates.iter().find(|k| **k == seg)?;
    let Meta::List(list) = &attr.meta else {
        return None;
    };
    let items = list
        .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
        .ok()?;
    for item in items {
        let Meta::NameValue(nv) = item else {
            continue;
        };
        if !nv.path.is_ident(key) {
            continue;
        }
        return match &nv.value {
            Expr::Lit(el) => match &el.lit {
                syn::Lit::Str(s) => Some(MetaVal {
                    text: s.value(),
                    span: s.span(),
                    literal: true,
                    krate,
                }),
                _ => None,
            },
            Expr::Path(p) => {
                let name = p
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string().trim_start_matches("r#").to_string())
                    .collect::<Vec<_>>()
                    .join(".");
                Some(MetaVal {
                    text: name,
                    span: p.path.segments.last()?.ident.span(),
                    literal: false,
                    krate,
                })
            }
            _ => None,
        };
    }
    None
}

/// 워크스페이스 파일에서 diesel 관계 선언 이름을 모은다 — `table!`의
/// 마지막 세그먼트(dsl 모듈 이름)와 diesel `table_name` 어트리뷰트 값이
/// `x::table`·`x::dsl::y` 경로의 귀속 목록이다. sea_orm 선언은 DSL 모듈을
/// 만들지 않으므로 이 목록에 넣지 않는다. import 수집이 먼저(1패스)여야
/// `use diesel::table as t` 같은 별칭 `table!`도 인식된다.
fn collect_diesel_names(
    ast: &syn::File,
    out: &mut BTreeSet<String>,
    decls: &mut BTreeMap<String, Option<DieselDecl>>,
) {
    struct Names<'a> {
        out: &'a mut BTreeSet<String>,
        decls: &'a mut BTreeMap<String, Option<DieselDecl>>,
        binds: UseBindings,
        pass_two: bool,
    }
    impl<'ast> Visit<'ast> for Names<'_> {
        fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
            let mut prefix = Vec::new();
            collect_use(&node.tree, &mut prefix, &mut self.binds);
        }
        fn visit_macro(&mut self, m: &'ast syn::Macro) {
            if self.pass_two {
                let segs: Vec<String> = m
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .collect();
                let owned = match segs.as_slice() {
                    [name] => matches!(
                        resolve_use_name(name, &self.binds, true),
                        Some(("diesel", orig)) if orig == "table"
                    ),
                    [krate, name] => crate_name(krate, &self.binds) == "diesel" && name == "table",
                    _ => false,
                };
                if owned {
                    if let Some(t) = parse_table_macro(&m.tokens) {
                        let decl = DieselDecl {
                            channel: t.channel.clone(),
                            columns: t
                                .columns
                                .iter()
                                .filter(|c| c.ident != c.name)
                                .map(|c| (c.ident.clone(), c.name.clone()))
                                .collect(),
                        };
                        // 같은 모듈 이름의 선언이 서로 다르면 어느 쪽인지 모른다.
                        match self.decls.get(&t.module) {
                            None => {
                                self.decls.insert(t.module.clone(), Some(decl));
                            }
                            Some(Some(prev)) if *prev == decl => {}
                            Some(_) => {
                                self.decls.insert(t.module.clone(), None);
                            }
                        }
                        self.out.insert(t.module);
                    }
                }
            }
            syn::visit::visit_macro(self, m);
        }
        fn visit_item_struct(&mut self, st: &'ast syn::ItemStruct) {
            if self.pass_two {
                for attr in &st.attrs {
                    if let Some(v) = meta_name_value(attr, &["diesel"], "table_name") {
                        if let Some(last) = v.text.rsplit('.').next() {
                            self.out.insert(last.to_string());
                        }
                    }
                }
            }
            syn::visit::visit_item_struct(self, st);
        }
    }
    let mut names = Names {
        out,
        decls,
        binds: UseBindings::default(),
        pass_two: false,
    };
    names.visit_file(ast);
    names.pass_two = true;
    names.visit_file(ast);
}

/// `table!` 선언 하나 — DSL 모듈 이름과 실제 SQL 이름을 따로 든다.
struct TableMacro {
    /// escape한 SQL 관계 채널(`schema.name`) — `#[sql_name]`이 있으면 그 이름이다.
    channel: String,
    /// DSL 모듈 이름(Rust 식별자) — `users::table` 경로의 `users`다.
    module: String,
    columns: Vec<TableColumn>,
}

/// `table!`의 컬럼 하나.
struct TableColumn {
    /// SQL 컬럼 이름 — `#[sql_name]`이 있으면 그 이름이다.
    name: String,
    /// Rust 식별자 — `users::dsl::ident` 경로의 이름이다.
    ident: String,
    span: Span,
}

/// diesel `table!` 매크로 본문을 읽는다.
/// 문법: `[#[sql_name = ".."]] [schema.]name (pk, ...) { [#[sql_name = ".."]] col -> Type, ... }`
/// — 앞의 `use ...;` 항목과 그 밖의 어트리뷰트는 건너뛴다. 맞지 않으면 None이다.
///
/// `#[sql_name]`은 DB의 실제 이름이다. Rust 식별자를 그대로 내면 카탈로그에 없는
/// 테이블·컬럼을 정적 사실로 낸다.
fn parse_table_macro(tokens: &TokenStream) -> Option<TableMacro> {
    let mut tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    // 맨 앞의 `use ...;` 항목을 건너뛴다 — diesel sql_types import 관례다.
    loop {
        match tts.first() {
            Some(TokenTree::Ident(i)) if *i == "use" => {
                let mut end = 0;
                while end < tts.len() {
                    if matches!(&tts[end], TokenTree::Punct(p) if p.as_char() == ';') {
                        break;
                    }
                    end += 1;
                }
                if end >= tts.len() {
                    return None;
                }
                tts.drain(..=end);
            }
            _ => break,
        }
    }
    let mut it = tts.into_iter().peekable();
    // 테이블 어트리뷰트 — `#[sql_name = ".."]`만 읽고 나머지(`#[doc]` 등)는 건너뛴다.
    let mut sql_name: Option<String> = None;
    while matches!(it.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '#') {
        it.next();
        match it.next() {
            Some(TokenTree::Group(g)) if g.delimiter() == proc_macro2::Delimiter::Bracket => {
                if let Some(name) = sql_name_of(&g.stream()) {
                    sql_name = Some(name);
                }
            }
            _ => return None,
        }
    }
    let mut segments = vec![take_ident(&mut it)?];
    while matches!(it.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '.') {
        it.next();
        segments.push(take_ident(&mut it)?);
    }
    let module = segments.last()?.clone();
    if let (Some(name), Some(last)) = (sql_name, segments.last_mut()) {
        *last = name;
    }
    let channel = segments
        .iter()
        .map(|seg| escape_name(seg))
        .collect::<Vec<_>>()
        .join(".");
    // 기본키 그룹 `(id)`은 내용을 읽지 않고 건너뛴다.
    let body = match it.next() {
        Some(TokenTree::Group(g)) if g.delimiter() == proc_macro2::Delimiter::Parenthesis => {
            match it.next() {
                Some(TokenTree::Group(g)) if g.delimiter() == proc_macro2::Delimiter::Brace => g,
                _ => return None,
            }
        }
        Some(TokenTree::Group(g)) if g.delimiter() == proc_macro2::Delimiter::Brace => g,
        _ => return None,
    };
    Some(TableMacro {
        channel,
        module,
        columns: parse_table_columns(&body.stream()),
    })
}

/// 어트리뷰트 본문이 `sql_name = "…"`이면 그 이름.
fn sql_name_of(stream: &TokenStream) -> Option<String> {
    let mut it = stream.clone().into_iter();
    match it.next() {
        Some(TokenTree::Ident(i)) if i == "sql_name" => {}
        _ => return None,
    }
    match it.next() {
        Some(TokenTree::Punct(p)) if p.as_char() == '=' => {}
        _ => return None,
    }
    let lit = it.next()?;
    syn::parse2::<LitStr>(TokenStream::from(lit))
        .ok()
        .map(|l| l.value())
}

/// `table!`의 컬럼 블록 `{ id -> Int4, name -> Text }`을 읽는다.
/// 컬럼 앞의 `#[sql_name = ".."]`은 그 컬럼의 SQL 이름이다.
fn parse_table_columns(stream: &TokenStream) -> Vec<TableColumn> {
    let mut out = Vec::new();
    let mut pending: Option<String> = None;
    let mut it = stream.clone().into_iter().peekable();
    while let Some(tt) = it.next() {
        match tt {
            TokenTree::Punct(p) if p.as_char() == '#' => {
                if let Some(TokenTree::Group(g)) = it.peek() {
                    if g.delimiter() == proc_macro2::Delimiter::Bracket {
                        if let Some(name) = sql_name_of(&g.stream()) {
                            pending = Some(name);
                        }
                        it.next();
                    }
                }
            }
            TokenTree::Ident(id) => {
                if matches!(it.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '-') {
                    // `ident -> Type` — `-` 다음 `>` 소비.
                    it.next();
                    if matches!(it.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '>') {
                        it.next();
                    }
                    let ident = id.to_string().trim_start_matches("r#").to_string();
                    out.push(TableColumn {
                        name: pending.take().unwrap_or_else(|| ident.clone()),
                        ident,
                        span: id.span(),
                    });
                }
            }
            // 타입 자리의 쉼표가 컬럼을 가른다 — 어트리뷰트는 바로 다음 컬럼의 것이다.
            _ => {}
        }
    }
    out
}

/// 토큰 트리의 맨 앞 식별자를 꺼낸다 — raw 식별자의 `r#`는 벗긴다.
fn take_ident(it: &mut std::iter::Peekable<std::vec::IntoIter<TokenTree>>) -> Option<String> {
    match it.next() {
        Some(TokenTree::Ident(id)) => Some(id.to_string().trim_start_matches("r#").to_string()),
        _ => None,
    }
}

/// 형식 문자열의 보간 자리 하나 — 들어가는 인자와, 그 앞뒤가 글자나 다른 보간 자리와 맞닿는가.
struct Slot {
    arg: SlotArg,
    open: Open,
    /// 형식 문자열의 맨 처음에 놓였다 — 결과의 처음이 이 자리의 값이다.
    leads: bool,
    /// 형식 문자열의 맨 끝에 놓였다.
    trails: bool,
}

/// 보간 자리가 가리키는 인자.
enum SlotArg {
    /// `{}`(차례대로)·`{0}`.
    Position(usize),
    /// `{name}` — 이름 붙은 인자이거나 잡아 쓴 지역 변수다.
    Name(String),
}

/// 형식 문자열의 보간 자리들. 인자를 더 쓰는 형식(`{:.*}`·`{:width$}`)이나 짝이 맞지 않는 중괄호처럼 자리와 인자의
/// 대응을 읽지 못하면 `None`이다.
///
/// 공백·괄호·쉼표·연산자 말고는 맞닿은 글자다 — `logs_{}`·`public.{}`·`"{}"`의 보간 값은 옆 글자와 한 이름을
/// 이룰 수 있다. 문자열의 처음과 끝은 닫힌 경계다(바깥 `+`는 형식 문자열 자신의 경계로 따로 본다).
fn template_slots(template: &str) -> Option<Vec<Slot>> {
    enum Piece {
        Char(char),
        Slot(SlotArg),
    }
    let chars: Vec<char> = template.chars().collect();
    let mut pieces = Vec::new();
    let mut implicit = 0;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '{' if chars.get(i + 1) == Some(&'{') => {
                pieces.push(Piece::Char('{'));
                i += 2;
            }
            '}' if chars.get(i + 1) == Some(&'}') => {
                pieces.push(Piece::Char('}'));
                i += 2;
            }
            '{' => {
                let close = chars[i..].iter().position(|c| *c == '}')? + i;
                let inner: String = chars[i + 1..close].iter().collect();
                let (name, spec) = match inner.split_once(':') {
                    Some((name, spec)) => (name, spec),
                    None => (inner.as_str(), ""),
                };
                if spec.contains('$') || spec.contains('*') || name.contains('{') {
                    return None;
                }
                let name = name.trim();
                let arg = if name.is_empty() {
                    implicit += 1;
                    SlotArg::Position(implicit - 1)
                } else if let Ok(n) = name.parse::<usize>() {
                    SlotArg::Position(n)
                } else {
                    SlotArg::Name(name.trim_start_matches("r#").to_string())
                };
                pieces.push(Piece::Slot(arg));
                i = close + 1;
            }
            '}' => return None,
            c => {
                pieces.push(Piece::Char(c));
                i += 1;
            }
        }
    }
    let touches = |piece: Option<&Piece>| match piece {
        None => false,
        Some(Piece::Slot(_)) => true,
        Some(Piece::Char(c)) => !(c.is_whitespace() || "(),;=<>+-*/%|&!~^".contains(*c)),
    };
    let opens: Vec<Open> = (0..pieces.len())
        .map(|at| Open {
            start: touches(at.checked_sub(1).and_then(|before| pieces.get(before))),
            end: touches(pieces.get(at + 1)),
        })
        .collect();
    let last = pieces.len().saturating_sub(1);
    Some(
        pieces
            .into_iter()
            .zip(opens)
            .enumerate()
            .filter_map(|(at, (piece, open))| match piece {
                Piece::Slot(arg) => Some(Slot {
                    arg,
                    open,
                    leads: at == 0,
                    trails: at == last,
                }),
                Piece::Char(_) => None,
            })
            .collect(),
    )
}

/// 형식 매크로의 이름 붙은 인자(`name = expr`)면 그 이름.
fn named_argument(arg: &TokenStream) -> Option<String> {
    let mut tokens = arg.clone().into_iter();
    let (TokenTree::Ident(name), TokenTree::Punct(eq)) = (tokens.next()?, tokens.next()?) else {
        return None;
    };
    (eq.as_char() == '=' && eq.spacing() == proc_macro2::Spacing::Alone)
        .then(|| name.to_string().trim_start_matches("r#").to_string())
}

/// `format!` 계열인가 — 첫 인자(형식 문자열)가 결과 문자열의 처음과 끝이 되는 매크로다.
fn is_format_macro(m: &syn::Macro) -> bool {
    let segs: Vec<String> = m
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    match segs.as_slice() {
        [name] => name == "format",
        [krate, name] => matches!(krate.as_str(), "std" | "alloc") && name == "format",
        _ => false,
    }
}

/// 매크로 호출 인자를 최상위 쉼표로 나눈다 — 그룹 안의 쉼표는 세지 않는다.
fn split_top_level_commas(tokens: &TokenStream) -> Vec<TokenStream> {
    let mut out = Vec::new();
    let mut cur = TokenStream::new();
    for tt in tokens.clone() {
        match tt {
            TokenTree::Punct(p)
                if p.as_char() == ',' && p.spacing() == proc_macro2::Spacing::Alone =>
            {
                out.push(std::mem::take(&mut cur));
            }
            other => cur.extend([other]),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

impl SchemaScan {
    /// SQL 형태의 리터럴에서 관계 이름을 읽어 사실로 낸다.
    /// 관계 자리에 플레이스홀더 같은 비리터럴 피연산자가 오면 관계 참조가
    /// 있었다는 근거를 동적 사실로 남긴다 — 조용히 버리지 않는다.
    /// `trusted`는 확인된 DB 인자 자리라는 뜻이다 — 그때는 동사 게이트를
    /// 건너뛴다. 위치(`loc`)는 SQL로 판정된 리터럴에만 구한다 — 리터럴 대부분
    /// (문서 주석·산문)이 게이트에서 버려지는데 위치부터 구하면 버릴 리터럴마다
    /// 줄을 찾는다. 위치를 못 구한 SQL 리터럴은 unlocated로 센다.
    fn push_sql_literal(
        &mut self,
        text: &str,
        trusted: bool,
        open: Open,
        loc: impl FnOnce(&SchemaScan) -> Option<BridgeLocation>,
    ) {
        if !trusted && !looks_like_sql(text, open.start) {
            return;
        }
        let Some(loc) = loc(self) else {
            self.unlocated += 1;
            return;
        };
        let (names, unresolved) = sql_relations_open(text, open);
        for name in names {
            self.push(RelationFact {
                kind: "relation-use",
                channel: name,
                method: None,
                dynamic: false,
                location: loc.clone(),
                symbol: None,
            });
        }
        if unresolved {
            self.push_dynamic_str(text, loc);
        }
    }

    /// 리터럴로 읽히지 않는 SQL 인자를 동적 사실로 보존한다.
    /// channel에는 잘린 원문 표현식을 실어 어느 위치의 호출인지 남긴다.
    /// 위치를 못 구한 동적 근거는 unlocated로 센다.
    fn push_dynamic(
        &mut self,
        lines: &LineIndex,
        expr: &Expr,
        loc: Option<BridgeLocation>,
        file: &Path,
    ) {
        // 비문자열 리터럴 인자(`query!(1)`)는 SQL 근거가 될 수 없다 — 모든
        // 경로를 계수하는 계약에서 유일하게 "근거 없음"으로 버리는 예외다.
        if let Expr::Lit(el) = expr {
            if !matches!(el.lit, syn::Lit::Str(_)) {
                return;
            }
        }
        let Some(loc) = loc.or_else(|| self.locate(lines, expr.span(), file)) else {
            self.unlocated += 1;
            return;
        };
        let text = expr_text(lines, expr);
        self.push_dynamic_str(&text, loc);
    }

    /// 표현식을 파싱하지 못했을 때의 dynamic 사실 — 매크로 위치를 남긴다.
    fn push_dynamic_text(&mut self, loc: BridgeLocation) {
        self.push_dynamic_str("<unparsed macro argument>", loc);
    }

    /// dynamic 사실 공통 경로 — 원문을 채널 규칙으로 정화한 뒤 120자로 자른다.
    fn push_dynamic_str(&mut self, text: &str, loc: BridgeLocation) {
        let summary = dynamic_channel(text);
        // 문자·바이트 단위를 섞지 않는다 — 실제로 잘렸을 때만 ...를 붙인다.
        let mut chars = summary.chars();
        let head: String = chars.by_ref().take(120).collect();
        let channel = if chars.next().is_some() {
            format!("{}...", head.trim_end())
        } else {
            head
        };
        self.push(RelationFact {
            kind: "relation-use",
            channel,
            dynamic: true,
            method: None,
            location: loc,
            symbol: None,
        });
    }

    /// 위치가 있는 사실만 담고 같은 사실을 한 번만 남긴다.
    ///
    /// 정적 이름에 제어 문자나 앞뒤 공백이 있으면(`"odd\nname"` 같은 인용 식별자)
    /// isthmus가 문서 전체를 거부한다. 이름을 고쳐 쓰면 다른 관계가 되므로, 그런 사실은
    /// 정화한 원문을 실은 동적 사실로 낮추고 센다.
    fn push(&mut self, fact: RelationFact) {
        if !fact.dynamic
            && !(is_static_name(&fact.channel) && fact.method.as_deref().is_none_or(is_static_name))
        {
            self.unrepresentable += 1;
            let text = match &fact.method {
                Some(m) => format!("{}.{m}", fact.channel),
                None => fact.channel.clone(),
            };
            return self.push_dynamic_str(&text, fact.location);
        }
        let key = format!(
            "{}|{}|{}|{}|{}:{}:{}",
            fact.kind,
            fact.channel,
            fact.method.as_deref().unwrap_or(""),
            fact.dynamic,
            fact.location.path,
            fact.location.line,
            fact.location.column
        );
        if !self.seen.insert(key) {
            return;
        }
        if fact.dynamic {
            self.dynamic += 1;
        }
        self.list.push(fact);
    }

    /// 토큰 span을 프로젝트 상대의 계약 위치로 바꾼다.
    /// proc-macro2의 열은 문자 수라 그 줄의 UTF-8 바이트 열로 환산한다.
    fn locate(&self, lines: &LineIndex, span: Span, file: &Path) -> Option<BridgeLocation> {
        #[cfg(test)]
        self.located.set(self.located.get() + 1);
        let start = span.start();
        if start.line == 0 {
            return None;
        }
        let rel = file.strip_prefix(&self.root).ok()?;
        let line_text = lines.line(start.line)?;
        Some(BridgeLocation {
            path: rel.to_string_lossy().replace('\\', "/"),
            line: start.line as u32,
            column: utf8_column(line_text, start.column),
            byte: span.byte_range().start,
        })
    }

    /// 수확에서 실제로 센 공백만 문장으로 낸다.
    fn limitations(&self) -> Vec<String> {
        let mut out = self.limitations.clone();
        if self.unparsed > 0 {
            out.push(format!(
                "unparsed-sources: {} .rs file(s) failed to read or parse; relation uses there are uncounted",
                self.unparsed
            ));
        }
        if self.unparsed_table_macros > 0 {
            out.push(format!(
                "unparsed-table-macros: {} table! invocation(s) did not fit the diesel table grammar",
                self.unparsed_table_macros
            ));
        }
        if self.unattributed > 0 {
            out.push(format!(
                "unattributed-column-tags: {} column attribute(s) had no table_name binding",
                self.unattributed
            ));
        }
        if self.unresolved_diesel > 0 {
            out.push(format!(
                "unresolved-diesel-paths: {} diesel-DSL-shaped path(s) matched no declared table name; kept as dynamic",
                self.unresolved_diesel
            ));
        }
        if self.unrepresentable > 0 {
            out.push(format!(
                "unrepresentable-relation-names: {} static relation or column name(s) contain control characters or surrounding whitespace; kept as dynamic",
                self.unrepresentable
            ));
        }
        if self.unlocated > 0 {
            out.push(format!(
                "unlocated-references: {} extracted reference(s) had no resolvable source span",
                self.unlocated
            ));
        }
        if self.missing_usrs > 0 {
            // isthmus 체인 전용 접두사다 — trace가 이 사실에서 핸들러 도달로
            // 이어 가지 못한다는 뜻이고 check 심각도에는 영향이 없다.
            let why = if self.graph_failed {
                "the symbol graph could not be harvested"
            } else {
                "they sit outside any graph item (top-level macro invocations such as table!, files outside the module tree)"
            };
            out.push(format!(
                "missing-relation-usrs: {} relation-use fact(s) carry no symbol.usr; {why}",
                self.missing_usrs
            ));
        }
        if self.dynamic > 0 {
            // isthmus가 미사용 진단을 unverified로 내리는 근거다 — 접두사를
            // 바꾸면 조인기의 severity 계산이 새로 인식하지 못한다.
            out.push(format!(
                "unjoined-dynamic-relations: {} SQL argument(s) or relation operand(s) were not statically readable; their relations are uncounted",
                self.dynamic
            ));
        }
        out.sort();
        out.dedup();
        out
    }
}

/// 정적 채널·컬럼으로 실을 수 있는 이름인가 — 비어 있지 않고, 제어 문자가 없고,
/// 앞뒤 공백이 없다(isthmus 채널 검사와 같은 조건).
fn is_static_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name && !name.chars().any(is_channel_control)
}

/// 사실의 결정적 순서다 — 위치·종류·이름·동적 플래그·소유 정점 순.
fn fact_cmp(a: &RelationFact, b: &RelationFact) -> std::cmp::Ordering {
    (
        &a.location.path,
        a.location.line,
        a.location.column,
        a.kind,
        &a.channel,
        &a.method,
        a.dynamic,
        a.symbol.as_ref().map(|s| &s.usr),
    )
        .cmp(&(
            &b.location.path,
            b.location.line,
            b.location.column,
            b.kind,
            &b.channel,
            &b.method,
            b.dynamic,
            b.symbol.as_ref().map(|s| &s.usr),
        ))
}

/// dynamic 사실의 channel에 실을 원문 요약이다 — 공백류(`char::is_whitespace`) 연속을 한
/// 칸으로 접어 앞뒤를 다듬고, 남은 제어 문자(C0·DEL·C1·U+2028·U+2029)를 지운다. 지운 제어
/// 문자는 공백 연속을 끊지 않는다. 남는 글자가 없으면 `<dynamic>`이다.
///
/// 원문 식은 rustfmt가 여러 줄로 나눈 인자나 여러 줄 raw SQL이 흔한데, isthmus는
/// dynamic 사실이어도 채널에 제어 문자가 하나라도 있으면 문서 전체를 거부한다
/// (GRAPH-EXCHANGE 채널 규칙). 계열 생산자(dartograph `_dynamicChannel`, tsograph
/// `dynamicChannel`)와 목적은 같지만 규칙이 같지는 않다. 그쪽은 정규식 `\s+`(NEL 제외, U+FEFF
/// 포함)를 한 칸으로 접고 다듬은 뒤 제어 문자를 지워서, `"x\u{85}y"`는 그쪽 `xy`·여기 `x y`,
/// `"a \u{1} b"`는 `a  b`·`a b`, `"\u{1} a"`는 ` a`·`a`, `"a\u{feff}b"`는 `a b`·그대로다. 어느 쪽
/// 결과도 isthmus 제어 문자 검사를 통과하고, dynamic 채널은 조인 키가 아니라 진단 문자열만
/// 다르다. 길이 상한도 계열(UTF-16 160)과 다르며 호출자가 이 결과에 건다(schema 120자, routes
/// 템플릿 상한) — 정화 전에 자르면 접힐 공백이 상한을 먼저 써 버린다.
pub(crate) fn dynamic_channel(text: &str) -> String {
    let mut summary = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            pending_space = true;
        } else if !is_channel_control(c) {
            // 지운 제어 문자는 공백 연속을 끊지 않는다 — `a \u{1} b`도 `a b`다.
            if pending_space && !summary.is_empty() {
                summary.push(' ');
            }
            pending_space = false;
            summary.push(c);
        }
    }
    if summary.is_empty() {
        "<dynamic>".to_string()
    } else {
        summary
    }
}

/// isthmus `controlCharacterPattern`과 같은 판정이다 — C0·DEL·C1(NEL 포함)·U+2028·U+2029.
fn is_channel_control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}')
}

/// 표현식의 원문을 span 범위로 잘라낸다 — 토큰 재조합보다 소스 그대로가
/// 진단 단서로 정확하다. 줄 오프셋은 실제 바이트로 계산해 CRLF에서도
/// 어긋나지 않는다.
fn expr_text(lines: &LineIndex, expr: &Expr) -> String {
    let span = expr.span();
    let (s, e) = (span.start(), span.end());
    if s.line == 0 || e.line == 0 {
        return "<dynamic expression>".to_string();
    }
    // 파일의 줄 색인을 재사용한다 — 사실마다 줄 시작을 다시 세지 않는다. proc-macro2
    // 열은 문자 수라 색인이 바이트로 바꾼다.
    let (a, b) = (
        lines.offset(s.line, s.column),
        lines.offset(e.line, e.column),
    );
    lines
        .src
        .get(a..b)
        .unwrap_or("<dynamic expression>")
        .to_string()
}

/// 맥락 없는 문자열이 SQL 문장으로 시작하는가.
///
/// 동사가 문장 어디에든 있으면 받던 규칙은 산문을 SQL로 읽었다("Failed to delete file
/// from disk" → 테이블 `disk`). 그래서 리터럴이 문장 구조로 **시작**할 때만 받는다 —
/// `SELECT`, `INSERT … INTO`, `DELETE FROM`, `UPDATE … SET`, `CREATE TABLE`처럼 머리
/// 동사와 그 뒤 구조가 맞아야 한다. 이어 붙는 조각(`open_start`이거나 `AND`·`WHERE`·
/// `UNION` 같은 절로 시작)은 안에 `SELECT … FROM`이 온전히 있을 때만 받는다.
/// 확인된 DB 인자 자리(`trusted`)는 이 게이트를 거치지 않는다.
fn looks_like_sql(text: &str, open_start: bool) -> bool {
    let tokens = lex_sql(text);
    let words: Vec<String> = tokens
        .iter()
        .filter(|t| is_name_token(t))
        .map(|t| t.text.to_ascii_lowercase())
        .collect();
    let select_from = || {
        words
            .iter()
            .position(|w| w == "select")
            .is_some_and(|at| words[at + 1..].iter().any(|w| w == "from"))
    };
    // 관계 자리에 관사가 오면 산문이다 — 이어 붙는 조각에도 같다.
    if article_in_relation_position(&tokens) {
        return false;
    }
    if open_start {
        return statement_shaped(&tokens, &words) || select_from();
    }
    // 문장은 이름이나 여는 괄호로 시작한다 — 인용 식별자·기호로 시작하면 조각이다.
    let starts = tokens
        .iter()
        .find(|t| t.quoted || t.text != "(")
        .is_some_and(is_name_token);
    if !starts {
        return false;
    }
    (statement_shaped(&tokens, &words) && !prose_shaped(text, &tokens))
        || (words.first().is_some_and(|w| is_continuation_word(w)) && select_from())
}

/// 관계 이름 자리(`FROM`·`INTO`·`JOIN`·`UPDATE`·`TABLE` 바로 뒤)에 영어 관사 `the`·`an`이 오는가 —
/// "Select an item from the list", "Insert the key into the lock" 같은 산문이다. `a`는 흔한 테이블
/// 별칭·예제 이름이라 보지 않는다.
fn article_in_relation_position(tokens: &[SqlToken]) -> bool {
    tokens.windows(2).any(|pair| {
        is_name_token(&pair[0])
            && matches!(
                pair[0].text.to_ascii_lowercase().as_str(),
                "from" | "into" | "join" | "update" | "table"
            )
            && is_name_token(&pair[1])
            && matches!(pair[1].text.to_ascii_lowercase().as_str(), "the" | "an")
    })
}

/// 머리 동사와 구조는 맞지만 SQL 문법으로는 읽히지 않는 산문인가 — 맥락 없는 리터럴에만 묻는다.
///
/// - `SELECT a b FROM …`: 선택 목록이 기호(`*`·`,`·`(`·`.`)·인용 식별자·`AS` 없이 낱말 둘 이상이다
///   ("Select an item from the list"). SQL의 암묵 별칭(`SELECT id name FROM t`)과 구문이 같아,
///   `FROM` 뒤에 SQL로만 읽히는 근거([`sql_tail_evidence`])가 있을 때만 SQL로 받는다 — 근거 없는
///   암묵 별칭 문장은 함께 버린다. 확인된 SQL 인자 자리는 이 게이트를 거치지 않는다.
/// - `DELETE x FROM …`: 다중 테이블 삭제의 `x`는 `FROM` 뒤에 테이블이나 별칭으로 다시 나온다. 다시
///   나오지 않으면 "Delete file from disk"다.
fn prose_shaped(text: &str, tokens: &[SqlToken]) -> bool {
    let Some(head) = tokens.iter().position(is_name_token) else {
        return false;
    };
    let word = |k: usize| {
        tokens
            .get(k)
            .filter(|t| is_name_token(t))
            .map(|t| t.text.to_ascii_lowercase())
    };
    match word(head).as_deref() {
        Some("select") => {
            let Some(from) = (head + 1..tokens.len()).find(|&k| token_is(tokens, k, "from")) else {
                return false;
            };
            // 어휘 분석기는 `*`·숫자·연산자·문자열을 버리므로 선택 목록은 원문으로 본다.
            let list = &text[tokens[head].end..tokens[from].start];
            if list
                .chars()
                .any(|c| !(c.is_alphanumeric() || c == '_' || c.is_whitespace()))
            {
                return false;
            }
            let mut words: Vec<&str> = list.split_whitespace().collect();
            while words.first().is_some_and(|w| {
                w.eq_ignore_ascii_case("distinct") || w.eq_ignore_ascii_case("all")
            }) {
                words.remove(0);
            }
            words.len() != 1
                && !words.iter().any(|w| w.eq_ignore_ascii_case("as"))
                && !sql_tail_evidence(text, tokens, from)
        }
        Some("delete") => {
            if token_is(tokens, head + 1, "from") {
                return false;
            }
            let Some(alias) = word(head + 1) else {
                return false;
            };
            let Some(from) = (head + 2..tokens.len()).find(|&k| token_is(tokens, k, "from")) else {
                return false;
            };
            !(from + 1..tokens.len()).any(|k| word(k).as_deref() == Some(alias.as_str()))
        }
        _ => false,
    }
}

/// `FROM` 뒤가 SQL로만 읽히는가 — 산문에 거의 없는 연산자와 절 구조를 본다.
///
/// 암묵 별칭(`SELECT id userid FROM active_users WHERE id IS NOT NULL`)을 산문과 가르는 근거다.
/// 비교 연산자·바인드 자리(`=`·`<`·`>`·`$1`), `IS [NOT] NULL`, `ORDER BY`·`GROUP BY`, `JOIN … ON/USING`,
/// `IN (`, `UNION [ALL] SELECT`, `LIMIT n`이 그렇다. `WHERE` 한 낱말은 근거가 아니다("Select a file
/// from disk where it exists").
fn sql_tail_evidence(text: &str, tokens: &[SqlToken], from: usize) -> bool {
    let tail = &text[tokens[from].end..];
    if tail.contains(['=', '<', '>', '$']) {
        return true;
    }
    let rest = &tokens[from + 1..];
    let word = |k: usize| {
        rest.get(k)
            .filter(|t| is_name_token(t))
            .map(|t| t.text.to_ascii_lowercase())
    };
    (0..rest.len()).any(|k| {
        let (Some(w), next) = (word(k), word(k + 1)) else {
            return false;
        };
        match (w.as_str(), next.as_deref()) {
            ("is" | "not", Some("null")) | ("order" | "group", Some("by")) => true,
            ("union", Some("select" | "all")) => true,
            ("join", _) => {
                (k + 1..rest.len()).any(|j| matches!(word(j).as_deref(), Some("on" | "using")))
            }
            ("in", None) => rest.get(k + 1).is_some_and(|t| !t.quoted && t.text == "("),
            // 어휘 분석기는 숫자를 버린다 — 개수는 원문에서 본다.
            ("limit", _) => text[rest[k].end..]
                .trim_start()
                .starts_with(|c: char| c.is_ascii_digit() || matches!(c, '?' | ':' | '{')),
            _ => false,
        }
    })
}

/// 이름 어휘열이 SQL 문장 머리 구조인가(`words`는 소문자 이름 어휘만).
fn statement_shaped(tokens: &[SqlToken], words: &[String]) -> bool {
    let mut w = words;
    // EXPLAIN [ANALYZE] [VERBOSE] <문장>.
    if w.first().is_some_and(|x| x == "explain") {
        w = &w[1..];
        while w
            .first()
            .is_some_and(|x| matches!(x.as_str(), "analyze" | "verbose" | "query" | "plan"))
        {
            w = &w[1..];
        }
    }
    let Some(head) = w.first() else {
        return false;
    };
    let second = w.get(1).map(String::as_str);
    let within = |n: usize, word: &str| w[1..].iter().take(n).any(|x| x == word);
    match head.as_str() {
        "select" | "grant" | "revoke" => true,
        // WITH는 CTE 정의(`name [(cols)] AS (`)가 따라야 한다.
        "with" => sql_shape(tokens).ctes.iter().any(|c| !c.is_empty()),
        "insert" | "replace" | "merge" => within(3, "into"),
        "delete" => within(2, "from"),
        "update" => w[1..].iter().any(|x| x == "set"),
        "truncate" => truncate_shaped(tokens),
        "copy" => copy_shaped(tokens),
        "create" | "alter" | "drop" => second.is_some_and(is_ddl_object_word),
        "lock" => matches!(second, Some("table" | "tables")),
        "unlock" => second == Some("tables"),
        "rename" => second == Some("table"),
        // 이 동사들의 문장에는 FROM이 없다 — 있으면 산문이다("analyze the data from ..").
        "describe" | "desc" | "analyze" | "vacuum" => !w[1..].iter().any(|x| x == "from"),
        _ => false,
    }
}

/// `TRUNCATE [TABLE] [ONLY] name[, name]* [RESTART|CONTINUE IDENTITY] [CASCADE|RESTRICT]`
/// 모양인가 — "Truncate the output at 80 chars" 같은 산문을 거른다.
fn truncate_shaped(tokens: &[SqlToken]) -> bool {
    let Some(mut k) = tokens.iter().position(is_name_token) else {
        return false;
    };
    k += 1;
    while token_is(tokens, k, "table") || token_is(tokens, k, "only") {
        k += 1;
    }
    loop {
        let Some((_, next)) = read_qualified_name(tokens, k) else {
            // 이름 자리의 플레이스홀더(`TRUNCATE {}`)는 SQL 조립이다.
            return tokens
                .get(k)
                .is_some_and(|t| !t.quoted && matches!(t.text.as_str(), "{" | "$" | "?" | ":"));
        };
        k = next;
        if token_is(tokens, k, ",") {
            k += 1;
            continue;
        }
        break;
    }
    tokens[k..].iter().all(|t| {
        !t.quoted
            && matches!(
                t.text.to_ascii_lowercase().as_str(),
                "restart" | "continue" | "identity" | "cascade" | "restrict" | ";"
            )
    })
}

/// `COPY name [(cols)] FROM STDIN`·`COPY name [(cols)] TO STDOUT`·`COPY (질의) TO …` 모양인가 — "Copy the file from
/// disk" 같은 산문을 거른다. 파일·프로그램과 주고받는 형태는 산문과 가를 근거가 없어 받지 않는다(확인된 DB 인자
/// 자리는 이 게이트를 거치지 않는다).
fn copy_shaped(tokens: &[SqlToken]) -> bool {
    let Some(head) = tokens.iter().position(is_name_token) else {
        return false;
    };
    let mut k = skip_copy_binary(tokens, head + 1);
    if token_is(tokens, k, "(") {
        return ["select", "with", "values", "table"]
            .iter()
            .any(|w| token_is(tokens, k + 1, w))
            && skip_parens(tokens, k).is_some_and(|after| token_is(tokens, after, "to"));
    }
    match read_qualified_name(tokens, k) {
        Some((_, next)) => k = next,
        // 이름 자리의 플레이스홀더(`COPY {} FROM STDIN`)는 SQL 조립이다.
        None if token_is(tokens, k, "{") => {
            while tokens.get(k).is_some_and(|t| t.quoted || t.text != "}") {
                k += 1;
            }
            k += 1;
        }
        None => return false,
    }
    if token_is(tokens, k, "(") {
        let Some(after) = skip_parens(tokens, k) else {
            return false;
        };
        k = after;
    }
    token_is(tokens, k, "from") && token_is(tokens, k + 1, "stdin")
        || token_is(tokens, k, "to") && token_is(tokens, k + 1, "stdout")
}

/// `COPY`의 이름 자리 `k`가 PostgreSQL 옛 문법의 `BINARY`(`COPY BINARY t FROM STDIN`)면 그다음 자리다 — 뒤에 이름이
/// (또는 이름 자리의 `{}`가) 또 올 때만이다. `COPY binary FROM STDIN`·`COPY binary (a) TO STDOUT`의 `binary`는
/// 테이블 이름이다.
fn skip_copy_binary(tokens: &[SqlToken], k: usize) -> usize {
    let name_follows = tokens.get(k + 1).is_some_and(|t| {
        t.quoted
            || t.text == "{"
            || is_name_token(t) && !matches!(t.text.to_ascii_lowercase().as_str(), "from" | "to")
    });
    k + usize::from(token_is(tokens, k, "binary") && name_follows)
}

/// 문장 머리 `COPY`(`tokens[head]`)가 파일·스테이지로 내보내는 `COPY INTO '…'|@stage FROM t`(Snowflake)인가 —
/// 문자열은 어휘에 없어 따옴표 자리 뒤의 `FROM`이 바로 온다. 이때 관계는 `INTO`가 아니라 `FROM` 뒤에 있다.
fn copies_into_location(tokens: &[SqlToken], head: usize) -> bool {
    token_is(tokens, head + 1, "into")
        && (token_is(tokens, head + 2, "from") || token_is(tokens, head + 2, "@"))
}

/// CREATE·ALTER·DROP 바로 뒤에 오는 객체 종류어·수식어다 — "Create a new session"의
/// `a` 같은 산문 단어와 가른다.
fn is_ddl_object_word(word: &str) -> bool {
    matches!(
        word,
        "table"
            | "index"
            | "view"
            | "materialized"
            | "unique"
            | "temporary"
            | "temp"
            | "unlogged"
            | "or"
            | "global"
            | "local"
            | "virtual"
            | "trigger"
            | "policy"
            | "schema"
            | "sequence"
            | "type"
            | "function"
            | "procedure"
            | "extension"
            | "database"
            | "role"
            | "domain"
            | "rule"
            | "foreign"
            | "publication"
            | "subscription"
            | "aggregate"
            | "recursive"
            | "definer"
            | "editionable"
            | "tablespace"
            | "server"
            | "collation"
            | "operator"
            | "event"
            | "statistics"
            | "constraint"
            | "column"
            | "if"
    )
}

/// 문장 중간부터 시작하는 SQL 조각의 머리 단어다(쿼리 빌더에 이어 붙이는 조각).
fn is_continuation_word(word: &str) -> bool {
    matches!(
        word,
        "and"
            | "or"
            | "where"
            | "union"
            | "except"
            | "intersect"
            | "join"
            | "left"
            | "right"
            | "inner"
            | "outer"
            | "cross"
            | "full"
            | "from"
            | "on"
            | "order"
            | "group"
            | "having"
            | "limit"
            | "returning"
            | "values"
            | "set"
            | "in"
            | "exists"
            | "not"
    )
}

/// SQL 어휘 하나다 — 인용된 식별자는 키워드가 아니다.
struct SqlToken {
    text: String,
    quoted: bool,
    /// 원문에서 이 어휘가 차지한 바이트 범위(인용 부호 포함) — 이름이 보간 자리나
    /// 리터럴 경계와 맞닿았는지 본다.
    start: usize,
    end: usize,
}

/// SQL 조각의 앞뒤가 다른 값과 이어 붙는가 — `"… FROM logs_".to_owned() + t`의 리터럴은
/// 끝이 열려 있다. 열린 경계에 닿은 이름은 완성된 이름이 아니다.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Open {
    start: bool,
    end: bool,
}

/// 뒤따르는 식별자가 관계 이름인 키워드다. `on`은 GRANT/REVOKE 문
/// 안에서만 관계 키워드로 발화한다 — JOIN .. ON의 on은 제외다. `copy`는 문장 머리에서만 발화한다.
fn is_relation_keyword(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "from" | "join" | "into" | "update" | "table" | "truncate" | "on" | "copy"
    )
}

/// SQL 텍스트에서 관계 이름을 읽는다.
/// 한정 이름(`schema.table`)은 그대로 두고, 이름 자체에 점이 있는 인용
/// 식별자("a.b")는 한 세그먼트로 읽는다 — escape는 사실 기록 시에 한다.
/// 두 번째 반환은 관계 자리의 피연산자를 읽지 못했음을 뜻한다 —
/// `FROM {}` 같은 플레이스홀더를 사실 없이 조용히 넘기지 않기 위해서다.
/// 계열 공통 규칙(R1 함수 인자 안의 FROM, R2 같은 문장의 CTE 이름, R3
/// IS [NOT] DISTINCT FROM)이 관계가 아니라고 정한 자리는 내지 않는다 —
/// isthmus가 선언과 잇지 못한 정적 relation-use를 오류로 판정하기 때문이다.
#[cfg(test)]
fn sql_relations(text: &str) -> (Vec<String>, bool) {
    sql_relations_open(text, Open::default())
}

/// [`sql_relations`]에 리터럴 경계 정보를 더한 것이다. 보간 자리(`{..}`·`%s`)나 열린
/// 경계와 맞닿은 이름(`logs_{t}`, `tenant.{t}`, `"… FROM logs_" + t`)은 이름의 일부일
/// 뿐이다 — 정적 관계로 내지 않고 읽지 못한 피연산자로 센다. 같은 문장의 온전한
/// 이름은 그대로 낸다.
fn sql_relations_open(text: &str, open: Open) -> (Vec<String>, bool) {
    let mut skipped = Vec::new();
    let tokens = lex_sql_noting(text, &mut skipped);
    let shape = sql_shape(&tokens);
    let mut out = Vec::new();
    let mut seen = BTreeSet::new(); // 겹치는 키워드 창의 중복을 막는다
    let mut consumed = vec![false; tokens.len()]; // 이름·별칭·수식어로 소비된 토큰
                                                  // 문자열로 건너뛴 달러 인용이 SQL 모양이면(`SELECT cron.schedule('j', $$DELETE FROM t$$)`) 관계를 지어내지도
                                                  // 조용히 버리지도 않고 읽지 못한 문장으로 센다.
    let mut unresolved = skipped.iter().any(|quoted| looks_like_sql(quoted, false));
    let mut unloading = false; // 지금 `COPY` 문장이 파일·스테이지로 내보내는가
                               // `;`로 갈리는 각 문장의 머리 식별자 위치와 그 문장의 동사다 —
                               // update·truncate는 문장 머리에서만 관계 키워드로 열고, `on`은
                               // grant·revoke 문 안에서만 연다. 다중 문장 리터럴의 뒤 문장도
                               // 같은 규칙을 받는다.
    let mut stmt_head = vec![false; tokens.len()];
    let mut stmt_verb: Vec<Option<String>> = vec![None; tokens.len()];
    {
        let mut pending = true;
        let mut verb: Option<String> = None;
        for (i, t) in tokens.iter().enumerate() {
            if !t.quoted && t.text == ";" {
                pending = true;
                verb = None;
                continue;
            }
            if is_name_token(t) && pending {
                stmt_head[i] = true;
                verb = Some(t.text.to_ascii_lowercase());
                pending = false;
            }
            stmt_verb[i] = verb.clone();
        }
        // `WITH … UPDATE t SET …`의 UPDATE도 문장 머리다 — CTE 목록을 지난 첫 어휘와,
        // 데이터 변경 CTE(`WITH d AS (UPDATE t SET … RETURNING *)`)의 본문 첫 어휘.
        for &body in &shape.cte_bodies {
            if tokens.get(body + 1).is_some_and(is_name_token) {
                stmt_head[body + 1] = true;
            }
            let after = shape.close_after[body];
            if tokens.get(after).is_some_and(is_name_token) {
                stmt_head[after] = true;
            }
        }
    }
    for i in 0..tokens.len() {
        let tok = &tokens[i];
        if consumed[i] || tok.quoted || !is_relation_keyword(&tok.text) {
            continue;
        }
        let word = tok.text.to_ascii_lowercase();
        let grant_stmt = matches!(stmt_verb[i].as_deref(), Some("grant" | "revoke"));
        if word == "copy" && stmt_head[i] {
            unloading = copies_into_location(&tokens, i);
        }
        // `COPY t FROM STDIN`의 FROM은 데이터의 출처다 — `COPY (SELECT … FROM t) TO …`의 괄호 안과 내보내기의
        // `COPY INTO @stage FROM t`만 관계를 연다.
        let copy_source =
            stmt_verb[i].as_deref() == Some("copy") && shape.enclosing[i].is_none() && !unloading;
        // 같은 문장(`;`로 갈리는 세그먼트) 안만 본다 — 뒤 세그먼트의
        // 단어를 앞 문장의 근거로 쓰지 않는다.
        let segment_before = |end: usize| tokens[..end].iter().rev().take_while(|t| t.text != ";");
        let segment_after_has = |start: usize, w: &str| {
            tokens[start..]
                .iter()
                .take_while(|t| t.text != ";")
                .any(|t| !t.quoted && t.text.eq_ignore_ascii_case(w))
        };
        let fires = match word.as_str() {
            // 산문 속 "update the .."·upsert의 `DO UPDATE SET`을 막기 위해
            // update는 문장 머리이고 같은 문장에 SET이 있을 때만 연다.
            "update" => stmt_head[i] && segment_after_has(i + 1, "set"),
            // truncate는 항상 문장 머리 동사다 — 산문 중간의 "truncate"는 무시.
            "truncate" => stmt_head[i],
            // `COPY (질의) TO …`의 관계는 괄호 안의 키워드가 읽는다.
            "copy" => stmt_head[i] && !token_is(&tokens, i + 1, "(") && !unloading,
            // into는 같은 문장에 INSERT·SELECT·MERGE·REPLACE가 앞선 문맥에서만
            // 연다 — "merged the branch into main" 같은 산문을 막는다.
            // 단, 문장이 "merge"로 시작하는 산문은 SQL `MERGE INTO`와 어휘가
            // 같아 구분 못 한다 — 남은 오탐 여지로 둔다.
            "into" => segment_before(i).any(|t| {
                !t.quoted
                    && matches!(
                        t.text.to_ascii_lowercase().as_str(),
                        "insert" | "select" | "merge" | "replace"
                    )
            }),
            // table은 직전 식별자가 DDL 동사일 때만 키워드다 — 산문의
            // "the table"이나 다른 절의 단어는 읽지 않는다.
            "table" => table_keyword_context(&tokens, i),
            // on은 `GRANT .. ON t`·`REVOKE .. ON t`의 관계 자리다 — 권한
            // 단어(SELECT 등)가 앞서야 "grant access on .." 같은 산문을
            // 막는다. `CREATE INDEX/TRIGGER .. ON t`의 on도 관계 자리다.
            "on" => {
                let grant_on =
                    grant_stmt && segment_before(i).any(|t| !t.quoted && is_grant_priv(&t.text));
                let create_on = stmt_verb[i].as_deref() == Some("create")
                    && segment_before(i).any(|t| {
                        !t.quoted
                            && matches!(
                                t.text.to_ascii_lowercase().as_str(),
                                // `rule`은 제외 — CREATE RULE의 ON은 이벤트
                                // 자리(`ON INSERT TO t`)라 관계가 아니다.
                                "index" | "trigger" | "policy"
                            )
                    });
                grant_on || create_on
            }
            // grant·revoke의 FROM은 권한 주체 자리다 — 관계가 아니므로
            // from·join을 그 문장에서는 열지 않는다.
            "join" => !grant_stmt,
            // FROM은 함수 인자 괄호 바로 안(R1, `EXTRACT(YEAR FROM d)`)이거나
            // `IS [NOT] DISTINCT FROM` 비교 연산자의 일부(R3)일 때도 열지 않는다.
            "from" => {
                !grant_stmt
                    && !copy_source
                    && !shape.in_function_arguments(&tokens, i)
                    && !is_distinct_from(&tokens, i)
            }
            _ => true,
        };
        if !fires {
            continue;
        }
        let mut j = i + 1;
        // ONLY·IF NOT EXISTS 같은 수식어는 건너뛴다. `table`은 TRUNCATE 뒤의
        // 수식어일 때만 건너뛴다 — UPDATE table 같은 문에서 table이 진짜
        // 관계 이름일 수 있고, 억지로 건너뛰면 SET 같은 다음 단어가
        // 관계명으로 읽힌다.
        let head_is_truncate = word == "truncate";
        if word == "copy" && token_is(&tokens, j, "into") {
            j += 1; // `COPY INTO t FROM @stage`(Snowflake).
        } else if word == "copy" {
            j = skip_copy_binary(&tokens, j);
        }
        while j < tokens.len()
            && !tokens[j].quoted
            && is_name_modifier(&tokens[j].text, head_is_truncate)
        {
            consumed[j] = true;
            j += 1;
        }
        if word == "on" && grant_stmt {
            // GRANT/REVOKE ON은 객체 종류어가 낄 수 있다 — `ON TABLE t`의
            // table은 수식어고, `ON SEQUENCE`/`ON FUNCTION`/`ON ALL TABLES`
            // 같은 비테이블 객체는 관계가 아니라 조용히 삼킨다.
            let kind = tokens
                .get(j)
                .filter(|t| !t.quoted)
                .map(|t| t.text.to_ascii_lowercase());
            match kind.as_deref() {
                Some("table" | "tables" | "view" | "materialized") => {
                    // 종류어 뒤의 이름이 관계다 — `ON FOREIGN TABLE`의
                    // foreign는 비테이블 목록으로 보낸다(서버·래퍼가 더 흔함).
                    let mut k = j;
                    while k < tokens.len()
                        && matches!(
                            tokens[k].text.to_ascii_lowercase().as_str(),
                            "table" | "tables" | "view" | "materialized"
                        )
                    {
                        consumed[k] = true;
                        k += 1;
                    }
                    j = k;
                }
                Some(
                    "all" | "sequence" | "schema" | "database" | "domain" | "type" | "function"
                    | "procedure" | "routine" | "foreign" | "server" | "wrapper" | "language"
                    | "large" | "publication" | "subscription" | "statistics" | "tablespace"
                    | "collation" | "conversion" | "extension" | "aggregate" | "operator"
                    | "policy" | "cast" | "fdw" | "parser" | "template" | "dictionary"
                    | "configuration",
                ) => {
                    // 비테이블 권한 객체 — 이름·한정자·인자 괄호까지 삼키고
                    // 사실은 내지 않는다(미해석도 아닌 정상 문법이다).
                    let mut k = j;
                    while k < tokens.len() {
                        let t = &tokens[k];
                        if !t.quoted && t.text == "(" {
                            match skip_parens(&tokens, k) {
                                Some(next) => k = next,
                                None => {
                                    unresolved = true; // 닫히지 않은 괄호.
                                    break;
                                }
                            }
                        } else if is_name_token(t) || (!t.quoted && t.text == ".") {
                            consumed[k] = true;
                            k += 1;
                        } else {
                            // 플레이스홀더 피연산자(`ON SEQUENCE {s}`)는
                            // 읽히지 않은 근거다 — 미해석으로 센다.
                            if !t.quoted
                                && matches!(t.text.as_str(), "{" | "}" | "$" | "?" | ":" | "@")
                            {
                                unresolved = true;
                            }
                            break;
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        if j >= tokens.len() {
            unresolved = true; // 이름이 없는 키워드 — "SELECT ... FROM" 꼴.
            continue;
        }
        // GRANT/REVOKE의 ON은 형태 검증을 거친다 — name (, name)* 뒤에
        // TO·FROM·WITH·`;`·끝이 와야 한다. "grant select on the report"
        // 같은 산문은 이름이 쉼표 없이 이어져 형태가 성립하지 않으므로
        // 이름을 버퍼에 모았다가 형태가 맞을 때만 방출한다.
        let buffered_grant = word == "on" && grant_stmt;
        let mut buf: Vec<String> = Vec::new();
        let mut end_pos = j;
        // 쉼표로 이어지는 목록(`FROM a, b`)을 읽는다 — 괄호 피연산자는
        // 통째로 건너뛰고(안쪽 관계는 그 안의 키워드가 읽는다) 별칭은 삼킨다.
        while j < tokens.len() {
            // 괄호 안의 토큰은 소비 표시를 하지 않는다 — 서브쿼리 안의
            // FROM 같은 키워드가 바깥 스캔에서 읽혀야 한다.
            let operand_end = if tokens[j].text == "(" && !tokens[j].quoted {
                match skip_parens(&tokens, j) {
                    Some(next) => next,
                    None => {
                        unresolved = true; // 닫히지 않은 괄호.
                        break;
                    }
                }
            } else {
                match read_qualified_name(&tokens, j) {
                    Some((name, next)) => {
                        for c in consumed.iter_mut().take(next).skip(j) {
                            *c = true;
                        }
                        if matches!(word.as_str(), "from" | "join")
                            && tokens.get(next).is_some_and(|t| !t.quoted && t.text == "(")
                        {
                            // 함수의 내부 관계를 추측하지 않고 미해석 근거를 남긴다.
                            unresolved = true;
                            match skip_parens(&tokens, next) {
                                Some(end) => end,
                                None => break,
                            }
                        } else if is_glued(text, &tokens, j, next, open) {
                            // 보간·결합 자리와 맞닿은 이름은 이름의 일부다.
                            unresolved = true;
                            next
                        } else {
                            // R2: 한정자 없는 이름이 같은 문장의 CTE 이름이면 관계가
                            // 아니다 — 이름은 소비했으니 별칭·쉼표 목록은 그대로 잇는다.
                            if next > j + 1 || !shape.is_cte(&tokens, j) {
                                if buffered_grant {
                                    buf.push(name);
                                } else if seen.insert(name.clone()) {
                                    out.push(name);
                                }
                            }
                            next
                        }
                    }
                    None => {
                        // 이름 자리에 절 키워드가 오는 것(`DO UPDATE SET`,
                        // `ON TABLES TO`)은 정상 종료다 — 플레이스홀더 등
                        // 읽히지 않는 피연산자만 미해석으로 센다.
                        let clause_next = tokens
                            .get(j)
                            .is_some_and(|t| is_name_token(t) && is_clause_word(&t.text));
                        if !clause_next {
                            unresolved = true;
                        }
                        break;
                    }
                }
            };
            // `AS alias` 또는 쉼표 직전 별칭(`FROM users u, ..`)을 건너뛴다.
            let mut k = operand_end;
            if tokens
                .get(k)
                .is_some_and(|t| !t.quoted && t.text.eq_ignore_ascii_case("as"))
                && tokens.get(k + 1).is_some_and(is_name_token)
            {
                k += 2;
            } else if tokens.get(k).is_some_and(is_name_token)
                && tokens
                    .get(k + 1)
                    .is_some_and(|t| !t.quoted && t.text == ",")
            {
                k += 1;
            }
            for c in consumed.iter_mut().take(k).skip(operand_end) {
                *c = true;
            }
            end_pos = k;
            if tokens.get(k).is_some_and(|t| !t.quoted && t.text == ",") {
                j = k + 1;
                continue;
            }
            break;
        }
        if buffered_grant {
            // 피연산자 뒤가 GRANT 종결자가 아니면 산문이다 — 버퍼를 버린다.
            // `WITH GRANT OPTION`은 피연산자가 아니라 피부여자 뒤에 오고,
            // `)`는 GRANT가 중첩되지 않아 종결자가 아니다 — 둘 다 산문만 허용한다.
            let term_ok = match tokens.get(end_pos) {
                None => true,
                Some(t) => {
                    !t.quoted && matches!(t.text.to_ascii_lowercase().as_str(), "to" | "from" | ";")
                }
            };
            if term_ok {
                for name in buf {
                    if seen.insert(name.clone()) {
                        out.push(name);
                    }
                }
            }
        }
    }
    (out, unresolved)
}

/// `sql_relations`가 토큰을 한 번 훑어 미리 계산하는 문장·괄호 모양이다 — R1·R2가
/// 키워드마다 괄호 짝이나 문장 경계를 다시 훑으면 닫히지 않은 괄호가 반복되는
/// 입력에서 작업이 토큰 수의 제곱이 된다. 재귀 없이 스택으로 센다.
struct SqlShape {
    /// 토큰 → 문장 번호(인용되지 않은 `;`를 지날 때마다 1씩 는다).
    statement: Vec<usize>,
    /// 토큰 → 같은 문장 안에서 그 토큰을 감싼 가장 안쪽 `(` 위치(R1).
    enclosing: Vec<Option<usize>>,
    /// `(` 위치 → 짝 `)` 다음 위치(닫히지 않으면 토큰 수). `(`가 아닌 칸은 쓰지 않는다.
    close_after: Vec<usize>,
    /// 문장 번호 → 그 문장의 CTE 이름 비교 키(R2).
    ctes: Vec<BTreeSet<String>>,
    /// CTE 본문을 여는 `(` 위치 — 함수 인자 괄호가 아니다(R1).
    cte_bodies: BTreeSet<usize>,
}

/// 토큰 목록의 [`SqlShape`]를 계산한다 — 괄호·문장을 먼저 표시하고, 그 짝으로
/// CTE 정의의 열 목록 괄호를 건너뛰어 이름을 모은다.
fn sql_shape(tokens: &[SqlToken]) -> SqlShape {
    let mut shape = SqlShape {
        statement: vec![0; tokens.len()],
        enclosing: vec![None; tokens.len()],
        close_after: vec![tokens.len(); tokens.len()],
        ctes: Vec::new(),
        cte_bodies: BTreeSet::new(),
    };
    let statements = mark_parens(&mut shape, tokens);
    shape.ctes = vec![BTreeSet::new(); statements];
    mark_ctes(&mut shape, tokens);
    shape
}

/// 토큰마다 문장 번호와 감싼 괄호를, `(`마다 짝 `)` 다음 위치를 기록하고 문장 수를
/// 돌려준다. 짝은 텍스트 전체의 스택으로 찾는다 — `skip_parens`의 깊이 세기와 같은
/// 짝이고, 짝 없는 `)`는 건너뛴다. 감싼 괄호는 문장마다 새로 센다 — 닫히지 않은 함수
/// 괄호가 다음 문장의 FROM까지 삼키지 않게 한다.
fn mark_parens(shape: &mut SqlShape, tokens: &[SqlToken]) -> usize {
    let mut pairs: Vec<usize> = Vec::new(); // 텍스트 전체에서 아직 닫히지 않은 `(`
    let mut groups: Vec<usize> = Vec::new(); // 이 문장에서 아직 닫히지 않은 `(`
    let mut statement = 0;
    for (i, t) in tokens.iter().enumerate() {
        shape.statement[i] = statement;
        shape.enclosing[i] = groups.last().copied();
        if t.quoted {
            continue; // 인용 식별자는 기호가 아니다(`"("`라는 이름일 수 있다).
        }
        match t.text.as_str() {
            ";" => {
                statement += 1;
                groups.clear();
            }
            "(" => {
                pairs.push(i);
                groups.push(i);
            }
            ")" => {
                if let Some(open) = pairs.pop() {
                    shape.close_after[open] = i + 1;
                }
                groups.pop();
            }
            _ => {}
        }
    }
    statement + 1
}

/// 문장마다 CTE 이름 비교 키를 모은다(R2) — `WITH [RECURSIVE] name [(cols)] AS [NOT]
/// [MATERIALIZED] (`와 `, name [(cols)] AS [NOT] [MATERIALIZED] (`의 name이다. 본문을 여는
/// `(`도 기록한다 — MATERIALIZED 뒤 괄호를 함수 인자(R1)로 읽으면
/// `WITH d AS MATERIALIZED (DELETE FROM t …)`의 t를 잃는다.
fn mark_ctes(shape: &mut SqlShape, tokens: &[SqlToken]) {
    for i in 0..tokens.len() {
        let name = if token_is(tokens, i, "with") {
            if token_is(tokens, i + 1, "recursive") {
                i + 2
            } else {
                i + 1
            }
        } else if token_is(tokens, i, ",") {
            i + 1
        } else {
            continue;
        };
        if let Some(body) = cte_body(tokens, &shape.close_after, name) {
            shape.ctes[shape.statement[i]].insert(cte_key(&tokens[name]));
            shape.cte_bodies.insert(body);
        }
    }
}

/// `name` 위치에서 `name [(cols)] AS [NOT] [MATERIALIZED] (`가 시작하면 본문 `(` 위치를
/// 돌려준다. 열 목록 괄호는 미리 계산한 짝(`close_after`)으로 건너뛴다.
fn cte_body(tokens: &[SqlToken], close_after: &[usize], name: usize) -> Option<usize> {
    let tok = tokens.get(name)?;
    if !(is_name_token(tok) || (tok.quoted && !tok.text.is_empty())) {
        return None;
    }
    let mut k = name + 1;
    if token_is(tokens, k, "(") {
        k = close_after[k];
    }
    if !token_is(tokens, k, "as") {
        return None;
    }
    k += 1;
    if token_is(tokens, k, "not") {
        k += 1;
    }
    if token_is(tokens, k, "materialized") {
        k += 1;
    }
    token_is(tokens, k, "(").then_some(k)
}

/// CTE 이름과 한정자 없는 피연산자의 비교 키다(R2). 비인용 이름은 소문자로 접고
/// 인용 이름은 그대로 둔다 — PostgreSQL의 식별자 규칙이고 isthmus 참조 구현과 같다
/// (공통 계약은 대소문자가 다른 경우를 정하지 않는다).
fn cte_key(tok: &SqlToken) -> String {
    if tok.quoted {
        tok.text.clone()
    } else {
        tok.text.to_lowercase()
    }
}

impl SqlShape {
    /// i번째 토큰(FROM)이 함수 인자 괄호 바로 안에 있는지 본다(R1). 함수 인자 괄호는
    /// 바로 앞이 함수 이름이고 첫 토큰이 SELECT·WITH·VALUES(하위 질의)가 아닌 괄호다.
    /// 함수 이름은 절 키워드도 관계 키워드도 아닌 비인용 식별자이고, CTE 본문 괄호는
    /// 함수 인자가 아니다 — `AS (DELETE FROM t …)`·`MATERIALIZED (…)`의 FROM은 관계를 낸다.
    fn in_function_arguments(&self, tokens: &[SqlToken], i: usize) -> bool {
        let Some(open) = self.enclosing[i] else {
            return false;
        };
        if open == 0 || self.cte_bodies.contains(&open) {
            return false;
        }
        let callee = &tokens[open - 1];
        if !is_name_token(callee)
            || is_clause_word(&callee.text)
            || is_relation_keyword(&callee.text)
        {
            return false;
        }
        !["select", "with", "values"]
            .iter()
            .any(|w| token_is(tokens, open + 1, w))
    }

    /// j번째 토큰(한정자 없는 피연산자)이 같은 문장의 CTE 이름인지 본다(R2).
    fn is_cte(&self, tokens: &[SqlToken], j: usize) -> bool {
        self.ctes[self.statement[j]].contains(&cte_key(&tokens[j]))
    }
}

/// i번째 FROM이 `IS [NOT] DISTINCT FROM` 비교 연산자의 일부인지 본다(R3) — 바로 앞이
/// 인용되지 않은 distinct이고 그 앞이 is 또는 is not이다. `SELECT DISTINCT * FROM t`의
/// FROM은 관계를 연다.
fn is_distinct_from(tokens: &[SqlToken], i: usize) -> bool {
    let word_before = |steps: usize, word: &str| {
        i.checked_sub(steps)
            .is_some_and(|k| token_is(tokens, k, word))
    };
    word_before(1, "distinct")
        && (word_before(2, "is") || (word_before(2, "not") && word_before(3, "is")))
}

/// k번째 토큰이 인용되지 않은 `text`(단어는 대소문자 없이, 기호는 그대로)인지 본다 —
/// 범위 밖이면 false다.
fn token_is(tokens: &[SqlToken], k: usize, text: &str) -> bool {
    tokens
        .get(k)
        .is_some_and(|t| !t.quoted && t.text.eq_ignore_ascii_case(text))
}

/// GRANT/REVOKE의 권한 단어인지 본다 — `ON`이 관계 자리임을 확정하는 근거다.
/// "grant access on staging to the intern" 같은 산문은 권한 단어가 없어 막힌다.
fn is_grant_priv(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "select"
            | "insert"
            | "update"
            | "delete"
            | "truncate"
            | "references"
            | "trigger"
            | "execute"
            | "usage"
            | "create"
            | "connect"
            | "temporary"
            | "temp"
            | "maintain"
            | "all"
    )
}

/// `table` 토큰이 관계 키워드로 발화하는 문맥인지 본다 — 직전 비인용
/// 식별자가 DDL 동사(ALTER·DROP·CREATE·TRUNCATE·RENAME·LOCK 등)일 때만이다.
fn table_keyword_context(tokens: &[SqlToken], i: usize) -> bool {
    (0..i)
        .rev()
        .find(|&k| is_name_token(&tokens[k]))
        .is_some_and(|k| {
            matches!(
                tokens[k].text.to_ascii_lowercase().as_str(),
                "alter"
                    | "drop"
                    | "create"
                    | "truncate"
                    | "rename"
                    | "lock"
                    | "unlock"
                    | "describe"
                    | "desc"
                    | "analyze"
                    | "vacuum"
            )
        })
}

/// 관계 키워드와 이름 사이에 올 수 있는 수식어다 — `table`은 TRUNCATE
/// 뒤에서만 수식어다.
fn is_name_modifier(word: &str, after_truncate: bool) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "only" | "if" | "not" | "exists"
    ) || (after_truncate && word.eq_ignore_ascii_case("table"))
}

/// `(` 토큰부터 짝이 맞는 `)` 다음 위치를 돌려준다 — 닫히지 않으면 None.
fn skip_parens(tokens: &[SqlToken], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (k, t) in tokens.iter().enumerate().skip(start) {
        if t.quoted {
            continue;
        }
        if t.text == "(" {
            depth += 1;
        } else if t.text == ")" {
            depth -= 1;
            if depth == 0 {
                return Some(k + 1);
            }
        }
    }
    None
}

/// 관계 이름 위치에 올 수 없는 SQL 절 키워드다 — `FROM {} WHERE` 템플릿의
/// 빈 플레이스홀더 뒤 토큰이 관계명으로 오독되지 않게 한다.
/// (`table`은 이름으로 읽어야 해서 제외한다 — `UPDATE table SET` 참조.)
fn is_clause_word(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "where"
            | "set"
            | "on"
            | "group"
            | "order"
            | "by"
            | "having"
            | "limit"
            | "offset"
            | "union"
            | "intersect"
            | "except"
            | "values"
            | "returning"
            | "as"
            | "left"
            | "right"
            | "inner"
            | "outer"
            | "full"
            | "cross"
            | "natural"
            | "lateral"
            | "using"
            | "and"
            | "or"
            | "not"
            | "null"
            | "select"
            | "insert"
            | "delete"
            | "from"
            | "join"
            | "into"
            | "update"
            | "truncate"
            | "with"
            | "for"
            | "in"
            | "is"
            | "case"
            | "when"
            | "then"
            | "else"
            | "end"
            | "distinct"
            | "asc"
            | "desc"
            | "if"
            | "exists"
            | "only"
            | "between"
            | "like"
            | "to"
            | "grant"
            | "revoke"
            | "option"
            | "cascade"
            | "restrict"
            | "privileges"
    )
}

/// SQL 텍스트를 어휘로 나눈다 — 인용 식별자는 내용을 보존하고
/// 그 외엔 식별자 문자열과 단일 기호 토큰만 만든다.
///
/// 문자 단위로 읽는다. 바이트 단위로 0x80 이상을 모두 식별자 문자로 보면 NBSP·전각
/// 공백이 낀 `FROM\u{a0}users`가 한 식별자가 되어 관계를 조용히 놓친다.
///
/// PostgreSQL의 달러 인용(`$$ … $$`·`$tag$ … $tag$`)은 문자열이라 건너뛴다. `DO`·`AS`·`LANGUAGE x` 뒤의 것은 함수·
/// 블록 본문, PL/pgSQL `EXECUTE` 뒤의 것은 실행할 문장이라 안의 문장을 읽고, 앞뒤에 문장 경계(`;`)를 둔다.
fn lex_sql(text: &str) -> Vec<SqlToken> {
    lex_sql_noting(text, &mut Vec::new())
}

/// [`lex_sql`]과 같되 문자열로 건너뛴 달러 인용의 내용을 `skipped`에 넣는다.
fn lex_sql_noting<'t>(text: &'t str, skipped: &mut Vec<&'t str>) -> Vec<SqlToken> {
    let mut tokens = Vec::new();
    let mut it = text.char_indices().peekable();
    let closers = dollar_delimiters(text);
    let mut bodies: Vec<usize> = Vec::new(); // 열린 본문들의 닫는 구분자 위치
    while let Some((i, c)) = it.next() {
        let quote = (c == '$').then(|| dollar_delimiter(&text[i..])).flatten();
        if let Some(delimiter) = quote {
            let after = i + delimiter.len();
            while bodies.last().is_some_and(|&close| close < i) {
                bodies.pop(); // 본문 안의 문자열·주석이 닫는 구분자를 삼켰다.
            }
            let closes = bodies.last() == Some(&i);
            // 닫는 구분자가 뒤에 있을 때만 찾는다 — 닫히지 않은 인용이 이어지는 입력에서 원문을 거듭 훑지 않는다.
            let close = (!closes && closers.get(delimiter).is_some_and(|&last| last >= after))
                .then(|| text[after..].find(delimiter).map(|at| after + at))
                .flatten();
            let boundary = SqlToken {
                text: ";".to_string(),
                quoted: false,
                start: i,
                end: after,
            };
            let resume = match close {
                _ if closes => {
                    bodies.pop();
                    tokens.push(boundary);
                    Some(after)
                }
                Some(close) if bodies.len() < MAX_SQL_BODIES && opens_sql_body(&tokens) => {
                    bodies.push(close);
                    tokens.push(boundary);
                    Some(after)
                }
                Some(close) => {
                    skipped.push(&text[after..close]);
                    Some(close + delimiter.len())
                }
                None => None,
            };
            if let Some(resume) = resume {
                while it.next_if(|&(j, _)| j < resume).is_some() {}
                continue;
            }
        }
        match c {
            '"' | '`' | '[' => {
                let close = if c == '[' { ']' } else { c };
                let body = i + c.len_utf8();
                let (mut end, mut after) = (text.len(), text.len());
                for (j, d) in it.by_ref() {
                    if d == close {
                        end = j;
                        after = j + d.len_utf8();
                        break;
                    }
                }
                tokens.push(SqlToken {
                    text: text[body..end].to_string(),
                    quoted: true,
                    start: i,
                    end: after,
                });
            }
            _ if is_ident_start(c) => {
                let mut end = i + c.len_utf8();
                while let Some(&(j, d)) = it.peek() {
                    if !is_ident_part(d) {
                        break;
                    }
                    end = j + d.len_utf8();
                    it.next();
                }
                tokens.push(SqlToken {
                    text: text[i..end].to_string(),
                    quoted: false,
                    start: i,
                    end,
                });
            }
            '-' if matches!(it.peek(), Some(&(_, '-'))) => {
                for (_, d) in it.by_ref() {
                    if d == '\n' {
                        break;
                    }
                }
            }
            '/' if matches!(it.peek(), Some(&(_, '*'))) => {
                it.next();
                let mut prev = ' ';
                for (_, d) in it.by_ref() {
                    if prev == '*' && d == '/' {
                        break;
                    }
                    prev = d;
                }
            }
            '\'' => {
                // 문자열 리터럴은 이름이 아니다 — '' 와 \' 는 escape다.
                while let Some((_, d)) = it.next() {
                    if d == '\\' {
                        it.next();
                    } else if d == '\'' {
                        if matches!(it.peek(), Some(&(_, '\''))) {
                            it.next();
                        } else {
                            break;
                        }
                    }
                }
            }
            // `;`는 문장 경계다 — 다중 문장 리터럴의 머리 동사 추적에 쓴다.
            // 플레이스홀더 기호(`{}`·`$n`·`?`·`:name`·`@`)도 남긴다 — 관계
            // 자리에 오면 읽히지 않는 피연산자로 미해석을 세야 하기 때문이다.
            '.' | ',' | '(' | ')' | ';' | '{' | '}' | '$' | '?' | ':' | '@' => {
                tokens.push(SqlToken {
                    text: c.to_string(),
                    quoted: false,
                    start: i,
                    end: i + 1,
                });
            }
            // 공백(유니코드 공백 포함)과 그 밖의 기호는 어휘를 가를 뿐이다.
            _ => {}
        }
    }
    tokens
}

/// 달러 인용 본문을 겹쳐 읽는 깊이 — 함수 본문 안의 `DO` 블록까지 읽고, 더 깊은 것은 문자열로 건너뛴다.
const MAX_SQL_BODIES: usize = 4;

/// `text`가 달러 인용 구분자(`$$`, `$tag$`)로 시작하면 그 구분자다. 태그는 식별자라 숫자로 시작하지 않는다 —
/// `$1`은 바인드 자리다.
fn dollar_delimiter(text: &str) -> Option<&str> {
    let tag = &text[1..];
    let end = tag.find(|c: char| c == '$' || !is_ident_part(c))?;
    let starts = !tag.starts_with(char::is_numeric);
    (tag[end..].starts_with('$') && starts).then(|| &text[..end + 2])
}

/// 원문의 달러 인용 구분자 → 마지막으로 나오는 위치.
fn dollar_delimiters(text: &str) -> BTreeMap<&str, usize> {
    text.match_indices('$')
        .filter_map(|(at, _)| Some((dollar_delimiter(&text[at..])?, at)))
        .collect()
}

/// 지금까지의 어휘 뒤에 오는 달러 인용이 코드인가 — `DO $$`, `… AS $$`, `DO LANGUAGE plpgsql $$`, PL/pgSQL의
/// `EXECUTE $q$`·`EXECUTE format($q$`.
fn opens_sql_body(tokens: &[SqlToken]) -> bool {
    let last = tokens.len().wrapping_sub(1);
    token_is(tokens, last, "do")
        || token_is(tokens, last, "as")
        || token_is(tokens, last.wrapping_sub(1), "language")
        || token_is(tokens, last, "execute")
        || token_is(tokens, last, "(")
            && token_is(tokens, last.wrapping_sub(1), "format")
            && token_is(tokens, last.wrapping_sub(2), "execute")
}

/// 이름 `tokens[start..end]`가 보간 자리나 열린 리터럴 경계와 맞닿았는가.
fn is_glued(text: &str, tokens: &[SqlToken], start: usize, end: usize, open: Open) -> bool {
    let (first, last) = (&tokens[start], &tokens[end - 1]);
    let before = text[..first.start].chars().next_back();
    let after = text[last.end..].chars().next();
    tokens[start..end]
        .iter()
        .any(|t| t.quoted && t.text.contains(['{', '}']))
        || before == Some('}')
        || matches!(after, Some('{' | '%'))
        || (open.start && first.start == 0)
        || (open.end && last.end == text.len())
        // 한정자 뒤가 이름이 아니다(`tenant.{t}`, 리터럴 끝의 `tenant.`).
        || tokens.get(end).is_some_and(|t| !t.quoted && t.text == ".")
}

/// `ident(.ident)*` 한정 이름을 읽어 (이름, 다음 위치)를 돌려준다.
fn read_qualified_name(tokens: &[SqlToken], start: usize) -> Option<(String, usize)> {
    let first = tokens.get(start)?;
    if first.quoted {
        if first.text.is_empty() {
            return None;
        }
    } else if !is_name_token(first) || is_clause_word(&first.text) {
        // 절 키워드(WHERE·SET·AS …)는 이름이 아니다 — `FROM {} WHERE`의
        // where 같은 토큰이 관계명으로 읽히지 않게 한다.
        return None;
    }
    let mut name = escape_segment(first);
    let mut i = start + 1;
    while i + 1 < tokens.len() && tokens[i].text == "." && !tokens[i].quoted {
        let next = &tokens[i + 1];
        if !next.quoted && (!is_name_token(next) || is_clause_word(&next.text)) {
            break;
        }
        name.push('.');
        name.push_str(&escape_segment(next));
        i += 2;
    }
    Some((name, i))
}

/// 인용 세그먼트의 `%`와 `.`을 escape한다 — `"a.b"` 같은 한 식별자가
/// 한정자로 오독되지 않게 하고, escape 문자 자체의 충돌을 막는다.
/// 비인용 세그먼트는 점을 담을 수 없어 `%`만 escape한다.
fn escape_segment(tok: &SqlToken) -> String {
    if tok.quoted {
        tok.text.replace('%', "%25").replace('.', "%2E")
    } else {
        tok.text.replace('%', "%25")
    }
}

/// 한정 이름의 각 세그먼트를 escape해 합친다 — 어트리뷰트·매크로에서
/// 온 이름도 `.`가 한정자인 계약과 같게 맞춘다.
fn escape_qualified(name: &str) -> String {
    name.split('.')
        .map(|seg| seg.replace('%', "%25").replace('.', "%2E"))
        .collect::<Vec<_>>()
        .join(".")
}

/// 이름 문자열 그대로를 한 세그먼트로 escape한다 — `table_name = "a.b"`
/// 같은 문자열 값은 한정자가 아니라 한 식별자다.
fn escape_name(name: &str) -> String {
    name.replace('%', "%25").replace('.', "%2E")
}

/// snake_case 변환이다 — sea-orm이 어트리뷰트 없는 필드를 컬럼으로
/// 매핑하는 규약과 맞춘다(연속 대문자는 한 단어로 묶는다).
fn to_snake_case(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        if c.is_uppercase() && i > 0 {
            let after_lower = chars[i - 1].is_lowercase() || chars[i - 1].is_ascii_digit();
            let word_start =
                chars[i - 1].is_uppercase() && chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if after_lower || word_start {
                out.push('_');
            }
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// 비인용 토큰이 식별자인지 본다 — 기호·빈 문자열은 아니다.
fn is_name_token(tok: &SqlToken) -> bool {
    !tok.quoted && tok.text.chars().next().is_some_and(is_ident_start)
}

/// SQL 식별자 시작 문자인지 본다 — 유니코드 글자는 식별자다(공백·구두점은 아니다).
fn is_ident_start(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphabetic()
}

/// SQL 식별자의 이어지는 문자인지 본다.
fn is_ident_part(c: char) -> bool {
    is_ident_start(c) || c.is_alphanumeric()
}

/// bridge-facts 계약이 요구하는 RFC 3339 UTC 타임스탬프를 만든다.
/// 달력 변환은 외부 의존 없이 표준 civil 알고리즘으로 처리한다.
/// 지금 시각의 계약 타임스탬프 — 순회 문서의 generatedAt도 같은 문법을 쓴다.
pub fn rfc3339_utc_now() -> String {
    rfc3339_utc(std::time::SystemTime::now())
}

/// SystemTime을 RFC 3339 UTC 문자열로 변환한다 — GRAPH-EXCHANGE가 정한 밀리초 세
/// 자리(`YYYY-MM-DDTHH:mm:ss.SSSZ`)다. 초 단위로 내면 같은 초 안에 만든 문서의 순서를
/// 시각 문자열로 가를 수 없다. 밀리초 아래는 버린다(반올림하면 초가 올라갈 수 있다).
fn rfc3339_utc(t: std::time::SystemTime) -> String {
    let since_epoch = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = since_epoch.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        since_epoch.subsec_millis()
    )
}

/// Unix 일수를 그레고리력 (year, month, day)로 변환한다 — Howard Hinnant의
/// civil_from_days 알고리즘이다.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SQL 렉서·관계 추출의 표 테스트 — gartograph의 schema_test.go와
    /// 같은 경계를 검증한다.
    #[test]
    fn sql_table_valued_functions_are_not_relations() {
        assert_eq!(
            sql_relations("SELECT * FROM pragma_table_info('t')"),
            (vec![], true)
        );
        assert_eq!(
            sql_relations("SELECT * FROM users JOIN main.pragma_table_info('t') p ON true"),
            (vec!["users".into()], true)
        );
        assert_eq!(
            sql_relations("SELECT * FROM pragma_table_info('t') AS p, users"),
            (vec!["users".into()], true)
        );
    }

    /// `COPY`의 관계는 동사 바로 뒤 이름이고 `FROM`·`TO` 뒤는 데이터의 자리다. 질의를 내보내는 형태는 질의의
    /// 관계를 읽고, `COPY`가 아닌 문장의 `FROM`은 그대로다.
    #[test]
    fn sql_copy_reads_its_target_not_its_data_source() {
        let cases: &[(&str, &[&str], bool)] = &[
            ("COPY w1 FROM STDIN", &["w1"], false),
            (
                "copy app.users (id, name) from stdin with (format csv)",
                &["app.users"],
                false,
            ),
            ("COPY orders TO STDOUT", &["orders"], false),
            ("COPY \"Order\" FROM '/tmp/x.csv'", &["Order"], false),
            ("COPY INTO t FROM @stage", &["t"], false),
            ("COPY INTO app.t (a, b) FROM 's3://b/x'", &["app.t"], false),
            // 내보내기는 `FROM` 뒤가 관계고 위치는 관계도 읽지 못한 자리도 아니다.
            ("COPY INTO 's3://b/x' FROM t1", &["t1"], false),
            (
                "COPY INTO @stage/x FROM t1 FILE_FORMAT = (TYPE = CSV)",
                &["t1"],
                false,
            ),
            ("COPY INTO @%t2 FROM (SELECT a FROM t1)", &["t1"], false),
            (
                "COPY INTO @s FROM t1; COPY t2 FROM STDIN",
                &["t1", "t2"],
                false,
            ),
            // 옛 문법의 `BINARY`는 이름 앞의 수식어다 — 이름이 뒤따르지 않으면 테이블 이름이다.
            ("COPY BINARY t FROM STDIN", &["t"], false),
            ("COPY BINARY \"Order\" TO STDOUT", &["Order"], false),
            ("COPY BINARY {} FROM STDIN", &[], true),
            ("COPY binary FROM STDIN", &["binary"], false),
            ("COPY binary (a) TO STDOUT", &["binary"], false),
            ("COPY binary.t TO STDOUT", &["binary.t"], false),
            (
                "COPY (SELECT id FROM t1 JOIN t2 ON true) TO STDOUT",
                &["t1", "t2"],
                false,
            ),
            ("COPY {} FROM STDIN", &[], true),
            ("COPY a FROM STDIN; SELECT * FROM b", &["a", "b"], false),
            ("SELECT copy FROM t", &["t"], false),
        ];
        for (sql, names, unresolved) in cases {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            assert_eq!(sql_relations(sql), (names, *unresolved), "{sql}");
        }
    }

    /// 맥락 없는 리터럴에서도 `COPY`의 클라이언트 형태는 SQL이고, 같은 낱말의 산문은 아니다.
    #[test]
    fn copy_statements_are_told_from_prose() {
        for sql in [
            "COPY users (id, name) FROM STDIN WITH (FORMAT csv)",
            "copy users to stdout",
            "COPY {} FROM STDIN BINARY",
            "COPY BINARY users FROM STDIN",
            "COPY binary FROM STDIN",
            "COPY (SELECT id FROM users) TO STDOUT",
        ] {
            assert!(looks_like_sql(sql, false), "{sql}");
        }
        for prose in [
            "Copy the file from disk",
            "copy files from {} to {}",
            "Copy (optional) to clipboard",
            "copy {",
            "copy",
        ] {
            assert!(!looks_like_sql(prose, false), "{prose}");
        }
    }

    /// 달러 인용은 문자열이다 — 함수·`DO` 본문만 안의 문장을 읽는다. 바인드 자리와 이름 안의 `$`는 인용이 아니다.
    #[test]
    fn sql_dollar_quotes_are_strings_except_code_bodies() {
        let cases: &[(&str, &[&str])] = &[
            ("SELECT $q$hello FROM nope$q$ FROM t1", &["t1"]),
            ("SELECT $$it's FROM nope$$ FROM t1", &["t1"]),
            ("SELECT $a$ $b$ FROM nope $b$ $a$ FROM t1", &["t1"]),
            ("DO $$ BEGIN DELETE FROM t1; END $$", &["t1"]),
            ("DO LANGUAGE plpgsql $x$ BEGIN DELETE FROM t1; END $x$", &["t1"]),
            (
                "CREATE FUNCTION f() RETURNS int AS $$ SELECT a FROM t1 $$ LANGUAGE sql; SELECT 1 FROM t2",
                &["t1", "t2"],
            ),
            (
                "CREATE FUNCTION f() RETURNS void AS $$ BEGIN EXECUTE $q$ DELETE FROM t1 $q$; UPDATE t2 SET a = 1; END $$ LANGUAGE plpgsql",
                &["t1", "t2"],
            ),
            (
                "DO $$ BEGIN EXECUTE format($q$ DELETE FROM t1 WHERE a = %L $q$, x); END $$",
                &["t1"],
            ),
            ("SELECT execute, $q$ x FROM nope $q$ FROM t1", &["t1"]),
            ("SELECT * FROM t1 WHERE a = $1 AND b = $2", &["t1"]),
            ("SELECT * FROM a$b$c JOIN t1 ON true", &["a$b$c", "t1"]),
            ("SELECT $open$ x FROM t1", &["t1"]),
        ];
        for (sql, names) in cases {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            assert_eq!(sql_relations(sql).0, names, "{sql}");
        }
        // 문자열로 건너뛴 인용이 SQL 문장이면 읽지 못한 문장으로 센다 — 산문은 세지 않는다.
        for (sql, unresolved) in [
            ("SELECT cron.schedule('j', $$DELETE FROM logs$$)", true),
            ("SELECT $$hello FROM nope$$ FROM t1", false),
            ("DO $$ BEGIN DELETE FROM t1; END $$", false),
        ] {
            assert_eq!(sql_relations(sql).1, unresolved, "{sql}");
        }
        // 겹친 본문과 닫히지 않은 인용이 많아도 끝난다.
        let nested: String = (0..20_000).map(|i| format!("DO $t{i}$ ")).collect();
        assert!(lex_sql(&nested).len() >= 20_000);
    }

    #[test]
    fn sql_relations_reads_keywords_and_lists() {
        let cases: &[(&str, &[&str])] = &[
            ("SELECT * FROM users", &["users"]),
            (
                "select id from public.users u join orders o",
                &["public.users", "orders"],
            ),
            ("INSERT INTO app.events (id) VALUES (1)", &["app.events"]),
            ("UPDATE sessions SET seen = 1", &["sessions"]),
            ("DELETE FROM audit_log", &["audit_log"]),
            ("FROM a, b, c.x", &["a", "b", "c.x"]),
            // 별칭이 붙은 쉼표 목록도 모두 읽는다.
            ("FROM users u, orders o", &["users", "orders"]),
            ("FROM a AS x, b", &["a", "b"]),
            // 서브쿼리 안쪽은 그 안의 키워드가 읽고 목록은 이어진다 —
            // 안쪽 이름이 스캔 순서상 뒤에 나온다(최종 출력은 위치·이름으로 정렬).
            ("FROM (SELECT * FROM a) t, b", &["b", "a"]),
            (
                "FROM a JOIN (SELECT 1) x ON x.i = a.i JOIN b ON true",
                &["a", "b"],
            ),
            // 인용 식별자는 한 세그먼트 — 점을 담으면 escape된다.
            (r#"FROM "a.b"."c""#, &["a%2Eb.c"]),
            (r#"FROM `schema`.`table`"#, &["schema.table"]),
            // 주석·문자열 리터럴은 이름이 아니다.
            ("SELECT 'x' -- from fake\nFROM real_t", &["real_t"]),
            ("SELECT 'it''s' FROM logs", &["logs"]),
            ("/* join fake */ INSERT INTO t2 SELECT 1", &["t2"]),
            // TRUNCATE TABLE의 TABLE은 수식어다.
            ("TRUNCATE TABLE events", &["events"]),
            ("TRUNCATE events", &["events"]),
            // UPDATE 문의 table은 진짜 관계 이름일 수 있다.
            ("UPDATE table SET x = 1", &["table"]),
            ("SELECT set FROM table", &["table"]),
            // 산문 속 키워드 모양은 관계가 아니다.
            ("please update the config", &[]),
            ("merged the branch into main", &[]),
            ("upsert ... on conflict do update set x = 1", &[]),
            // 수식어 건너뛰기.
            ("SELECT * FROM ONLY users", &["users"]),
            ("DROP TABLE IF EXISTS legacy", &["legacy"]),
            ("CREATE TABLE IF NOT EXISTS fresh (id int)", &["fresh"]),
            // `;`로 갈린 뒤 문장의 머리 동사도 같은 규칙으로 연다.
            ("SELECT 1; UPDATE users SET x = 1", &["users"]),
            ("SELECT 1; TRUNCATE sessions", &["sessions"]),
            // GRANT/REVOKE의 ON은 관계 자리 — 그 문장의 FROM은 주체 자리다.
            ("GRANT SELECT ON t TO r", &["t"]),
            ("REVOKE SELECT ON t FROM r", &["t"]),
            // ON 뒤의 객체 종류어는 수식어다 — 이름이 관계다.
            ("GRANT SELECT ON TABLE metrics TO r", &["metrics"]),
            ("GRANT SELECT ON a, b TO r", &["a", "b"]),
            // 테이블이 아닌 권한 객체는 관계가 아니다 — 조용히 삼킨다.
            ("GRANT USAGE ON SEQUENCE seq TO r", &[]),
            ("GRANT EXECUTE ON FUNCTION f(int) TO r", &[]),
            ("GRANT ALL ON SCHEMA s TO r", &[]),
            ("GRANT SELECT ON ALL TABLES IN SCHEMA s TO r", &[]),
            ("REVOKE ALL ON DATABASE d FROM r", &[]),
            // 권한 단어 없는 산문의 grant/on은 관계가 아니다.
            ("grant access on staging-db to the intern", &[]),
            ("revoke permission on friday", &[]),
            // 권한 단어가 있어도 피연산자 뒤에 TO/FROM/WITH/;/끝이 없으면
            // 산문이다 — "on the report"는 이름이 쉼표 없이 이어진다.
            ("grant select on the report to auditors", &[]),
            ("grant select on staging to the team", &["staging"]),
            (
                "revoke insert on public.sessions from r",
                &["public.sessions"],
            ),
            // CREATE INDEX·TRIGGER·POLICY의 ON 대상도 관계다 — RULE의
            // ON은 이벤트 자리라 관계가 아니다.
            ("CREATE UNIQUE INDEX i ON users (email)", &["users"]),
            ("CREATE TRIGGER tr ON audit AFTER UPDATE", &["audit"]),
            ("CREATE POLICY p ON orders", &["orders"]),
            ("CREATE RULE r AS ON INSERT TO emp DO INSTEAD NOTHING", &[]),
            // 다른 문장의 ON은 조인 조건이다 — 관계가 아니다.
            ("SELECT * FROM a ON CONFLICT DO NOTHING", &["a"]),
            // `;` 너머의 단어를 앞 문장의 근거로 쓰지 않는다.
            ("select columns; update the readme; set up CI next", &[]),
            ("SELECT 1; sign into the portal", &[]),
            // FROM 없는 SQL은 관계 없음.
            ("SELECT 1", &[]),
            ("VALUES (1, 2)", &[]),
        ];
        for (sql, want) in cases {
            assert_eq!(&sql_relations(sql).0, want, "sql: {sql}");
        }
    }

    /// 관계 자리가 비리터럴(플레이스홀더)이면 미해석으로 센다 —
    /// 사실 없이 조용히 넘기면 isthmus가 "참조 없음"으로 읽는다.
    #[test]
    fn sql_relations_flags_unresolved_operands() {
        assert_eq!(
            sql_relations("DELETE FROM {} WHERE id = $1"),
            (vec![], true)
        );
        assert_eq!(sql_relations("INSERT INTO {} VALUES (1)"), (vec![], true));
        // 괄호 피연산자(서브쿼리)는 미해석이 아니다 — 안쪽은 따로 읽힌다.
        assert_eq!(
            sql_relations("FROM (SELECT * FROM a) t"),
            (vec!["a".to_string()], false)
        );
    }

    /// `sql_relations` 결과를 순서 없는 집합으로 대조한다 — 공통 사례의 relations는
    /// 집합이고(순서·중복은 생산자 규칙), 미해석 근거 유무는 따로 본다.
    fn assert_relation_set(label: &str, sql: &str, want: &[&str], want_unresolved: bool) {
        let (got, unresolved) = sql_relations(sql);
        let got: BTreeSet<&str> = got.iter().map(String::as_str).collect();
        let want: BTreeSet<&str> = want.iter().copied().collect();
        assert_eq!(got, want, "{label}: {sql}");
        assert_eq!(unresolved, want_unresolved, "{label} unresolved: {sql}");
    }

    /// 계열 공통 사례(D2 — R1 함수 인자 안의 FROM, R2 같은 문장의 CTE 이름, R3
    /// IS [NOT] DISTINCT FROM)다. 7개 persistence 생산자와 isthmus가 같은 SQL·같은 기대값을 쓰도록
    /// 벤더링한 isthmus 공유 벡터 `conformance/sql-relations.json`을 그대로 읽는다 — 손으로 옮긴
    /// 사본은 벡터가 바뀌어도 드리프트 감시(`conformance.lock`)에 걸리지 않았다. relations는 순서·중복
    /// 없는 집합으로 대조한다. 자리표시자·테이블 값 함수가 없는 SQL이라 미해석 근거(dynamic 사실)도
    /// 없어야 한다 — 이것은 벡터 밖의 rustograph 기대다.
    #[test]
    fn sql_relations_follow_shared_family_cases() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/conformance/sql-relations.json"
        );
        let suite: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("vendored vector"))
                .expect("vector json");
        let cases = suite["cases"].as_array().expect("cases");
        let producer: Vec<&serde_json::Value> = cases
            .iter()
            .filter(|c| {
                c["appliesTo"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|t| t == "producer"))
            })
            .collect();
        // 조용히 줄지 않게 — 재벤더링 때 수를 확인한다.
        assert_eq!(producer.len(), 14);
        for c in producer {
            let id = c["id"].as_str().expect("case id");
            let sql = c["input"]["sql"].as_str().expect("case sql");
            let want: Vec<&str> = c["expect"]["relations"]
                .as_array()
                .expect("relations")
                .iter()
                .map(|r| r.as_str().expect("relation name"))
                .collect();
            assert_relation_set(id, sql, &want, false);
        }
    }

    /// 세 공통 규칙의 경계다 — 규칙 문구를 이 스캐너에 맞게 좁힌 해석(CTE 본문 괄호는
    /// 함수 인자가 아님, `;`마다 괄호 문맥을 새로 셈, CTE 이름 대소문자 비교)과 기존 규칙의
    /// 보존을 고정한다.
    #[test]
    fn sql_relations_keep_shared_rule_boundaries() {
        // R1: CTE 본문 괄호(`AS (`·`MATERIALIZED (`)는 함수 인자가 아니다 — DML 본문의 관계는 남는다.
        let r1: &[(&str, &[&str], bool)] = &[
            (
                "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
                &["t"],
                false,
            ),
            (
                "WITH d AS MATERIALIZED (DELETE FROM t RETURNING *) SELECT * FROM d",
                &["t"],
                false,
            ),
            // 함수 인자 괄호 바로 안의 FROM만 막는다 — 그 안의 하위 질의는 관계를 낸다.
            (
                "SELECT EXTRACT(YEAR FROM (SELECT max(ts) FROM t)) FROM u",
                &["t", "u"],
                false,
            ),
            (
                "SELECT COALESCE((SELECT max(id) FROM users), 0) FROM orders",
                &["users", "orders"],
                false,
            ),
            // 함수 인자 FROM 뒤는 관계 자리가 아니다 — 읽지 못한 근거로도 세지 않는다.
            // 바깥 FROM의 자리표시자는 그대로 미해석이다.
            (
                "SELECT SUBSTRING(name FROM 'x') FROM users",
                &["users"],
                false,
            ),
            ("SELECT EXTRACT(YEAR FROM ts) FROM {}", &[], true),
            // 관계 키워드(`table`)는 함수 이름이 아니다 — 뒤 괄호는 열 목록 자리다.
            ("INSERT INTO table (id FROM x)", &["table", "x"], false),
            // 닫히지 않은 함수 괄호가 다음 문장의 FROM까지 삼키지 않는다.
            ("SELECT EXTRACT(YEAR; SELECT * FROM t", &["t"], false),
        ];
        // R2: 비인용 이름은 대소문자 없이, 인용 이름은 쓴 그대로 비교한다. 한정 이름은
        // CTE가 아니다. 규칙이 문장 단위라 같은 이름 테이블을 읽는 본문의 관계도 사라진다.
        let r2: &[(&str, &[&str], bool)] = &[
            ("WITH Recent AS (SELECT 1) SELECT * FROM RECENT", &[], false),
            (
                r#"WITH "recent" AS (SELECT 1) SELECT * FROM recent"#,
                &[],
                false,
            ),
            (
                r#"WITH "Recent" AS (SELECT 1) SELECT * FROM recent"#,
                &["recent"],
                false,
            ),
            (
                "WITH recent AS (SELECT 1) SELECT * FROM s.recent",
                &["s.recent"],
                false,
            ),
            (
                "WITH users AS (SELECT * FROM users WHERE active) SELECT * FROM users",
                &[],
                false,
            ),
        ];
        // R3: IS [NOT] 없는 DISTINCT 뒤 FROM은 관계를 연다. 비교 피연산자 자리의
        // 자리표시자는 관계도 미해석 근거도 아니고, 관계 자리(`FROM {}`)의 것은 그대로
        // 미해석이다.
        let r3: &[(&str, &[&str], bool)] = &[
            ("SELECT DISTINCT * FROM t", &["t"], false),
            (
                "SELECT * FROM events WHERE kind IS DISTINCT FROM $1",
                &["events"],
                false,
            ),
            (
                "SELECT * FROM events WHERE kind IS DISTINCT FROM ?",
                &["events"],
                false,
            ),
            ("SELECT * FROM {} WHERE a IS DISTINCT FROM b", &[], true),
            // 기존 규칙 보존: upsert의 `ON CONFLICT .. DO UPDATE SET`은 관계가 아니다.
            (
                "INSERT INTO t (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET x = 1",
                &["t"],
                false,
            ),
        ];
        for (label, group) in [("R1", r1), ("R2", r2), ("R3", r3)] {
            for (sql, want, unresolved) in group {
                assert_relation_set(label, sql, want, *unresolved);
            }
        }
    }

    #[test]
    fn looks_like_sql_requires_a_statement_shaped_head() {
        for sql in [
            "select 1",
            "(SELECT a FROM t) UNION (SELECT a FROM u)",
            "WITH x AS (SELECT 1) DELETE FROM t",
            "UPDATE t SET x = 1",
            "TRUNCATE t",
            "TRUNCATE TABLE ONLY a.t, b RESTART IDENTITY CASCADE",
            "TRUNCATE {}",
            "INSERT OR IGNORE INTO t VALUES (1)",
            "DELETE FROM t",
            "CREATE TABLE IF NOT EXISTS t (id int)",
            "create unique index i on t (id)",
            "DROP TABLE t",
            "LOCK TABLE t",
            "EXPLAIN ANALYZE SELECT * FROM t",
            "GRANT SELECT ON t TO r",
            // 쿼리 빌더에 이어 붙이는 조각 — 안에 온전한 SELECT … FROM이 있다.
            " AND id IN (SELECT id FROM other)",
            "UNION SELECT * FROM archive",
            // 암묵 별칭 — FROM 뒤에 SQL로만 읽히는 근거가 있다.
            "SELECT id userid FROM active_users WHERE id IS NOT NULL",
            "SELECT id userid FROM active_users WHERE id = $1",
            "select id userid from active_users order by id",
            "SELECT id userid FROM active_users u JOIN teams t ON true",
            "SELECT id userid FROM active_users WHERE id IN (1, 2)",
            "SELECT id userid FROM active_users LIMIT 10",
            "SELECT DISTINCT id userid FROM active_users GROUP BY id",
        ] {
            assert!(looks_like_sql(sql, false), "{sql}");
        }
        // 동사가 있어도 문장 머리 구조가 아니면 산문이다.
        for prose in [
            "from the beginning",
            "please update the config",
            "Failed to delete file from disk",
            "could not create user from payload",
            "cannot lock table settings",
            "Create a new session from credentials",
            "Delete the file from disk",
            "Insert a row and move on",
            "Truncate the output at 80 chars",
            "Analyze the data from logs",
            "Select an item from the list",
            "Select one item from menu",
            "Select a file from disk where it exists",
            "Select any card from deck in order",
            "Delete file from disk",
            "with great power comes great responsibility",
            "and then select the best from the rest, said nobody: no",
            "",
        ] {
            assert!(
                !looks_like_sql(prose, false) || prose.starts_with("and then"),
                "{prose}"
            );
        }
        // 앞이 다른 값과 이어진 조각은 머리 동사를 요구하지 않는다.
        assert!(looks_like_sql(" x WHERE id IN (SELECT id FROM t)", true));
        assert!(!looks_like_sql(" from disk", true));
    }

    #[test]
    fn interpolated_names_are_not_static_relations() {
        // (SQL, 정적 관계, 읽지 못한 피연산자가 있는가)
        let cases: &[(&str, &[&str], bool)] = &[
            (
                "SELECT * FROM tenant.{t} JOIN stable ON true",
                &["stable"],
                true,
            ),
            ("SELECT * FROM logs_{t}", &[], true),
            ("SELECT * FROM logs_{}", &[], true),
            ("SELECT * FROM {t}_users", &[], true),
            ("SELECT * FROM {schema}.users", &[], true),
            ("SELECT * FROM \"logs_{t}\" JOIN ok ON true", &["ok"], true),
            ("SELECT * FROM users_%s", &[], true),
            ("SELECT * FROM users u JOIN {t} ON true", &["users"], true),
            // 맞닿지 않은 보간은 이름을 바꾸지 않는다.
            ("SELECT * FROM users WHERE id = {id}", &["users"], false),
            ("SELECT {cols} FROM users", &["users"], false),
        ];
        for (sql, want, want_unresolved) in cases {
            let (got, unresolved) = sql_relations(sql);
            assert_eq!(&got, want, "{sql}");
            assert_eq!(unresolved, *want_unresolved, "{sql}");
        }
        // 열린 경계에 닿은 이름도 이름의 일부다.
        let open_end = Open {
            start: false,
            end: true,
        };
        assert_eq!(
            sql_relations_open("SELECT * FROM logs_", open_end),
            (vec![], true)
        );
        assert_eq!(
            sql_relations_open("SELECT * FROM a JOIN app.", open_end),
            (vec!["a".to_string()], true)
        );
        assert_eq!(
            sql_relations_open("SELECT * FROM logs ", open_end),
            (vec!["logs".to_string()], false)
        );
        assert_eq!(
            sql_relations_open("SELECT * FROM logs_", Open::default()),
            (vec!["logs_".to_string()], false)
        );
    }

    #[test]
    fn cte_followed_by_dml_keeps_the_write_target() {
        let cases: &[(&str, &[&str])] = &[
            (
                "WITH ids AS (SELECT id FROM staging) UPDATE users SET active = true WHERE id IN (SELECT id FROM ids)",
                &["staging", "users"],
            ),
            (
                "WITH a AS (SELECT 1), b (x) AS (SELECT id FROM src) UPDATE ONLY t SET x = 1",
                &["src", "t"],
            ),
            (
                "WITH moved AS (UPDATE jobs SET done = true RETURNING id) SELECT id FROM moved",
                &["jobs"],
            ),
            (
                "WITH ids AS (SELECT id FROM staging) INSERT INTO users SELECT id FROM ids",
                &["staging", "users"],
            ),
            (
                "WITH ids AS (SELECT id FROM staging) DELETE FROM users WHERE id IN (SELECT id FROM ids)",
                &["staging", "users"],
            ),
            // 대조군: upsert의 DO UPDATE SET은 새 문장이 아니다.
            (
                "INSERT INTO t (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET n = 1",
                &["t"],
            ),
        ];
        for (sql, want) in cases {
            assert_eq!(&sql_relations(sql).0, want, "{sql}");
        }
    }

    #[test]
    fn unicode_whitespace_separates_sql_words() {
        for space in ['\u{a0}', '\u{3000}', '\u{2003}', '\u{85}'] {
            let sql = format!("SELECT{space}*{space}FROM{space}users{space}u");
            assert_eq!(sql_relations(&sql).0, ["users"], "{space:?}");
            assert!(looks_like_sql(&sql, false), "{space:?}");
        }
        // 유니코드 글자는 식별자다.
        assert_eq!(sql_relations("SELECT * FROM 사용자").0, ["사용자"]);
        // 스마트 따옴표·구두점은 이름에 붙지 않는다.
        assert_eq!(sql_relations("SELECT * FROM users\u{2019}").0, ["users"]);
    }

    /// dynamic 채널 요약 — 공백류는 한 칸으로 접히고(NEL·U+2028/2029·NBSP 포함),
    /// 나머지 제어 문자는 공백 연속을 끊지 않고 사라지며, 비면 `<dynamic>`이다.
    #[test]
    fn dynamic_channel_folds_whitespace_and_drops_controls() {
        let cases = [
            ("a\n  b\tc", "a b c"),
            ("  lead and trail \r\n", "lead and trail"),
            ("x\u{85}y\u{2028}z\u{2029}w\u{a0}v", "x y z w v"),
            ("a\u{1}b\u{7f}c\u{9f}d", "abcd"),
            ("a \u{1} b", "a b"),
            ("\u{1}a", "a"),
            ("한글\n😀", "한글 😀"),
            ("<unparsed macro argument>", "<unparsed macro argument>"),
            ("", "<dynamic>"),
            (" \n\t\u{85} ", "<dynamic>"),
            ("\u{1}\u{9b}", "<dynamic>"),
        ];
        for (text, want) in cases {
            assert_eq!(dynamic_channel(text), want, "{text:?}");
        }
    }

    #[test]
    fn snake_case_matches_sea_orm_convention() {
        assert_eq!(to_snake_case("userId"), "user_id");
        assert_eq!(to_snake_case("id"), "id");
        assert_eq!(to_snake_case("HTTPReq"), "http_req");
    }

    #[test]
    fn table_macro_parses_qualified_and_columns() {
        let ts: TokenStream = "public.users (id) { id -> Int4, name -> Nullable<Text>, }"
            .parse()
            .unwrap();
        let t = parse_table_macro(&ts).unwrap();
        assert_eq!(t.channel, "public.users");
        assert_eq!(t.module, "users");
        assert_eq!(
            t.columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["id", "name"]
        );
    }

    #[test]
    fn table_macro_skips_use_items_and_column_attrs() {
        let ts: TokenStream =
            "use diesel::sql_types::*; events (id) { #[sql_name = \"x\"] id -> Int4 }"
                .parse()
                .unwrap();
        let t = parse_table_macro(&ts).unwrap();
        assert_eq!(t.channel, "events");
        // `#[sql_name]`이 DB의 실제 컬럼 이름이다 — Rust 식별자는 DSL 경로에만 쓴다.
        assert_eq!(t.columns.len(), 1);
        assert_eq!(t.columns[0].name, "x");
        assert_eq!(t.columns[0].ident, "id");
    }

    #[test]
    fn table_macro_reads_table_sql_name() {
        let ts: TokenStream =
            "#[sql_name = \"user.accounts\"] #[doc = \"x\"] app.accounts (id) { id -> Int4, #[sql_name = \"type\"] kind -> Text }"
                .parse()
                .unwrap();
        let t = parse_table_macro(&ts).unwrap();
        assert_eq!(t.channel, "app.user%2Eaccounts");
        assert_eq!(t.module, "accounts");
        assert_eq!(
            t.columns
                .iter()
                .map(|c| (c.ident.as_str(), c.name.as_str()))
                .collect::<Vec<_>>(),
            [("id", "id"), ("kind", "type")]
        );
    }

    #[test]
    fn table_macro_rejects_other_grammars() {
        assert!(parse_table_macro(&"x".parse().unwrap()).is_none());
        assert!(parse_table_macro(&"".parse().unwrap()).is_none());
    }

    #[test]
    fn split_args_respects_groups() {
        let ts: TokenStream = "User, \"SELECT 1\", (a, b)".parse().unwrap();
        assert_eq!(split_top_level_commas(&ts).len(), 3);
    }

    #[test]
    fn civil_calendar_roundtrip() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_000), (2024, 10, 4));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }

    /// 원문 하나를 가짜 루트 아래 파일로 스캔한다 — 디스크를 읽지 않는다.
    fn scan_source(src: &str) -> SchemaScan {
        let root = PathBuf::from("/nonexistent-root");
        let file = root.join("src/lib.rs");
        let ast = syn::parse_file(src).expect("test source parses");
        let mut scan = SchemaScan {
            root,
            ..Default::default()
        };
        scan_file(&mut scan, &file, src, &ast, RootNames::default());
        scan
    }

    /// 위치는 SQL로 판정된 리터럴에만 구한다 — 문서 주석·산문 리터럴마다 줄을 찾으면
    /// 문서 주석이 수만 줄인 생성 파일에서 비용이 리터럴 × 줄로 커진다.
    #[test]
    fn only_sql_literals_are_located() {
        let mut src: String = (0..50)
            .map(|i| format!("/// 문서 {i}\npub const C{i}: &str = \"value {i}\";\n"))
            .collect();
        src.push_str("pub fn f() -> String { format!(\"not sql {}\", 1) }\n");
        src.push_str("pub const Q: &str = \"SELECT * FROM t\";\n");
        let scan = scan_source(&src);
        let channels: Vec<&str> = scan.list.iter().map(|f| f.channel.as_str()).collect();
        assert_eq!(channels, ["t"]);
        assert_eq!(scan.located.get(), 1, "prose literals must not be located");
    }

    /// CRLF·멀티바이트 줄·개행 없는 마지막 줄에서도 위치(줄·열)가 LF 원문과 같다 —
    /// 줄 색인이 `str::lines`의 `\r` 규칙을 지킨다.
    #[test]
    fn crlf_sources_locate_like_lf() {
        let lf = "/// 설명\npub const A: &str = \"SELECT * FROM a_t\";\n\
                  pub fn f() { let 이름 = 1; let _s = \"SELECT * FROM b_t\"; let _ = 이름; }\n\
                  pub const Z: &str = \"DELETE FROM {} WHERE 😀 = 1\";";
        let crlf = lf.replace('\n', "\r\n");
        let at = |src: &str| -> Vec<(String, u32, u32)> {
            scan_source(src)
                .list
                .iter()
                .map(|f| (f.channel.clone(), f.location.line, f.location.column))
                .collect()
        };
        let want = at(lf);
        assert_eq!(
            want.iter().map(|w| w.1).collect::<Vec<_>>(),
            [2, 3, 4],
            "{want:?}"
        );
        assert_eq!(at(&crlf), want);
    }

    /// 줄 색인은 바꾸기 전의 `str::lines().nth()`와 같은 줄을 돌려준다 — CRLF, 개행
    /// 없는 마지막 줄, 끝의 빈 줄, 맨 끝 `\r`, 멀티바이트 줄. 오프셋은 문자 열을 바이트로
    /// 센 자리이고, 없는 줄은 원문 끝이다.
    #[test]
    fn line_index_matches_str_lines() {
        let sources = [
            "",
            "\n",
            "a",
            "a\n",
            "a\r\nb\r\n",
            "a\r\nb",
            "a\n\n",
            "a\r",
            "x\r\r\n",
            "\r\n\r\n",
            "한글 줄\n😀\r\nend",
        ];
        for src in sources {
            let ix = LineIndex::new(src);
            for line in 0..src.lines().count() + 3 {
                let want = line.checked_sub(1).and_then(|i| src.lines().nth(i));
                assert_eq!(ix.line(line), want, "{src:?} line {line}");
            }
        }
        let ix = LineIndex::new("한글 줄\n😀x");
        assert_eq!(ix.offset(1, 3), "한글 ".len());
        assert_eq!(ix.offset(2, 1), "한글 줄\n😀".len());
        assert_eq!(ix.offset(9, 0), "한글 줄\n😀x".len());
    }

    /// 계약 시각은 밀리초 세 자리 `YYYY-MM-DDTHH:mm:ss.SSSZ`다 — 밀리초는 버림이라
    /// 초가 올라가지 않는다.
    #[test]
    fn timestamps_carry_three_millisecond_digits() {
        let at = |secs: u64, nanos: u32| {
            rfc3339_utc(std::time::UNIX_EPOCH + std::time::Duration::new(secs, nanos))
        };
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(1_727_654_400, 123_456_789), "2024-09-30T00:00:00.123Z");
        assert_eq!(at(86_399, 999_999_999), "1970-01-01T23:59:59.999Z");
        assert_eq!(at(1_790_000_000, 7_000_000), "2026-09-21T14:13:20.007Z");
    }

    #[test]
    fn meta_name_value_reads_diesel_and_sea_orm() {
        let attr: syn::Attribute = syn::parse_quote!(#[diesel(table_name = users)]);
        assert_eq!(
            meta_name_value(&attr, &["diesel"], "table_name")
                .unwrap()
                .text,
            "users"
        );
        let attr: syn::Attribute = syn::parse_quote!(#[sea_orm(table_name = "audit_log")]);
        let v = meta_name_value(&attr, &["sea_orm"], "table_name").unwrap();
        assert_eq!(v.text, "audit_log");
        assert!(v.literal);
        assert_eq!(v.krate, "sea_orm");
        // 다른 크레이트 어트리뷰트나 없는 키는 None이다.
        let attr: syn::Attribute = syn::parse_quote!(#[serde(rename = "x")]);
        assert!(meta_name_value(&attr, &["diesel"], "rename").is_none());
        let attr: syn::Attribute = syn::parse_quote!(#[diesel(check_for_backend(Pg))]);
        assert!(meta_name_value(&attr, &["diesel"], "table_name").is_none());
    }

    /// 사실 하나 — 귀속 테스트용.
    fn fact_at(path: &str, byte: usize) -> RelationFact {
        RelationFact {
            kind: "relation-use",
            channel: "t".into(),
            method: None,
            dynamic: false,
            location: BridgeLocation {
                path: path.into(),
                line: 1,
                column: 1,
                byte,
            },
            symbol: None,
        }
    }

    #[test]
    fn owner_index_picks_innermost_vertex_and_skips_non_vertices() {
        let ids: BTreeSet<String> = ["c::T", "c::T::m"]
            .iter()
            .map(|id| id.to_string())
            .collect();
        let file = PathBuf::from("/nonexistent-root/src/lib.rs");
        let span = |id: &str, r: std::ops::Range<usize>| crate::harvest::OwnerSpan {
            id: id.into(),
            file: file.clone(),
            range: r,
        };
        let spans = vec![
            span("c::T", 0..100),
            span("c::T::m", 10..20),
            // 정점이 아닌 ID는 usr가 될 수 없다.
            span("c::Ghost", 30..40),
        ];
        let ix = OwnerIndex::new(&ids, &spans);
        let root = Path::new("/nonexistent-root");
        let mut facts = vec![
            fact_at("src/lib.rs", 15),
            fact_at("src/lib.rs", 35),
            fact_at("src/lib.rs", 150),
            fact_at("src/other.rs", 15),
        ];
        let missing = attach_symbols(&mut facts, root, Some(&ix));
        let usrs: Vec<Option<&str>> = facts
            .iter()
            .map(|f| f.symbol.as_ref().map(|s| s.usr.as_str()))
            .collect();
        assert_eq!(usrs, vec![Some("c::T::m"), Some("c::T"), None, None]);
        assert_eq!(missing, 2);
        // 그래프가 없으면 전부 못 단다.
        let mut facts = vec![fact_at("src/lib.rs", 15)];
        assert_eq!(attach_symbols(&mut facts, root, None), 1);
    }

    #[test]
    fn missing_usr_limitation_names_the_cause() {
        let mut scan = SchemaScan {
            missing_usrs: 3,
            ..Default::default()
        };
        assert!(scan
            .limitations()
            .iter()
            .any(|l| l.starts_with("missing-relation-usrs: 3 ")
                && l.contains("outside any graph item")));
        scan.graph_failed = true;
        assert!(scan
            .limitations()
            .iter()
            .any(|l| l.contains("could not be harvested")));
    }

    /// 링크가 얽힌 트리에서도 실제 디렉터리를 한 번씩만 걷고 루트 안 링크 대상만
    /// 모은다 — `a -> .`·`b -> .` 두 링크를 따라가던 순회는 경로가 단계마다 두 배였다.
    /// 루트 밖·끊긴·장치 링크와 FIFO는 모으지 않고, 이름 규칙(target·숨김)은 전과 같다.
    #[cfg(unix)]
    #[test]
    fn walk_visits_each_real_directory_once() {
        use std::os::unix::fs::symlink;
        let tmp = std::env::temp_dir().join(format!("rg-walk-rs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = tmp.join("ws");
        for d in ["pkg/src/inner", "pkg/target", "pkg/.hidden", "shared"] {
            std::fs::create_dir_all(ws.join(d)).unwrap();
        }
        std::fs::create_dir_all(tmp.join("outside")).unwrap();
        for f in [
            "ws/pkg/src/lib.rs",
            "ws/pkg/src/inner/m.rs",
            "ws/pkg/target/gen.rs",
            "ws/pkg/.hidden/h.rs",
            "ws/shared/s.rs",
            "outside/o.rs",
        ] {
            std::fs::write(tmp.join(f), "").unwrap();
        }
        let src = ws.join("pkg/src");
        for (link, target) in [
            ("a", "."),
            ("b", "."),
            ("up", ".."),
            ("inner/back", "../.."),
            ("shared", "../../shared"),
            ("out", "../../../outside"),
            ("o.rs", "../../../outside/o.rs"),
            ("zero.rs", "/dev/zero"),
            ("gone.rs", "missing.rs"),
        ] {
            symlink(target, src.join(link)).unwrap();
        }
        let fifo = std::process::Command::new("mkfifo")
            .arg(src.join("pipe.rs"))
            .status()
            .expect("mkfifo must run");
        assert!(fifo.success());
        let mut state = RsWalk::within(&ws);
        walk_rs(&ws.join("pkg"), &mut state);
        let real = ws.canonicalize().unwrap();
        let rel = |set: &BTreeSet<PathBuf>| -> Vec<String> {
            set.iter()
                .map(|p| {
                    p.strip_prefix(&real)
                        .map_or_else(|_| p.display().to_string(), |r| r.display().to_string())
                })
                .collect()
        };
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(
            rel(&state.sources),
            ["pkg/src/inner/m.rs", "pkg/src/lib.rs", "shared/s.rs"]
        );
        assert_eq!(
            rel(&state.seen_dirs),
            ["pkg", "pkg/src", "pkg/src/inner", "shared"]
        );
    }
}
