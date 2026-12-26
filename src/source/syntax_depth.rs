//! 파싱 전에 소스의 구문 중첩을 어림한다 — 재귀 하강 파서와 방문자가 스택을 넘기 전에 거른다.
//!
//! `syn::parse_file`과 수확 방문자는 구문 중첩만큼 재귀한다. 중첩 괄호 수만 겹, 단항 `!` 수만 개,
//! `1 + 1 + …` 수만 항 같은 파일 하나가 스택 오버플로(SIGABRT, 종료 코드 134)를 내 0/1/2 종료 코드
//! 계약을 깼고, MCP 서버는 프로세스째 죽었다. 파일 크기 상한(64 MiB)으로는 막지 못한다 — 40 KB면 된다.
//!
//! 여기서는 토큰을 만들지 않고 바이트를 한 번 훑어 "한 재귀 경로의 깊이"를 어림한다. 정확한 파서가
//! 아니라 상한을 넘는 파일을 거르는 문지기다: 넘는 파일은 파싱하지 않고 limitation으로 센다. 실제
//! 코드의 중첩(수십 겹, 연산자 사슬 수백 항)은 상한보다 두 자릿수 아래다.

/// 한 재귀 경로의 비용 상한이다. 괄호류 한 겹이 [`LEVEL_COST`], 사슬을 잇는 연산자·키워드 하나가 1이다.
///
/// 판단값이다 — 디버그 빌드의 8 MiB 스택에서 잰 한계(제네릭 중첩 200겹 미만, 블록 200~500겹, 괄호
/// 500~1,000겹, 단항 1,000~2,000개, 이항·메서드 사슬 4,000~8,000항)로 겹당 스택을 최악 약 80 KB,
/// 연산자당 약 8 KB로 잡으면 이 상한의 최악 경로가 약 160 MiB다. 바이너리는 분석을
/// `cli::ANALYSIS_STACK_BYTES` 스택에서 돌린다([`crate::cli::run_process`]). 라이브러리로 직접 부르는
/// 호출자는 자기 스레드의 스택이 그만큼 깊어야 한다.
pub(crate) const MAX_SYNTAX_COST: usize = 16_384;

/// 괄호류(`(`·`[`·`{`·제네릭 `<`) 한 겹의 비용 — 겹마다 파서와 방문자가 여러 프레임을 쓴다.
const LEVEL_COST: usize = 8;

/// 열린 괄호류 한 겹.
struct Frame {
    /// 제네릭으로 본 `<`인가 — 닫는 `>`가 없을 수 있어(비교 연산자였다) 문장 끝·바깥 닫는 괄호에서 거둔다.
    angle: bool,
    /// 이 겹에서 구분자(`;`·`,`) 없이 이어진 사슬 비용.
    chain: usize,
    /// 방금 `}`가 이 겹으로 돌아왔는가 — 다음 토큰이 사슬을 잇지 않으면 새 문장이다.
    after_block: bool,
}

/// 소스 `src`의 구문 중첩이 [`MAX_SYNTAX_COST`]를 넘는가.
///
/// 문자열·문자 리터럴·주석 안은 세지 않는다. 사슬은 같은 겹에서 `;`·`,` 없이 이어지는 연산자와
/// 중첩을 만드는 키워드(`else`·`as`·`return` …)다 — `a + b + …`, `!!…x`, `x.f().g()…`, `if .. else if ..`가
/// 모두 한쪽으로 깊어지는 AST가 된다. 블록 뒤의 새 문장(`if a {} if b {}`)은 사슬이 아니다.
pub(crate) fn exceeds_limit(src: &str) -> bool {
    let bytes = src.as_bytes();
    let mut stack: Vec<Frame> = vec![Frame {
        angle: false,
        chain: 0,
        after_block: false,
    }];
    // 열린 겹들의 사슬 비용 합 — 한 재귀 경로가 지나는 바깥 겹의 사슬도 스택에 남아 있다.
    let mut chained = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let next = bytes.get(i + 1).copied();
        match b {
            b'/' if next == Some(b'/') => {
                i = line_end(bytes, i);
                continue;
            }
            b'/' if next == Some(b'*') => {
                i = block_comment_end(bytes, i);
                continue;
            }
            b'"' => {
                i = string_end(bytes, i + 1);
                continue;
            }
            b'\'' => {
                i = quote_end(bytes, i);
                continue;
            }
            _ if b.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            _ => {}
        }
        if is_ident_byte(b) {
            let end = ident_end(bytes, i);
            let word = &bytes[i..end];
            // `r"…"`·`r#"…"#`·`br#"…"#`·`cr"…"`는 원시 문자열이다 — 안의 괄호를 세지 않는다.
            if matches!(word, b"r" | b"br" | b"cr") {
                if let Some(after) = raw_string_end(bytes, end) {
                    i = after;
                    continue;
                }
            }
            // 블록 뒤에서 사슬을 잇는 낱말은 `else`·`as`뿐이다 — `if a {} if b {}`의 둘째 `if`는 새 문장이다.
            settle_after_block(&mut stack, &mut chained, matches!(word, b"else" | b"as"));
            if is_chain_keyword(word) {
                bump(&mut stack, &mut chained, 1);
            }
            i = end;
        } else {
            let links = is_operator(b);
            // `=>`는 match 팔·매크로 규칙의 경계다 — 앞의 패턴과 뒤의 본문은 형제라 사슬을 비운다.
            if b == b'=' && next == Some(b'>') {
                reset_chain(&mut stack, &mut chained);
                if let Some(top) = stack.last_mut() {
                    top.after_block = false;
                }
                i += 2;
                continue;
            }
            settle_after_block(&mut stack, &mut chained, links);
            match b {
                b'(' | b'[' | b'{' => open(&mut stack, false),
                b')' | b']' | b'}' => {
                    close(&mut stack, &mut chained, false);
                    if b == b'}' {
                        // 블록이 꺾쇠 겹으로 돌아왔는데 `>`·`,`가 잇지 않으면 그 `<`는 비교였다
                        // (`if a<b { .. }`) — const 제네릭 인자(`Foo<{ N }>`)만 꺾쇠로 남긴다.
                        if !matches!(next_token_byte(bytes, i + 1), Some(b'>' | b',')) {
                            drop_angles(&mut stack, &mut chained);
                        }
                        if let Some(top) = stack.last_mut() {
                            top.after_block = true;
                        }
                    }
                }
                // 식별자·`::`에 붙은 `<`만 제네릭으로 본다(`Vec<`, `collect::<`) — 띄어 쓴 비교는 연산자다.
                b'<' if i > 0 && (is_ident_byte(bytes[i - 1]) || bytes[i - 1] == b':') => {
                    open(&mut stack, true);
                }
                // `->`·`=>`의 `>`는 닫는 꺾쇠가 아니다.
                b'>' if i > 0 && matches!(bytes[i - 1], b'-' | b'=') => {}
                b'>' if stack.last().is_some_and(|top| top.angle) => {
                    close(&mut stack, &mut chained, true);
                }
                b';' | b',' => {
                    if b == b';' {
                        drop_angles(&mut stack, &mut chained);
                    }
                    reset_chain(&mut stack, &mut chained);
                }
                _ if links => bump(&mut stack, &mut chained, 1),
                _ => {}
            }
            i += 1;
        }
        if (stack.len() - 1) * LEVEL_COST + chained > MAX_SYNTAX_COST {
            return true;
        }
    }
    false
}

/// 사슬을 잇는 연산자 문자인가 — 단항·이항·대입·범위·메서드 접근·`?`.
fn is_operator(b: u8) -> bool {
    matches!(
        b,
        b'+' | b'-'
            | b'*'
            | b'/'
            | b'%'
            | b'^'
            | b'!'
            | b'&'
            | b'|'
            | b'<'
            | b'>'
            | b'='
            | b'.'
            | b'?'
    )
}

/// 오른쪽(또는 왼쪽)으로 식을 받아 한 겹 깊어지는 키워드인가.
fn is_chain_keyword(word: &[u8]) -> bool {
    matches!(
        word,
        b"else"
            | b"as"
            | b"return"
            | b"break"
            | b"yield"
            | b"box"
            | b"move"
            | b"async"
            | b"unsafe"
            | b"if"
            | b"match"
            | b"while"
            | b"loop"
            | b"for"
            | b"in"
    )
}

/// `at`부터 공백을 건넌 첫 바이트.
fn next_token_byte(bytes: &[u8], at: usize) -> Option<u8> {
    bytes
        .get(at..)?
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn ident_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && is_ident_byte(bytes[i]) {
        i += 1;
    }
    i
}

/// `}` 뒤의 첫 토큰 — 사슬을 잇지 않으면(`links`가 거짓) 새 문장이라 이 겹의 사슬을 비운다.
fn settle_after_block(stack: &mut [Frame], chained: &mut usize, links: bool) {
    let Some(top) = stack.last_mut() else { return };
    if std::mem::take(&mut top.after_block) && !links {
        *chained -= top.chain;
        top.chain = 0;
    }
}

fn bump(stack: &mut [Frame], chained: &mut usize, cost: usize) {
    if let Some(top) = stack.last_mut() {
        top.chain += cost;
        *chained += cost;
    }
}

fn reset_chain(stack: &mut [Frame], chained: &mut usize) {
    if let Some(top) = stack.last_mut() {
        *chained -= top.chain;
        top.chain = 0;
    }
}

fn open(stack: &mut Vec<Frame>, angle: bool) {
    stack.push(Frame {
        angle,
        chain: 0,
        after_block: false,
    });
}

/// 맨 위의 닫히지 않은 제네릭 꺾쇠 겹들을 거둔다 — 비교 연산자였거나 문장이 끝났다.
fn drop_angles(stack: &mut Vec<Frame>, chained: &mut usize) {
    while stack.len() > 1 && stack.last().is_some_and(|top| top.angle) {
        if let Some(top) = stack.pop() {
            *chained -= top.chain;
        }
    }
}

/// 한 겹을 닫는다 — 괄호를 닫을 때는 그 위의 닫히지 않은 꺾쇠부터 거둔다. 바닥 겹은 남긴다(짝이 안 맞는 소스).
fn close(stack: &mut Vec<Frame>, chained: &mut usize, angle: bool) {
    if !angle {
        drop_angles(stack, chained);
    }
    if stack.len() > 1 {
        if let Some(top) = stack.pop() {
            *chained -= top.chain;
        }
    }
}

fn line_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

/// `/*`에서 시작한 블록 주석의 끝 다음 위치 — 블록 주석은 겹친다.
fn block_comment_end(bytes: &[u8], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    i
}

/// 여는 `"` 다음에서 시작한 문자열의 닫는 `"` 다음 위치.
fn string_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// `r`·`br`·`cr` 뒤(`at`)가 원시 문자열의 `#`*n `"`이면 그 문자열의 끝 다음 위치.
fn raw_string_end(bytes: &[u8], at: usize) -> Option<usize> {
    let mut i = at;
    while bytes.get(i) == Some(&b'#') {
        i += 1;
    }
    let hashes = i - at;
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"'
            && bytes.len() - (i + 1) >= hashes
            && bytes[i + 1..i + 1 + hashes].iter().all(|b| *b == b'#')
        {
            return Some(i + 1 + hashes);
        }
        i += 1;
    }
    Some(bytes.len())
}

/// `'`에서 시작한 토큰의 끝 다음 위치 — 문자 리터럴(`'x'`, `'\n'`, `'('`)이면 통째로, 수명(`'a`)이면 `'`만.
fn quote_end(bytes: &[u8], i: usize) -> usize {
    match bytes.get(i + 1) {
        Some(b'\\') => {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\'' && bytes[j] != b'\n' {
                j += if bytes[j] == b'\\' { 2 } else { 1 };
            }
            (j + 1).min(bytes.len())
        }
        Some(&c) => {
            // 다중 바이트 문자 하나(`'한'`)도 문자 리터럴이다 — 그 문자의 바이트 수만큼 건너 닫는 `'`를 본다.
            let width = match c {
                0xF0.. => 4,
                0xE0.. => 3,
                0xC0.. => 2,
                _ => 1,
            };
            if bytes.get(i + 1 + width) == Some(&b'\'') {
                i + 2 + width
            } else {
                i + 1
            }
        }
        None => i + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 재귀를 한쪽으로 깊게 만드는 구문은 종류와 무관하게 걸린다 — 감사가 SIGABRT를 낸 네 모양과
    /// 같은 재귀를 만드는 다른 모양들이다.
    #[test]
    fn runaway_nesting_is_detected() {
        let n = 20_000;
        let cases = [
            (
                "parens",
                format!("fn f() {{ let _ = {}1{}; }}", "(".repeat(n), ")".repeat(n)),
            ),
            (
                "unary",
                format!("fn f() {{ let _ = {}true; }}", "!".repeat(n)),
            ),
            (
                "binary",
                format!("fn f() {{ let _ = {}1; }}", "1 + ".repeat(n)),
            ),
            (
                "methods",
                format!("fn f() {{ let _ = 1u8{}; }}", ".clone()".repeat(n)),
            ),
            (
                "casts",
                format!("fn f() {{ let _ = 1u8{}; }}", " as u8".repeat(n)),
            ),
            (
                "else-if",
                format!(
                    "fn f(x: u8) {{ if x == 0 {{}}{} }}",
                    " else if x == 1 {}".repeat(n)
                ),
            ),
            (
                "blocks",
                format!("fn f() {{ {}{} }}", "{".repeat(n), "}".repeat(n)),
            ),
            (
                "generics",
                format!(
                    "fn f() {{ let _: {}u8{} = None; }}",
                    "Option<".repeat(n),
                    ">".repeat(n)
                ),
            ),
            (
                "generic pairs",
                format!("type T = {}u8{};", "Pair<u8, ".repeat(n), ">".repeat(n)),
            ),
            (
                "modules",
                format!("{}{}", "mod m {".repeat(n), "}".repeat(n)),
            ),
            (
                "blocks in a sum",
                format!("fn f() {{ let _ = {}1; }}", "{ 1 } + ".repeat(n)),
            ),
        ];
        for (name, src) in &cases {
            assert!(exceeds_limit(src), "{name}");
        }
    }

    /// 길지만 얕은 코드는 걸리지 않는다 — 문장·원소·팔이 수만 개여도 재귀 깊이는 그대로다. 문자열·주석·
    /// 문자 리터럴 안의 괄호와 연산자는 세지 않는다.
    #[test]
    fn long_flat_code_is_not_nesting() {
        let n = 20_000;
        let cases = [
            (
                "statements",
                format!("fn f() {{ {} }}", "let _ = 1 + 2;".repeat(n)),
            ),
            (
                "array",
                format!("const A: &[u8] = &[{}];", "1 + 1, ".repeat(n)),
            ),
            (
                "if statements",
                format!(
                    "fn f(x: u8) {{ {} }}",
                    "if x == 0 { g() } else { h() } ".repeat(n)
                ),
            ),
            (
                "match arms",
                format!(
                    "fn f(x: u32) {{ match x {{ {} _ => {{}} }} }}",
                    "1 => { g() } ".repeat(n)
                ),
            ),
            (
                "functions",
                "fn g(a: Vec<u8>) -> Option<u8> { a.first().copied() }\n".repeat(n),
            ),
            (
                "string",
                format!("const S: &str = \"{}\";", "((((!!!!".repeat(n)),
            ),
            (
                "raw string",
                format!("const S: &str = r#\"{}\"#;", "\"(((( + ".repeat(n)),
            ),
            (
                "comment",
                format!("/* {} */ fn f() {{}}", "(((( /* nested */ + ".repeat(n)),
            ),
            (
                "line comment",
                format!("// {}\nfn f() {{}}", "((((".repeat(n)),
            ),
            (
                "chars",
                format!("const C: &[char] = &[{}];", "'(', '\\'', '{', ".repeat(n)),
            ),
            (
                "lifetimes",
                "fn g<'a>(x: &'a str) -> &'a str { x }\n".repeat(n),
            ),
            (
                "comparisons",
                format!("fn f(a: u8, b: u8) {{ {} }}", "let _ = a<b;".repeat(n)),
            ),
            (
                "tight comparisons before blocks",
                format!(
                    "fn f(a: u8, b: u8) {{ {} }}",
                    "if a<b { g() } while a<b { h() } ".repeat(n)
                ),
            ),
            (
                "negative match arms",
                format!(
                    "fn f(x: i32) {{ match x {{ {} _ => {{}} }} }}",
                    "-1 | -2 => { g() } ".repeat(n)
                ),
            ),
            (
                "items",
                "#[derive(Clone)] pub struct S<T: Clone + Send> { a: Vec<T> } \
                 impl<T: Clone + Send> S<T> { fn f(&self) -> usize { self.a.len() } }\n"
                    .repeat(n),
            ),
            (
                "const generic blocks",
                format!("fn f() {{ {} }}", "let _: A<{ N + 1 }> = g();".repeat(n)),
            ),
        ];
        for (name, src) in &cases {
            assert!(!exceeds_limit(src), "{name}");
        }
    }

    /// 상한 바로 아래의 중첩은 통과한다 — 상한은 [`MAX_SYNTAX_COST`] 하나다.
    #[test]
    fn nesting_below_the_limit_passes() {
        let levels = MAX_SYNTAX_COST / LEVEL_COST - 8;
        let parens = format!(
            "fn f() {{ let _ = {}1{}; }}",
            "(".repeat(levels),
            ")".repeat(levels)
        );
        assert!(!exceeds_limit(&parens));
        let terms = MAX_SYNTAX_COST - 64;
        assert!(!exceeds_limit(&format!(
            "fn f() {{ let _ = {}1; }}",
            "1 + ".repeat(terms)
        )));
    }
}
