//! 자식 프로세스 공용 실행기 — 기한과 출력 상한을 한곳에서 강제한다.
//!
//! git·cargo·rustc·rustup·자기 재실행을 `Command::output()`으로 띄우면 끝날 때까지 기다리고 출력을
//! 전부 메모리에 담는다. 분석 대상 저장소의 설정 하나(FIFO를 가리키는 `include.path`, 잠긴 패키지
//! 캐시, 응답 없는 네트워크)가 CLI와 단일 스레드 MCP 서버를 무기한 세웠다. 모든 자식이 이 실행기를
//! 지나게 해 호출부마다 방어가 어긋나지 않게 한다. std만 쓴다 — 어느 계층에서도 부를 수 있어야 한다.

use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// 기한을 초 단위로 바꾸는 환경 변수 — 느린 러너·아주 큰 저장소에서 사용자가 늘리고, 테스트가 줄인다.
pub const TIMEOUT_ENV: &str = "RUSTOGRAPH_SUBPROCESS_TIMEOUT_SECS";

/// 환경 변수로 줄 수 있는 기한의 상한(초) — 하루를 넘는 값은 "기한 없음"과 같아 받지 않는다.
const MAX_TIMEOUT_SECS: u64 = 86_400;

/// 표준 출력 상한 — `cargo metadata`·`git ls-files`가 아주 큰 워크스페이스에서 내는 양을 덮는다.
pub const MAX_STDOUT_BYTES: usize = 256 * 1024 * 1024;

/// 표준 오류 상한 — 오류 메시지에만 쓰므로 넘친 뒤는 버리고 읽기만 계속한다(자식이 막히지 않게).
pub const MAX_STDERR_BYTES: usize = 1024 * 1024;

/// 자식이 끝난 뒤 파이프가 닫히기를 기다리는 여유 — 죽인 자식의 손자가 파이프를 쥐고 있을 수 있다.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// 한 번의 실행에 허용하는 벽시계 시간과 출력 크기.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub timeout: Duration,
    pub max_stdout: usize,
    pub max_stderr: usize,
}

impl Limits {
    /// 기본 기한(초)으로 만든다 — [`TIMEOUT_ENV`]가 1..=86400의 정수면 그 값이 이긴다.
    pub fn seconds(default_secs: u64) -> Limits {
        let configured = std::env::var(TIMEOUT_ENV).ok();
        Limits {
            timeout: Duration::from_secs(timeout_secs(configured.as_deref(), default_secs)),
            max_stdout: MAX_STDOUT_BYTES,
            max_stderr: MAX_STDERR_BYTES,
        }
    }

    /// git 한 번(clone·checkout·status·diff) — 로컬 저장소 작업이라 분 단위면 충분하다.
    pub fn git() -> Limits {
        Limits::seconds(300)
    }

    /// `cargo metadata` — 레지스트리 색인을 받을 수 있어 넉넉히 둔다.
    pub fn cargo() -> Limits {
        Limits::seconds(900)
    }

    /// `rustc --print`·`rustup` 조회 — 계산 없이 답하는 명령이다.
    pub fn toolchain() -> Limits {
        Limits::seconds(120)
    }

    /// MCP가 띄우는 `change-impact` 자식 — 안에서 git·cargo를 여러 번 돌린다.
    pub fn analysis_child() -> Limits {
        Limits::seconds(1800)
    }
}

/// 환경 값(없거나 형식이 틀리면 기본값)을 초로 바꾼다 — 0과 상한을 넘는 값은 기한을 없애려는 값이라
/// 기본값으로 둔다.
fn timeout_secs(configured: Option<&str>, default_secs: u64) -> u64 {
    configured
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|secs| (1..=MAX_TIMEOUT_SECS).contains(secs))
        .unwrap_or(default_secs)
}

/// 표준 오류가 상한을 넘어 뒷부분을 버렸을 때 끝에 붙이는 표시 — 오류 메시지를 읽는 사람이 잘린 것을 안다.
pub const STDERR_TRUNCATED: &str = "\n[stderr truncated]";

/// 끝까지 돈 자식의 결과 — `std::process::Output`과 같은 모양이다. 표준 오류가 상한을 넘었으면
/// 앞부분 뒤에 [`STDERR_TRUNCATED`]가 붙는다.
#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// 자식이 결과 없이 끝난 이유 — 호출자가 원인을 오류 메시지에 싣는다.
#[derive(Debug)]
pub enum Failure {
    /// 프로그램을 시작하지 못했다.
    Start(std::io::Error),
    /// 기한 안에 끝나지 않아 죽였다.
    TimedOut(Duration),
    /// 표준 출력이 상한을 넘어 죽였다.
    StdoutTooLarge(usize),
    /// 종료 상태를 읽지 못했다.
    Wait(std::io::Error),
    /// 표준 출력·표준 오류 파이프를 끝까지 읽지 못했다 — 출력이 중간에서 끊겼다.
    Read(std::io::Error),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Start(error) => write!(f, "could not start: {error}"),
            Failure::TimedOut(limit) => write!(
                f,
                "did not finish within {}s and was stopped; set {TIMEOUT_ENV} to allow more time",
                limit.as_secs()
            ),
            Failure::StdoutTooLarge(limit) => write!(
                f,
                "printed more than {limit} bytes and was stopped; analyze a smaller project"
            ),
            Failure::Wait(error) => write!(f, "could not read the exit status: {error}"),
            Failure::Read(error) => write!(f, "could not read its output: {error}"),
        }
    }
}

/// 파이프 하나를 끝까지 읽은 결과.
struct Drained {
    stream: Stream,
    bytes: Vec<u8>,
    overflow: bool,
    /// 파이프 읽기가 EOF가 아니라 오류로 끝났다 — `bytes`는 그 앞까지만이다.
    error: Option<std::io::Error>,
}

#[derive(Clone, Copy, PartialEq)]
enum Stream {
    Stdout,
    Stderr,
}

/// 명령을 띄워 기한·출력 상한 안에서 끝까지 돌린다. 표준 입력은 항상 닫는다 — 자식이 부모(MCP 서버)의
/// 요청 스트림을 읽거나 질문에 멈추지 못하게 한다. 기한을 넘기거나 표준 출력이 넘치면 자식을 죽이고
/// 회수한 뒤 `Err`다. 손자 프로세스는 죽이지 못한다(프로세스 그룹을 따로 만들면 터미널의 Ctrl-C가
/// 자식에 닿지 않는다) — 손자가 파이프를 쥐고 있어도 [`DRAIN_GRACE`] 뒤에는 기다리지 않는다.
pub fn run(command: &mut Command, limits: &Limits) -> Result<Output, Failure> {
    let deadline = Instant::now() + limits.timeout;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Failure::Start)?;
    let (sender, drained) = mpsc::channel();
    // 파이프는 방금 `piped()`로 열었으니 항상 있다 — 없으면 읽을 것이 없는 빈 스트림으로 둔다.
    let mut expected = 0;
    if let Some(pipe) = child.stdout.take() {
        expected += 1;
        let sender = sender.clone();
        let cap = limits.max_stdout;
        std::thread::spawn(move || {
            let _ = sender.send(drain(pipe, Stream::Stdout, cap));
        });
    }
    if let Some(pipe) = child.stderr.take() {
        expected += 1;
        let sender = sender.clone();
        let cap = limits.max_stderr;
        std::thread::spawn(move || {
            let _ = sender.send(drain(pipe, Stream::Stderr, cap));
        });
    }
    drop(sender);

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut pending = expected;
    while pending > 0 {
        match receive(&drained, deadline) {
            Some(part) => {
                pending -= 1;
                // 읽다 만 출력을 온전한 출력으로 넘기지 않는다 — 잘린 JSON·diff를 호출자가 결과로 읽는다.
                if let Some(error) = part.error {
                    stop(&mut child);
                    return Err(Failure::Read(error));
                }
                match part.stream {
                    Stream::Stdout if part.overflow => {
                        stop(&mut child);
                        return Err(Failure::StdoutTooLarge(limits.max_stdout));
                    }
                    Stream::Stdout => stdout = part.bytes,
                    Stream::Stderr => {
                        stderr = part.bytes;
                        if part.overflow {
                            stderr.extend_from_slice(STDERR_TRUNCATED.as_bytes());
                        }
                    }
                }
            }
            None => {
                stop(&mut child);
                return Err(Failure::TimedOut(limits.timeout));
            }
        }
    }
    // 파이프가 모두 닫혔다 — 보통 자식이 끝난 것이다. 파이프만 닫고 계속 도는 자식은 기한까지 본다.
    let mut pause = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                stop(&mut child);
                return Err(Failure::TimedOut(limits.timeout));
            }
            Ok(None) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(20));
            }
            Err(error) => {
                stop(&mut child);
                return Err(Failure::Wait(error));
            }
        }
    };
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// 기한까지 읽기 결과 하나를 기다린다 — 기한이 지났거나 읽는 스레드가 사라졌으면 None이다.
fn receive(drained: &Receiver<Drained>, deadline: Instant) -> Option<Drained> {
    let left = deadline.saturating_duration_since(Instant::now());
    drained.recv_timeout(left).ok()
}

/// 자식을 죽이고 회수한다 — 이미 끝났으면 kill이 실패하지만 회수는 한다(좀비를 남기지 않는다). 읽는
/// 스레드는 파이프가 닫히면 스스로 끝나고, 손자가 쥐고 있으면 그 손자가 끝날 때까지 남는다.
fn stop(child: &mut std::process::Child) {
    let _ = child.kill();
    let reaped = Instant::now() + DRAIN_GRACE;
    while Instant::now() < reaped {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// 파이프를 EOF까지 읽는다. 표준 출력은 상한을 넘으면 바로 멈추고(호출자가 자식을 죽인다), 표준 오류는
/// 넘친 뒤를 버리며 계속 읽어 자식이 꽉 찬 파이프에 막히지 않게 한다.
fn drain(mut pipe: impl Read, stream: Stream, cap: usize) -> Drained {
    let mut bytes = Vec::new();
    let mut overflow = false;
    let mut failed = None;
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                let room = cap.saturating_sub(bytes.len());
                bytes.extend_from_slice(&chunk[..read.min(room)]);
                if read > room {
                    overflow = true;
                    if stream == Stream::Stdout {
                        break;
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            // 읽기 오류는 깨끗한 EOF가 아니다 — 여기까지 읽은 것을 전체인 척하지 않고 오류로 올린다.
            Err(error) => {
                failed = Some(error);
                break;
            }
        }
    }
    Drained {
        stream,
        bytes,
        overflow,
        error: failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(timeout_ms: u64, max_stdout: usize, max_stderr: usize) -> Limits {
        Limits {
            timeout: Duration::from_millis(timeout_ms),
            max_stdout,
            max_stderr,
        }
    }

    /// 읽기 오류는 EOF가 아니다 — 일부를 읽은 뒤 실패한 파이프는 읽은 만큼과 오류를 함께 돌려주고,
    /// `Interrupted`만 다시 읽는다. 오류를 EOF로 읽으면 잘린 출력이 온전한 결과로 올라간다.
    #[test]
    fn a_pipe_read_error_is_reported_instead_of_ending_the_output() {
        struct Flaky(Vec<std::io::Result<&'static [u8]>>);
        impl Read for Flaky {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0.is_empty() {
                    return Ok(0);
                }
                let part = self.0.remove(0)?;
                buf[..part.len()].copy_from_slice(part);
                Ok(part.len())
            }
        }
        let interrupted = || std::io::Error::from(std::io::ErrorKind::Interrupted);
        let broken = Flaky(vec![
            Ok(b"{\"half\":"),
            Err(interrupted()),
            Ok(b"1"),
            Err(std::io::Error::other("device not configured")),
            Ok(b"never read"),
        ]);
        let part = drain(broken, Stream::Stdout, 1024);
        assert_eq!(part.bytes, b"{\"half\":1");
        assert_eq!(
            part.error.map(|e| e.to_string()).as_deref(),
            Some("device not configured")
        );
        let clean = drain(
            Flaky(vec![Ok(b"a"), Err(interrupted()), Ok(b"b")]),
            Stream::Stderr,
            1024,
        );
        assert_eq!(clean.bytes, b"ab");
        assert!(clean.error.is_none());
        assert_eq!(
            Failure::Read(std::io::Error::other("device not configured")).to_string(),
            "could not read its output: device not configured"
        );
    }

    #[test]
    fn timeout_override_accepts_only_bounded_positive_seconds() {
        assert_eq!(timeout_secs(None, 300), 300);
        assert_eq!(timeout_secs(Some("7"), 300), 7);
        assert_eq!(timeout_secs(Some(" 86400 "), 300), 86_400);
        for ignored in ["0", "86401", "-1", "1.5", "", "soon"] {
            assert_eq!(timeout_secs(Some(ignored), 300), 300, "{ignored}");
        }
    }

    #[cfg(unix)]
    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn output_and_status_are_collected() {
        let out = run(
            &mut shell("printf out; printf err >&2; exit 3"),
            &limits(10_000, 64, 64),
        )
        .unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(out.stdout, b"out");
        assert_eq!(out.stderr, b"err");
    }

    #[cfg(unix)]
    #[test]
    fn stdin_is_closed_so_a_reading_child_ends() {
        // 표준 입력을 물려받으면 `cat`이 테스트 러너의 입력을 기다린다.
        let out = run(&mut shell("cat; echo done"), &limits(10_000, 64, 64)).unwrap();
        assert_eq!(out.stdout, b"done\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_child_is_stopped_at_the_deadline() {
        let started = Instant::now();
        let failure = run(&mut shell("sleep 30"), &limits(200, 64, 64)).unwrap_err();
        assert!(matches!(failure, Failure::TimedOut(_)), "{failure}");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(failure.to_string().contains(TIMEOUT_ENV));
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_closes_its_pipes_but_keeps_running_is_stopped() {
        let started = Instant::now();
        let failure = run(
            &mut shell("exec >/dev/null 2>&1; sleep 30"),
            &limits(200, 64, 64),
        )
        .unwrap_err();
        assert!(matches!(failure, Failure::TimedOut(_)), "{failure}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn unbounded_stdout_is_stopped_at_the_cap() {
        let started = Instant::now();
        let failure = run(
            &mut shell("while :; do echo yyyyyyyyyyyyyyyy; done"),
            &limits(20_000, 4096, 64),
        )
        .unwrap_err();
        assert!(
            matches!(failure, Failure::StdoutTooLarge(4096)),
            "{failure}"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn stderr_beyond_the_cap_is_dropped_without_blocking_the_child() {
        // 파이프 버퍼(64 KiB)보다 많이 쓴다 — 읽기를 멈추면 자식이 막혀 기한에 걸린다.
        let out = run(
            &mut shell("i=0; while [ $i -lt 4000 ]; do echo 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef >&2; i=$((i+1)); done; echo ok"),
            &limits(20_000, 64, 100),
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"ok\n");
        assert_eq!(out.stderr.len(), 100 + STDERR_TRUNCATED.len());
        assert!(out.stderr.ends_with(STDERR_TRUNCATED.as_bytes()));
    }

    #[test]
    fn a_missing_program_reports_the_start_failure() {
        let mut command = Command::new("rustograph-no-such-program-for-tests");
        let failure = run(&mut command, &limits(1_000, 64, 64)).unwrap_err();
        assert!(matches!(failure, Failure::Start(_)), "{failure}");
    }
}
