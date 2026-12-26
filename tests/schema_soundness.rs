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
