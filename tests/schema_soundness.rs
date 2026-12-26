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
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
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
