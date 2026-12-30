//! `rustograph schema` 건전성 회귀 — 산문·잘린 이름·다른 모듈의 임포트에서 정적 관계를
//! 만들지 않고, 완성된 문서를 소비자(isthmus)가 받을 수 있게 낸다.

use rustograph::source::schema;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// 임시 워크스페이스(`app` 패키지) — 끝나면 지운다.
struct Workspace {
    dir: PathBuf,
}

impl Workspace {
    fn new(tag: &str, files: &[(&str, &str)]) -> Workspace {
        Workspace::with_edition(tag, "2021", files)
    }

    /// [`Workspace::new`]와 같되 `app` 패키지의 Rust 판을 정한다.
    fn with_edition(tag: &str, edition: &str, files: &[(&str, &str)]) -> Workspace {
        let dir =
            std::env::temp_dir().join(format!("rg-schema-sound-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app/src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("app/Cargo.toml"),
            format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n"),
        )
        .unwrap();
        for (path, text) in files {
            std::fs::write(dir.join("app/src").join(path), text).unwrap();
        }
        Workspace { dir }
    }

    fn doc(&self) -> Value {
        let d = schema::facts(&self.dir, "test").expect("schema facts");
        serde_json::to_value(&d).expect("serializes")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn doc_of(tag: &str, lib: &str) -> Value {
    Workspace::new(tag, &[("lib.rs", lib)]).doc()
}

/// 정적 사실의 `channel` 또는 `channel.method` 집합.
fn statics(doc: &Value) -> BTreeSet<String> {
    doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["dynamic"] == false)
        .map(|f| match f["method"].as_str() {
            Some(m) => format!("{}.{m}", f["channel"].as_str().unwrap()),
            None => f["channel"].as_str().unwrap().to_string(),
        })
        .collect()
}

fn dynamics(doc: &Value) -> usize {
    doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["dynamic"] == true)
        .count()
}

fn limitations(doc: &Value) -> Vec<String> {
    doc["limitations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

#[test]
fn doc_comments_and_prose_are_not_sql() {
    let lib = r#"
//! Delete rows from crate_docs when they expire.

/// Create a new session from credentials
/// Select an item from the list
/// SELECT * FROM documented
pub fn prose() {
    let _ = "Failed to delete file from disk";
    let _ = "could not create user from payload";
    let _ = "cannot lock table settings";
    let _ = "Create a new session from credentials";
    let _ = "SELECT * FROM real_table";
}

#[doc = "DELETE FROM attr_doc"]
pub fn attr() {}
"#;
    let d = doc_of("prose", lib);
    assert_eq!(statics(&d), set(&["real_table"]), "{d:#}");
    assert_eq!(dynamics(&d), 0, "{d:#}");
}

#[test]
fn names_touching_an_interpolation_are_dynamic() {
    let lib = r#"
pub fn f(t: &str, s: u32) {
    let _ = format!("SELECT * FROM tenant.{t} JOIN stable ON true");
    let _ = format!("SELECT * FROM logs_{t}");
    let _ = format!("SELECT * FROM users_{}", s);
    let _ = format!("SELECT * FROM \"quoted_{t}\" JOIN kept ON true");
    let _ = "SELECT * FROM plus_".to_owned() + t;
    let _ = String::from("SELECT * FROM whole ") + t;
    let _ = concat!("SELECT * FROM user", "s_archive");
    let _ = concat!("SELECT * FROM cat_", env!("SUFFIX"));
    let _ = concat!("SELECT ", 1, " FROM numbered_", 2);
}
"#;
    let d = doc_of("interp", lib);
    assert_eq!(
        statics(&d),
        set(&["stable", "kept", "whole", "users_archive", "numbered_2"]),
        "{d:#}"
    );
    // tenant.{t}, logs_{t}, users_{}, "quoted_{t}", plus_ + t, whole + t(뒤에 붙는 값),
    // cat_ + env! — 읽지 못한 피연산자는 동적 사실로 남는다.
    assert!(dynamics(&d) >= 6, "{d:#}");
    let l = limitations(&d);
    assert!(
        l.iter()
            .any(|x| x.starts_with("unjoined-dynamic-relations:")),
        "{l:#?}"
    );
}

#[test]
fn cte_then_update_keeps_the_write_target() {
    let lib = r#"
pub fn f() {
    let _ = "WITH ids AS (SELECT id FROM staging) UPDATE users SET active = true WHERE id IN (SELECT id FROM ids)";
    let _ = "INSERT INTO t (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET n = 1";
}
"#;
    let d = doc_of("cte", lib);
    assert_eq!(statics(&d), set(&["staging", "users", "t"]), "{d:#}");
}

#[test]
fn sql_imports_are_scoped_to_their_module_and_block() {
    let lib = r#"
pub fn query(_: &str) {}

mod elsewhere {
    use sqlx::query;
    pub fn g() { query("from trusted_here"); }
}

mod junk {
    fn query(_: &str) {}
    pub fn f() { query("from ghost"); }
}

mod block {
    fn query(_: &str) {}
    pub fn h() {
        {
            use sqlx::query;
            query("from in_block");
        }
        query("from after_block");
    }
}

mod shadow {
    use sqlx::*;
    fn query(_: &str) {}
    pub fn k() { query("from shadowed_glob"); }
}

mod glob {
    use sqlx::*;
    pub fn k() { query("from through_glob"); }
}
"#;
    let d = doc_of("scopes", lib);
    assert_eq!(
        statics(&d),
        set(&["trusted_here", "in_block", "through_glob"]),
        "{d:#}"
    );
}

#[test]
fn orm_attributes_decide_the_real_columns() {
    let lib = r#"
#[sea_orm(table_name = "users")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i32,
    #[sea_orm(ignore)]
    pub cached_display_name: String,
    #[sqlx(skip)]
    pub scratch: String,
    pub email: String,
}

diesel::table! {
    #[sql_name = "user_accounts"]
    app.accounts (id) {
        id -> Int4,
        #[sql_name = "type"]
        kind -> Text,
    }
}

#[diesel(table_name = accounts)]
pub struct Account {
    pub id: i32,
    pub kind: String,
}

pub fn dsl() {
    let _ = accounts::table;
    let _ = accounts::dsl::kind;
}
"#;
    let d = doc_of("orm", lib);
    assert_eq!(
        statics(&d),
        set(&[
            "users",
            "users.id",
            "users.email",
            "app.user_accounts",
            "app.user_accounts.id",
            "app.user_accounts.type",
        ]),
        "{d:#}"
    );
}

#[test]
fn conflicting_table_declarations_are_not_resolved() {
    let lib = r#"
pub mod one { diesel::table! { a.items (id) { id -> Int4, } } }
pub mod two { diesel::table! { b.items (id) { id -> Int4, } } }
pub fn dsl() { let _ = items::table; }
"#;
    let d = doc_of("conflict", lib);
    let s = statics(&d);
    // 선언 자체는 각각 정적이다. DSL 경로는 어느 선언인지 몰라 동적이다.
    assert!(s.contains("a.items") && s.contains("b.items"), "{d:#}");
    assert!(!s.contains("items"), "{d:#}");
    assert!(dynamics(&d) >= 1, "{d:#}");
}

#[test]
fn a_file_mounted_twice_attributes_facts_to_each_module() {
    let lib = r#"
#[path = "same.rs"]
pub mod a;
#[path = "same.rs"]
pub mod b;

pub fn handle() { b::read(); }
"#;
    let same = r#"
pub fn read() { let _ = "SELECT * FROM users"; }
"#;
    let ws = Workspace::new("mounted", &[("lib.rs", lib), ("same.rs", same)]);
    let d = ws.doc();
    let usrs: BTreeSet<String> = d["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["channel"] == "users")
        .filter_map(|f| f["symbol"]["usr"].as_str().map(str::to_string))
        .collect();
    assert_eq!(usrs, set(&["app::a::read", "app::b::read"]), "{d:#}");
}

#[test]
fn names_the_exchange_cannot_carry_are_downgraded() {
    let lib = "
pub fn f() {
    let _ = \"SELECT * FROM \\\"odd\\nname\\\" JOIN ok ON true\";
}
";
    let d = doc_of("control", lib);
    assert_eq!(statics(&d), set(&["ok"]), "{d:#}");
    assert_eq!(dynamics(&d), 1, "{d:#}");
    for f in d["facts"].as_array().unwrap() {
        let channel = f["channel"].as_str().unwrap();
        assert!(
            !channel.chars().any(|c| c.is_control()) && channel.trim() == channel,
            "{channel:?}"
        );
    }
    let l = limitations(&d);
    assert!(
        l.iter()
            .any(|x| x.starts_with("unrepresentable-relation-names: 1 ")),
        "{l:#?}"
    );
}

#[test]
fn unicode_whitespace_separates_words() {
    let lib = "
pub fn f() {
    let _ = \"SELECT\u{a0}*\u{a0}FROM\u{a0}nbsp_users\";
    let _ = \"SELECT\u{3000}*\u{3000}FROM\u{3000}wide_users\";
}
";
    let d = doc_of("unicode", lib);
    assert_eq!(statics(&d), set(&["nbsp_users", "wide_users"]), "{d:#}");
}

/// 머리 동사와 `FROM`만 맞는 영어 문장은 SQL이 아니다 — 선택 목록이 기호·`AS` 없이 낱말 둘 이상이거나,
/// 관계 자리에 관사가 오거나, `DELETE x FROM`의 `x`가 `FROM` 뒤에 다시 나오지 않는다. 같은 모양의 실제
/// SQL(선택 목록 하나, `*`·쉼표·한정 이름, 다중 테이블 삭제)은 그대로 읽는다.
#[test]
fn english_sentences_with_sql_verbs_are_not_sql() {
    let lib = r#"
pub const PROSE: &[&str] = &[
    "Select an item from the list",
    "Delete file from disk",
    "Select item from the list",
    "Delete from the list",
    "Insert the key into the lock",
    "SELECT AN ITEM FROM THE LIST",
    "select a b from c d",
];
pub const SQL: &[&str] = &[
    "select id from one_word",
    "SELECT * FROM star_t",
    "select a, b from comma_t",
    "select u.id from qualified_t u",
    "select name as n from alias_t",
    "select distinct name from distinct_t",
    "select count(*) from count_t",
    "delete from plain_delete where id = 1",
    "DELETE md FROM multi_delete md JOIN joined_t j ON j.id = md.id",
    "select 1 from numbered_t",
];
"#;
    assert_eq!(
        statics(&doc_of("prose-verbs", lib)),
        set(&[
            "one_word",
            "star_t",
            "comma_t",
            "qualified_t",
            "alias_t",
            "distinct_t",
            "count_t",
            "plain_delete",
            "multi_delete",
            "joined_t",
            "numbered_t",
        ])
    );
}

/// 문자열 매크로를 접은 결과도 바깥 `+`와 맞닿는다 — `concat!("… FROM logs_", "day").to_owned() + t`의
/// `logs_day`와 `format!("… FROM prefix_") + t`의 `prefix_`는 완성된 이름이 아니라 동적 사실이다. 같은
/// 문장에서 이미 끝난 이름(`stable`)과 바깥 결합이 없는 매크로는 그대로 정적이다.
#[test]
fn folded_macros_keep_the_outer_concatenation_boundary() {
    let lib = r#"
pub fn concat_then_suffix(t: &str) -> String {
    concat!("SELECT * FROM stable_a JOIN logs_", "day").to_owned() + t
}
pub fn format_then_suffix(t: &str) -> String {
    format!("SELECT * FROM stable_b JOIN prefix_") + t
}
pub fn prefix_then_concat(p: &str) -> String {
    p.to_owned() + concat!("_tail WHERE x IN (SELECT id FROM", " stable_c)")
}
pub fn whole() -> String {
    let a = concat!("SELECT * FROM whole_", "concat").to_owned();
    let b = format!("SELECT * FROM whole_format");
    a + ";" + &b
}
"#;
    let doc = doc_of("macro-edges", lib);
    assert_eq!(
        statics(&doc),
        set(&[
            "stable_a",
            "stable_b",
            "stable_c",
            "whole_concat",
            "whole_format"
        ]),
        "{doc:#}"
    );
    assert_eq!(dynamics(&doc), 2, "{doc:#}");
}

/// 형식 문자열의 맨 처음·맨 끝이 보간 자리면 바깥 `+`는 그 자리의 인자에 닿는다 — `format!("{}", "… JOIN
/// part") + t`의 결과는 인자 그대로라 `part`가 `t`와 한 이름을 이룬다. 바깥 경계를 형식 문자열에만 주면 인자가
/// 닫힌 문자열로 읽혀 `part`가 완성된 테이블 이름이 됐다. 이름 붙은 인자·자리 번호도 같다. 끝 보간 자리가 글자로
/// 떨어져 있거나(`"{} "`) 바깥 결합이 앞쪽뿐이면 인자의 마지막 이름은 그대로 정적이고, 같은 인자의 앞선 이름
/// (`keep`)은 늘 정적이다.
#[test]
fn outer_concatenation_reaches_the_first_and_last_interpolation() {
    let lib = r#"
pub fn after(t: &str) -> String {
    format!("{}", "SELECT * FROM keep_a JOIN part_a") + t
}
pub fn after_named(t: &str) -> String {
    format!("{sql}", sql = "SELECT * FROM keep_b JOIN part_b") + t
}
pub fn after_last_of_two(t: &str) -> String {
    format!("{1} {0}", "SELECT * FROM keep_c JOIN part_c", "SELECT * FROM whole_c WHERE") + t
}
pub fn after_owned(t: &str) -> String {
    format!("{}", "SELECT * FROM keep_d JOIN part_d").to_owned() + t
}
pub fn spaced(t: &str) -> String {
    format!("{} ", "SELECT * FROM keep_e JOIN whole_e") + t
}
pub fn before(t: String) -> String {
    t + &format!("{}", "SELECT * FROM keep_f JOIN whole_f")
}
pub fn between(t: String, u: &str) -> String {
    t + &format!("{}", "SELECT * FROM keep_g JOIN part_g") + u
}
pub fn alone() -> String {
    format!("{}", "SELECT * FROM keep_h JOIN whole_h")
}
"#;
    let doc = doc_of("outer-slots", lib);
    assert_eq!(
        statics(&doc),
        set(&[
            "keep_a", "keep_b", "keep_c", "whole_c", "keep_d", "keep_e", "whole_e", "keep_f",
            "whole_f", "keep_g", "keep_h", "whole_h",
        ]),
        "{doc:#}"
    );
    // part_a·b·c·d·g.
    assert_eq!(dynamics(&doc), 5, "{doc:#}");
}

/// SQL API 이름은 가장 가까운 유효 바인딩으로 푼다. 매개변수·클로저 인자·패턴 바인딩은 바깥 `use`를
/// 가리고, `let`은 초기식을 지난 뒤부터 가린다 — 앞의 호출과 초기식 안의 호출은 여전히 SQL API다.
/// 블록 안의 `use`는 바깥 매개변수를 가리고, 중첩 fn은 바깥 함수의 지역 값을 보지 못한다.
#[test]
fn sql_api_names_follow_lexical_and_temporal_scoping() {
    let lib = r#"
use sqlx::query;

pub fn parameter(query: fn(&str)) { query("from ghost_param"); }
pub fn closure_arg() { let f = |query: fn(&str)| query("from ghost_closure"); let _ = f; }
pub fn arm(x: Option<fn(&str)>) { match x { Some(query) => query("from ghost_arm"), None => {} } }
pub fn if_let(x: Option<fn(&str)>) {
    if let Some(query) = x { query("from ghost_if_let"); } else { query("from real_else"); }
}
pub fn for_loop(fs: Vec<fn(&str)>) { for query in fs { query("from ghost_for"); } }
pub fn shadow_after(shadow: fn(&str)) {
    query("from real_before");
    let query = shadow;
    query("from ghost_after");
}
pub fn initializer() {
    let query = query("from real_init");
    let _ = query;
}
pub fn block_use_then_let(shadow: fn(&str)) {
    use sqlx::query_as;
    query_as("from real_block_use");
    let query_as = shadow;
    query_as("from ghost_block_let");
}
pub fn inner_block(shadow: fn(&str)) {
    { let query = shadow; query("from ghost_inner"); }
    query("from real_outer");
}
pub fn block_use_over_parameter(query: fn(&str)) {
    use sqlx::query;
    query("from real_use_over_param");
}
pub fn nested_item(shadow: fn(&str)) {
    let query = shadow;
    fn inner() { query("from real_nested_fn"); }
    inner();
    let _ = query;
}
"#;
    assert_eq!(
        statics(&doc_of("lexical-shadow", lib)),
        set(&[
            "real_else",
            "real_before",
            "real_init",
            "real_block_use",
            "real_outer",
            "real_use_over_param",
            "real_nested_fn",
        ])
    );
}

/// `concat!`은 안쪽부터 한 리터럴로 접힌다. 안쪽 `concat!`을 따로 읽으면 `events_2026`이 `events`가
/// 되고, `format!`의 형식 문자열로 쓰인 `concat!`을 조각마다 읽으면 보간 자리에 닿은 `logs_`가 완성된
/// 이름이 된다. 접은 결과가 바깥 `+`와 맞닿으면 그 경계도 열려 있다. 보간되는 인자로 쓰인 `concat!`은 제 보간
/// 자리의 앞뒤를 물려받는다 — `{}{}`의 첫 인자 끝은 둘째 보간 값과 맞닿아 `whole_arg`가 이름의 앞부분일 뿐이다.
#[test]
fn nested_templates_are_folded_before_reading() {
    let lib = r#"
pub fn nested() -> &'static str {
    concat!(concat!("SELECT * FROM event", "s"), "_2026")
}
pub fn deeper() -> &'static str {
    std::concat!("SELECT * FROM ", concat!("au", core::concat!("dit", "_")), "log")
}
pub fn template(t: &str) -> String {
    format!(concat!("SELECT * FROM stable JOIN logs_", "{}"), t)
}
pub fn qualified_template(t: &str) -> String {
    std::format!(std::concat!("SELECT * FROM stable_q JOIN logs_q_", "{}"), t)
}
pub fn later_argument(t: &str) -> String {
    format!("{}{}", concat!("SELECT * FROM stable_arg JOIN whole", "_arg"), t)
}
pub fn template_then_suffix(t: &str) -> String {
    format!(concat!("SELECT * FROM stable_s JOIN prefix", "_s_")) + t
}
pub fn hole() -> &'static str {
    concat!("SELECT * FROM stable_h JOIN part_", env!("CARGO_PKG_NAME"), concat!("_x WHERE id IN (SELECT id FROM whole", "_h)"))
}
"#;
    let doc = doc_of("nested-templates", lib);
    assert_eq!(
        statics(&doc),
        set(&[
            "events_2026",
            "audit_log",
            "stable",
            "stable_q",
            "stable_arg",
            "stable_s",
            "stable_h",
            "whole_h",
        ]),
        "{doc:#}"
    );
    // logs_{} 둘, whole_arg{}, prefix_s_ + t, part_ + env!.
    assert_eq!(dynamics(&doc), 5, "{doc:#}");
}

/// 형식 문자열에 보간되는 인자는 제 보간 자리의 앞뒤와 맞닿는다. `format!("{}{}", "… JOIN head", t)`의 첫 인자를
/// 닫힌 문자열로 읽으면 실제 이름 `head2026`의 앞부분 `head`가 테이블이 됐다. 다른 보간 자리·글자와 맞닿은 쪽의
/// 이름만 동적이고, 공백으로 떨어진 인자와 같은 인자의 다른 이름은 그대로 정적이다. 자리 번호·이름 붙은 인자·
/// `write!`도 같고, 인자와 자리의 대응을 읽지 못하면 인자의 양끝을 모두 연다.
#[test]
fn interpolated_arguments_inherit_the_boundaries_of_their_slots() {
    let lib = r#"
use std::fmt::Write;
pub fn adjacent(t: &str) -> String {
    format!("{}{}", "SELECT * FROM keep_a JOIN head_a", t)
}
pub fn prefixed(t: &str) -> String {
    format!("{}{}", t, "SELECT * FROM keep_n")
}
pub fn suffix_text() -> String {
    format!("{}_2026", "SELECT * FROM keep_b JOIN head_b")
}
pub fn qualified(schema: &str) -> String {
    format!("SELECT * FROM {}.{}", schema, "tail_c")
}
pub fn indexed(t: &str) -> String {
    format!("{1}{0}", t, "SELECT * FROM keep_d JOIN head_d")
}
pub fn named(t: &str) -> String {
    format!("{sql}{t}", sql = "SELECT * FROM keep_e JOIN head_e")
}
pub fn written(out: &mut String, t: &str) {
    let _ = write!(out, "{}{}", "SELECT * FROM keep_f JOIN head_f", t);
}
pub fn nested(t: &str, flag: bool) -> String {
    format!("{}{}", if flag { "SELECT * FROM keep_g JOIN head_g" } else { "SELECT * FROM keep_h JOIN head_h" }, t)
}
pub fn spaced(t: &str) -> String {
    format!("{} {}", "SELECT * FROM keep_i JOIN whole_i", t)
}
pub fn parenthesised(t: &str) -> String {
    format!("({}) UNION ({})", "SELECT * FROM whole_j", "SELECT * FROM whole_k")
}
pub fn escaped(t: &str) -> String {
    format!("{}{{}}{}", "SELECT * FROM keep_l JOIN head_l", t)
}
pub fn mismatched(t: &str) -> String {
    format!("{:>1$} {}", "SELECT * FROM keep_m JOIN head_m", 8, t)
}
pub fn prose(t: &str) -> String {
    format!("{}{}", "delete the file from disk", t)
}
"#;
    let doc = doc_of("interpolated-args", lib);
    assert_eq!(
        statics(&doc),
        set(&[
            "keep_a", "keep_b", "keep_d", "keep_e", "keep_f", "keep_g", "keep_h", "keep_i",
            "whole_i", "whole_j", "whole_k", "keep_l", "keep_m", "keep_n",
        ]),
        "{doc:#}"
    );
    // head_a·b·d·e·f·g·h·l·m과 `FROM {}.{}`의 형식 문자열 자신. 앞이 보간 값과 맞닿은 `keep_n`은 온전한 이름이다.
    assert_eq!(dynamics(&doc), 10, "{doc:#}");
}

/// 맥락 없는 문자열의 암묵 별칭(`SELECT id userid FROM …`)은 `FROM` 뒤에 SQL 근거가 있으면 SQL이다 —
/// 산문 필터가 함께 버려 테이블이 사라졌었다. 근거 없는 같은 모양의 산문은 여전히 SQL이 아니다.
#[test]
fn implicit_column_aliases_with_sql_evidence_are_sql() {
    let lib = r#"
pub const ACTIVE: &str = "SELECT id userid FROM active_users WHERE id IS NOT NULL";
pub const ORDERED: &str = "select id userid from ordered_users order by id";
pub const BOUND: &str = "SELECT id userid FROM bound_users WHERE id = $1";
pub const HELP: &str = "Select an item from the list";
pub const MENU: &str = "Select one item from menu";
pub const WHERE_PROSE: &str = "Select a file from disk where it exists";
pub const REMOVE: &str = "Delete file from disk";
"#;
    let doc = doc_of("implicit-alias", lib);
    assert_eq!(
        statics(&doc),
        set(&["active_users", "ordered_users", "bound_users"]),
        "{doc:#}"
    );
    assert_eq!(dynamics(&doc), 0, "{doc:#}");
}

/// let 체인의 패턴은 그 뒤 피연산자부터 보이고, 다른 경로에서 들여온 같은 이름은 바깥의 SQL 임포트를
/// 가린다. 둘 다 놓치면 콜백·다른 함수에 넘긴 문자열이 테이블이 된다. 가려지기 전의 호출과 실제 SQL
/// 임포트, 이 모듈의 이름을 다시 들인 `use self::query;`는 그대로 읽는다.
#[test]
fn let_chains_and_foreign_imports_shadow_sql_api_names() {
    let lib = r#"
use sqlx::query;

mod other {
    pub fn query(_: &str) {}
    pub fn query_as(_: &str) {}
}

pub fn chain(handler: Option<fn(&str) -> bool>) {
    if let Some(query) = handler && { query("from ghost_chain"); true } { query("from ghost_chain_body"); }
}
pub fn chain_scrutinee(handler: Option<fn(&str) -> bool>) {
    if query("from real_scrutinee").is_ok() && let Some(query) = handler && query("from ghost_chain_tail") {}
    query("from real_after_chain");
}
pub fn while_chain(mut handler: Option<fn(&str) -> bool>) {
    while let Some(query) = handler.take() && query("from ghost_while") {}
}
pub fn block_import() {
    use crate::other::query;
    query("from ghost_import");
}
pub fn renamed_import() {
    use crate::other::query_as as query;
    query("from ghost_renamed");
}
pub fn grouped_import() {
    use crate::other::{query, query_as};
    query("from ghost_grouped");
    query_as("from ghost_grouped_as");
}
pub fn inner_block_import() {
    query("from real_before_block");
    {
        use crate::other::query;
        query("from ghost_inner_import");
    }
    query("from real_after_block");
}
pub fn anonymous_import() {
    use crate::other::query as _;
    query("from real_anonymous");
}
pub fn self_import_is_the_module_binding() {
    use self::query;
    query("from real_self_import");
}
pub fn foreign_import_keeps_plain_sql() {
    use crate::other::query;
    query("SELECT * FROM real_statement");
}
mod over_glob {
    use sqlx::*;
    use crate::other::query;
    pub fn f() { query("from ghost_over_glob"); query_as("from real_glob"); }
}
"#;
    let doc = doc_of("chain-import-shadow", lib);
    assert_eq!(
        statics(&doc),
        set(&[
            "real_scrutinee",
            "real_after_chain",
            "real_before_block",
            "real_after_block",
            "real_anonymous",
            "real_self_import",
            "real_statement",
            "real_glob",
        ]),
        "{doc:#}"
    );
}

/// 한정 경로의 첫 이름도 안쪽 스코프가 먼저다 — `use sqlx as sql;` 아래 블록이 `use crate::other as sql;`로 같은
/// 이름을 들이면 그 블록의 `sql::query(..)`는 평범한 함수다. 크레이트 별칭 표만 보면 안쪽 임포트를 지나쳐 바깥
/// 별칭으로 풀려 `from ghost_alias`가 확인된 SQL 인자로 읽혔다. 지역 `mod`·크레이트 이름 그대로를 가린 임포트·
/// 매크로 경로도 같고, 가려지기 전후와 다른 함수의 호출은 그대로 SQL이다.
///
/// 앞 `::`가 붙은 경로는 스코프의 이름이 아니라 외부 크레이트다 — `use crate::other as sqlx;` 아래의
/// `::sqlx::query("from absolute_real")`은 진짜 sqlx를 부른다. 앞 `::`를 버리고 지역 `sqlx`로 읽으면 그 테이블이
/// 빠졌다. 별칭 이름에 붙인 `::`(`::sql`)는 그 이름의 크레이트라 sqlx가 아니다.
#[test]
fn inner_scope_names_shadow_sql_crate_aliases_in_qualified_paths() {
    let lib = r#"
use sqlx as sql;
use diesel as orm;

mod other {
    pub fn query(_: &str) {}
    pub fn sql_query(_: &str) {}
    #[macro_export]
    macro_rules! query { ($($t:tt)*) => {}; }
}
pub fn alias() {
    sql::query("from real_before_alias");
    {
        use crate::other as sql;
        sql::query("from ghost_alias");
    }
    sql::query("from real_after_alias");
}
pub fn alias_after_use() {
    sql::query("from ghost_late_alias");
    use crate::other as sql;
}
pub fn nested_alias() {
    use crate::other as sql;
    { { sql::query("from ghost_nested_alias"); } }
}
pub fn local_module() {
    mod sql { pub fn query(_: &str) {} }
    sql::query("from ghost_local_mod");
}
pub fn crate_name_itself() {
    use crate::other as sqlx;
    sqlx::query("from ghost_crate_name");
}
pub fn member_import() {
    use crate::other::{self as sql};
    sql::query("from ghost_member");
}
pub fn diesel_alias() {
    orm::sql_query("from real_orm");
    {
        use crate::other as orm;
        orm::sql_query("from ghost_orm");
    }
}
pub fn macro_alias() {
    use crate::other as sql;
    sql::query!("from ghost_macro");
}
pub fn inner_alias_is_still_sql() {
    {
        use sqlx as inner;
        inner::query("from real_inner_alias");
    }
}
pub fn plain_sql_survives() {
    use crate::other as sql;
    sql::query("SELECT * FROM real_plain_statement");
}
pub fn absolute_path() {
    use crate::other as sqlx;
    ::sqlx::query("from absolute_real");
    ::sqlx::query!("from absolute_macro_real");
    sqlx::query("from ghost_absolute_local");
}
pub fn absolute_diesel() {
    use crate::other as diesel;
    ::diesel::sql_query("from absolute_orm_real");
    diesel::sql_query("from ghost_absolute_orm");
}
pub fn absolute_alias_names_a_crate() {
    ::sql::query("from ghost_absolute_alias");
    ::orm::sql_query("from ghost_absolute_orm_alias");
}
"#;
    let doc = doc_of("alias-shadow", lib);
    assert_eq!(
        statics(&doc),
        set(&[
            "real_before_alias",
            "real_after_alias",
            "real_orm",
            "real_inner_alias",
            "real_plain_statement",
            "absolute_real",
            "absolute_macro_real",
            "absolute_orm_real",
        ]),
        "{doc:#}"
    );
}

/// 2015 판에서 앞 `::`가 붙은 경로는 크레이트 루트부터 읽는다 — 루트가 `mod sqlx`를 정의했으면 `::sqlx::query(..)`는
/// 그 지역 함수다. 판을 가리지 않고 외부 크레이트로 읽으면 평범한 함수에 넘긴 `from ghost_…`가 테이블이 됐다.
/// 선언이 호출보다 뒤에 적혀도, 루트의 `use`·`extern crate .. as`가 묶은 이름이어도, 루트가 아닌 모듈 파일의
/// 호출이어도 같다. 2015 판의 `use sqlx::..` 경로도 루트부터 읽으니 하위 모듈이 들인 이름 역시 그 지역 모듈의
/// 것이다. 루트가 그 이름을 묶지 않았으면 2015 판에서도 외부 크레이트고, 2018 판 이후는 루트의 이름과 무관하게
/// 외부 크레이트다.
#[test]
fn absolute_sql_crate_paths_start_at_the_crate_root_in_edition_2015() {
    let local = "mod sqlx { pub fn query(_: &str) {} pub fn sql_query(_: &str) {} }\n";
    let calls = r#"
mod db;
pub fn function() { ::sqlx::query("from root_function"); }
pub fn macro_path() { ::sqlx::query!("from root_macro"); }
pub fn nested() { { let _ = || ::sqlx::query("from root_nested"); } }
pub mod imported {
    use sqlx::query;
    pub fn function() { query("from use_function"); }
    pub fn block() { use sqlx::query as q; q("from use_block"); }
    pub fn alias() { use sqlx as db; db::query("from use_alias"); }
    pub fn glob() { use sqlx::*; query_as("from use_glob"); }
}
"#;
    let db = "use sqlx::query_scalar;\n\
              pub fn in_module() { ::sqlx::query(\"from module_function\"); query_scalar(\"from module_use\"); }\n";
    let all = [
        "root_function",
        "root_macro",
        "root_nested",
        "module_function",
        "module_use",
        "use_function",
        "use_block",
        "use_alias",
        "use_glob",
    ];
    // 선언이 앞이든 뒤든 루트의 `mod sqlx`가 그 이름이다.
    for (tag, lib) in [
        ("edition-first", format!("{local}{calls}")),
        ("edition-last", format!("{calls}{local}")),
    ] {
        let doc = Workspace::with_edition(tag, "2015", &[("lib.rs", &lib), ("db.rs", db)]).doc();
        assert_eq!(statics(&doc), set(&[]), "{tag}: {doc:#}");
        // 2018 판 이후 같은 소스의 `::sqlx`는 외부 크레이트다.
        for edition in ["2018", "2021"] {
            let doc = Workspace::with_edition(
                &format!("{tag}-{edition}"),
                edition,
                &[("lib.rs", &lib), ("db.rs", db)],
            )
            .doc();
            assert_eq!(statics(&doc), set(&all), "{tag} {edition}: {doc:#}");
        }
    }

    // 루트의 `use`와 `extern crate .. as`가 묶은 이름.
    let lib = r#"
extern crate other_dep as diesel;
extern crate sqlx as db;
mod other { pub fn query(_: &str) {} }
use other as sqlx;
use sqlx::query;
pub fn imported() { ::sqlx::query("from ghost_root_use"); query("from ghost_root_import"); }
pub fn renamed_away() { ::diesel::sql_query("from ghost_extern_rename"); }
pub fn renamed_to() { ::db::query("from real_extern_rename"); }
"#;
    let doc = Workspace::with_edition("edition-bound", "2015", &[("lib.rs", lib)]).doc();
    assert_eq!(statics(&doc), set(&["real_extern_rename"]), "{doc:#}");

    // 루트가 그 이름을 묶지 않았으면 2015 판에서도 외부 크레이트다 — 블록의 같은 이름은 `::` 경로를 가리지 않는다.
    let lib = r#"
extern crate sqlx;
extern crate diesel;
mod other { pub fn query(_: &str) {} }
mod db;
pub fn plain() { ::sqlx::query("from real_root"); }
pub fn shadowed_in_block() {
    use other as sqlx;
    ::sqlx::query("from real_block");
    sqlx::query("from ghost_block");
}
pub fn orm() { ::diesel::sql_query("from real_orm"); }
pub mod imported { use sqlx::query; pub fn function() { query("from real_use"); } }
"#;
    let doc =
        Workspace::with_edition("edition-free", "2015", &[("lib.rs", lib), ("db.rs", db)]).doc();
    assert_eq!(
        statics(&doc),
        set(&[
            "real_root",
            "real_block",
            "real_orm",
            "real_use",
            "module_function",
            "module_use",
        ]),
        "{doc:#}"
    );

    // 한 파일을 두 루트가 실을 수 있고 답이 갈리면 어느 크레이트인지 모른다 — 루트 자신의 호출은 제 루트를 따른다.
    let lib = format!("{local}mod db;\npub fn in_lib() {{ ::sqlx::query(\"from ghost_lib\"); }}\n");
    let main = "mod db;\nfn main() { ::sqlx::query(\"from real_main\"); }\n";
    let doc = Workspace::with_edition(
        "edition-split",
        "2015",
        &[("lib.rs", &lib), ("main.rs", main), ("db.rs", db)],
    )
    .doc();
    assert_eq!(statics(&doc), set(&["real_main"]), "{doc:#}");
    // 답이 갈린 `db.rs`의 두 호출은 버리지 않고 동적 사실로 남긴다.
    assert_eq!(dynamics(&doc), 2, "{doc:#}");

    // 루트 파일을 읽지 못한 2015 판 타깃의 모듈도 같다 — 루트가 그 이름을 묶었는지 모른다.
    let doc = Workspace::with_edition(
        "edition-unread",
        "2015",
        &[("lib.rs", "mod db;\nfn broken( {\n"), ("db.rs", db)],
    )
    .doc();
    assert_eq!(statics(&doc), set(&[]), "{doc:#}");
    assert_eq!(dynamics(&doc), 2, "{doc:#}");
}

/// `#[cfg]`가 붙은 크레이트 루트의 선언은 그 빌드에서만 이름을 묶는다 — 2015 판의 `::sqlx::..`·`use sqlx::..`가
/// 읽는 이름이다. 어느 빌드에도 없는 `#[cfg(any())] mod sqlx {}`를 선언으로 치면 진짜 sqlx 호출이 없는 모듈의
/// 것으로 읽혀 `from real_…`이 사실도 한계도 없이 사라졌다. 테스트 빌드에만 있는 `#[cfg(test)] mod sqlx`는 테스트
/// 코드에서만 가리고, 일부 빌드에만 있는 선언(`#[cfg(feature = "mock")] mod sqlx`)은 어느 쪽인지 모르는 것이다 —
/// 확정한 관계도 조용한 누락도 아닌 동적 사실로 남는다.
#[test]
fn conditional_crate_root_names_bind_only_in_their_builds() {
    let db = "use sqlx::query_scalar;\n\
              pub fn in_module() { ::sqlx::query(\"from module_function\"); query_scalar(\"from module_use\"); }\n";

    // 어느 빌드에도 없는 선언은 이름을 묶지 않는다 — 판과 무관하다.
    let lib = r#"
extern crate sqlx;
#[cfg(any())] mod sqlx { pub fn query(_: &str) {} }
#[cfg(all(test, not(test)))] use other as sqlx;
mod other { pub fn query(_: &str) {} }
mod db;
pub fn absolute() { ::sqlx::query("from real_absolute"); }
pub fn imported() { use sqlx::query; query("from real_import"); }
pub fn relative() { sqlx::query("from real_relative"); }
pub fn macro_path() { ::sqlx::query!("from real_macro"); }
pub mod sub { use sqlx::*; pub fn glob() { query_as("from real_glob"); } }
"#;
    for edition in ["2015", "2018", "2021"] {
        let doc = Workspace::with_edition(
            &format!("cfg-dead-{edition}"),
            edition,
            &[("lib.rs", lib), ("db.rs", db)],
        )
        .doc();
        assert_eq!(
            statics(&doc),
            set(&[
                "real_absolute",
                "real_import",
                "real_relative",
                "real_macro",
                "real_glob",
                "module_function",
                "module_use",
            ]),
            "{edition}: {doc:#}"
        );
        assert_eq!(dynamics(&doc), 0, "{edition}: {doc:#}");
    }

    // 테스트 빌드에만 있는 선언은 테스트 코드에서만 가린다.
    let lib = r#"
#[cfg(not(test))] extern crate sqlx;
#[cfg(test)] mod sqlx { pub fn query(_: &str) {} pub fn query_scalar(_: &str) {} }
mod db;
use sqlx::query_scalar;
pub fn absolute() { ::sqlx::query("from real_absolute"); }
pub fn imported() { use sqlx::query; query("from real_import"); }
pub fn root_import() { query_scalar("from real_root_import"); }
pub fn relative() { sqlx::query("from real_relative"); }
#[cfg(not(test))] pub mod prod { pub fn only() { ::sqlx::query("from real_prod_only"); } }
#[cfg(test)]
mod tests {
    use sqlx::query;
    pub fn absolute() { ::sqlx::query("from ghost_test_absolute"); }
    pub fn imported() { query("from ghost_test_import"); }
}
#[test]
fn direct() {
    ::sqlx::query("from ghost_test_fn");
    sqlx::query("from ghost_test_relative");
    query_scalar("from ghost_test_root_import");
}
"#;
    let doc = Workspace::with_edition("cfg-test", "2015", &[("lib.rs", lib), ("db.rs", db)]).doc();
    assert_eq!(
        statics(&doc),
        set(&[
            "real_absolute",
            "real_import",
            "real_root_import",
            "real_relative",
            "real_prod_only",
            "module_function",
            "module_use",
        ]),
        "{doc:#}"
    );
    assert_eq!(dynamics(&doc), 0, "{doc:#}");

    // 일부 빌드에만 있는 선언 — 나머지 빌드에서는 외부 크레이트다(`extern crate`를 적었든 아니든).
    let calls = r#"
pub fn absolute() { ::sqlx::query("from maybe_absolute"); }
pub fn imported() { use sqlx::query; query("from maybe_import"); }
pub fn relative() { sqlx::query("from maybe_relative"); }
pub fn macro_path() { ::sqlx::query!("from maybe_macro"); }
pub fn glob() { use sqlx::*; query_as("from maybe_glob"); }
pub fn sentence() { ::sqlx::query("SELECT id FROM sentence_call"); }
pub fn sentence_macro() { ::sqlx::query!("SELECT id FROM sentence_macro"); }
"#;
    let mock = "#[cfg(feature = \"mock\")] mod sqlx { pub fn query(_: &str) {} }\n";
    for (tag, head) in [
        (
            "cfg-feature-extern",
            "#[cfg(not(feature = \"mock\"))] extern crate sqlx;\n",
        ),
        ("cfg-feature-bare", ""),
    ] {
        let lib = format!("{head}{mock}{calls}");
        let doc = Workspace::with_edition(tag, "2015", &[("lib.rs", &lib)]).doc();
        // 그것만으로 SQL 문장인 리터럴은 어느 함수에 넘겼든 읽는다 — 동적 사실을 겹쳐 내지 않는다.
        assert_eq!(
            statics(&doc),
            set(&["sentence_call", "sentence_macro"]),
            "{tag}: {doc:#}"
        );
        assert_eq!(dynamics(&doc), 5, "{tag}: {doc:#}");
        assert!(
            limitations(&doc)
                .iter()
                .any(|l| l.starts_with("unjoined-dynamic-relations: 5 ")),
            "{tag}: {doc:#}"
        );
    }

    // 조건들이 모든 빌드를 덮으면 그 이름은 어느 빌드에서나 지역 모듈이다.
    let lib = format!(
        "{mock}#[cfg(not(feature = \"mock\"))] mod sqlx {{ pub fn query(_: &str) {{}} }}\n{calls}"
    );
    let doc = Workspace::with_edition("cfg-feature-covered", "2015", &[("lib.rs", &lib)]).doc();
    assert_eq!(
        statics(&doc),
        set(&["sentence_call", "sentence_macro"]),
        "{doc:#}"
    );
    assert_eq!(dynamics(&doc), 0, "{doc:#}");
}

/// 모듈과 블록의 `#[cfg]` 선언도 그 빌드에서만 이름을 묶는다. 조건을 보지 않으면 없는 선언이 SQL API 이름을 가려
/// 실제 호출이 사라진다(`#[cfg(any())] fn query`, 테스트가 아닌 코드에서 본 `#[cfg(test)] use crate::mock::query;`).
/// 일부 빌드에서만 가려지는 이름은 동적 사실이고, 선언이 있는 빌드에서 늘 SQL 크레이트의 것인 이름
/// (`#[cfg(feature = "pg")] use sqlx::query;`)은 그대로 확정한다.
#[test]
fn conditional_declarations_shadow_sql_names_only_in_their_builds() {
    let lib = r#"
use sqlx::query;
mod mock { pub fn query(_: &str) {} pub fn query_as(_: &str) {} }
#[cfg(any())] mod sqlx { pub fn query(_: &str) {} }
pub fn dead_mod() { sqlx::query("from real_dead_mod"); }
pub fn dead_fn() { #[cfg(any())] fn query(_: &str) {} query("from real_dead_fn"); }
pub mod view {
    use sqlx::query;
    pub fn prod() { #[cfg(test)] use crate::mock::query; query("from real_prod_view"); }
    #[test] fn test() { #[cfg(test)] use crate::mock::query; query("from ghost_test_view"); }
    #[cfg(test)] fn helper() { #[cfg(not(test))] use crate::mock::query; query("from real_test_view"); }
}
pub mod feature {
    use sqlx::query;
    pub fn shadowed() { #[cfg(feature = "mock")] use crate::mock::query; query("from maybe_feature_fn"); }
    pub fn covered() {
        #[cfg(feature = "mock")] use crate::mock::query;
        #[cfg(not(feature = "mock"))] fn query(_: &str) {}
        query("from ghost_feature_covered");
    }
}
pub mod pg {
    #[cfg(feature = "pg")] use sqlx::query;
    #[cfg(feature = "pg")] pub fn gated() { query("from real_feature_import"); }
}
pub mod split {
    #[cfg(feature = "pg")] use sqlx::query;
    #[cfg(not(feature = "pg"))] use crate::mock::query;
    pub fn either() { query("from maybe_split_import"); }
}
pub mod alias {
    #[cfg(test)] use crate::mock as sqlx;
    pub fn prod() { sqlx::query("from real_alias_prod"); }
    #[test] fn test() { sqlx::query("from ghost_alias_test"); }
}
pub mod feature_alias {
    #[cfg(feature = "mock")] use crate::mock as sqlx;
    pub fn either() { sqlx::query("from maybe_alias_feature"); }
}
pub mod test_import {
    #[cfg(test)] use sqlx::query_as;
    #[cfg(test)] fn helper() { query_as("from real_test_import"); }
    pub fn unbound() { query_as("from maybe_absent_import"); }
}
"#;
    let doc = doc_of("cfg-scopes", lib);
    assert_eq!(
        statics(&doc),
        set(&[
            "real_dead_mod",
            "real_dead_fn",
            "real_prod_view",
            "real_test_view",
            "real_feature_import",
            "real_alias_prod",
            "real_test_import",
        ]),
        "{doc:#}"
    );
    // maybe_feature_fn, maybe_split_import, maybe_alias_feature, maybe_absent_import.
    assert_eq!(dynamics(&doc), 4, "{doc:#}");
    assert!(
        limitations(&doc)
            .iter()
            .any(|l| l.starts_with("unjoined-dynamic-relations: 4 ")),
        "{doc:#}"
    );
}

/// `use sqlx;`는 크레이트 이름을 그대로 들인다 — 뒤따르는 `sqlx::query(..)`는 그 크레이트의 호출이다. 다른 경로의
/// 임포트처럼 적으면 `sqlx`가 가려진 이름이 되어 SQL 호출이 사실도 한계도 없이 사라졌다. 2015 판에서는 그
/// `use`도 크레이트 루트의 이름을 읽는다.
#[test]
fn single_name_crate_imports_keep_the_crate_name() {
    let lib = r#"
pub mod plain { use sqlx; pub fn f() { sqlx::query("from real_single"); } }
pub mod grouped { use sqlx::{self, query_as}; pub fn f() { sqlx::query("from real_self"); query_as("from real_grouped"); } }
pub mod orm { use diesel; pub fn f() { diesel::sql_query("from real_orm"); } }
pub fn block() { use sqlx; sqlx::query("from real_block"); }
pub mod other { pub mod sqlx { pub fn query(_: &str) {} } }
pub mod nested { use super::other::sqlx; pub fn f() { sqlx::query("from ghost_nested"); } }
"#;
    let all = [
        "real_single",
        "real_self",
        "real_grouped",
        "real_orm",
        "real_block",
    ];
    for edition in ["2015", "2021"] {
        let head = if edition == "2015" {
            "extern crate sqlx;\nextern crate diesel;\n"
        } else {
            ""
        };
        let doc = Workspace::with_edition(
            &format!("single-{edition}"),
            edition,
            &[("lib.rs", &format!("{head}{lib}"))],
        )
        .doc();
        assert_eq!(statics(&doc), set(&all), "{edition}: {doc:#}");
        assert_eq!(dynamics(&doc), 0, "{edition}: {doc:#}");
    }

    // 2015 판 루트가 그 이름을 지역 모듈로 묶었으면 `use sqlx;`가 들이는 것도 그 모듈이다.
    let lib = r#"
mod sqlx { pub fn query(_: &str) {} }
pub mod plain { use sqlx; pub fn f() { sqlx::query("from ghost_single"); } }
"#;
    let doc = Workspace::with_edition("single-local", "2015", &[("lib.rs", lib)]).doc();
    assert_eq!(statics(&doc), set(&[]), "{doc:#}");
    assert_eq!(dynamics(&doc), 0, "{doc:#}");
}

/// `COPY`는 이름을 바로 뒤에서 읽고 데이터의 자리(`STDIN`)를 관계로 내지 않는다. 달러 인용 안의 낱말도 관계가 아니다.
#[test]
fn copy_and_dollar_quotes_do_not_invent_relations() {
    let doc = doc_of(
        "copy",
        r##"
pub async fn run(c: &C) {
    sqlx::query("COPY w1 FROM STDIN");
    sqlx::query("COPY orders TO STDOUT");
    sqlx::query("SELECT $q$hello FROM nope$q$ FROM t1");
    c.copy_in_raw("COPY users (id, name) FROM STDIN WITH (FORMAT csv)").await;
    c.note("Copy the file from disk");
}
"##,
    );
    let expected: BTreeSet<String> = ["orders", "t1", "users", "w1"].map(String::from).into();
    assert_eq!(statics(&doc), expected);
}

/// `EXECUTE`가 실행하는 달러 인용, 스테이지·파일로 내보내는 `COPY INTO`, 옛 문법의 `COPY BINARY`에서도 관계를 읽는다.
/// 문자열로 건너뛴 달러 인용이 SQL 문장이면 dynamic으로 센다 — v0.8.0이 내던 관계가 표시 없이 사라지지 않는다.
#[test]
fn executed_quotes_and_copy_unloads_keep_their_relations() {
    let doc = doc_of(
        "copy-unload",
        r##"
pub async fn run(c: &C) {
    sqlx::query("CREATE FUNCTION f() RETURNS void AS $$ BEGIN EXECUTE $q$ DELETE FROM dynq $q$; END $$ LANGUAGE plpgsql");
    sqlx::query("COPY INTO 's3://b/x' FROM unloaded_t2");
    sqlx::query("COPY INTO @stage/x FROM unloaded_t");
    sqlx::query("COPY INTO loaded_t FROM @stage");
    sqlx::query("COPY BINARY legacy FROM STDIN");
}
"##,
    );
    let expected: BTreeSet<String> = ["dynq", "legacy", "loaded_t", "unloaded_t", "unloaded_t2"]
        .map(String::from)
        .into();
    assert_eq!(statics(&doc), expected);
    assert_eq!(doc["limitations"], serde_json::json!([]));

    let doc = doc_of(
        "quoted-statement",
        r##"
pub async fn run(c: &C) {
    sqlx::query("SELECT cron.schedule('j', $$DELETE FROM hidden$$) FROM seen");
}
"##,
    );
    assert_eq!(statics(&doc), BTreeSet::from(["seen".to_string()]));
    assert!(
        doc["limitations"].to_string().contains("unjoined-dynamic"),
        "{doc:#?}"
    );
}
