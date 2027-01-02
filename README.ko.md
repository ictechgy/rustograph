# rustograph

<img src="icon.png" alt="rustograph의 새 마스코트" width="112" height="112" align="right">

**Rust 코드를 고치기 전에, 그 변경이 어디까지 닿는지 코딩 에이전트가 읽기 좋은 짧은 출력으로 보여 줍니다.**

[English](README.md) (정본)

rustograph는 Cargo 워크스페이스를 읽어 크레이트·모듈·타입·함수의 의존성 그래프 하나를 만듭니다. 변경 영향, 미사용 코드, 순환, 레이어 규칙은 모두 이 그래프에 던지는 질의입니다. 소스를 바로 읽으므로 워크스페이스를 미리 빌드할 필요가 없습니다.

## 30초 빠른 시작

```bash
brew install ictechgy/tap/rustograph      # macOS·Linux. Rust 툴체인도 필요합니다

cargo new --lib shop && cd shop
cat > src/lib.rs <<'RUST'
pub fn price() -> u32 { 10 }
pub fn total() -> u32 { price() * 2 }
pub fn receipt() -> String { format!("{}", total()) }
RUST
rustograph impact --format agent shop::price
```

`price`에 의존하는 심볼이 한 줄에 하나씩 나옵니다. `d1`은 직접 쓰는 곳이고 `d2`는 한 단계 더 떨어진 곳입니다.

```text
[IMPACT] price (src/lib.rs:1) | reached:2 | depth:2
  d1 src/lib.rs:2 total [direct] | pub fn total() -> u32 { price() * 2 }
  d2 src/lib.rs:3 receipt [direct] | pub fn receipt() -> String { format!("{}", total()) }
unknown: 1 repo-wide limitation(s) (see --format language-traversal)
```

내 워크스페이스에서는 `rustograph search 이름`으로 정확한 ID를 찾아 `impact`에 넘기세요. `unknown:` 줄은 분석이 보지 못한 것이 몇 가지인지 알려 줍니다.

## `grep`·LSP를 쓸 때와 `rustograph`를 쓸 때

| 할 일 | 알맞은 도구 | 이유 |
| --- | --- | --- |
| 텍스트·주석·문자열, 이름이 유일한 심볼 찾기 | **`grep`** | 바로 답이 나오고 따로 설치할 것이 없습니다 |
| 정의로 이동, 직접 참조 목록, 이름 바꾸기 | **LSP(rust-analyzer)** | 타입을 해석합니다. rustograph는 기본적으로 `x.m()`을 메서드 이름으로 맞추므로 이 일에서는 덜 정확합니다 |
| 몇 단계를 거치든 변경이 닿는 모든 곳 | **`rustograph impact`** | 명령 하나로 그래프 전체를 따라가고, 불확실한 단계는 `candidate`로 표시합니다 |
| 패치가 고치거나 지운 코드의 호출자 | **`rustograph change-impact`** | 변경 전과 후의 그래프를 따로 만들어 봅니다 |
| CI에서 미사용 코드·순환·레이어 규칙 검사 | **`rustograph dead` / `cycles` / `rules`** | 그래프 전체가 있어야 하는 검사이고, `--strict`로 빌드를 실패시킬 수 있습니다 |
| 경계 너머의 웹·모바일 클라이언트나 DB 테이블 | **[`isthmus`](https://github.com/ictechgy/isthmus)** | 문자열로만 이어져 있어 Rust 전용 도구로는 따라갈 수 없습니다 |

rustograph는 그래프에서 확인한 사실만 알려 주고 "지워도 된다"고 말하지 않습니다. 매크로, `dyn` 디스패치, 제네릭에는 보이지 않는 부분이 있으니 결과대로 코드를 고치기 전에 [알려진 한계](#알려진-한계)를 읽으세요.

## `isthmus`의 Rust 엔진

[isthmus](https://github.com/ictechgy/isthmus)는 여덟 언어 엔진을 한데 묶는 정문이고, rustograph는 그중 **Rust 엔진**입니다. Rust 안의 질문이라면 rustograph만으로 충분합니다. 변경이 다른 언어나 데이터베이스로 넘어간다면 isthmus에서 시작하세요.

```bash
npx isthmus-cli try ./server ./web     # 클라이언트 호출이 모두 서버 라우트와 맞는지 확인합니다
```

`PATH`에 rustograph가 있으면 isthmus가 `Cargo.toml`이 있는 디렉터리에 알아서 실행합니다. axum·actix-web 라우트, reqwest·ureq 호출, SQL·sqlx·diesel·SeaORM의 테이블 사용을 읽습니다. 반대편 언어의 엔진도 설치해야 합니다. npm 패키지 이름은 `isthmus-cli`이고, `npx isthmus`는 관련 없는 다른 패키지를 실행합니다.

<details>
<summary>같은 계열의 다른 엔진</summary>

[cartograph](https://github.com/ictechgy/cartograph)(Swift/iOS) ·
[kartograph](https://github.com/ictechgy/kartograph)(Kotlin/Java) ·
[dartograph](https://github.com/ictechgy/dartograph)(Dart/Flutter) ·
[gartograph](https://github.com/ictechgy/gartograph)(Go) ·
[pythograph](https://github.com/ictechgy/pythograph)(Python) ·
[tsograph](https://github.com/ictechgy/tsograph)(TypeScript/JavaScript) ·
[schemagraph](https://github.com/ictechgy/schemagraph)(SQL/데이터베이스)

</details>

## 설치

| 방법 | 명령 |
| --- | --- |
| Homebrew, 미리 빌드된 바이너리(macOS·Linux) | `brew install ictechgy/tap/rustograph` |
| Cargo, 소스에서 빌드(Rust 1.96 이상) | `cargo install --locked --git https://github.com/ictechgy/rustograph --tag v0.10.0 rustograph` |
| 릴리스 압축 파일(macOS·Linux·Windows) | [**v0.10.0** 내려받기](https://github.com/ictechgy/rustograph/releases/tag/v0.10.0) |

rustograph는 워크스페이스를 읽을 때 `cargo`와 `rustc`를 실행하므로 둘 다 `PATH`에 있어야 합니다. Cargo 명령은 해당 태그에 커밋된 의존성 잠금 파일을 그대로 씁니다. Homebrew tap은 따로 갱신되니 설치한 뒤 `rustograph --version`으로 버전을 확인하세요.

<details>
<summary>저장소를 받아 빌드하기, 타입 해석 분석(<code>--semantic</code>) 추가하기</summary>

```bash
git clone https://github.com/ictechgy/rustograph.git
cd rustograph
cargo build --release                        # target/release/rustograph
cargo build --release --features semantic    # --semantic 추가(rust-analyzer 크레이트가 들어가 빌드가 훨씬 큽니다)
```

이렇게 빌드하면 `rustograph graph --level symbol --semantic`이 메서드 호출을 수신자 타입으로 해석하고 매크로를 펼친 코드까지 읽습니다. **`--semantic`은 분석하는 워크스페이스의 빌드 스크립트와 proc 매크로를 실행합니다.** 신뢰하지 않는 코드에 쓰기 전에 [보안: 신뢰 경계](#보안-신뢰-경계)를 읽으세요.

</details>

## 명령

워크스페이스 루트에서 실행하거나 `--dir 경로`를 붙이세요.

| 알고 싶은 것 | 명령 |
| --- | --- |
| 이 심볼의 정확한 ID | `rustograph search entry` |
| 이것을 고치면 영향받는 곳 | `rustograph impact --format agent mycrate::Type` |
| 이것이 의존하는 곳 | `rustograph reach --format agent mycrate::api::list_users` |
| 이 심볼 주변의 양방향 관계 | `rustograph query mycrate::module::f --depth 2` |
| A에서 B로 가는 경로 | `rustograph paths mycrate::a mycrate::b` |
| 이 패치가 영향을 주는 곳 | `rustograph change-impact --base main --head HEAD` |
| 미사용 코드, 그리고 아직 살아 있는 이유 | `rustograph dead` · `rustograph dead --explain mycrate::f` |
| 의존성 순환 | `rustograph cycles --level module --strict` |
| 레이어 규칙 위반 | `rustograph rules --strict` |
| 쓰지 않거나 버전이 겹친 의존성 | `rustograph deps --strict` |
| 그래프 자체 | `rustograph graph --level type --format mermaid` |

<details>
<summary>명령별 예시 더 보기</summary>

```bash
# 그래프: 결정적 JSON, 기본은 모듈 레벨
rustograph graph --level crate --deps            # 패키지와 외부 크레이트
rustograph graph --level symbol                  # call / references / implements / signature
rustograph graph --out .rustograph/graph.json    # 저장한 뒤 다시 쓰기:
rustograph cycles --graph .rustograph/graph.json --strict
rustograph graph --focus mycrate::sub            # 서브트리만 남김. 버린 것은 limitations에 셉니다
rustograph graph --target x86_64-pc-windows-msvc # 그 타깃으로 cfg 평가

# 순환: 추정 간선은 빼고 그 수를 셉니다
rustograph cycles --level symbol --strict
rustograph cycles --level module --exclude-nested-modules  # 부모·자식 모듈끼리만의 순환 제외

# 미사용 코드: 항상 심볼 레벨
rustograph dead --retain-public                  # 라이브러리: 공개 API 보존
rustograph dead --tests                          # #[test] / #[bench]도 보존
rustograph dead --exclude-tests                  # #[cfg(test)] 서브트리 제외
rustograph dead --root mycrate::setup            # 보존 루트 추가
rustograph dead --retain-external-trait-impls    # 닿는 타입의 Drop / Display / Iterator / From impl 보존

# 레이어 규칙
rustograph rules --format sarif                  # GitHub 코드 스캐닝용
rustograph rules --write-baseline                # 지금 있는 위반을 `baseline:` 파일에 저장
rustograph rules --baseline base.txt             # 새 위반만 실패로 처리

# 심볼 하나를 JSON으로
rustograph impact mycrate::Type --depth 3
rustograph impact mycrate::Type --depth 0        # 깊이 제한 없음. --max는 그대로 적용
rustograph paths mycrate::a mycrate::b --max 50 --budget 200000

# 패치
rustograph change-impact --base HEAD --working-tree

# isthmus에 넘길 사실
rustograph schema --out schema-facts.json
rustograph routes --role server --out routes.json
rustograph routes --role client --wrappers http-wrappers.json --out calls.json
rustograph reach --roots-from routes.json
rustograph impact --format language-traversal --roots-from calls.json
```

</details>

### 에이전트용 출력: `--format agent`

`impact`와 `reach`에 쓸 수 있습니다. 그래프를 최대 128단계까지 따라가고, 에이전트의 컨텍스트에 넣기 좋은 짧은 텍스트로 냅니다.

| 표시 | 뜻 |
| --- | --- |
| `reached:23 \| depth:3` | 닿은 심볼 수와 가장 깊은 단계 |
| `d1`, `d2`, … | 물어본 심볼에서 떨어진 단계 수. 가까운 것부터 나옵니다 |
| `[direct]` / `[candidate]` | 모든 단계가 확정됨 / 이름만 같은 메서드처럼 추정한 단계가 하나 이상 있음 |
| `... +3 more` | 가까운 20개만 싣고 나머지는 개수만 적습니다 |
| `truncated:<이유>` | 탐색 자체가 도중에 끊겼습니다 |
| `not-found:` | 그래프에 없는 ID입니다. 정확한 ID가 필요하니 `rustograph search`로 찾으세요 |
| `unknown:` | 저장소 전체의 limitation 수입니다. "다른 곳은 깨지지 않는다"는 뜻이 아닙니다 |

전체 근거는 `--format language-traversal`로 봅니다. `--graph`를 쓰면 저장된 줄 번호가 지금 파일과 다를 수 있어 소스 미리보기를 뺍니다.

<details>
<summary><code>query</code>와 기본 <code>impact</code>의 JSON</summary>

- 보고서에는 `level`, `depth`, `truncated`, 이웃 사이의 모든 간선 종류, 프로젝트의 `limitations`가 들어갑니다. 값이 없는 선택 필드는 생략합니다. `tentative`가 없으면 확정, `truncated`가 없으면 잘리지 않았다는 뜻입니다.
- 이웃마다 `evidence`와 관계별 `edge_evidence`(`direct` 또는 `candidate`)가 있습니다. 추정 단계가 하나라도 끼면 경로 전체가 candidate입니다. 두 심볼 사이에 확정된 참조가 있어도 추정 호출까지 확정되지는 않으니 `edges`만 보지 말고 `edge_evidence`를 확인하세요.
- `impact`는 들어오는 의존만 따라갑니다. 같은 것에 의존하는 두 심볼이 서로 영향을 주지는 않습니다. `query`는 양방향을 봅니다.
- 이웃은 방향마다 한 번, 가장 짧은 깊이로 나옵니다. 시작 심볼은 자기 이웃으로 나오지 않습니다.
- 기본 깊이는 1이고, MCP `rustograph_impact`만 0입니다. `--depth 0`은 깊이 제한이 없다는 뜻입니다. `--max`는 그대로 적용되고, `truncated`는 실제로 빠진 항목이 있을 때만 true입니다.
- ID는 분석한 한 시점의 소스 안에서 선언을 가리킵니다. 0.7.0부터 경로가 같은 선언은 서로 다른 ID를 받으므로, 소스를 고친 뒤에는 ID를 키로 쓰는 자료를 모두 다시 만드세요. 자세한 내용은 [소스 ID](docs/MIGRATING-SOURCE-IDENTITY.md)에 있습니다.

</details>

### 종료 코드, 플래그, 상한

| 코드 | 뜻 |
| --- | --- |
| `0` | 정상 |
| `1` | `--strict` 검사에서 걸린 것이 있음 |
| `2` | 사용법 또는 분석 오류 |
| `64` | `reach`와 `impact --format language-traversal\|agent` 전용. 사용법 오류(표준 출력은 비어 있음)이거나 그래프에 없는 ID가 있음(출력은 그대로 씀) |

<details>
<summary>공유 플래그와 숫자 상한</summary>

- 명령이 쓰지 않는 플래그나 인자는 조용히 무시하지 않고 사용법 오류로 처리합니다. 예: `cycles --out`, `query --format`, `paths --role`. 명령별 플래그는 `rustograph help`로 봅니다.
- `graph`, `cycles`, `dead`, `rules`, `query`, `impact`, `paths`, `search`, `mcp`는 `--dir`이나 `--graph`를 받고 `--deps`, `--tests`, `--retain-public`, `--semantic`, `--no-cache`, `--focus`, `--target`, `--exclude-tests`를 함께 씁니다.
- 상한을 넘는 값은 깎지 않고 사용법 오류로 처리합니다.

| 플래그 | 명령 | 최댓값 |
| --- | --- | --- |
| `--max` | `query`, `impact`, `search` | 10,000 |
| `--depth` | `query`, `impact` | 64(`0`은 깊이 제한 없음) |
| `--max` / `--budget` | `paths` | 1,024 / 1,000,000 |
| `--max-depth` / `--max-reached` | `reach`, `impact --format language-traversal\|agent` | 128 / 100,000 |

</details>

## MCP 서버

```bash
rustograph mcp                                   # 시작할 때 한 번 분석합니다
rustograph mcp --graph .rustograph/graph.json    # 저장한 그래프로 답합니다
```

stdio로 JSON-RPC를 주고받으며 도구 열 개를 제공합니다: `rustograph_summary`, `rustograph_query`, `rustograph_impact`, `rustograph_paths`, `rustograph_search`, `rustograph_cycles`, `rustograph_dead`, `rustograph_rules`, `rustograph_deps`, `rustograph_change_impact`. 그래프 질의는 시작할 때 만든 스냅샷으로 답하므로 코드를 고쳤다면 서버를 다시 띄우세요. ID를 일부만 주면 후보 목록과 함께 거절합니다.

<details>
<summary>요청 상한, 오류, <code>rustograph_deps</code>가 워크스페이스를 고르는 방법</summary>

- 요청 하나는 한 줄이고 최대 1 MiB(1,048,576바이트, 줄 끝 제외)입니다. 더 긴 줄에는 `id: null`인 JSON-RPC `-32600` 오류로 답하고, 그 줄을 버린 뒤 다음 요청을 읽습니다.
- 도구의 숫자 상한은 CLI와 같고 JSON Schema `maximum`으로 공개합니다. 상한을 넘으면 `isError`로 답합니다. JSON 타입이 틀려도 같습니다. 예: `"retainPublic": "true"`, 문자열 배열이 아닌 `roots`, 객체가 아닌 `arguments`.
- 응답은 자르지 않습니다. `rustograph_dead`와 `dead --format json`은 텍스트 출력처럼 자신의 limitation 뒤에 문서의 `limitations`를 싣습니다.
- `rustograph_deps`에는 워크스페이스 전체 그래프가 필요해서 첫 호출 때 `--dir` 워크스페이스를 따로 분석합니다. `--graph`를 썼다면 스냅샷을 만든 워크스페이스와 같을 때만 답합니다(디렉터리로 비교하므로 심볼릭 링크도 맞습니다). 다르거나 스냅샷에 절대 경로 `workspace`가 없으면 오류를 냅니다. 맞는 `--dir`을 주거나 `--graph` 없이 띄우세요. 스냅샷에 적힌 경로로는 `cargo`를 실행하지 않습니다.

</details>

## 규칙 — .rustograph.yml

```yaml
components:
  core: ["mycrate::core/**"]
  ui:   ["mycrate::ui/**"]
deps:
  ui: [core]
  core: []            # 허용 목록: 여기에 없으면 위반
deny:
  core: [ui]          # deny가 허용보다 우선
signature:
  ui: [ui, core]      # 공개 시그니처에 나올 수 있는 컴포넌트
baseline: .rustograph/rules-baseline.txt  # 이미 알고 있는 위반(선택)
```

기존 프로젝트에 규칙을 도입할 때는 `baseline:`을 정하고 `rules --write-baseline`을 한 번 실행하세요. 그다음부터 `--strict`는 새 위반에만 실패하고, 보고서는 `baselined`와 `stale_baseline` 수를 셉니다. stale은 그 위반이 사라졌다는 뜻이니 파일을 다시 만들면 됩니다. 어느 컴포넌트에도 속하지 않는 모듈은 따로 보고합니다. 검사하지 않은 모듈은 통과한 것이 아니기 때문입니다.

<details>
<summary>설정 오류, 기준선 경로, SARIF 위치</summary>

- 규칙을 조용히 끄는 설정은 오류입니다. 모르는 키(`components:` 대신 `component:`), 정의하지 않은 컴포넌트를 가리키는 `deps`·`deny`·`signature` 키, 컴포넌트가 하나도 없는 파일이 그렇습니다. `rules`는 종료 코드 2로 끝나고 MCP `rustograph_rules`는 원인을 적은 오류를 냅니다. 키만 검사하므로 목록에는 컴포넌트 이름과 모듈 패턴을 모두 쓸 수 있습니다.
- 기준선은 한 줄에 `rule|from|to|kind` 키 하나를 적고 `#` 주석을 허용합니다.
- `baseline:`은 규칙 파일 기준 상대 경로이고 `--dir` 안에 있어야 합니다. 규칙 파일은 분석하는 저장소에서 오고 `--write-baseline`은 파일을 만들기 때문입니다. 절대 경로, `--dir` 밖으로 나가는 `..`, 밖을 가리키는 심볼릭 링크는 무엇이든 읽거나 쓰기 전에 거절합니다. `--dir` 밖에 둔 `--config`와 MCP 서버에서도 같습니다. 안에 머무는 `..`는 괜찮고(`--config sub/.rustograph.yml`에서 `../base.txt`), 직접 입력한 `--baseline FILE`은 어디를 가리켜도 됩니다.
- SARIF 위치는 워크스페이스 루트 기준 상대 URI(`uriBaseId: "%SRCROOT%"`, RFC 3986 퍼센트 인코딩)라서 로그에 로컬 절대 경로가 남지 않습니다. `#[path]` 모듈처럼 루트 밖에 있는 파일의 위반에는 위치가 없고 메시지에 그 사실을 적습니다. `--graph`를 쓰면 스냅샷에 기록된 루트가 기준입니다.

</details>

## Git 변경 리뷰 — `change-impact`

```bash
rustograph change-impact --base main --head HEAD --depth 2
rustograph change-impact --base HEAD --working-tree    # 스테이징한 것, 안 한 것, 추적하지 않는 파일까지
```

패치가 건드린 파일의 선언을 찾고, 그 호출자와 이어진 테스트·진입점을 보여 줍니다. 변경 전과 후를 따로 분석하므로 지운 함수도 누가 불렀는지 알 수 있습니다. 결과는 리뷰할 곳을 정하는 데 쓰세요. 파일 단위로 넓게 잡은 후보이고, 결과가 비어 있다고 해서 변경이 안전하다거나 테스트를 건너뛰어도 된다는 뜻은 아닙니다. 캡처 규칙과 출력 필드는 [Git 변경 리뷰](docs/CHANGE-IMPACT.md)(영어)에 있습니다.

## isthmus에 넘기는 사실

아래 명령은 isthmus가 언어를 넘어 잇는 문서를 만듭니다. 모든 사실이 `impact`·`reach`와 같은 심볼 ID를 쓰므로 HTTP 라우트에서 핸들러로, 테이블로, 다시 클라이언트 코드로 추적을 이어 갈 수 있습니다.

| 명령 | 내보내는 것 | 규칙 |
| --- | --- | --- |
| `rustograph routes --role server` | axum 0.7/0.8, actix-web 4 라우트(`route-decl`) | [HTTP-ROUTES](docs/HTTP-ROUTES.md) |
| `rustograph routes --role client` | reqwest·ureq 요청(`route-call`) | [HTTP-CLIENT](docs/HTTP-CLIENT.md) |
| `rustograph schema` | SQL·sqlx·diesel·SeaORM의 테이블과 컬럼 사용 | [아래](#persistence-사실--schema) |
| `rustograph reach` / `impact --format language-traversal` | 주어진 심볼이 의존하는 곳 / 그 심볼에 의존하는 곳 | [LANGUAGE-TRAVERSAL](https://github.com/ictechgy/isthmus/blob/main/docs/LANGUAGE-TRAVERSAL.md) |

소스만으로 알 수 없는 것은 `dynamic` 사실로 내거나 limitation으로 셉니다. 라우트나 테이블을 지어내지 않습니다.

### persistence 사실 — `schema`

<details>
<summary>읽는 대상, SQL을 훑는 방법, 사실을 소유하는 심볼</summary>

출력은 isthmus `bridge-facts` v1 문서(`platform: "rust"`, `target: "persistence"`)입니다. isthmus는 이것을 `schemagraph facts`와 비교해 없는 스키마 객체, 쓰지 않는 스키마 객체, 컬럼 불일치를 찾습니다.

**읽는 대상**

- SQL처럼 보이는 문자열 리터럴(`format!` 계열 매크로 안 포함): `FROM`, `JOIN`, `INTO`, `UPDATE`, `TABLE`, `TRUNCATE`, `COPY` 뒤의 관계. `schema.table` 한정자와 인용 식별자를 보존합니다.
- `sqlx::query*` 매크로와 함수. 리터럴이 아닌 인자는 `dynamic` 사실이 되고, SQL이 파일에 있는 `sqlx::query*_file!`도 같습니다.
- `diesel::table!` 본문, `#[diesel(table_name = …)]`이나 `#[sea_orm(table_name = "…")]`이 붙은 구조체. `column_name`과 `sqlx::rename` 컬럼을 포함합니다.
- `users::table`, `users::dsl::id`, `users::columns::name` 같은 diesel 경로. 워크스페이스가 그 `table!`을 선언했을 때만 인정하고, 모양만 같은 경로는 `dynamic`으로 둡니다.

한정자 없는 `query!`, `sql_query`, `table!`은 그 파일이 `sqlx`나 `diesel`에서 가져왔을 때만 셉니다. 파싱되지 않는 파일, 형식이 다른 `table!`, 테이블을 알 수 없는 컬럼 속성은 `limitations`에 셉니다.

**SQL 텍스트**는 isthmus persistence 엔진들이 함께 쓰는 규칙에 따라 토큰 단위로 읽습니다. 다음은 관계 사용이 아닙니다.

- 함수 인자 바로 안의 `FROM`: `EXTRACT(YEAR FROM created_at)`, `TRIM(BOTH ' ' FROM name)`, `SUBSTRING(name FROM 2)`. 그 안의 하위 질의는 셉니다.
- `;`로 나뉜 같은 문장의 CTE를 가리키는 한정자 없는 이름. 인용하지 않은 이름은 대소문자를 가리지 않습니다. 규칙이 문장 전체에 적용되므로 `WITH users AS (SELECT * FROM users …)`에서는 실제 `users`도 빠집니다.
- `IS [NOT] DISTINCT FROM`의 피연산자.

`COPY t FROM STDIN`과 `COPY INTO 's3://…' FROM t`는 모두 `t`를 가리킵니다. PostgreSQL 달러 인용(`$tag$ … $tag$`)은 문자열로 봅니다. 다만 `DO` 블록, 함수 본문, `EXECUTE`가 실행하는 텍스트는 안의 문장을 읽습니다. SQL처럼 보이는데 건너뛴 인용은 `unjoined-dynamic-relations:`로 셉니다.

**소유 심볼**(`symbol.usr`, 항상 그래프에 있는 정점)

| 사용한 자리 | 소유자 |
| --- | --- |
| 함수, impl 메서드(`Type::method`, `Type::<Trait>::method`), 트레이트 기본 메서드, `const`/`static` 초기화식 | 그 아이템 |
| `table_name` 속성, 필드 컬럼 | 구조체 |
| impl의 연관 상수 | impl의 self 타입 |
| 최상위 `table!`, 모듈 트리 밖의 파일 | 없음. `missing-relation-usrs:`로 셉니다 |

</details>

### 서버 라우트 — `routes --role server`

<details>
<summary>지원하는 axum·actix-web 패턴</summary>

출력은 `platform: "rust"`, `target: "http"`이고 메서드와 경로 템플릿마다 `route-decl` 하나를 냅니다. `symbol.usr`는 핸들러입니다.

- **axum**(`dispatch: "specificity"`: 정적 > 파라미터 > catch-all): `Router::new().route(..)` 체인, 메서드 라우터(`get`, `post`, `any`, `on(MethodFilter)` 등), `nest`, `merge`, 지역 `let`과 재대입, 라우터를 돌려주는 크레이트 함수. 경로 문법은 실제로 쓰는 버전을 따릅니다. 0.7은 `:id`와 `*rest`, 0.8은 `{id}`, `{*rest}`, `{{`입니다.
- **actix-web**(`dispatch: "registration-order"`, `App`마다 `order.group`, 리소스마다 `order.index`): `#[get("/x/{id}")]` 형태의 매크로, `web::resource().route(web::get().to(h))`, `web::scope`, `App::route`, `configure`, 가드(`narrowed`), `{id:\d+}`(`paramConstraints`), `{tail}*`, `NormalizePath`가 `trailingSlash`에 주는 효과.
- **확정하지 못하는 것**: 리터럴이 아닌 경로, 모르는 함수가 만든 라우터, fallback, tower 서비스는 dynamic 사실이나 `route-coverage:`·`framework-provided-routes:` limitation이 됩니다.

테스트 프로젝트 세 개를 실제 크레이트로 실행해 비교했고 빠지거나 더 나온 라우트가 없었습니다. `cargo test`가 그 기록과 오프라인으로 대조합니다.

</details>

### 클라이언트 호출 — `routes --role client`

<details>
<summary>지원하는 클라이언트, URL 조립, 래퍼</summary>

출력은 `platform: "rust"`, `target: "http"`, `roles: ["client"]`이고 HTTP 요청마다 `route-call` 하나를 냅니다. `symbol.usr`는 호출을 감싼 함수나 메서드입니다.

- **reqwest**(0.13, 0.12에서도 확인): `reqwest::get`, `blocking::get`, `Client`와 `blocking::Client`의 동사 메서드, `request(Method::X, url)`, `Request::new`. URL은 `url::Url::parse`(WHATWG)를 따릅니다. 점 세그먼트는 지우고 `//`는 남깁니다.
- **ureq** 3(2.x는 소스를 보고 맞춤): 자유 함수와 `Agent` 메서드. ureq 3은 `http::Uri`를 써서 점 세그먼트를 남깁니다.
- **URL**: 리터럴, `format!`, `concat!`, `+`, 상수, static, 연관 상수, 바뀌지 않는 지역 변수, `Url::parse(..)?.join(..)`(`…/v2/catalog` + `tags`는 `/v2/tags`), 모든 생성자가 같은 값을 넣는 구조체 필드의 base URL. 그 밖은 dynamic 사실(`channel: null`, 증명되면 가린 `channelPrefix` 포함)이 되거나 limitation으로 셉니다.
- **래퍼**: 직접 만든 요청 함수·메서드·엔드포인트 구조체를 isthmus `http-wrappers` v1 파일(`"language": "rust"`, `owner::name`은 rustograph ID)에 선언하고 `--wrappers`로 넘기세요.
- **개수로 알리는 공백**: 다른 클라이언트(hyper, surf, awc, isahc 등), 클라이언트인지 증명하지 못한 수신자, 클라이언트가 거부할 상대 URL, 선언하지 않았거나 풀리지 않는 래퍼. `route-call-coverage:`, `ambiguous-base-join:`, `http-wrapper-undeclared:`, `http-wrapper-unresolved:`로 나옵니다.

실제 크레이트로 컴파일한 모의 서버 테스트 41개 시나리오가 모두 일치했고, 이 엔진에 해당하는 isthmus `url-compose` 사례 48개도 통과합니다.

</details>

### 순회 문서 — `reach` / `impact --format language-traversal`

<details>
<summary>옵션, 근거, revision, 없는 root</summary>

```bash
rustograph reach  ID... [--roots-from FILE|-] [--max-depth N] [--max-reached N]
                  [--revision REV] [--generated-at TIMESTAMP] [-- ID...]
rustograph impact --format language-traversal ID... (같은 옵션)
```

- **root**: 위치 인자, 그다음 `--roots-from`(JSON 문자열 배열, 또는 `symbol.usr`를 꺼내 쓸 bridge-facts 문서. `-`는 표준 입력) 순서입니다. 중복은 버리고 처음 나온 순서를 지키며, `reached[].roots`가 이 순서를 가리킵니다. 빈 ID, 제어 문자, 10,000개를 넘는 root는 사용법 오류입니다.
- **닿은 심볼**에는 그 심볼에 닿는 root(앞의 64개와 `rootsTruncated`), 가장 가까운 깊이, 최단 경로 하나(`via`)가 있습니다. 모든 root를 한 번에 따라갑니다.
- **근거**: 추정 간선은 `candidate`, 나머지는 `direct`이고 root마다 하한을 싣습니다. 풀지 못한 호출을 빠짐없이 셌다고 말할 수 없어 `dispatch`와 `unresolvedCalls`는 쓰지 않습니다.
- **상한**: `--max-depth` 1~128(기본 128, `--depth 0`은 128), `--max-reached` 1~100,000. 잘리면 `truncated`에 `depth`나 `max-reached`를 적습니다.
- **`project`는** `schema`와 같은 워크스페이스의 실제 경로입니다.
- **`revision`은** `--revision` 값이거나, 작업 트리가 깨끗할 때의 git `HEAD`입니다. 서브모듈이 있는 트리처럼 저장소의 git 설정을 실행하지 않고는 확인할 수 없으면 대신 `revision-unverified:`를 답니다([보안](#보안-신뢰-경계) 참고). `--graph`를 쓰면 git을 읽지 않습니다. 이때는 `--revision`이나 스냅샷의 값을 쓰고, 둘 다 없으면 `revision-unknown:`을 답니다.
- **`graphRevision`은** `root`를 정규화하고 `revision`을 뺀 그래프 JSON의 SHA-256입니다. 같은 커밋이면 스냅샷과 새 분석의 값이 같습니다.
- **없는 root**는 `symbol` 없이 싣고 `root-not-found:` limitation을 더합니다. 문서를 쓴 뒤 종료 코드 `64`로 끝납니다.

</details>

## 그래프 모델

모든 답은 몇 가지 규칙에서 나옵니다.

- **정점**은 `crate`, `module`, `struct`, `enum`, `trait`, `union`, `typealias`, `fn`, `method`, `const`, `static`, `macro`입니다. **간선**은 `depends`, `uses`, `contains`, `call`, `references`, `implements`, `signature`입니다.
- **심볼 그래프가 기준입니다.** 타입·모듈·크레이트 레벨은 심볼 그래프의 간선을 소유자 쪽으로 접은 것입니다.
- **추정은 추정이라고 표시합니다.** 구문만 봐서는 `x.m()`이 어느 타입의 메서드인지 알 수 없으므로, 닿을 수 있는 같은 이름의 메서드에 `tentative: true` 간선을 답니다. 이 간선은 도달성에만 쓰여 "살아 있다" 쪽으로 기울고, 순환과 규칙에는 쓰지 않습니다.
- **`contains`는 소유이지 의존이 아닙니다.** 순환과 규칙에 들어가지 않습니다.
- **`signature` 간선**은 함수의 공개 시그니처에 나오는 타입을 기록하고 `signature` 규칙에 쓰입니다.
- **그래프는 모든 빌드를 함께 담습니다.** `#[cfg]` 조건은 정점이나 간선에 적어 둘 뿐, `--target`을 주지 않으면 평가하지 않습니다.

예상과 다른 결과가 나오면 아래에서 해당 주제를 펼쳐 보세요.

<details>
<summary><b>순환</b>: 레벨마다 세는 것</summary>

- **부모와 자식 모듈.** 부모가 자식을 쓰고 자식이 `super::`를 부르는 구조는 Rust에서 흔합니다. `cycles --level module`은 이것도 보고하고 `note:` 줄에 그 수를 셉니다. `--exclude-nested-modules`(CLI의 모듈 레벨 전용)를 쓰면 `--strict` 판정에서도 빠지고 JSON에 `excluded_nested`가 생깁니다. 다른 모듈이 하나라도 끼면 항상 보고합니다.
- **직접 재귀**(`fn f() { f() }`)는 간선이 없어 보고하지 않습니다. 두 심볼이 서로 부르는 재귀는 보고합니다.
- **심볼 레벨은 호출과 사용이 자기에게 되돌아오는 코드를 찾습니다.** 서로를 담는 데이터 타입(`enum Expr { Block(Box<Stmt>) }`와 `struct Stmt { e: Expr }`, 또는 `type Link = Option<Box<Node>>;`와 `struct Node { next: Link }`)은 한 타입 묶음이므로 둘 사이의 간선을 뺍니다. 그 타입을 재귀로 훑는 코드(`walk_expr`와 `walk_stmt`)는 여전히 순환입니다.
- **타입·모듈 레벨은 단위를 계층으로 나눌 수 있는지 봅니다.** `Expr`와 `Stmt`는 서로가 없으면 존재할 수 없으므로 `--level type`은 그 쌍을, 둘이 다른 모듈에 있으면 `--level module`은 그 모듈들을 보고합니다. 이 간선을 빼면 코드를 나누기 전에 풀어야 할 결합이 가려집니다.
- **상수와 매크로**는 타입·모듈 레벨에서 자기 모듈로 접힙니다. 모듈의 상수를 가리키는 별칭이나 구조체(`type Arr = [AE; LEN];`)를 그 모듈의 코드가 쓰면 모듈과 순환을 이룹니다.
- **bound**도 의존입니다. `struct Node<V: Visitor>`와, 기본 메서드가 `&Node<Self>`를 받는 `Visitor`는 타입 레벨 순환입니다. 심볼 레벨에서는 아닙니다. 되돌아오는 간선이 메서드에서 나가고 트레이트는 그 메서드를 `contains`할 뿐이기 때문입니다.
- **const 매개변수의 기본값**은 심볼 레벨의 사용입니다. `struct Holder<const N: usize = DEF>`, `const DEF: usize = make();`, 본문에서 `Holder`를 쓰는 `make`가 있으면 `cycles --level symbol`이 `DEF -> Holder -> make`를 보고합니다.
- **트레이트 선언**(supertrait, 제네릭 bound, 연관 타입의 bound와 기본값)은 실행되는 코드가 아니므로 심볼 레벨에서 뺍니다. `trait Node: AsRef<Tree<Self>>`와 `struct Tree<N: Node>`는 순환이 아닙니다. 이 간선에는 `declaration: true`가 붙습니다. 연관 상수의 초기화식은 코드이므로 셉니다.

</details>

<details>
<summary><b>타입·별칭·bound</b>: 의존으로 보는 이름</summary>

- struct·enum·union은 필드에 나오는 워크스페이스 타입과, 제네릭 bound·기본값·`where` 절에 나오는 모든 워크스페이스 아이템을 참조합니다. 타입 별칭은 우변에 나오는 것도 참조합니다. 그래서 `type Result<T, E = Error> = ..`는 `Error`를, `struct D<const N: usize = DEF>`는 `DEF`를 씁니다.
- 트레이트·함수·메서드·impl의 bound·기본값·`where` 절도 같은 방식으로 읽습니다. supertrait, 연관 타입의 bound, impl이 정한 연관 타입, enum 판별값(`A = wire::PING`)도 읽습니다.
- **읽지 않는 것**: impl 머리의 제네릭 인자(`impl Tr<Local> for S`의 `Local`), 기본값이 없는 트레이트 상수의 타입, 본문이 없는 트레이트 메서드의 시그니처. 이런 곳에만 나오는 아이템은 여전히 unreachable로 보고합니다. 타입 매개변수와 `Self`는 제외합니다.
- **이름공간은 rustc를 따릅니다.** 타입 자리는 타입을 먼저 찾고, 표현식 자리(`[u8; N]`, `Buf<{ N }>`, const 기본값)는 값을 먼저 찾습니다. 맨 인자(`Buf<SIZE>`)는 타입, 값 순서입니다. const 매개변수는 이름이 같은 모듈 아이템을 가립니다. 다만 맨 인자 `Buf<N>`은 `N`이라는 타입이 보이면 그 타입을 먼저 봅니다.
- 값으로 풀리지 않지만 타입으로 시작하는 표현식(`[u8; S::K]`, `[u8; E::B as usize]`, `[u8; S::len()]`, `<S as Tr>::K`)은 그 타입을 참조합니다. 연관 아이템 자체에는 간선을 달지 않습니다. 앞부분이 모듈이거나 다른 이름공간으로 넘어가야만 풀릴 때도 달지 않습니다.
- bound·기본값·`where` 절의 이름이 그 모듈에 없어도 크레이트 루트의 아이템으로 넘어가지 않습니다. 하위 모듈의 `I: Iterator`는 prelude의 트레이트입니다. 필드, 별칭 우변, 시그니처의 경로는 아직 넘어갑니다.
- bound 앞의 `::`는 에디션을 따릅니다. `T: ::Tr`은 2015에서 크레이트 루트 경로이고, `T: ::dep::Tr`은 2018부터 외부 크레이트만 가리킵니다.
- 제네릭 매개변수의 `#[cfg]`는 그 bound와 기본값 간선에도 적용됩니다.
- **`deps`는** 어느 빌드도 컴파일하지 않는 코드(`#[cfg(any())]`, `#[cfg(false)]`, `#[cfg(not(all()))]`, 그런 모듈의 안)를 무시합니다. 타깃·feature 조건과 `cfg_attr`가 붙이는 `cfg`는 평가하지 않으므로 그 안에서만 쓰는 의존성은 쓰는 것으로 셉니다.

</details>

<details>
<summary><b>타입을 거친 호출</b>: <code>T::new()</code>, <code>Self</code>, <code>extern crate</code></summary>

- impl 안의 `Self`는 impl의 self 타입입니다. `<T as Tr>::m()`은 `T`의 impl 메서드에 닿습니다. `<T>::m()`과 값으로 넘긴 함수(`.map(T::new)`)는 `T`의 같은 이름 메서드에 닿습니다.
- 타입을 거친 호출(`T::new()`, `E::V(1)`, derive로 생긴 `T::default()`)은 `E::W`처럼 그 타입도 참조합니다. 그래서 그렇게만 쓰는 타입은 unreachable이 아닙니다.
- 앞부분이 struct·enum·union·trait·별칭일 때만 잇습니다. `use std::process;` 옆의 로컬 `fn process`는 `process::exit()`가 가리키는 것이 아니고, `fn u32`도 `u32::MAX`가 가리키는 것이 아닙니다.
- 앞부분이 모듈이면(`m::generated()`, `let f = m::gen;`) 같은 이름의 메서드 후보를 만들지 않고, 호출이면 타입 간선도 없습니다. 파일이 없는 `mod gone;`은 대상이 되지 않습니다. 이런 경로는 풀지 못한 것으로 셉니다.
- 타입으로 시작하는 경로는, 같은 이름의 메서드가 워크스페이스에 있는데 그 타입 아래에서 잇지 못하면 풀지 못한 것으로 셉니다. `S::d()`로 부른 트레이트 기본 메서드나 별칭을 거친 `A::new()`가 그렇습니다. 그 이름의 메서드가 워크스페이스에 없으면 풀린 것으로 봅니다.
- 타입 자리(`-> u8`, `<u64>::max`)는 그런 타입이 없으면 아직 같은 이름의 로컬 `fn`으로 넘어갑니다. const 인자와 배열 길이가 타입 경로로 파싱되기 때문입니다.
- `extern crate x as y;`는 `y`를 묶고(크레이트 루트에 쓰면 크레이트 전체에서), `deps`에서는 `x`를 쓴 것으로 셉니다. `#[macro_use]`로 들어온 매크로 이름은 워크스페이스 멤버의 매크로와 잇지 않습니다.

</details>

<details>
<summary><b>매크로·derive·속성</b></summary>

- `macro_rules!` 정의에는 추정 간선을 답니다. 대상은 본문에 나오는 두 세그먼트 이상의 경로(`$crate::m::f`. `Made::build`라면 그 타입과 같은 이름의 메서드), 정의한 모듈에서 풀리는 호출·생성·매크로 이름(`helper()`, `Lit { .. }`, `other!()`), 이름이 같은 메서드(`.kick()`)입니다. 워크스페이스 아이템과 이름은 같지만 거기서 풀리지 않는 것은 `limitations`에 셉니다.
- 인자가 쉼표로 나뉜 표현식 목록이 아닌 매크로 호출(`json!({..})`)은, 지역 변수가 아니면서 토큰에 이름이 나오는 워크스페이스 아이템에 추정 간선을 답니다.
- 속성, derive 목록, 매크로 호출의 경로는 매크로 이름공간에서 찾습니다. `mylib`이 트레이트 `Hello`도 내보내더라도 `#[derive(mylib::Hello)]`는 `#[proc_macro_derive(Hello)]` 함수입니다.
- 같은 경로가 보이는 다른 아이템(위의 트레이트, 가져온 `info!` 옆의 로컬 `fn info`)도 가리키면 그 아이템에 추정 간선을 답니다. derive는 대개 이름이 같은 트레이트를 구현하므로 `dead`에서 살려 두기 위해서입니다.

</details>

<details>
<summary><b>impl과 중첩 아이템</b>: 간선의 소유자</summary>

- 함수 본문 안의 아이템(중첩 `fn`, 지역 `impl`이나 `macro_rules!`)에는 정점이 없습니다. 간선은 바깥 본문이 소유합니다.
- `const _: () = { .. };` 안도 같습니다. 중첩 아이템이 쓰는 것은 rustc가 그 아이템을 미사용이라고 경고해도 계속 닿습니다. 이런 상수의 수는 `limitations`에 셉니다.
- 워크스페이스 그래프에 없는 타입의 impl(`impl Tr for String`, `impl<T: Tr> Ext for T`, `impl Tr for &Local`)에는 메서드 정점이 없습니다. 본문의 확정 간선은 impl을 선언한 모듈이 소유하므로 `rules`와 `cycles`는 의존이 실제로 나가는 곳에서 그것을 봅니다. 이런 impl의 수도 `limitations`에 셉니다.
- 그 impl이 워크스페이스 트레이트를 구현하면 트레이트의 메서드가 본문이 부르는 곳으로 추정 간선을 갖습니다. 트레이트가 선언한 메서드는 impl이 재정의하지 않은 기본 메서드까지 모두 트레이트를 참조합니다. 재정의에 `#[cfg]`가 붙어 있으면 기본 메서드의 간선도 남깁니다. `#[cfg]`로 갈린 임포트에서 온 트레이트라면 대안마다 자기 조건을 달고 똑같이 합니다.
- 모듈은 `--retain-public`을 줄 때만(`pub mod`) 보존 루트입니다. 그때는 모듈이 소유한 간선도 `dead`의 도달 범위를 넓힙니다.
- impl이 메서드 밖에 선언한 것(연관 타입·상수, 머리의 bound)은 self 타입이 소유합니다. 그 타입이 다른 크레이트에 있으면(`impl Has for model::S`) 확정 간선은 선언한 모듈이 갖고 타입에는 추정 사본을 둡니다. 이 간선에는 impl이 있는 모듈의 `#[cfg]`도 붙으므로 `#[cfg(any())] mod off` 안의 impl은 사용 근거가 되지 않습니다.

</details>

<details>
<summary><b>이름 팬아웃</b>: <code>x.m()</code>과 <code>T::make()</code>의 후보</summary>

- **고유 메서드와 트레이트에 선언된 메서드**는 호출한 크레이트, 같은 패키지의 라이브러리, 호출한 크레이트가 의존하는 모든 크레이트에서 찾습니다. 전이 의존과 dev·build·optional 의존도 포함합니다.
- **트레이트 impl 메서드**는 워크스페이스 전체에서 찾습니다. `dyn`과 제네릭 디스패치는 호출한 쪽에 의존하는 크레이트의 impl에도 닿기 때문입니다.
- **타입 매개변수를 거친 정적 호출**(`T::make()`, `T::Item::make()`, `<T as Codec>::make()`, `.map(T::make)`)과 트레이트 기본 메서드의 `Self::make()`는 트레이트 메서드에만 닿습니다. bound가 그 메서드를 선언한 워크스페이스 트레이트라면 그 트레이트와 impl만 후보입니다.
- **상한**: 후보가 4,096개를 넘는 호출에는 간선을 달지 않고, 분석 한 번에 팬아웃 간선을 최대 4,194,304개(메모리 약 1 GB)까지 답니다. 두 경우 모두 `limitations`에 세고, 같은 이름의 메서드가 전부 닿을 수 없는 곳에 있는 호출도 셉니다. 그런 호출로만 닿는 메서드는 unreachable로 나오고, 그 호출자는 `query`·`impact`·`reach`에서 빠집니다. rust-analyzer 크레이트 27개에서 후보가 가장 많은 호출은 544개였습니다.
- `cargo metadata`가 resolve 그래프를 주지 않으면 의존 관계로 후보를 좁히지 않습니다.

</details>

<details>
<summary><b>메타데이터</b>: <code>cfg</code>, <code>generated</code>, <code>unsafe</code>, <code>revision</code></summary>

- **정점의 `cfg`는** 자기 `#[cfg(...)]` 토큰입니다. 간선의 `cfg`는 그 조건에서만 생기는 의존을 뜻합니다. 조건부 `use`, 조건부 아이템의 `contains`, 조건부 함수의 본문, 조건부 `use`나 재노출을 거쳐 풀린 경로가 그렇습니다.
- **갈린 이름.** `#[cfg(unix)] use crate::unix::Sys;`와 `#[cfg(windows)] use crate::windows::Sys;`가 한 이름을 묶으면 둘 다 남기고, 경로에는 대안마다 간선을 하나씩 답니다. 플랫폼별 글롭 두 개, 글롭 옆의 조건부 `use`(글롭의 조건이 그 `use`의 조건을 함축하면 제외), 같은 이름의 `use` 옆에 있는 조건부 아이템(글롭 이름은 아이템 선언이 하나일 때만. 임포트 쪽 간선에 부정한 조건을 답니다), self 타입이나 트레이트가 그런 임포트인 impl도 같습니다.
- 조건이 자기 위치의 조건과 글자 그대로 모순되는 간선(`not (unix)` 안의 `unix`)은 빼고 셉니다.
- **`generated: true`는** 파일의 처음 10줄 가운데 한 줄에 `@generated`, `auto-generated`, `autogenerated` 중 하나가 있거나 `generated`와 `do not edit`이 함께 있다는 뜻입니다. 대소문자는 가리지 않습니다. 그 파일의 모든 정점에 붙습니다. 사실을 적을 뿐 거르지는 않습니다.
- **`unsafe: true`는** `unsafe fn`, `unsafe trait`, `unsafe {}` 블록을 담은 아이템, 그 블록 안에서 생긴 간선, `unsafe impl`의 `implements` 간선에 붙습니다.
- **`revision`은** `--dir` 작업 트리가 깨끗할 때 `graph --out`이 기록합니다. 분석 결과를 표준 출력으로 바로 낸 그래프 JSON에는 없고, `graph --graph`는 입력의 값을 그대로 옮깁니다. 스냅샷은 작업 트리 밖이나 `.rustograph/`처럼 git이 무시하는 경로에 두세요. 그러지 않으면 스냅샷 때문에 트리가 바뀐 것으로 보입니다.

</details>

## 알려진 한계

rustograph는 [syn](https://docs.rs/syn)으로 소스를 파싱합니다. 보지 못한 것은 프로젝트마다 세어 `limitations`로 모든 답에 함께 싣습니다.

| 보이지 않는 곳 | 결과에 주는 영향 |
| --- | --- |
| `impl_op!(u8);`, `thread_local! { .. }` 같은 매크로가 만든 아이템 | 그 아이템과 호출이 빠집니다 |
| `dyn`, 제네릭, 이름만 아는 메서드 호출 | 확정 호출이 아니라 후보로 나옵니다 |
| 워크스페이스 밖의 호출자 | `--retain-public`이 없으면 라이브러리의 공개 API가 미사용으로 보입니다 |
| Rust나 다른 크레이트가 부르는 트레이트(`Drop`, `Display`, `Iterator`, `From` 등) | `--retain-external-trait-impls`가 없으면 그 메서드가 미사용으로 보입니다 |
| 예제·통합 테스트·벤치 | 분석하지 않습니다. 거기서만 쓰는 아이템은 `--tests`를 줘도 미사용으로 보입니다 |

`--semantic`은 두 번째 공백을 줄입니다. rust-analyzer가 메서드 호출을 타입으로 해석하고 함수 본문 안의 매크로 호출도 읽습니다. 그래프 형식은 그대로입니다.

<details>
<summary><b>미사용 코드</b>: 보존 루트, 라이브러리, 외부 트레이트</summary>

**`dead`가 출발하는 루트**

- `fn main`, 그리고 `#[no_mangle]`, `#[unsafe(no_mangle)]`, `#[export_name]`이 붙은 함수와 impl 메서드
- `#[used]`, `#[no_mangle]`, `#[global_allocator]` static
- `#[proc_macro*]` 진입점
- 컴파일러가 늘 평가하는 이름 없는 상수(`const _`). 테스트에만 있는 것은 `--tests`를 줄 때만 들어갑니다.

**라이브러리.** 루트가 없는 크레이트에서는 `--retain-public`(MCP `retainPublic`)을 주지 않으면 공개 아이템이 모두 unreachable입니다. 보고서는 그런 아이템의 수와 크레이트 이름을 알려 줍니다. 워크스페이스 밖에서 쓰는 라이브러리라면 이 플래그를 쓰세요. 워크스페이스 안에서만 쓰는 라이브러리라면 정말 호출자가 없는 것이고, 플래그를 주면 그 사실이 가려집니다. 루트가 있는 크레이트의 공개 아이템은 이 수에 넣지 않으며, `const _`만 있는 크레이트는 여기서 루트가 없는 것으로 봅니다.

**외부 트레이트.** `Drop::drop`, `Iterator::next`, `Display::fmt`, `From::from`, `syn` visitor의 `visit_*`는 Rust나 다른 크레이트가 부르므로 그래프에 호출자가 없습니다. 기본값에서는 이 메서드와 이 메서드만 부르는 코드가 unreachable이고, 보고서가 닿는 타입에 있는 것의 수를 셉니다. `--retain-external-trait-impls`(MCP `retainExternalTraitImpls`)는 타입이 닿으면 이 메서드를 보존하고 그 수를 셉니다. 그러면 이런 impl로만 닿는 코드는 impl이 한 번도 불리지 않아도 보고되지 않습니다.

타입이 구현한 워크스페이스 트레이트 가운데 그 이름이나 그 메서드를 가진 것이 없으면 외부 impl로 봅니다. 별칭, 재노출, prelude 글롭, 다른 멤버의 트레이트는 정의까지 따라갑니다. 트레이트 경로가 전혀 풀리지 않아도 이름과 메서드가 맞는 워크스페이스 트레이트가 있으면 워크스페이스 impl입니다. 쓰지 않는 워크스페이스 트레이트 impl과 닿지 않는 타입의 impl은 계속 보고합니다.

</details>

<details>
<summary><b>semantic 모드</b>: 달라지는 점과 캐시</summary>

- 메서드 호출을 수신자 타입으로 해석하고, 매크로를 펼친 코드를 읽고, `dyn`·제네릭 호출을 워크스페이스 impl 후보로 넓힙니다. 이 후보는 여전히 추정입니다. rust-analyzer가 볼 수 없는 본문(`cfg`로 꺼졌거나 매크로가 만든 것)과 풀지 못한 호출은 구문 분석으로 돌아가고 그 수를 셉니다.
- `--target`은 rust-analyzer가 해석할 타깃도 정합니다.
- 결과는 `.rustograph/semantic-cache.json`에 캐시하고 `--no-cache`로 끕니다. 키는 내용의 해시입니다. 워크스페이스의 소스와 매니페스트, 워크스페이스 밖의 로컬 `path` 의존, 워크스페이스·부모·`CARGO_HOME`의 `.cargo/config[.toml]`, `rust-toolchain(.toml)`, 빌드 환경(`RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS`, `CARGO_BUILD_TARGET`, `CARGO_TARGET_*_RUSTFLAGS`, `RUSTC`, 래퍼, `RUSTUP_TOOLCHAIN`), `--target`이 들어갑니다. `#[path]` 대상처럼 이 목록 밖에서 분석이 읽었거나 없다고 확인한 파일은 캐시를 쓰기 전에 다시 확인합니다.
- 오래되거나 깨진 캐시는 새 분석으로 바꿉니다. 심볼릭 링크를 거쳐 캐시를 읽거나 쓰지 않고, 임시 파일을 거쳐 저장하며, 새로 만든 `.rustograph/`에는 `.gitignore`를 둡니다.

</details>

<details>
<summary><b>분석 범위와 크기 상한</b></summary>

- **타깃**: 워크스페이스 멤버의 lib·bin 타깃만 분석합니다. `cdylib`, `staticlib`, `rlib`, proc-macro 라이브러리는 lib으로 봅니다. 건너뛴 예제·통합 테스트·벤치의 수는 `limitations`에 세고, `cycles`와 `rules`는 그 모듈을 검사하지 않습니다.
- **매크로가 만든 이름**: 매크로가 만든 아이템은 글롭 임포트를 가리지 못합니다. 그래서 `Config`가 만들어진 것이 아니라 글롭의 `Config`로 풀릴 수 있습니다.
- **큰 파일**: 64 MiB를 넘는 모듈 파일은 읽지 않습니다.
- **깊은 중첩**: 중첩 비용이 16,384를 넘는 파일은 파싱하지 않습니다. 괄호 한 겹이 8, 이어지는 연산자나 키워드 하나가 1이므로 괄호 약 2,000겹이나 연산자 약 16,000개가 한계입니다. 바이너리는 512 MiB 스택에서 분석하고, 그 스택을 얻지 못하면 종료 코드 2로 끝납니다. 라이브러리를 직접 부른다면 비슷한 크기의 스택을 가진 스레드에서 실행하세요.
- **건너뛴 파일의 영향**: 모듈은 그래프에 남지만 그 안의 아이템은 없으므로, 그 파일에서만 쓰는 코드를 `dead`가 보고할 수 있습니다. `limitations`가 그런 파일을 세고 `schema`는 `unparsed-sources`에 적습니다. `routes`는 너무 깊은 파일을 `route-coverage:`나 `route-call-coverage:`로 알리지만, 너무 큰 파일은 `routes`도 `deps`도 알리지 않습니다. 이런 파일이 있는 동안 `--out`은 기존 출력을 바꾸지 않으니 새 경로나 표준 출력에 쓰세요.
- **입력 파일**: `--graph`는 512 MiB, `--wrappers`는 64 MiB 이하의 일반 파일만 받습니다. 스냅샷에 없는 정점을 가리키는 간선과 루트는 버리고 셉니다.

</details>

## 보안: 신뢰 경계

rustograph는 소스를 파싱할 뿐 아니라 Rust 툴체인도 실행합니다. 그래서 분석할 코드에 따라 실행 방법이 다릅니다.

| 분석할 코드 | 실행 방법 |
| --- | --- |
| 내 코드, 또는 신뢰하는 체크아웃 | 어떻게 실행해도 됩니다. `--semantic`은 빌드 스크립트와 proc 매크로도 실행합니다 |
| 신뢰할 수 없는 저장소와 포크 PR | 비밀 값이 없는 샌드박스에서, `--semantic` 없이, **체크아웃 밖의 디렉터리에서** `--dir`로 체크아웃을 넘겨 실행합니다 |

신뢰할 수 없는 체크아웃 안에서는 `--semantic`이 없어도 rustograph를 실행하지 마세요. 체크아웃의 `.cargo/config.toml`이 `LD_PRELOAD` 같은 환경 변수를 정할 수 있고, 그것만으로 자기 코드를 실행할 수 있습니다. rustograph는 자신이 띄우는 명령을 격리하지 않습니다.

<details>
<summary><b>실행하는 명령</b>과 툴체인을 고르는 방법</summary>

**명령**

- `--graph`가 없는 모든 분석은 `cargo metadata`를 실행합니다.
- `--target`은 `--graph`를 써도 `rustc --print cfg`를 실행합니다. 모르는 타깃이면 종료 코드 2로 끝납니다. `rustc`를 실행할 수 없으면 타깃 이름으로 cfg 값을 추정하고 `limitations`에 적습니다.
- MCP `rustograph_deps`는 첫 호출 때 `--dir`에 `cargo metadata`를 실행합니다. `--semantic` 캐시 키를 만들 때는 `rustc -vV`를 실행합니다.

이 명령들은 현재 디렉터리에서 실행됩니다. Cargo는 그곳과 부모 디렉터리에서 `.cargo/config.toml`을, rustup은 `rust-toolchain(.toml)`을 찾습니다. rustograph는 실행할 프로그램을 체크아웃이 고르지 못하게 합니다.

- `cargo`, `rustc`, `rustup`은 `PATH`의 절대 경로 항목에서만 찾습니다(`PATH`가 없으면 `/bin:/usr/bin`). 빈 항목과 `.` 같은 상대 항목은 건너뜁니다.
- `RUSTC_WRAPPER`와 `RUSTC_WORKSPACE_WRAPPER`는 비우고 `RUSTC`는 지정해서 해당하는 `build.*` 설정을 덮습니다. `rustc`가 없으면 `cargo`도 실행하지 않습니다.
- 툴체인은 체크아웃 밖에서 한 번 정합니다. `RUSTC`는 `PATH`의 `rustc`이고, 그것이 rustup 프록시라면 `rustup which rustc`가 알려 준 경로입니다. 프록시라면 `rustup show active-toolchain`의 값으로 `RUSTUP_TOOLCHAIN`도 지정합니다. rustup은 새로 만든 빈 임시 디렉터리에서 부르므로 `rust-toolchain` 파일을 읽지 않습니다.
- 직접 지정한 `RUSTUP_TOOLCHAIN`과 `RUSTC`는 그대로 씁니다. 프로젝트의 툴체인으로 분석하려면 `RUSTUP_TOOLCHAIN=<channel>`을 지정하세요.
- 쓰지 않은 `rust-toolchain` 파일이 있으면 `toolchain-file-ignored:` limitation을 답니다. nightly 전용 `cargo-features` 등으로 `cargo metadata`가 실패하면, 그 파일을 쓰지 않았다는 사실과 실행한 툴체인을 오류에 적습니다. 임시 디렉터리가 그런 파일 아래에 있거나 rustup이 툴체인을 알려 주지 못하면 `RUSTUP_TOOLCHAIN`과 `RUSTC`를 지정하라는 오류를 냅니다.

</details>

<details>
<summary><b>체크아웃이 여전히 영향을 줄 수 있는 것</b></summary>

체크아웃 안에서 실행하면 나머지 Cargo 설정은 `cargo build`처럼 적용됩니다. source replacement, `[patch]`, 레지스트리, 그리고 rustograph가 건드리지 않는 두 설정입니다.

- **`[env]`는** `cargo metadata`가 띄우는 `rustc`의 환경 변수를 정하고, `force = true`면 내가 정한 값도 덮습니다. Linux의 `LD_PRELOAD`나 macOS의 `DYLD_INSERT_LIBRARIES`로 체크아웃에 든 라이브러리를 불러올 수 있습니다. 현재 디렉터리가 체크아웃이나 그 하위 디렉터리면 항상 적용됩니다.
- **자격 증명 공급자**(`registry.global-credential-providers`, `registries.<name>.credential-provider`)는 인증이 필요한 레지스트리에서 여전히 실행됩니다. 끄면 사용자 자신의 공급자도 꺼지기 때문입니다.

체크아웃 밖에서 `--dir`로 실행하면 체크아웃의 `.cargo/config.toml`과 `rust-toolchain.toml`은 rustograph가 실행하는 툴체인 명령에 적용되지 않습니다. 작업 디렉터리와 그 부모, Cargo 홈의 설정은 여전히 적용됩니다. `cargo metadata`는 체크아웃에 `Cargo.lock`을 쓸 수 있고(쓰지 못하면 분석이 실패합니다) 레지스트리와 git 의존성을 내려받을 수도 있으니, 필요하면 네트워크 접근을 제한하세요.

**`--semantic`을** 쓰면 rustograph를 어디서 실행하든 rust-analyzer가 분석하는 워크스페이스 루트에서, 그 워크스페이스의 Cargo 설정으로 `cargo check`를 실행하고 proc 매크로도 실행합니다. 위의 보호는 이 프로세스들에 적용되지 않습니다.

</details>

<details>
<summary><code>revision</code>을 기록하려고 <b>git을 실행하는 방법</b></summary>

`reach`와 `impact --format language-traversal`(`--revision`이나 `--graph`가 없을 때), 그리고 새로 분석한 그래프를 JSON으로 저장하는 `graph --out`은 `--dir`에서 `git config`, `git ls-files`, `git status`, `git rev-parse`를 실행합니다. 이때 무엇을 실행할지 체크아웃이 고를 수 없습니다.

- `git`은 `PATH`의 절대 경로 항목에서만 찾습니다. 없으면 `revision`을 생략합니다.
- 호출하기 전마다 저장소·사용자·시스템 설정의 filter 드라이버를 모아 `clean`, `smudge`, `process`를 빈 명령으로, `required`를 `false`로 덮습니다.
- `core.fsmonitor`, untracked cache, `log.showSignature`, 선택적 잠금을 꺼서 fsmonitor 훅과 `post-index-change` 훅이 실행되지 않습니다.
- 서브모듈 안에서는 git을 실행하지 않습니다. index에 서브모듈이 있으면 `git status`를 아예 실행하지 않습니다.
- 드라이버 이름에 `=`, 제어 문자, 잘못된 UTF-8이 있으면 `-c`로 덮을 수 없으므로 다른 git 명령을 실행하지 않습니다.

그래서 `revision`이 있을 것 같은데 없을 수 있습니다. git-lfs처럼 filter로 정규화하는 파일은 원본 그대로 비교하므로 바뀐 것으로 보일 수 있습니다. 신뢰하는 체크아웃이라면 먼저 `git status`를 실행하세요. 서브모듈이 있거나 덮을 수 없는 드라이버 이름이 있으면 `revision-unverified:`를 답니다(`graph --out`은 값만 생략합니다). 직접 기록하려면 `--revision`을 쓰세요. 나머지 git 설정과, 체크아웃 안을 가리키는 것까지 포함한 `PATH`의 절대 경로 항목은 평소대로 적용됩니다.

</details>

## 개발

```bash
cargo build
cargo test                      # 단위 테스트와 fixture 테스트
scripts/coverage.sh             # 커버리지 90% 기준 검사. cargo-llvm-cov가 필요합니다
scripts/verify-cli-contract.sh  # 실제 바이너리의 종료 코드 검사

# rustograph로 rustograph 분석하기
cargo run -- rules --strict
cargo run -- cycles --level symbol --strict
cargo run -- dead --retain-public
```

변경을 보내기 전에 [CONTRIBUTING](CONTRIBUTING.md)을, 취약점을 알릴 때는 [SECURITY](SECURITY.md)를 읽으세요.

## 버전과 이행 안내

릴리스별 변경은 [CHANGELOG](CHANGELOG.md)에 있습니다. 그래프 문서 v1과 순회 문서 v1은 그대로이고 저장한 그래프도 계속 읽을 수 있지만, 분석 결과는 버전마다 더 정확해지면서 달라집니다. 업그레이드한 뒤에는 스냅샷과 기준선을 다시 만드세요. Rust 라이브러리로 쓰는 코드는 고쳐야 할 수도 있습니다.

| 올라갈 버전 | 확인할 것 |
| --- | --- |
| [0.8](docs/MIGRATING-0.8.md) | `dead`, `rules`, `cycles`, `schema`, `deps`의 결과. 공개 Rust 구조체 |
| [0.7](docs/MIGRATING-0.7.md) | 심볼 ID와 경로 해석. 공개 Rust 구조체의 새 필드 |
| [0.6](docs/MIGRATING-0.6.md) | 새 `change-impact` 명령. Rust 결과 구조체의 새 필드 |
| [0.5](docs/MIGRATING-0.5.md) | `dead`, 도달성, 규칙에는 `--level symbol`로 저장한 그래프가 필요. `Document::view`와 `analysis::dead`가 `Result`를 반환 |

이행 안내 문서는 영어입니다.

## 라이선스

MIT. [LICENSE](LICENSE)를 참고하세요.
