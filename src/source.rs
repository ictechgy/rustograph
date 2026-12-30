//! 수확 오케스트레이터 — cargo metadata와 syn 사이의 유일한 접점.
//!
//! 외부 의존(cargo, syn)은 이 파일과 modtree/harvest/cargo_meta에만 있다.
//! 수확은 판단하지 않는다: 해석 불가·조건부·외부 참조는 전부 실측 limitation이다.

pub mod routes;
pub mod schema;
pub(crate) mod syntax_depth;

use crate::cargo_meta::{self, Metadata};
use crate::fanout;
use crate::graph::{self, Document, Edge, EdgeKind, Kind, Level, Vertex};
use crate::harvest::{self, BodyItem, Harvest};
use crate::modtree::{self, ModTree};
#[cfg(feature = "semantic")]
use crate::sem;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 수확 옵션 — CLI 플래그의 도메인 표현.
#[derive(Debug, Default)]
pub struct Options {
    /// 심볼 레벨까지 수확할지(dead/signature 규칙은 항상 심볼이 필요하다).
    pub symbol_level: bool,
    /// 워크스페이스 외부 크레이트도 정점으로 포함할지(내부는 수확하지 않는다).
    pub include_deps: bool,
    /// 테스트 진입점(#[test]/#[bench])을 보존 루트로 잡을지.
    pub tests: bool,
    /// 모든 pub 아이템을 보존 루트로 잡을지(라이브러리용).
    pub retain_public: bool,
    /// 추가 보존 루트 ID.
    pub extra_roots: Vec<String>,
    /// ra_ap 의미 해석으로 본문 간선을 보강할지 — `semantic` feature 빌드 필요.
    /// 타입 해석 메서드 호출·매크로 확장·trait impl 행렬이 켜진다.
    pub semantic: bool,
    /// semantic 수확 결과를 디스크 캐시로 재사용할지 — syn 수확에는 무시된다.
    /// 캐시는 항상 부가적이다 — 손상·불일치는 조용히 새 수확으로 넘어간다.
    pub cache: bool,
    /// 의미 해석이 본문을 풀 타깃 트리플(`--target`) — 없으면 호스트다. 호스트의 해석을 다른 타깃의 확정
    /// 간선으로 쓰면 `#[cfg(unix)] use u::pick;`과 windows 쪽이 갈린 호출이 반대 대안에 붙는다. syn 수확은
    /// 모든 빌드의 합집합이라 이 값을 쓰지 않는다. 캐시 키에도 들어간다.
    pub target: Option<String>,
}

/// 파싱된 파일 AST 아레나 — 수확이 끝날 때까지 아이템이 살아 있어야 해서
/// 'static으로 누수시킨다. CLI는 짧게 살다 종료하므로 해제 비용이 없다.
type Arena = BTreeMap<PathBuf, &'static [syn::Item]>;

/// 분석 대상이 경로를 고르는 소스를 읽을 때의 크기 상한이다 — 모듈 파일([`parse_into`]),
/// include 입력, `schema`가 훑는 .rs가 같은 값을 쓴다. 생성 코드(수 MB)는 넉넉히 덮되, 상한 없는
/// 읽기가 거대한 sparse 파일을 통째로 메모리에 올리지 않게 한다(1 GiB 모듈 파일에 최대 RSS 약
/// 2 GB였다). 판단값이다(rustc의 문서화된 한도가 아니다) — 로컬 cargo 레지스트리 .rs 18,080개
/// 가운데 가장 큰 파일(encoding_rs data.rs)이 2.5 MiB다.
pub(crate) const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;

/// 분석 대상 소스를 `max_bytes`까지만 읽는다 — 정규 파일만 연다([`require_regular_file`]).
/// 정규 파일이 아니면 `InvalidInput`, 상한을 넘으면 `FileTooLarge`, 상한 안이지만 UTF-8이
/// 아니면 `InvalidData` 오류다. 크기를 UTF-8보다 먼저 본다: 상한+1 바이트에서 끊은 읽기가 다중
/// 바이트 문자를 가르면 상한을 넘는 정상 파일이 깨진 UTF-8로 보였다. 상한 초과를 따로 알려야
/// 수확이 그 파일을 읽기 오류가 아니라 limitation으로 다룬다([`parse_into`]).
pub(crate) fn read_source_bounded(path: &Path, max_bytes: u64) -> std::io::Result<String> {
    use std::io::Read;
    require_regular_file(path)?;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::FileTooLarge,
            format!("{} is larger than {max_bytes} bytes", path.display()),
        ));
    }
    // 문구는 std `read_to_string`과 같다 — 깨진 UTF-8 파일의 "cannot read" 오류가 바뀌지 않게 한다.
    String::from_utf8(bytes).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "stream did not contain valid UTF-8",
        )
    })
}

/// 분석 대상이 경로를 고른 소스가 정규 파일인지 연기 전에 본다 — `metadata`는 stat이라
/// FIFO에서도 막히지 않는다. FIFO는 여는 순간 쓰는 쪽을 영원히 기다리고 장치(`/dev/zero`,
/// 그것을 가리키는 링크)는 끝없이 읽혀, 보지 않고 읽으면 수확이 끝나지 않거나 메모리를 다
/// 쓴다. 정규 파일이 아니면 `InvalidInput`이고 문구에 해결 방향을 싣는다 — 호출자가 앞에
/// 경로를 붙인다.
fn require_regular_file(path: &Path) -> std::io::Result<()> {
    if std::fs::metadata(path)?.is_file() {
        return Ok(());
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "not a regular file (devices, FIFOs and directories are not read); \
         point it at a regular .rs file",
    ))
}

/// `dir`의 cargo 워크스페이스를 수확해 문서를 만든다.
/// 실패는 문자열 오류 — 빈 그래프로 성공한 척하지 않는다.
/// semantic 모드에서 cache가 켜져 있으면 소스 지문이 같은 이전 수확
/// 문서를 재사용한다 — ra_ap 로드가 수십 초라 반복 질의의 실제 병목이다.
pub fn load(dir: &Path, opts: &Options) -> Result<Document, String> {
    require_semantic_build(opts)?;
    let meta = cargo_meta::load(dir)?;
    load_with(dir, &meta, opts)
}

/// feature가 꺼진 빌드는 여기서 오류 — 조용히 syn으로 떨어지면
/// --semantic이 받은 결과가 의미 해석이 아니게 되어 거짓이 된다.
fn require_semantic_build(opts: &Options) -> Result<(), String> {
    if opts.semantic && !cfg!(feature = "semantic") {
        return Err(
            "--semantic requires a build with the `semantic` feature (cargo build --features semantic)"
                .to_string(),
        );
    }
    Ok(())
}

/// 이미 읽은 메타데이터로 [`load`]와 같은 문서를 만든다 — deps 보고서처럼 메타데이터를
/// 따로 쓰는 호출자가 한 실행에서 `cargo metadata`를 두 번 돌리지 않게 한다.
pub fn load_with(dir: &Path, meta: &Metadata, opts: &Options) -> Result<Document, String> {
    load_inner(dir, meta, opts, false).map(|(doc, _)| doc)
}

/// [`load`]와 같은 문서와, 그 문서를 만든 수확이 읽은 입력을 돌려준다 — 문서를 파일로
/// 쓰는 명령이 입력 보호 목록을 위해 워크스페이스를 다시 수확하지 않게 한다.
/// semantic 캐시가 적중하면 수확이 없어 입력은 None이다(호출자가 [`input_files`]로 찾는다).
pub(crate) fn load_with_inputs(
    dir: &Path,
    opts: &Options,
) -> Result<(Document, Option<HarvestInputs>), String> {
    require_semantic_build(opts)?;
    let meta = cargo_meta::load(dir)?;
    load_inner(dir, &meta, opts, true)
}

/// Git 변경 캡처만 검증한 revision 설정으로 수확한다. 기존 호출자의 Cargo 작업 디렉터리 계약은 바꾸지 않는다.
pub(crate) struct CapturedRevision(cargo_meta::CaptureContext);

impl CapturedRevision {
    pub(crate) fn new(root: &Path, project: &Path) -> Result<Self, String> {
        cargo_meta::CaptureContext::new(root, project).map(Self)
    }

    pub(crate) fn load_with_inputs(
        &self,
        opts: &Options,
    ) -> Result<(Document, Option<HarvestInputs>), String> {
        require_semantic_build(opts)?;
        let metadata = self.0.load()?;
        load_inner(self.0.project(), &metadata, opts, true)
    }
}

/// 캐시를 거친 수확 — `want_inputs`면 수확이 읽은 입력도 함께 돌려준다.
fn load_inner(
    dir: &Path,
    meta: &Metadata,
    opts: &Options,
    want_inputs: bool,
) -> Result<(Document, Option<HarvestInputs>), String> {
    require_semantic_build(opts)?;
    // 캐시 키는 모든 입력의 지문 — 지문을 못 재면 캐시를 끈다(실패는 부가적).
    let cache = if opts.semantic && opts.cache {
        fingerprint(dir, meta, opts).map(|key| (key, cache_path(meta)))
    } else {
        None
    };
    if let Some((key, path)) = &cache {
        if let Some(doc) = read_cache(path, *key, &meta.workspace_root) {
            return Ok((doc, None));
        }
    }
    let mut sink = Sink {
        want_edges: true,
        want_inputs,
        ..Default::default()
    };
    let (doc, uses_include) = harvest(dir, meta, opts, Some(&mut sink))?;
    if let Some((key, path)) = &cache {
        // 지문이 못 보는 입력을 소비한 문서는 캐시에 쓰지 않는다 —
        // include!/OUT_DIR 생성 파일과 루트 밖 #[path] 파일, 지문이
        // 건너뛰는 숨김 디렉터리 아래 정점은 stale을 만든다.
        if !uses_include && !has_uncovered_input(&doc, &meta.workspace_root) {
            let unwalked = unwalked_read_files(&sink.read_files, &meta.workspace_root);
            write_cache(path, *key, &doc, &unwalked);
        }
    }
    Ok((doc, sink.inputs))
}

/// syn 심볼 그래프와 정점별 소스 범위를 함께 돌려준다 — 소스 위치를 impact와
/// 같은 정점 ID로 귀속하려는 라이브러리 호출자용이다.
/// 기본 옵션(심볼 레벨, 외부 크레이트 정점 없음, semantic 없음)으로
/// 수확한다 — 정점 집합은 `impact`/`reach` 기본 실행과 같다. 간선까지 만든
/// 완전한 문서다. 정점 ID만 쓰는 `schema`는 간선 해석을 건너뛰는 같은 수확을 쓴다.
pub fn owner_spans(
    dir: &Path,
    meta: &Metadata,
) -> Result<(Document, Vec<harvest::OwnerSpan>), String> {
    let mut sink = Sink {
        spans: Some(Vec::new()),
        want_edges: true,
        ..Default::default()
    };
    let (doc, _) = harvest(dir, meta, &span_options(), Some(&mut sink))?;
    Ok((doc, sink.spans.unwrap_or_default()))
}

/// [`vertex_spans`]의 결과 — (정점 ID 집합, 정점별 소스 범위, 입력을 원한 수확이면 그 수확이
/// 읽은 입력). 입력은 문서를 파일로 쓰는 `schema --out`만 원한다.
pub(crate) type VertexSpans = (
    BTreeSet<String>,
    Vec<harvest::OwnerSpan>,
    Option<HarvestInputs>,
);

/// 정점 ID 집합과 정점별 소스 범위를 돌려준다 — `schema`가 relation-use 사실을
/// impact와 같은 정점 ID로 귀속하는 데 쓴다. 간선은 해석하지 않는다: 본문 이름
/// 팬아웃 간선이 대형 저장소에서 이 수확 시간·메모리의 대부분인데 귀속에는 정점과
/// 범위만 필요하다. 정점·범위는 1패스가 다 만들므로 [`owner_spans`]와 같다.
/// `want_inputs`면 이 수확이 읽은 입력도 넘긴다 — `schema --out`이 입력 보호 목록을 위해
/// cargo metadata와 모듈 트리 파싱을 한 번 더 하지 않게 한다.
pub(crate) fn vertex_spans(
    dir: &Path,
    meta: &Metadata,
    want_inputs: bool,
) -> Result<VertexSpans, String> {
    let mut sink = Sink {
        spans: Some(Vec::new()),
        want_edges: false,
        want_inputs,
        ..Default::default()
    };
    let (doc, _) = harvest(dir, meta, &span_options(), Some(&mut sink))?;
    Ok((
        vertex_id_set(doc),
        sink.spans.unwrap_or_default(),
        sink.inputs,
    ))
}

/// 정점 범위를 쓰는 수확의 옵션 — 심볼 레벨, 외부 크레이트 정점 없음, semantic 없음.
/// 정점 집합이 `impact`/`reach` 기본 실행과 같아야 사실의 usr가 그래프 정점이 된다.
fn span_options() -> Options {
    Options {
        symbol_level: true,
        ..Default::default()
    }
}

/// 간선 없이 만든 문서에서 정점 ID만 남긴다 — 간선이 빈 문서가 완전한 그래프처럼
/// 다른 질의로 흘러가지 않게 호출자에게는 ID 집합만 넘긴다.
fn vertex_id_set(doc: Document) -> BTreeSet<String> {
    doc.vertices.into_iter().map(|v| v.id).collect()
}

/// 수확 부산물을 받는 그릇 — 필요한 칸만 Some으로 채워 넘긴다.
///
/// `schema`는 정점 범위만, `routes`는 모듈 트리와 AST 아레나까지 받는다. 라우트
/// 추출이 핸들러 경로를 `impact`와 같은 정점 ID로 해석하려면 같은 수확의 이름
/// 표가 필요하다 — 따로 다시 만들면 ID 규칙이 갈라진다.
#[derive(Default)]
struct Sink {
    spans: Option<Vec<harvest::OwnerSpan>>,
    tree: Option<ModTree>,
    arena: Option<Arena>,
    want_tree: bool,
    /// 2패스(본문·속성 간선)를 돌릴지 — 정점 ID·범위·트리만 쓰는 호출자는 false다.
    /// sink 유무로 추정하지 않고 명시한다: 간선이 필요한 sink 호출자가 생겼을 때
    /// 조용히 간선 없는 문서를 받지 않게 하려는 것이다.
    want_edges: bool,
    /// 이 수확이 읽은 입력을 `inputs`로 넘길지 — 문서를 파일로 쓰는 호출자만 true다.
    want_inputs: bool,
    inputs: Option<HarvestInputs>,
    /// 이 수확이 모듈 트리를 키우며 읽은(또는 읽으려 한) 파일 — 파싱한 파일, 상한을 넘어 읽지 않은 파일,
    /// `#[path]`가 가리켰지만 없던 자리. 정점을 하나도 내지 않은 파일(빈 파일, `#[cfg]`로 갈린 선언의 다른 쪽)도
    /// 있다 — 캐시가 정점 위치만 보면 그런 파일의 변경을 놓친다.
    read_files: BTreeSet<PathBuf>,
    /// 읽지 않았거나(크기 상한) 파싱하지 않은(구문 깊이 상한) 모듈 파일 수 — 문서의 limitation을
    /// 받지 않는 호출자(`routes`)가 자기 문서에 그 공백을 적는다.
    unread_files: usize,
}

/// `routes`가 쓰는 수확 산출물 — 정점 ID·정점 범위·모듈 트리·AST 아레나.
/// 간선은 만들지 않으므로 문서 대신 정점 ID 집합만 싣는다.
pub(crate) struct Parts {
    pub(crate) vertex_ids: BTreeSet<String>,
    pub(crate) spans: Vec<harvest::OwnerSpan>,
    pub(crate) tree: ModTree,
    arena: Arena,
    /// 이 수확이 읽은 입력 — 입력을 원한 수확([`harvest_parts`]의 `want_inputs`)만 채운다.
    pub(crate) inputs: Option<HarvestInputs>,
    /// 크기 상한을 넘어 읽지 않았거나 구문 깊이 상한을 넘어 파싱하지 않은 모듈 파일 수. 그 파일의
    /// 라우트 등록·HTTP 호출은 보이지 않는다 — 라우트 문서는 그래프 문서의 limitation을 싣지 않으므로
    /// 추출기가 이 수로 자기 limitation을 낸다(조용히 빠뜨리지 않는다).
    pub(crate) unread_files: usize,
}

impl Parts {
    /// 모듈 하나의 (선언 파일, 아이템 목록) 묶음 — 인라인 모듈과 lib/bin 합본
    /// 루트를 수확과 같은 규칙으로 푼다.
    ///
    /// 테스트 전용 조건의 묶음은 뺀다 — 같은 이름의 `#[cfg(test)] mod api`와 `#[cfg(not(test))] mod api`는 한
    /// 모듈로 합쳐지고 모듈 정점의 조건이 비므로, 묶음의 조건을 보지 않으면 테스트 선언의 라우트·HTTP 호출·상수·
    /// 임포트가 `sourceSets.tests: "excluded"`인 문서에 실린다.
    pub(crate) fn module_items(&self, module: &str) -> Vec<(PathBuf, &'static [syn::Item])> {
        self.module_bundles(module)
            .into_iter()
            .map(|(file, items, _)| (file, items))
            .collect()
    }

    /// [`Parts::module_items`]와 같은 묶음에, 묶음마다 테스트가 아닌 모든 빌드에 있는가를 붙인다 — 갈린 선언의
    /// 조건이 테스트 밖에서 늘 참이 아니면(`#[cfg(unix)] mod sys`와 `#[cfg(windows)] mod sys`) 그 묶음의 상수는
    /// 일부 빌드에만 있다.
    pub(crate) fn module_bundles(
        &self,
        module: &str,
    ) -> Vec<(PathBuf, &'static [syn::Item], bool)> {
        let test_off = crate::cfgeval::Facts::test_off();
        module_groups(&self.tree, &self.arena, module)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|g| {
                let state = g
                    .cfg
                    .as_deref()
                    .map_or(Some(true), |cfg| crate::cfgeval::eval(cfg, &test_off));
                (state != Some(false)).then_some((g.file, g.items, state == Some(true)))
            })
            .collect()
    }
}

/// 기본 옵션(심볼 레벨)으로 수확하고 트리·아레나까지 돌려준다. 라우트 추출은
/// 간선을 읽지 않으므로 간선 해석을 건너뛴다. `want_inputs`면 이 수확이 읽은 입력도
/// `Parts::inputs`로 넘긴다 — `routes --out`이 입력 보호 목록을 위해 다시 파싱하지 않게 한다.
pub(crate) fn harvest_parts(
    dir: &Path,
    meta: &Metadata,
    want_inputs: bool,
) -> Result<Parts, String> {
    let mut sink = Sink {
        spans: Some(Vec::new()),
        want_tree: true,
        want_edges: false,
        want_inputs,
        ..Default::default()
    };
    let (doc, _) = harvest(dir, meta, &span_options(), Some(&mut sink))?;
    let (Some(tree), Some(arena)) = (sink.tree, sink.arena) else {
        return Err("internal error: harvest did not return its module tree".to_string());
    };
    Ok(Parts {
        vertex_ids: vertex_id_set(doc),
        spans: sink.spans.unwrap_or_default(),
        tree,
        arena,
        inputs: sink.inputs,
        unread_files: sink.unread_files,
    })
}

/// 수확이 읽은 입력 — 산출물이 덮어쓰면 안 되는 파일 목록의 재료다. 문서를 만든 수확이
/// 이것을 넘기면 `--out`이 보호 목록을 위해 워크스페이스를 다시 수확하지 않는다
/// (cargo metadata·전체 파싱을 한 번 더 해 대형 저장소에서 `--out` 시간이 두 배였다).
pub(crate) struct HarvestInputs {
    arena: Arena,
    orphan_files: Vec<PathBuf>,
    /// 하위 모듈·include 입력을 모르는 모듈 파일(경로순) — 크기 상한을 넘어 읽지 않은 파일과,
    /// 관대 모드로 트리만 다시 찾은 [`input_files`]에서는 읽거나 파싱하지 못한 파일도 있다
    /// (끝까지 간 수확은 그런 파일에서 실패한다).
    unloaded: Vec<PathBuf>,
    workspace_root: PathBuf,
}

/// `--out` 입력 보호 목록 — 덮어쓰면 안 되는 파일과, 목록에 빠진 입력이 있을 수 있는
/// 이유다. 이유가 있으면 호출자가 기존 출력 교체를 보수적으로 거부한다.
pub(crate) struct ProtectedInputs {
    /// 산출물이 덮어쓰면 안 되는 파일.
    pub(crate) files: Vec<PathBuf>,
    /// 리터럴로 풀지 못한 include 경로가 있다 — 그 대상은 목록에 없다.
    pub(crate) unresolved_includes: bool,
    /// 읽거나 파싱하지 못한 모듈 파일과 크기 상한을 넘어 읽지 않은 모듈 파일(경로순) — 파일은
    /// 목록에 있지만 그 파일이 선언한 하위 모듈·include 입력은 없다.
    pub(crate) unloaded_modules: Vec<PathBuf>,
}

impl HarvestInputs {
    /// 산출물 경로가 실제 수확 입력을 덮어쓰지 않도록 보호 목록을 만든다. 모듈·사용자 지정
    /// 타깃은 수확 아레나를, include 계열은 별도 경로 검사를 쓴다.
    pub(crate) fn protected_files(&self) -> ProtectedInputs {
        let mut files: BTreeSet<PathBuf> = self.arena.keys().cloned().collect();
        let unresolved_includes = include_inputs(&self.arena, &mut files);
        files.extend(self.orphan_files.iter().cloned());
        files.extend(self.unloaded.iter().cloned());
        let manifests = manifests_above(
            files
                .iter()
                .chain(std::iter::once(&self.workspace_root.join("Cargo.toml"))),
        );
        files.extend(manifests);
        ProtectedInputs {
            files: files.into_iter().collect(),
            unresolved_includes,
            unloaded_modules: self.unloaded.clone(),
        }
    }
}

/// 파일들의 조상 디렉터리에 있는 매니페스트·설정 파일 — 수확 입력이다. 디렉터리마다 한
/// 번만 본다: 파일마다 조상 전부를 stat하면 깊은 트리에서 파일 수 × 깊이 × 4번이다.
/// 이미 본 디렉터리에서 멈춰도 된다 — 처음 볼 때 그 위 조상까지 이미 다 봤다.
fn manifests_above<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> Vec<PathBuf> {
    let mut seen: BTreeSet<&Path> = BTreeSet::new();
    let mut found = Vec::new();
    for path in paths {
        for parent in path.ancestors().skip(1) {
            if !seen.insert(parent) {
                break;
            }
            #[cfg(test)]
            PROBED_DIRS.with(|c| c.set(c.get() + 1));
            for name in [
                "Cargo.toml",
                "Cargo.lock",
                ".rustograph.yml",
                ".rustograph.yaml",
            ] {
                let input = parent.join(name);
                if input.is_file() {
                    found.push(input);
                }
            }
        }
    }
    found
}

/// 문서를 만든 수확의 입력을 넘겨받지 못한 `--out`(수확하지 않은 `routes --role server`, 정점
/// 수확이 실패한 `schema`, semantic 캐시 적중)이 보호 목록을 다시 만든다. 모듈 트리만
/// 키운다 — 이름 해석·정점 수확은 보호 목록에 쓰이지 않는다. 파일 목록은
/// [`HarvestInputs::protected_files`]와 같다. 읽거나 파싱하지 못한 모듈 파일은 오류가 아니라
/// `unloaded_modules`다 — 그런 파일을 limitation으로 세고 문서를 내는 명령(`schema`)이 출력
/// 대상에 따라 성공·실패가 갈리지 않게 한다.
pub(crate) fn input_files(dir: &Path) -> Result<ProtectedInputs, String> {
    let metadata = cargo_meta::load(dir)?;
    let found = input_tree(&metadata, true)?;
    // 크기 상한을 넘어 읽지 않은 파일도 그 파일이 선언할 하위 모듈·include 입력을 모른다.
    let mut unloaded = found.unloaded.unwrap_or_default();
    unloaded.extend(found.oversized);
    unloaded.extend(found.too_deep);
    let inputs = HarvestInputs {
        arena: found.arena,
        orphan_files: found.tree.orphan_files,
        unloaded: unloaded.into_iter().collect(),
        workspace_root: metadata.workspace_root,
    };
    Ok(inputs.protected_files())
}

/// 매크로 확장을 추정하지 않고 리터럴 include 입력만 보호한다.
fn include_inputs(arena: &Arena, files: &mut BTreeSet<PathBuf>) -> bool {
    use syn::visit::Visit;
    #[derive(Default)]
    struct Includes {
        paths: Vec<(String, bool)>,
        unresolved: bool,
    }
    impl<'ast> Visit<'ast> for Includes {
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            let Some(name) = mac
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
            else {
                return;
            };
            if matches!(name.as_str(), "include" | "include_str" | "include_bytes") {
                match syn::parse2::<syn::LitStr>(mac.tokens.clone()) {
                    Ok(path) => self.paths.push((path.value(), name == "include")),
                    Err(_) => self.unresolved = true,
                }
            } else if nested_include(mac.tokens.clone()) {
                // macro_rules! 안의 경로는 확장 위치에 의존한다. 읽은 입력인
                // 척하지 않고 기존 산출물 교체를 보수적으로 막는다.
                self.unresolved = true;
            }
        }
    }
    let mut pending = Vec::new();
    let mut unresolved = false;
    for (file, items) in arena {
        let mut includes = Includes::default();
        for item in *items {
            includes.visit_item(item);
        }
        unresolved |= includes.unresolved;
        pending.extend(
            includes
                .paths
                .into_iter()
                .map(|(path, code)| (file.parent().unwrap_or(Path::new(".")).join(path), code)),
        );
    }
    let mut visited = BTreeSet::new();
    while let Some((file, code)) = pending.pop() {
        let file = file.canonicalize().unwrap_or(file);
        files.insert(file.clone());
        if !code || !visited.insert(file.clone()) {
            continue;
        }
        // 리터럴 경로는 분석 대상이 고른다 — 장치·FIFO·거대 파일도 될 수 있다. 못 읽으면
        // 읽은 입력인 척하지 않고 기존 산출물 교체를 보수적으로 막는다(보호 등록은 위에서 끝났다).
        let Ok(text) = read_source_bounded(&file, MAX_SOURCE_BYTES) else {
            unresolved = true;
            continue;
        };
        let mut includes = Includes::default();
        // 중첩이 상한을 넘는 입력은 파싱하지 않는다(스택 오버플로) — 그 안의 include를 모른다.
        if syntax_depth::exceeds_limit(&text) {
            unresolved = true;
            continue;
        }
        if let Ok(parsed) = syn::parse_file(&text) {
            includes.visit_file(&parsed);
        } else if let Ok(parsed) = syn::parse_str::<syn::Expr>(&text) {
            includes.visit_expr(&parsed);
        } else {
            unresolved = true;
        }
        unresolved |= includes.unresolved;
        pending.extend(
            includes
                .paths
                .into_iter()
                .map(|(path, code)| (file.parent().unwrap_or(Path::new(".")).join(path), code)),
        );
    }
    unresolved
}

/// 매크로 토큰 안의 include 호출은 syn 방문자가 확장하지 않는다.
fn nested_include(tokens: proc_macro2::TokenStream) -> bool {
    let tokens: Vec<_> = tokens.into_iter().collect();
    tokens.windows(2).any(|pair| {
        matches!(&pair[0], proc_macro2::TokenTree::Ident(name) if matches!(name.to_string().as_str(), "include" | "include_str" | "include_bytes"))
            && matches!(&pair[1], proc_macro2::TokenTree::Punct(punct) if punct.as_char() == '!')
    }) || tokens.into_iter().any(|token| match token {
        proc_macro2::TokenTree::Group(group) => nested_include(group.stream()),
        _ => false,
    })
}

/// `--target`의 cfg 팩트와, 추정했다면 문서에 남길 한계. rustc가 모르는 타깃은 오류다 — 추정으로 넘어가면 오타
/// 하나가 조건부 코드를 지우고도 유효한 타깃의 결과처럼 보인다. rustc를 쓸 수 없을 때만 트리플로 추정한다.
pub(crate) fn checked_target_facts(
    triple: &str,
) -> Result<(crate::cfgeval::Facts, Option<String>), String> {
    match cargo_meta::rustc_target_cfg(triple) {
        cargo_meta::TargetCfg::Lines(lines) => Ok((
            crate::cfgeval::Facts::from_cfg_lines(lines.iter().map(String::as_str)),
            None,
        )),
        cargo_meta::TargetCfg::Rejected(why) => {
            Err(format!("rustc does not accept --target {triple:?}: {why}"))
        }
        cargo_meta::TargetCfg::Unavailable => Ok((
            crate::cfgeval::Facts::from_triple(triple),
            Some(format!(
                "cfg facts for target {triple} are estimated from its name because rustc could not \
                 be run; a misspelled target is not detected"
            )),
        )),
    }
}

/// `--target`의 cfg 팩트 — `rustc --print cfg` 실측이 권위다.
/// rustc를 못 쓰거나 트리플을 모르면 트리플 추정으로 폴백한다(CLI는 모르는 트리플을 오류로 끝낸다).
/// 어느 쪽이든 프로필·feature·커스텀 --cfg 조건은 미지로 남는다.
pub fn target_facts(triple: &str) -> crate::cfgeval::Facts {
    if let Some(lines) = cargo_meta::rustc_cfg_lines(triple) {
        crate::cfgeval::Facts::from_cfg_lines(lines.iter().map(String::as_str))
    } else {
        crate::cfgeval::Facts::from_triple(triple)
    }
}

/// 문서 정점이 지문이 안 보는 파일을 가리키는가 — `#[path]`로
/// `../shared.rs`처럼 루트를 벗어난 파일, `OUT_DIR`/`include!`로 로드된
/// `target/` 아래 생성 파일, 지문 스캔이 건너뛰는 숨김 디렉터리 아래
/// 파일이면 지문이 바뀌지 않아 캐시가 stale해진다. 그런 문서는 캐시에
/// 쓰지 않는다 — 쓰기와 읽기 양쪽에서 검사해 구 스키마 엔트리도 걸러낸다.
/// 정점 대부분이 몇 안 되는 파일을 공유하므로 위치의 파일 부분을 모아 고유 파일만
/// 검사한다 — 정점마다 canonicalize하면 큰 저장소의 캐시 적중 경로가 이 검사에 초 단위를 쓴다.
fn has_uncovered_input(doc: &Document, root: &Path) -> bool {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let files: BTreeSet<&str> = doc
        .vertices
        .iter()
        .filter_map(|v| v.position.as_deref()?.rsplit_once(':').map(|(f, _)| f))
        .collect();
    files
        .into_iter()
        .any(|f| !fingerprint_covers(Path::new(f), &root))
}

/// 지문 스캔이 이 파일을 보는가 — fingerprint()의 순회 규칙과 같다:
/// 루트 안, target/ 아님, .cargo 외 숨김 디렉터리 아님.
fn fingerprint_covers(file: &Path, root: &Path) -> bool {
    #[cfg(test)]
    COVERAGE_PROBES.with(|c| c.set(c.get() + 1));
    let c = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    let Ok(rel) = c.strip_prefix(root) else {
        return false;
    };
    rel.components().all(|comp| {
        let std::path::Component::Normal(name) = comp else {
            return true;
        };
        let name = name.to_str().unwrap_or("");
        name != "target" && (!name.starts_with('.') || name == ".cargo")
    })
}

/// 캐시 파일 위치 — 워크스페이스 루트의 .rustograph/ 아래(gitignore됨).
fn cache_path(meta: &Metadata) -> PathBuf {
    meta.workspace_root.join(".rustograph/semantic-cache.json")
}

/// 수확 입력의 지문 — FNV-1a로 경로와 내용을 접는다.
/// 소스 하나라도 바뀌면 키가 달라진다. 지문 재기에 실패하면 None —
/// 캐시 없이 수확하는 것이 캐시 때문에 실패하는 것보다 항상 낫다.
/// 예전에는 내용 대신 크기와 mtime을 접어, 크기가 같은 편집 뒤 mtime이 보존되면(`git checkout`,
/// `rsync -t`, 1초 해상도 파일시스템) 낡은 그래프를 현재 것으로 돌려줬다.
fn fingerprint(dir: &Path, meta: &Metadata, opts: &Options) -> Option<u64> {
    fingerprint_with_producer(
        dir,
        meta,
        opts,
        b"rustograph-cache-v6-probed-inputs",
        Some(producer_fingerprint()),
    )
}

/// 같은 공개 버전의 로컬 후보라도 실제 그래프 생산 코드가 다르면 캐시를 섞지 않는다.
/// 빌드 스크립트·Git 실행 없이 컴파일한 원문과 의존 핀을 해시하므로 checkout 경로와 무관하다.
fn producer_fingerprint() -> u64 {
    static KEY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *KEY.get_or_init(|| {
        let mut h = 0xcbf29ce484222325u64;
        for (name, bytes) in [
            ("source", include_bytes!("source.rs").as_slice()),
            ("harvest", include_bytes!("harvest.rs").as_slice()),
            ("identity", include_bytes!("harvest/identity.rs").as_slice()),
            ("locals", include_bytes!("harvest/locals.rs").as_slice()),
            ("modtree", include_bytes!("modtree.rs").as_slice()),
            ("cargo_meta", include_bytes!("cargo_meta.rs").as_slice()),
            (
                "capture",
                include_bytes!("cargo_meta/capture.rs").as_slice(),
            ),
            ("sem", include_bytes!("sem.rs").as_slice()),
            ("fanout", include_bytes!("fanout.rs").as_slice()),
            ("graph", include_bytes!("graph.rs").as_slice()),
            ("cfgeval", include_bytes!("cfgeval.rs").as_slice()),
            ("lock", include_bytes!("../Cargo.lock").as_slice()),
        ] {
            for b in name
                .as_bytes()
                .iter()
                .chain(&(bytes.len() as u64).to_le_bytes())
                .chain(bytes)
            {
                h = (h ^ u64::from(*b)).wrapping_mul(0x100000001b3);
            }
        }
        h
    })
}

fn fingerprint_with_producer(
    dir: &Path,
    meta: &Metadata,
    opts: &Options,
    namespace: &[u8],
    producer: Option<u64>,
) -> Option<u64> {
    let mut h = 0xcbf29ce484222325u64;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
        }
    };
    // 스키마·도구 버전 — 출력 계약이 바뀌면 캐시도 무효다.
    // v2: 커버리지 규칙 강화(루트 밖·target/·숨김 디렉터리·include!) —
    // v1 아래 쓰인 엔트리는 새 규칙에서 불법일 수 있어 키가 다르다.
    // v3: 서로 다른 소스 선언의 ID를 분리한다. v2 문서는 충돌한 ID·간선을 품을 수 있다.
    // v5: 캐시 파일이 수확이 읽은 파일 가운데 걷기가 못 보는 것을 모두 적는다(정점이 없는 파일도). v4 파일은
    // 정점 위치에서만 그 목록을 만들어, 정점 없는 입력이 바뀌어도 적중했다.
    feed(namespace);
    if let Some(producer) = producer {
        feed(&producer.to_le_bytes());
    }
    feed(env!("CARGO_PKG_VERSION").as_bytes());
    feed(&graph::DOCUMENT_VERSION.to_le_bytes());
    // 툴체인과 빌드 env도 수확 입력이다 — rustc/ra_ap 버전과
    // RUSTFLAGS가 바뀌면 cfg 평가·의미 해석이 달라진다. 프로브
    // 실패는 지문 불가 — 캐시 없는 경로로 돌아간다.
    feed(cargo_meta::rustc_version()?.as_bytes());
    // 메타데이터 단계의 limitation(resolve 없음, 쓰지 않은 rust-toolchain 파일)은 문서에 실린다 —
    // 키에 넣어 다른 실행(다른 작업 디렉터리)의 캐시 문서가 그 사실을 잘못 싣거나 빠뜨리지 않게
    // 한다. 없으면 아무것도 넣지 않아 기존 키가 그대로다.
    for note in &meta.limitations {
        feed(note.as_bytes());
        feed(&[0]);
    }
    for (var, value) in build_env(std::env::vars_os()) {
        feed(var.as_bytes());
        feed(&[0]);
        feed(value.as_bytes());
        feed(&[0]);
    }
    feed(dir.canonicalize().ok()?.display().to_string().as_bytes());
    feed(&[
        opts.symbol_level as u8,
        opts.include_deps as u8,
        opts.tests as u8,
        opts.retain_public as u8,
    ]);
    // 의미 해석이 본문을 푼 타깃 — 호스트로 푼 문서를 다른 타깃의 것으로 재사용하지 않는다.
    feed(opts.target.as_deref().unwrap_or_default().as_bytes());
    feed(&[0]);
    let mut roots = opts.extra_roots.clone();
    roots.sort();
    for r in roots {
        feed(r.as_bytes());
        feed(&[0]);
    }
    // 워크스페이스 밖에서 이 빌드에 적용되는 Cargo 설정 — 상위 디렉터리와 CARGO_HOME의
    // `.cargo/config[.toml]`이 rustflags·`--cfg`·기본 타깃을 바꾼다.
    for config in outer_cargo_configs(&meta.workspace_root) {
        feed(config.display().to_string().as_bytes());
        feed(&[0]);
        feed_file(&config, &mut feed)?;
    }
    // 워크스페이스 아래의 모든 .rs와 매니페스트 — 어느 파일이든 바뀌면
    // 지문이 달라진다. target/은 산출물이라 건너뛰고 숨김 디렉터리 중
    // .cargo는 config가 빌드 입력을 바꾸니 포함한다. 디렉터리 항목
    // 하나라도 못 읽으면 지문이 부분적이니 None — 부분 지문은
    // stale 캐시를 재사용하는 최악의 경로다. 워크스페이스 밖의 로컬 `path` 의존은 정점이 없어도
    // 의미 해석이 그 소스로 타입을 푸니 같은 규칙으로 걷는다.
    let mut stack = vec![meta.workspace_root.clone()];
    stack.extend(outside_path_deps(meta));
    let mut files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut walked: BTreeSet<PathBuf> = BTreeSet::new();
    while let Some(d) = stack.pop() {
        if !walked.insert(d.clone()) {
            continue;
        }
        for e in std::fs::read_dir(&d).ok()? {
            let e = e.ok()?;
            let p = e.path();
            // file_type은 심볼릭 링크를 따라가지 않는다 — 링크된 디렉터리를
            // 걸으면 순환이 무한 루프다. 링크 자체는 건너뛰고, 그 안의
            // 파일을 쓰는 수확은 정점 위치가 커버리지 검사에 걸려
            // 캐시를 끈다.
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name != "target" && (!name.starts_with('.') || name == ".cargo") {
                    stack.push(p);
                }
                continue;
            }
            if fingerprint_walks(&p) {
                files.insert(p);
            }
        }
    }
    for p in files {
        feed(p.display().to_string().as_bytes());
        feed(&[0]);
        feed_file(&p, &mut feed)?;
    }
    Some(h)
}

/// 지문 걷기가 내용을 접는 파일인가 — `.rs`, 매니페스트·잠금 파일, 툴체인 지정 파일,
/// `.cargo/config[.toml]`(RUSTFLAGS·`--cfg`·rustflags를 바꾸면 cfg 평가와 수확 결과가 달라진다).
fn fingerprint_walks(p: &Path) -> bool {
    let name = p.file_name().and_then(|n| n.to_str());
    let under_cargo_cfg = p
        .parent()
        .and_then(|d| d.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == ".cargo");
    p.extension().is_some_and(|x| x == "rs")
        || matches!(
            name,
            Some("Cargo.toml" | "Cargo.lock" | "rust-toolchain" | "rust-toolchain.toml")
        )
        || (under_cargo_cfg && matches!(name, Some("config.toml" | "config")))
}

/// 파일 하나의 길이와 내용을 지문에 접는다. 정규 파일이 아니거나 읽지 못하면 None(지문 불가)이다.
/// [`MAX_SOURCE_BYTES`]를 넘는 파일은 수확도 읽지 않으니 길이와 mtime만 접는다 — 통째로 읽지 않는다.
fn feed_file(path: &Path, feed: &mut impl FnMut(&[u8])) -> Option<()> {
    use std::io::Read;
    let md = std::fs::metadata(path).ok()?;
    if !md.is_file() {
        return None;
    }
    feed(&md.len().to_le_bytes());
    if md.len() > MAX_SOURCE_BYTES {
        let mtime = md
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        feed(&mtime.as_secs().to_le_bytes());
        feed(&mtime.subsec_nanos().to_le_bytes());
        return Some(());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    feed(&(bytes.len() as u64).to_le_bytes());
    feed(&bytes);
    Some(())
}

/// 파일 내용만의 FNV-1a 지문(16진) — 걷기가 접지 않는 입력을 캐시 파일에 따로 적어 둘 때 쓴다.
fn content_fingerprint(path: &Path) -> Option<String> {
    let mut h = 0xcbf29ce484222325u64;
    feed_file(path, &mut |bytes: &[u8]| {
        for &b in bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
        }
    })?;
    Some(format!("{h:016x}"))
}

/// 빌드 결과를 바꾸는 환경변수(이름순) — rustflags·기본 타깃·컴파일러 선택. 타깃별
/// `CARGO_TARGET_<TRIPLE>_RUSTFLAGS`는 이름을 미리 알 수 없어 환경에서 찾는다. 예전에는 `RUSTFLAGS`와
/// `CARGO_ENCODED_RUSTFLAGS`만 봐, `CARGO_BUILD_RUSTFLAGS='--cfg x'`를 바꿔도 캐시가 적중했다.
fn build_env(
    vars: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(String, String)> {
    const NAMED: &[&str] = &[
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
        "CARGO_BUILD_TARGET",
        "RUSTC",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTUP_TOOLCHAIN",
    ];
    let mut found: Vec<(String, String)> = vars
        .into_iter()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .filter(|(k, _)| {
            NAMED.contains(&k.as_str())
                || (k.starts_with("CARGO_TARGET_") && k.ends_with("_RUSTFLAGS"))
        })
        .collect();
    found.sort();
    found
}

/// 워크스페이스 루트 밖에서 이 빌드에 적용되는 Cargo 설정 파일(있는 것만, 경로순) — 루트의 조상 디렉터리마다
/// `.cargo/config[.toml]`과 CARGO_HOME(없으면 `~/.cargo`)의 `config[.toml]`. 루트 안의 것은 걷기가 본다.
fn outer_cargo_configs(root: &Path) -> Vec<PathBuf> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut dirs: Vec<PathBuf> = root
        .ancestors()
        .skip(1)
        .map(|dir| dir.join(".cargo"))
        .collect();
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")));
    dirs.extend(home);
    let mut found: BTreeSet<PathBuf> = BTreeSet::new();
    for dir in dirs {
        for name in ["config.toml", "config"] {
            let file = dir.join(name);
            if std::fs::metadata(&file).is_ok_and(|md| md.is_file()) {
                found.insert(file);
            }
        }
    }
    found.into_iter().collect()
}

/// 워크스페이스 루트 밖에 있는 로컬 `path` 의존 패키지의 디렉터리 — 멤버가 아니고, 엔트리 파일이 루트와
/// cargo 홈(레지스트리·git 체크아웃) 밖에 있는 패키지다. 엔트리 파일에서 가장 가까운 `Cargo.toml`의
/// 디렉터리를 패키지 디렉터리로 본다.
fn outside_path_deps(meta: &Metadata) -> Vec<PathBuf> {
    let root = meta
        .workspace_root
        .canonicalize()
        .unwrap_or_else(|_| meta.workspace_root.clone());
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")))
        .map(|home| home.canonicalize().unwrap_or(home));
    let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for package in meta.packages.iter().filter(|p| !p.workspace_member) {
        for target in &package.targets {
            let src = target
                .src
                .canonicalize()
                .unwrap_or_else(|_| target.src.clone());
            if src.starts_with(&root) || cargo_home.as_ref().is_some_and(|h| src.starts_with(h)) {
                continue;
            }
            let package_dir = src
                .ancestors()
                .skip(1)
                .find(|dir| dir.join("Cargo.toml").is_file());
            if let Some(dir) = package_dir {
                dirs.insert(dir.to_path_buf());
            }
        }
    }
    dirs.into_iter().collect()
}

/// 문서의 정점 위치가 가리키는 파일 가운데 지문 걷기가 내용을 접지 않는 것(경로순) —
/// `#[path = "part.inc"] mod part;`처럼 확장자가 `.rs`가 아닌 모듈 파일이다. 캐시 파일에 그 내용 지문을
/// 따로 적어 두고 적중 전에 다시 잰다([`read_cache`]) — 예전에는 그 파일을 고쳐도 캐시가 적중했다.
fn unwalked_inputs(doc: &Document) -> BTreeSet<PathBuf> {
    doc.vertices
        .iter()
        .filter_map(|v| v.position.as_deref()?.rsplit_once(':').map(|(f, _)| f))
        .map(Path::new)
        .filter(|f| !fingerprint_walks(f))
        .map(Path::to_path_buf)
        .collect()
}

/// 수확이 읽은 파일 가운데 지문 걷기가 내용을 접지 않는 것 — 확장자가 `.rs`가 아니거나, 걷기가 들어가지 않는
/// 자리(루트 밖, `target/`, 숨김 디렉터리)에 있는 파일이다. 정점이 없어도 수확 입력이다:
/// `#[cfg(not(test))] #[path = "real.inc"] mod backend;`의 빈 `real.inc`에 함수를 더하면 그래프가 달라진다.
fn unwalked_read_files(read: &BTreeSet<PathBuf>, root: &Path) -> BTreeSet<PathBuf> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    read.iter()
        .filter(|f| !(fingerprint_walks(f) && fingerprint_covers(f, &root)))
        .cloned()
        .collect()
}

/// 캐시 파일에 적는 입력 하나의 지금 상태 — 내용 지문, 자리에 아무것도 없으면 [`ABSENT_INPUT`]. 있지만 재지
/// 못하면(정규 파일이 아니다, 읽기 실패) None이다.
fn input_state(file: &Path) -> Option<String> {
    match std::fs::symlink_metadata(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(ABSENT_INPUT.to_string()),
        _ => content_fingerprint(file),
    }
}

/// 수확 때 없던 입력 자리(`#[path]`가 가리킨 없는 파일)의 상태 값 — 16진 지문과 겹치지 않는다.
const ABSENT_INPUT: &str = "absent";

/// 걷기가 접지 않는 입력의 지금 상태 — 문서의 정점 위치가 가리키는 것([`unwalked_inputs`])과 수확이 읽은 것
/// `read`의 합집합이다. 하나라도 재지 못하면 None이다.
fn unwalked_states(doc: &Document, read: &BTreeSet<PathBuf>) -> Option<BTreeMap<String, String>> {
    unwalked_inputs(doc)
        .iter()
        .chain(read)
        .map(|file| Some((file.display().to_string(), input_state(file)?)))
        .collect()
}

/// 캐시 파일 크기 상한(바이트) — 문서 스냅샷과 같은 판단값이다.
const MAX_CACHE_BYTES: u64 = 512 * 1024 * 1024;

/// 캐시 파일을 [`MAX_CACHE_BYTES`]까지 읽는다 — 캐시 디렉터리와 파일이 심볼릭 링크가 아닌 진짜 디렉터리·정규
/// 파일일 때만이다. 캐시는 분석 대상 저장소 안의 경로라 저장소가 그 자리에 링크·FIFO·거대 파일을 둘 수 있다.
fn read_cache_text(path: &Path) -> Option<String> {
    use std::io::Read;
    let parent = std::fs::symlink_metadata(path.parent()?).ok()?;
    let file = std::fs::symlink_metadata(path).ok()?;
    if !parent.is_dir() || !file.is_file() || file.len() > MAX_CACHE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_CACHE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_CACHE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// 캐시 파일을 읽는다 — 지문이 다르거나 손상됐으면 None(새 수확).
/// 읽을 때도 커버리지 규칙을 검사한다 — 예전 스키마로 쓰인 엔트리가
/// 새 규칙에서 불법일 수 있다(스키마 마커와 이중 방어).
fn read_cache(path: &Path, key: u64, root: &Path) -> Option<Document> {
    #[derive(serde::Deserialize)]
    struct CacheFile {
        key: String,
        /// 지문 걷기가 접지 않는 입력의 상태([`unwalked_states`]).
        #[serde(default)]
        inputs: BTreeMap<String, String>,
        document: Document,
    }
    let src = read_cache_text(path)?;
    let cf: CacheFile = serde_json::from_str(&src).ok()?;
    if cf.key != format!("{key:016x}") || cf.document.version > graph::DOCUMENT_VERSION {
        return None;
    }
    if cf.document.vertex_ids().len() != cf.document.vertices.len() {
        return None;
    }
    if has_uncovered_input(&cf.document, root) {
        return None;
    }
    // 걷기가 못 보는 입력은 적어 둔 상태와 지금 상태가 같아야 한다 — 적힌 목록 전체를 다시 잰다(정점 위치만
    // 다시 재면 정점 없는 입력의 변경을 놓친다). 문서의 정점이 가리키는 그런 파일은 모두 목록에 있어야 한다.
    let recorded: BTreeSet<PathBuf> = cf.inputs.keys().map(PathBuf::from).collect();
    if !unwalked_inputs(&cf.document).is_subset(&recorded) {
        return None;
    }
    if unwalked_states(&cf.document, &recorded)? != cf.inputs {
        return None;
    }
    Some(cf.document)
}

/// 캐시를 쓴다 — 실패해도 수확 결과는 유효하니 조용히 넘긴다.
///
/// 캐시 디렉터리나 파일 자리에 심볼릭 링크·특수 파일이 있으면 쓰지 않는다 — 예전의 `std::fs::write`는 링크를
/// 따라가 분석 대상 저장소가 고른 임의의 파일을 덮어썼다. 같은 디렉터리의 임시 파일에 다 쓴 뒤 이름을 바꿔,
/// 중단돼도 잘린 JSON이 남지 않는다. 디렉터리를 새로 만들면 `.gitignore`(`*`)를 함께 둔다 — 추적되지 않은
/// 캐시가 작업 트리를 dirty로 만들어 `graph --out`의 revision이 빠지지 않게 한다.
///
/// `read`는 수확이 읽은 파일 가운데 걷기가 못 보는 것([`unwalked_read_files`])이다 — 지금 상태를 함께 적는다.
fn write_cache(path: &Path, key: u64, doc: &Document, read: &BTreeSet<PathBuf>) {
    #[derive(serde::Serialize)]
    struct CacheFile<'a> {
        key: &'a str,
        inputs: BTreeMap<String, String>,
        document: &'a Document,
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let Some(inputs) = unwalked_states(doc, read) else {
        return;
    };
    match std::fs::symlink_metadata(parent) {
        Ok(md) if md.is_dir() => {}
        Ok(_) => return,
        Err(_) => {
            if std::fs::create_dir(parent).is_err() {
                return;
            }
        }
    }
    let ignore = parent.join(".gitignore");
    if std::fs::symlink_metadata(&ignore).is_err() {
        let _ = write_new(&ignore, b"*\n");
    }
    // 자리에 이미 있는 것이 정규 파일이 아니면(링크·FIFO·디렉터리) 건드리지 않는다.
    if std::fs::symlink_metadata(path).is_ok_and(|md| !md.is_file()) {
        return;
    }
    let Ok(text) = serde_json::to_string(&CacheFile {
        key: &format!("{key:016x}"),
        inputs,
        document: doc,
    }) else {
        return;
    };
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let temporary = parent.join(format!(
        ".{}.{}-{nonce}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    if write_new(&temporary, text.as_bytes()).is_err() || std::fs::rename(&temporary, path).is_err()
    {
        let _ = std::fs::remove_file(&temporary);
    }
}

/// 새 파일에만 쓴다 — 자리에 무엇이든(링크 포함) 있으면 실패한다(`create_new`는 링크를 따라가지 않는다).
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
thread_local! {
    /// 2패스가 간선을 해석한 본문·속성 참조 수 — 정점 범위·모듈 트리만 쓰는 수확이 버릴
    /// 간선을 만들지 않는지 단위 테스트가 센다(테스트 스레드마다 따로).
    static LINKED_ITEMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 테스트용 — 이 스레드에서 지금까지 2패스가 간선을 해석한 본문·속성 참조 수.
#[cfg(test)]
fn linked_items() -> usize {
    LINKED_ITEMS.with(std::cell::Cell::get)
}

#[cfg(test)]
thread_local! {
    /// parse_into가 실제로 파싱한 파일 수 — `--out`이 입력 보호 목록을 만들려고 같은
    /// 워크스페이스를 다시 파싱하지 않는지 단위 테스트가 센다(테스트 스레드마다 따로).
    static PARSED_FILES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 테스트용 — 이 스레드에서 지금까지 parse_into가 파싱한 파일 수.
#[cfg(test)]
pub(crate) fn parsed_files() -> usize {
    PARSED_FILES.with(std::cell::Cell::get)
}

#[cfg(test)]
thread_local! {
    /// 캐시 커버리지 검사가 canonicalize한 파일 수 — 정점마다가 아니라 고유 파일마다
    /// 한 번만 재는지 단위 테스트가 센다(테스트 스레드마다 따로).
    static COVERAGE_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    /// 매니페스트 이름을 확인한 조상 디렉터리 수 — 보호 목록이 디렉터리마다 한 번만
    /// stat하는지 단위 테스트가 센다(테스트 스레드마다 따로).
    static PROBED_DIRS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 실제 수확 — 메타데이터 위에서 모듈 트리·간선을 조립한다.
/// (문서, include! 계열 매크로 사용 여부)를 돌린다 — include!는
/// 정점 위치에 안 나타나는 입력이라 캐시 판정이 별도로 필요하다.
/// `sink`가 주어지면 정점별 소스 범위(OwnerSpan)와 모듈 트리·아레나, 읽은 입력도 넘긴다.
/// sink가 간선을 원하지 않으면(`want_edges = false`) 2패스(본문·속성 간선)를 건너뛴다 —
/// 그 문서에는 간선과 2패스가 센 limitation이 없어 정점 ID만 믿을 수 있다.
fn harvest(
    dir: &Path,
    meta: &Metadata,
    opts: &Options,
    mut sink: Option<&mut Sink>,
) -> Result<(Document, bool), String> {
    let mut harvest = Harvest::default();
    let mut vertices: Vec<Vertex> = Vec::new();
    let mut edges: Vec<Edge> = Vec::new();
    let mut entry_roots: Vec<String> = Vec::new();
    let mut limitations = meta.limitations.clone();

    // 코드가 보는 lib 별칭 → 크레이트 정점. 스코프는 의존을 선언한
    // 크레이트다 — 같은 별칭을 멤버마다 다른 패키지에 물릴 수 있어
    // 전역 맵이면 last-wins로 오염된다. 멤버 의존은 붕괴하지 않고
    // 그 멤버의 루트 정점(타깃 이름)부터 걷는다 — 패키지 이름과
    // lib 타깃 이름이 다르면 패키지 이름 정점은 없다.
    // --deps일 때만 채운다 — 정점이 없는데 dep 경로가 해석되면
    // dangling 간선이 생긴다. 빈 표면 resolve는 옛 동작 그대로다.
    let dep_crates: modtree::DepCrates = if opts.include_deps {
        let mut dc = modtree::DepCrates::new();
        for d in &meta.dep_edges {
            let Some(&fi) = meta.by_id.get(&d.from) else {
                continue;
            };
            let from_pkg = &meta.packages[fi];
            if !from_pkg.workspace_member {
                continue;
            }
            let Some(&ti) = meta.by_id.get(&d.to) else {
                continue;
            };
            let to_pkg = &meta.packages[ti];
            // 멤버는 lib 루트 정점부터 걷는다 — lib 타깃 이름이 정점 ID다(proc-macro·cdylib도
            // lib으로 정규화돼 있다). lib이 없는 멤버(순수 bin 패키지)는
            // extern crate로 링크할 수 없으니 크레이트 정점으로 붕괴한다 —
            // bin-only면 bin 루트 정점, lib/bin이 전혀 없으면 패키지 정점.
            // 외부 패키지 정점은 항상 패키지 이름이다(emit_crate_level).
            let (vertex, member) = if to_pkg.workspace_member {
                match to_pkg.targets.iter().find(|t| t.kind == "lib") {
                    Some(t) => (t.name.clone(), true),
                    None => (to_pkg.crate_vertex(), false),
                }
            } else {
                (to_pkg.name.clone(), false)
            };
            // 의존 선언은 패키지의 수확되는 타깃(lib·bin)에 적용된다.
            // example/test/bench는 수확 범위 밖이라 스코프를 만들면 같은
            // 이름의 진짜 루트 스코프를 덮어쓸 수 있다.
            for t in &from_pkg.targets {
                if !matches!(t.kind.as_str(), "lib" | "bin") {
                    continue;
                }
                dc.insert(
                    t.name.clone(),
                    d.lib_name.clone(),
                    modtree::DepTarget {
                        vertex: vertex.clone(),
                        member,
                    },
                );
            }
        }
        dc
    } else {
        Default::default()
    };
    // 정점으로 존재하는 외부 크레이트 이름 — uses 간선 방출용.
    let dep_vertices: BTreeSet<String> = dep_crates.external.clone();

    emit_crate_level(
        meta,
        opts.include_deps,
        &mut vertices,
        &mut edges,
        &mut limitations,
    );

    let InputTree {
        mut tree,
        arena,
        markers,
        conditional_mods,
        uses_include,
        oversized,
        too_deep,
        ..
    } = input_tree(meta, false)?;
    for t in source_targets(meta).filter(|t| t.kind == "bin") {
        entry_roots.push(format!("{}::main", t.name));
    }
    if conditional_mods > 0 {
        limitations.push(format!(
            "{conditional_mods} modules behind #[cfg] were included without feature evaluation"
        ));
    }
    if !tree.orphan_files.is_empty() {
        limitations.push(format!(
            "{} .rs files are not reachable from any mod declaration (orphans)",
            tree.orphan_files.len()
        ));
    }
    let unharvested = unharvested_targets(meta);
    if unharvested > 0 {
        limitations.push(format!(
            "{unharvested} example/test/bench targets of workspace members are not harvested; \
             workspace items used only from them are reported unreachable, even with --tests \
             (which roots #[test] functions inside lib and bin targets only), and their own \
             modules are not checked by cycles or rules"
        ));
    }
    push_skipped_mods(&tree.skipped_mods, &mut limitations);
    push_unloaded_mods(&tree, &mut limitations);
    if !oversized.is_empty() {
        limitations.push(format!(
            "{} module files larger than {} MiB were not read; the items and submodules they \
             declare are missing, so dead can report code used only from them as unreachable",
            oversized.len(),
            MAX_SOURCE_BYTES >> 20
        ));
    }
    if !too_deep.is_empty() {
        limitations.push(format!(
            "{} module files nest syntax deeper than the analysis limit (brackets, operator chains \
             or else-if ladders past a cost of {}) and were not parsed; the items and submodules \
             they declare are missing, so dead can report code used only from them as unreachable",
            too_deep.len(),
            syntax_depth::MAX_SYNTAX_COST
        ));
    }

    // 스코프 2단계: 전 모듈의 아이템 표를 먼저 채우고(1단계), 그 다음
    // `use`를 해석한다(2단계). 임포트 해석이 다른 모듈의 아이템 표를 필요로
    // 하기 때문 — 한 패스로 하면 처리 순서에 따라 크로스 크레이트 임포트가
    // 조용히 유실된다.
    for mp in tree.modules.keys().cloned().collect::<Vec<_>>() {
        if let Some(groups) = module_groups(&tree, &arena, &mp) {
            // 갈린 선언의 묶음마다 조건이 다르다 — 아이템과 `use`가 제 묶음의 조건을 잃지 않게 적어 둔다.
            if groups.iter().any(|g| g.cfg.is_some()) {
                let cfgs = groups
                    .iter()
                    .flat_map(|g| g.items.iter().map(|_| g.cfg.clone()))
                    .collect();
                tree.item_bundle_cfgs.insert(mp.clone(), cfgs);
            }
            let items: Vec<&syn::Item> = groups.iter().flat_map(|g| g.items.iter()).collect();
            modtree::fill_items(&mut tree, &mp, &items);
        }
    }
    // 재노출(`pub use`)을 따라가는 해석은 다른 모듈의 임포트 표를 읽는다 — 표가 더 바뀌지 않을 때까지
    // 되풀이한다. 상한 안에서 끝나지 않은 모듈은 그 경로가 미해석일 수 있어 센다.
    let module_uses: Vec<(String, Vec<&syn::Item>)> = tree
        .modules
        .keys()
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|mp| {
            let groups = module_items(&tree, &arena, &mp)?;
            Some((mp, flatten_items(&groups)))
        })
        .collect();
    // 2015 판 타깃은 `use` 경로가 크레이트 기준이다 — 이 해석기의 규칙(2018 판 이후)과 달라, 앞 바퀴의 대상을 거둬
    // 지우지 않는다(`fill_imports_settled`).
    tree.edition_2015 = source_targets(meta)
        .filter(|t| t.edition == "2015")
        .map(|t| t.name.clone())
        .collect();
    let unsettled = modtree::fill_imports_settled(&mut tree, &module_uses, &dep_crates);
    if unsettled > 0 {
        limitations.push(format!(
            "{unsettled} modules still changed their `use` imports after {} resolution passes (re-export chains); paths through those imports may be unresolved",
            modtree::MAX_IMPORT_PASSES
        ));
    }
    push_import_settling(&tree, &mut limitations);

    // 1패스: 모듈·아이템 선언 — 정점과 contains/uses/implements 간선.
    let mut bodies: Vec<BodyItem<'_>> = Vec::new();
    // 연관 상수 초기식 — 상수 정점이 없어 소유 타입·트레이트(없으면 모듈)가 대신 소유한다.
    let mut assoc_bodies: Vec<BodyItem<'_>> = Vec::new();
    let mut impls: Vec<harvest::ImplBlock<'_>> = Vec::new();
    let mut attr_refs: Vec<harvest::AttrRef> = Vec::new();
    let mut decl_refs: Vec<harvest::DeclRef> = Vec::new();
    let mut test_roots: Vec<String> = Vec::new();
    let mut annotated_roots: Vec<String> = Vec::new();
    // 지역명이 fn owner_spans와 같으면 이름 해석이 함수 정점으로 읽어 거짓 순환이 된다.
    let mut item_spans: Vec<harvest::OwnerSpan> = Vec::new();
    let mut identity_registry = harvest::identity::Registry::default();
    for mp in tree.modules.keys().cloned().collect::<Vec<_>>() {
        let mh = harvest_module(
            &mut tree,
            &arena,
            &markers,
            &mp,
            &mut harvest,
            &dep_vertices,
            &mut identity_registry,
        );
        vertices.push(mh.vertex);
        edges.extend(mh.edges);
        vertices.extend(mh.decls.vertices);
        annotated_roots.extend(mh.decls.entry_roots);
        test_roots.extend(mh.decls.test_roots);
        bodies.extend(mh.decls.bodies);
        assoc_bodies.extend(mh.decls.assoc_bodies);
        attr_refs.extend(mh.decls.attr_refs);
        decl_refs.extend(mh.decls.decl_refs);
        impls.extend(mh.decls.impls);
        item_spans.extend(mh.decls.owner_spans);
    }
    // 트레이트 선언 메서드는 1패스에서 다 수확됐다 — self 타입이 워크스페이스 밖인 impl의 본문을
    // 그 선언 메서드가 대신 소유할 수 있는지 이 목록으로 본다.
    let declared_methods: BTreeSet<String> = vertices
        .iter()
        .filter(|v| v.kind == Kind::Method)
        .map(|v| v.id.clone())
        .collect();
    let mut foreign_bodies: Vec<BodyItem<'_>> = Vec::new();
    let mut foreign_trait_methods: Vec<harvest::ForeignTraitMethod> = Vec::new();
    let mut proxy_assoc_bodies: Vec<BodyItem<'_>> = Vec::new();
    let mut proxy_decl_refs: Vec<harvest::DeclRef> = Vec::new();
    for block in &impls {
        let krate = modtree::crate_of(&block.items_module);
        let parts = harvest::impls_with_identities(
            std::slice::from_ref(block),
            &krate,
            &tree,
            &declared_methods,
            &mut harvest,
            &mut identity_registry,
        );
        vertices.extend(parts.vertices);
        edges.extend(parts.edges);
        attr_refs.extend(parts.attr_refs);
        bodies.extend(parts.bodies);
        annotated_roots.extend(parts.entry_roots);
        foreign_bodies.extend(parts.foreign_bodies);
        foreign_trait_methods.extend(parts.foreign_trait_methods);
        assoc_bodies.extend(parts.assoc_bodies);
        decl_refs.extend(parts.decl_refs);
        proxy_assoc_bodies.extend(parts.proxy_assoc_bodies);
        proxy_decl_refs.extend(parts.proxy_decl_refs);
    }
    let identities = identity_registry.identify(&mut vertices, &meta.workspace_root);
    drop(identity_registry);
    edges = identities.edges(edges, true);
    edges.extend_from_slice(identities.members());
    for body in &mut bodies {
        body.id = identities.owner(&body.id, &body.module, &body.file, body.range.start);
    }
    // 대신 소유시킨 본문·간선은 선언 메서드와 트레이트가 정점으로 남았을 때만 쓴다 — 같은 경로의 트레이트
    // 선언이 여럿이라 선언 메서드가 소스 인스턴스 ID로 바뀌었으면 impl 모듈 소유 본문만 남는다(유령 정점 금지).
    let vertex_ids: BTreeSet<&str> = vertices.iter().map(|v| v.id.as_str()).collect();
    // 워크스페이스 밖 타입의 impl이 구현한 트레이트다. self 타입 정점이 없어 implements 간선을 둘 수 없으니 선언
    // 메서드에서 트레이트로 references 간선을 둔다 — 워크스페이스 밖 타입에만 구현한 확장 트레이트(`impl ItemIdent
    // for syn::Item`)는 이것이 없으면 메서드를 써도 트레이트 정점이 unreachable이었다.
    for m in foreign_trait_methods {
        if vertex_ids.contains(m.method.as_str()) && vertex_ids.contains(m.trait_id.as_str()) {
            let mut e = Edge::new(m.method, m.trait_id, EdgeKind::References);
            e.cfg = m.cfg;
            edges.push(e);
        }
    }
    // 선언 메서드가 대신 소유할 본문 — 2패스 뒤에 그 소유로 다시 풀어 추정 간선으로만 싣는다.
    let mut proxy_bodies: Vec<BodyItem<'_>> = Vec::new();
    for body in foreign_bodies {
        if body.id == body.module {
            // 확정 간선은 impl이 선언된 모듈이 소유한다 — 의존이 실제로 나가는 곳이다. 선언 메서드가
            // 소유하면 트레이트 모듈에서 impl 모듈로 가는 거짓 의존이 규칙 위반·순환으로 보였다.
            bodies.push(body);
        } else if vertex_ids.contains(body.id.as_str())
            && body
                .id
                .rsplit_once("::")
                .is_some_and(|(trait_id, _)| vertex_ids.contains(trait_id))
        {
            proxy_bodies.push(body);
        }
    }
    // 다른 크레이트의 타입이 소유한 사본도 그 타입이 정점으로 남았을 때만 쓴다 — 확정 간선은 impl 모듈이 이미 낸다.
    proxy_assoc_bodies.retain(|body| vertex_ids.contains(body.id.as_str()));
    proxy_decl_refs.retain(|r| vertex_ids.contains(r.owner.as_str()));
    // 연관 상수 초기식은 소유 타입·트레이트가 정점으로 남았을 때만 그 소유다. 같은 경로의 선언이 여럿이라
    // 소스 인스턴스 ID로 갈렸으면 어느 인스턴스의 상수인지 구문으로 모른다 — 선언 모듈이 소유한다(유령 정점 금지).
    // enum 판별값은 선언 위치로 제 인스턴스를 안다.
    for body in &mut assoc_bodies {
        body.id = identities.owner(&body.id, &body.module, &body.file, body.range.start);
        if !vertex_ids.contains(body.id.as_str()) {
            body.id = body.module.clone();
        }
    }
    for span in &mut item_spans {
        let module = span
            .id
            .rsplit_once("::")
            .map(|(module, _)| module)
            .unwrap_or_default();
        span.id = identities.owner(&span.id, module, &span.file, span.range.start);
    }
    identities.attributes(&mut attr_refs);
    for r in &mut decl_refs {
        r.owner = identities.owner(&r.owner, &r.module, &r.file, r.start);
        // impl의 self 타입이 소스 인스턴스 ID로 갈렸으면 연관 상수처럼 선언 모듈이 소유한다(유령 정점 금지).
        if !vertex_ids.contains(r.owner.as_str()) {
            r.owner = r.module.clone();
        }
    }
    identities.roots(&mut entry_roots);
    identities.annotated_roots(&mut annotated_roots, false);
    entry_roots.extend(annotated_roots);
    identities.annotated_roots(&mut test_roots, true);
    if identities.groups > 0 {
        limitations.push(format!(
            "{} declaration paths have {} additional distinct source instances; source-instance IDs preserve them independently, and syntactically ambiguous references remain tentative",
            identities.groups, identities.extra
        ));
    }
    if let Some(out) = sink.as_deref_mut().and_then(|k| k.spans.as_mut()) {
        collect_owner_spans(&tree, &impls, &bodies, item_spans, out);
    }

    // 2패스 전체(메서드 색인·본문·속성 간선)는 간선을 쓰는 수확만 돈다 — 정점 ID·범위·
    // 트리만 쓰는 sink(schema·routes)에는 버려질 일이라 건너뛴다.
    let want_edges = sink.as_ref().is_none_or(|k| k.want_edges);
    if want_edges {
        #[cfg(test)]
        LINKED_ITEMS.with(|c| c.set(c.get() + bodies.len() + attr_refs.len()));
        // 메서드 이름 → ID 인덱스 — 이름 팬아웃 폴백에 쓴다(semantic에서는
        // ra가 해석하지 못한 호출에만 쓰인다). 후보는 본문 크레이트의 의존 폐포로 좁힌다.
        let fan_out_scope = fan_out_reach(meta);
        let mut method_index: BTreeMap<String, Vec<String>> = BTreeMap::new();
        // 메서드 ID → 선언마다의 조건(`None`은 조건 없는 선언). 같은 ID의 선언이 여럿일 수 있다.
        let mut declared: BTreeMap<&str, Vec<Option<String>>> = BTreeMap::new();
        for v in &vertices {
            if v.kind == Kind::Method {
                if let Some(name) = v.id.rsplit("::").next() {
                    method_index
                        .entry(name.to_string())
                        .or_default()
                        .push(v.id.clone());
                }
                // 조건부 고유 메서드는 그 조건에서만 트레이트 구현을 가린다. 조건은 메서드·`impl`에 단 것만이
                // 아니다 — `#[cfg(test)] mod fake { impl super::S { .. } }`의 메서드는 선언한 모듈과 그 조상의
                // 조건 아래에만 있다(정점 ID는 타입의 경로라 모듈 조건이 ID에 드러나지 않는다).
                let declared_under = modtree::module_cfg_chain(&tree, &v.module)
                    .into_iter()
                    .fold(v.cfg.clone(), |all, cfg| {
                        modtree::with_import_cfg(&all, &Some(cfg))
                    });
                declared.entry(&v.id).or_default().push(declared_under);
            }
        }
        // 선언 하나라도 조건이 없으면 그 메서드는 늘 있다. 조건부 선언만 여럿이면(`#[cfg(test)]`와
        // `#[cfg(unix)]`의 같은 메서드) 어느 하나가 켜진 빌드에 있다 — 마지막 선언의 조건만 남기면 다른
        // 선언이 켜진 빌드의 호출이 끊긴다.
        for (id, conditions) in declared {
            let Some(mut all) = conditions.into_iter().collect::<Option<Vec<String>>>() else {
                continue;
            };
            all.sort();
            all.dedup();
            let condition = match all.len() {
                1 => all.remove(0),
                _ => format!("any({})", all.join(" , ")),
            };
            harvest
                .conditional_methods
                .insert(id.to_string(), condition);
        }

        // 2패스: 본문 — 모든 정점이 준비된 뒤에 해석한다.
        // semantic 엔진이 붙어 있으면 hir이 아는 본문은 타입 해석으로 정확히
        // 잡고, 모르는 본문(cfg 비활성·매크로 생성)만 syn 팬아웃으로 돌아간다.
        #[cfg(feature = "semantic")]
        let engine = if opts.semantic {
            // syn이 수확한 선언 위치 — 의미 해석 쪽에서 정규 ID 문자열이
            // 가리키는 정점의 provenance 검증에 쓴다(생성 정의 충돌 방지).
            let mut sites: BTreeMap<String, Vec<sem::Site>> = BTreeMap::new();
            for b in &bodies {
                sites.entry(b.id.clone()).or_default().push(sem::Site {
                    file: b.file.clone(),
                    range: b.range.clone(),
                    module: b.module.clone(),
                });
            }
            Some(sem::Engine::load(
                &meta.workspace_root,
                &sites,
                opts.target.as_deref(),
            )?)
        } else {
            None
        };
        #[cfg(feature = "semantic")]
        if let Some(eng) = &engine {
            let ids: BTreeSet<&str> = vertices.iter().map(|v| v.id.as_str()).collect();
            let mut st = sem::Stats::default();
            for b in &bodies {
                let site = sem::OwnerSite {
                    id: &b.id,
                    cfg: &b.cfg,
                    file: &b.file,
                    range: &b.range,
                    // 소유 크레이트·모듈 — 같은 파일을 둘이 넘는 문맥이
                    // 공유해도(공유 include!·`#[path]`) 선언 문맥으로 정확한
                    // 항목을 고른다.
                    krate: b.module.split("::").next().unwrap_or_default(),
                    module: &b.module,
                };
                let visible = fan_out_scope.get(site.krate);
                // 팬아웃 간선 예산은 syn 폴백과 함께 쓴다.
                st.fan_out_edges = harvest.fan_out_edges;
                let resolved = eng.body_edges_within(&site, &ids, &method_index, visible, &mut st);
                harvest.fan_out_edges = st.fan_out_edges;
                match resolved {
                    Some(es) => {
                        // 시그니처 간선은 엔진과 무관하게 syn이 권위다.
                        edges.extend(
                            identities
                                .edges(harvest::signature_edges(b, &tree, &dep_crates), false),
                        );
                        edges.extend(es);
                    }
                    None => {
                        st.unmapped += 1;
                        edges.extend(identities.edges(
                            harvest::bodies_within(
                                std::slice::from_ref(b),
                                &tree,
                                &dep_crates,
                                &method_index,
                                &fan_out_scope,
                                &mut harvest,
                            ),
                            false,
                        ));
                    }
                }
            }
            push_sem_stats(&st, eng.has_proc_macros(), &mut limitations, &mut harvest);
        } else {
            edges.extend(identities.edges(
                harvest::bodies_within(
                    &bodies,
                    &tree,
                    &dep_crates,
                    &method_index,
                    &fan_out_scope,
                    &mut harvest,
                ),
                false,
            ));
        }
        #[cfg(not(feature = "semantic"))]
        edges.extend(identities.edges(
            harvest::bodies_within(
                &bodies,
                &tree,
                &dep_crates,
                &method_index,
                &fan_out_scope,
                &mut harvest,
            ),
            false,
        ));

        // 밖 타입 impl 본문을 선언 메서드 소유로 다시 푼 간선 — 그 메서드를 부르는 곳에서 본문의
        // 호출이 닿게 하되 추정 간선이라 규칙·순환의 증거가 되지 않는다. 확정 간선과 미해석 셈은
        // impl 모듈 소유 사본이 이미 냈으니 이쪽 셈은 버린다(같은 본문을 두 번 세지 않는다).
        // 팬아웃 간선 예산은 수확 전체의 것이라 이어 세고, 예산 때문에 잇지 못한 호출은 이쪽 것도 센다.
        let mut proxy_harvest = Harvest {
            fan_out_edges: harvest.fan_out_edges,
            ..Harvest::default()
        };
        let mut proxied = harvest::bodies_within(
            &proxy_bodies,
            &tree,
            &dep_crates,
            &method_index,
            &fan_out_scope,
            &mut proxy_harvest,
        );
        // 다른 크레이트의 타입에 단 impl의 연관 상수·연관 타입·헤더 제네릭도 같다 — 확정 의존은 impl을 적은 크레이트의
        // 것이고, 그 타입에서는 추정으로만 닿는다. 타입 자신으로 가는 간선은 아래 연관 상수처럼 버린다.
        let mut of_types = harvest::bodies_within(
            &proxy_assoc_bodies,
            &tree,
            &dep_crates,
            &method_index,
            &fan_out_scope,
            &mut proxy_harvest,
        );
        of_types.retain(|e| e.from != e.to);
        proxied.extend(of_types);
        proxied.extend(harvest::decl_edges_within(
            &proxy_decl_refs,
            &tree,
            &dep_crates,
            &method_index,
            &mut proxy_harvest,
        ));
        for e in &mut proxied {
            e.tentative = true;
        }
        harvest.fan_out_edges = proxy_harvest.fan_out_edges;
        harvest.over_budget_method_calls += proxy_harvest.over_budget_method_calls;
        harvest
            .over_budget_method_names
            .append(&mut proxy_harvest.over_budget_method_names);
        edges.extend(identities.edges(proxied, false));

        // 연관 상수 초기식 — 상수 정점이 없어 의미 엔진에 맞출 선언 자리가 없으니 모드와 무관하게 syn이
        // 권위다. 소유 타입 자신으로 가는 간선(`const ZERO: Self = Self(0);`)은 버린다 — 재귀 데이터 정의가
        // 아닌데 타입의 자기 순환으로 읽힌다.
        let mut owned = harvest::bodies_within(
            &assoc_bodies,
            &tree,
            &dep_crates,
            &method_index,
            &fan_out_scope,
            &mut harvest,
        );
        owned.retain(|e| e.from != e.to);
        edges.extend(identities.edges(owned, false));

        // 속성 경로 참조 — 모드와 무관하게 syn이 권위다. `#[dep::attr]`나
        // `#[derive(dep::X)]`는 의미 해석이 더 잘 아는 것이 없다.
        edges.extend(identities.edges(
            harvest::attr_edges(&attr_refs, &tree, &dep_crates, &mut harvest),
            false,
        ));
        // 필드 타입·`macro_rules!` 본문 경로 — 속성처럼 모드와 무관하게 syn이 권위다.
        edges.extend(identities.edges(
            harvest::decl_edges_within(&decl_refs, &tree, &dep_crates, &method_index, &mut harvest),
            false,
        ));
    }

    let impossible = drop_impossible_edges(&mut edges, &vertices, &tree);
    if impossible > 0 {
        limitations.push(format!(
            "{impossible} edges were left out because their #[cfg] conditions contradict each other or those of their source item and its modules (for example `unix` and `not (unix)`); they exist in no build"
        ));
    }
    push_limitations(&harvest, &mut limitations);

    // 보존 루트 — 존재하는 정점만 루트가 된다. 테스트 빌드에만 있는 이름 없는 상수는 `#[test]`처럼 --tests일 때만
    // 루트다([`graph::test_only_anonymous_consts`]).
    let ids: BTreeSet<&str> = vertices.iter().map(|v| v.id.as_str()).collect();
    let test_only = graph::test_only_anonymous_consts(&vertices);
    let mut root_set: BTreeSet<String> = BTreeSet::new();
    for r in entry_roots {
        if ids.contains(r.as_str()) && (opts.tests || !test_only.contains(r.as_str())) {
            root_set.insert(r);
        }
    }
    // #[test]/#[bench] 진입점은 --tests일 때만 보존 루트다.
    if opts.tests {
        for r in test_roots {
            if ids.contains(r.as_str()) {
                root_set.insert(r);
            }
        }
    }
    if opts.retain_public {
        for v in &vertices {
            if v.exported {
                root_set.insert(v.id.clone());
            }
        }
    }
    let mut missing_roots = BTreeSet::new();
    for r in &opts.extra_roots {
        if ids.contains(r.as_str()) {
            root_set.insert(r.clone());
        } else {
            missing_roots.insert(r.as_str());
        }
    }
    if !missing_roots.is_empty() {
        limitations.push(format!(
            "{} requested root IDs do not exist in this source graph and were not added: {}; regenerate ID-keyed inputs for this revision before interpreting reachability",
            missing_roots.len(), missing_roots.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    limitations.extend(anonymous_roots_with_items(&vertices, &bodies, &root_set));

    let level = if opts.symbol_level {
        Level::Symbol
    } else {
        Level::Module
    };
    if let Some(k) = sink {
        k.unread_files = oversized.len() + too_deep.len();
        k.read_files = arena
            .keys()
            .chain(&oversized)
            .chain(&too_deep)
            .chain(&tree.unread_path_targets)
            .chain(&tree.probed_mod_files)
            .chain(
                tree.modules
                    .values()
                    .flat_map(|m| std::iter::once(&m.file).chain(&m.extra_files)),
            )
            .cloned()
            .collect();
        if k.want_inputs {
            k.inputs = Some(HarvestInputs {
                arena: arena.clone(),
                orphan_files: tree.orphan_files.clone(),
                unloaded: oversized.iter().chain(&too_deep).cloned().collect(),
                workspace_root: meta.workspace_root.clone(),
            });
        }
        if k.want_tree {
            k.tree = Some(tree);
            k.arena = Some(arena);
        }
    }
    Ok((
        graph::document(
            level,
            dir.display().to_string(),
            Some(meta.workspace_root.display().to_string()),
            root_set.into_iter().collect(),
            vertices,
            edges,
            limitations,
        ),
        uses_include,
    ))
}

/// 중첩 아이템을 품은 이름 없는 상수 루트를 센 limitation — 셀 것이 없으면 없다. 블록 안 아이템(`const _: () = { fn
/// f() { helper() } };`)에는 정점이 없어 함수 안 아이템처럼 그 간선을 상수가 소유하고, 상수는 늘 보존 루트라 그 아이템을
/// 아무도 쓰지 않아도 그것이 쓰는 것(`helper`)이 닿은 것으로 남는다 — rustc는 중첩 아이템을 따로 보고 경고한다. 상수의
/// 초기식이 부르는 중첩 `const fn`은 실제로 쓰이니 간선을 떼지 않고 센다. 이번 실행의 루트인 것만 센다(테스트 전용
/// 상수는 `--tests`일 때만 루트다).
fn anonymous_roots_with_items(
    vertices: &[Vertex],
    bodies: &[BodyItem<'_>],
    roots: &BTreeSet<String>,
) -> Option<String> {
    let anonymous: BTreeSet<&str> = vertices
        .iter()
        .filter(|v| v.is_anonymous_const())
        .map(|v| v.id.as_str())
        .collect();
    let count = bodies
        .iter()
        .filter(|b| anonymous.contains(b.id.as_str()) && roots.contains(&b.id))
        .filter(|b| harvest::has_nested_items(b.body))
        .count();
    (count > 0).then(|| {
        format!(
            "{count} `const _` retention roots contain nested items (fn, impl, ...); like items in a function body they have no vertex and their edges belong to the constant, so what they use stays reachable even where the nested item itself is never used"
        )
    })
}

/// 정점별 소스 범위를 모은다 — 본문 아이템(fn·메서드·const·static·
/// 트레이트 기본 메서드), 본문 없는 소유 아이템, 그리고 self 타입이
/// 해석된 impl 블록(메서드 밖 연관 아이템을 self 타입에 귀속)이다.
fn collect_owner_spans(
    tree: &ModTree,
    impls: &[harvest::ImplBlock<'_>],
    bodies: &[BodyItem<'_>],
    mut spans: Vec<harvest::OwnerSpan>,
    out: &mut Vec<harvest::OwnerSpan>,
) {
    for block in impls {
        if let Some(self_id) = tree.resolve_in(
            &block.items_module,
            &block.self_ty,
            &modtree::DepCrates::new(),
            modtree::Ns::Type,
        ) {
            spans.push(harvest::OwnerSpan {
                id: self_id,
                file: block.file.clone(),
                range: block.range.clone(),
            });
        }
    }
    spans.extend(bodies.iter().map(|b| harvest::OwnerSpan {
        id: b.id.clone(),
        file: b.file.clone(),
        range: b.range.clone(),
    }));
    *out = spans;
}

/// 이름 팬아웃이 크레이트마다 고유·트레이트 선언 메서드를 고를 수 있는 크레이트 — 타깃 루트 이름 →
/// (자기, 같은 패키지의 lib, 전이 의존 폐포 안 멤버 패키지의 lib).
///
/// 의존은 종류 전부(normal·dev·build)를 따른다 — 수확이 `#[cfg(test)]` 모듈까지 담아 dev 의존을 빼면
/// 테스트 코드의 실제 호출을 잃는다. cargo의 resolve 그래프는 기본 feature가 켜지 않은 optional 의존을
/// 빼지만 수확은 `#[cfg(feature)]` 뒤 코드도 담으므로, 멤버가 선언한 optional 멤버 의존도 따른다.
/// 정확한 해석보다 넓게(살아 있는 쪽으로) 잡는다 — 의존 크레이트의 dev 의존까지 따라가도 후보가 늘 뿐
/// 사라지지 않는다. resolve 그래프가 없으면(의존을 모르면) 빈 맵을 돌려 좁히지 않는다.
fn fan_out_reach(meta: &Metadata) -> fanout::Reach {
    let mut scope = fanout::Reach::new();
    if meta
        .limitations
        .iter()
        .any(|l| l == cargo_meta::NO_RESOLVE_GRAPH)
    {
        return scope;
    }
    let direct = package_dependencies(meta);
    for (i, p) in meta.packages.iter().enumerate() {
        if !p.workspace_member {
            continue;
        }
        let libs = closure_libs(meta, &direct, i);
        for t in p
            .targets
            .iter()
            .filter(|t| matches!(t.kind.as_str(), "lib" | "bin"))
        {
            // 같은 이름의 lib/bin은 루트를 공유한다 — 두 타깃의 폐포를 합친다.
            let visible = scope.entry(t.name.clone()).or_default();
            visible.extend(libs.iter().cloned());
            visible.insert(t.name.clone());
        }
    }
    scope
}

/// 패키지 인덱스마다 직접 의존하는 패키지 인덱스 — resolve 간선(종류 전부)에, 멤버가 선언한
/// optional 의존 중 워크스페이스 멤버인 것을 더한다(resolve에는 켜진 optional 의존만 있다).
fn package_dependencies(meta: &Metadata) -> Vec<BTreeSet<usize>> {
    let mut direct = vec![BTreeSet::new(); meta.packages.len()];
    for d in &meta.dep_edges {
        if let (Some(&from), Some(&to)) = (meta.by_id.get(&d.from), meta.by_id.get(&d.to)) {
            direct[from].insert(to);
        }
    }
    let member_index: BTreeMap<&str, usize> = meta
        .packages
        .iter()
        .enumerate()
        .filter(|(_, p)| p.workspace_member)
        .map(|(i, p)| (p.name.as_str(), i))
        .collect();
    for (i, p) in meta.packages.iter().enumerate() {
        if !p.workspace_member {
            continue;
        }
        for dep_name in &p.optional_deps {
            if let Some(&to) = member_index.get(dep_name.as_str()) {
                direct[i].insert(to);
            }
        }
    }
    direct
}

/// 패키지 `start`와 그 전이 의존 폐포 안 멤버 패키지들의 lib 타깃 이름이다. 작업 목록으로 걷는다 —
/// 재귀 함수는 자기 분석에서 symbol 순환이 된다. 의존 순환(dev 의존)은 방문 집합이 끊는다. 외부
/// 패키지는 메서드 정점이 없어 이름을 싣지 않지만 그 뒤의 멤버(`[patch]`로 바꾼 의존)까지는 걷는다.
fn closure_libs(meta: &Metadata, direct: &[BTreeSet<usize>], start: usize) -> BTreeSet<String> {
    let mut seen = BTreeSet::from([start]);
    let mut pending = vec![start];
    while let Some(k) = pending.pop() {
        for &dep_index in &direct[k] {
            if seen.insert(dep_index) {
                pending.push(dep_index);
            }
        }
    }
    seen.into_iter()
        .map(|k| &meta.packages[k])
        .filter(|p| p.workspace_member)
        .filter_map(|p| p.targets.iter().find(|t| t.kind == "lib"))
        .map(|t| t.name.clone())
        .collect()
}

/// 크레이트 정점과 `depends` 간선을 만든다.
fn emit_crate_level(
    meta: &Metadata,
    include_deps: bool,
    vertices: &mut Vec<Vertex>,
    edges: &mut Vec<Edge>,
    limitations: &mut Vec<String>,
) {
    let mut skipped = 0usize;
    // depends 간선의 양 끝은 *정점* ID여야 한다 — 멤버의 정점은 lib/bin
    // 타깃 이름이지 패키지 이름이 아니니, 패키지명→정점 ID를 매핑해 둔다.
    // 패키지명을 그대로 쓰면 `[lib] name`이 다른 멤버에서 dangling이 생긴다.
    let mut present: BTreeMap<String, String> = BTreeMap::new();
    for p in &meta.packages {
        // 워크스페이스 멤버는 타깃 루트 모듈이 크레이트 정점을 겸한다 —
        // rustc에서 타깃이 곧 크레이트이고, 별도 정점은 패키지명==타깃명일 때
        // 충돌한다.
        if p.workspace_member {
            let vertex = p.crate_vertex();
            // lib/bin 타깃이 없는 멤버(example·test·bench 타깃만 있는 패키지)는 겸임할
            // 루트 모듈이 없다 — depends 간선이 dangling하지 않게 정점을 만든다. proc-macro·
            // cdylib 같은 lib 계열 crate type은 cargo_meta가 "lib"으로 정규화해 여기 오지 않는다.
            if p.targets
                .iter()
                .all(|t| !matches!(t.kind.as_str(), "lib" | "bin"))
            {
                vertices.push(Vertex {
                    id: vertex.clone(),
                    kind: Kind::Crate,
                    krate: p.name.clone(),
                    module: p.name.clone(),
                    position: None,
                    exported: false,
                    generated: false,
                    cfg: None,
                    unsafe_: false,
                });
            }
            present.insert(p.name.clone(), vertex);
            continue;
        }
        if !include_deps {
            skipped += 1;
            continue;
        }
        vertices.push(Vertex {
            id: p.name.clone(),
            kind: Kind::Crate,
            krate: p.name.clone(),
            module: p.name.clone(),
            position: None,
            exported: false,
            generated: false,
            cfg: None,
            unsafe_: false,
        });
        present.insert(p.name.clone(), p.name.clone());
    }
    if skipped > 0 {
        limitations.push(format!(
            "{skipped} external crates were omitted (use --deps to include)"
        ));
    }
    let mut dev_edges = 0usize;
    for d in &meta.dep_edges {
        let (Some(f), Some(t)) = (meta.by_id.get(&d.from), meta.by_id.get(&d.to)) else {
            continue;
        };
        let (fp, tp) = (
            present.get(meta.packages[*f].name.as_str()),
            present.get(meta.packages[*t].name.as_str()),
        );
        let (Some(fp), Some(tp)) = (fp, tp) else {
            continue;
        };
        if !d.kind.is_empty() {
            dev_edges += 1;
        }
        edges.push(Edge::new(fp.clone(), tp.clone(), EdgeKind::Depends));
    }
    if dev_edges > 0 {
        limitations.push(format!("{dev_edges} dev/build dependency edges included"));
    }
}

/// 수확 입력 — 워크스페이스 멤버의 모듈 트리와 그 파일들의 AST 아레나다.
/// 수확과 `--out` 입력 보호가 [`input_tree`] 하나로 만들어, 보호 목록이 수확이 실제로
/// 읽은 파일과 갈라지지 않는다.
#[derive(Default)]
struct InputTree {
    /// 전 워크스페이스가 한 트리 — 크레이트 간 `othercrate::x` 해석이 가능해야 한다.
    tree: ModTree,
    arena: Arena,
    /// 아레나 파일마다의 generated — 파일 머리(앞 10줄)의 생성 코드 마커를 파싱할 때 읽은 원문으로
    /// 파일마다 한 번 판정해 둔다([`harvest::text_has_generated_marker`]). 그 파일의 모듈(크레이트)·
    /// 아이템·impl 메서드 정점이 모두 이 값을 쓰고, 인라인 모듈은 담은 파일의 값을 쓴다 — 규칙이 둘이면
    /// 한 파일이 모듈로는 생성물, 함수로는 손으로 쓴 코드가 됐다. 모듈마다 파일을 다시 통째로 읽으면
    /// 인라인 모듈이 수천 개인 생성 파일(prost 출력)에서 (모듈 수 × 파일 크기)를 읽었다.
    markers: BTreeMap<PathBuf, bool>,
    /// `#[cfg]` 뒤의 mod 선언 수 — 수확이 limitation으로 올린다.
    conditional_mods: usize,
    /// 수확 파일 중 include! 계열 매크로를 쓰는 파일이 있는가 — 캐시 판정에 쓴다.
    uses_include: bool,
    /// 읽거나 파싱하지 못한 모듈 파일 — Some이면 관대 모드다. 수확(None)은 그런 파일에서
    /// 오류로 끝나지만, `--out` 입력 보호는 파일을 적고 나머지 트리를 계속 찾는다. `schema`는
    /// 그런 파일을 unparsed-sources로 세고 문서를 내는데, 보호 목록 수집이 실패하면 `--out`일
    /// 때만 종료 2가 됐다. 크기 상한을 넘은 파일은 여기가 아니라 `oversized`에 적는다.
    unloaded: Option<BTreeSet<PathBuf>>,
    /// 크기 상한([`MAX_SOURCE_BYTES`])을 넘어 읽지 않은 모듈 파일 — 두 모드 모두 오류가 아니다.
    /// 수확은 limitation으로 세고 그 파일의 아이템·하위 모듈 없이 계속한다. 그 파일이 선언할 하위
    /// 모듈·include 입력을 모르므로 `--out` 입력 보호는 싣지 못한 모듈 파일처럼 다룬다(기존 출력
    /// 교체 거부).
    oversized: BTreeSet<PathBuf>,
    /// 구문 중첩이 [`syntax_depth::MAX_SYNTAX_COST`]를 넘어 파싱하지 않은 모듈 파일 — `oversized`와
    /// 같게 다룬다. 파싱 오류가 아니라 limitation인 이유: 재귀 하강 파서와 방문자가 스택을 넘겨
    /// 프로세스가 SIGABRT로 죽으면 0/1/2 종료 코드 계약도, 다른 파일의 분석도 남지 않는다.
    too_deep: BTreeSet<PathBuf>,
}

impl InputTree {
    /// 모듈 파일을 싣지 못한 오류를 처리한다 — 엄격 모드는 오류를 그대로 돌려주고, 관대
    /// 모드는 파일을 적고 넘어간다(그 파일이 선언한 하위 모듈은 트리에 실리지 않는다).
    fn tolerate(&mut self, file: &Path, error: String) -> Result<(), String> {
        match self.unloaded.as_mut() {
            Some(unloaded) => {
                unloaded.insert(file.to_path_buf());
                Ok(())
            }
            None => Err(error),
        }
    }
}

/// 수확하지 않는 워크스페이스 멤버 타깃(example·test·bench) 수 — 그 타깃에서만 쓰는 아이템은
/// 호출자가 그래프에 없어 unreachable로 보이므로 dead의 한계로 센다.
fn unharvested_targets(meta: &Metadata) -> usize {
    meta.packages
        .iter()
        .filter(|p| p.workspace_member)
        .flat_map(|p| &p.targets)
        .filter(|t| matches!(t.kind.as_str(), "example" | "test" | "bench"))
        .count()
}

/// 수확 대상 타깃 — 워크스페이스 멤버의 lib·bin이다. example/test/bench 타깃은
/// 수확 범위 밖이다(루트가 아님).
fn source_targets(meta: &Metadata) -> impl Iterator<Item = &cargo_meta::Target> {
    meta.packages
        .iter()
        .filter(|p| p.workspace_member)
        .flat_map(|p| &p.targets)
        .filter(|t| matches!(t.kind.as_str(), "lib" | "bin"))
}

/// 수확 대상 타깃마다 mod 선언을 따라 모듈 트리를 키우고, 어느 선언에도 닿지 않는
/// .rs를 orphan으로 센다. 이름 해석·정점 수확은 하지 않는다 — `--out` 입력 보호는
/// 읽은 파일만 알면 된다. `tolerant`가 false면 오류는 grow_tree가 낸 그대로고, true면
/// 싣지 못한 모듈 파일을 `unloaded`에 적는다.
fn input_tree(meta: &Metadata, tolerant: bool) -> Result<InputTree, String> {
    let mut found = InputTree {
        unloaded: tolerant.then(BTreeSet::new),
        ..Default::default()
    };
    let mut scan_roots: BTreeSet<PathBuf> = BTreeSet::new();
    for t in source_targets(meta) {
        if let Ok(f) = t.src.canonicalize() {
            if let Some(d) = f.parent() {
                scan_roots.insert(d.to_path_buf());
            }
        }
        grow_tree(&mut found, &t.name, &t.src)?;
    }
    // orphan .rs — 전 타깃 처리 후에 스캔한다. lib의 스캔이 bin 병합 전에
    // 돌면 main.rs가 orphan으로 오인된다. known은 공유 루트의 extra_files까지.
    let known: BTreeSet<PathBuf> = found
        .tree
        .modules
        .values()
        .flat_map(|m| std::iter::once(m.file.clone()).chain(m.extra_files.iter().cloned()))
        .collect();
    for root in scan_roots {
        scan_orphans(&root, &known, &mut found.tree);
    }
    Ok(found)
}

/// 타깃의 모듈 트리를 키운다 — mod 선언을 따라 파일을 발견한다.
/// `found.uses_include`는 수확 파일 중 하나라도 include! 계열 매크로를
/// 쓰면 true가 된다 — 그 입력은 정점 위치에 안 나타나 지문이 못 본다.
/// 싣지 못한 파일은 [`InputTree::tolerate`]가 모드에 따라 오류로 내거나 적는다.
fn grow_tree(found: &mut InputTree, root_path: &str, root_file: &Path) -> Result<(), String> {
    // 타깃 루트는 cargo metadata가 준 경로라 mod 대상처럼 미리 걸러지지 않는다 — 정규 파일이
    // 아니면(FIFO, `/dev/zero`를 가리키는 링크) 열지 않는다. 링크를 따라간 정규 경로로는 어느
    // 타깃인지 알 수 없어, 판정은 정규화 전 경로로 하고 오류에도 그 경로를 싣는다.
    let checked = require_regular_file(root_file).and_then(|()| root_file.canonicalize());
    let root_file = match checked {
        Ok(file) => file,
        Err(e) => {
            let error = format!("cannot read {}: {e}", root_file.display());
            return found.tolerate(root_file, error);
        }
    };
    match found.tree.modules.get_mut(root_path) {
        // lib와 같은 이름의 bin — 두 크레이트 인스턴스가 루트 경로를 공유한다.
        Some(m) => m.extra_files.push(root_file.clone()),
        None => {
            found.tree.modules.insert(
                root_path.to_string(),
                modtree::Module::new(root_file.clone(), true, true),
            );
        }
    }
    if let Err(e) = parse_into(found, &root_file) {
        found.tolerate(&root_file, e)?;
    }
    let mut queue = vec![root_path.to_string()];
    let mut visited: BTreeSet<String> = BTreeSet::new();
    while let Some(mp) = queue.pop() {
        if !visited.insert(mp.clone()) {
            continue;
        }
        let Some(mut groups) = module_groups(&found.tree, &found.arena, &mp) else {
            continue;
        };
        // 루트에서는 이 타깃의 루트 파일에 든 선언만 훑는다. lib과 같은 이름의 bin이 함께 쓰는
        // 루트의 다른 파일 선언은 그 타깃의 grow_tree가 훑는다(타깃 순서와 무관) — 여기서도
        // 훑으면 그 선언과 하위 트리를 이 타깃의 루트 파일을 조상으로 둔 사슬로 잘못 판정한다
        // (거짓 순환).
        if mp == root_path {
            groups.retain(|g| g.file == root_file);
        }
        // 묶음마다의 파일·조건·형태를 아이템과 함께 넘긴다 — 갈린 선언 아래의 자식이 제 묶음의 것을 물려받는다.
        let decls: Vec<modtree::ModDecl<'_>> = groups
            .iter()
            .flat_map(|g| g.items.iter().map(move |item| g.decl(item)))
            .collect();
        for sub in modtree::collect_target_submodules(
            Some(&root_file),
            &decls,
            &mp,
            &mut found.tree,
            &mut found.conditional_mods,
        ) {
            // `#[cfg]`로 갈린 같은 이름의 파일 모듈은 선언마다 파일이 있다 — 모두 읽는다.
            let module = &found.tree.modules[&sub];
            let files: Vec<PathBuf> = if module.file_module {
                std::iter::once(module.file.clone())
                    .chain(module.extra_files.iter().cloned())
                    .collect()
            } else {
                Vec::new()
            };
            for file in files {
                if let Err(e) = parse_into(found, &file) {
                    found.tolerate(&file, e)?;
                }
            }
            queue.push(sub);
        }
    }
    Ok(())
}

/// 디렉터리 아래를 훑어 선언된 모듈 파일 집합에 없는 .rs를 orphan으로 잡는다.
fn scan_orphans(dir: &Path, known: &BTreeSet<PathBuf>, tree: &mut ModTree) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            // file_type은 심볼릭 링크를 따라가지 않는다 — 링크된
            // 디렉터리 순환이 무한 루프를 만든다.
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                if let Ok(c) = p.canonicalize() {
                    if !known.contains(&c) && !tree.orphan_files.contains(&c) {
                        tree.orphan_files.push(c);
                    }
                }
            }
        }
    }
}

/// 파일을 파싱해 아레나에 넣고, 같은 원문으로 생성 코드 마커를 판정해 둔다. 파싱 실패는
/// limitation이 아니라 오류 — 읽은 파일을 못 읽는 것과 해석 못 하는 것은 다르다…지만
/// 실전에서는 조건부 생성 파일이 깨진 문법을 가질 수 있어 빈 목록으로 둔다.
/// 정규 파일이 아니면 열지 않고 "cannot read" 오류다 — `mod` 대상은 collect_submodules가,
/// 타깃 루트는 grow_tree가 미리 거르지만, stat이 실패해 걸러지지 않은 대상과 검사 뒤에 바뀐
/// 파일도 여기서 막는다. [`MAX_SOURCE_BYTES`]를 넘는 파일은 넘는지 알 만큼(상한+1 바이트)만
/// 읽고 오류 대신 `oversized`에 적는다 — 상한 없는 읽기는 거대한 sparse 파일을 통째로 메모리에
/// 올렸고, 정상인 거대 생성 파일일 수도 있다. 그 파일은 아레나에 없어 아이템·하위 모듈이 그래프에
/// 없고, 수확이 그 수를 limitation으로 센다.
fn parse_into(found: &mut InputTree, file: &Path) -> Result<(), String> {
    if found.arena.contains_key(file)
        || found.oversized.contains(file)
        || found.too_deep.contains(file)
    {
        return Ok(());
    }
    #[cfg(test)]
    PARSED_FILES.with(|c| c.set(c.get() + 1));
    let src = match read_source_bounded(file, MAX_SOURCE_BYTES) {
        Ok(src) => src,
        Err(e) if e.kind() == std::io::ErrorKind::FileTooLarge => {
            found.oversized.insert(file.to_path_buf());
            return Ok(());
        }
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    // include! 계열은 파일 경로 인자를 받아 별도 입력을 읽는다 —
    // 그 입력 파일은 정점 위치에 안 나타나 지문 밖이다.
    if !found.uses_include
        && (src.contains("include!")
            || src.contains("include_str!")
            || src.contains("include_bytes!"))
    {
        found.uses_include = true;
    }
    if syntax_depth::exceeds_limit(&src) {
        found.too_deep.insert(file.to_path_buf());
        return Ok(());
    }
    match syn::parse_file(&src) {
        Ok(ast) => {
            found
                .markers
                .insert(file.to_path_buf(), harvest::text_has_generated_marker(&src));
            found
                .arena
                .insert(file.to_path_buf(), Box::leak(ast.items.into_boxed_slice()));
            Ok(())
        }
        Err(e) => Err(format!("parse error in {}: {e}", file.display())),
    }
}

/// 모듈의 아이템 그룹 — (선언 파일, 그 파일의 아이템 목록) 쌍.
/// 파일 모듈은 파일 AST(루트는 extra_files까지 — 같은 이름의 lib/bin이
/// 루트를 공유할 때 각 아이템의 실제 파일을 보존해야 semantic 엔진이
/// 본문 소유자를 올바른 소스에 맞춘다), 인라인 모듈은 조상의 mod 본문.
fn module_items(
    tree: &ModTree,
    arena: &Arena,
    path: &str,
) -> Option<Vec<(PathBuf, &'static [syn::Item])>> {
    let groups = module_groups(tree, arena, path)?;
    Some(groups.into_iter().map(|g| (g.file, g.items)).collect())
}

/// 모듈의 아이템 묶음 하나 — 선언 파일과 그 아이템, 그리고 `#[cfg]`로 갈린 같은 이름의 선언이면 그 선언의 조건.
struct ItemGroup {
    file: PathBuf,
    items: &'static [syn::Item],
    /// 이 묶음을 감싼 `mod` 선언이 같은 이름의 다른 선언과 갈려 있을 때 그 선언(과 그런 조상)의 `#[cfg]` —
    /// 아이템이 그 조건을 물려받는다. 선언이 하나뿐이면 None이다(조건은 모듈 정점에 있다).
    cfg: Option<String>,
    /// 인라인 `mod` 본문인가 — 파일 선언과 인라인 선언이 섞인 모듈에서 자식의 기준 디렉터리를 가른다.
    inline: bool,
    /// 같은 이름의 인라인 선언이 여럿일 때 이 본문의 실효 디렉터리([`modtree::ModDecl::dir`]) — 그런 본문 안의
    /// 인라인 모듈도 물려받는다. 선언이 하나뿐이면 `None`이고 모듈 정점의 디렉터리를 쓴다.
    dir: Option<PathBuf>,
}

impl ItemGroup {
    /// 이 묶음에 놓인 아이템 `item`을 선언으로 본다.
    fn decl<'a>(&'a self, item: &'a syn::Item) -> modtree::ModDecl<'a> {
        modtree::ModDecl {
            item,
            file: &self.file,
            cfg: self.cfg.as_deref(),
            inline: self.inline,
            dir: self.dir.as_deref(),
        }
    }
}

/// 파일 선언과 인라인 선언이 섞인 모듈 `path`(이름 `name`)의 인라인 본문들 — 부모의 묶음마다 찾는다. 그 모듈은
/// 갈린 선언이니 본문은 늘 제 선언의 조건을 물려받는다. 인라인 본문이 여럿이면 본문마다 제 디렉터리를 싣는다.
fn inline_bodies(
    tree: &ModTree,
    parent: &str,
    parent_groups: &[ItemGroup],
    name: &str,
) -> Vec<ItemGroup> {
    let mut out = Vec::new();
    let mut dirs = Vec::new();
    for group in parent_groups {
        for it in group.items {
            let syn::Item::Mod(m) = it else { continue };
            let Some((_, content)) = &m.content else {
                continue;
            };
            if m.ident == name {
                dirs.push((
                    modtree::inline_mod_dir(tree, parent, &group.decl(it)),
                    group.dir.is_some(),
                ));
                out.push(ItemGroup {
                    file: group.file.clone(),
                    items: content,
                    cfg: modtree::with_import_cfg(&modtree::cfg_of(&m.attrs), &group.cfg),
                    inline: true,
                    dir: None,
                });
            }
        }
    }
    let split = out.len() > 1;
    for (group, (dir, inherited)) in out.iter_mut().zip(dirs) {
        if split || inherited {
            group.dir = dir;
        }
    }
    out
}

/// [`module_items`]에 묶음마다의 선언 조건을 더한 것. 같은 부모가 같은 이름의 모듈을 두 번 선언하면
/// (`#[cfg(not(test))] mod backend { .. }`와 `#[cfg(test)] mod backend { .. }`) 그 모듈은 모든 선언의 합집합이다 —
/// 예전에는 마지막 선언의 본문만 남아 다른 빌드의 하위 트리가 통째로 사라졌다.
fn module_groups(tree: &ModTree, arena: &Arena, path: &str) -> Option<Vec<ItemGroup>> {
    let module = tree.modules.get(path)?;
    if module.file_module {
        let files = std::iter::once(&module.file).chain(&module.extra_files);
        let mut groups: Vec<ItemGroup> = files
            .filter_map(|f| {
                Some(ItemGroup {
                    file: f.clone(),
                    items: arena.get(f).copied()?,
                    cfg: module.file_cfgs.get(f).cloned().flatten(),
                    inline: false,
                    dir: None,
                })
            })
            .collect();
        // 같은 이름의 인라인 선언도 있으면 그 본문도 이 모듈의 묶음이다.
        if module.inline_dir.is_some() {
            let (parent, name) = path.rsplit_once("::")?;
            let parent_groups = module_groups(tree, arena, parent).unwrap_or_default();
            groups.extend(inline_bodies(tree, parent, &parent_groups, name));
        }
        return Some(groups);
    }
    // 인라인 모듈: 같은 파일을 쓰는 파일-모듈 조상까지 올라간다.
    let mut top = path.to_string();
    loop {
        let m = tree.modules.get(&top)?;
        if m.file_module {
            break;
        }
        top = modtree::parent_of(&top)?;
    }
    // 병합 루트의 대표 파일과 이 인라인 모듈이 선언된 실제 파일은 다를 수 있다. 갈린 파일 모듈 아래면 그
    // 선언마다의 파일에서 찾는다.
    let top_module = tree.modules.get(&top)?;
    let mut current: Vec<ItemGroup> = if top_module.file_cfgs.is_empty() {
        vec![ItemGroup {
            file: module.file.clone(),
            items: arena.get(&module.file).copied()?,
            cfg: None,
            inline: !top_module.file_module,
            dir: None,
        }]
    } else {
        module_groups(tree, arena, &top)?
    };
    // 파일 루트에서 목표까지 인라인 mod 본문을 따라 내려간다 — 같은 이름의 선언이 여럿이면 모두 따른다.
    let rel = path.strip_prefix(&format!("{top}::"))?;
    let mut parent = top.clone();
    for seg in rel.split("::") {
        // 본문마다 (묶음, 그 선언의 조건, 그 선언의 디렉터리 — 갈린 선언이거나 갈린 조상 아래일 때 쓴다).
        let mut next: Vec<(ItemGroup, Option<String>, Option<PathBuf>)> = Vec::new();
        for group in &current {
            for it in group.items {
                let syn::Item::Mod(m) = it else { continue };
                let Some((_, content)) = &m.content else {
                    continue;
                };
                if m.ident == seg {
                    let inner = ItemGroup {
                        file: group.file.clone(),
                        items: content,
                        cfg: group.cfg.clone(),
                        inline: true,
                        dir: None,
                    };
                    let dir = modtree::inline_mod_dir(tree, &parent, &group.decl(it));
                    next.push((inner, modtree::cfg_of(&m.attrs), dir));
                    if group.dir.is_some() {
                        // 갈린 조상의 본문 안이다 — 선언이 하나여도 조상의 디렉터리를 잇는다.
                        if let Some((last, _, dir)) = next.last_mut() {
                            last.dir = dir.take();
                        }
                    }
                }
            }
        }
        let split = next.len() > 1;
        current = next
            .into_iter()
            .map(|(mut group, own, dir)| {
                if let Some(own) = own.filter(|_| split) {
                    group.cfg = Some(match group.cfg {
                        Some(outer) => format!("all({outer} , {own})"),
                        None => own,
                    });
                }
                if split && group.dir.is_none() {
                    group.dir = dir;
                }
                group
            })
            .collect();
        parent = format!("{parent}::{seg}");
        if current.is_empty() {
            return None;
        }
    }
    Some(current)
}

/// 파일 그룹을 아이템 목록으로 펼친다 — 스코프 채우기·mod 수집처럼
/// 선언 파일이 필요 없는 호출자용.
fn flatten_items<'a>(groups: &[(PathBuf, &'a [syn::Item])]) -> Vec<&'a syn::Item> {
    groups.iter().flat_map(|(_, items)| items.iter()).collect()
}

/// 모듈 하나의 수확 산출물 — 호출자가 순서대로 합친다.
struct ModuleHarvest<'a> {
    vertex: Vertex,
    edges: Vec<Edge>,
    decls: harvest::ModuleDecls<'a>,
}

/// 한 모듈의 선언을 수확한다 — 모듈 정점, contains/uses 간선, 본문 보관.
/// 생성 코드 마커는 파싱할 때 파일마다 판정해 둔 `markers`에서 찾는다 — 모듈 정점과 그 아이템
/// 정점이 같은 판정을 쓴다. 크기 상한을 넘어 읽지 않은 파일은 아레나에 없어 그 모듈은 아이템 없이
/// 정점만 남는다(generated는 거짓). 그 밖에 싣지 못한 파일에서는 엄격 수확이 오류로 끝난다.
fn harvest_module<'a>(
    tree: &mut ModTree,
    arena: &'a Arena,
    markers: &BTreeMap<PathBuf, bool>,
    mp: &str,
    out: &mut Harvest,
    dep_vertices: &BTreeSet<String>,
    identities: &mut harvest::identity::Registry,
) -> ModuleHarvest<'a> {
    let groups = module_groups(tree, arena, mp).expect("module items must exist");
    let file = tree.modules[mp].file.clone();
    let krate = modtree::crate_of(mp);
    let markers_of = |f: &Path| markers.get(f).copied().unwrap_or_default();
    // 파라미터 이름이 fn harvest와 충돌하면 ident 경로가 함수 정점으로
    // 해석돼 거짓 간선·사이클이 생긴다 — 지역명은 `out`으로 둔다.
    let decls = if groups.iter().all(|g| g.cfg.is_none()) {
        let plain: Vec<(PathBuf, &[syn::Item])> =
            groups.iter().map(|g| (g.file.clone(), g.items)).collect();
        harvest::decls_with_markers(mp, &krate, &plain, None, &markers_of, out, identities)
    } else {
        // `#[cfg]`로 갈린 같은 이름의 선언 — 묶음마다 수확해 그 선언의 조건을 아이템에 물린다.
        let mut merged: Option<harvest::ModuleDecls<'a>> = None;
        for g in &groups {
            let one = [(g.file.clone(), g.items)];
            let part = harvest::decls_with_markers(
                mp,
                &krate,
                &one,
                g.cfg.as_deref(),
                &markers_of,
                out,
                identities,
            );
            match &mut merged {
                Some(all) => all.absorb(part),
                None => merged = Some(part),
            }
        }
        merged.expect("a module has at least one item group")
    };

    // 모듈 정점 — 타깃 루트는 크레이트 정점을 겸한다(rustc 의미론).
    // 위치는 파일 시작, exported는 `pub mod` 여부를 따른다.
    let is_root = !mp.contains("::");
    let public = tree.modules[mp].public;
    let generated = markers_of(&file);
    let mod_cfg = tree.modules[mp].cfg.clone();
    let vertex = Vertex {
        id: mp.to_string(),
        kind: if is_root { Kind::Crate } else { Kind::Module },
        krate: krate.clone(),
        module: mp.to_string(),
        position: Some(format!("{}:1", file.display())),
        exported: public,
        generated,
        cfg: mod_cfg.clone(),
        unsafe_: false,
    };
    identities.note(&vertex, &file, 0);
    let mut edges = Vec::new();
    if let Some(parent) = modtree::parent_of(mp) {
        // 조건부 mod 선언의 contains는 그 조건 아래서만 성립한다.
        let mut e = Edge::new(parent, mp.to_string(), EdgeKind::Contains);
        e.cfg = mod_cfg.clone();
        edges.push(e);
    }
    // 모듈 직속 아이템에 contains 간선 — impl 메서드는 impls()가 타입 아래로 단다.
    // 아이템이 cfg면 그 아이템은 그 조건 아래서만 존재하니 contains도 같다.
    for v in &decls.vertices {
        if v.id
            .strip_prefix(&format!("{mp}::"))
            .is_some_and(|rest| !rest.contains("::"))
        {
            let mut e = Edge::new(mp.to_string(), v.id.clone(), EdgeKind::Contains);
            e.cfg = v.cfg.clone();
            edges.push(e);
        }
    }
    // use 임포트 → uses 간선. 해석된 정규 경로가 아이템이면 그 정점으로,
    // 아니면 소유 모듈로. 아이템 표는 1단계에서 전 모듈에 채워졌으므로
    // 모듈 처리 순서와 무관하게 같은 결과가 나온다. 임포트에 cfg가 있으면
    // 간선도 그 조건 아래서만 성립한다. 글롭이 들이는 모듈·외부 크레이트 자신(`use m::*`의 `m`)도
    // 같은 의존 증거다. 한 이름이 이름공간마다 다른 정점에 묶이거나 `#[cfg]`로 갈린 대안 임포트를 가지면 각각이
    // 증거이고, 같은 정점이면 한 번이다.
    let module = &tree.modules[mp];
    let imports: BTreeSet<(&String, &Option<String>)> = module
        .imports
        .values()
        .flat_map(modtree::PerNs::bound)
        .flat_map(modtree::Binding::imports)
        .map(|imp| (&imp.target, &imp.cfg))
        .collect();
    for (target, cfg) in imports.into_iter().chain(&module.glob_targets) {
        // 정점 없이 건너뛴 `mod`(파일 없음·순환·깊이)는 아이템 표에 이름만 있다 — 그리로 가는 uses는 유령 간선이고,
        // 소유 모듈로 돌리면 없는 의존이 생긴다. 그 선언은 limitation이 센다.
        if tree.unloaded_mods.contains(target) || tree.skipped_mods.contains_key(target) {
            continue;
        }
        let to = if tree.item_exists(target) {
            target.clone()
        } else if dep_vertices.contains(target.as_str()) {
            // 외부 크레이트 정점 — `use dep::X`는 선언 의존의 실제 사용 증거다.
            target.clone()
        } else {
            match owner_module(tree, target) {
                Some(m) if m != mp => m.clone(),
                _ => continue,
            }
        };
        if to != mp {
            let mut e = Edge::new(mp.to_string(), to, EdgeKind::Uses);
            e.cfg = cfg.clone();
            edges.push(e);
        }
    }
    ModuleHarvest {
        vertex,
        edges,
        decls,
    }
}

/// 조건이 서로 모순인 간선(어느 빌드에도 없는 것)을 지우고 그 수를 돌려준다 — 간선 자신의 조건, 출발 정점의 조건,
/// 출발 정점이 있는 모듈과 그 조상 모듈의 `mod` 조건을 함께 본다([`modtree::cfg_contradicts`] — 글자로 보이는 `P`와
/// `not (P)`만). 대안 임포트를 거친 간선은 그 임포트의 조건을 싣는데, 쓰는 자리가 반대 조건 아래 있으면
/// (`#[cfg(unix)] fn run() { sys() }`가 `#[cfg(not(unix))] use crate::plat::sys;`를 거침, tokio의 `#[cfg(all(test, loom))]
/// mod mocked` 안에서 `not(all(test, loom))` 쪽 대안으로 가는 `uses`) 그런 간선이 생겨 거짓 순환을 만들었다. contains
/// 간선은 구조라 그대로 둔다.
fn drop_impossible_edges(edges: &mut Vec<Edge>, vertices: &[Vertex], tree: &ModTree) -> usize {
    let by_id: BTreeMap<&str, &Vertex> = vertices.iter().map(|v| (v.id.as_str(), v)).collect();
    let mut chains: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let before = edges.len();
    edges.retain(|e| {
        if e.kind == EdgeKind::Contains {
            return true;
        }
        let Some(cfg) = e.cfg.as_deref() else {
            return true;
        };
        let source = by_id.get(e.from.as_str());
        let module = match source {
            Some(v) if tree.modules.contains_key(&v.id) => v.id.as_str(),
            Some(v) => v.module.as_str(),
            None => e.from.as_str(),
        };
        let chain = chains
            .entry(module.to_string())
            .or_insert_with(|| modtree::module_cfg_chain(tree, module));
        let own = source.and_then(|v| v.cfg.as_deref());
        !modtree::cfg_contradicts(
            std::iter::once(cfg)
                .chain(own)
                .chain(chain.iter().map(String::as_str)),
        )
    });
    before - edges.len()
}

/// 임포트 표를 수렴시키며 남은 실측([`modtree::fill_imports_settled`])을 limitation으로 싣는다 — 다시 쌓아도 거둔
/// 대상을 다 지우지 못한 모듈과, 크레이트 기준 `use` 경로를 2018 판 규칙으로 푼 2015 판 크레이트.
fn push_import_settling(tree: &ModTree, limitations: &mut Vec<String>) {
    if tree.stale_import_modules > 0 {
        limitations.push(format!(
            "{} modules may keep stale re-export targets: an import resolved in an early pass was replaced later, and {} clean re-resolutions did not settle; edges through those imports can also reach the replaced target",
            tree.stale_import_modules,
            modtree::MAX_IMPORT_PASSES
        ));
    }
    if !tree.edition_2015_crate_relative.is_empty() {
        limitations.push(format!(
            "{} edition-2015 crates have `use` paths that edition 2015 resolves from the crate root, but this resolver resolves them from the enclosing module (edition-2018 rules); dead may report items used only through those paths, and their edges may point at a different item",
            tree.edition_2015_crate_relative.len()
        ));
    }
}

/// 정규 ID의 소유 모듈 경로를 찾는다.
fn owner_module(tree: &ModTree, id: &str) -> Option<String> {
    let mut cur = id.to_string();
    loop {
        if tree.modules.contains_key(&cur) {
            return Some(cur);
        }
        cur = cur.rfind("::").map(|i| cur[..i].to_string())?;
    }
}

/// 정점 없이 건너뛴 `mod` 선언을 사유별 limitation 문장으로 옮긴다 — 셀 것이 없는
/// 사유는 조용하다. 순환 선언을 오류(2)로 만들지 않는 것은 cfg로 막혀 rustc가 받는
/// 크레이트가 있어서다.
fn push_skipped_mods(
    skipped: &BTreeMap<String, modtree::SkippedMod>,
    limitations: &mut Vec<String>,
) {
    for (reason, why) in [
        (
            modtree::SkippedMod::Circular,
            "they re-enter an ancestor module's file (circular modules)".to_string(),
        ),
        (
            modtree::SkippedMod::NotRegularFile,
            "their file is not a regular file (device, FIFO, or directory)".to_string(),
        ),
        (
            modtree::SkippedMod::TooDeep,
            format!(
                "module nesting exceeds {} levels",
                modtree::MAX_MODULE_DEPTH
            ),
        ),
    ] {
        let n = skipped.values().filter(|r| **r == reason).count();
        if n > 0 {
            limitations.push(format!("{n} mod declarations were skipped because {why}"));
        }
    }
}

/// 파일을 찾지 못해 싣지 않은 `mod` 선언([`modtree::ModTree::unloaded_mods`])을 센 limitation — 셀 것이 없으면 조용하다.
/// 그 모듈은 정점이 없고 그 안을 가리키는 경로는 풀리지 않는다. `#[cfg]` 뒤 선언(`#[cfg(windows)] mod imp;`, 꺼진
/// feature), 빌드 스크립트가 만드는 파일, 수확이 따르지 않는 `#[cfg_attr(.., path = ..)]`가 흔한 이유다 — 예전에는
/// 셈 없이 조용했고, `#[cfg]`를 단 선언은 "modules behind #[cfg] were included"로 실린 것처럼 셌다.
fn push_unloaded_mods(tree: &ModTree, limitations: &mut Vec<String>) {
    let n = tree
        .unloaded_mods
        .iter()
        .filter(|path| !tree.modules.contains_key(*path))
        .count();
    if n > 0 {
        limitations.push(format!(
            "{n} mod declarations were not loaded because their file was not found (behind #[cfg], generated by a build script, or under #[cfg_attr(.., path = ..)]); they have no vertices and paths into them stay unresolved"
        ));
    }
}

/// 수확 실측을 limitation 문장으로 옮긴다.
fn push_limitations(h: &Harvest, limitations: &mut Vec<String>) {
    if h.foreign_self_impls > 0 {
        limitations.push(format!(
            "{} impl blocks have a self type outside the workspace graph (std or external types, \
             references, or generic parameters); their methods have no vertex, so each body is \
             attributed to the implemented workspace trait's declared method, or to the enclosing \
             module when the trait is external or does not declare it",
            h.foreign_self_impls
        ));
    }
    if h.unresolved_paths > 0 {
        limitations.push(format!(
            "{} path references could not be resolved within the workspace (external crates, prelude names, or macro-generated names)",
            h.unresolved_paths
        ));
    }
    if h.unparsed_attrs > 0 {
        limitations.push(format!(
            "{} cfg_attr attribute lists could not be parsed; paths inside them are not counted as references",
            h.unparsed_attrs
        ));
    }
    if h.fanned_method_calls > 0 {
        limitations.push(format!(
            "{} method calls resolved by name fan-out (no type information; errs toward alive)",
            h.fanned_method_calls
        ));
    }
    if h.out_of_reach_method_calls > 0 {
        limitations.push(format!(
            "{} method calls name only inherent or trait-declared methods of crates the calling \
             crate does not depend on; no fan-out edges were added",
            h.out_of_reach_method_calls
        ));
    }
    if h.capped_method_calls > 0 {
        // 가운데 구절은 dead 보고서가 이 문장을 찾는 표지다(`Document::capped_fan_out_limitations`).
        limitations.push(format!(
            "{} method calls ({} names) match more than {}{}methods reached only through them are \
             reported unreachable by dead, and their callers are missing from query, impact, and \
             reach",
            h.capped_method_calls,
            h.capped_method_names.len(),
            fanout::MAX_CANDIDATES,
            graph::CAPPED_FAN_OUT_MARK
        ));
    }
    if h.over_budget_method_calls > 0 {
        // 같은 표지를 쓴다 — dead 보고서가 폭 상한 문장과 함께 싣는다.
        limitations.push(format!(
            "{} method calls ({} names) would push name fan-out past {} edges in total; they match{}\
             methods reached only through them are reported unreachable by dead, and their callers \
             are missing from query, impact, and reach",
            h.over_budget_method_calls,
            h.over_budget_method_names.len(),
            fanout::MAX_EDGES,
            graph::CAPPED_FAN_OUT_MARK
        ));
    }
    if h.unlinked_macro_names > 0 {
        limitations.push(format!(
            "{} names in macro_rules! bodies match workspace items but do not resolve in the module \
             that defines the macro, so they have no edges; items used only where such a macro \
             expands may be reported unreachable by dead",
            h.unlinked_macro_names
        ));
    }
    if h.external_macros > 0 {
        limitations.push(format!(
            "{} macro invocations resolve to std/external macros and were omitted; \
             expression-shaped arguments were still parsed, but macro-internal \
             syntax (patterns, key-value args) is invisible to syntactic analysis",
            h.external_macros
        ));
    }
    if h.item_macros > 0 {
        limitations.push(format!(
            "{} item-position macro invocations (such as `impl_op!(u8);` or `thread_local! {{ .. }}`) \
             were not expanded; items they generate, and items named only inside them, have no \
             edges and may be reported unreachable by dead",
            h.item_macros
        ));
    }
    if h.cfg_items > 0 {
        limitations.push(format!(
            "{} items behind #[cfg] were included without feature evaluation",
            h.cfg_items
        ));
    }
}

/// 의미 해석 실측을 limitation 문장과 공유 카운터로 옮긴다.
/// fanned/unresolved는 syn과 같은 버킷 — 메시지가 두 개로 갈라지면
/// "총 몇 개인가"가 읽기 어려워진다. ext_macros는 별도 문장으로 둔다 —
/// syn 문구는 "인자를 구문으로 파싱했다"는 전제를 담는데 의미 해석은
/// 확장 트리를 걷기 때문에 그 주장이 거짓이 된다.
#[cfg(feature = "semantic")]
fn push_sem_stats(
    st: &sem::Stats,
    has_proc_macros: bool,
    limitations: &mut Vec<String>,
    out: &mut Harvest,
) {
    out.fanned_method_calls += st.fanned;
    out.out_of_reach_method_calls += st.out_of_reach;
    out.capped_method_calls += st.capped;
    out.capped_method_names
        .extend(st.capped_names.iter().cloned());
    out.over_budget_method_calls += st.over_budget;
    out.over_budget_method_names
        .extend(st.over_budget_names.iter().cloned());
    out.unresolved_paths += st.unresolved;
    limitations.push(format!(
        "semantic analysis: {} call/reference edges resolved via types; \
         {} macro expansions walked; {} trait-dispatch sites expanded to candidate impls",
        st.resolved, st.expanded, st.trait_sites
    ));
    if st.ext_macros > 0 {
        limitations.push(format!(
            "{} macro invocations resolve to macros outside the graph (std/external defs or unresolved paths)",
            st.ext_macros
        ));
    }
    if st.external > 0 {
        limitations.push(format!(
            "{} call targets resolved to items outside the graph (dependencies, std, or macro/derive-generated defs)",
            st.external
        ));
    }
    if st.proc_macros > 0 && !has_proc_macros {
        limitations.push(format!(
            "{} proc-macro invocations could not be expanded (proc-macro server unavailable)",
            st.proc_macros
        ));
    }
    if st.unrepresentable > 0 {
        limitations.push(format!(
            "{} trait-dispatch candidates have no graph vertex (blanket, primitive, or generated impls); counted at dispatch sites",
            st.unrepresentable
        ));
    }
    if st.unexpanded > 0 {
        let cause = if has_proc_macros {
            "expansion failure or depth limit"
        } else {
            "proc-macro server unavailable or expansion failure"
        };
        limitations.push(format!(
            "{} macro calls could not be expanded ({cause})",
            st.unexpanded
        ));
    }
    if st.unmapped > 0 {
        limitations.push(format!(
            "{} bodies invisible to semantic analysis (cfg-disabled or macro-generated); syntactic fan-out used",
            st.unmapped
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 임포트 표 수렴이 남긴 실측은 limitation 문구로 그대로 옮겨진다 — 다시 쌓기가 남긴 모듈 수와 크레이트 기준 `use`
    /// 경로를 가진 2015 판 크레이트 수. 남긴 것이 없으면 조용하다.
    #[test]
    fn import_settling_limitations_say_what_was_left() {
        let mut tree = ModTree::default();
        let mut limitations = Vec::new();
        push_import_settling(&tree, &mut limitations);
        assert!(limitations.is_empty());
        tree.stale_import_modules = 3;
        tree.edition_2015_crate_relative
            .insert("legacy".to_string());
        push_import_settling(&tree, &mut limitations);
        assert_eq!(limitations.len(), 2);
        assert!(limitations[0].starts_with("3 modules may keep stale re-export targets"));
        assert!(limitations[1].starts_with("1 edition-2015 crates have `use` paths"));
    }
    use crate::cargo_meta::Metadata;
    use crate::graph::{document, Level};

    #[test]
    fn cache_rejects_public_and_interim_producer_entries() {
        let tmp =
            std::env::temp_dir().join(format!("rustograph-producer-cache-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname='producer_cache'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(tmp.join("src/lib.rs"), "pub fn first() {}\n").unwrap();
        let meta = cargo_meta::load(&tmp).unwrap();
        let opts = Options {
            symbol_level: true,
            semantic: true,
            cache: true,
            ..Default::default()
        };
        let current = fingerprint(&tmp, &meta, &opts).unwrap();
        let syn_opts = Options {
            symbol_level: true,
            ..Default::default()
        };
        let fresh = load_with(&tmp, &meta, &syn_opts).unwrap();
        assert!(!fresh.vertices.is_empty());
        let mut stale = fresh.clone();
        stale
            .limitations
            .push("seeded stale producer payload".to_string());
        let path = cache_path(&meta);
        for namespace in [
            b"rustograph-cache-v2".as_slice(),
            b"rustograph-cache-v3-source-identities".as_slice(),
        ] {
            let previous = fingerprint_with_producer(&tmp, &meta, &opts, namespace, None).unwrap();
            write_cache(&path, previous, &stale, &BTreeSet::new());
            eprintln!(
                "previous={} key={previous:016x}, current={current:016x}",
                String::from_utf8_lossy(namespace)
            );
            assert!(read_cache(&path, current, &tmp).is_none(), "a different graph producer must miss even for identical input and public package version");
        }
        // 실제 syn 수확을 다시 실행해 교체한다. semantic 엔진의 캐시 통합 검증은 별도다.
        let rebuilt = load_with(&tmp, &meta, &syn_opts).unwrap();
        write_cache(&path, current, &rebuilt, &BTreeSet::new());
        let hit = read_cache(&path, current, &tmp).expect("same producer/input should hit");
        assert_eq!(
            serde_json::to_vec(&hit).unwrap(),
            serde_json::to_vec(&rebuilt).unwrap()
        );
        assert_eq!(current, fingerprint(&tmp, &meta, &opts).unwrap());
        assert!(!hit
            .limitations
            .contains(&"seeded stale producer payload".to_string()));
        std::fs::remove_dir_all(tmp).unwrap();
    }

    /// 캐시 지문의 왕복과 무효화 — 파일 하나라도 바뀌면 키가 달라져야 한다.
    #[test]
    fn cache_roundtrip_and_invalidation() {
        let tmp = std::env::temp_dir().join(format!("rustograph-cache-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("a.rs"), "fn a() {}").unwrap();
        let meta = Metadata {
            packages: vec![],
            by_id: BTreeMap::new(),
            dep_edges: vec![],
            workspace_root: tmp.clone(),
            limitations: vec![],
        };
        let opts = Options {
            semantic: true,
            cache: true,
            ..Default::default()
        };
        let k1 = fingerprint(&tmp, &meta, &opts).expect("fingerprint");
        assert_eq!(k1, fingerprint(&tmp, &meta, &opts).unwrap());
        // 내용이 바뀌면 지문이 달라진다 — 길이도 달라 mtime 세분도와 무관.
        std::fs::write(tmp.join("a.rs"), "fn a() { let much_longer = 1; }").unwrap();
        let k2 = fingerprint(&tmp, &meta, &opts).unwrap();
        assert_ne!(k1, k2);
        // 수확 옵션도 키에 들어간다 — --deps 문서를 캐시로 속이면 안 된다.
        let opts_deps = Options {
            include_deps: true,
            ..Default::default()
        };
        assert_ne!(k2, fingerprint(&tmp, &meta, &opts_deps).unwrap());
        // 읽기·쓰기 왕복 — 같은 키면 문서가 돌아온다.
        let doc = document(
            Level::Symbol,
            ".".into(),
            None,
            vec![],
            vec![],
            vec![],
            vec![],
        );
        let path = cache_path(&meta);
        write_cache(&path, k2, &doc, &BTreeSet::new());
        let got = read_cache(&path, k2, &tmp).expect("cache hit");
        assert_eq!(got.vertices.len(), doc.vertices.len());
        // 다른 키와 손상된 파일은 None — 새 수확으로 넘어간다.
        assert!(read_cache(&path, k1, &tmp).is_none());
        std::fs::write(&path, "not json").unwrap();
        assert!(read_cache(&path, k2, &tmp).is_none());
        // 캐시 파일이 워크스페이스 안에 있어도 지문을 바꾸지 않는다 —
        // .rustograph는 숨김 디렉터리라 지문 걷기에서 빠진다.
        assert_eq!(k2, fingerprint(&tmp, &meta, &opts).unwrap());
        // 메타데이터 limitation은 문서에 실리므로 키에 들어간다 — 쓰지 않은 rust-toolchain 파일을
        // 알린 실행의 캐시 문서가 그 파일이 없는 실행에 재사용되지 않는다.
        let noted = Metadata {
            packages: vec![],
            by_id: BTreeMap::new(),
            dep_edges: vec![],
            workspace_root: tmp.clone(),
            limitations: vec!["toolchain-file-ignored: example".to_string()],
        };
        assert_ne!(k2, fingerprint(&tmp, &noted, &opts).unwrap());
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 지문은 내용을 접는다 — 크기가 같은 편집 뒤 mtime이 보존돼도(`git checkout`, `rsync -t`) 키가 달라진다.
    /// 워크스페이스 밖의 입력도 본다: 상위 디렉터리의 `.cargo/config.toml`, 루트 밖 로컬 `path` 의존의 소스,
    /// `rust-toolchain.toml`.
    #[test]
    fn fingerprint_follows_content_and_inputs_outside_the_workspace() {
        let tmp =
            std::env::temp_dir().join(format!("rustograph-cache-content-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let root = tmp.join("outer/ws");
        let dep = tmp.join("dep");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(dep.join("src")).unwrap();
        std::fs::create_dir_all(tmp.join("outer/.cargo")).unwrap();
        let source = root.join("src/lib.rs");
        std::fs::write(&source, "fn a() { 1; }").unwrap();
        std::fs::write(dep.join("Cargo.toml"), "[package]\nname='dep'\n").unwrap();
        std::fs::write(dep.join("src/lib.rs"), "pub fn d() {}").unwrap();
        let meta = Metadata {
            packages: vec![cargo_meta::Package {
                name: "dep".to_string(),
                version: "0.1.0".to_string(),
                targets: vec![cargo_meta::Target {
                    name: "dep".to_string(),
                    kind: "lib".to_string(),
                    src: dep.join("src/lib.rs"),
                    edition: "2021".to_string(),
                }],
                workspace_member: false,
                proc_macro: false,
                optional_deps: Vec::new(),
            }],
            by_id: BTreeMap::new(),
            dep_edges: vec![],
            workspace_root: root.clone(),
            limitations: vec![],
        };
        let opts = Options {
            semantic: true,
            cache: true,
            ..Default::default()
        };
        let key = || fingerprint(&root, &meta, &opts).expect("fingerprint");
        let mut seen = vec![key()];
        let mut changed = |what: &str| {
            let next = key();
            assert!(!seen.contains(&next), "{what} did not change the key");
            seen.push(next);
        };
        // 같은 길이의 편집 + 보존된 mtime.
        let mtime = std::fs::metadata(&source).unwrap().modified().unwrap();
        std::fs::write(&source, "fn a() { 2; }").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert_eq!(
            std::fs::metadata(&source).unwrap().modified().unwrap(),
            mtime
        );
        changed("a same-size edit with a preserved mtime");
        std::fs::write(
            tmp.join("outer/.cargo/config.toml"),
            "[build]\nrustflags=['--cfg','x']\n",
        )
        .unwrap();
        changed("an ancestor .cargo/config.toml");
        std::fs::write(dep.join("src/lib.rs"), "pub fn e() {}").unwrap();
        changed("a local path dependency outside the workspace root");
        std::fs::write(
            root.join("rust-toolchain.toml"),
            "[toolchain]\nchannel='stable'\n",
        )
        .unwrap();
        changed("rust-toolchain.toml");
        let with_target = Options {
            semantic: true,
            cache: true,
            target: Some("x86_64-pc-windows-msvc".to_string()),
            ..Default::default()
        };
        assert!(!seen.contains(&fingerprint(&root, &meta, &with_target).unwrap()));
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 빌드 결과를 바꾸는 환경변수가 지문에 들어간다 — `CARGO_BUILD_RUSTFLAGS`와 타깃별
    /// `CARGO_TARGET_<TRIPLE>_RUSTFLAGS`도다. 무관한 변수는 넣지 않는다(키가 실행마다 흔들린다).
    #[test]
    fn build_env_covers_cargo_rustflags() {
        let var = |k: &str, v: &str| (std::ffi::OsString::from(k), std::ffi::OsString::from(v));
        let found = build_env([
            var("PATH", "/bin"),
            var("RUSTFLAGS", "-C debuginfo=1"),
            var("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS", "--cfg y"),
            var("CARGO_BUILD_RUSTFLAGS", "--cfg x"),
            var("CARGO_TARGET_DIR", "/tmp/t"),
            var("CARGO_BUILD_TARGET", "wasm32-unknown-unknown"),
        ]);
        let names: Vec<&str> = found.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "CARGO_BUILD_RUSTFLAGS",
                "CARGO_BUILD_TARGET",
                "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
                "RUSTFLAGS"
            ]
        );
        assert_eq!(found[0].1, "--cfg x");
    }

    /// 확장자가 `.rs`가 아닌 모듈 파일(`#[path = "part.inc"] mod part;`)은 지문 걷기가 못 본다 — 캐시 파일에
    /// 그 내용 지문을 적어 두고 적중 전에 다시 잰다. 예전에는 그 파일을 고쳐도 캐시가 낡은 정점을 돌려줬다.
    #[test]
    fn cache_misses_when_a_non_rs_module_file_changes() {
        let tmp = std::env::temp_dir().join(format!("rustograph-cache-inc-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname='inc_cache'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("src/main.rs"),
            "#[path = \"part.inc\"]\nmod part;\nfn main() { part::entry() }\n",
        )
        .unwrap();
        let part = tmp.join("src/part.inc");
        std::fs::write(&part, "pub fn entry() { before() }\nfn before() {}\n").unwrap();
        let meta = cargo_meta::load(&tmp).unwrap();
        let root = meta.workspace_root.clone();
        let opts = Options {
            symbol_level: true,
            ..Default::default()
        };
        let doc = load_with(&tmp, &meta, &opts).unwrap();
        assert!(doc
            .vertices
            .iter()
            .any(|v| v.id == "inc_cache::part::before"));
        assert_eq!(unwalked_inputs(&doc).len(), 1);
        let path = cache_path(&meta);
        write_cache(&path, 7, &doc, &BTreeSet::new());
        assert!(
            read_cache(&path, 7, &root).is_some(),
            "unchanged inputs hit"
        );
        std::fs::write(&part, "pub fn entry() { after_() }\nfn after_() {}\n").unwrap();
        assert!(
            read_cache(&path, 7, &root).is_none(),
            "an edited non-.rs module file must miss"
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 캐시는 수확이 읽은 파일을 정점이 없어도 지켜본다. `#[cfg]`로 갈린 `#[path]` 선언의 다른 쪽 파일
    /// (`real.inc`)이 비어 있으면 그 파일을 가리키는 정점이 없다 — 예전에는 거기에 함수를 더해도 캐시가 적중해
    /// 새 정점이 빠졌다. `#[path]`가 가리킨 자리에 없던 파일이 생겨도 빗나간다.
    #[test]
    fn cache_watches_read_files_without_vertices() {
        let tmp =
            std::env::temp_dir().join(format!("rustograph-cache-read-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname='read_cache'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("src/main.rs"),
            "#[cfg(test)]\n#[path = \"fake.rs\"]\nmod backend;\n#[cfg(not(test))]\n#[path = \"real.inc\"]\nmod backend;\n#[cfg(feature = \"later\")]\n#[path = \"later.inc\"]\nmod later;\nfn main() {}\n",
        )
        .unwrap();
        std::fs::write(tmp.join("src/fake.rs"), "").unwrap();
        let real = tmp.join("src/real.inc");
        std::fs::write(&real, "").unwrap();
        let meta = cargo_meta::load(&tmp).unwrap();
        let root = meta.workspace_root.clone();
        let opts = Options {
            symbol_level: true,
            ..Default::default()
        };
        let harvested = || {
            let mut sink = Sink {
                want_edges: true,
                ..Default::default()
            };
            let (doc, _) = harvest(&tmp, &meta, &opts, Some(&mut sink)).unwrap();
            (doc, unwalked_read_files(&sink.read_files, &root))
        };
        let (doc, read) = harvested();
        assert!(
            unwalked_inputs(&doc).is_empty(),
            "no vertex points at the empty real.inc"
        );
        let names: BTreeSet<String> = read
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            BTreeSet::from(["later.inc".to_string(), "real.inc".to_string()]),
            "the walk already folds fake.rs and main.rs"
        );
        let path = cache_path(&meta);
        write_cache(&path, 9, &doc, &read);
        assert!(
            read_cache(&path, 9, &root).is_some(),
            "unchanged inputs hit"
        );

        std::fs::write(&real, "pub fn added() {}\n").unwrap();
        assert!(
            read_cache(&path, 9, &root).is_none(),
            "an edited input without vertices must miss"
        );
        let (doc, read) = harvested();
        assert!(doc.vertices.iter().any(|v| v.id.ends_with("::added")));
        write_cache(&path, 9, &doc, &read);
        assert!(read_cache(&path, 9, &root).is_some());

        std::fs::write(tmp.join("src/later.inc"), "pub fn late() {}\n").unwrap();
        assert!(
            read_cache(&path, 9, &root).is_none(),
            "a #[path] target that did not exist at harvest time must miss once it appears"
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 파일이 없어 싣지 못한 일반 `mod child;`도 수확 입력이다 — 찾아본 두 자리(`child.rs`, `child/mod.rs`)를 캐시가
    /// 지켜본다. 지문 걷기가 들어가지 않는 숨김 디렉터리(`#[path = ".generated"] mod api { .. }`)에 그 파일이 나중에
    /// 생기면 키는 그대로라, 적어 두지 않으면 캐시가 `child`가 없는 그래프를 계속 돌려준다.
    #[test]
    fn cache_watches_probed_module_files_that_do_not_exist_yet() {
        for created in [".generated/child.rs", ".generated/child/mod.rs"] {
            let tmp = std::env::temp_dir().join(format!(
                "rustograph-cache-probed-{}-{}",
                created.replace(['/', '.'], "_"),
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(tmp.join("src")).unwrap();
            let tmp = tmp.canonicalize().unwrap();
            std::fs::write(
                tmp.join("Cargo.toml"),
                "[package]\nname='probed_cache'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
            )
            .unwrap();
            std::fs::write(
                tmp.join("src/main.rs"),
                "#[path = \".generated\"]\nmod api {\n    #[cfg(test)]\n    pub mod child;\n}\nfn main() {}\n",
            )
            .unwrap();
            let meta = cargo_meta::load(&tmp).unwrap();
            let root = meta.workspace_root.clone();
            let opts = Options {
                symbol_level: true,
                ..Default::default()
            };
            let mut sink = Sink {
                want_edges: true,
                ..Default::default()
            };
            let (doc, _) = harvest(&tmp, &meta, &opts, Some(&mut sink)).unwrap();
            let read = unwalked_read_files(&sink.read_files, &root);
            let probed: BTreeSet<PathBuf> = [".generated/child.rs", ".generated/child/mod.rs"]
                .iter()
                .map(|rel| tmp.join("src").join(rel))
                .collect();
            assert!(probed.is_subset(&read), "{read:?}");
            let path = cache_path(&meta);
            write_cache(&path, 9, &doc, &read);
            assert!(
                read_cache(&path, 9, &root).is_some(),
                "{created}: unchanged inputs hit"
            );

            let file = tmp.join("src").join(created);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "pub fn added() {}\n").unwrap();
            assert!(
                read_cache(&path, 9, &root).is_none(),
                "{created}: a module file that appears after the harvest must miss"
            );
            std::fs::remove_dir_all(&tmp).ok();
        }
    }

    /// 캐시는 분석 대상 저장소 안의 경로다 — 그 자리에 심볼릭 링크가 있으면 따라가 읽지도 쓰지도 않는다.
    /// 쓰기는 임시 파일을 거쳐 이름을 바꾸고, 새로 만든 캐시 디렉터리에는 `.gitignore`를 둔다.
    #[cfg(unix)]
    #[test]
    fn cache_does_not_follow_symlinks_and_stays_untracked() {
        let tmp =
            std::env::temp_dir().join(format!("rustograph-cache-link-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        std::fs::create_dir_all(tmp.join("ws")).unwrap();
        let doc = document(
            Level::Symbol,
            ".".into(),
            None,
            vec![],
            vec![],
            vec![],
            vec![],
        );
        let root = tmp.join("ws");
        let path = root.join(".rustograph/semantic-cache.json");
        // 정상 쓰기 — 디렉터리, .gitignore, 임시 파일 없는 캐시.
        write_cache(&path, 1, &doc, &BTreeSet::new());
        assert!(read_cache(&path, 1, &root).is_some());
        assert_eq!(
            std::fs::read_to_string(root.join(".rustograph/.gitignore")).unwrap(),
            "*\n"
        );
        let names: Vec<String> = std::fs::read_dir(root.join(".rustograph"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
        // 캐시 파일 자리의 링크 — 대상은 그대로이고 읽기도 빗나간다.
        let victim = tmp.join("victim.json");
        let seeded = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&victim, &seeded).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        write_cache(&path, 2, &doc, &BTreeSet::new());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), seeded);
        assert!(std::fs::symlink_metadata(&path).unwrap().is_symlink());
        assert!(read_cache(&path, 1, &root).is_none());
        // 캐시 디렉터리 자리의 링크 — 링크 대상 디렉터리에 아무것도 쓰지 않는다.
        std::fs::remove_dir_all(root.join(".rustograph")).unwrap();
        let elsewhere = tmp.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join(".rustograph")).unwrap();
        write_cache(&path, 3, &doc, &BTreeSet::new());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 캐시 커버리지 검사는 정점마다가 아니라 고유 파일마다 한 번 canonicalize한다 — 정점
    /// 대부분이 몇 안 되는 파일을 공유해서, 정점마다 재면 큰 저장소의 캐시 적중 경로가
    /// 지문 검사에만 초 단위를 쓴다. 판정은 그대로다: 지문이 못 보는 파일(루트 밖·target/·
    /// 숨김 디렉터리, `..`로 루트를 벗어나는 경로)을 가리키는 정점이 하나라도 있으면 참이다.
    #[test]
    fn cache_coverage_canonicalizes_each_file_once() {
        let tmp = std::env::temp_dir().join(format!("rustograph-coverage-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let root = tmp.join("ws");
        let covered_files = ["src/lib.rs", "src/a.rs", ".cargo/build.rs"];
        let hidden_files = ["target/debug/gen.rs", ".hidden/x.rs"];
        for rel in covered_files.iter().chain(&hidden_files) {
            let file = root.join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "fn f() {}").unwrap();
        }
        std::fs::write(tmp.join("outside.rs"), "fn f() {}").unwrap();
        // 정점 ID 접두사로 정렬 순서를 고정한다 — 커버되는 정점이 모두 앞에 온다.
        let vertex = |id: String, position: Option<String>| Vertex {
            id,
            kind: Kind::Fn,
            krate: "c".to_string(),
            module: "c".to_string(),
            position,
            exported: false,
            generated: false,
            cfg: None,
            unsafe_: false,
        };
        let covered: Vec<Vertex> = (0..300)
            .map(|i| {
                let file = root.join(covered_files[i % covered_files.len()]);
                vertex(
                    format!("c::a{i:04}"),
                    Some(format!("{}:{i}", file.display())),
                )
            })
            .chain([vertex("c::a_crate".to_string(), None)])
            .collect();
        let check = |vertices: Vec<Vertex>| {
            let doc = document(
                Level::Symbol,
                ".".into(),
                None,
                vec![],
                vertices,
                vec![],
                vec![],
            );
            let before = COVERAGE_PROBES.with(std::cell::Cell::get);
            let uncovered = has_uncovered_input(&doc, &root);
            (
                uncovered,
                COVERAGE_PROBES.with(std::cell::Cell::get) - before,
            )
        };
        assert_eq!(check(covered.clone()), (false, covered_files.len()));
        let escaping = root.join("src/../../outside.rs");
        let uncovered_files = [
            tmp.join("outside.rs"),
            escaping,
            root.join(hidden_files[0]),
            root.join(hidden_files[1]),
        ];
        for file in uncovered_files {
            let mut vertices = covered.clone();
            vertices.extend((0..50).map(|i| {
                vertex(
                    format!("c::b{i:04}"),
                    Some(format!("{}:{i}", file.display())),
                )
            }));
            let (uncovered, probes) = check(vertices);
            assert!(
                uncovered,
                "{} is not covered by the fingerprint",
                file.display()
            );
            assert!(
                probes <= covered_files.len() + 1,
                "{probes} canonicalize calls for {} distinct files",
                covered_files.len() + 1
            );
        }
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// semantic 본문 간선은 load가 사이트마다 해석해 둔 선언 정의를 다시 쓴다 — 본문마다 같은
    /// (파일, 범위, 모듈)로 파일 루트부터 다시 찾으면 사이트 탐색이 사이트 수의 두 배가 된다.
    /// 대조: 확정 메서드 호출이 그대로 나온다(재사용한 정의로 본문 소유자를 고르지 못하면
    /// syn 이름 팬아웃의 추정 간선으로 떨어진다).
    #[cfg(feature = "semantic")]
    #[test]
    fn semantic_bodies_reuse_site_definitions_resolved_at_load() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture");
        let (searches_before, sites_before) = sem::site_search_counts();
        let doc = load(
            &fixture,
            &Options {
                symbol_level: true,
                semantic: true,
                ..Default::default()
            },
        )
        .expect("semantic fixture load");
        let (searches, sites) = sem::site_search_counts();
        let (searches, sites) = (searches - searches_before, sites - sites_before);
        assert!(sites > 0, "the fixture registers body sites");
        assert_eq!(
            searches, sites,
            "{searches} site searches for {sites} sites"
        );
        assert!(
            doc.edges.iter().any(|e| e.from == "fixture_app::main"
                && e.to == "fixture_core::Used::<Greet>::greet"
                && e.kind == EdgeKind::Call
                && !e.tentative),
            "the concrete method call must stay a firm semantic edge"
        );
    }

    /// 정점 범위·모듈 트리만 쓰는 명령(schema·routes 서버·클라이언트)과 `--out` 입력 보호는
    /// 본문·속성 간선을 해석하지 않는다 — 대형 저장소에서 버려질 이름 팬아웃 본문 간선이
    /// 그 명령들의 시간·메모리 대부분이었다. 전체 수확은 그대로 해석한다(대조군).
    #[test]
    fn span_only_commands_resolve_no_edges() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        let resolved_during = |run: &dyn Fn()| {
            let before = linked_items();
            run();
            linked_items() - before
        };
        let full = resolved_during(&|| {
            load(&repo.join("tests/fixture"), &span_options()).unwrap();
        });
        assert!(full > 0, "the full harvest must resolve body edges");
        let commands = [
            (
                "schema",
                resolved_during(&|| {
                    schema::facts(&repo.join("tests/fixture-schema"), "test").unwrap();
                }),
            ),
            (
                "routes server",
                resolved_during(&|| {
                    let dir = repo.join("tests/fixture-routes/axum08");
                    routes::routes(&dir, "test", &Default::default()).unwrap();
                }),
            ),
            (
                "routes client",
                resolved_during(&|| {
                    let dir = repo.join("tests/fixture-client/app");
                    routes::client::client_routes(&dir, "test", &Default::default()).unwrap();
                }),
            ),
            (
                "output inputs",
                resolved_during(&|| {
                    input_files(&repo.join("tests/fixture")).unwrap();
                }),
            ),
        ];
        assert!(commands.iter().all(|(_, n)| *n == 0), "{commands:?}");
    }

    /// 정점 범위 비교 키 — OwnerSpan은 비교 연산이 없어 필드를 그대로 늘어놓는다.
    fn span_keys(spans: &[harvest::OwnerSpan]) -> Vec<(String, PathBuf, std::ops::Range<usize>)> {
        spans
            .iter()
            .map(|s| (s.id.clone(), s.file.clone(), s.range.clone()))
            .collect()
    }

    /// 간선을 건너뛴 수확도 정점 ID·정점 범위·모듈 트리·아레나는 간선까지 만든 수확과
    /// 같다 — schema의 usr와 routes의 핸들러 ID가 impact와 같은 정점을 가리켜야 한다.
    #[test]
    fn edgeless_harvests_keep_vertices_spans_and_tree() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        for name in [
            "tests/fixture",
            "tests/fixture-schema",
            "tests/fixture-client/app",
        ] {
            let dir = repo.join(name);
            let meta = cargo_meta::load(&dir).unwrap();
            let mut sink = Sink {
                spans: Some(Vec::new()),
                want_tree: true,
                want_edges: true,
                ..Default::default()
            };
            let (full, _) = harvest(&dir, &meta, &span_options(), Some(&mut sink)).unwrap();
            assert!(!full.edges.is_empty(), "{name}");
            let full_ids: BTreeSet<String> = full.vertices.iter().map(|v| v.id.clone()).collect();
            let full_spans = span_keys(sink.spans.as_deref().unwrap());
            let (tree, arena) = (sink.tree.unwrap(), sink.arena.unwrap());
            let (ids, spans, _) = vertex_spans(&dir, &meta, false).unwrap();
            assert_eq!(ids, full_ids, "{name}");
            assert_eq!(span_keys(&spans), full_spans, "{name}");
            // 공개 owner_spans는 그대로 간선까지 만든 완전한 문서다.
            let (doc, owners) = owner_spans(&dir, &meta).unwrap();
            let json = |d: &Document| serde_json::to_string(d).unwrap();
            assert_eq!(json(&doc), json(&full), "{name}");
            assert_eq!(span_keys(&owners), full_spans, "{name}");
            let parts = harvest_parts(&dir, &meta, false).unwrap();
            assert_eq!(parts.vertex_ids, full_ids, "{name}");
            assert_eq!(span_keys(&parts.spans), full_spans, "{name}");
            assert!(parts.tree.modules.keys().eq(tree.modules.keys()), "{name}");
            assert_eq!(parts.tree.orphan_files, tree.orphan_files, "{name}");
            assert!(parts.arena.keys().eq(arena.keys()), "{name}");
        }
    }

    /// 옛 `--out` 보호 목록 — 간선 없는 전체 수확의 아레나·orphan과, 파일마다 조상 디렉터리
    /// 전부의 매니페스트 확인이다. 새 경로가 같은 파일 집합을 내는지 비교하는 오라클이다.
    fn protected_files_by_full_harvest(dir: &Path) -> (Vec<PathBuf>, bool) {
        let metadata = cargo_meta::load(dir).unwrap();
        let parts = harvest_parts(dir, &metadata, false).unwrap();
        let mut files: BTreeSet<PathBuf> = parts.arena.keys().cloned().collect();
        let unresolved_includes = include_inputs(&parts.arena, &mut files);
        files.extend(parts.tree.orphan_files);
        let root_manifest = metadata.workspace_root.join("Cargo.toml");
        for path in files
            .clone()
            .into_iter()
            .chain(std::iter::once(root_manifest))
        {
            for parent in path.ancestors().skip(1) {
                for name in [
                    "Cargo.toml",
                    "Cargo.lock",
                    ".rustograph.yml",
                    ".rustograph.yaml",
                ] {
                    let input = parent.join(name);
                    if input.is_file() {
                        files.insert(input);
                    }
                }
            }
        }
        (files.into_iter().collect(), unresolved_includes)
    }

    /// `--out` 보호 목록은 문서를 만든 수확의 입력으로 만들든(graph·rules·schema·routes) 모듈
    /// 트리만 다시 키워 만들든(수확 입력이 없을 때) 옛 구현과 같은 파일 집합·include 미해석
    /// 표시다. 조상 디렉터리는 한 번씩만 본다 — 파일마다 조상 전부를 stat하면 깊은 트리에서
    /// 수만 번이었다.
    #[test]
    fn output_protection_matches_the_full_harvest_and_probes_each_directory_once() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        for name in [
            "tests/fixture",
            "tests/fixture-schema",
            "tests/fixture-client/app",
            "tests/fixture-routes/axum08",
        ] {
            let dir = repo.join(name);
            let expected = protected_files_by_full_harvest(&dir);
            let probed_before = PROBED_DIRS.with(std::cell::Cell::get);
            let rebuilt = input_files(&dir).unwrap();
            let probed = PROBED_DIRS.with(std::cell::Cell::get) - probed_before;
            assert!(rebuilt.unloaded_modules.is_empty(), "{name}");
            assert_eq!(
                (rebuilt.files, rebuilt.unresolved_includes),
                expected,
                "{name}"
            );
            // graph·rules는 문서 수확이, schema는 정점 귀속 수확이, routes는 트리까지 받는
            // 수확이 읽은 입력을 넘긴다 — 셋 다 같은 목록이어야 한다.
            let (_, from_document) = load_with_inputs(&dir, &span_options()).unwrap();
            let metadata = cargo_meta::load(&dir).unwrap();
            let (_, _, from_spans) = vertex_spans(&dir, &metadata, true).unwrap();
            let from_parts = harvest_parts(&dir, &metadata, true).unwrap().inputs;
            for handed in [from_document, from_spans, from_parts] {
                let reused = handed
                    .expect("a harvest hands over what it read")
                    .protected_files();
                assert!(reused.unloaded_modules.is_empty(), "{name}");
                assert_eq!(
                    (reused.files, reused.unresolved_includes),
                    expected,
                    "{name}"
                );
            }
            let directories: BTreeSet<&Path> = expected
                .0
                .iter()
                .flat_map(|path| path.ancestors().skip(1))
                .collect();
            assert_eq!(probed, directories.len(), "{name}");
        }
    }

    /// 테스트용 단일 패키지 크레이트를 만들고 정규화한 루트를 돌려준다. `lib_path`가 있으면
    /// `[lib] path`로 쓴다(없는 파일이어도 cargo metadata는 받는다).
    fn write_crate(
        root: &Path,
        name: &str,
        lib_path: Option<&str>,
        files: &[(&str, &[u8])],
    ) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let lib = lib_path
            .map(|path| format!("[lib]\npath = \"{path}\"\n"))
            .unwrap_or_default();
        let manifest =
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{lib}");
        std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        for (path, text) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        dir.canonicalize().unwrap()
    }

    /// 보호 목록 수집은 싣지 못한 모듈 파일(파싱 실패·UTF-8이 아닌 파일·없는 타깃 루트)에서
    /// 멈추지 않는다 — 그 파일을 보호 목록과 unloaded_modules에 두고, 하위 모듈을 못 봐도
    /// orphan으로 잡히는 파일은 보호한다. 같은 입력의 수확(graph 등)은 그대로 오류다.
    #[test]
    fn output_protection_lists_module_files_it_cannot_load() {
        let tmp = std::env::temp_dir().join(format!("rustograph-unloaded-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let broken: [(&str, &[u8]); 3] = [
            ("src/lib.rs", b"pub mod broken;\n"),
            ("src/broken.rs", b"pub mod child;\npub fn oops( {\n"),
            ("src/broken/child.rs", b"pub fn child() {}\n"),
        ];
        let not_utf8: [(&str, &[u8]); 2] = [
            ("src/lib.rs", b"pub mod data;\n"),
            ("src/data.rs", b"pub fn d() {}\n// \xff\n"),
        ];
        let cases = [
            (
                write_crate(&tmp, "parse_failure", None, &broken),
                "src/broken.rs",
                vec!["src/lib.rs", "src/broken/child.rs"],
            ),
            (
                write_crate(&tmp, "not_utf8", None, &not_utf8),
                "src/data.rs",
                vec!["src/lib.rs"],
            ),
            (
                write_crate(&tmp, "missing_root", Some("src/nope.rs"), &[]),
                "src/nope.rs",
                vec![],
            ),
        ];
        for (dir, unloaded, loaded) in cases {
            let listed = input_files(&dir).unwrap();
            assert_eq!(listed.unloaded_modules, [dir.join(unloaded)], "{unloaded}");
            assert!(!listed.unresolved_includes, "{unloaded}");
            for file in std::iter::once(unloaded).chain(loaded) {
                assert!(listed.files.contains(&dir.join(file)), "{unloaded}: {file}");
            }
            assert!(load(&dir, &span_options()).is_err(), "{unloaded}");
        }
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 상한 읽기는 정규 파일만 열고 상한을 넘으면 거부한다 — FIFO·장치·디렉터리는 열지
    /// 않으니 막히거나 끝없이 읽지 않는다. 상한까지는 그대로 읽는다.
    #[cfg(unix)]
    #[test]
    fn bounded_source_reads_only_regular_files_within_the_limit() {
        let tmp = std::env::temp_dir().join(format!("rustograph-bounded-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        std::fs::create_dir_all(&tmp).unwrap();
        let fits = tmp.join("fits.rs");
        std::fs::write(&fits, "fn a() {}").unwrap();
        assert_eq!(read_source_bounded(&fits, 9).unwrap(), "fn a() {}");
        let over = read_source_bounded(&fits, 8).unwrap_err();
        assert_eq!(over.kind(), std::io::ErrorKind::FileTooLarge);
        let fifo = tmp.join("pipe.rs");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo must run");
        assert!(made.success());
        for special in [fifo.as_path(), Path::new("/dev/zero"), tmp.as_path()] {
            let err = read_source_bounded(special, MAX_SOURCE_BYTES).unwrap_err();
            assert_eq!(
                err.kind(),
                std::io::ErrorKind::InvalidInput,
                "{}",
                special.display()
            );
        }
        let missing = read_source_bounded(&tmp.join("missing.rs"), MAX_SOURCE_BYTES).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 상한은 UTF-8 검사보다 먼저 본다 — 상한+1 바이트에서 끊은 읽기가 다중 바이트 문자를 가르면
    /// 상한을 넘는 정상 UTF-8 파일이 깨진 UTF-8로 보고됐다(수확이 그 파일을 limitation 대신 읽기
    /// 오류로 다룬다). 상한 초과는 `FileTooLarge`, 상한 안의 깨진 UTF-8은 그대로 `InvalidData`다.
    #[test]
    fn bounded_source_judges_the_size_before_utf8() {
        let tmp =
            std::env::temp_dir().join(format!("rustograph-bounded-utf8-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        std::fs::create_dir_all(&tmp).unwrap();
        let file = tmp.join("text.rs");
        // 'a'(1바이트) 뒤 3바이트 문자 — 상한 1·2의 읽기(2·3바이트)는 문자 한가운데서 끊긴다.
        std::fs::write(&file, "a한").unwrap();
        assert_eq!(read_source_bounded(&file, 4).unwrap(), "a한");
        for max_bytes in [1, 2, 3] {
            let err = read_source_bounded(&file, max_bytes).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::FileTooLarge, "{max_bytes}");
            assert!(
                err.to_string()
                    .ends_with(&format!("is larger than {max_bytes} bytes")),
                "{max_bytes}: {err}"
            );
        }
        std::fs::write(&file, b"fn a() {}\n// \xff\n").unwrap();
        let err = read_source_bounded(&file, 64).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(err.to_string(), "stream did not contain valid UTF-8");
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// `len` 바이트의 sparse 파일 — 내용이 0바이트라 Rust로 파싱되지 않고 디스크도 거의 쓰지 않는다.
    fn sparse_source(path: &Path, len: u64) {
        std::fs::File::create(path).unwrap().set_len(len).unwrap();
    }

    /// 크기 상한([`MAX_SOURCE_BYTES`])을 넘는 모듈 파일은 읽지 않고 limitation으로 센다 — 상한 없는
    /// 읽기는 거대한 sparse 파일을 통째로 메모리에 올렸다(1 GiB 파일에 최대 RSS 약 2 GB). 그 파일의
    /// 모듈 정점은 상위 `mod` 선언이 만들어 남고, 아이템과 그 파일이 선언할 하위 모듈은 없다. 타깃
    /// 루트 파일이면 크레이트 정점만 남는다. 하위 모듈·include 입력을 모르므로 `--out` 입력 보호는
    /// 수확이 넘긴 입력과 관대 모드 재수집 모두 그 파일을 싣지 못한 모듈 파일로 다룬다(기존 출력 교체
    /// 거부). 상한과 같은 크기는 읽는다 — 0바이트로 찬 파일이라 파싱 오류가 읽었다는 증거다.
    #[test]
    fn module_files_over_the_size_limit_are_left_out_with_a_limitation() {
        let tmp = std::env::temp_dir().join(format!("rustograph-oversized-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let unread_note = "1 module files larger than 64 MiB were not read; the items and \
                           submodules they declare are missing, so dead can report code used \
                           only from them as unreachable"
            .to_string();
        let files: [(&str, &[u8]); 2] = [
            (
                "src/lib.rs",
                b"pub mod big;\npub mod small;\npub fn top() {}\n",
            ),
            ("src/small.rs", b"pub fn f() {}\n"),
        ];
        let dir = write_crate(&tmp, "oversized", None, &files);
        let big = dir.join("src/big.rs");
        sparse_source(&big, MAX_SOURCE_BYTES + 1);
        let root_dir = write_crate(&tmp, "oversized_root", None, &[]);
        sparse_source(&root_dir.join("src/lib.rs"), MAX_SOURCE_BYTES + 1);
        for (crate_dir, unread_file, kept) in [
            (
                &dir,
                &big,
                &[
                    "oversized",
                    "oversized::big",
                    "oversized::small",
                    "oversized::small::f",
                    "oversized::top",
                ][..],
            ),
            (
                &root_dir,
                &root_dir.join("src/lib.rs"),
                &["oversized_root"][..],
            ),
        ] {
            let doc = load(crate_dir, &span_options()).unwrap();
            let mut vertex_ids: Vec<&str> = doc.vertices.iter().map(|v| v.id.as_str()).collect();
            vertex_ids.sort_unstable();
            assert_eq!(vertex_ids, kept);
            let notes: Vec<&String> = doc
                .limitations
                .iter()
                .filter(|l| l.contains("64 MiB"))
                .collect();
            assert_eq!(notes, [&unread_note], "{}", crate_dir.display());
            let (_, inputs) = load_with_inputs(crate_dir, &span_options()).unwrap();
            let harvested = inputs.expect("a fresh harvest hands over its inputs");
            for listed in [harvested.protected_files(), input_files(crate_dir).unwrap()] {
                assert_eq!(listed.unloaded_modules, std::slice::from_ref(unread_file));
                assert!(listed.files.contains(unread_file));
            }
        }
        sparse_source(&big, MAX_SOURCE_BYTES);
        let err = load(&dir, &span_options()).unwrap_err();
        assert!(err.starts_with("parse error in"), "{err}");
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 문서에서 `from`이 보내는 call 간선의 (받는 정점, 추정 여부)를 정렬해 돌려준다.
    fn call_targets<'d>(doc: &'d Document, from: &str) -> Vec<(&'d str, bool)> {
        let mut found: Vec<(&str, bool)> = doc
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Call && e.from == from)
            .map(|e| (e.to.as_str(), e.tentative))
            .collect();
        found.sort_unstable();
        found
    }

    /// `Type::assoc()`와 `self.m()`의 타입 범위 후보 접두사 `{타입}::`는 호출마다 한 번
    /// 만든다 — 같은 이름 메서드 후보마다 만들면 `new`·`get`을 정의한 타입이 수천 개인
    /// 워크스페이스에서 할당이 (호출 수 × 같은 이름 정의 수)였다. `Type::assoc()`는 고유
    /// 메서드가 있으면 그것만, `self.m()`은 고유 메서드와 트레이트 impl 메서드
    /// (`T::<Tr>::m`)를 함께 추정으로 잡고, 이름이 접두사인 다른 타입(`T1`과 `T10`)의
    /// 메서드는 잡지 않는다.
    #[test]
    fn type_scoped_calls_build_each_owner_prefix_once() {
        let tmp =
            std::env::temp_dir().join(format!("rustograph-owner-prefix-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let types = 30;
        let mut lib =
            String::from("pub trait Tr {\n    fn new() -> Self;\n    fn get(&self) -> u32;\n}\n");
        for i in 0..types {
            lib.push_str(&format!(
                "pub struct T{i};\nimpl T{i} {{\n    pub fn new() -> Self {{\n        T{i}\n    }}\n    \
                 pub fn get(&self) -> u32 {{\n        {i}\n    }}\n    \
                 pub fn run(&self) -> u32 {{\n        self.get()\n    }}\n}}\n"
            ));
        }
        lib.push_str("impl Tr for T1 {\n    fn new() -> Self {\n        T1\n    }\n");
        lib.push_str("    fn get(&self) -> u32 {\n        1\n    }\n}\n");
        lib.push_str("pub fn make() {\n    T0::new();\n    T1::new();\n    T2::new();\n}\n");
        let dir = write_crate(
            &tmp,
            "owner_prefix",
            None,
            &[("src/lib.rs", lib.as_bytes())],
        );
        let before = harvest::owner_prefixes();
        let doc = load(&dir, &span_options()).unwrap();
        let built = harvest::owner_prefixes() - before;
        // 타입 범위 호출 자리 — `make`의 `Tk::new()` 3곳과 타입마다 `run`의 `self.get()` 1곳.
        let call_sites = 3 + types;
        assert_eq!(
            built, call_sites,
            "{built} owner prefixes for {call_sites} type-scoped calls"
        );
        assert_eq!(
            call_targets(&doc, "owner_prefix::make"),
            [
                ("owner_prefix::T0::new", false),
                // `T1::new()`는 고유 메서드다 — 같은 이름의 `impl Tr for T1`으로 가지 않는다.
                ("owner_prefix::T1::new", false),
                ("owner_prefix::T2::new", false),
            ]
        );
        assert_eq!(
            call_targets(&doc, "owner_prefix::T1::run"),
            [
                ("owner_prefix::T1::<Tr>::get", true),
                ("owner_prefix::T1::get", true),
            ]
        );
        assert_eq!(
            call_targets(&doc, "owner_prefix::T10::run"),
            [("owner_prefix::T10::get", true)]
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 의존 폐포로 좁힌 뒤에도 같은 이름 후보가 팬아웃 폭 상한을 넘는 호출은 간선을 달지 않고 센다 —
    /// 상한이 없으면 같은 이름 정의가 워크스페이스 크기에 비례해 는 입력에서 추정 간선이 코드 크기의
    /// 제곱으로 늘었다. 정확히 상한인 호출은 그대로 펼친다. 같은 이름의 호출이 두 번이면 두 번 센다.
    #[test]
    fn fan_out_beyond_the_width_cap_is_counted_without_edges() {
        let tmp = std::env::temp_dir().join(format!("rustograph-fan-cap-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let max = fanout::MAX_CANDIDATES;
        let mut lib = String::new();
        for i in 0..=max {
            lib.push_str(&format!(
                "pub struct T{i};\nimpl T{i} {{\n    pub fn get(&self) {{}}\n}}\n"
            ));
        }
        for i in 0..max {
            lib.push_str(&format!("impl T{i} {{\n    pub fn put(&self) {{}}\n}}\n"));
        }
        lib.push_str("pub fn call(x: Unknown) {\n    x.get();\n    x.put();\n    x.get();\n}\n");
        let dir = write_crate(&tmp, "wide", None, &[("src/lib.rs", lib.as_bytes())]);
        let doc = load(&dir, &span_options()).unwrap();
        let targets = call_targets(&doc, "wide::call");
        assert_eq!(targets.len(), max, "only `put` is fanned out");
        assert!(targets
            .iter()
            .all(|(to, tentative)| to.ends_with("::put") && *tentative));
        let capped = format!(
            "2 method calls (1 names) match more than {max} candidate methods and were not fanned \
             out; methods reached only through them are reported unreachable by dead, and their \
             callers are missing from query, impact, and reach"
        );
        assert!(doc.limitations.contains(&capped), "{:?}", doc.limitations);
        assert!(doc.limitations.contains(
            &"1 method calls resolved by name fan-out (no type information; errs toward alive)"
                .to_string()
        ));
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 이름 팬아웃 폐포 시험용 패키지 — 타깃은 (이름, 종류) 목록, optional은 선언된 optional 의존이다.
    fn reach_package(
        name: &str,
        member: bool,
        targets: &[(&str, &str)],
        optional: &[&str],
    ) -> cargo_meta::Package {
        cargo_meta::Package {
            name: name.to_string(),
            version: "0.1.0".to_string(),
            targets: targets
                .iter()
                .map(|(target, kind)| cargo_meta::Target {
                    name: target.to_string(),
                    kind: kind.to_string(),
                    src: PathBuf::from("src/lib.rs"),
                    edition: "2021".to_string(),
                })
                .collect(),
            workspace_member: member,
            proc_macro: false,
            optional_deps: optional.iter().map(|o| o.to_string()).collect(),
        }
    }

    /// 패키지 ID(여기서는 이름) 사이의 resolve 간선.
    fn reach_edge(from: &str, to: &str, kind: &str) -> cargo_meta::DepEdge {
        cargo_meta::DepEdge {
            from: from.to_string(),
            to: to.to_string(),
            kind: kind.to_string(),
            lib_name: to.to_string(),
        }
    }

    /// 의존 폐포 시험 메타데이터 — app은 dep(→ base, lib 이름이 다르다)·외부 ext(→ `[patch]`로 바꾼
    /// 멤버 patched)·proc-macro 멤버 macros에 의존하고, testdep에 dev 의존(testdep은 app에 dev 의존 —
    /// 순환), opt에 optional 의존(resolve 간선 없음)이다. tool은 lib과 bin 둘이고, other는 아무와도
    /// 잇지 않는다.
    fn reach_metadata() -> Metadata {
        let packages = vec![
            reach_package("app", true, &[("app", "lib")], &["opt", "not_a_member"]),
            reach_package("dep", true, &[("dep", "lib")], &[]),
            reach_package("base", true, &[("base_lib", "lib")], &[]),
            reach_package("testdep", true, &[("testdep", "lib")], &[]),
            reach_package("opt", true, &[("opt", "lib")], &[]),
            reach_package("ext", false, &[("ext", "lib")], &[]),
            reach_package("patched", true, &[("patched", "lib")], &[]),
            reach_package("tool", true, &[("tool", "lib"), ("tool_cli", "bin")], &[]),
            reach_package("other", true, &[("other", "lib")], &[]),
            reach_package("macros", true, &[], &[]),
        ];
        let by_id = packages
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.clone(), i))
            .collect();
        Metadata {
            packages,
            by_id,
            dep_edges: vec![
                reach_edge("app", "dep", ""),
                reach_edge("dep", "base", ""),
                reach_edge("app", "ext", ""),
                reach_edge("ext", "patched", ""),
                reach_edge("app", "macros", ""),
                reach_edge("app", "testdep", "dev"),
                reach_edge("testdep", "app", "dev"),
            ],
            workspace_root: PathBuf::from("/w"),
            limitations: vec![],
        }
    }

    /// 크레이트 이름 집합 — 기대값을 짧게 쓰기 위한 도우미.
    fn crate_names(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// 이름 팬아웃 폐포는 타깃 루트 이름마다 자기와 같은 패키지의 lib, 그리고 의존 종류 전부(dev 포함,
    /// 순환은 끊는다)와 선언된 optional 멤버 의존을 따라 닿는 멤버 lib이다. 외부 패키지는 이름을 싣지
    /// 않지만 그 뒤의 멤버까지 걷는다. lib이 없는 멤버(proc-macro)는 이름이 없다. resolve 그래프가
    /// 없으면 의존을 모르니 맵이 비어 좁히지 않는다.
    #[test]
    fn fan_out_reach_follows_every_dependency_kind_and_optional_members() {
        let scope = fan_out_reach(&reach_metadata());
        let everything_app_sees =
            crate_names(&["app", "base_lib", "dep", "opt", "patched", "testdep"]);
        assert_eq!(scope["app"], everything_app_sees);
        assert_eq!(scope["testdep"], everything_app_sees);
        assert_eq!(scope["dep"], crate_names(&["base_lib", "dep"]));
        assert_eq!(scope["base_lib"], crate_names(&["base_lib"]));
        assert_eq!(scope["tool"], crate_names(&["tool"]));
        assert_eq!(scope["tool_cli"], crate_names(&["tool", "tool_cli"]));
        assert_eq!(scope["other"], crate_names(&["other"]));
        assert!(
            !scope.contains_key("ext"),
            "external packages have no entry"
        );
        let mut unresolved = reach_metadata();
        unresolved.dep_edges.clear();
        unresolved
            .limitations
            .push(cargo_meta::NO_RESOLVE_GRAPH.to_string());
        assert!(fan_out_reach(&unresolved).is_empty());
    }

    /// 정점 ID의 generated 플래그 — 정점이 없으면 None이다.
    fn generated_flag(doc: &Document, id: &str) -> Option<bool> {
        doc.vertices
            .iter()
            .find(|v| v.id == id)
            .map(|v| v.generated)
    }

    /// 생성 코드 마커는 파싱할 때 읽은 원문으로 파일마다 한 번 판정한다 — 모듈(인라인 모듈
    /// 포함)마다 같은 파일을 다시 통째로 읽으면 인라인 모듈이 수천 개인 생성 파일(prost
    /// 출력)에서 (모듈 수 × 파일 크기)를 읽었다. 인라인 모듈의 모듈·아이템·impl 메서드
    /// 정점은 담은 파일의 판정을 그대로 받고, 모듈 정점도 같은 판정이라 규칙을 따로 돌리지 않는다.
    #[test]
    fn generated_markers_are_judged_once_per_parsed_file() {
        let tmp =
            std::env::temp_dir().join(format!("rustograph-markers-once-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let mut lib = String::from("// This file is @generated by prost-build.\npub mod plain;\n");
        for i in 0..20 {
            lib.push_str(&format!(
                "pub mod m{i} {{\n    pub struct S;\n    impl S {{\n        pub fn f(&self) {{}}\n    }}\n    \
                 pub mod inner {{\n        pub fn g() {{}}\n    }}\n}}\n"
            ));
        }
        let dir = write_crate(
            &tmp,
            "markers_once",
            None,
            &[
                ("src/lib.rs", lib.as_bytes()),
                ("src/plain.rs", b"pub fn p() {}\n".as_slice()),
            ],
        );
        let (parsed_before, scans_before) = (parsed_files(), harvest::generated_marker_scans());
        let doc = load(&dir, &span_options()).unwrap();
        let parsed = parsed_files() - parsed_before;
        let scans = harvest::generated_marker_scans() - scans_before;
        assert_eq!(parsed, 2, "lib.rs and plain.rs");
        assert_eq!(scans, parsed, "marker scans for {parsed} parsed files");
        for id in [
            "markers_once",
            "markers_once::m7",
            "markers_once::m7::inner",
            "markers_once::m7::S",
            "markers_once::m7::S::f",
            "markers_once::m7::inner::g",
        ] {
            assert_eq!(generated_flag(&doc, id), Some(true), "{id}");
        }
        for id in ["markers_once::plain", "markers_once::plain::p"] {
            assert_eq!(generated_flag(&doc, id), Some(false), "{id}");
        }
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 모듈 정점과 아이템·impl 메서드 정점은 생성 마커 규칙 하나(harvest 규칙)를 쓴다 — 같은
    /// 파일을 모듈로는 생성물, 함수로는 손으로 쓴 코드로 받으면 generated로 편집 여부를 고르는
    /// 에이전트가 생성 파일을 고치거나 손으로 쓴 파일을 건너뛴다. 규칙은 원문 앞 10줄 가운데 한
    /// 줄에 'generated'와 'do not edit'(또는 '@generated')가 함께 있거나 'auto-generated'·
    /// 'autogenerated'가 있는 것이다(대소문자 무시). 'do not edit'만 있는 손 관리 파일은 거짓이고,
    /// 두 낱말이 다른 줄에 있으면 규칙 밖이다.
    #[test]
    fn module_and_item_vertices_share_one_generated_marker_rule() {
        let tmp =
            std::env::temp_dir().join(format!("rustograph-marker-rules-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let items = "pub fn f() {}\npub struct S;\nimpl S {\n    pub fn m(&self) {}\n}\n";
        // 주석 `marker`를 `line`번째 줄에 둔 파일 머리.
        let marker_at =
            |line: usize, marker: &str| format!("{}// {marker}\n", "\n".repeat(line - 1));
        // (모듈 이름, 파일 머리, 그 파일에서 나온 모든 정점의 generated)
        let cases = [
            (
                "first_line",
                marker_at(1, "Code generated by protoc-gen-rust. DO NOT EDIT."),
                true,
            ),
            ("at_ten", marker_at(10, "@generated"), true),
            ("at_eleven", marker_at(11, "@generated"), false),
            (
                "edit_by_hand",
                marker_at(1, "DO NOT EDIT: keep in sync with the spec by hand"),
                false,
            ),
            (
                "autogen",
                marker_at(1, "This file is autogenerated by build tooling"),
                true,
            ),
            (
                "split_lines",
                format!(
                    "{}// DO NOT EDIT\n",
                    marker_at(1, "This file was generated by a tool.")
                ),
                false,
            ),
        ];
        let lib: String = cases
            .iter()
            .map(|(name, ..)| format!("pub mod {name};\n"))
            .collect();
        let sources: Vec<(String, String)> = cases
            .iter()
            .map(|(name, head, ..)| (format!("src/{name}.rs"), format!("{head}{items}")))
            .collect();
        let mut files: Vec<(&str, &[u8])> = vec![("src/lib.rs", lib.as_bytes())];
        files.extend(
            sources
                .iter()
                .map(|(path, text)| (path.as_str(), text.as_bytes())),
        );
        let dir = write_crate(&tmp, "marker_rules", None, &files);
        let doc = load(&dir, &span_options()).unwrap();
        assert_eq!(generated_flag(&doc, "marker_rules"), Some(false));
        for (name, _, generated) in &cases {
            let module = format!("marker_rules::{name}");
            for id in std::iter::once(module.clone())
                .chain(["f", "S", "S::m"].map(|item| format!("{module}::{item}")))
            {
                assert_eq!(generated_flag(&doc, &id), Some(*generated), "{id}");
            }
        }
        std::fs::remove_dir_all(&tmp).ok();
    }
}
