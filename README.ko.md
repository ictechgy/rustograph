# rustograph

<img src="icon.png" alt="rustograph의 새 마스코트" width="112" height="112" align="right">

Rust 의존성 그래프 도구 — Cargo 워크스페이스를 읽어 의존성 그래프를 만들고,
그 위에서 순환·도달성·영향 범위·레이어 규칙을 질의합니다.

설계는 한 문장입니다: **그래프가 산출물이고, 나머지는 전부 그 위의 질의입니다.**

> 정본은 [README.md](README.md)(영어)입니다. 이 문서는 한국어 참조입니다.

자매 프로젝트: [cartograph](https://github.com/ictechgy/cartograph)(Swift) ·
[gartograph](https://github.com/ictechgy/gartograph)(Go) ·
kartograph(Kotlin/Android) · dartograph(Dart/Flutter) ·
[schemagraph](https://github.com/ictechgy/schemagraph)(데이터베이스) ·
isthmus(언어 경계 조인).

## 왜

Rust에는 `cargo-modules`, `cargo deps`, 그리고 syn/tree-sitter 기반 콜그래프
도구들이 이미 있지만 — 모듈 레벨에서 멈추거나, 이름 추측 간선을 추정이라고
밝히지 않습니다. rustograph는 네 레벨(crate/module/type/symbol)의 **하나의
버전 관리된 그래프**를 만들고 모든 분석을 그 위의 질의로 표현합니다.
결정적 JSON 계약의 독자는 코딩 에이전트입니다.

- **추정 간선은 숨기지 않고 표시합니다.** `x.m()` 메서드 호출은 구문만으로
  타입을 알 수 없습니다 — 그 호출이 닿을 수 있는 같은 이름 메서드로
  `tentative: true`로 표시된 팬아웃 간선을 만들어 도달성에는 쓰고("살아 있다"
  편향 — 폭 상한까지, [MVP의 한계](#mvp의-한계) 참고), 순환·규칙 증거에서는
  제외 수와 함께 제외합니다.
- **limitation은 상용구가 아니라 실측입니다.** 미해석 경로·매크로 본문·
  `#[cfg]` 아이템·orphan 파일을 프로젝트별로 세어 모든 응답에 싣습니다.
- **삭제 판정을 내지 않습니다.** `dead`는 그래프 사실 `unreachable`만
  보고합니다 — "지워도 된다"가 아닙니다.

## 설치

```bash
brew install ictechgy/tap/rustograph
# 또는
cargo install --locked --git https://github.com/ictechgy/rustograph --tag v0.8.1 rustograph
```

소스 설치 명령은
[v0.8.1 릴리스](https://github.com/ictechgy/rustograph/releases/tag/v0.8.1)와
해당 태그의 의존성 잠금 파일을 사용합니다. Homebrew 배포는 tap formula를 따로 확인합니다.
실제 Git 변경은 [변경 영향 분석](docs/CHANGE-IMPACT.md), 공개 Rust API의 추가 필드는
[0.6 이행 안내](docs/MIGRATING-0.6.md)를 참고합니다. 정적 후보는 테스트 실패 예측이나 생략 허가가 아닙니다.

타입 해석 분석은 opt-in `semantic` feature 빌드가 필요합니다
(rust-analyzer `ra_ap_*` — 의존이 커서 기본이 아닙니다):

```bash
cargo build --release --features semantic
rustograph graph --level symbol --semantic
```

`--semantic`은 분석 대상 워크스페이스의 빌드 스크립트와 proc 매크로를
실행합니다 — 신뢰하지 않는 코드에 쓰기 전에 [보안: 신뢰 경계](#보안-신뢰-경계)를
읽으세요.

## 사용

```bash
rustograph graph --level crate --deps    # 크레이트 + 의존 그래프
rustograph graph --level symbol          # call/references/implements/signature
rustograph graph --out .rustograph/graph.json  # 저장(트리가 깨끗하면 git HEAD를 revision으로 기록)
rustograph cycles --graph .rustograph/graph.json --strict
rustograph cycles --level module --exclude-nested-modules  # 부모·자식 모듈만으로 된 순환 제외
rustograph dead --retain-public --tests
rustograph dead --explain mycrate::f     # 왜 살아 있나 — 도달 경로
rustograph dead --retain-external-trait-impls  # 닿는 타입의 Drop/Display/Iterator/From… impl 보존
rustograph rules --strict                # .rustograph.yml 레이어 규칙
rustograph rules --format sarif          # GitHub 코드 스캐닝용
rustograph rules --write-baseline        # 기존 위반을 기준선으로 얼림
rustograph query mycrate::module::f --depth 2
rustograph impact mycrate::Type --depth 3
rustograph impact mycrate::Type --depth 0  # 깊이 제한 없는 전체 폐포(--max로만 묶임, MCP depth 0과 같음)
rustograph paths mycrate::a mycrate::b   # 두 정점 사이 제한된 경로 탐색
rustograph search entry                  # 정확 > 꼬리 > 부분 문자열 순위
rustograph deps                          # 미사용 의존 + 중복 버전 보고
rustograph deps --strict                 # 발견이 있으면 종료 코드 1
rustograph graph --focus mycrate::sub    # 서브트리만 남김(버린 보존 루트·경계 간선 수는 limitations에 셈)
rustograph dead --exclude-tests          # #[cfg(test)] 서브트리 제외
rustograph graph --target x86_64-pc-windows-msvc  # cfg(트리플) 평가
rustograph mcp                           # MCP stdio 서버 — 에이전트가 되묻는 통로
rustograph schema --dir . --out schema-facts.json  # isthmus persistence 사실
rustograph routes --role server --out routes.json  # isthmus http route-decl(axum·actix-web)
rustograph routes --role client --wrappers http-wrappers.json --out calls.json  # route-call(reqwest·ureq)
rustograph reach mycrate::api::list_users          # isthmus language-traversal(정방향)
rustograph impact --format language-traversal --roots-from schema-facts.json  # 역방향
rustograph impact --format agent mycrate::Type     # 같은 순회를 심볼당 한 줄로 압축
```

`#[cfg]` 조건은 메타데이터로 그래프에 실립니다 — 정점의 `cfg`는 자기
`#[cfg(...)]` 토큰, 간선의 `cfg`는 그 조건 아래서만 성립하는 의존을
표시합니다. 조건부 `use`·재노출을 거쳐 해석한 경로의 간선도 그 조건을 싣습니다
(`#[cfg(feature = "pl")] use crate::pl::Condvar;` 옆의 `Condvar::new()`는 `feature = "pl"` 아래의
`call`). `#[cfg]`가 한 이름을 두 임포트로 가르면(`#[cfg(unix)] use crate::unix::Sys;`와
`#[cfg(windows)] use crate::windows::Sys;`, 또는 플랫폼별 글롭 둘) 둘 다 남고, 그 이름을 거친 경로는
대안마다 각자의 조건을 단 간선을 얻습니다 — rustc는 한 빌드에서 둘을 보지 않고 그래프는 모든 빌드를 봅니다.
자기 `#[cfg]`를 단 `use` 옆의 같은 이름 글롭(글롭의 조건이 그 `use`의 조건을 함축하지 않으면 가리지 않습니다),
`#[cfg]`를 단 로컬 아이템·`mod` 옆의 같은 이름 명시 `use`(글롭 이름은 아이템의 선언이 하나일 때만 — 간선은 그 조건의
부정을 답니다), 그런 갈린 임포트를 self 타입이나 트레이트 경로로 쓴 impl(메서드 정점이 대안 self 타입마다 생기고 대안
트레이트마다 implements 간선이 생깁니다)도 같습니다. 조건이 쓰는 자리나 출발 아이템의 모듈 조건과 글자로 모순인 간선
(`unix`와 `not (unix)`)은 어느 빌드에도 없어 빼고 그 수를 limitation으로 셉니다.
`unsafe`는 경계를 표시합니다 — `unsafe fn`/`unsafe trait`이거나
`unsafe {}` 블록을 품은 정점에 `unsafe: true`, `unsafe {}` 안에서 만든
간선은 경계 진입 간선입니다. 구성원이 한 모듈과 그 자손뿐인 모듈 레벨 순환(부모가
자식을 쓰고 자식이 `super::`로 부모를 부르는 관용 구조)은 `cycles --level module`이
지금처럼 보고하고 텍스트 출력의 `note:` 줄에 그 수를 셉니다.
`--exclude-nested-modules`는 그 순환을 빼고(`--strict` 판정 포함) JSON 보고서에
뺀 수 `excluded_nested`(없으면 `0`)를 싣습니다. 형제나 다른 모듈이 끼는 순환은 항상 보고합니다. 이
플래그는 CLI 전용이고 모듈 레벨에서만 받습니다. 자기 자신으로 가는 간선은 만들지 않습니다 —
직접 재귀(`fn f() { f() }`)는 `cycles --level symbol`에 나오지 않고, 서로
부르는 두 심볼은 순환으로 나옵니다. 재귀 함수도 호출자에게서 닿으므로
도달성에는 영향이 없습니다.

`rustograph mcp`는 개행 구분 JSON-RPC 2.0을 stdio로 말하고 도구 10종
(`rustograph_summary`/`_query`/`_impact`/`_paths`/`_search`/`_cycles`/
`_dead`/`_rules`/`_deps`/`_change_impact`)을 서빙합니다. 문서는 기동 시 한 번 수확해
(또는 `--graph`로 읽어) 같은 스냅샷 위에서 답합니다. 단 `rustograph_deps`는
미사용 의존 증거에 워크스페이스 전체 그래프가 필요해서 첫 호출 때 `--dir`
워크스페이스를 따로 수확합니다. `--graph`를 쓰면 그 워크스페이스가 스냅샷을
수확한 워크스페이스(스냅샷의 `workspace` — 디렉터리로 비교하므로 심볼릭 링크
표기도 같습니다)일 때만 답합니다. 다르거나 스냅샷에 절대 경로 `workspace`가
없으면 다른 저장소를 답하지 않고 오류를 돌려줍니다 — `--dir`을 스냅샷의
워크스페이스로 주거나 `--graph` 없이 띄우세요. 스냅샷에 적힌 경로로는 `cargo`를
실행하지 않습니다. 부분 ID는 후보 목록과 함께 거절됩니다 —
`rustograph_search`로 정확한 ID를 찾으세요. 요청은 한 줄에 1 MiB(1,048,576바이트,
줄 끝 제외)까지입니다. 더 긴 줄은 버퍼에 쌓지 않고 `id`가 `null`인 JSON-RPC `-32600`
오류로 답한 뒤 그 줄을 버리고 다음 요청을 계속 읽습니다.

`--semantic` 문서는 `.rustograph/semantic-cache.json`에 캐시됩니다. 키는 내용
지문(크기·mtime이 아님)입니다 — 워크스페이스 소스와 매니페스트, 워크스페이스 루트 밖
로컬 `path` 의존, 워크스페이스·상위 디렉터리·`CARGO_HOME`의 `.cargo/config[.toml]`,
`rust-toolchain(.toml)`, 빌드 환경(`RUSTFLAGS`·`CARGO_BUILD_RUSTFLAGS`·
`CARGO_BUILD_TARGET`·`CARGO_TARGET_*_RUSTFLAGS`·`RUSTC`·래퍼·`RUSTUP_TOOLCHAIN`),
`--target`. 오래되거나 깨진 캐시는 조용히 새 수확으로 돌아갑니다. `--target`은 의미
엔진이 해석하는 타깃도 정합니다 — `#[cfg(unix)]` 임포트를 Windows 호스트 기준으로
해석하지 않습니다. 캐시는 심볼릭 링크를 따라 읽거나 쓰지 않고, 같은 디렉터리의 임시
파일을 거쳐 쓰며, 새 `.rustograph/`에는 `.gitignore`를 둬 작업 트리를 dirty로 만들지
않습니다. `--no-cache`로 끌 수 있습니다.

종료 코드: `0` 정상 · `1` strict 위반/발견 · `2` 사용법/분석 오류.
순회 명령(`reach`, `impact --format language-traversal|agent`)은 isthmus 계열
계약을 따릅니다 — 사용법 오류는 표준 출력을 비운 채 `64`, 그래프 정점이
아닌 root가 섞이면 문서를 쓴 뒤 `64`입니다.

명령이 쓰지 않는 플래그·위치 인자는 조용히 무시하지 않고 사용법 오류(`2`)입니다
(예: `cycles --out`, `query --format`, `paths --role`). 그래프를 읽는 명령
(`graph`·`cycles`·`dead`·`rules`·`query`·`impact`·`paths`·`search`·`mcp`)은
모두 `--dir`이나 `--graph`와 공유 플래그(`--deps`·`--tests`·`--retain-public`·
`--semantic`·`--no-cache`·`--focus`·`--target`·`--exclude-tests`)를 받습니다.
명령별 플래그는 `rustograph help`로 봅니다.

숫자 인자에는 상한이 있습니다: `query`·`impact`·`search`의 `--max`는 10,000,
`query`·`impact`의 `--depth`는 64(`0`은 깊이 제한 없음), `paths`의 `--max`는 1,024·
`--budget`은 1,000,000까지입니다. 넘는 값은 조용히 깎지 않고 사용법 오류(`2`)입니다.
MCP 도구 인자도 같은 상한을 넘으면 isError로 답하고, 응답은 자르지 않습니다.
JSON 타입이 틀린 인자(`"retainPublic": "true"`, 문자열 배열이 아닌 `roots`, 객체가
아닌 `arguments`)도 없는 값으로 읽지 않고 isError로 답합니다. `rustograph_dead`와
`dead --format json`은 판정 자신의 limitation 뒤에 문서의 `limitations`(매크로·미해석
경로·cfg·중복 ID)를 싣습니다 — 텍스트 출력과 같은 집합입니다.

`.rustograph.yml`이 규칙을 조용히 끄는 설정이면 설정 오류입니다: 모르는 키
(`components:` 대신 `component:` 등), `components`에 없는 컴포넌트를 가리키는
`deps`·`deny`·`signature` 키, 컴포넌트가 하나도 없는 파일. `rules`는 원인을 적고
종료 코드 `2`, MCP `rustograph_rules`는 isError로 답합니다. 키만 검사하므로 목록에는
여전히 컴포넌트 이름이나 모듈 패턴을 쓸 수 있습니다.

설정의 `baseline:`은 설정 파일 디렉터리 기준 상대 경로이고 `--dir` 디렉터리 안이어야
합니다. 설정은 분석 대상 저장소에서 오고, `--write-baseline`은 그 경로에 파일과 상위
디렉터리를 만들기 때문입니다. 절대 경로, `..`로 `--dir` 밖으로 나가는 경로, 심볼릭 링크를
따라 밖으로 나가는 경로는 수확·읽기·쓰기 전에 설정 오류입니다. 안에 머무는 `..`는 됩니다
(`--config sub/.rustograph.yml`의 `../base.txt`). `--dir` 밖에 둔 `--config`와 MCP 서버의
`--dir`도 같고, 명시 `--baseline FILE`은 실행한 사람이 고른 경로라 어디든 됩니다.

`rules --format sarif`의 위치는 Cargo 워크스페이스 루트 기준 상대 URI(`uriBaseId:
"%SRCROOT%"`, `/` 구분자, RFC 3986 퍼센트 인코딩)라 로그에 로컬 절대 경로가 남지 않고,
루트 자신의 경로도 적지 않습니다. 워크스페이스 루트 밖 파일(루트를 벗어나는 `#[path]`
모듈 등)의 위반은 위치 없이 그 사실을 message에 적습니다. `--graph`로 읽으면 스냅샷에
기록된 워크스페이스 루트가 기준입니다.

## persistence 사실 — `schema`

`rustograph schema`는 코드가 SQL 관계를 어떻게 참조하는지 담은 isthmus
`bridge-facts` v1 문서(`platform: "rust"`, `target: "persistence"`)를
냅니다 — isthmus가 `schemagraph facts` 출력과 조인해 미선언·미사용
스키마 객체와 컬럼 드리프트를 보고합니다. 읽어내는 참조:

- 어디에든 있는 SQL 형태의 문자열 리터럴(`format!` 계열 매크로 안
  포함) — `FROM`/`JOIN`/`INTO`/`UPDATE`/`TABLE`/`TRUNCATE`/`COPY` 뒤의 관계,
  `schema.table` 한정과 인용 식별자 보존
- `sqlx::query*` 매크로·함수(`query!`, `query_as!`, `query_scalar!` …)
  — 리터럴은 스캔하고 비리터럴 인자는 `dynamic` 사실로 보존해
  isthmus가 공백을 셀 수 있게 합니다
- `sqlx::query*_file!` — SQL이 파일에 있으므로 `dynamic`으로 보고
- `diesel::table!` 매크로 본문 — 관계 + 컬럼 사용
- `#[diesel(table_name = …)]`·`#[sea_orm(table_name = "…")]` 구조체와
  필드/`column_name`/`sqlx::rename` 컬럼
- diesel DSL 경로 — `users::table`, `users::dsl::id`,
  `users::columns::name` — 워크스페이스에 선언된 `table!` 이름과
  맞물릴 때만 정적으로 인정하고, 안 맞는 같은 모양 경로는 `dynamic`

SQL 텍스트는 파서가 아니라 토큰 스캐너로 읽습니다. isthmus persistence
생산자들이 함께 쓰는 SQL 텍스트 규칙에 따라 세 자리는 관계 사용이
아닙니다 — 함수 인자 괄호 바로 안의 `FROM`(`EXTRACT(YEAR FROM
created_at)`·`TRIM(BOTH ' ' FROM name)`·`SUBSTRING(name FROM 2)`. 그 안의
하위 질의는 그대로 셉니다), `;`로 나뉜 같은 문장의 CTE 이름인 한정자 없는
이름(비인용 이름은 대소문자 없이, 인용 이름은 쓴 그대로 비교합니다. 규칙이
문장 단위라 `WITH users AS (SELECT * FROM users …)`는 본문이 읽는 실제
`users`도 내지 않습니다), `IS [NOT] DISTINCT FROM`의 피연산자. `COPY t FROM STDIN`의 관계는
`FROM`/`TO` 뒤의 데이터 자리가 아니라 `t`이고, `COPY INTO 's3://…' FROM t`는 `t`를 내보냅니다. PostgreSQL
달러 인용(`$tag$ … $tag$`)은 문자열이고, `DO` 블록과 함수 본문, `EXECUTE`가 실행하는 문자열만 안의 문장을 읽습니다.
SQL처럼 보이는데 건너뛴 인용은 `unjoined-dynamic-relations:`로 셉니다.

사실마다 `symbol: {qualifiedName, usr}`을 싣고 `usr`는 감싸는 그래프
정점 ID입니다 — `impact`/`reach`와 같은 ID라 isthmus `trace`가 핸들러
도달과 관계 사용을 잇습니다. fn·impl 메서드(`Type::method`, 트레이트 impl은
`Type::<Trait>::method`)·트레이트 기본 메서드·const/static 초기화식은 그
정점, 구조체 어트리뷰트·필드 컬럼은 구조체, 메서드 밖 연관 상수는 impl의
self 타입입니다. 감싸는 정점이 없는 사실(최상위 `table!` 호출, 모듈 트리
밖 파일)은 `symbol` 없이 내고 `missing-relation-usrs:`로 셉니다. ID는
`impact`와 같은 syn 수확에서 받아 오고(다시 유도하지 않음) 그래프 정점
집합으로 확인합니다.

비한정 이름(`query!`, `sql_query`, `table!`)은 그 파일이 sqlx/diesel에서
import할 때만 인정합니다. 파싱 실패 파일·문법이 다른 `table!`·테이블
바인딩 없는
컬럼 어트리뷰트는 조용히 넘기지 않고 `limitations`로 셉니다. 이름 기반
스캔은 추측하지 않습니다 — 정적으로 해석할 수 없는 것은 지어내지 않고
센 것입니다.

## 서버 라우트 — `routes --role server`

`rustograph routes --role server`는 axum 0.7·0.8과 actix-web 4 서버가 선언한
(method, 정규 경로 템플릿)마다 `route-decl` 사실 하나를 담은 isthmus
`bridge-facts` v1 문서(`platform: "rust"`, `target: "http"`)를 냅니다.
핸들러 `symbol.usr`가 `reach`의 정점 ID와 같아서 `isthmus trace`가 route →
핸들러 → relation-use(`schema`) → 테이블(`schemagraph facts`)로 잇습니다.

- **axum**(`dispatch: "specificity"`, matchit의 정적 > 파라미터 > catch-all):
  `Router::new().route(..)` 체인, 메서드 라우터(`get`/`post`/…/`any`/
  `on(MethodFilter)`), `nest`(axum `path_for_nested_route`와 같은 결합),
  `merge`, 지역 `let`·재대입, 라우터를 돌려주는 크레이트 함수. 경로 문법은
  해석된 axum 버전을 따릅니다 — 0.7은 `:id`/`*rest`, 0.8은 `{id}`/`{*rest}`/`{{`.
- **actix-web**(`dispatch: "registration-order"`, App마다 `order.group`,
  리소스마다 `order.index`): `#[get("/x/{id}")]` 매크로,
  `web::resource().route(web::get().to(h))`, `web::scope`, `App::route`,
  `configure`, 가드(`narrowed`), `{id:\d+}` → `paramConstraints`, `{tail}*`
  catch-all, `NormalizePath` 미들웨어의 `trailingSlash` 효과.
- 정적으로 확정하지 못한 것(리터럴이 아닌 경로, 모르는 함수가 만든 라우터,
  fallback, tower 서비스)은 dynamic 사실이나 스코프 있는
  `route-coverage:`·`framework-provided-routes:` 한계가 됩니다 — 추측한
  라우트를 만들지 않습니다.

규칙마다 근거가 된 axum·matchit·actix-web 소스 줄은
[docs/HTTP-ROUTES.md](docs/HTTP-ROUTES.md)에 있습니다. 오라클
(`experiments/routes-oracle/`)이 같은 fixture 소스를 진짜 크레이트로 컴파일해
프로세스 안에서 요청을 보내 세 fixture 모두 정밀도·재현율 100%를 확인했고,
그 기록을 `cargo test`가 오프라인으로 대조합니다. isthmus 공유 벡터는
`conformance/`에 잠금 파일과 함께 벤더링했습니다.

## 클라이언트 호출 — `routes --role client`

`rustograph routes --role client`는 코드가 만드는 HTTP 요청마다 `route-call`
사실 하나를 담은 isthmus `bridge-facts` v1 문서(`platform: "rust"`,
`target: "http"`, `roles: ["client"]`)를 냅니다. `symbol.usr`는 호출을 감싼
함수·메서드이고 `impact`의 정점 ID와 같아서 `isthmus trace`가 호출부에서 그
호출부에 기대는 클라이언트 코드로 이어 갑니다.

- **reqwest**(0.13, 0.12도 확인): `reqwest::get`·`blocking::get`,
  `Client`·`blocking::Client`의 동사 메서드, `request(Method::X, url)`,
  `Request::new`. 문자열은 `url::Url::parse`(WHATWG)로 해석합니다 — 점
  세그먼트는 지우고 `//`는 남깁니다.
- **ureq** 3(2.x는 소스 기준): 자유 함수와 `Agent` 메서드. ureq 3은
  `http::Uri`로 해석해 점 세그먼트를 남깁니다.
- **URL 조립**: 리터럴, `format!`(위치·이름·인라인 인자), `concat!`, `+`,
  상수·static·연관 상수, 지역 변수(그림자 추적, 수정되는 이름은 믿지 않음),
  `Url::parse(..)?.join(..)`(RFC 3986 병합 — `…/v2/catalog` + `tags`는
  `/v2/tags`), 모든 생성자가 같은 리터럴·상수로 채우는 구조체 필드 base.
  그 밖은 dynamic 사실(`channel: null`, 증명한 경우 마스킹한 `channelPrefix`)
  이나 센 한계입니다.
- **래퍼**: isthmus `http-wrappers` v1 파일에 선언한 함수·메서드·구조체
  리터럴 엔드포인트(`"language": "rust"`, `owner::name`이 rustograph 정점
  ID)는 선언한 동사·앵커로 호출 사실이 됩니다.
- **센 공백**: 모델링하지 않는 클라이언트(hyper client·surf·awc·isahc 등),
  클라이언트로 증명하지 못한 수신자의 요청, 클라이언트가 거부하는 상대
  URL, 선언되지 않은 래퍼 싱크, 풀리지 않는 선언은 `route-call-coverage:`·
  `ambiguous-base-join:`·`http-wrapper-undeclared:`·`http-wrapper-unresolved:`
  한계입니다.

규칙(`Url::join`은 isthmus `rfc3986` 결합, reqwest·ureq는 base URL이 없어
전체 URL 규칙)과 오라클 표는 [docs/HTTP-CLIENT.md](docs/HTTP-CLIENT.md)에 있습니다. 모의 서버
오라클(`experiments/client-oracle/`)이 fixture를 진짜 reqwest·ureq·url로
컴파일해 로컬 서버가 받은 요청을 기록합니다 — 41개 시나리오 불일치 0, 기록은
`cargo test`가 오프라인으로 대조합니다. isthmus `url-compose` 벡터의
`producer`·`producer:rustograph` 사례 48건을 모두 통과합니다.

## 순회 문서 — `reach` / `impact --format language-traversal`

isthmus [`language-traversal` v1](https://github.com/ictechgy/isthmus/blob/main/docs/LANGUAGE-TRAVERSAL.md)
문서를 냅니다. `reach`는 root가 기대는 쪽(`dependencies`), `impact`는 root에
기대는 쪽(`dependents`)입니다.

- root는 위치 인자 다음 `--roots-from`(JSON 문자열 배열 또는 bridge-facts
  문서의 `symbol.usr`, `-`는 표준 입력) 순서로, 처음 나온 자리에만 남깁니다.
  빈 id·제어 문자 id·10,000개 초과는 사용법 오류(64, 표준 출력 비움)입니다.
- 모든 root를 한 번에 훑어 정점마다 닿는 root 목록(64개까지 + `rootsTruncated`),
  가장 가까운 깊이, 최단 경로 목격(`via`)을 싣습니다. root별 BFS 오라클과
  무작위 그래프로 대조합니다.
- 근거 등급: `tentative` 간선(이름 팬아웃·`dyn`/제네릭 트레이트 impl 후보)은
  `candidate`, 나머지는 `direct`이고 정점마다 root별 하한을 싣습니다.
  미해석 호출 수가 완전하다고 말할 수 없어 `dispatch`·`unresolvedCalls`는
  싣지 않습니다.
- `--max-depth` 1~128(기본 128, `--depth 0`은 128), `--max-reached` 1~100,000.
- `project`는 `schema`와 같은 realpath, `revision`은 `--revision` 또는 수확한 작업
  트리가 깨끗할 때의 git HEAD(저장소의 git 설정을 실행하지 않고는 깨끗한지 확인할
  수 없는 작업 트리 — 서브모듈이 있는 트리, [보안: 신뢰 경계](#보안-신뢰-경계) 절 — 는 생략하고
  `revision-unverified:` limitation으로 알립니다), `graphRevision`은 그래프 JSON(root는
  project로, 스냅샷의 `revision`은 빼고)의 SHA-256입니다.
- `--graph`로 읽은 스냅샷은 저장한 뒤 HEAD가 움직였을 수 있어 git을 보지 않습니다.
  `revision`은 `--revision` 또는 스냅샷이 기록한 값입니다. `graph --out`이 `--dir` 작업
  트리가 깨끗할 때의 git HEAD를 그래프 문서의 선택 필드 `revision`으로 기록합니다(수확한
  그래프를 표준 출력으로 낼 때는 싣지 않으니 그 출력을 리디렉트한 스냅샷에는 없습니다.
  `graph --graph`는 입력의 값을 표준 출력과 `--out`의 JSON에 그대로 옮깁니다). 쓸 수
  있는 기록이 없으면 `revision`을 싣지 않고 `revision-unknown:` limitation으로
  알립니다. 같은 커밋의 스냅샷과 새 수확은 같은 `graphRevision`입니다. 스냅샷은 작업
  트리 밖이나 `.rustograph/`처럼 git이 무시하는 경로에 두세요 — 추적하지 않는 스냅샷이
  있으면 다음 실행의 트리가 바뀐 것으로 보입니다.
- 그래프 정점이 아닌 root는 `symbol` 없이 싣고 `root-not-found:` limitation을
  더한 문서를 쓴 뒤 64로 끝납니다.
- `--format agent`(두 명령 모두)는 같은 순회를 심볼당 한 줄(깊이·위치·이름·근거·소스
  미리보기)로 줄인 텍스트입니다. 가까운 순서로 20개까지 싣고 나머지와 limitation은 개수로
  적습니다. `--graph`면 줄 번호가 지금 소스와 어긋났을 수 있어 미리보기를 싣지 않습니다.

isthmus는 Rust `route-decl`과(isthmus #133부터) `route-call` 문서를 받아,
workspace `trace`가 reqwest 클라이언트를 axum·actix-web 핸들러와 잇고
`impact`로 클라이언트 코드까지 이어 갑니다.

## 개발

```bash
cargo test                      # 단위 + fixture 통합 테스트
scripts/coverage.sh             # 커버리지 게이트 90%
scripts/verify-cli-contract.sh  # 실제 바이너리 종료 코드 계약
cargo run -- rules --strict     # 자기 분석(도그푸딩)
```

## MVP의 한계

구문 분석(syn)은 매크로 확장·`dyn` 디스패치·제네릭을 꿰뚫지 못합니다 —
모든 사각지대는 `limitations`에 실측으로 잡힙니다. 매크로가 만든 아이템은
모듈의 아이템 표에도 없어서 글롭 임포트가 들인 같은 이름을 가리지 못합니다 —
`Config`를 만드는 매크로를 펼치면서 `Config`가 있는 모듈을 글롭으로 들이는
모듈 안의 `Config` 참조는 글롭의 `Config`로 해석됩니다. opt-in `semantic`
feature(`--features semantic` 빌드 후 `--semantic`)는 rust-analyzer
(`ra_ap_*`) 의미론으로 본문 수확을 보강합니다 — 메서드 호출은 수신자
타입으로 해석하고, 매크로 확장 트리를 걷고, `dyn`/제네릭 트레이트 호출은
워크스페이스 impl 후보로 펼칩니다(실제 impl은 런타임 사실이라 여전히
추정 간선). 그래프 계약은 그대로이고 정확도만 올라갑니다 — 의미 해석이
보지 못하는 본문(cfg 비활성·매크로 생성)은 syn 경로로 되돌아가고 그 수를
셉니다. 의미 해석도 해석하지 못한 메서드 호출은 아래와 같은 이름 팬아웃으로
돌아갑니다.

워크스페이스 밖에서 선언된 트레이트의 impl 메서드 — `Drop::drop`(스코프 끝),
`Iterator::next`(`for`), `Display::fmt`(포맷 매크로), `From::from`(`.into()`),
`syn` visitor의 `visit_*` — 는 호출을 언어나 외부 크레이트가 하므로 `dead`가
호출자를 보지 못합니다. 기본값에서는 그 메서드와 그것만 부르는 코드가
unreachable로 남고, 보고서가 닿는 타입에 붙은 그런 메서드 수를 셉니다.
`dead --retain-external-trait-impls`(MCP `rustograph_dead`의
`retainExternalTraitImpls`)는 타입이 닿으면 그 메서드도 닿은 것으로 보고 그
메서드가 부르는 코드까지 따라가며, 그렇게 보존한 메서드 수를 보고서에 셉니다.
타입이 `implements`로 구현하는 워크스페이스 트레이트 가운데 그 이름이거나 그
메서드를 선언한 것이 없는 impl을 외부 트레이트 impl로 봅니다. 트레이트 경로는 별칭과
재노출을 정의 위치까지 따라 해석되므로 `use t::Tr as Alias; impl Alias for S`, 크레이트
루트의 `pub use inner::Tr`을 받은 `use crate::Tr`, prelude 글롭, 다른 멤버의
`use other_member::Tr`은 모두 워크스페이스 impl입니다. 트레이트 경로가 아예 해석되지
않아도(매크로가 만든 재노출 등) 그 이름의 워크스페이스 트레이트가 그 메서드를 선언하면
워크스페이스 impl로 봅니다. 호출이 보이는(이름 팬아웃으로 닿는 경우 포함) 워크스페이스
트레이트의 미사용 impl과 아무도 닿지 않는 타입의 impl은 계속 보고됩니다. 타입이 닿는다고
트레이트가 쓰인다는 뜻은 아니므로, 그런 impl로만 닿는 코드는 그 impl이 불리지
않아도 보고되지 않습니다.

워크스페이스 밖의 호출자는 그래프에 없으므로, 보존 루트가 하나도 없는
크레이트(`fn main`·`#[no_mangle]` 진입점이 없고 `--root`도 주지 않은 lib)의
공개 아이템은 `--retain-public`(MCP: `retainPublic`)으로 공개 심볼을 루트로
삼지 않으면 전부 unreachable입니다. `dead`는 기본값에서 지금처럼 그것을
보고하고, 보고서가 그 공개 아이템 수와 크레이트 이름을 세어 워크스페이스 밖에서
쓰는 라이브러리라면 `--retain-public`을 쓰라고 알립니다. 워크스페이스 안에서만
쓰는 라이브러리라면 그 아이템은 정말 호출자가 없고, `--retain-public`은 그것을
가립니다. 루트가 있는 크레이트의 공개 아이템(예컨대 bin의 `pub` 아이템)은 세지
않습니다.

이름 팬아웃(수신자 타입을 모르는 `x.m()`)의 후보는 호출 크레이트의 의존으로
좁힙니다. 고유 메서드(`T::m`)와 트레이트 선언 메서드(`Tr::m`)는 호출 크레이트,
같은 패키지의 lib, 그 크레이트가 의존하는 크레이트(전이, 종류 전부 —
dev·build, 기본 feature가 켜지 않는 optional 의존 포함)에서만 고릅니다 — 의존하지
않는 크레이트의 타입·트레이트는 이름 붙일 수 없기 때문입니다. 트레이트 impl
메서드(`T::<Tr>::m`)는 `dyn`·제네릭 디스패치가 호출 크레이트에 의존하는
크레이트의 impl에도 닿으므로 워크스페이스 전체에서 고릅니다. 같은 이름 메서드가
전부 닿을 수 없는 호출은 간선 없이 `limitations`에 셉니다. `cargo metadata`가
resolve 그래프를 주지 않으면 좁히지 않습니다.

좁힌 뒤에도 후보가 4,096개를 넘는 호출(폭 상한)도 간선 없이 `limitations`에
셉니다. 그런 호출로만 닿는 메서드는 `dead`가 unreachable로 보고하고(그래서
`dead --format json`과 MCP `rustograph_dead` 보고서의 `limitations`에도 같은 문장이
실립니다), 그 호출자는 `query`·`impact`·`reach`에 나오지 않습니다. 상한은 실제 워크스페이스보다 훨씬
큽니다(rust-analyzer 크레이트 27개에서 가장 넓은 호출의 후보가 544개) — 같은
이름 정의가 워크스페이스 크기에 비례해 느는 입력만 묶습니다. 수확 하나가 다는 팬아웃 간선은 모두 합쳐
4,194,304개(메모리 약 1 GB)까지이고, 그 총량을 넘기는 호출도 같은 방식으로 셉니다.

구문 수확은 64 MiB를 넘는 모듈 파일(`mod` 파일·크레이트 루트)을 읽지 않습니다.
그 모듈·크레이트 정점은 남지만 그 파일이 선언한 아이템과 하위 모듈은 빠지고,
`limitations`가 그런 파일 수를 셉니다 — 그 파일에서만 쓰는 코드를 `dead`가
unreachable로 보고할 수 있습니다. `schema`는 그런 파일을 `unparsed-sources`로 세고,
`routes`·`deps`는 보지 못합니다. 그런 파일이 워크스페이스에 있으면 `--out`은 기존
출력을 교체하지 않습니다 — 새 경로나 표준 출력에 쓰세요. 상한은 실제 소스보다 훨씬
큽니다(crates.io 패키지 610개의 `.rs` 18,080개 가운데 가장 큰 파일이 2.5 MiB).

구문이 너무 깊게 중첩된 파일도 같게 다룹니다. 파서와 수확은 중첩 한 겹마다 재귀해서,
괄호·단항 연산자·`a + b + …` 항·메서드 사슬·`else if`가 수만 겹인 파일 하나가 스택을
넘겨 프로세스를 SIGABRT(종료 134)로 죽였습니다 — CLI도 MCP 서버도. 바이너리는 이제
분석을 512 MiB 스택에서 돌리고, 중첩이 분석 상한(비용 16,384 — 괄호류 한 겹이 8, 사슬을
잇는 연산자·키워드 하나가 1. 괄호 약 2,000겹, 연산자 사슬 약 16,000개)을 넘는 파일은
파싱하지 않습니다. 그런 모듈 파일 수를 `limitations`가 세고, `schema`는
`unparsed-sources`로, `routes`는 `route-coverage:`·`route-call-coverage:`로 알리며,
`--out`은 기존 출력을 교체하지 않습니다. 로컬 crates.io 레지스트리의 `.rs` 13,872개
가운데 상한에 닿는 파일은 없습니다. 바이너리 대신 라이브러리를 직접 부르는 프로그램은
상한만 적용받고 깊은 스택은 받지 못합니다 — 비슷한 크기의 스택을 가진 스레드에서
수확하세요.

`--graph`로 주는 스냅샷은 512 MiB 이하의 정규 파일이어야 하고(FIFO·장치는 끝없이 읽는
대신 거부합니다), `--wrappers`는 64 MiB까지 읽습니다. 스냅샷에 없는 정점을 가리키는
간선·보존 루트는 버리고 그 수를 `limitations`에 싣습니다. 아이템 위치 매크로 호출
(`impl_op!(u8);`, `thread_local! { .. }`)은 펼치지 않으므로 그 호출이 만드는 아이템과
호출은 그래프에 없고, `limitations`가 호출 수를 셉니다.

수확은 워크스페이스 멤버의 lib·bin 타깃만 돕니다 — `cdylib`·`staticlib`·`rlib` 같은 `[lib] crate-type`과
proc-macro lib도 lib으로 셉니다. 예제·통합 테스트·벤치 타깃은 수확하지 않아 그 타깃에서만 쓰는 아이템은
`--tests`를 줘도(lib·bin 안의 `#[test]` 함수만 루트로 삼습니다) unreachable이고, 그 타깃 자신의 모듈은
`cycles`·`rules`가 검사하지 않습니다. `limitations`가 그런 타깃 수를 셉니다.

구문 그래프의 규칙 몇 가지입니다. struct·enum·union은 필드가 가리키는 워크스페이스 타입과 제네릭 bound·기본값·
`where` 절이 가리키는 워크스페이스 아이템마다, 타입 별칭은 우변·제네릭 bound와 기본값·`where` 절이 가리키는
워크스페이스 아이템마다 `references` 간선을 가집니다 — `type A = B;`는 `B`의 다른 이름이라 `A { .. }`·`A::V(..)`·
`x: A`는 `B`를 쓰고, `type Result<T, E = Error> = ..`는 `Error`를, `struct D<const N: usize = DEF>`는 `DEF`를 쓰며,
의존 크레이트를 별칭이나 struct·enum·union bound에서만 쓰는 크레이트도 그 의존을 씁니다. 필드·별칭·제네릭·시그니처 타입의 경로는
rustc처럼 자리대로 풉니다 — 타입 자리는 타입 이름공간이 먼저, 표현식 자리(배열 길이 `[u8; N]`, 중괄호 인자
`Buf<{ N }>`, const 매개변수 기본값)는 값 이름공간이 먼저고, 맨 제네릭 인자(`Buf<SIZE>`)는 타입 이름공간 다음 값
이름공간입니다. 표현식 자리 경로가 값으로 풀리지 않는데 앞부분이 타입 아이템이면(연관 상수 `[u8; S::K]`, 배리언트
캐스트 `[u8; E::B as usize]`, const 연관 함수 `[u8; S::len()]`, `<S as Tr>::K`) 본문의 타입 상대 경로처럼 그 타입을
가리킵니다. 연관 아이템 자신은 간선을 받지 않고(`S::len`은 잇지 않습니다), 다른 이름공간으로 넘어간 해석으로만
풀리는 앞부분(`use std::f64;` 옆 `fn f64`의 `f64::DIGITS`)과 모듈 앞부분(매크로가 `m` 안에 만든 상수의 `m::G` —
본문의 호출이 아닌 경로라면 잇습니다)도 잇지 않습니다. trait(supertrait·연관 타입 bound 포함)·fn·메서드·impl의 제네릭
bound·기본값·`where` 절, impl이 연관 타입에 준 타입, enum 판별값(`A = wire::PING`)도 같은 방식으로 수확합니다. impl
머리의 제네릭 인자(`impl Tr<Local> for S`의 `Local`), 기본값 없는 트레이트 상수의 타입, 본문 없는 트레이트 메서드의
시그니처는 읽지 않아, 거기서만 이름 붙은 아이템은 여전히 dead에 나옵니다. 타입 제네릭 매개변수와 `Self`는 뺍니다. 제네릭
매개변수 자신의 `#[cfg]`는 필드의 것처럼 그 bound·기본값 간선의 조건에 더합니다. bound·기본값·`where` 절에서 선언 모듈에
묶이지 않은 이름은 크레이트 루트의 같은 이름 아이템으로 넘어가지 않습니다 — 하위 모듈의 `I: Iterator`·`F: FnMut() ->
Result<u8, io::Error>`는 prelude의 `Iterator`·`Result`이지 크레이트 루트의 `trait Iterator`·`type Result<T>`가 아닙니다
(필드·별칭 우변·시그니처 경로는 아직 넘어갑니다). bound의 앞 `::`는 판을 따릅니다 — 2015 판 크레이트의 `T: ::Tr`은
크레이트 루트 경로라 루트에서 찾고, 2018 판 이후의 `T: ::dep::Tr`은 외부 크레이트만 가리키며 옆의 같은 이름 `mod dep`이
아닙니다. const 제네릭 매개변수는 같은 이름의 모듈 아이템을 가립니다 — 표현식
자리의 `N`은 그 매개변수이고, 맨 인자 `Buf<N>`은 그 이름의 타입이 보이지 않으면 그 매개변수입니다. 두 데이터 타입(별칭도
하나로 칩니다) 사이의 이 간선을 `cycles`가 세는지는 레벨마다 묻는 질문에 따라 다르고, `dead`·`rules`는 늘 씁니다.
`deps`는 타깃·feature·프로필과 무관하게 어느 빌드에서도 거짓인 조건(`#[cfg(any())]`·`#[cfg(false)]`·
`#[cfg(not(all()))]`, 그런 모듈 안) 아래의 사용을 쓰지 않습니다 — rustc가 컴파일하지 않는 코드입니다. 타깃·feature 조건은
평가하지 않아, `#[cfg(windows)]`·`#[cfg(feature = "x")]`·`#[cfg(any(feature = "x", any()))]` 아래에서만 이름 붙인 의존은
쓰인 것으로 셉니다. `cfg_attr`가 붙이는 `cfg`(`#[cfg_attr(all(), cfg(any()))]`)도 평가하지 않아 쓰인 것으로 셉니다 — 둘 다
쓰인 쪽으로 기웁니다.

- 심볼 레벨은 어느 코드가 재귀하는지 — 어느 호출·사용이 자기에게 되돌아오는지 — 를 묻습니다. 서로를 필드로
  담는 재귀 데이터 정의(`enum Expr { Block(Box<Stmt>) }`와 `struct Stmt { e: Expr }`, 또는 `type Link =
  Option<Box<Node>>;`와 `struct Node { next: Link }`)는 끊을 재귀가 아니라 한 타입 묶음이라, 직접 재귀를 세지
  않는 것처럼 두 데이터 타입 사이의 간선을 빼고 봅니다. 그런 타입을 훑는 코드가
  재귀하면(`walk_expr`가 `walk_stmt`를 부르고 되돌아오면) 호출 간선이라 여전히 심볼 레벨 순환입니다.
- type·module 레벨은 그 단위들을 계층으로 나눌 수 있는지 — 하나를 다른 하나 없이 빌드하고 읽고 옮길 수 있는지
  — 를 묻습니다. 그 레벨에서 함수·메서드는 자기 모듈·타입으로 접히고, 필드는 한 타입이 다른 타입에 가질 수 있는
  가장 직접적인 의존입니다 — `Expr`도 `Stmt`도 서로 없이는 존재하지 않습니다. 그래서 `cycles --level type`은 그
  쌍을, 두 타입이 다른 모듈에 살면 `--level module`은 그 모듈들을 순환으로 보고합니다. 그 레벨에서 간선을 빼면
  계층이나 크레이트로 나눌 때 반드시 풀어야 할 결합이 가려집니다. 서로를 가리키는 별칭과 타입(위의 `Link`와
  `Node`)도 그런 쌍입니다. 그 레벨에서 상수·매크로는 자기 모듈로 접히므로, 모듈 상수를 가리키는 별칭이나
  struct(크레이트 루트의 `type Arr = [AE; LEN];`)는 그 모듈의 코드가 그것을 쓰면 그 모듈과 순환을 이룹니다. bound도
  그런 의존입니다 — `struct Node<V: Visitor>`와, 기본 메서드가 `&Node<Self>`를 받는 `Visitor`는 type 레벨 순환이고 둘이
  다른 모듈이면 module 레벨 순환입니다. 이 경우 심볼 레벨에서는 순환이 아닙니다 — 되돌아오는 간선은 기본 메서드에서
  나가고 트레이트는 그 메서드를 `contains`할 뿐입니다. 다만 const 매개변수의 기본값은 그 상수의 심볼 레벨 사용입니다 —
  `struct Holder<const N: usize = DEF>`, `const DEF: usize = make();`, 본문이 `Holder`를 이름 붙이는 `const fn make`는
  사용이 되돌아와 `cycles --level symbol`이 `DEF -> Holder -> make`를 보고합니다. 트레이트 선언이 이름 붙이는
  것(supertrait, 제네릭 bound, 연관 타입의 bound와 기본값)은 실행되는 코드의 사용이 아니라 심볼 레벨에서는 뺍니다 —
  `trait Node: AsRef<Tree<Self>>`와 `struct Tree<N: Node>`는 심볼 레벨 순환이 아닙니다. 그 간선은 심볼 레벨 문서에서
  `declaration: true`를 답니다. 트레이트 연관 상수의 초기식은 코드라 그 간선은 그대로 셉니다.

impl 본문·시그니처의 `Self`는 impl self 타입이고, `<T as Tr>::m()`은 `T`의 impl 메서드를, `<T>::m()`과
값으로 넘긴 연관 함수(`.map(T::new)`)는 `T`의 같은 이름 메서드를 가리킵니다. 타입 경로를 거친 호출(`T::new()`, 튜플
배리언트 `E::V(1)`, derive가 만든 `T::default()`)은 호출이 아닌 경로(`E::W`, `.map(T::new)`)처럼 타입 자체로도
`references` 간선을 둡니다 — rustc는 그 경로를 타입의 사용으로 보니 그렇게만 쓰는 struct·enum은 unreachable이 아닙니다.
앞부분은 타입 아이템(struct·enum·union·trait·타입 별칭)일 때만 잇습니다 — 타입 이름공간에 묶인 것이 없으면 해석이 다른
이름공간으로 넘어가는데, `use std::process;` 옆의 로컬 `fn process`는 `process::exit()`가 가리키는 것이 아니고 `fn u32`도
`u32::MAX`가 아닙니다. 앞부분이 모듈이면 호출(`m::generated()`)이든 호출이 아닌 경로(`let f = m::gen;`)든 모듈 안 타입의
같은 이름 메서드 후보가 없고 호출은 타입 간선도 없으며, 파일이 없는 `mod gone;`은 대상이 되지 않습니다. 그런 경로는
미해석으로 셉니다. 앞부분이 타입인 경로는 같은 이름의 워크스페이스 메서드가 있는데 그 타입 아래에서 잇지 못하면(트레이트
기본 메서드를 타입으로 부른 `S::d()`, 타입 별칭을 거친 `A::new()`) 미해석으로 세고, 메서드를 이었거나 그 이름의
워크스페이스 메서드가 없으면(배리언트 `E::V(1)`, derive가 만든 `T::default()`) 세지 않습니다. 타입 자리(`-> u8`, `x: u8`,
`<u64>::max`)는 타입 이름공간에 묶인 것이 없으면 여전히 같은 이름의 로컬 `fn`으로 넘어갑니다 — const 제네릭 인자와 배열
길이(`[u8; N]`, `Buf<N>`)가 타입 경로로 파싱되면서 상수를 가리키므로, 트리가 값 아이템 가운데 어느 것이 함수인지 적기
전에는 그 폴백을 남깁니다. `extern crate x as y;`는 `y`를 묶고(크레이트 루트에 적으면 크레이트 전체에서), 선언 자체가
`x`의 사용이라 `deps`는 `#[macro_use] extern crate x;`를 쓰인 의존으로 봅니다. `#[macro_use]`가 들인 맨 매크로 이름은
워크스페이스 멤버의 매크로로 잇지 않습니다. `macro_rules!` 정의 본문의 두 세그먼트 이상 경로(`$crate::m::f`.
`Made::build`는 그 타입과 같은 이름의 메서드), 매크로를 정의한 모듈에서 풀리는 호출·구조체 리터럴·매크로 호출의 한
세그먼트 이름(`helper()`·`Lit { .. }`·`other!()`), 이름 팬아웃으로 고른 메서드 호출(`.kick()`)의 대상과(워크스페이스
아이템과 이름이 같지만 거기서 풀리지 않는 이름은 `limitations`에 셉니다), 표현식
목록이 아닌 매크로 인자(`json!({..})`) 안에서 지역 묶음이 아닌 아이템으로 해석되는 이름은 추정
(tentative) 간선이 되어 도달성에만 쓰입니다. 속성·derive 인자·매크로 호출의 경로는 rustc처럼 매크로 이름공간에서
해석합니다 — `mylib`이 trait `Hello`도 내보내도 `#[derive(mylib::Hello)]`는 `#[proc_macro_derive(Hello)]` 함수를
가리킵니다. 같은 경로를 이름공간 없이 해석한 결과가 그 모듈에서 보이는 다른 정점(그 trait, 들인 `info!` 매크로
옆의 로컬 `fn info` — 워크스페이스 매크로든 `use log::info`처럼 그래프 밖 매크로든)이면 그 정점에도 추정 간선을 둡니다 — 자리를 모르는 해석의 대상이고 대개 이름공간을
나누기 전에 경로가 가리키던 곳이며, 구문 분석이 보지 못하는 derive 펼침은 대개 같은 이름의 trait을 구현합니다. 이 추정 간선은 `dead`에서 그 아이템을 살려 두고
`cycles`·`rules`에는 들어가지 않습니다. 함수 안 아이템(중첩 `fn`, 지역 `impl`·`macro_rules!`)은
정점이 없고 그 간선은 바깥 본문이 소유합니다. `const _: () = { .. };` 블록 안도 같아서, 거기 중첩한 아이템(`fn`·`struct`·
`impl`)이 쓰는 것은 그 보존 루트로 닿습니다 — rustc는 중첩 아이템을 별개로 보고 미사용으로 경고할 수 있습니다. 상수
초기식이 부르는 중첩 `const fn`은 rustc도 쓰인 것으로 보므로 간선을 상수에 두고, 중첩 아이템을 품은 `const _` 루트 수를
`limitations`가 셉니다. self 타입이 워크스페이스 정점이 아닌 impl(`impl Tr for
String`, blanket `impl<T: Tr> Ext for T`, `impl Tr for &Local`)은 메서드 정점이 없어, 본문의 확정 간선을
impl이 선언된 모듈이 소유합니다 — 의존이 실제로 나가는 곳이라 `rules`·`cycles`가 그 모듈의 의존으로 봅니다.
구현한 워크스페이스 트레이트가 그 메서드를 선언했으면 선언 메서드도 본문이 부르는 곳으로 가는 추정
(tentative) 간선(이름 팬아웃처럼 도달성에만 쓰입니다)과 트레이트로 가는 `references` 간선을 가져, 그 메서드를
부르는 곳에서 본문이 닿습니다. 트레이트가 선언한 메서드는 impl이 재정의하지 않은 기본 메서드까지(`impl T1 for u8 {}`
옆의 `1u8.t1()`) 모두 그 `references` 간선을 갖습니다 — rustc는 아이템 하나가 쓰이면 그 트레이트를 쓰인 것으로
봅니다. 재정의가 자기 `#[cfg]`를 달면 그 조건이 거짓인 빌드에서 기본 구현이 쓰이므로 기본 메서드의 간선도 남습니다.
트레이트 경로가 `#[cfg]`로 갈린 임포트를 지나면 `implements` 간선처럼 대안 트레이트마다 그 임포트의 조건을 달고
그렇게 합니다. 모듈은 `--retain-public`일 때만(`pub mod`) 보존 루트라 그때는 모듈이 소유한
간선도 `dead`를 넓힙니다. `limitations`가 그런 impl 블록 수를 셉니다. impl이 메서드 밖에 선언한 것(연관 타입·연관
상수·헤더 bound)은 self 타입이 소유합니다. 그 타입이 다른 크레이트에 있으면(`impl Has for model::S`) 확정 간선은 impl이
선언된 모듈이 소유해 `deps`가 그것을 적은 크레이트의 의존으로 보고, 타입에는 추정 간선만 둡니다. 타입이 이렇게 소유한
간선은 impl이 놓인 모듈의 `#[cfg]`도 답니다 — `#[cfg(any())] mod off` 안의 impl은 사용 증거가 아닙니다. 타입 매개변수로
부른 정적 호출(`T::make()`·`T::Item::make()`·`<T as Codec>::make()`, 값으로 넘긴 `.map(T::make)`)과 트레이트 기본
메서드의 `Self::make()`는 이름 팬아웃처럼 같은 상한 아래 추정 간선으로 잇습니다. 타입 매개변수로 고유 메서드를 부를 수
없으므로 후보는 트레이트 메서드뿐이고, bound가 그 메서드를 선언한 워크스페이스 트레이트면 그 트레이트의 선언과 구현만
후보입니다. 보존 루트에는 `fn main`과 `#[no_mangle]`·
`#[unsafe(no_mangle)]`·`#[export_name]` 함수·impl 메서드, `#[used]`·`#[no_mangle]`·`#[global_allocator]`
static, `#[proc_macro*]` 진입점, 이름 없는 상수(`const _` — 컴파일러가 늘 평가하고 rustc는 그 초기식이 쓰는 것을
경고하지 않습니다. 테스트 빌드에만 있는 것은 `--tests`일 때만)가 들어갑니다. 이름 없는 상수 루트만 있는 lib은 여전히
루트 없는 크레이트로 셉니다.

## 보안: 신뢰 경계

rustograph는 소스를 syn으로 파싱하지만 Rust 툴체인도 실행합니다. 워크스페이스
수확(`--graph`로 저장 그래프를 읽지 않는 모든 분석)은 `cargo metadata`를
실행합니다. `--graph`를 써도 `--target`이면 `rustc --print cfg`를 실행하고(rustc가
모르는 타깃은 오류라 종료 2로 끝나고, rustc를 못 쓰면 이름으로 추정하고 `limitations`에 적습니다),
MCP `rustograph_deps` 도구는 첫 호출 때 `--dir` 워크스페이스를 대상으로
`cargo metadata`를 실행합니다. `--semantic` 캐시 키를 만들 때는 `rustc -vV`를
실행합니다. 이 명령들은 현재 디렉터리에서 돌고, Cargo는 그 디렉터리와 부모의
`.cargo/config.toml`을, rustup 프록시는 같은 방식으로 `rust-toolchain.toml`(또는
`rust-toolchain`) 파일을 찾습니다. rustograph는 체크아웃 안에서 실행해도 그
체크아웃이 이 명령들이 실행할 프로그램을 고르지 못하게 합니다. 다만 그 프로그램
안에서 체크아웃의 코드가 `[env]`로 실행되는 것은 막지 못하므로(아래), 체크아웃
안에서는 신뢰하는 체크아웃만 분석하세요.

- `cargo`·`rustc`·`rustup`은 `PATH`의 절대 경로 항목(`PATH`가 없으면
  `/bin:/usr/bin`)에서만 찾아 그 절대 경로로 실행합니다. 빈 항목과 `.`·`bin` 같은
  상대 항목은 현재 디렉터리 기준으로 풀리므로 건너뜁니다.
- 모든 툴체인 명령에 `RUSTC_WRAPPER`·`RUSTC_WORKSPACE_WRAPPER`를 빈 값으로 줘
  `build.rustc-wrapper`·`build.rustc-workspace-wrapper`를 끄고, `build.rustc`보다
  앞서는 `RUSTC`를 줍니다. 줄 `rustc`가 없으면 `cargo`를 실행하지 않습니다.
- 툴체인은 실행마다 한 번, 체크아웃 밖에서 정합니다. `RUSTC`는 `PATH`에서 찾은
  `rustc`이고, 그것이 rustup 프록시면 `rustup which rustc`가 알려 준 경로입니다.
  `PATH`의 `cargo`나 `rustc`가 rustup 프록시면 `rustup show active-toolchain`이
  알려 준 툴체인을 `RUSTUP_TOOLCHAIN`으로도 줍니다. rustup에는 임시 디렉터리
  아래 새 빈 디렉터리에서 묻기 때문에 `rust-toolchain` 파일을 읽지 않습니다.
  직접 설정한 `RUSTUP_TOOLCHAIN`·`RUSTC`는 그대로 씁니다. 프로젝트 툴체인으로
  분석하려면 `RUSTUP_TOOLCHAIN=<channel>`을 주세요.
- 그 때문에 현재 디렉터리나 부모의 `rust-toolchain` 파일을 쓰지 않았으면 문서에
  `toolchain-file-ignored:` limitation이 붙습니다. 그 대신 `cargo metadata`가
  실패하면(그 파일의 툴체인이어야 읽히는 매니페스트 — nightly 전용 `cargo-features`
  등) 오류 끝에 그 파일을 쓰지 않았다는 사실과 실행한 툴체인을 알립니다. 그
  파일의 툴체인으로 분석하려면 `RUSTUP_TOOLCHAIN=<channel>`을 주세요. 임시 디렉터리
  자체가 그런 파일 아래에 있거나 rustup이 툴체인을 알려 주지 못하면,
  `RUSTUP_TOOLCHAIN`과 `RUSTC`를 직접 주라는 오류로 분석이 실패합니다.

현재 디렉터리는 바꾸지 않으므로 체크아웃의 나머지 Cargo 설정(source
replacement, `[patch]`, 레지스트리)은 `cargo build`처럼 그대로 적용됩니다.
rustograph가 덮지 않는 두 설정도 마찬가지입니다.

- 체크아웃의 `[env]` 표는 `cargo metadata`가 호스트·타깃 정보를 얻으려고 실행하는
  `rustc`의 환경 변수를 여전히 정하고, `force = true`면 사용자가 준 값도 덮습니다.
  그것만으로 체크아웃의 코드를 실행할 수 있습니다. Linux의 `LD_PRELOAD`나 macOS의
  `DYLD_INSERT_LIBRARIES`로 체크아웃 안의 라이브러리를 그 `rustc`에 실을 수 있습니다.
  rustograph는 `[env]`를 덮지 않으므로 현재 디렉터리가 체크아웃이나 그 하위
  디렉터리이면 늘 적용됩니다. 그래서 신뢰하지 않는 코드를 체크아웃 안에서 분석하는
  것은 안전하지 않습니다. 그런 체크아웃은 아래처럼 체크아웃 밖에서 분석하세요.
- Cargo가 인증이 필요한 레지스트리에 쓰는 자격 증명 공급자
  (`registry.global-credential-providers`, `registries.<name>.credential-provider`)는
  덮지 않습니다. 덮으면 사설 레지스트리에 쓰는 사용자 자신의 공급자도 꺼지기
  때문입니다.

`--semantic`은 분석 대상 코드를 실행합니다. rust-analyzer가 분석 대상
워크스페이스 루트에서 `cargo check`를 실행해, 그 워크스페이스의 Cargo 설정
아래에서 빌드 스크립트(`build.rs`)를 빌드·실행하고, 매크로를 펼치려고 proc
매크로를 실행합니다. rustograph를 어느 디렉터리에서 실행하든 같습니다. 위의
보호는 rust-analyzer가 띄우는 `cargo`·`rustc`에는 적용되지 않습니다.
`--semantic`은 직접 빌드해도 되는 코드에만 쓰세요.

신뢰할 수 없는 저장소나 포크 PR은 비밀이 없는 격리 러너나 샌드박스에서
`--semantic` 없이, 체크아웃 밖(체크아웃 자신도 그 하위 디렉터리도 아닌 곳 —
그 안에서는 체크아웃의 `[env]`가 적용됩니다)의 작업 디렉터리에서 `--dir`로
체크아웃을 넘겨 분석하세요. 그러면 rustograph가 실행하는 툴체인 명령에 체크아웃의
`.cargo/config.toml`(`[env]` 포함)과 `rust-toolchain.toml`이 전혀 적용되지 않습니다.
작업 디렉터리와 그 부모, Cargo 홈의 설정은 여전히 적용됩니다. `cargo metadata`는
어디서 실행하든 체크아웃의 의존성을 해석합니다.
체크아웃에 `Cargo.lock`을 쓸 수 있고, 그 쓰기가 실패하면 분석도 실패합니다.
체크아웃의 매니페스트에 적힌 레지스트리·git 의존을 네트워크로 가져올 수도
있으니, 필요하면 샌드박스의 네트워크 접근을 제한하세요. rustograph가 이
명령들을 직접 격리하지는 않습니다.

`--revision`·`--graph` 없는 `reach`·`impact --format language-traversal`과, 수확한
그래프를 JSON으로 저장하는 `graph --out`은 소스 revision을 읽으려고만 `--dir`
디렉터리에서 `git`도 실행합니다(`git config`, `git ls-files`, `git status`,
`git rev-parse`). 이 호출은 분석 대상 체크아웃이 `PATH`로든 git 설정으로든 실행할
프로그램을 고르지 못하게 합니다.

- `PATH`의 절대 경로 항목(`PATH`가 없으면 `/bin:/usr/bin`)에서 처음 찾은 `git`을
  그 절대 경로로 실행합니다. 빈 항목과 `.`·`bin` 같은 상대 항목은 건너뜁니다.
  git은 `--dir` 디렉터리에서 시작하므로 그런 항목이 분석 대상 체크아웃 안으로
  풀려 체크아웃에 든 `git`을 실행할 수 있습니다. 절대 경로 항목에 `git`이
  없으면 git이 없을 때처럼 `revision`을 싣지 않습니다.
- 호출 바로 앞에서 git이 보는 filter 드라이버를 모읍니다
  (`git config -z --includes --name-only --list` — 저장소·사용자·시스템 설정을
  모두 봅니다). 드라이버마다 `clean`·`smudge`·`process`를 빈 명령으로,
  `required`를 `false`로 덮어 git이 하나도 실행하지 않게 합니다.
  `.gitattributes`와 `.git/info/attributes` 어느 쪽에서 건 드라이버든 같습니다.
- `core.fsmonitor`, untracked cache, `log.showSignature`, 선택 잠금
  (`GIT_OPTIONAL_LOCKS=0`)을 꺼서 fsmonitor 훅이 돌지 않고 index를 다시 쓰지
  않습니다(다시 쓰면 `post-index-change` 훅이 돕니다).
- 서브모듈 안에서는 git을 띄우지 않습니다. index에 서브모듈이 있으면 `git status`를
  아예 실행하지 않습니다(없으면 `--ignore-submodules=all`).
- 이름에 `=`·제어 문자·깨진 UTF-8이 든 드라이버가 있으면 다른 git 명령을 실행하지
  않습니다. git의 `-c`는 첫 `=`에서 나누므로 그런 드라이버는 덮을 수 없습니다.

그래서 `revision`(과 `graph --out`이 기록하는 revision)이 달라집니다. filter가
정규화하던 파일(git-lfs 등)은 원문으로 비교하므로, git의 stat 캐시가 낡으면 바뀐
파일로 보여 확인하지 못한 깨끗한 `HEAD`를 주장하지 않고 `revision`을 싣지 않습니다.
신뢰하는 checkout이면 먼저 `git status`로 git의 stat 캐시를 새로 고치세요. 서브모듈이
있는 작업 트리나 덮을 수 없는 드라이버 이름이 있는 설정은 `revision`을 자동으로 싣지
않고 `revision-unverified:` limitation으로 알립니다(`graph --out`도 기록하지 않습니다).
분석한 revision은 `--revision`으로 직접 줄 수 있습니다.
나머지 git 설정과, 설정한 그대로의 `PATH` 절대 경로 항목(체크아웃 안을 가리키는
항목이라도)은 평소대로 적용됩니다.

## 0.7.0 호환성 노트

v0.6.0 뒤 `main`의 변경은 공개 Rust 구조체(`harvest::BodyItem`, `harvest::ImplBlock`,
`modtree::Module`, `modtree::Import`)에 필드를 더하고 경로를 rustc에 더 가깝게 해석하므로
(경로 접두사 이름공간, 재노출, 글롭 가시성) 0.7.0으로 나갑니다. CLI 플래그, 그래프 문서 v1,
순회 문서 v1은 호환됩니다 — [0.7 이행 안내](docs/MIGRATING-0.7.md).

## 라이선스

MIT — [LICENSE](LICENSE).
