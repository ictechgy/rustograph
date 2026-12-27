//! rustograph 바이너리 진입점 — 실제 구현은 라이브러리에 있다.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // 분석은 깊은 스택 스레드에서 돈다 — 깊게 중첩된 소스가 메인 스택을 넘기지 않게 한다.
    ExitCode::from(rustograph::cli::run_process(args) as u8)
}
