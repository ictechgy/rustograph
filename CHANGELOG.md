# Changelog

이 프로젝트의 주요 변경 사항을 기록한다.

## [Unreleased]

## [0.10.0] - 2027-01-02

### Changed

- Align `rustograph mcp` to the 9-tool common MCP v1 standard: 4-version negotiation, canonical short tool names (`rustograph_*` kept as callable aliases), 1 MiB frame limit (`-32700`), batch rejection (`-32600`), and dual `structuredContent` output.

## [0.9.0] - 2027-01-01

### Added

- `reach`·`impact`에 `--format agent`를 더한다 — 같은 순회를 심볼당 한 줄(깊이·위치·이름·근거·소스 미리보기), 최대 20줄로 줄이고 나머지와 limitation은 개수로 적는다. 기본 출력은 그대로다.

## [0.8.1] - 2026-12-30

같은 소스에서 dead·rules·cycles·deps·schema·routes 결과가 바뀐다. 선언 간선이 늘어 `rules --strict`와 `cycles --strict`가
전에 놓친 의존·순환으로 실패할 수 있다. CLI 플래그와 문서 v1 형식은 그대로다. 라이브러리에서는 공개 구조체
`harvest::Harvest`(`fan_out_edges`·`over_budget_method_calls`·`over_budget_method_names`·`unlinked_macro_names`),
`harvest::ImplBlock`(`types`), `harvest::DeclRef`(`origin`), `graph::Edge`(`declaration`), `modtree::ModTree`
(`extern_names`·`traits`), semantic feature의 `sem::Stats`(`fan_out_edges`·`over_budget`·`over_budget_names`)에 필드를
더했다 — 구조체 리터럴로 만드는 호출자는 필드를 채워야 한다. `Harvest`·`ModTree`·`Stats`는 `..Default::default()`로,
간선은 `Edge::new`·`Edge::maybe`로 만들면 되고, 모든 필드를 적은 패턴에는 `..`를 더한다. 심볼 레벨 문서의 간선은
`declaration: true`를 달 수 있다(없으면 키가 빠진다).

### Added

- supertrait, trait·fn·메서드·impl의 제네릭 bound와 `where` 절, impl의 연관 타입, enum 판별값을 선언 간선으로 수확한다.
  이 자리에서만 쓴 의존을 `deps`가 unused로, 상수·함수를 `dead`가 unreachable로 보고했고 `rules`가 계층 위반을 놓쳤다.
- `macro_rules!` 본문의 호출·구조체 리터럴·매크로 호출(`helper()`, `Lit { .. }`, `other!()`), 타입 상대 경로
  (`Made::build`)의 메서드, 메서드 호출(`.kick()`)에 추정 간선을 단다. 워크스페이스 아이템과 이름이 같은데 매크로를 정의한
  모듈에서 풀리지 않는 이름은 limitation으로 센다.
- 타입 매개변수로 부른 연관 함수(`T::make()`, `T::Item::make()`, `<T as Tr>::make()`, 값으로 넘긴 `T::make`)와 트레이트 기본
  구현의 `Self::stat()`을 트레이트의 선언·구현 메서드에 추정 간선으로 잇는다. 이전에는 간선도 한계 표시도 없이 빠져 쓰이는
  구현이 `dead`에 나왔다. bound가 워크스페이스 트레이트로 풀리면 그 트레이트로 좁힌다.
- 이름 팬아웃 간선의 총량을 수확마다 4,194,304개로 제한한다. 넘는 호출은 간선 없이 limitation으로 센다. 이전에는 호출마다의
  상한만 있어 277 KB 소스가 메모리 3.7 GB를 썼다(지금 약 1.1 GB).

### Changed

- 함수·메서드의 제네릭 bound와 `where` 절은 `signature` 간선이다. `fn f<T: Tr>(t: T)`가 `fn f(t: impl Tr)`과 같은 `signature`
  규칙을 받는다.
- 심볼 레벨 순환은 트레이트 선언이 이름만 붙인 간선(supertrait·bound·연관 타입)을 빼고 본다. 간선은 `declaration: true`로
  남아 dead·rules와 type·module 레벨 순환에 쓰인다.
- rustc가 모르는 `--target`은 오류(종료 2)다. 이전에는 오타도 이름으로 추정해 조건부 코드를 지우고 종료 0으로 끝났다.
  rustc를 실행할 수 없을 때만 추정하고 limitation을 남기며, OS를 알아내지 못한 추정은 `unix`·`windows`를 판정하지 않는다.

### Fixed

- `extern crate x as y`의 별칭을 경로 해석에 쓰고, `#[macro_use]`를 포함한 `extern crate` 선언을 그 의존의 사용으로 본다.
  별칭이 `#[cfg]` 뒤면 꺼진 빌드의 원래 의존도 남기고, 블록 안 `extern crate dep`은 같은 이름의 `mod dep`이 아니라 외부
  크레이트로만 푼다.
- impl의 연관 타입·연관 상수·헤더 bound·`implements` 간선에 impl이 놓인 모듈의 `#[cfg]`를 단다. 꺼진 모듈의 impl이 의존과
  타입을 쓴 증거가 됐다. 다른 크레이트의 타입에 단 impl이면 확정 간선은 impl을 적은 모듈이 낸다.
- 알려진 읽기 전용 매크로가 아닌 매크로에 넘긴 URL 지역·필드는 바뀔 수 있어 `dynamic: false`로 확정하지 않는다. 읽기 전용인지는
  이름이 아니라 매크로가 온 곳으로 정한다 — `log!`라는 이름의 로컬 매크로는 믿지 않고, `use`로 들인 `tracing::info!`는 믿는다.
- axum 라우터나 actix-web App·ServiceConfig를 받는 매크로를 `route-coverage:` 한계로 알린다. 이전에는 인자가 식으로 읽히면
  그 안의 등록이 조용히 빠졌다.
- SQL `COPY t FROM STDIN`·`COPY t TO STDOUT`·`COPY BINARY t`의 관계를 `t`로 읽는다(이전에는 `STDIN`·`BINARY`).
  `COPY INTO '…' FROM t`의 `t`도 읽는다. PostgreSQL 달러 인용은 문자열로 건너뛰고 `DO` 블록·함수 본문·`EXECUTE`가 실행하는
  문자열만 안의 문장을 읽는다. SQL처럼 보이는데 건너뛴 인용은 `unjoined-dynamic-relations:`로 센다.
- `macro_rules!` 본문의 같은 메서드 호출을 되풀이해도 팬아웃 간선 예산을 한 번만 쓰고, 선언마다 소스 범위를 한 번만 잰다.

### 남은 범위

- `COPY`·달러 인용 사례는 이 저장소의 테스트로만 고정했다. 공유 벡터 `conformance/sql-relations.json`에 넣으려면 계열
  저장소가 함께 바꿔야 해 미룬다.
- `#[macro_use] extern crate`가 들인 맨 매크로 이름은 워크스페이스 멤버의 매크로로 잇지 않는다.

## [0.8.0] - 2026-12-27

아래 변경은 같은 소스에서 dead·rules·cycles·schema·deps 결과를 바꾼다. 대부분은 정점·간선·보존 루트를 더
수확하는 쪽이다. 경로를 그 자리의 이름공간에서 해석하면서 일부 확정 간선은 대상이 바뀐다 — 두 세그먼트 이상의
속성·derive 경로, 아이템 위치 매크로 호출, 같은 이름의 로컬 아이템이 있는 본문 매크로 호출은 매크로로 가고
(`use log::info`처럼 그래프 밖 매크로면 확정 대상이 없다), 자리를 모르는 해석의 대상은 그 모듈에서 보이면 추정
간선으로 남는다. 조건부 `use`·재노출을 거쳐 해석한 간선은 그 `#[cfg]`를 싣고, `#[cfg]`로 갈린 대안 임포트는 둘 다
남아 대안마다 간선이 생긴다. 보존이 좁아지는 곳은 셋이다: 다른 크레이트에서 보이지 않는 예전 대상(proc-macro
크레이트의 비공개 struct)과, 다른 이름공간의 로컬 아이템이나 임포트로 가던 값·타입 경로(글롭이 들인 `fn Foo` 옆
`use crate::types::Foo`(이름 있는 struct)의 `Foo()`는 이제 fn이다), 임포트 표가 수렴하는 동안 거둬진 앞 바퀴의
대상(rustc가 쓰이지 않는다고 경고하는 정점으로 가던 거짓 간선)이다. 그 밖에 거짓 간선을 지워 보존이 좁아지는
곳은 아래 항목마다 적었다(타입 경로의 앞부분, 파일을 찾지 못한 `mod`, 선언 타입의 const 제네릭 매개변수와 표현식 자리,
별칭 제네릭 bound가 크레이트 루트로 넘어가던 해석과 2018 판 앞 `::` bound가 같은 이름의 로컬 모듈로 가던 해석, 2018 판
하위 모듈의 `use` 경로가 크레이트 루트로 넘어가던 해석, 별칭
제네릭 매개변수의 `#[cfg]`, 어느 빌드도 켜지 않는 조건 아래의 `deps` 사용 증거). 반례
말뭉치(크레이트 10개와 zerocopy 0.8.50, 대안 임포트·조건 전파는 크레이트 17개)에서 이름공간·대안 임포트 변경으로
사라진 간선은 어느 빌드에도 없는 tokio 간선 6개(조건이 출발 모듈의 조건과 모순)뿐이다. Rust 라이브러리 호출자를
깨는 변경은 공개 구조체 필드 추가, `modtree::Module::imports`의 타입 변경(`Binding::Alternatives` 포함), `modtree::Module::unresolved_imports`
제거다([0.8 migration](docs/MIGRATING-0.8.md)). CLI 플래그·기본값, 그래프 문서 v1, 순회 문서 v1은 그대로다.

- `[lib] crate-type`을 적은 lib(`cdylib`·`staticlib`·`rlib`·`dylib`)과 proc-macro lib을 수확한다. 이전에는 cargo
  metadata kind가 `lib`이 아니라는 이유로 크레이트가 정점도 limitation도 없이 빠졌고, deps가 그 크레이트가 쓰는
  의존을 unused로 보고했다. derive 매크로는 등록 이름(`#[derive(pm::Hello)]`, `use pm::Hello`)으로도 그 함수 정점에
  닿는다 — 이 이름을 잃으면 deps가 쓰는 proc-macro 의존을 unused로 보고한다.
- impl 본문·시그니처의 `Self` 경로(`Self::f()`·`Self(..)`·`Self { .. }`·`-> Self`)를 self 타입으로 해석한다. 함수 안
  아이템은 바깥 impl의 `Self`를 쓰지 않는다.
- struct·enum·union 필드 타입을 references 간선으로 수확한다. 심볼 레벨 `cycles`는 두 데이터 타입 사이의 필드 참조를
  빼고 본다 — 재귀 데이터 정의는 순환으로 세지 않는다. type·module 레벨 순환과 dead·rules는 그 간선을 쓴다. 서로를
  필드로 담는 데이터 타입 쌍은 type 레벨(타입이 다른 모듈이면 module 레벨) 순환이라 `cycles --level type --strict`가
  새로 실패할 수 있다 — 그 수준에서는 타입 사이의 실제 의존이다.
- 함수 안 아이템(최상위 문장의 중첩 `fn`·지역 `impl`)과 중첩 블록 문장 매크로의 인자를 방문한다. `macro_rules!` 정의
  본문의 경로와 표현식 목록이 아닌 매크로 인자(`json!({..})`) 안의 이름은 추정 간선이 된다. 함수 안 `impl`·`trait`
  메서드의 매개변수는 그 본문에서 같은 이름의 아이템을 가린다.
- 보존 루트: `#[unsafe(no_mangle)]`·`#[unsafe(export_name = "..")]`·`#[cfg_attr(pred, no_mangle)]`, `#[used]`·
  `#[no_mangle]`·`#[global_allocator]` static, impl 메서드의 `#[no_mangle]`, `#[panic_handler]`. 이전에는 Rust 2024
  판 FFI export가 전부 unreachable이었다.
- self 타입이 워크스페이스 밖인 impl(`impl Tr for String`, blanket impl, `impl Tr for &Local`)의 본문을 버리지 않는다.
  확정 간선은 impl이 선언된 모듈이 소유해 rules·cycles가 그 모듈의 의존으로 본다. 구현한 워크스페이스 트레이트가
  그 메서드를 선언했으면 선언 메서드가 본문이 부르는 곳으로 가는 추정 간선(도달성 전용)과 트레이트로 가는
  references 간선을 갖는다 — 트레이트 모듈이 impl 모듈에 의존하는 것처럼 보이지 않는다. 그런 impl 블록 수를
  limitation으로 싣는다.
- `<T as Tr>::m()`은 `T`의 impl 메서드로, `<T>::m()`과 값으로 넘긴 연관 함수(`.map(T::new)`)는 `T`의 같은 이름
  메서드로 간선을 잇는다. 호출이 아니라 값으로 쓴 `<T>::X`·`<T as Tr>::m`(`let f = <T as Tr>::m;`)도 같은 규칙이다 —
  `<T>::X`가 같은 이름의 모듈 아이템으로 읽히지 않는다.
- 수확하지 않는 example·test·bench 타깃 수를 limitation으로 싣는다.
- `deps` 텍스트 출력이 normal 의존의 종류를 `(kind: )` 대신 `(kind: normal)`로 쓴다. JSON은 그대로다.
- isthmus 공유 적합성 벡터를 `c76e105`로 다시 벤더링하고 `sql-relations.json`을 더했다. SQL 관계 이름 단위 테스트는
  손으로 옮긴 사본 대신 벤더링한 벡터를 읽는다.
- 모듈 임포트 표가 타입·값·매크로 이름공간을 rustc처럼 나눈다. 글롭(`use m::*`)은 대상 모듈의 이름을 이름공간마다
  따로 들이고, 명시 `use`와 로컬 아이템은 같은 이름공간의 글롭만 가린다. 명시 `use a::x`는 `a`에서 `x`가 차지한
  이름공간을 모두 들인다. 이전에는 이름당 바인딩이 하나라, `fn harvest`와 `use crate::harvest::{self}`가 함께 있는
  모듈을 자식이 `use super::*`로 들이면 모듈이 빠져 `harvest::f()`가 풀리지 않았고, 글롭이 들인 `fn shared` 옆의
  `use crate::other as shared`가 그 함수까지 가렸다 — 그 경로로만 쓰는 아이템이 `dead`에 unreachable로 나왔다.
  자기 분석 dead의 알려진 2건이 사라져 `scripts/self-dead.expected`가 비었다. 호출·값 경로는 값, 타입 자리·구조체
  리터럴은 타입, 매크로 호출은 매크로 이름공간을 먼저 보고, 그 이름공간에 묶인 것이 없으면 예전처럼 찾는다. 문법을
  모르는 매크로 인자 토큰은 자리를 모르는 해석이다. 글롭 대상(`use a::b::*`의 `b`)은 타입 이름공간에서 찾는다 —
  `fn harvest`와 `use crate::harvest`가 함께 있는 모듈의 `use super::harvest::*`가 fn을 잡아 아무것도 들이지 않았다.
  이름공간을 정하지 못한 명시 `use`(외부 크레이트·std 경로, 매크로가 등록한 derive 이름 — `pub use
  zerocopy_derive::Unaligned`)는 같은 이름의 로컬 아이템이나 이름공간이 정해진 임포트를 어느 자리에서도 이기지
  않는다(rustc는 그런 공존을 E0255·E0252로 거부하니 그 `use`는 다른 이름공간에 있다) — `pub trait Unaligned` 옆의
  그런 `use`가 있어도 값 자리·매크로 토큰의 `Unaligned`는 trait이다. 그래서 `pub use crate::split_at::SplitAt` 뒤에
  `pub use zerocopy_derive::SplitAt`이 와도 trait이 가려지지 않는다 — 이전에는 소스 순서상 뒤의 것이 이겨 글롭으로
  들인 모듈의 `impl SplitAt for ..`가 풀리지 않았다. `#[cfg]`로 갈린 대안 임포트(`#[cfg(feature = "pl")] use
  crate::pl::Condvar;`와 `#[cfg(not(..))] use std::sync::Condvar;`)는 실제로는 같은 이름공간이라 위 근거가 닿지
  않는다(rustc가 둘을 한 빌드에서 보지 않을 뿐이다). 이때도 소스 순서와 무관하게 워크스페이스 쪽이 이긴다(이전에는
  뒤의 것이 이겼다). 그 이름을 쓰는 본문 간선(`Condvar::new()` 호출 등)은 `uses` 간선처럼 워크스페이스 쪽 임포트의
  cfg를 싣는다(아래). 그런 `use`는 지금처럼 같은 이름의 글롭은 모두 가린다.
  라이브러리 호출자용 `modtree::Module::imports`의 타입이 바뀌고(`PerNs<Binding>` — 이름공간을 정하지 못한 칸은
  `undetermined`) `unresolved_imports`가 빠졌다([0.8 migration](docs/MIGRATING-0.8.md)).
- 속성·derive 인자·아이템 위치 매크로 호출의 경로를 매크로 이름공간에서 해석한다. 다른 크레이트의
  `#[derive(pm::Hello)]`는 proc-macro 크레이트에 같은 이름의 struct가 있어도 `#[proc_macro_derive(Hello)]` 함수로
  간다. 이전에는 그 struct(proc-macro 크레이트는 매크로 말고는 내보낼 수 없다)로 이어져 derive 함수 대신 struct에
  거짓 사용 간선이 붙었다 — 그 경로로만 살아 있던 struct는 이제 `dead`에 나올 수 있다. 크레이트 안의
  `Hello { .. }`·`-> Hello`는 그대로 struct다. 매크로 경로(속성·derive 인자·매크로 호출)를 자리를 모르게 해석한
  대상이 다르고 그 모듈에서 보이면 추정 간선으로 남긴다(대개 이름공간 분리 전의 대상이다) — `mylib`이 trait
  `Hello`와 `pub use mylib_derive::Hello`를 함께 내보내면 `#[derive(mylib::Hello)]`의 확정 간선은 derive 함수,
  trait은 추정 간선이라 `dead`가 trait을 새로 보고하지 않는다(derive 펼침은 대개 그 trait을 구현한다).
  `use crate::logging::info`(워크스페이스 매크로) 옆 로컬 `fn info`가 있는 모듈의 `info!()`도 확정 간선은 매크로, 그
  fn은 추정 간선이다. `use log::info`처럼 그래프 밖 매크로여도 로컬 fn은 확정 대상이 아니다 — 아래.
- 같은 이름공간에 같은 이름을 들이는 서로 다른 임포트 둘(명시 `use` 둘, 글롭 둘)을 둘 다 남긴다. rustc는 한
  빌드에 그런 둘을 두지 않으므로(E0252, 글롭 이름은 쓰면 E0659) `#[cfg]`로 갈린 다른 빌드의 것이다 —
  `#[cfg(unix)] use crate::unix::Sys;`와 `#[cfg(windows)] use crate::windows::Sys;`, 플랫폼 글롭 둘(`#[cfg(unix)]
  pub use self::unix::*;`), 모듈 별칭 둘(`use linux as platform;`·`use bsd as platform;`). 이전에는 소스 순서상
  뒤의 것만 남아 다른 빌드의 대상과 그 경로로만 쓰는 아이템이 `dead`에 거짓으로 나왔다(rustix 1.1.5의 리눅스
  `ioctl::linux::compose_opcode`와 상수 10개 — `--target x86_64-unknown-linux-gnu`에서도). 이제 그 이름을 거친 경로는
  대안마다 간선을 얻고 간선은 각 임포트의 조건을 싣는다 — `--target`·`--exclude-tests`는 그 빌드에 없는 임포트를
  거친 간선을 지운다. 한 모듈의 `use T as _` 여럿(명시든 글롭으로 들인 것이든)도 모두 `uses` 의존 증거로
  남는다(syn 2.0.119의 `syn::error`가 `PunctExt`를 잃어 `dead --retain-public`에 거짓으로 나왔다). 같은 정점을
  들이는 명시 `use` 둘은 글롭처럼 약한 조건으로 합친다. 같은 칸에서 해석되는 임포트와 해석되지 않는 임포트(std
  경로)가 만나면 소스 순서와 무관하게 해석되는 쪽이 남는다 — `#[cfg(feature = "pl")] use extdep::Mutex;` 뒤의
  `#[cfg(not(..))] use std::sync::Mutex;`가 외부 크레이트 사용 증거를 지워 `deps`가 쓰는 의존을 unused로 냈다.
- 같은 갈림이 `use`와 다른 바인딩 사이에 있어도 둘 다 남긴다. 자기 `#[cfg]`를 단 명시 `use`는 같은 칸의 글롭을
  가리지 않는다 — `use a::*;` 옆 `#[cfg(test)] use a::f;`의 `f()`는 조건 없는 간선이고, `use real::*;` 옆
  `#[cfg(test)] use mock::Clock;`의 `Clock::now()`는 두 대안이다. 이전에는 명시 `use`가 늘 글롭을 가려 테스트가 아닌
  빌드에서 쓰이는 `real::Clock::now`가 `dead`에 나왔다(이 브랜치의 앞 머리에서는 `a::f` 간선에 `cfg(test)`가 붙어
  `--exclude-tests`·`--target`이 `a::f`를 냈다). 글롭 임포트의 조건이 그 `use`의 조건을 함축하면(`#[cfg(feature =
  "x")] use a::*;` 옆 `#[cfg(feature = "x")] use b::f;`) 둘은 늘 함께라 지금처럼 가린다. 남는 글롭 쪽은 자기 조건을
  그대로 싣는다(명시 `use` 조건의 부정을 더하지 않는다 — 그 조건의 빌드에서도 남는 간선이다). 모든 선언이
  `#[cfg]`를 단 로컬 아이템(`#[cfg] mod` 포함) 옆의 같은 이름공간 명시 `use`는 그 아이템이 없는 빌드의 대안이다 —
  `#[cfg(feature = "x")] fn sum()` 옆 `#[cfg(not(feature = "x"))] use scalar::sum;`의 `sum()`, `#[cfg(feature = "x")]
  mod imp` 옆 `#[cfg(not(..))] use crate::other as imp;`의 `imp::f()`는 두 정점을 부른다(이전에는 로컬 아이템만이라
  기본 빌드에서 쓰이는 `scalar::sum`·`other::f`가 `dead`에 나왔다). 글롭 이름은 로컬 아이템 옆에 합법적으로 있으면서
  가려지기만 하므로, 아이템의 선언이 하나이고 글롭 대상이 스스로 조건부가 아닐 때만 그 조건의 부정(`not (..)`)을 달고
  대안이다 — `#[cfg(unix)] fn sys`와 `#[cfg(not(unix))] fn sys`처럼 선언이 여럿이면 모든 빌드를 덮을 수 있어 대안이
  아니다. 글롭이 보이는 빌드에 늘 아이템이 있거나(같은 `#[cfg(feature = "x")]`) 아이템이 없는 빌드에서 같은 칸의 명시
  `use`가 글롭을 가리면(`#[cfg(not(unix))] use crate::b::sys;` 옆 `#[cfg(unix)] fn sys`) 역시 대안이 아니다. 대안을 거친
  간선의 조건이 쓰는 자리·출발 아이템·그 조상 모듈의 조건과 글자로 모순이면(`#[cfg(unix)] fn run`이
  `#[cfg(not(unix))] use crate::plat::sys;`를 거침, tokio의 `#[cfg(all(test, loom))] mod mocked` 안에서
  `not(all(test, loom))` 쪽으로 가는 간선) 어느 빌드에도 없는 간선이라 지우고 그 수를 limitation("edges were left out
  because their #[cfg] conditions contradict ...")으로 싣는다 — 지우지 않으면 거짓 순환이 됐다(tokio module 레벨 순환이
  9a79ce5와 같은 1로 돌아왔다). 그런 대안 임포트를 self 타입으로 쓴 impl(`impl Sys { .. }`)은 대안마다 수확해 메서드 정점이 대안 타입 아래에
  그 임포트의 조건을 달고 생기고, 트레이트 경로로 쓴 impl(`impl plat::Tr for X`)은 대안마다 implements 간선을 낸다
  — 하나만 이으면 다른 빌드의 메서드·트레이트가 거짓 unreachable이었다(`--target` 리눅스가 리눅스에서 쓰이는 것을
  냈다). routes는 아직 대상 하나다.
- 임포트 표를 수렴시키는 동안 앞 바퀴의 해석이 거둬지면(글롭이 아직 펼쳐지지 않아 크레이트 루트로 넘어간 `pub use
  foo::bar`) 빈 표에서 다시 쌓는다 — 명시 `use`와 글롭 대상은 수렴한 표로 해석하고 글롭이 펼치는 이름만 새로 쌓은
  뒤, 지금 표로 다시 수렴시켜 거두는 것이 없으면 끝이다(재노출 사슬이 길면 되풀이한다 — 상한 32번, 넘으면 남은 모듈
  수를 "may keep stale re-export targets" limitation으로 싣는다). 거둔 대상이 서로를 글롭으로 들이는 모듈 사이에 남아
  거짓 확정 간선(rustc가 쓰이지 않는다고 경고하는 루트의 `foo::bar`로 가는 call)이 되던 것을 고쳤다 — 그 거짓
  간선으로만 살아 있던 아이템은 이제 `dead`에 나온다. 2015 판 크레이트에서는 거두지 않는다 — 그 판의 `use` 경로는
  크레이트 기준이라 거둔 쪽이 제 대상일 수 있는데 이 해석기는 2018 판 규칙으로 푼다. 루트가 아닌 모듈의 `use` 경로가
  크레이트 루트가 선언한 이름으로 시작하는 2015 판 크레이트를 세어 "edition-2015 crates have `use` paths that edition
  2015 resolves from the crate root ..." limitation으로 싣는다(그 경로로만 쓰는 아이템을 `dead`가 낼 수 있다 —
  9a79ce5부터 그랬고 이제 알린다). 반례 말뭉치 17개에서는 다시 쌓은 크레이트가 없다.
- 조건부 `use`·재노출·글롭을 거쳐 해석한 간선이 그 `#[cfg]`를 싣는다 — 본문(호출·참조·구조체 리터럴·매크로)·시그니처·
  필드 타입·속성 간선과, 조건부 재노출을 `use`한 모듈의 `uses` 간선이다. `#[cfg(feature = "pl")] use
  crate::pl::Condvar;` 옆의 `Condvar::new()`는 `feature = "pl"` 아래의 `call`이고, `#[cfg(test)] use crate::fake::Clock;`
  을 거친 간선은 `--exclude-tests`가 지운다. 이전에는 `uses` 간선만 조건을 싣고 본문 간선은 조건 없는 확정 간선이라
  `--target`·`--exclude-tests`가 그 빌드에 없는 임포트를 거친 간선을 지우지 못했다. 아이템이 이미 같은 조건을 달면
  간선의 조건 표기는 그대로다. 조건 없이 돌린 결과에서는 간선이 그대로 남는다.
- 매크로 자리에서 이름공간을 정하지 못한 `use`(그래프 밖 매크로 `use log::info`, `use std::println`)가 같은 이름의
  로컬 fn·trait이나 이름공간이 정해진 타입·값 임포트를 이긴다 — 그것들은 매크로가 될 수 없다. `fn info` 옆
  `use log::info`의 `info!()`가 로컬 fn으로 가는 확정 `call` 간선이 되어(rustc는 그 fn을 미사용으로 경고한다), 그 fn이
  호출자를 다시 부르면 `cycles --level symbol --strict`가 거짓 순환으로 실패했다. 이제 로컬 fn은 추정 간선이라
  `dead`는 그대로이고 cycles·rules에서 빠진다(`--deps`면 확정 간선은 `log` 크레이트 정점으로 간다). 반례 말뭉치
  17개에서는 바뀐 간선이 없다.
- 타입 경로를 거친 호출(`T::new()`, 튜플 배리언트 `E::V(1)`, derive가 만든 `T::default()`)이 타입 자체로도
  references 간선을 단다 — 호출이 아닌 경로(`E::W`, `.map(T::new)`)는 이미 그랬다. 이전에는 메서드에만 잇거나
  (배리언트·derive 연관 함수는 메서드 정점이 없어) 아무 간선도 없어서 그렇게만 쓰는 struct·enum이 `dead`에
  unreachable로 나왔다(rustc는 그 경로를 타입의 사용으로 보고 경고하지 않는다). 앞부분은 타입 아이템일 때만 잇는다 —
  타입 이름공간에 묶인 것이 없으면 해석이 다른 이름공간으로 넘어가, `use std::process;` 옆 로컬 `fn process`의
  `process::exit()`·`let f = process::exit;`나 원시 타입 경로 `u32::MAX` 옆 `fn u32`가 그 fn으로 확정 간선을 냈다
  (값 경로는 이 릴리스 전부터 — rustc가 경고하는 fn이 `dead`에서 빠졌고, 같은 이름 재노출 옆 `env::var(..)`는 거짓
  심볼 순환이 됐다). 앞부분이 모듈이면(매크로가 만든 `m::generated()`) 타입 간선도 `m` 안 같은 이름 메서드 후보도
  잇지 않고(호출이 아닌 `let f = m::gen;`도 `m` 안 타입의 같은 이름 메서드를 잇지 않는다 — 거짓 심볼 순환이 됐다), 파일이
  없는 `mod gone;`(지운 파일)은 대상이 아니다 — 그 유령 경로로 가는 간선이 생겼었다. 그런 경로는 "path references could
  not be resolved"로 센다. 앞부분이 타입인 경로는 그 타입의 같은 이름 메서드를 이었거나 그 이름의 워크스페이스 메서드가
  없으면(`E::V(1)`, `D::default()`) 세지 않고, 같은 이름 메서드가 있는데 잇지 못하면(트레이트 기본 메서드를 타입으로 부른
  `S::d()`, 타입 별칭을 거친 `A::new()` — `dead`가 그 메서드를 낼 수 있다) 센다. 실제 참조라 type·module 레벨 `cycles`가 그 간선을 쓴다 — 반례 말뭉치 17개에서 순환 수는
  그대로이고 ra_ap_hir_ty의 type 레벨 큰 강연결 요소가 5개 커졌다.
- 이름 없는 상수(`const _: () = assert!(..);`)가 보존 루트다 — 컴파일러가 늘 평가하고 rustc는 그것도 그 초기식이
  쓰는 아이템도 미사용으로 경고하지 않는다. 이전에는 정적 단언과 그 안에서만 쓰는 const fn·상수가 `dead`에
  나왔다(zerocopy·rustix·ra_ap_hir_def·ra_ap_hir_ty에서 루트가 된 `const _` 72개, rustix `I64_MAX_STR_LEN`, zerocopy
  `pointer::is_zeroed` — 모두 rustc 경고 없음). 테스트 빌드에만 있는 것(자기나 조상 모듈의 `#[cfg]`가 test 없이
  거짓)은 `#[test]` 함수처럼 `--tests`일 때만 루트다. 그런 루트만 있는 lib은 `--retain-public` 안내 limitation에서
  여전히 루트 없는 크레이트로 센다. 블록 안에 중첩한 아이템(`fn`·`struct`·`impl`)의 간선은 함수 안 아이템처럼 그
  상수가 소유해, rustc가 중첩 아이템만 따로 미사용으로 보는 경우에도 닿은 것으로 남는다 — 초기식이 부르는 중첩
  `const fn`은 rustc도 쓰인 것으로 보니 간선을 떼지 않고, 그런 `const _` 루트 수를 "N `const _` retention roots contain
  nested items ..." limitation으로 싣는다.
- self 타입이 워크스페이스 밖인 impl(`impl Tr for String`)이 구현한 워크스페이스 트레이트의 선언 메서드는 impl이
  재정의하지 않은 기본 메서드까지 트레이트로 references 간선을 갖는다 — `impl T1 for u8 {}` 옆 `1u8.t1()`이 기본
  메서드에만 닿아 `T1`이 unreachable이었다(rustc는 쓰인 트레이트 아이템의 트레이트를 쓰인 것으로 본다). 재정의가 자기
  `#[cfg]`만 달면(`#[cfg(unix)] fn m`) 기본 메서드 간선도 둔다 — 그 조건이 거짓인 빌드에서는 기본 구현이 쓰인다(이전에는
  `--target` windows가 쓰이는 트레이트를 냈다). 트레이트
  경로가 `#[cfg]`로 갈린 대안 임포트를 지나면 대안 트레이트마다 대신 소유 본문(추정 간선)과 그 간선을 두고 임포트의
  조건을 싣는다 — 이전에는 대상 하나만 이어 기본 `dead`와 `--target` 리눅스가 리눅스에서 쓰이는 트레이트를 냈다.
  확정 간선은 impl 모듈이 한 번만 소유한다. 라이브러리 API에 `graph::Vertex::is_anonymous_const`와
  `modtree::ModTree::unloaded_mods`(파일을 찾지 못한 `mod` 선언 경로)가 더해졌다.
- 파일을 찾지 못해 싣지 않은 `mod` 선언(`#[cfg(windows)] mod imp;`처럼 `#[cfg]` 뒤의 것, 빌드 스크립트가 만드는 파일,
  수확이 따르지 않는 `#[cfg_attr(unix, path = "..")]`)을 "N mod declarations were not loaded because their file was not
  found ..." limitation으로 센다. 이전에는 셈 없이 조용했고, `#[cfg]`를 단 선언은 "modules behind #[cfg] were included
  without feature evaluation"으로 실린 것처럼 셌다 — 그 셈은 이제 실은 모듈만이다. 그런 모듈로 가는 `uses` 간선(정점
  없는 경로 — 반례 말뭉치에서는 rustix 1.1.5의 `rustix::backend`로 가는 90개)을 내지 않는다.
- 타입 별칭 우변(`type A = B;`)과 별칭 제네릭의 bound·기본값·`where` 절·const 기본값(`pub type Result<T, E = Error>
  = ..`의 `Error`)을 별칭 정점에서 나가는 `references` 간선으로 수확한다 — 별칭은 우변 타입의 다른 이름이라
  `A { .. }`·`A::V(..)`·`x: A`는 우변 타입을 쓴다. 이전에는 별칭 정점에 간선이 없어 별칭으로만 쓰는 타입이 `dead`에
  unreachable로 나왔고(rustc는 경고하지 않는다 — ra_ap_hir_def의 `pub type BlockId = BlockIdLt<'static>;` 뒤
  `BlockIdLt`, zerocopy의 `CastError` 같은 별칭 뒤 `ConvertError`), 의존 크레이트를 별칭에서만 쓰는 크레이트(`pub
  type Mine = Option<dep::Shared>;`)에서 `deps`가 그 의존을 unused로 보고했고(`cargo check`는 그 의존 없이
  컴파일되지 않는다), 별칭이 다른 모듈의 타입을 가리키는 의존이 rules·cycles에서 빠졌다. 간선은 별칭 선언과 거쳐 온
  임포트의 `#[cfg]`를 싣고, `#[cfg]`로 두 번 선언한 별칭은 선언마다 자기 우변을 가리킨다(`--target`은 그 빌드에서
  쓰이지 않는 쪽만 낸다). 별칭의 타입 매개변수(`type GA<T> = G<T>`의 `T`)는 같은 이름의 모듈 아이템이 아니다. 심볼
  레벨 `cycles`는 별칭을 데이터 타입으로 보아 별칭을 거친 재귀 데이터 정의(`type Link = Option<Box<Node>>;`·`struct
  Node { next: Link }`)를 순환으로 세지 않는다. type·module 레벨은 이 간선을 쓴다 — 서로를 가리키는 별칭과 타입은
  type 레벨 순환이고 둘이 다른 모듈이면 module 레벨 순환이며, 모듈 상수를 가리키는 별칭(`type Arr = [AE; LEN];`)은
  상수가 모듈로 접혀 그 모듈과 순환일 수 있다(같은 필드를 가진 struct처럼). 그래서 `cycles --level type`·`--level
  module`의 `--strict`가 새로 실패할 수 있다. `deps`는 어느 빌드도 켜지 않는 조건 아래 별칭(`#[cfg(any())] type
  Never = never::X;`)을 사용 증거로 쓰지 않는다(아래 `deps` 항목). trait·fn·impl
  제네릭의 bound·기본값과 impl 연관 타입(`type Item = Y;`)은 수확하지 않는다(struct·enum·union의 것은 아래 항목).
- 선언 타입(필드·별칭 우변과 제네릭·fn과 메서드 시그니처)의 경로를 rustc처럼 자리대로 푼다. 표현식 자리(배열 길이
  `[u8; N]`, 중괄호 인자 `Buf<{ N }>`, 별칭의 const 기본값)는 값 이름공간이 먼저다 — 이전에는 타입 이름공간부터 찾아,
  `use super::k::N;`(상수)과 `struct N`이 함께 있는 모듈의 `[u8; N]`이 그 struct로 갔다(쓰이는 상수가 `dead`에
  나오고, 쓰이지 않는 struct가 빠졌다). 둘러싼 선언의 const 제네릭 매개변수와 이름이 같은 한 세그먼트 경로는 그
  매개변수다 — 표현식 자리에서는 늘, 맨 제네릭 인자(`Buf<N>`)에서는 그 이름의 타입이 보이지 않을 때다(rustc는 맨
  인자를 타입 이름공간 다음 값 이름공간에서 찾고, 거기서는 매개변수가 모듈 아이템을 가린다 — `Vec<N>` 옆 `struct N`은
  그 struct다). 이전에는 `struct Buf<const N: usize> { a: [u8; N] }`·`struct F<const N: usize> { b: Buf<N> }`·
  `fn f<const N: usize>(a: [u8; N])`·impl의 const 매개변수를 쓰는 메서드 시그니처가 같은 이름의 모듈 아이템(`struct N`,
  `const N`)으로 거짓 references·signature 간선을 달아 rustc가 경고하는 그 아이템이 `dead`에서 빠졌다 — 이제 `dead`가
  그 아이템을 낼 수 있다. const 매개변수가 아닌 맨 인자(`Buf<SIZE>`)는 그대로 모듈 상수다. 라이브러리 API:
  `harvest::DeclRef`에 자리 `slot`(새 `harvest::DeclSlot`)이 더해졌다([0.8 migration](docs/MIGRATING-0.8.md)).
- 위 두 항목의 반례 말뭉치 17개 결과(main 대비): 새 간선 280개(모두 별칭에서 나가는 references — 우변 268·제네릭
  bound·기본값 12), 잃은 간선 0, 자리 규칙으로 바뀐 간선 0, 정점 ID·그래프 limitation·`deps` 같음. 새로 낸 dead 0,
  사라진 dead는 기본 23·`--tests` 19·`--retain-public`·`--tests --retain-public`·리눅스·windows 각 2. 심볼·module 레벨
  순환은 그대로이고, type 레벨은 강연결 요소가 커지거나 합쳐져 99개에서 97개가 됐다(ra_ap_hir_ty에는 별칭
  `DeconstructedPat`·`WitnessPat`·`MatchArm`과 그 별칭을 시그니처에 쓰는 `MatchCheckCtx`의 순환 하나가 새로 생겼다).
- struct·enum·union 제네릭 매개변수의 bound·기본값·`where` 절을 그 타입에서 나가는 `references` 간선으로 수확한다 —
  별칭에 쓰던 규칙(`push_generics`) 그대로다. `struct D<const N: usize = DEF>`의 `DEF`, `struct W<T> where T: OnlyWhere`의
  `OnlyWhere`, `enum En<T: OnlyBound>`의 `OnlyBound`, `struct Bind<T: Assoc<Out = Lit>>`의 `Assoc`·`Lit`처럼 그
  자리에서만 이름 붙는 상수·트레이트·타입이 `dead`에 unreachable로 나왔다(rustc는 경고하지 않는다 — 반례 말뭉치에서는
  tokio `util::linked_list::Link`(`LinkedList<L: Link>`), rowan `api::Language`·`ast::AstNode`). 의존 크레이트를
  bound에서만 쓰는 크레이트(`struct S<T: dep::Tr>`)에서 `deps`가 그 의존을 unused로 보고했다. 제네릭 매개변수는 같은
  이름의 모듈 아이템을 가린다(`struct S<T: Clone>` 옆 `struct T`, const 매개변수 `N` 옆 `const N`은 rustc처럼 dead로
  남는다). 간선은 아이템의 `#[cfg]`와 거쳐 온 임포트의 조건을 싣고, `#[cfg]`로 두 번 선언한 struct는 선언마다 자기
  bound를 가리킨다. 제네릭 매개변수 자신의 `#[cfg]`(`struct P<#[cfg(unix)] X: UnixOnly, #[cfg(windows)] X: WinOnly>`)는
  필드의 것처럼 그 간선의 조건에 더한다 — 별칭 제네릭도 같다(그 조건을 버리면 `--target` 리눅스가 쓰이지 않는 `WinOnly`를
  내지 못한다). bound·기본값·where 절에서 선언 모듈에 묶이지 않은 첫 세그먼트는 크레이트 루트의 같은 이름 아이템으로
  넘어가지 않는다 — 하위 모듈의 `I: Iterator`·`F: FnMut() -> Result<u8, io::Error>`는 prelude의 것이다. 넘어가면 크레이트
  루트의 `trait Iterator`(rustc가 쓰이지 않는다고 경고한다)를 살리고, 루트의 `type Result<T>`로 가는 간선이 거짓 module
  순환 `crate ↔ retry`를 만들었다. 별칭 제네릭에도 같은 규칙이라, 하위 모듈 별칭의 `T: Clone` 옆 크레이트 루트 `trait
  Clone`을 이제 `dead`가 낸다(rustc도 경고한다). bound의 앞 `::`는 판을 따른다(경로 세그먼트가 버리는 앞 `::`를 따로
  싣는다) — 2015 판 크레이트의 `T: ::Tr`·`T: ::m::MTr`은 크레이트 루트 경로라 크레이트 루트에서 찾고(같은 이름의 하위
  모듈 아이템이 아니다), 2018 판 이후의 `T: ::dep::Tr`은 외부 크레이트만 찾는다(선언 모듈의 같은 이름 `mod dep`이
  아니다 — 그렇게 이으면 rustc가 경고하는 그 모듈의 트레이트를 살렸다). 필드·별칭 우변·시그니처 경로는 그 넘어가기를
  그대로 쓴다(2015 판 `use` 의미에서 온 기존 해석). 라이브러리 API: 0.8에서 새로 생긴 `harvest::DeclRef`에 그 구분인
  `root_fallback`과 `leading_colon`이 더해졌다([0.8 migration](docs/MIGRATING-0.8.md)). type·module 레벨에서는 bound도 의존이라, struct가 bound로 이름 붙이는 트레이트의 기본 메서드가
  그 struct를 쓰면(`struct Node<V: Visitor>`와 `fn visit(&self, n: &Node<Self>) { .. }`) 새 순환이 생길 수 있다 — 이
  경우는 심볼 레벨 순환이 아니다. 기본값은 심볼 레벨 사용이기도 해서, `struct Holder<const N: usize = DEF>`와
  `const DEF: usize = make();`, 본문이 `Holder`를 이름 붙이는 `const fn make`는 심볼 레벨 순환 `DEF -> Holder -> make`가
  된다(`cycles --level symbol --strict`가 새로 실패할 수 있다). trait의 제네릭·supertrait·연관 타입 bound, fn·impl
  제네릭은 아직 수확하지 않는다.
- 선언 타입(필드·별칭·제네릭·시그니처)의 표현식 자리에서 값으로 풀리지 않는 경로의 앞부분이 타입 아이템이면 그 타입으로
  간선을 단다 — 연관 상수 `[u8; OnlyAssoc::K]`, 배리언트 캐스트 `fn sig(x: [u8; E::B as usize])`, const 연관 함수
  `[u8; Sz::len()]`, `<S as Tr>::K`, 별칭의 const 기본값 `{ AlD::D }`. 연관 상수·배리언트는 정점이 없어 이전에는 아무
  간선도 없었고, 그렇게만 쓰는 타입이 rustc 경고 없이 `dead`에 나왔다. 앞부분 판정은 본문의 타입 상대 경로와 같다
  (`is_prefix_type` — 다른 이름공간으로 넘어간 해석, 예를 들어 `use std::f64;` 옆 `fn f64`의 `f64::DIGITS`는 잇지
  않는다). 본문과 달리 모듈 앞부분(매크로가 만든 `m::G`)은 잇지 않고, 앞부분 타입 아래 메서드(`Sz::len`)도 잇지 않는다
  (선언 간선은 메서드 색인을 보지 않는다 — 그 메서드는 다른 곳에서 부르지 않으면 dead에 남는다). 앞부분이 `#[cfg]`로
  갈린 임포트를 지나면 대안마다 그 조건을 단 간선이다. 같은 경로를 나눠 쓰는 두 선언(`enum E2`와
  `#[allow(non_upper_case_globals)] const E2`)은 본문의 `E2::V`처럼 둘 다 추정 간선을 받는다 — 경로만으로 이름공간을
  가르지 못하는 기존 정체 규칙이다.
- `deps`가 어느 빌드에서도 켜지지 않는 조건 — 타깃·feature·프로필과 무관하게 거짓인 `#[cfg(any())]`·`#[cfg(false)]`·
  `#[cfg(not(all()))]`, `all(feature = "x", any())`, 그런 조건의 모듈 안 — 아래의 경로를 사용 증거로 쓰지 않는다
  (`graph::Document`의 crate 안 `without_never_enabled`). rustc는 그 코드를 컴파일하지 않아 그것만으로 쓰인 의존을 `-W unused-crate-dependencies`로
  경고하는데, 이전에는 필드·별칭·본문·bound 어디서든 그런 경로가 그 의존을 쓰인 것으로 만들어 미사용 의존이 limitation
  없이 사라졌다 — 이제 `unused`에 나오고 `deps --strict`가 실패할 수 있다. 타깃·feature 조건(`#[cfg(windows)]`,
  `#[cfg(feature = "x")]`, `any(feature = "x", any())`)과 `cfg_attr`가 붙이는 `cfg`(`#[cfg_attr(all(), cfg(any()))]`)는
  여전히 평가하지 않아 그 아래에서만 이름 붙인 의존은 쓰인 것으로 센다(쓰인 쪽으로 기운다).
- 위 세 항목(struct·enum·union 제네릭, 선언 표현식 자리, `deps`)의 반례 말뭉치 결과(main `0235808` 대비 — 5차와 같은
  크레이트 17개에 petgraph 0.8.3·winnow 1.0.4·indexmap 2.14.2·futures-util 0.3.34·regex-automata 0.4.19를 더한 22개):
  새 간선 308개(모두 struct 제네릭 bound·기본값의 references — hashbrown 113(`A: Allocator = Global`)·petgraph 92·
  winnow 73·rowan 9·ra_ap_hir_ty 8·zerocopy 5·clap_builder 4·ra_ap_hir_def·regex-automata·syn·tokio 각 1). 표현식 자리
  규칙만으로는 17개 모두 그래프가 바이트 단위로 같았다. 잃은 간선 0, 정점 ID·그래프 limitation 같음. `deps`는 22개 모두
  같다 — 어느 빌드도 켜지 않는 조건 아래에서만 쓰인 의존도, 매개변수 `#[cfg]`·크레이트 루트로 넘어가던 bound도 말뭉치에는
  없었다(그 셋은 fixture로 확인했다: 매개변수 조건이 있는 bound는 `--target`마다 rustc와 같고, 하위 모듈 bound의
  `Iterator`·`Default`·별칭 bound의 `Clone`은 rustc처럼 크레이트 루트 트레이트를 dead로 내고, `#[cfg(any())]` 아래에서만
  쓰인 의존은 rustc `-W unused-crate-dependencies`처럼 unused다). 새로 낸 dead 0, 사라진 dead는 `--tests` 6(rowan
  `api::Language`·`ast::AstNode`, winnow `error::StrContext`·`StrContextValue`(`ContextError<C = StrContext>`), petgraph
  `graphmap::NodeTrait`, tokio `util::linked_list::Link`)·`--retain-public`·`--tests --retain-public`·리눅스·windows 각
  1(tokio `Link`). 심볼(48)·type(155)·module(55) 레벨 순환은 수와 구성원 모두 그대로다. 바뀐 셈: zerocopy module
  레벨 note의 추정 간선 수가 267에서 266(추정 간선뿐이던 `zerocopy::wrappers → zerocopy`가 `MaybeUninit<T:
  KnownLayout>` bound로 확정이 됐다), `--target`의 "cfg-gated edges kept"가 clap_builder 880 → 882·petgraph 805 →
  808·winnow 1012 → 1049(windows 1011 → 1048), winnow `--tests`의 외부 트레이트 impl 메서드 셈 68 → 72(새로 닿은 타입의
  메서드).
- 문서: README·README.ko 그래프 모델이 두 데이터 타입 사이의 필드 간선을 심볼 레벨 `cycles`는 빼고 type·module
  레벨은 세는 근거를 나란히 적는다 — 심볼 레벨은 어느 코드가 재귀하는지, type·module 레벨은 그 단위를 계층으로
  나눌 수 있는지를 묻는다.
- CI: `semantic-lint` 잡이 `--features semantic`으로 clippy를 돌리고, test 잡이 자기 분석 dead 결과를 알려진 목록
  (`scripts/self-dead.expected`)과 대조한다(`scripts/verify-self-dead.sh`). 커버리지 잡의 `taiki-e/install-action`을
  v2.90.3(`cfdb7ed`)으로 올렸다(dependabot PR #55와 같은 핀).

### 병렬 리뷰(2026-12-26) 수정

네 모델 감사가 재현한 Critical·High와 합의된 P0/P1을 고친다. 공통 원칙은 둘이다: 증명하지 못한 것을 확정
사실(`dynamic: false`, 확정 간선)로 내지 않고, 읽지 못한 것은 조용히 버리지 않고 limitation으로 센다. 같은 소스에서
dead·cycles·rules·deps·schema·routes 결과가 바뀔 수 있다 — 항목마다 방향을 적었다.

- **자식 프로세스·git**: change-impact와 reach·`graph --out`이 git 실행기를 하나(`gitexec`)로 쓴다. 저장소를 고르는
  환경 변수(`GIT_DIR`·`GIT_INDEX_FILE`·`GIT_WORK_TREE`·`GIT_CONFIG_KEY_n` 등 `git rev-parse --local-env-vars` 목록)를
  지우고, 시스템·사용자 설정과 모든 전송·lazy fetch를 끈다. 이전에는 pre-commit hook에서 돌린 change-impact가 사용자의
  index에 base 트리를 써 건드리지 않은 파일이 base 내용으로 커밋됐고, 링크드 worktree의 HEAD가 detach됐다.
  `--working-tree`는 index와 두 커밋 트리의 gitlink를 먼저 세어 서브모듈이 있으면 시작 전에 거부한다(이전에는 서브모듈의
  filter 명령을 돌린 뒤에 거부했다). reach는 git이 고른 작업 트리가 `--dir`의 조상이 아니면 revision을 싣지 않고
  `revision-unverified`로 알린다. 모든 자식(git·cargo·rustc·rustup·MCP 재실행)은 기한(`RUSTOGRAPH_SUBPROCESS_TIMEOUT_SECS`로
  조정)과 표준 출력 256 MiB·표준 오류 1 MiB 상한 안에서 돌고, 넘으면 죽이고 회수한다 — FIFO를 가리키는
  `include.path` 하나가 CLI와 MCP 서버를 무기한 세우지 못한다.
- **`routes --role server`**: axum·actix 평가기가 블록마다 스코프를 쌓고 문장을 순서대로 걷는다. 서빙 지점에서 그
  시점의 값을 기록하므로 서빙 뒤에 다시 묶은 라우터가 서빙된 것으로 나오지 않고, `if`·`match`·반복·`unsafe`·클로저·
  `tokio::select!` 안의 등록을 가지마다 평가한다(값이 갈리면 `route-coverage:`). 함수 안의 `const`·`let`·매개변수·블록
  `use`가 모듈의 같은 이름을 가린다. 테스트 전용 판정은 cfg를 평가한다 — `#[cfg(not(test))]` 운영 코드를 버리지 않고,
  `#[cfg]`로 갈린 동명 상수·임포트·함수는 하나를 고르지 않는다. 함수 안의 `#[cfg]` 상수는 선언이 하나이고
  테스트 밖에서 늘 참일 때만 값이 된다(`#[cfg(unix)] const P` 하나도 확정하지 않는다). 모듈·연관 상수와 static도
  증명할 때만 값이 된다 — 조건이 테스트 밖에서 늘 참이거나, 그 이름의 조건부 선언들이 모든 빌드를 나눠 가짐이
  증명되고 모두 같은 리터럴이며 그 이름의 조건부 임포트 대안이 없어야 한다. `#[cfg(windows)] const PATH` 옆 `#[cfg(not(windows))] use defaults::PATH;`는
  `/win`으로 확정하지 않고 동적 사실과 `route-coverage:`로 남긴다. 같은 이름을 `#[cfg(test)]`와
  `#[cfg(not(test))]`로 갈라 선언한 모듈은 테스트 선언의 라우트·상수·임포트를 싣지 않는다. actix에서 가지마다 다른
  `App`(`if debug { app = App::new(); }`)은 후보의 등록을 모은 App 하나로 잇고 한계를 남긴다 — 뒤의 공통 등록이
  사라지지 않는다. 분기가 이어지면 합친 App 하나를 계속 쓴다(분기마다 목록을 복사해 견주지 않는다) — 다시 쓰는
  App은 합치는 자리에서 한 이름만 가리키는 것뿐이라, `if z { let tmp = a; a = b; b = tmp; }`로 맞바꾼 두 App의 등록이
  한 그룹으로 섞이지 않는다. 합친 App으로 이어진 App이라도 다른 가지가 그대로 들고 있다가 뒤에서 다시 쓰면 살아 있는
  App이다 — `if z { a = a.route("/early", ..); } else { a = if y { a } else { App::new() }; }` 뒤의 등록과 `if z {} else
  if x { 맞바꿈 }` 뒤의 두 App이 가지 순서와 무관하게 남는다. 다른 이름으로 옮긴 App(`let mut b = a;`, `b = a;`,
  `let mut b = a.route(..);`, 가지의 값으로 옮긴 `let mut b = if y { a } else { App::new() };`)은 옛 이름의 것이
  아니다 — 옮긴 뒤 `b`를 가지마다 갈아 대입해도 `a`의 App이 미들웨어
  없는 서버 하나로 더 나오지 않는다(같은 자리의 등록이 `strict`와 `optional` 두 사실로 나왔다). 한 가지에서만 옮겨도
  같다(`if x { b = App::new(); } else { b = a; }`) — 옮기지 않은 가지가 `a`를 제 이름으로 서빙하거나 이어 쓸 때만
  `a`의 App이 따로 남는다. 값을 옮기지 않는 자리(`let _ = a;`·`_ = a;`·`let ref r = a;`·`&a`, App 빌더가 아닌 메서드
  호출 `a.type_id()`)는 App을 옮기지 않는다 — 그 뒤 `a.route(..).wrap(..)`가 앞선 등록까지 감싼다. 블록의 `#[cfg]` `use`는 감싸는 함수·문장·모듈의 조건과 함께 본다 — 어느 빌드에도 없는
  선언(`#[cfg(not(windows))] fn` 안의 `#[cfg(windows)] use`)은 무시하고, 일부 빌드에만 있는 선언이 묶은 이름은 바깥
  값으로도 임포트로도 확정하지 않는다(동적 사실과 `route-coverage:`). `#[cfg(test)]`가 붙은 `match` 팔의 등록은 읽지
  않는다. axum 메서드 필터 상수(`on(FILTER, h)`)는 경로 상수와 같은 증명 규칙이다 — `const`와 `static`을 한 이름의
  선언으로 함께 보고, 증명하지 못하면 `ANY`와 `route-coverage:`다(`#[cfg(windows)] const FILTER = GET` 옆
  `#[cfg(not(windows))] static FILTER = POST`가 `GET`으로 확정됐다). 조건부 선언이 둘 이상이라는 것은 증명이 아니다 —
  경로·메서드 필터 상수 모두, 조건 없는 선언이 있거나 조건들이 모든 빌드를 나눠 가짐이 증명될 때(`cfg(X)`와
  `cfg(not(X))`, 그것을 더 쪼갠 분할)만 값을 확정한다(`#[cfg(windows)]`·`#[cfg(target_os = "android")]` 두 선언은
  linux의 값을 말하지 않는다 — **`unix`·`windows`처럼 나머지 빌드를 남기는 쌍의 같은 값도 이제 dynamic·`ANY`다**). actix 매크로
  핸들러의 `symbol.usr`은 그래프에 실제로 있는 정점 ID다 — `#[cfg]`로 갈린 모듈의 핸들러는 선언별 ID(`api::@…::h`)로
  나와 `reach --roots-from`이 `root-not-found`(종료 64)로 끝나지 않는다. 정점을 찾지 못한 핸들러는 usr 없이 낸다.
  같은 파일을 두 모듈로 실으면 클로저 핸들러의 usr는 읽은 모듈의 것이다. 평탄화 예산을 넘으면
  `route-template-expansion-capped:`를 낸다.
- **`routes --role client`**: 테스트 전용 상수는 버리고, `#[cfg]`로 값이 갈리거나 `static mut`인 상수는 접지 않고
  `pathAnchor: base`와 limitation으로 남긴다. 지역 클로저·fn·매개변수·블록 `use`가 임포트한 API 이름을 가린다. 래퍼 메서드
  호출은 실제로 가는 메서드를 먼저 정한다(고유 메서드 우선, 트레이트 구현이 여럿이면 세지 않고 limitation). 수정
  추적은 읽기 전용 메서드 목록 밖의 모든 호출을 수정으로 본다. URL 파서가 거부하는 완전한 리터럴은 보낼 수 없는
  요청으로 센다 — 괄호 안이 IPv6 주소가 아닌 host(`[1]`)와 0번 포트도 같다. 읽지 못한 매크로가 HTTP 클라이언트를
  언급하면 센다. 함수 안의 `#[cfg]` 상수와 갈린 모듈 선언은 서버 쪽과 같은 규칙이다. 함수 래퍼는 호출이 처음 해석된
  함수로 맞춘다(블록 안의 `use crate::other::send;`가 가리킨 `send`를 루트의 래퍼 `send`로 읽지 않는다). `&mut self`나
  `&mut T` 매개변수를 패턴으로 푼 이름(`let Api { base } = self; base.pop();`)이 바꾼 필드는 접지 않는다 — `let alias =
  self;`·`let alias = &mut *self;`처럼 별칭을 거쳐도 같다. `#[cfg(test)]`가 붙은 문장(`#[cfg(test)] let url = …;`)은 읽지
  않고, 그 밖의 조건이 붙은 `let`은 값을 모르는 이름으로 묶는다. 모듈·연관 상수의 `#[cfg]`는 서버 쪽과 같은 증명 규칙을
  따른다(증명하지 못하면 `pathAnchor: base`와 limitation). 블록의 상수는 같은 블록에서 뒤에 적힌 아이템을 본다(`const
  TARGET: &str = URL;` 뒤의 `const URL`). 이름은 어휘 깊이 순으로 푼다 — 안쪽 블록의 `use crate::send;`가 바깥 함수의
  매개변수 `send`를 가린다. 블록의 `#[cfg]` `use`는 감싸는 함수·문장·모듈의 조건과 함께 본다 — 어느 빌드에도 없는
  선언은 무시하고, 일부 빌드에만 있는 선언이 묶은 이름은 풀지 않고 `route-call-coverage:`(… bound by a block `use`
  that only some builds compile)로 센다. `#[cfg(test)]`가 붙은 `match` 팔은 읽지 않는다. 패턴으로 꺼낸 이름을 다른
  지역 이름으로 옮겨 받아 바꿔도(`let Api { base } = self; let alias = base; alias.pop();`) 그 필드는 접지 않는다 —
  `if`·`match`·블록의 값으로 받은 이름(`let alias = if flag { base } else { return };`)도 같고, 이름을 거치지 않고 그
  식을 곧바로 바꿔도(`(if flag { base } else { return }).pop()`, `&mut *(..)` 인자) 같다. 참조 캐스트를 거쳐도
  같다(`(base as &mut String).pop()`). 값을 복사해 만든 것(`base.clone()`·`to_owned()`·`to_string()`·
  `String::from(base)`)은 별칭이 아니다 — 그 복사본을 바꿔도 필드는 그대로 접는다. 가지의 값을 모을 때 테스트
  전용 `match` 팔(`#[cfg(test)] true => base`)은 뺀다. 트레이트의 테스트 전용
  기본 메서드는 읽지 않고, 테스트 전용 문장·`match` 팔 안의 수정은 운영 값을 지우지 않는다. `#[cfg]`로 갈린 문자열
  상수는 조건들이 모든 빌드를 나눠 가짐이 증명될 때만 값을 확정한다(선언이 둘이라는 것만으로는 아니다).
  같은 파일을
  두 모듈로 실으면 그 파일의 호출은 모듈마다의 함수가 소유한다. 긴 메서드 사슬의 수신자 타입은 고리마다 한 번만
  푼다(12,000고리에 100초가 걸렸다). 공백뿐이거나 제어 문자·줄 구분자(U+2028·U+2029 포함)가 든 `--service`와 래퍼
  `service`는 사용 오류(2)다 — isthmus가 그런 문서를 통째로 거부한다.
- **`schema`**: 문서 주석을 읽지 않고, 맥락 없는 리터럴은 SQL 문장 머리로 시작할 때만 받는다("Failed to delete file
  from disk"가 테이블 `disk`를 만들었다). 보간 자리·이어 붙는 경계에 닿은 이름(`logs_{t}`)은 동적 사실이다. `WITH …
  UPDATE`와 데이터 변경 CTE의 쓰기 대상을 낸다. `use sqlx::query`는 적힌 모듈·블록 안에서만 이름을 묶는다 —
  같은 이름의 매개변수와 `let`이 그 이름을 가리고, `let`은 초기식 뒤부터 가린다. SQL 동사로 시작하는 영어 문장
  ("Select an item from the list")은 SQL이 아니다 — 같은 모양의 암묵 별칭(`SELECT id userid FROM active_users WHERE
  id IS NOT NULL`)은 `FROM` 뒤에 SQL로만 읽히는 근거(비교 연산자·바인드 자리, `IS [NOT] NULL`, `ORDER BY`·`GROUP BY`,
  `JOIN … ON`, `IN (`, `LIMIT n`)가 있으면 SQL이다. `concat!`·`format!`을 접은 결과에도 바깥 `+` 결합의 경계가 닿는다.
  `concat!`은 안쪽부터 접는다(`concat!(concat!("… FROM event", "s"), "_2026")`은 `events_2026`), 다른 매크로의 인자로 쓰인
  `concat!`도 접은 뒤 읽는다(`format!(concat!("… JOIN logs_", "{}"), t)`의 `logs_`는 동적 사실이다). let 체인의 패턴은 그
  뒤 피연산자부터 이름을 가리고(`if let Some(query) = handler && { query(..); true }`), 다른 경로에서 들여온 같은
  이름(`use crate::other::query;`)은 글롭과 바깥 스코프의 `use sqlx::query;`를 가린다 — 가려진 호출의 리터럴은 맥락
  없는 문자열로 읽는다. 한정 경로의 첫 이름도 같다(`use sqlx as sql;` 아래 블록의 `use crate::other as sql;`이나 지역
  `mod sql`은 그 블록의 `sql::query(..)`를 가린다). 형식 문자열에 보간되는 인자는 제 보간 자리의 앞뒤를 물려받는다 —
  `format!("{}{}", concat!("… JOIN whole", "_arg"), t)`의 `whole_arg`는 `t`와 맞닿은 이름의 앞부분이라 동적 사실이다
  (**정적 `whole_arg`가 사라진다**). `write!`처럼 같은 문법을 받는 매크로, 자리 번호·이름 붙은 인자도 같고, 공백·괄호로
  떨어진 인자는 그대로 정적이다. 형식 문자열의 맨 처음·맨 끝 보간 자리는 바깥 `+`의 경계도 물려받는다
  (`format!("{}", "… JOIN part") + t`의 `part`는 동적 사실이다). 앞 `::`가 붙은 경로는 외부 크레이트다 — `use
  crate::other as sqlx;` 아래의 `::sqlx::query("from real")`은 SQL 인자다. 2015 판 타깃에서는 그 경로를 크레이트
  루트부터 읽는다 — 루트가 `mod sqlx`·`use other as sqlx;`·`extern crate other as sqlx;`로 그 이름을 묶었으면
  `::sqlx::query(..)`는 SQL API가 아니다. 그 크레이트의 `use sqlx::query;`·`use sqlx as db;`도 루트의 이름을 따른다.
  `#[cfg]`가 붙은 선언은 그 빌드에서만 이름을 묶는다(크레이트 루트·모듈·블록 모두) — 어느 빌드에도 없는 선언
  (`#[cfg(any())] mod sqlx {}`)은 무시하고, 테스트 빌드에만 있는 선언(`#[cfg(test)] mod sqlx { .. }`·`#[cfg(test)] use
  crate::mock::query;`)은 테스트 전용 코드(`#[cfg(test)]`·`#[test]` 아이템 안)에서만 가린다. 일부 빌드에만 있는
  선언(`#[cfg(feature = "mock")] mod sqlx { .. }`)이 가린 이름은 어느 쪽인지 모르는 것이라, 그 호출의 인자를 확정한
  관계로도 조용한 누락으로도 두지 않고 동적 사실(`unjoined-dynamic-relations:`)로 남긴다 — 2015 판에서 한 파일을
  실을 수 있는 루트들의 답이 갈리거나 루트 파일을 읽지 못한 경우도 같다(**SQL API가 아니라고 버리던 호출이 동적
  사실이 된다**). 그것만으로 SQL 문장인 리터럴은 전처럼 정적으로 읽는다. **`#[cfg(feature = "pg")] use sqlx::query;`
  옆에 `#[cfg(not(feature = "pg"))] use crate::mock::query;`를 둔 모듈의 `query("…")`는 정적 관계에서 동적 사실로
  바뀐다.** `use sqlx;`로 크레이트 이름을 그대로 들인 뒤의 `sqlx::query(..)`는 SQL 인자다(다른 경로의 임포트로 읽혀
  사라졌다).
  `#[sea_orm(ignore)]`·`#[sqlx(skip)]` 필드는 컬럼이 아니고, diesel `#[sql_name]`과 스키마 한정자가 실제 이름이다 —
  **`table! { public.users .. }`를 가리키는 `users::table`의 채널이 `users`에서 `public.users`로 바뀐다.** `#[path]`로 여러
  모듈이 싣는 파일은 사실을 소유 정점마다 낸다. 제어 문자·앞뒤 공백이 든 정적 이름은 동적으로 낮춘다. 공백뿐인
  `--service`는 사용 오류(2)다. `limitationScopes`는 1,000개·원소 10,000개 안에서만 싣고 넘는 한계는 문서 전체에 건다.
- **수확(harvest)**: 문장에 단 `#[cfg]`가 간선 조건에 실리고, 조건부 `let`은 `not (cfg)`로 바깥 아이템을 남긴다. 함수
  본문 안의 `use`와 블록 지역 아이템이 모듈의 같은 이름을 가린다(거짓 순환과 unreachable이 사라진다). 같은 블록에
  `#[cfg]`로 갈린 같은 이름의 `use`는 선언 순서와 무관하게 모두 제 조건으로 남고, 블록 안의 `use`도 재노출을 제공한
  크레이트의 사용 증거다 — 트레이트를 들여와 메서드로만 쓰거나(`use facade::Ping; 1u8.ping()`) `as _`로 들여와도 같다.
  블록의 조건부 `use`·글롭·지역 아이템은 제 조건에서만 이름을 가리고, 나머지 빌드의 대상은 바깥 스코프에서 찾아 그
  조건으로 잇는다(`#[cfg(test)] use fake::run;` 아래의 `run()`은 `not (test)`로 바깥 `run`에 닿는다). `Type::assoc()`는
  고유 함수가 있으면 그것만 확정으로 잇고(조건부 고유 함수는 그 조건에서만 가린다 — impl을 감싼 모듈의 `#[cfg]`도 그
  조건이다), 트레이트 impl이 여럿이면 추정으로 낮춘다. 글롭이 들이는 이름은 그 모듈의 선언이 있는 빌드에서만
  가린다(`mod mock { #[cfg(test)] pub fn run() {} }`를 `use crate::mock::*;`로 들인 블록의 `run()`은 일반 빌드에서 바깥
  `run`이다). 글롭의 후보는 저마다 제 조건을 갖는다 — 직접 선언한 `#[cfg(test)] pub fn run`의 조건을 같은 이름의
  재노출(`#[cfg(not(test))] pub use crate::prod::run;`)에 달지 않고, 재노출뿐인 이름도 그 조건에서만 바깥 이름을
  가린다. `#[cfg]`를 단 선언이 여럿인 아이템 옆의 글롭 임포트는 선언들이 모든 빌드를 덮지 못할 때 나머지 빌드의
  대상이다(`#[cfg(unix)] fn sys`·`#[cfg(windows)] fn sys` 옆 `use crate::plat::*;` — 선언이 하나일 때만 보던 것을
  넓혔다). 블록의 `use`·아이템과 지역 묶음은 더 안쪽 것이 이긴다 — `let run = || {}; { use crate::prod::run;
  run(); }`의 호출은 `prod::run`이고, 본문의 `use`는 같은 이름의 매개변수를 가린다(같은 블록의 앞선 `let`과 더 안쪽의
  묶음은 여전히 `use`를 가린다). `#[cfg]`가 붙은 `let`의 조건은 그 `let`이 가리는 이름(같은 블록과 바깥)에만 싣는다 —
  더 안쪽 블록의 `use`가 들인 대상은 그 조건과 무관하다. 블록 `use` 경로의 첫 이름은 그 블록과 바깥 블록이 묶은
  이름이 먼저다(`use crate::prod; use prod::run;` — 적힌 순서와 무관하다). 블록의 `use`는 경로가 가리키는
  이름공간에만 이름을 묶는다 — 함수만 들인 `use crate::mock::prod;`는 `use prod::run;`·`prod::run()`의 앞부분
  `prod`(타입 이름공간)를 가리지 않고, 모듈만 들인 `use`는 같은 이름의 함수 호출을 가리지 않는다. 이름공간은 선언마다
  따진다 — `#[cfg(test)] pub mod prod`와 `#[cfg(not(test))] pub fn prod`를 둔 모듈에서 들인 `prod`는 테스트 빌드에서만
  앞부분 `prod`를 가리고, 타입 별칭·트레이트를 들인 `use crate::types::run;`(`pub type run = u8;`)은 `run()` 호출을
  가리지 않는다. 블록이 묶은 이름 하나를 다시 들이는 `use run as go;`(앞의 `use crate::prod::run;`이나 글롭이 묶은
  `run`)는 그 이름이 차지한 이름공간을 모두 잇는다 — 타입 이름공간만 보는 것은 여러 세그먼트 경로의 앞부분뿐이다.
  블록 `use`가 서로를 잇는 사슬은 길이와 무관하게 끝까지 따라간다 — 풀어 둔 결과를 다시 쓰고, 서로를 가리키는
  `use`는 순환으로 알아본다. 상한(겹친 128단계)을 넘은 임포트는 대상을 정하지 않고 풀지 못한 임포트로 센다(풀지
  못한 앞부분을 풀린 것으로 쳐 바깥의 같은 이름으로 잇지 않는다). 글롭이 내는
  앞부분 이름은 그 멤버가 있는 빌드에서만 바깥 이름을 가린다(`mod mock { #[cfg(test)] pub use crate::stub as prod; }`를
  `use crate::mock::*;`로 들인 블록의 `use prod::run;`은 일반 빌드에서 바깥 `prod::run`이다). self 타입을 알아도 이은 간선이
  없으면 이름 팬아웃으로 돌아간다(트레이트 기본 메서드·Deref 대상이 unreachable이었다). 2018 이후 에디션에서 `use`가
  아닌 경로를 크레이트 루트로 넘기지 않는다(프렐류드 `Result`·`drop`이 루트의 같은 이름 아이템에 닿았다). 하위 모듈의
  `use` 경로(모듈의 `use`와 블록의 `use`)도 넘기지 않는다 — 루트에 `mod facade {}`가 있어도 하위 모듈의 `use
  facade::Ping;`은 외부 크레이트라, 재노출을 제공한 의존이 `deps`에서 unused로 나오지 않는다(**루트의 같은 이름
  아이템으로 가던 간선은 사라진다** — 2015 판과 크레이트 루트의 `use`는 그대로다). `impl<T> Ext
  for T`의 `T`를 같은 이름 구조체로 읽지 않는다. 식별자 패턴으로만 쓰인 const와 연관 상수 초기식에 간선을 둔다. 아이템
  위치 매크로 호출은 펼치지 못하므로 건수를 limitation으로 센다.
- **모듈 트리·deps**: 같은 부모가 같은 이름의 모듈을 `#[cfg]`로 갈라 두 번 선언하면 모든 선언의 합집합으로 싣는다 —
  뒤의 선언이 앞의 것을 덮어써 `dead --exclude-tests`가 실제로 도는 함수를 unreachable로 냈다. 인라인과 파일 형태가
  섞여도(`#[cfg(test)] mod api { .. }` 옆 `#[cfg(not(test))] #[path = "prod.rs"] mod api;`) 같다. 갈린 선언 아래의 자식
  모듈은 제 선언의 조건과 기준 디렉터리를 물려받는다 — `#[path]` 선언이 여럿이면 선언마다의 디렉터리다. 인라인으로
  갈린 선언(`#[cfg(test)] #[path = "fake"] mod api { pub mod child; }` 옆 `#[path = "real"]` 선언)도 선언 순서와 무관하게
  `fake/child.rs`와 `real/child.rs`를 따로 읽는다. 갈린 선언의
  아이템과 임포트는 제 선언의 조건을 싣고 이름 표에 오른다: `#[cfg(test)]` 선언의 `pub fn run`이 `#[cfg(not(test))]`
  선언의 `pub use crate::prod::run;`을 가리지 않는다. 재노출을 제공한 직접 의존(`facade::ping()`)은 그 크레이트 루트로 참조 간선을
  받아 `deps`가 unused로 보고하지 않는다.
- **MCP·dead**: JSON 타입이 틀린 도구 인자와 객체가 아닌 `arguments`는 `isError: true`다(이전에는 `"retainPublic":
  "true"`가 false로 읽혔다). 명시적 `null`도 같다 — 기본값을 쓰려면 키를 뺀다. `dead --format json`과 MCP `rustograph_dead`가 문서 단위 limitation을 판정 자신의 것 뒤에
  싣는다 — 텍스트·JSON·MCP가 같은 집합을 낸다.
- **스냅샷·래퍼 파일**: `--graph`는 512 MiB 이하의 정규 파일만 읽는다(FIFO에 무기한 멈추지 않는다). `--wrappers`도
  64 MiB 이하의 정규 파일만 읽는다. 스냅샷의 정점에 없는 root와 끝점이 정점에 없는 간선은 버리고 건수를 limitation으로 싣는다.
- **`--semantic` 캐시·`--target`**: 캐시 키가 내용 해시다(크기가 같고 mtime이 보존된 편집에 적중하지 않는다). `.rs`가
  아닌 `#[path]` 모듈 파일, 상위 디렉터리·`CARGO_HOME`의 `.cargo/config[.toml]`, `rust-toolchain(.toml)`,
  `CARGO_BUILD_RUSTFLAGS`·`CARGO_BUILD_TARGET`·`CARGO_TARGET_*_RUSTFLAGS`, 워크스페이스 루트 밖 로컬 `path` 의존이 키에
  들어간다. `--target`이 의미 엔진과 캐시 키에 닿는다 — 호스트의 해석이 다른 타깃의 확정 간선이 되지 않는다. 캐시는
  심볼릭 링크를 따라 읽거나 쓰지 않고, 상한까지만 읽고, 같은 디렉터리의 임시 파일을 거쳐 쓰며, 새 `.rustograph/`에
  `.gitignore`를 둔다. 캐시는 수확이 실제로 읽은 파일 가운데 키가 못 보는 것을 정점이 없어도 모두 적고 적중 전에
  다시 잰다 — `#[cfg]`로 갈린 `#[path]` 선언의 빈 파일에 함수를 더해도, `#[path]`가 가리킨 없던 파일이 생겨도
  빗나간다. 파일을 찾지 못한 `mod child;`의 후보 경로(`child.rs`·`child/mod.rs`)도 없는 상태로 적어, 키가 훑지 않는
  디렉터리(`src/.generated/`)에 그 파일이 생기면 빗나간다. 키 형식이 바뀌어 이전 캐시는 한 번 빗나간다.
- **스택 안전**: 깊게 중첩된 소스 파일 하나(괄호·단항·이항·메서드 사슬·`else if`·블록·제네릭·인라인 모듈 수만 겹)가
  스택 오버플로(SIGABRT, 종료 134)로 CLI와 MCP 서버를 죽이지 않는다. 바이너리는 분석을 512 MiB 스택 스레드에서 돌리고
  (`cli::run_process`), 구문 중첩이 분석 상한(비용 16,384)을 넘는 파일은 파싱하지 않는다 — 그런 모듈 파일 수를
  limitation으로 세고, `schema`는 `unparsed-sources`로, `routes`는 `route-coverage:`·`route-call-coverage:`로 알리며(크기
  상한을 넘은 파일도 이제 라우트 문서에 적는다 — 이전에는 조용히 빠졌다), `--out`은 기존 출력을 교체하지 않는다.
  분석 스레드를 만들지 못하면 작은 스택으로 돌리지 않고 사유와 함께 종료 2다. 자식 프로세스의 출력 파이프를 읽다
  난 오류는 출력의 끝으로 읽지 않고 실패로 전한다. 라이브러리를 직접 부르는 호출자는 상한만 적용받는다.
- Rust 라이브러리 호출자: `source::Options`에 `target` 필드, `modtree::Module`에 `file_cfgs`·`inline_dir`·`file_dirs`,
  `modtree::ModTree`에 `unread_path_targets`·`probed_mod_files`·`item_bundle_cfgs`, `harvest::Harvest`에
  `conditional_methods`·`item_macros`, `harvest::ModuleDecls`에 `assoc_bodies`, `harvest::ImplBlock`에 `consts`가 생겼다.
  `sem::Engine::load`가 타깃 인자를 받는다. `graph::Document::drop_dangling`이 새로 생겼다
  ([0.8 migration](docs/MIGRATING-0.8.md)).

## [0.7.0] - 2026-11-03

v0.7.0의 아래 변경에는 Rust 라이브러리 호출자를 깨는 공개 구조체 필드 추가가 있다
([0.7 migration](docs/MIGRATING-0.7.md)). CLI 플래그·기본값, 그래프 문서 v1, 순회 문서 v1은 그대로다.

- CI가 잠금 파일을 사용해 semantic feature를 빌드·검증하고, 커버리지 실패의 stderr를 보존한다.
- `Cargo.toml`에 최소 지원 Rust `rust-version = "1.96"`을 선언하고, CI `msrv` 잡이 rustc 1.96.0으로 기본·semantic
  빌드를 `--locked`로 확인한다. 1.96을 정하는 것은 semantic feature다 — 잠근 ra_ap_* 0.0.349는 1.95를 선언하지만
  ra_ap_tt가 1.95에서 불안정한 `std::assert_matches`를 쓴다. 더 오래된 툴체인의 `cargo install`은 컴파일 오류 대신
  요구 버전을 알린다.

- 본문 타입·제네릭 인자·qself·클로저 반환형의 참조를 수확하고, const 표현식 방문과
  타입/const 제네릭 매개변수의 이름 가림을 보존한다.
- 컴포넌트 패턴의 세그먼트 안에서 `*`·`?`를 지원한다. `::` 경계는 넘지 않는다.
- `use a::b::{self}`·`use a::b::{self as x}`가 모듈 `b`를 임포트한다. 이전에는 `b::self`를 찾다 임포트가 사라져
  `b::f()` 호출과 모듈 `uses` 간선이 빠졌다 — 최상위가 아닌 모듈의 함수가 `dead`에 unreachable로 나오고,
  `impact`가 그 호출자를, `rules`·모듈 레벨 `cycles`가 그 의존을 보지 못했다.
- `name::item` 경로의 접두사 `name`을 타입 이름공간으로 해석한다. 로컬 타입 이름공간 아이템(자식 모듈·struct·enum·
  union·trait·type)은 같은 이름의 임포트(글롭 포함)를 이기고, 로컬 이름이 값(`fn`·`const`·`static`)·매크로 아이템뿐이면
  그 이름의 임포트를 따른다. 이전에는 `fn harvest`가 `use crate::harvest`를 가려 `harvest::f()`가 미해석이 됐다.
  한 세그먼트 호출 `name()`은 지금처럼 그 fn이다. 라이브러리 호출자용 `modtree::Module`에 `type_items`가 늘었다
  ([0.7 migration](docs/MIGRATING-0.7.md)).
- 경로 해석이 재노출을 따라간다: 다른 모듈이 `use`로 들인 이름(`pub use inner::Tr`, `pub use inner::*`,
  `pub use inner::deep as shortcut`, 다른 멤버 크레이트 루트의 재노출)을 지나는 경로(`crate::Tr`, `use crate::prelude::*`가
  들인 이름, `crate::shortcut::f()`, `use a::Tr`)를 정의 위치로 해석하고, 글롭은 대상 모듈의 재노출도 펼친다. 이전에는
  그런 임포트·호출·impl의 트레이트 경로가 미해석이라 정의가 `dead`에 unreachable로 나오고 `impact`·`rules`·`cycles`에서도
  빠졌으며, 재노출로 이름 붙인 워크스페이스 트레이트의 impl이 `--retain-external-trait-impls`와 기본 보고서의 계수에서 외부
  트레이트 impl로 분류됐다. 재노출 사슬은 임포트 표가 더 바뀌지 않을 때까지 해석을 되풀이해 풀고(최대 32바퀴, 표는 바퀴마다
  다시 만든다), 그 안에 끝나지 않은 모듈 수는 limitation으로 센다. 라이브러리 호출자용 `modtree::fill_imports_settled`·
  `MAX_IMPORT_PASSES`·`Scope`를 더했다([0.7 migration](docs/MIGRATING-0.7.md)).
- 글롭 임포트(`use m::*`)가 rustc처럼 들이는 모듈에서 보이는 이름만 들인다 — 비공개 아이템·`use`는 선언한 모듈과 그 자손,
  `pub(super)`는 부모와 그 자손, `pub(crate)`는 그 크레이트 안에서만 보인다. 제한 가시성(`pub(..)`)은 가리키는 모듈을
  찾지 못해도 크레이트를 넘지 않고, 2015 판의 `pub(in top)`는 크레이트 기준 경로로 읽는다. 글롭한 모듈 자신
  (`use m::*`의 `m`)은 이름으로 묶지 않고 그 글롭을 쓴 모듈의 `uses` 의존 증거로만 남긴다 — 이전에는 `m`이 그 모듈에서 이름처럼
  해석에 쓰여, 같은 이름의 외부 크레이트 경로(`extdep::Thing`)가 로컬 모듈로 확정될 수 있었다. 이전에는 형제·다른 크레이트의 글롭이 비공개
  `use`와 아이템까지 들여 다른 글롭의 같은 이름을 덮어써, 확정 간선이 엉뚱한 정의로 가고 진짜 대상이 unreachable로 나왔으며
  `rules`가 없는 계층 위반(`ui → db`)을 냈다. 명시 임포트는 해석되지 않는 std 경로(`use std::error::Error`)여도 같은 이름의
  글롭 임포트를 소스 순서와 무관하게 가리고, 그 이름의 해석을 크레이트 루트의 같은 이름으로 넘기지 않는다. 글롭이 펼친
  재노출은 글롭의 `#[cfg]`와 재노출의 `#[cfg]`를 함께 싣는다(`--target`·`--exclude-tests`가 어느 빌드에도 없는 임포트 간선을
  지운다).
- `dead --retain-external-trait-impls`·기본 보고서의 외부 트레이트 impl 계수: 트레이트 경로가 해석되지 않아 implements
  간선이 없는 impl도, 그 이름의 워크스페이스 트레이트가 같은 이름의 메서드를 선언하면 워크스페이스 impl로 보아 보존하거나
  세지 않는다(보존을 줄이는 쪽으로만 틀린다).
- `rules`·MCP `rustograph_rules`: 간선이 정렬되지 않은 문서(`--graph`로 읽은 다른 도구의 문서 등)에서 같은
  `(rule, from, to)`의 간선 종류가 call·references·call처럼 섞여도 같은 기준선 키(`rule|from|to|kind`)의 위반을
  한 번만 보고한다. 이전에는 정렬 키에 kind가 없어 같은 위반이 두 번 나올 수 있었다. 수확한 문서의 결과는 같다.
- `dead --retain-external-trait-impls`·MCP `rustograph_dead`의 `retainExternalTraitImpls`(opt-in): 워크스페이스 밖에서
  선언된 트레이트(`Drop`·`Iterator`·`Display`·`From`·`syn` visitor 등)의 impl 메서드를 self 타입이 닿으면 함께 닿은
  것으로 보고, 그 메서드가 부르는 코드까지 따라간다. `--explain`도 같은 규칙을 쓴다. 워크스페이스 트레이트의 미사용
  impl과 닿지 않는 타입의 impl은 계속 보고한다. 기본 판정은 그대로이고, 기본 `dead` 보고서는 닿는 타입에 붙은 그런
  미도달 메서드 수를 limitation으로 센다(셀 것이 없으면 싣지 않는다). 라이브러리 호출자용 `analysis::DeadOptions`·
  `dead_with_options`·`explain_path_with_options`·`QueryIndex::dead_with_options`를 더했다(기존 함수는 그대로다).
  `DeadOptions`는 `#[non_exhaustive]`라 선택지가 늘어도 호출자가 깨지지 않는다 — `DeadOptions::default()`에서 필드를
  바꿔 만든다.
- `cycles --level module --exclude-nested-modules`(opt-in, CLI): 구성원이 한 모듈과 그 자손뿐인 순환(자식의
  `super::` 호출 등)을 빼고 판정한다(`--strict` 포함). JSON 보고서에는 뺀 수를 `excluded_nested`로 싣는다(없으면 `0`). 형제나
  다른 모듈이 끼는 순환은 계속 보고한다. 기본 판정과 JSON은 그대로이고, 기본 텍스트 출력은 그런 순환이 있을 때 그
  수와 플래그를 `note:` 줄로 알린다. 모듈 레벨이 아니면 사용법 오류다.
- `dead`·MCP `rustograph_dead`: 보존 루트가 하나도 없는 크레이트(main·`#[no_mangle]` 없는 lib)의 unreachable 공개
  아이템 수와 크레이트 이름을 limitation으로 세고, 워크스페이스 밖에서 쓰는 라이브러리라면 `--retain-public`(MCP
  `retainPublic`)을 쓰라고 조건부로 알린다(워크스페이스 안에서만 쓰는 lib이면 그 아이템은 정말 호출자가 없다). 판정과
  종료 코드는 그대로다. 이전에는 lib 크레이트의 첫 `dead`가 공개 API 전부를 unreachable로 내면서 아무 안내가 없었다.

## [0.6.0] - 2026-10-25

### Change analysis

- `change-impact --base REV [--head REV | --working-tree]`와 MCP `rustograph_change_impact`가 실제 변경을
  독립적인 이전/이후 소스 그래프로 연결한다. 삭제·rename의 과거 호출자를 보존하며 staged 삭제 경로를
  현재 캡처에 되살리지 않는다. 파일 전체 seed의 정밀도, 연결된 테스트/진입점 후보, 내용 신선도,
  미해결 경로와 깊이·출력·seed 제한을 결과에 남긴다. 서로 다른 revision의 간선을 섞지 않는다.
- 기존 ordinary impact에도 수확한 한계·provenance·실제 경로의 간선 근거를 보존한다. CLI depth=1과
  MCP depth=0 기본값 및 기존 `truncated`의 출력 개수 의미는 유지한다. 새 공개 Rust 필드의 이행은
  [0.6 migration](docs/MIGRATING-0.6.md)을 따른다. 빈 결과는 안전 판정이나 테스트 생략 허가가 아니다.
- 새 Git 흐름도 로컬 clean/smudge/process 필터·hook·fsmonitor를 실행하지 않는다. 절대 PATH의 Git을
  사용하고 원본 checkout은 수정하지 않는다. 준비 비용과 미검증 범위는 [평가 기록](docs/CHANGE-IMPACT-EVALUATION.md)에 남긴다.

### Security

- `reach`·`impact --format language-traversal`의 `revision` 판독: 분석 대상 저장소의 git 설정이 정한 명령을 더는
  실행하지 않는다. git 호출마다 바로 앞에서 설정된 filter 드라이버(clean·smudge·process)를 모아 빈 명령으로 덮고,
  fsmonitor 훅과 서명 표시를 끄며, 서브모듈 안에서는 git을 띄우지 않는다(서브모듈 저장소의 설정도 실행하지 않는다).
  이름에 `=`·제어 문자·깨진 UTF-8이 들어 덮을 수 없는 드라이버가 있으면 git을 실행하지 않는다. 이전에는 git이 stat
  캐시가 낡은 파일을 다시 읽을 때 `.gitattributes`나 `.git/info/attributes`가 고른 드라이버가 실행됐다. 자세한 내용은
  README의 Security 절에 있다.
- `reach`·`impact --format language-traversal`의 `revision` 판독: git을 `PATH`의 절대 경로 항목(`PATH`가 없으면
  `/bin:/usr/bin`)에서만 찾아 그 절대 경로로 실행한다. git은 `--dir`을 작업 디렉터리로 띄우므로, 이전에는 `PATH`의
  빈 항목이나 `.`·`bin` 같은 상대 항목이 분석 대상 디렉터리 기준으로 풀려 체크아웃에 심은 `git`이 실행됐다(체크아웃
  밖에서 rustograph를 띄워도 같았다). 절대 경로 항목에 git이 없으면 git이 없을 때처럼 `revision`을 싣지 않는다.
- 수확하는 모든 명령(`--graph` 없이 그래프를 만드는 명령과 MCP 서버, MCP `rustograph_deps`)과 `--target`·semantic 캐시
  키의 rustc 프로브: 분석 대상 체크아웃 안에서 실행해도 그 체크아웃의 `.cargo/config.toml`(`build.rustc-wrapper`·
  `build.rustc-workspace-wrapper`·`build.rustc`)과 rust-toolchain 파일이 고른 프로그램을 실행하지 않는다. `cargo`·
  `rustc`·`rustup`은 `PATH`의 절대 경로 항목(`PATH`가 없으면 `/bin:/usr/bin`)에서만 찾아 그 절대 경로로 실행하고,
  툴체인 명령마다 `RUSTC_WRAPPER`·`RUSTC_WORKSPACE_WRAPPER`를 비우고 `RUSTC`를 정해 준다. `PATH`의 `cargo`·`rustc`가
  rustup 프록시면 임시 디렉터리 아래 새 빈 디렉터리에서 rustup에 물은 툴체인으로 `RUSTUP_TOOLCHAIN`도 고정한다.
  사용자가 준 `RUSTUP_TOOLCHAIN`·`RUSTC`는 그대로 쓴다. 이전에는 체크아웃 안에서 띄우면 그 설정이 고른 래퍼·컴파일러·
  툴체인이 실행됐고, `PATH`에 빈 항목이나 `.` 같은 상대 항목이 있으면 체크아웃에 든 `cargo`도 실행됐다. 작업 디렉터리는
  그대로라 source replacement·`[patch]`·레지스트리 설정은 지금처럼 적용된다. 이 보호는 실행할 프로그램의 선택만
  막는다: 체크아웃의 `[env]`도 지금처럼 `cargo metadata`가 띄우는 rustc에 적용되므로, 체크아웃(이나 그 하위
  디렉터리) 안에서 실행하면 그 체크아웃이 `LD_PRELOAD`·`DYLD_INSERT_LIBRARIES` 같은 변수로 자기 라이브러리를 rustc에
  실어 코드를 실행할 수 있다. 신뢰하지 않는 체크아웃은 지금처럼 체크아웃 밖의 작업 디렉터리에서 `--dir`로
  분석한다. 자격 증명 공급자와 `--semantic`의 rust-analyzer가 띄우는 cargo도 이 보호 밖이다 — README의 Security 절.
- `mcp`: 서버가 1 MiB(1,048,576바이트, 줄 끝 제외)를 넘는 요청 줄을 버퍼에 쌓지 않는다. 그런 줄에는 `id`가 `null`인
  JSON-RPC `-32600` 오류로 답하고 그 줄의 나머지를 버린 뒤 다음 요청을 계속 읽는다. 이전에는 줄 길이 상한이 없어
  개행 없는 입력 하나가 서버 메모리를 끝없이 쌓았다.
- `rules`·MCP `rustograph_rules`: `.rustograph.yml`의 `baseline:`이 `--dir` 디렉터리 밖을 가리키지 못한다. 절대 경로,
  `..`로 밖에 나가는 경로, 심볼릭 링크를 따라 밖에 닿거나 대상이 없는 링크를 지나는 경로는 수확·읽기·쓰기 전에
  거부한다. 이전에는 분석 대상 저장소의 설정 한 줄로 `rules --write-baseline`이 저장소 밖 파일을 기준선 텍스트로
  덮어쓰고 중간 디렉터리까지 만들었으며, 밖의 파일을 기준선으로 읽었다. 직접 준 `--baseline FILE`은 실행한 사람이 고른
  경로라 제한하지 않는다. 바뀌는 호출은 아래 Changed 절에 있다.

### Changed

- `reach`·`impact --format language-traversal`: git-lfs처럼 filter로 정규화되던 파일은 git의 stat 캐시가 낡으면 바뀐
  파일로 보여 `revision`을 싣지 않는다(확인하지 못한 깨끗함을 주장하지 않는 fail-safe). 신뢰하는 checkout이면 먼저
  `git status`로 stat 캐시를 새로 고친다. 서브모듈이 있는 작업 트리와 덮을 수 없는 filter 드라이버 이름이 있는 설정은
  `revision`을 싣지 않고 `revision-unverified:` limitation으로 이유를 알린다. `revision`이 필요하면 `--revision`으로 준다.
- `graph --out`: 수확한 그래프를 JSON으로 저장할 때 `--dir` 작업 트리가 깨끗하면 git `HEAD`를 문서의 선택 필드
  `revision`에 기록한다. 그 판독은 순회 `revision`과 같은 판정·같은 git 격리로 `--dir`에서 git을 실행한다. 문서 버전은
  1 그대로이고(값이 없으면 키가 빠진다), 수확한 그래프를 표준 출력으로 낼 때와 Mermaid에는 싣지 않으며,
  `graph --graph`는 입력의 값을 JSON 출력(표준 출력과 `--out` 모두)에 그대로 옮긴다. 추적하지 않는 스냅샷을 작업 트리
  안에 두면 다음 `graph --out`에서 트리가 바뀐 것으로 보여 기록이 빠진다 — 스냅샷은 작업 트리 밖이나 git이 무시하는
  경로(`.rustograph/` 등)에 둔다.
- `reach`·`impact --format language-traversal`의 `--graph`: 현재 git `HEAD` 대신 스냅샷이 기록한 `revision`을 쓰고 git을
  실행하지 않는다. 기록이 없거나(옛 스냅샷, 수확한 그래프의 표준 출력을 리디렉트해 만든 스냅샷, 깨끗함을 확인하지
  못한 트리에서 저장한 스냅샷) `--revision`과 같은 규칙을 어기면 `revision`을 싣지 않고 `revision-unknown:` limitation을
  단다. 이전에는 옛 스냅샷에 현재 `HEAD`를 붙여 stale 분석을 최신처럼 보이게 했다. 필요하면 `--revision`으로 준다.
  `graphRevision`은 스냅샷의 `revision`을 빼고 해시한다(같은 커밋의 스냅샷과 새 수확이 같은 값이다).
- `schema`: SQL 리터럴의 관계 판독이 계열 생산자 공통 규칙을 따른다. 같은 `;` 문장의 CTE 이름(인용하지 않은 이름은
  대소문자 없이 비교), 함수 인자 괄호 바로 안의 `FROM`(`EXTRACT`·`TRIM`·`SUBSTRING` 등), `IS [NOT] DISTINCT FROM`의
  피연산자를 relation-use로 내지 않는다 — isthmus가 이 이름들을 선언과 잇지 못해 거짓 `relation-use-without-decl`
  error를 냈다. 그 자리의 자리표시자·문자열 때문에 나던 `dynamic` 사실과 `unjoined-dynamic-relations` 수도 준다. 규칙이
  문장 단위라 자기 본문에서 같은 이름의 실제 테이블을 읽는 CTE(`WITH users AS (SELECT * FROM users …)`)는 그 사용도
  내지 않는다.
- 수확하는 모든 명령: 작업 디렉터리나 그 조상의 rust-toolchain 파일을 쓰지 않았으면 그래프 문서와 `deps`·`schema`·
  `routes` 문서에 `toolchain-file-ignored:` limitation을 단다 — 그 파일이 고르던 툴체인 대신 rustup이 그런 파일 없는
  곳에서 고르는 툴체인으로 `cargo metadata`를 돌렸다는 뜻이다. 프로젝트 툴체인이 필요하면 `RUSTUP_TOOLCHAIN=<channel>`을
  준다. rustograph 자신의 rustc 프로브(`--target`, semantic 캐시 키)도 cargo와 같은 rustc(사용자가 준 `RUSTC` 포함)를
  쓴다.
- **Breaking**: 수확하는 모든 명령: `PATH`의 `cargo`·`rustc`가 rustup 프록시이고 `RUSTUP_TOOLCHAIN`을 주지 않았는데
  rustup이 빈 임시 디렉터리에서 툴체인을 답하지 못하거나(기본 툴체인 없이 체크아웃의 rust-toolchain 파일에만 기대던
  환경 등) 임시 디렉터리의 조상에 rust-toolchain 파일이 있으면, 분석이 `RUSTUP_TOOLCHAIN`·`RUSTC`를 직접 주라는 오류로
  끝난다. 체크아웃의 rust-toolchain 파일이 고르던 툴체인이어야 매니페스트를 읽을 수 있는 프로젝트(nightly 전용
  `cargo-features` 등)는 고정한 툴체인의 `cargo metadata`가 실패해 분석도 실패한다 — 그 오류 끝에 툴체인 파일을 쓰지
  않았다는 사실, `cargo metadata`를 돌린 툴체인 이름, `RUSTUP_TOOLCHAIN=<channel>` 안내가 붙는다. 이전에는 체크아웃
  안에서 띄우면 그 툴체인 파일을 따라 돌았다.
- `query`·`impact`, MCP `rustograph_query`: `--depth 0`(`depth: 0`)이 MCP `rustograph_impact`와 같이 깊이 제한 없는
  전체 폐포(`--max`까지)를 뜻한다. 이전에 CLI `query`·`impact`와 MCP `rustograph_query`는 같은 `depth: 0`,
  `truncated: false`로 빈 결과를 내 의존자가 없는 것처럼 보였다. 보고 `depth`는 0 그대로이고 기본 깊이도 그대로다(1,
  MCP `rustograph_impact`는 0). 순회 형식의 `--depth 0`(상한 128)과 라이브러리 `analysis::query`·`analysis::impact`의
  0(이웃 없음)은 바뀌지 않았다.
- **Breaking**: `graph`·`cycles`·`dead`·`rules`·`deps`·`query`·`impact`·`paths`·`search`·`mcp`가 쓰지 않는 플래그와
  남는 위치 인자(예: `cycles --out`, `query --format`, `paths --role`, `dead --level`, `deps --out`, `query ID EXTRA`)를
  조용히 무시하지 않고 사용법 오류(종료 2)로 거부한다. 이전에는 무시하고 0으로 끝났다(`cycles --out`은 파일을 쓰지
  않았다). 그래프를 읽는 명령은 `--dir`·`--graph`와 공유 플래그(`--deps`·`--tests`·`--retain-public`·`--semantic`·
  `--no-cache`·`--focus`·`--target`·`--exclude-tests`)를 계속 받는다. `impact --format`은 `language-traversal`만 받는다.
- **Breaking**: MCP `rustograph_deps`(`mcp --graph`): `--dir` 워크스페이스가 스냅샷의 `workspace`와 같은 디렉터리일
  때만 답하고(심볼릭 링크 표기도 같은 디렉터리로 본다), 다르거나 스냅샷에 절대 경로 `workspace`가 없으면 isError로
  답한다. 이전에는 다른 저장소의 보고서를 isError 없이 답했다. 스냅샷이 기록한 경로에서는 `cargo`를 실행하지 않는다.
  `--dir`을 스냅샷의 워크스페이스로 주거나 `--graph` 없이 띄운다.
- **Breaking**: `query`·`impact`·`search`의 `--max`(MCP `max`)는 10,000, `query`·`impact`의 `--depth`(MCP `depth`)는
  64, `paths`의 `--max`(MCP `max`)는 1,024, `--budget`(MCP `budget`)은 1,000,000까지다. 넘는 값은 조용히 깎지 않고
  CLI 사용법 오류(종료 2)와 MCP isError로 거부한다. 이전에는 그대로 받아서 `paths` 호출 하나가 메모리를 수 GB까지
  썼다. `--depth 0`은 여전히 깊이 제한 없음이고, 기본값과 순회 형식의 상한은 그대로다. MCP `tools/list` 입력 스키마가
  상한을 `maximum`으로 싣는다.
- `paths`(MCP `rustograph_paths` 포함): 탐색 상태를 경로 복제 대신 40바이트 칸으로 둬, 같은 예산에서 메모리가 약
  1/7, 시간이 약 1/3이다(출력 같음).
- **Breaking**: `rules`·MCP `rustograph_rules`: `.rustograph.yml`의 모르는 키(`components:` 대신 쓴 `component:` 같은
  오타), `components`에 없는 컴포넌트를 가리키는 `deps`·`deny`·`signature` 키, 컴포넌트가 하나도 없는 설정(빈 파일,
  `components: {}`)을 설정 오류(종료 2, MCP isError)로 거부하고 원인을 알린다. 이전에는 오타 하나로 규칙이 꺼진 채
  `rules --strict`가 0 위반·종료 0으로 통과했다. 키만 검사하므로 목록에는 지금처럼 컴포넌트 이름이나 모듈 패턴을 쓴다.
- **Breaking**: `rules`·MCP `rustograph_rules`: 설정의 `baseline:`은 설정 파일 디렉터리 기준 상대 경로로 `--dir`
  디렉터리 안이어야 하고, 어기면 수확 전에 설정 오류(종료 2, MCP isError)다 — 막는 경로는 위 Security 항목에 있다.
  안에 머무는 `..`(`--config sub/.rustograph.yml`의 `../base.txt`)는 된다. `--dir` 밖 `--config`(`--config /dev/stdin`
  포함)의 상대 `baseline:`도 이제 오류다 — 그런 기준선은 `--baseline FILE`로 준다. `baseline:`에 `..`가 있으면
  `rules --write-baseline`의 "wrote baseline" 줄이 정규화한 경로를 보인다.
- 그래프를 수확하는 명령(`graph`·`cycles`·`dead`·`rules`·`query`·`impact`·`paths`·`search`·`reach`·MCP 등): 수신자 타입을
  모르는 메서드 호출 `x.m()`의 이름 팬아웃이 고유·트레이트 선언 메서드를 호출 크레이트, 같은 패키지의 lib, 그 크레이트가
  의존하는 크레이트(전이, 종류 전부 — dev·build와 기본 feature가 켜지 않는 optional 의존 포함)에서만 고른다. 트레이트
  impl 메서드는 지금처럼 워크스페이스 전체에서 고른다. 같은 이름 메서드가 전부 닿을 수 없는 호출은 간선 없이 새
  limitation으로 센다. 이전에는 의존 관계가 없는 크레이트의 같은 이름 메서드로도 추정 간선을 내 `dead`가 그런 메서드를
  살아 있다고 보고했다 — 이제 추정 간선과 fan-out 계수가 줄고, `dead`가 그런 메서드를 unreachable로 보고할 수 있다.
  `--semantic`이 타입으로 풀지 못한 호출도 같다. `cargo metadata`가 resolve 그래프를 주지 않으면 좁히지 않는다.
- 같은 명령: 좁힌 뒤에도 같은 이름 후보가 4,096개를 넘는 호출은 간선 없이 limitation으로 센다 — 그런 호출로만 닿는
  메서드는 `dead`가 unreachable로 보고하고, 그 호출자는 `query`·`impact`·`reach`에 나오지 않는다. 그 limitation은
  그래프 문서와 함께 `dead --format json`과 MCP `rustograph_dead` 보고서의 `limitations`에도 실린다(`dead` 텍스트에는
  한 번 나온다). 실제 저장소에서는 걸리지 않는 안전 상한이다(rust-analyzer 27크레이트에서 가장 넓은 호출이 후보
  544개).
- `schema`·`routes`의 `--out`: 입력 보호 목록을 만들 때 워크스페이스를 다시 읽고 파싱하는 대신 문서를 만든 수확의
  입력을 쓴다(8만 줄 합성 워크스페이스에서 시간 −26~−41%, 최대 RSS −25~−30%, 출력 같음). `graph --out`·
  `rules --write-baseline`의 보호 목록은 같은 소스 파일을 정점마다 싣지 않아, 기존 출력을 덮어쓸 때 경로 확인이 정점
  수가 아니라 파일 수에 비례한다(rust-analyzer 5크레이트 스냅샷 덮어쓰기 0.275 → 0.084초, 출력 같음).
- 그래프를 읽는 명령의 `--focus`(`graph`·`dead`·`cycles`·`reach`·`impact --format language-traversal`·MCP 등): 포커스가
  버린 보존 루트와 포커스 경계를 넘는 의존 간선(contains 제외, 추정 간선 포함) 수를 limitation 한 문장("--focus
  dropped N retention roots and M dependency edges that cross the focus boundary; …")으로 알린다. 그래프 문서,
  `dead`·`cycles` 텍스트, 순회 문서, MCP summary가 싣고, `dead --format json`과 MCP `rustograph_dead` 보고서의
  `limitations`에도 실린다. 이전에는 포커스 밖의 루트·호출자를 잃은 `dead`·`impact`·`reach` 결과가 한계 표시 없이
  완전한 답처럼 나왔다. 버린 것이 없으면 싣지 않는다. 포커스 순회 문서의 `graphRevision`은 그 문장만큼 달라진다.
  완전한 결과는 `--focus` 없이 얻는다.
- 그래프를 만드는 모든 명령: 모듈·크레이트 정점의 `generated`가 같은 파일의 아이템·impl 메서드 정점과 같은 규칙을
  쓴다 — 파일 앞 10줄 가운데 한 줄에 `@generated`·`auto-generated`·`autogenerated`가 있거나 `generated`와
  `do not edit`가 함께 있으면 참이다(대소문자 무시). 이전에는 모듈 정점이 `do not edit`만 있어도 참이고
  `autogenerated`에는 거짓이라 같은 파일의 모듈과 함수가 서로 반대일 수 있었다. 이제 `generated` 없는 `DO NOT EDIT`
  파일(두 낱말이 다른 줄에 있는 파일 포함)의 모듈 정점은 거짓, `autogenerated` 파일의 모듈 정점은 참이다.
- 수확하는 모든 명령(`graph`·`dead`·`rules`·`deps`·`routes`·MCP 등): 64 MiB를 넘는 모듈 파일(`mod` 파일·크레이트
  루트)을 읽지 않는다. 그 모듈·크레이트 정점은 남고 그 파일이 선언하는 아이템과 하위 모듈은 빠지며, 그래프 문서
  limitation이 그런 파일 수를 센다("N module files larger than 64 MiB were not read; …"). 이전에는 상한 없이 통째로
  읽어(1 GiB sparse 파일에 최대 RSS 약 2 GB) 정상 Rust면 모두 파싱하고 아니면 종료 2였다. 그런 파일이 있는 동안
  `--out`은 기존 출력의 교체를 거부한다(새 경로·표준 출력에는 쓴다). `schema`는 그 파일을 `unparsed-sources`로 세고,
  `routes`·`deps`·`dead --format json`은 그 limitation을 싣지 않는다.
- `rules --format sarif`: `artifactLocation.uri`가 로컬 절대 경로 대신 Cargo 워크스페이스 루트 기준 상대 URI다
  (`uriBaseId: "%SRCROOT%"`, `/` 구분자, RFC 3986 퍼센트 인코딩 — `:`도 인코딩한다). 루트의 절대 경로는 어디에도
  싣지 않는다(`originalUriBaseIds` 없음). 루트 밖 파일(루트를 벗어나는 `#[path]` 모듈 등)의 위반은 location 없이
  message 끝에 " (location omitted: the file is outside the workspace root)"를 붙인다. 이전에는 정점 위치의 절대 경로를
  인코딩 없이 그대로 실어, 올린 결과에 로컬 경로가 남고 `#`·공백·`C:\` 경로가 깨졌다. `--graph`는 스냅샷이 기록한
  워크스페이스 루트가 기준이다.
- 그래프를 수확하는 모든 명령: 수확이 함수 본문 구문 트리를 복제하지 않고 파싱한 트리에서 빌린다(출력 같음 —
  rust-analyzer 5크레이트 `graph --level symbol` 최대 RSS 523 → 350MB).
- **Breaking**(Rust 라이브러리): 일부 호출자의 소스 호환이 깨진다 — `graph::Document`의 새 pub 필드 `revision`,
  `harvest::Harvest`·`cargo_meta::Package`·`sem::Stats`(semantic feature)의 새 pub 필드, `harvest::ImplBlock<'a>`와
  `BodyItem.body`(`exprs` 대신 새 `harvest::Body<'a>`), `ModuleDecls.impls`·`harvest::impls`의 수명. struct literal로
  만들거나 전 필드를 분해하거나 `exprs`를 읽던 코드는 `docs/MIGRATING-0.5.md`의 "Rust library callers"를 따른다.
  `config::load_file`·`config::load`는 위 `rules` 설정 검증을 함께 하고, `Config` 역직렬화가 모르는 키를 거부한다.
  `config::resolve_baseline`이 새로 생겼다.

## 0.5.0 이하

이 파일은 v0.5.0 발행(2026-10-13) 뒤에 생겼다. 그 전 릴리스의 변경 내용은 GitHub Release 노트에 있다
(날짜는 발행 시각의 UTC 날짜).

- [0.5.0](https://github.com/ictechgy/rustograph/releases/tag/v0.5.0) - 2026-10-13 — Rust 라이브러리 호출자를 깨는
  변경(`Document::view`·`analysis::dead`가 `Result`를 돌려준다, [0.5 migration](docs/MIGRATING-0.5.md))
- [0.4.1](https://github.com/ictechgy/rustograph/releases/tag/v0.4.1) - 2026-10-01
- [0.4.0](https://github.com/ictechgy/rustograph/releases/tag/v0.4.0) - 2026-09-30
- [0.3.0](https://github.com/ictechgy/rustograph/releases/tag/v0.3.0) - 2026-09-25
- [0.2.1](https://github.com/ictechgy/rustograph/releases/tag/v0.2.1),
  [0.2.0](https://github.com/ictechgy/rustograph/releases/tag/v0.2.0),
  [0.1.0](https://github.com/ictechgy/rustograph/releases/tag/v0.1.0) - 2026-09-22
