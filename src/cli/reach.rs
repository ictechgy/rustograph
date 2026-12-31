//! `reach`·`impact --format language-traversal` — isthmus `language-traversal` v1 문서를 낸다.
//!
//! isthmus `trace`가 relation-use 사실의 `symbol.usr`와 핸들러·호출부 도달을 문자열 그대로 잇는다.
//! 계열 규칙(pythograph·tsograph·cartograph)과 같은 종료 코드를 쓴다: 사용법 오류는 표준 출력을
//! 비운 채 64, 그래프 정점이 아닌 root가 섞이면 나머지 root로 순회한 문서를 쓰고 64, 수확 실패는 2.
//! `--format agent`는 같은 문서를 한 심볼당 한 줄로 줄인 텍스트다(`agent`).

mod agent;

use crate::cli_args::{self, Args};
use crate::graph::{Document, Edge, Level, Vertex};
use crate::traversal::{self, Direction};
use crate::{export, gitexec, source};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// 사용법 오류 종료 코드(BSD sysexits `EX_USAGE`) — 계열 순회 명령과 같다.
pub(crate) const EXIT_USAGE: i32 = 64;

/// `--roots-from` 입력 상한(바이트).
const MAX_ROOTS_INPUT: u64 = 16 * 1024 * 1024;
/// `--revision` 최대 길이(문자).
const MAX_REVISION_CHARS: usize = 256;

/// 순회 명령이 받는 플래그 — 허용 목록이라 새 플래그가 조용히 무시되지 않는다.
const ALLOWED: &[&str] = &[
    "dir",
    "graph",
    "deps",
    "tests",
    "semantic",
    "no-cache",
    "focus",
    "target",
    "exclude-tests",
    "format",
    "depth",
    "max-depth",
    "max-reached",
    "roots-from",
    "revision",
    "generated-at",
];

/// 순회 명령 실패 — 사용법(64, 표준 출력 비움)과 분석(2)을 가른다.
pub(crate) enum Failure {
    Usage(String),
    Analysis(String),
}

/// 인자 목록이 순회 명령인가 — 전역 파서가 실패해도 64 계약을 지키기 위해 본다.
pub(crate) fn is_traversal_argv(args: &[String]) -> bool {
    args.first().is_some_and(|c| c == "reach")
        || (args.first().is_some_and(|c| c == "impact")
            && (args
                .windows(2)
                .any(|w| w[0] == "--format" && is_traversal_format(&w[1]))
                // `=` 표기도 같은 요청이다 — 파싱이 실패해도 순회 명령의 64 계약을 따른다.
                || args
                    .iter()
                    .filter_map(|a| a.strip_prefix("--format="))
                    .any(is_traversal_format)))
}

/// `impact`를 순회 명령으로 만드는 `--format` 값인가(`reach`는 항상 순회 명령이다).
pub(crate) fn is_traversal_format(format: &str) -> bool {
    matches!(format, "language-traversal" | "agent")
}

/// 순회 명령을 실행한다. 반환값은 종료 코드다.
/// 도구 버전은 호출자가 넘긴다 — `crate::cli::VERSION`을 직접 읽으면 cli ↔ cli::reach
/// 모듈 순환이 된다(자기 분석 `cycles --strict`).
pub(crate) fn cmd(
    a: &Args,
    version: &'static str,
    direction: Direction,
    stdin: &mut dyn Read,
    out: &mut dyn Write,
) -> Result<i32, Failure> {
    let opts = Options::parse(a, direction, stdin)?;
    let doc = cli_args::document_for(a, true).map_err(Failure::Analysis)?;
    let project = std::fs::canonicalize(a.get("dir").unwrap_or("."))
        .map_err(|e| Failure::Analysis(format!("cannot resolve --dir: {e}")))?;
    let document = build(&doc, &opts, &project, version);
    let text = if opts.agent {
        let mut source = agent::SourceLines::new(&project);
        // 저장 그래프의 줄 번호는 지금 소스와 어긋났을 수 있어 미리보기를 싣지 않는다.
        agent::render(&document.body, |l| {
            (!opts.snapshot).then(|| source.line(l)).flatten()
        })
    } else {
        export::to_json(&document.body)
    };
    write!(out, "{text}").ok();
    Ok(if document.missing > 0 { EXIT_USAGE } else { 0 })
}

/// 검증한 순회 옵션.
struct Options {
    direction: Direction,
    roots: Vec<String>,
    max_depth: usize,
    max_reached: usize,
    revision: Option<String>,
    /// 문서를 `--graph` 저장 파일에서 읽는가 — 그러면 revision을 작업 트리가 아니라 문서의 기록에서 찾는다.
    snapshot: bool,
    generated_at: String,
    /// `--format agent` — 문서 대신 압축 텍스트를 낸다.
    agent: bool,
}

impl Options {
    /// 인자를 검증한다 — 수확 전에 끝나야 사용법 오류가 표준 출력을 비운 채 64가 된다.
    fn parse(a: &Args, direction: Direction, stdin: &mut dyn Read) -> Result<Options, Failure> {
        if let Some(bad) = a.unsupported_flag(ALLOWED) {
            return Err(Failure::Usage(format!(
                "{bad} is not supported by traversal output"
            )));
        }
        if let Some(k) = ALLOWED.iter().find(|k| a.repeated(k)) {
            return Err(Failure::Usage(format!("--{k} may be given only once")));
        }
        let format = a.get("format").unwrap_or("language-traversal");
        if !is_traversal_format(format) {
            return Err(Failure::Usage(format!(
                "--format {format} is not supported — traversal output is language-traversal or agent"
            )));
        }
        let roots = collect_roots(a, stdin).map_err(Failure::Usage)?;
        Ok(Options {
            direction,
            agent: format == "agent",
            roots,
            max_depth: depth_of(a).map_err(Failure::Usage)?,
            max_reached: bounded(a.get("max-reached"), traversal::MAX_REACHED, "max-reached")
                .map_err(Failure::Usage)?,
            revision: revision_of(a).map_err(Failure::Usage)?,
            snapshot: a.get("graph").is_some(),
            generated_at: match a.get("generated-at") {
                Some(t) if is_timestamp(t) => t.to_string(),
                Some(_) => {
                    return Err(Failure::Usage(
                        "--generated-at must be an RFC 3339 timestamp such as 2026-09-30T00:00:00Z"
                            .to_string(),
                    ))
                }
                None => source::schema::rfc3339_utc_now(),
            },
        })
    }
}

/// 깊이 — `--max-depth N`(1~128) 또는 impact와 같은 `--depth N`(0은 상한 128). 기본은 128.
fn depth_of(a: &Args) -> Result<usize, String> {
    match (a.get("max-depth"), a.get("depth")) {
        (Some(_), Some(_)) => Err("give either --max-depth or --depth, not both".to_string()),
        (Some(v), None) => bounded(Some(v), traversal::MAX_DEPTH, "max-depth"),
        (None, Some("0")) => Ok(traversal::MAX_DEPTH),
        (None, Some(v)) => bounded(Some(v), traversal::MAX_DEPTH, "depth"),
        (None, None) => Ok(traversal::MAX_DEPTH),
    }
}

/// 1~limit 정수 인자(없으면 limit).
fn bounded(value: Option<&str>, limit: usize, name: &str) -> Result<usize, String> {
    let Some(v) = value else {
        return Ok(limit);
    };
    match v.parse::<usize>() {
        Ok(n) if (1..=limit).contains(&n) && !v.starts_with('+') => Ok(n),
        _ => Err(format!("--{name} takes an integer from 1 to {limit}")),
    }
}

/// `--revision` — 없으면 수확한 작업 트리가 깨끗할 때의 git HEAD, `--graph`면 문서의 기록(`revision_for`).
fn revision_of(a: &Args) -> Result<Option<String>, String> {
    match a.get("revision") {
        Some(r) if !is_valid_revision(r) => Err(format!(
            "--revision must be 1-{MAX_REVISION_CHARS} characters without control characters"
        )),
        Some(r) => Ok(Some(r.to_string())),
        None => Ok(None),
    }
}

/// 순회 문서에 실을 수 있는 revision인가 — 1~`MAX_REVISION_CHARS`자, 제어 문자·U+2028/2029 없음.
/// `--revision`과 저장 문서가 기록한 revision이 같은 규칙 하나를 쓴다(저장 문서도 신뢰하지 않는 입력이다).
fn is_valid_revision(r: &str) -> bool {
    !r.is_empty() && r.chars().count() <= MAX_REVISION_CHARS && !has_forbidden(r)
}

/// id·revision에 올 수 없는 문자다(제어 문자, U+2028/2029) — isthmus의 안전 문자열 규칙과 같다.
/// 판정은 저장 문서의 ID 검사(`export::load_file`)와 같은 graph 규칙 하나다.
fn has_forbidden(s: &str) -> bool {
    s.chars().any(crate::graph::is_forbidden_id_char)
}

/// 위치 인자 다음에 `--roots-from`의 id를 잇고, 중복은 처음 나온 순서로 하나만 남긴다
/// (그 순서가 `reached[].roots` 인덱스의 뜻이다).
fn collect_roots(a: &Args, stdin: &mut dyn Read) -> Result<Vec<String>, String> {
    let mut ids: Vec<String> = a.positional.clone();
    if let Some(src) = a.get("roots-from") {
        ids.extend(parse_roots_text(&read_roots(src, stdin)?)?);
    }
    let mut seen = BTreeSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    if ids.is_empty() {
        return Err(
            "give at least one symbol id as an argument or through --roots-from".to_string(),
        );
    }
    if ids.iter().any(|id| id.is_empty() || has_forbidden(id)) {
        return Err("symbol ids must be non-empty and free of control characters".to_string());
    }
    if ids.len() > traversal::MAX_ROOTS {
        return Err(format!(
            "at most {} roots are allowed per run; split the roots into several runs",
            traversal::MAX_ROOTS
        ));
    }
    Ok(ids)
}

/// `--roots-from` 입력을 읽는다(`-`는 표준 입력). 원문은 오류에 싣지 않는다.
fn read_roots(src: &str, stdin: &mut dyn Read) -> Result<String, String> {
    let mut text = String::new();
    let res = if src == "-" {
        stdin.take(MAX_ROOTS_INPUT + 1).read_to_string(&mut text)
    } else {
        std::fs::File::open(src).and_then(|f| f.take(MAX_ROOTS_INPUT + 1).read_to_string(&mut text))
    };
    res.map_err(|_| {
        "--roots-from could not be read as UTF-8 text; pass a readable file or - for stdin"
            .to_string()
    })?;
    if text.len() as u64 > MAX_ROOTS_INPUT {
        return Err(
            "--roots-from is larger than 16 MiB; split the roots into several runs".to_string(),
        );
    }
    Ok(text)
}

/// JSON 문자열 배열 또는 bridge-facts 문서(사실의 `symbol.usr`)에서 id를 꺼낸다.
fn parse_roots_text(text: &str) -> Result<Vec<String>, String> {
    let bad =
        || "--roots-from must be a JSON array of strings or a bridge-facts document".to_string();
    let value: serde_json::Value = serde_json::from_str(text).map_err(|_| bad())?;
    if let Some(items) = value.as_array() {
        return items
            .iter()
            .map(|v| v.as_str().map(str::to_string).ok_or_else(bad))
            .collect();
    }
    if value["format"] == "bridge-facts" {
        if let Some(facts) = value["facts"].as_array() {
            return Ok(facts
                .iter()
                .filter_map(|f| f["symbol"]["usr"].as_str().map(str::to_string))
                .collect());
        }
    }
    Err(bad())
}

/// RFC 3339 타임스탬프인지 본다 — isthmus bridge-facts의 generatedAt 문법과 같다.
fn is_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| {
        b.get(r.clone())
            .filter(|x| x.iter().all(u8::is_ascii_digit))
            .and_then(|x| {
                std::str::from_utf8(x)
                    .ok()
                    .and_then(|t| t.parse::<u32>().ok())
            })
    };
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return false;
    }
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(se)) = (
        digits(0..4),
        digits(5..7),
        digits(8..10),
        digits(11..13),
        digits(14..16),
        digits(17..19),
    ) else {
        return false;
    };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&mo)
        || d == 0
        || d > days[mo as usize - 1]
        || h > 23
        || mi > 59
        || se > 59
    {
        return false;
    }
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let n = frac.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return false;
        }
        rest = &frac[n..];
    }
    let zone = rest.as_bytes();
    // 오프셋도 시각이다 — +99:99처럼 범위 밖이면 isthmus가 문서 전체를 거부한다.
    let offset_ok = || {
        let hh = std::str::from_utf8(&zone[1..3]).ok()?.parse::<u32>().ok()?;
        let mm = std::str::from_utf8(&zone[4..6]).ok()?.parse::<u32>().ok()?;
        Some(hh <= 23 && mm <= 59)
    };
    rest == "Z"
        || (zone.len() == 6
            && (zone[0] == b'+' || zone[0] == b'-')
            && zone[3] == b':'
            && zone[1..3].iter().chain(&zone[4..6]).all(u8::is_ascii_digit)
            && offset_ok() == Some(true))
}

/// 순회 문서와 정점이 아닌 root 수.
struct Built {
    body: TraversalDocument,
    missing: usize,
}

/// 계약의 문서 — 키 순서는 계약 문서의 나열 순서다.
#[derive(Serialize)]
struct TraversalDocument {
    format: &'static str,
    version: u8,
    tool: Tool,
    #[serde(rename = "generatedAt")]
    generated_at: String,
    platform: &'static str,
    project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    #[serde(rename = "graphRevision")]
    graph_revision: String,
    direction: &'static str,
    roots: Vec<RootEntry>,
    reached: Vec<ReachedEntry>,
    #[serde(rename = "rootsTruncated", skip_serializing_if = "std::ops::Not::not")]
    roots_truncated: bool,
    truncated: bool,
    #[serde(rename = "truncationReasons", skip_serializing_if = "Vec::is_empty")]
    truncation_reasons: Vec<&'static str>,
    limitations: Vec<String>,
}

#[derive(Serialize)]
struct Tool {
    name: &'static str,
    version: &'static str,
}

#[derive(Serialize)]
struct RootEntry {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    symbol: Option<Symbol>,
}

#[derive(Serialize)]
struct ReachedEntry {
    symbol: Symbol,
    via: String,
    depth: usize,
    roots: Vec<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    relationships: Vec<String>,
    evidence: &'static str,
}

#[derive(Serialize)]
struct Symbol {
    usr: String,
    #[serde(rename = "qualifiedName")]
    qualified_name: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<Location>,
}

#[derive(Serialize)]
struct Location {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u64>,
}

/// 정점 id → 대표 정점(같은 id의 cfg 변형 중 정렬상 첫째) — 이름·종류·위치 출처.
fn vertex_map(doc: &Document) -> BTreeMap<&str, &Vertex> {
    let mut map = BTreeMap::new();
    for v in &doc.vertices {
        map.entry(v.id.as_str()).or_insert(v);
    }
    map
}

/// 문서를 조립한다. 정점인 root로만 순회하고 root 인덱스를 요청 순서로 옮긴다.
fn build(doc: &Document, opts: &Options, project: &Path, version: &'static str) -> Built {
    let vertices = vertex_map(doc);
    let resolved: Vec<String> = opts
        .roots
        .iter()
        .filter(|r| vertices.contains_key(r.as_str()))
        .cloned()
        .collect();
    let missing = opts.roots.len() - resolved.len();
    let position: BTreeMap<&str, usize> = opts
        .roots
        .iter()
        .enumerate()
        .map(|(i, r)| (r.as_str(), i))
        .collect();
    let mapping: Vec<usize> = resolved.iter().map(|r| position[r.as_str()]).collect();
    let outcome = if resolved.is_empty() {
        None
    } else {
        Some(traversal::traverse(
            doc,
            &traversal::Request {
                roots: &resolved,
                direction: opts.direction,
                max_depth: opts.max_depth,
                max_reached: opts.max_reached,
                evidence_memory_bytes: traversal::EVIDENCE_MEMORY_BYTES,
            },
        ))
    };
    let mut locator = Locator::new(project);
    let mut reasons: Vec<&'static str> = outcome
        .as_ref()
        .map(|o| o.truncation_reasons.clone())
        .unwrap_or_default();
    if missing > 0 {
        reasons.push("root-not-found");
    }
    reasons.sort_unstable();
    reasons.dedup();
    let (revision, revision_note) = revision_for(opts, doc, project);
    let mut limitations = doc.limitations.clone();
    if missing > 0 {
        limitations.push(format!(
            "root-not-found: {missing} requested root id(s) are not rustograph graph vertices; they are listed in roots without symbol"
        ));
    }
    if outcome.as_ref().is_some_and(|o| o.evidence_approximated) {
        limitations.push(
            "evidence-approximated: per-root evidence comparison exceeded its memory budget; some symbols are reported candidate conservatively"
                .to_string(),
        );
    }
    limitations.extend(revision_note);
    let roots = opts
        .roots
        .iter()
        .map(|id| RootEntry {
            id: id.clone(),
            symbol: vertices
                .get(id.as_str())
                .map(|v| symbol_of(v, &mut locator)),
        })
        .collect();
    let reached = outcome
        .as_ref()
        .map(|o| {
            o.reached
                .iter()
                .map(|r| ReachedEntry {
                    symbol: symbol_of(vertices[r.id.as_str()], &mut locator),
                    via: r.via.clone(),
                    depth: r.depth,
                    roots: r.roots.iter().map(|&i| mapping[i]).collect(),
                    relationships: r.relationships.clone(),
                    evidence: r.evidence.as_str(),
                })
                .collect()
        })
        .unwrap_or_default();
    Built {
        body: TraversalDocument {
            format: "language-traversal",
            version: 1,
            tool: Tool {
                name: "rustograph",
                version,
            },
            generated_at: opts.generated_at.clone(),
            platform: "rust",
            project: project.display().to_string(),
            revision,
            graph_revision: graph_revision(doc, project),
            direction: opts.direction.as_str(),
            roots,
            reached,
            roots_truncated: outcome.as_ref().is_some_and(|o| o.roots_truncated),
            truncated: !reasons.is_empty(),
            truncation_reasons: reasons,
            limitations,
        },
        missing,
    }
}

/// 정점의 계약 심볼 — usr와 qualifiedName은 정점 id 그대로다.
fn symbol_of(v: &Vertex, locator: &mut Locator) -> Symbol {
    Symbol {
        usr: v.id.clone(),
        qualified_name: v.id.clone(),
        kind: serde_json::to_value(v.kind)
            .ok()
            .and_then(|k| k.as_str().map(str::to_string))
            .unwrap_or_default(),
        location: v.position.as_deref().and_then(|p| locator.locate(p)),
    }
}

/// 정점 위치(`file:line`)를 project 상대 위치로 바꾼다 — 파일 정규화는 캐시한다.
struct Locator {
    project: PathBuf,
    cache: BTreeMap<String, Option<String>>,
}

impl Locator {
    fn new(project: &Path) -> Locator {
        Locator {
            project: project.to_path_buf(),
            cache: BTreeMap::new(),
        }
    }

    /// project 밖(외부 크레이트·`#[path]`로 벗어난 파일)이면 위치를 싣지 않는다.
    fn locate(&mut self, position: &str) -> Option<Location> {
        let (file, line) = position.rsplit_once(':')?;
        let project = &self.project;
        let rel = self
            .cache
            .entry(file.to_string())
            .or_insert_with(|| {
                let canon = std::fs::canonicalize(file).ok()?;
                let rel = canon.strip_prefix(project).ok()?;
                let text = rel.to_str()?.replace('\\', "/");
                (!text.is_empty()).then_some(text)
            })
            .clone()?;
        Some(Location {
            path: rel,
            line: line.parse::<u64>().ok().filter(|n| *n > 0),
        })
    }
}

/// 그래프 산출물의 신원 — root를 project로 맞추고 저장 스냅샷의 `revision`을 뺀 그래프 JSON의 SHA-256.
/// `--dir .`과 절대 경로처럼 같은 그래프를 다른 문자열로 연 실행이 같은 값을 내야
/// isthmus가 같은 플랫폼 분석끼리 stale로 오판하지 않는다.
/// JSON은 `export::to_json`과 같은 바이트(pretty + 끝 개행)를 해셔로 흘려 보낸다 — 문서를
/// 복제하고 JSON 문자열을 만든 뒤 그 사본에 패딩까지 붙이면 간선 수백만 그래프에서 이 함수
/// 하나가 문서 크기의 몇 배를 더 썼다.
fn graph_revision(doc: &Document, project: &Path) -> String {
    let root = project.display().to_string();
    let mut hasher = traversal::sha256::Sha256::new();
    // 해셔 쓰기는 실패하지 않고, 문서는 문자열 키 구조체뿐이라 직렬화도 실패할 수 없다
    // (`export::to_json`의 expect와 같은 근거).
    serde_json::to_writer_pretty(&mut hasher, &RootedGraph::new(doc, &root))
        .expect("graph document must serialize");
    hasher.update(b"\n");
    hasher.finalize_hex()
}

/// root만 바꾼 그래프 문서의 차용 뷰 — graphRevision이 해시하는 JSON이다. 필드 이름·순서·
/// 생략 규칙이 `graph::Document`의 serde 정의와 같아야 `graph --level symbol` 출력(revision을
/// 싣지 않는다)과 같은 바이트가 된다(tests/traversal.rs가 해시로 대조한다).
#[derive(Serialize)]
struct RootedGraph<'a> {
    version: u32,
    tool: &'a str,
    level: Level,
    root: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<&'a str>,
    roots: &'a [String],
    vertices: &'a [Vertex],
    edges: &'a [Edge],
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    limitations: &'a [String],
}

impl<'a> RootedGraph<'a> {
    /// 문서를 `..` 없이 구조 분해한다 — `Document`에 필드가 늘면 여기서 컴파일이 멈춰, 새 필드가
    /// 해시 입력에서 조용히 빠지지 않는다. `revision`은 일부러 뺀다: 그래프 내용이 아니라 출처라,
    /// 넣으면 같은 커밋의 스냅샷(`graph --out`이 기록한다)과 새 수확(기록 없음)의 graphRevision이
    /// 달라진다. 출처는 순회 문서의 `revision`으로 따로 간다.
    fn new(doc: &'a Document, root: &'a str) -> RootedGraph<'a> {
        let Document {
            version,
            tool,
            level,
            root: _,
            workspace,
            revision: _,
            roots,
            vertices,
            edges,
            limitations,
        } = doc;
        RootedGraph {
            version: *version,
            tool,
            level: *level,
            root,
            workspace: workspace.as_deref(),
            roots,
            vertices,
            edges,
            limitations,
        }
    }
}

/// 문서의 revision — `--revision`이 이긴다. 없으면 수확한 문서는 깨끗한 작업 트리의 git HEAD, 저장
/// 문서(`--graph`)는 그 문서가 기록한 revision이다(`snapshot_revision`). 두 번째 값은 revision을 싣지
/// 못한 이유를 알리는 limitation이다(더러운 트리처럼 revision이 없다는 것 자체가 신호면 없다).
fn revision_for(
    opts: &Options,
    doc: &Document,
    project: &Path,
) -> (Option<String>, Option<String>) {
    match &opts.revision {
        Some(given) => (Some(given.clone()), None),
        None if opts.snapshot => snapshot_revision(doc),
        None => match git_revision(project) {
            Ok(head) => (head, None),
            Err(Unverified(note)) => (None, Some(note)),
        },
    }
}

/// 저장 문서의 revision — 그 문서를 저장할 때 기록한 값(`graph --out`이 수확 시점의 깨끗한 HEAD를
/// 적는다)이다. git은 실행하지 않는다: 지금의 HEAD는 스냅샷을 만든 뒤 움직였을 수 있어, 붙이면 옛
/// 그래프의 순회가 최신 분석으로 보인다. 기록은 신뢰하지 않는 입력이라 `--revision`과 같은 규칙으로
/// 검사하고, 없거나 규칙에 맞지 않으면 revision을 싣지 않고 `revision-unknown:` limitation으로 알린다
/// (값은 싣지 않는다 — 제어 문자가 섞일 수 있다).
fn snapshot_revision(doc: &Document) -> (Option<String>, Option<String>) {
    let problem = match doc.revision.as_deref() {
        Some(recorded) if is_valid_revision(recorded) => {
            return (Some(recorded.to_string()), None);
        }
        Some(_) => format!(
            "records a revision that is not 1-{MAX_REVISION_CHARS} characters without control characters, so it is not used"
        ),
        None => "does not record the source revision it was harvested from, and rustograph does not attribute a saved graph to the current git HEAD".to_string(),
    };
    let note = format!(
        "revision-unknown: the --graph snapshot {problem}; pass --revision to record the analyzed revision, or regenerate the snapshot with `rustograph graph --level symbol --out FILE` from a clean git work tree"
    );
    (None, Some(note))
}

/// `graph --out`이 저장 스냅샷의 출처로 기록할 revision — `dir`의 작업 트리가 깨끗할 때의 git HEAD다.
/// 순회 문서의 revision과 같은 판정·같은 git 격리(`git_revision`)라, 서브모듈이나 덮을 수 없는
/// 드라이버 이름처럼 확인하지 못한 트리도 기록하지 않는다. 기록이 없는 이유는 그 스냅샷을 읽는 순회가
/// `revision-unknown:`으로 알린다 — 그래프 문서의 limitations에 싣지 않는 것은 그것이 graphRevision의
/// 해시 입력이라 같은 커밋의 새 수확과 값이 달라지기 때문이다.
pub(super) fn clean_head(dir: &Path) -> Option<String> {
    let project = std::fs::canonicalize(dir).ok()?;
    git_revision(&project).ok().flatten()
}

/// 작업 트리를 일부러 보지 않아 revision을 싣지 못한 이유 — 순회 문서의 `revision-unverified:`
/// limitation 문구다. 더러운 트리나 git·저장소가 없는 경우는 revision이 없다는 것 자체가 신호라
/// 이 값을 만들지 않는다(없는 것과 확인하지 못한 것을 가른다).
struct Unverified(String);

impl Unverified {
    /// `-c`로 덮을 수 없는 filter 드라이버 이름이 설정에 있다. 이름 원문은 싣지 않는다 — 신뢰하지
    /// 않는 설정 값이고 제어 문자가 섞일 수 있다.
    fn driver_name() -> Unverified {
        Unverified(
            "revision-unverified: the git configuration defines a filter driver whose name contains '=', a control character or invalid UTF-8, which git cannot be told to skip, so no git command read the work tree; pass --revision to record the analyzed revision"
                .to_string(),
        )
    }

    /// git이 고른 작업 트리가 분석 대상 디렉터리의 조상이 아니다 — 저장소 설정(`core.worktree`)이나
    /// `.git` 파일이 다른 트리를 가리킨다. 경로 원문은 싣지 않는다(신뢰하지 않는 설정 값이다).
    fn foreign_work_tree() -> Unverified {
        Unverified(
            "revision-unverified: git resolves this directory to a work tree that does not contain it (the repository configuration points elsewhere), so its HEAD is not attributed to the analyzed source; pass --revision to record the analyzed revision"
                .to_string(),
        )
    }

    /// index가 서브모듈(gitlink)을 기록한다 — 서브모듈 작업 트리를 보려면 git이 그 안에서 서브모듈
    /// 저장소 자신의 설정을 따른다.
    fn submodules(count: usize) -> Unverified {
        Unverified(format!(
            "revision-unverified: the work tree has {count} git submodule(s); rustograph does not run git inside them (that would follow their repositories' configuration, such as filter commands), so it cannot tell whether the analyzed source is HEAD; pass --revision to record the analyzed revision"
        ))
    }
}

/// 작업 트리가 깨끗할 때만 git HEAD를 돌려준다. 커밋하지 않은 변경·추적하지 않는 파일이
/// 있으면 HEAD는 분석한 소스가 아니므로 싣지 않는다(`Ok(None)`, git이 없거나 저장소가 아니거나
/// git이 실패해도 같다) — isthmus trace가 revision 없는 분석을 `analysis-revision-unknown`으로
/// 드러낸다. 모든 호출이 `git`의 격리를 지난다. 그래서 git-lfs처럼 filter로 정규화되던 파일은 stat
/// 캐시가 낡으면 바뀐 것으로 보이고, 그때는 깨끗하다고 주장하지 않는다(fail-safe, DECISIONS D1).
/// index에 서브모듈(gitlink)이 있으면 status를 돌리지 않는다 — 서브모듈 작업 트리가 깨끗한지 보려면
/// git이 그 안에서 서브모듈 저장소 자신의 설정(filter 등)을 따르므로, 깨끗함을 증명할 수 없어 `Err`로
/// 이유를 알린다.
fn git_revision(project: &Path) -> Result<Option<String>, Unverified> {
    // index만 읽는다 — 작업 트리 파일을 읽지 않아 filter를 거치지 않는다.
    let Some(entries) = git(project, &["ls-files", "--stage", "-z"])? else {
        return Ok(None);
    };
    let submodules = gitexec::count_gitlinks(&entries);
    if submodules > 0 {
        return Err(Unverified::submodules(submodules));
    }
    // git이 고른 작업 트리가 분석 대상 디렉터리를 품는지 확인한다 — `core.worktree`나 `.git` 파일이
    // 다른 트리를 가리키면 그 트리의 HEAD는 분석한 소스의 revision이 아니다.
    let Some(toplevel) = git(project, &["rev-parse", "--show-toplevel"])? else {
        return Ok(None);
    };
    if !contains_project(&toplevel, project) {
        return Err(Unverified::foreign_work_tree());
    }
    let status = [
        "status",
        "--porcelain=v1",
        "--untracked-files=normal",
        "--ignore-submodules=all",
    ];
    let Some(changes) = git(project, &status)? else {
        return Ok(None);
    };
    if !changes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let Some(head) = git(project, &["rev-parse", "--verify", "HEAD"])? else {
        return Ok(None);
    };
    Ok(object_id(&head))
}

/// `git rev-parse --show-toplevel` 출력이 가리키는 작업 트리가 `project`(정규화한 절대 경로)이거나 그
/// 조상인가. 출력이 UTF-8이 아니거나 그 경로를 정규화하지 못하면 확인하지 못한 것이다(false).
fn contains_project(toplevel: &[u8], project: &Path) -> bool {
    let Ok(text) = std::str::from_utf8(toplevel) else {
        return false;
    };
    let text = text.trim_end_matches(['\r', '\n']);
    if text.is_empty() {
        return false;
    }
    let project = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    match std::fs::canonicalize(text) {
        Ok(root) => project.starts_with(root),
        Err(_) => false,
    }
}

/// `git rev-parse` 출력이 커밋 id(소문자 16진 40자 SHA-1 또는 64자 SHA-256)면 그 문자열이다.
fn object_id(output: &[u8]) -> Option<String> {
    let id = std::str::from_utf8(output).ok()?.trim();
    let hex = id
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    (hex && (id.len() == 40 || id.len() == 64)).then(|| id.to_string())
}

/// 분석 대상 작업 트리에서 git 명령 하나를 실행한다. 분석 대상 `.git`이 정한 명령을 이 읽기 전용 조회가
/// 실행하지 않게 격리한다(DECISIONS D1): 공통 격리([`gitexec::command`] — 저장소를 고르는 환경 변수 제거,
/// 시스템·사용자 설정 차단, 전송·lazy fetch 차단) 위에, 바로 앞에서 설정된 filter 드라이버 이름을 다시
/// 모아 이름마다 명령을 빈 값으로 덮는다. 조회를 호출마다 다시 하는 것은 앞선 호출 뒤에 바뀐 설정도
/// 따라가기 위해서다. 실행할 git도 분석 대상 파일이 고르지 못하게 PATH의 절대 경로 항목에서만 찾는다.
/// 모든 git 호출이 이 함수를 지난다 — 호출마다 따로 쓰면 한쪽만 설정의 명령을 실행하는 어긋남이 생긴다.
/// `Ok(Some)`은 성공한 명령의 표준 출력, `Ok(None)`은 git 없음·저장소 아님·명령이나 설정 조회 실패·기한
/// 초과(revision이 없다는 것이 신호다), `Err`는 덮을 수 없는 드라이버 이름이 있어 실행하지 않은 경우다
/// (fail-closed).
fn git(project: &Path, args: &[&str]) -> Result<Option<Vec<u8>>, Unverified> {
    let Some(program) = gitexec::program() else {
        return Ok(None);
    };
    let listing = git_command(&program, project);
    let Some(drivers) = gitexec::filter_drivers(listing).map_err(|_| Unverified::driver_name())?
    else {
        return Ok(None);
    };
    Ok(run_git(analysis_command(&program, project, &drivers, args)))
}

/// 분석 대상 디렉터리에서 도는 격리한 git 명령 — 오류 출력은 쓰지 않는다(실패는 revision 없음이다).
fn git_command(program: &Path, project: &Path) -> Command {
    let mut command = gitexec::command(program);
    command.current_dir(project);
    command
}

/// 분석용 git 명령 — 공통 부분 뒤에 드라이버마다 filter 명령을 빈 값으로 덮는다.
fn analysis_command(program: &Path, project: &Path, drivers: &[String], args: &[&str]) -> Command {
    let mut command = git_command(program, project);
    gitexec::override_filters(&mut command, drivers);
    command.args(args);
    command
}

/// 명령을 실행해 성공하면 표준 출력을 돌려준다 — git이 없거나 실패하거나 기한을 넘기면 None이다.
fn run_git(mut command: Command) -> Option<Vec<u8>> {
    let out = gitexec::run(&mut command).ok()?;
    out.status.success().then_some(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_follow_bridge_grammar() {
        for ok in [
            "2026-09-30T00:00:00Z",
            "2024-02-29T23:59:59.123Z",
            "2026-09-30T00:00:00+09:00",
        ] {
            assert!(is_timestamp(ok), "{ok}");
        }
        for bad in [
            "2026-09-30",
            "2025-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-09-30T24:00:00Z",
            "2026-09-30T00:00:00",
            "2026-09-30T00:00:00.Z",
            "2026-09-30T00:00:00+0900",
            "2026-09-30T00:00:00+99:99",
            "2026-09-30T00:00:00-00:60",
            "2026-09-30T00:00:00+24:00",
            "２０２６-09-30T00:00:00Z",
        ] {
            assert!(!is_timestamp(bad), "{bad}");
        }
    }

    #[test]
    fn roots_text_reads_arrays_and_bridge_facts() {
        assert_eq!(
            parse_roots_text(r#"["a","b"]"#).unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );
        let facts = r#"{"format":"bridge-facts","facts":[{"symbol":{"usr":"c::f"}},{"kind":"x"}]}"#;
        assert_eq!(parse_roots_text(facts).unwrap(), vec!["c::f".to_string()]);
        assert!(parse_roots_text(r#"[1]"#).is_err());
        assert!(parse_roots_text(r#"{"format":"other"}"#).is_err());
        assert!(parse_roots_text("not json").is_err());
    }

    #[test]
    fn forbidden_characters_cover_contract_set() {
        assert!(has_forbidden("a\u{0}"));
        assert!(has_forbidden("a\u{85}"));
        assert!(has_forbidden("a\u{2028}"));
        assert!(!has_forbidden("c::<T as Tr>::m"));
    }

    /// 옛 graphRevision — 문서를 복제해 root를 바꾸고 pretty JSON 전체를 만든 뒤 해시했다.
    /// 해시를 흘려 계산하는 지금 구현이 같은 바이트를 해시하는지 재는 기준이다. 저장 스냅샷이
    /// 기록한 revision은 그래프 내용이 아니라 출처라 지운 뒤 해시한다.
    fn graph_revision_by_copy(doc: &Document, project: &Path) -> String {
        let mut canonical = doc.clone();
        canonical.root = project.display().to_string();
        canonical.revision = None;
        traversal::sha256::hex_digest(export::to_json(&canonical).as_bytes())
    }

    /// 선택 필드를 모두 비운 문서와 모두 채운 문서 — JSON 이스케이프가 필요한 문자를 섞는다.
    fn sample_documents() -> Vec<Document> {
        use crate::graph::{document, Edge, EdgeKind, Kind, Level};
        let bare = document(
            Level::Module,
            ".".into(),
            None,
            vec![],
            vec![],
            vec![],
            vec![],
        );
        let full_vertex = Vertex {
            id: "c::m::\"q\"\\é😀".into(),
            kind: Kind::Method,
            krate: "c".into(),
            module: "c::m".into(),
            position: Some("src/lib.rs:7".into()),
            exported: true,
            generated: true,
            cfg: Some("feature = \"x\"".into()),
            unsafe_: true,
        };
        let plain_vertex = Vertex {
            id: "c::main".into(),
            kind: Kind::Fn,
            krate: "c".into(),
            module: "c".into(),
            position: None,
            exported: false,
            generated: false,
            cfg: None,
            unsafe_: false,
        };
        let mut odd_edge = Edge::maybe(
            "c::main".into(),
            full_vertex.id.clone(),
            EdgeKind::Signature,
        );
        odd_edge.cfg = Some("unix".into());
        odd_edge.unsafe_ = true;
        let full = document(
            Level::Symbol,
            "/elsewhere".into(),
            Some("/ws \"root\"".into()),
            vec!["c::main".into()],
            vec![full_vertex.clone(), plain_vertex],
            vec![
                Edge::new("c::main".into(), full_vertex.id.clone(), EdgeKind::Call),
                odd_edge,
            ],
            vec!["limit: \"x\"\n\ttab\u{1}".into()],
        );
        let mut recorded = full.clone();
        recorded.revision = Some("0123456789abcdef0123456789abcdef01234567".into());
        vec![bare, full, recorded]
    }

    #[test]
    fn graph_revision_hashes_the_same_bytes_as_the_cloned_document_json() {
        let project = Path::new("/tmp/project \"p\"/é");
        for doc in sample_documents() {
            assert_eq!(
                graph_revision(&doc, project),
                graph_revision_by_copy(&doc, project)
            );
        }
    }

    #[test]
    fn graph_revision_leaves_out_the_recorded_revision() {
        // 같은 커밋의 스냅샷(기록 있음)과 새 수확(기록 없음)은 같은 그래프다.
        let project = Path::new("/p");
        for mut doc in sample_documents() {
            doc.revision = None;
            let unrecorded = graph_revision(&doc, project);
            doc.revision = Some("rev-7".into());
            assert_eq!(graph_revision(&doc, project), unrecorded);
        }
    }

    #[test]
    fn snapshot_revisions_follow_the_revision_flag_rules() {
        let mut doc = sample_documents().remove(0);
        let longest = "r".repeat(MAX_REVISION_CHARS);
        doc.revision = Some(longest.clone());
        assert_eq!(snapshot_revision(&doc), (Some(longest), None));
        for (recorded, why) in [
            (
                Some("r".repeat(MAX_REVISION_CHARS + 1)),
                "records a revision",
            ),
            (Some(String::new()), "records a revision"),
            (Some("a\u{85}b".to_string()), "records a revision"),
            (None, "does not record"),
        ] {
            doc.revision = recorded;
            let (revision, note) = snapshot_revision(&doc);
            assert_eq!(revision, None);
            let note = note.expect("a missing snapshot revision is explained");
            assert!(note.starts_with("revision-unknown: "), "{note}");
            assert!(note.contains(why), "{note}");
            assert!(!note.contains('\u{85}'), "the recorded value is not echoed");
        }
    }

    #[test]
    fn traversal_argv_detection() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(is_traversal_argv(&v(&["reach", "x"])));
        assert!(is_traversal_argv(&v(&[
            "impact",
            "--format",
            "language-traversal"
        ])));
        assert!(is_traversal_argv(&v(&["impact", "--format", "agent"])));
        assert!(is_traversal_argv(&v(&["impact", "--format=agent"])));
        assert!(!is_traversal_argv(&v(&["impact", "--format", "json"])));
        assert!(!is_traversal_argv(&v(&["impact", "x"])));
        assert!(!is_traversal_argv(&v(&[])));
    }

    #[test]
    fn object_ids_are_full_lowercase_hex() {
        let sha1 = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            object_id(format!("{sha1}\n").as_bytes()).as_deref(),
            Some(sha1)
        );
        assert_eq!(object_id(&[b'a'; 64]).map(|id| id.len()), Some(64));
        for bad in [&b"0123ABCDEF"[..], b"", b"\xff", &[b'a'; 39]] {
            assert_eq!(object_id(bad), None, "{bad:?}");
        }
    }
}
