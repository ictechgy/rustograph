# rustograph

<img src="icon.png" alt="rustograph's bird mascot" width="112" height="112" align="right">

**See everything a Rust change reaches before you make it, in output short enough for a coding agent to read.**

[한국어](README.ko.md)

rustograph reads a Cargo workspace and builds one dependency graph of its crates, modules, types and functions. Change impact, unused code, cycles and layer rules are all queries over that graph. It works from source, so you don't have to build the workspace first.

## 30-Second Quickstart

```bash
brew install ictechgy/tap/rustograph      # macOS or Linux; you also need a Rust toolchain

cargo new --lib shop && cd shop
cat > src/lib.rs <<'RUST'
pub fn price() -> u32 { 10 }
pub fn total() -> u32 { price() * 2 }
pub fn receipt() -> String { format!("{}", total()) }
RUST
rustograph impact --format agent shop::price
```

Each symbol that depends on `price` takes one line. `d1` is a direct user and `d2` is one step further away:

```text
[IMPACT] price (src/lib.rs:1) | reached:2 | depth:2
  d1 src/lib.rs:2 total [direct] | pub fn total() -> u32 { price() * 2 }
  d2 src/lib.rs:3 receipt [direct] | pub fn receipt() -> String { format!("{}", total()) }
unknown: 1 repo-wide limitation(s) (see --format language-traversal)
```

In your own workspace, run `rustograph search NAME` to find the exact id, then pass it to `impact`. The `unknown:` line counts what the analysis could not see.

## When to use `grep` or LSP, and when to use `rustograph`

| Task | Best tool | Why |
| --- | --- | --- |
| Find text, comments, strings or a uniquely named symbol | **`grep`** | Instant, with nothing to install |
| Jump to a definition, list direct references, rename | **LSP (rust-analyzer)** | It resolves types. By default rustograph matches `x.m()` by method name, so it is less precise here |
| Everything a change reaches, over any number of steps | **`rustograph impact`** | Follows the whole graph in one command and marks uncertain steps as `candidate` |
| Callers of code that a patch changed or deleted | **`rustograph change-impact`** | Compares separate before and after graphs |
| Unused code, cycles and layer rules in CI | **`rustograph dead` / `cycles` / `rules`** | Needs the whole graph, and can fail the build with `--strict` |
| A web or mobile client, or a database table, on the other side | **[`isthmus`](https://github.com/ictechgy/isthmus)** | The link is a string, which no Rust-only tool can follow |

rustograph reports facts about the graph, never "safe to delete". Macros, `dyn` dispatch and generics limit what it can see: read [Known limitations](#known-limitations) before you act on a result.

## Part of `isthmus`: the Rust engine

[isthmus](https://github.com/ictechgy/isthmus) is the front door to a family of eight language engines, and rustograph is its **Rust engine**. Use rustograph alone for questions inside Rust. Start from isthmus when a change crosses into another language or a database:

```bash
npx isthmus-cli try ./server ./web     # does every client call still match a server route?
```

With rustograph on your `PATH`, isthmus runs it for directories with a `Cargo.toml`. It reads axum and actix-web routes, reqwest and ureq calls, and SQL, sqlx, diesel and SeaORM table uses. Install the engine for the other side too. The npm package is `isthmus-cli`; plain `npx isthmus` runs an unrelated package.

<details>
<summary>The other engines in the family</summary>

[cartograph](https://github.com/ictechgy/cartograph) (Swift/iOS) ·
[kartograph](https://github.com/ictechgy/kartograph) (Kotlin/Java) ·
[dartograph](https://github.com/ictechgy/dartograph) (Dart/Flutter) ·
[gartograph](https://github.com/ictechgy/gartograph) (Go) ·
[pythograph](https://github.com/ictechgy/pythograph) (Python) ·
[tsograph](https://github.com/ictechgy/tsograph) (TypeScript/JavaScript) ·
[schemagraph](https://github.com/ictechgy/schemagraph) (SQL/databases)

</details>

## Install

| Method | Command |
| --- | --- |
| Homebrew, prebuilt (macOS, Linux) | `brew install ictechgy/tap/rustograph` |
| Cargo, from source (Rust 1.96+) | `cargo install --locked --git https://github.com/ictechgy/rustograph --tag v0.10.0 rustograph` |
| Release archive (macOS, Linux, Windows) | [Download **v0.10.0**](https://github.com/ictechgy/rustograph/releases/tag/v0.10.0) |

rustograph runs `cargo` and `rustc` to read the workspace, so both must be on your `PATH`. The Cargo command uses the dependency lockfile committed at that tag. The Homebrew tap is updated separately, so check `rustograph --version` after installing.

<details>
<summary>Build from a checkout, or add type-resolved analysis (<code>--semantic</code>)</summary>

```bash
git clone https://github.com/ictechgy/rustograph.git
cd rustograph
cargo build --release                        # target/release/rustograph
cargo build --release --features semantic    # adds --semantic (rust-analyzer crates, a much larger build)
```

With that build, `rustograph graph --level symbol --semantic` resolves method calls by receiver type and walks macro expansions. **`--semantic` runs the analyzed workspace's build scripts and procedural macros.** Read [Security: trust boundary](#security-trust-boundary) before you use it on code you do not trust.

</details>

## Commands

Run these from the workspace root, or add `--dir PATH`.

| Question | Command |
| --- | --- |
| What is the exact id of this symbol? | `rustograph search entry` |
| What does changing this affect? | `rustograph impact --format agent mycrate::Type` |
| What does this depend on? | `rustograph reach --format agent mycrate::api::list_users` |
| What is directly around this symbol, in both directions? | `rustograph query mycrate::module::f --depth 2` |
| How does A reach B? | `rustograph paths mycrate::a mycrate::b` |
| What does this patch affect? | `rustograph change-impact --base main --head HEAD` |
| What is unused, and why is this still alive? | `rustograph dead` · `rustograph dead --explain mycrate::f` |
| Are there dependency cycles? | `rustograph cycles --level module --strict` |
| Does the code follow our layers? | `rustograph rules --strict` |
| Which dependencies are unused or duplicated? | `rustograph deps --strict` |
| Can I have the graph itself? | `rustograph graph --level type --format mermaid` |

<details>
<summary>More examples by command</summary>

```bash
# Graph: deterministic JSON, module level by default
rustograph graph --level crate --deps            # packages, including external crates
rustograph graph --level symbol                  # call / references / implements / signature
rustograph graph --out .rustograph/graph.json    # save it, then reuse it:
rustograph cycles --graph .rustograph/graph.json --strict
rustograph graph --focus mycrate::sub            # keep one subtree; what it drops is counted in limitations
rustograph graph --target x86_64-pc-windows-msvc # evaluate cfg for that target

# Cycles: tentative edges are left out and counted
rustograph cycles --level symbol --strict
rustograph cycles --level module --exclude-nested-modules  # ignore parent/child-only cycles

# Unused code, always at symbol level
rustograph dead --retain-public                  # library: keep the exported API
rustograph dead --tests                          # also keep #[test] / #[bench]
rustograph dead --exclude-tests                  # drop #[cfg(test)] subtrees
rustograph dead --root mycrate::setup            # add a retention root
rustograph dead --retain-external-trait-impls    # keep Drop / Display / Iterator / From impls of reachable types

# Layer rules
rustograph rules --format sarif                  # for GitHub code scanning
rustograph rules --write-baseline                # freeze today's violations in the `baseline:` file
rustograph rules --baseline base.txt             # fail only on new ones

# One symbol, as JSON
rustograph impact mycrate::Type --depth 3
rustograph impact mycrate::Type --depth 0        # no depth limit, still bounded by --max
rustograph paths mycrate::a mycrate::b --max 50 --budget 200000

# A patch
rustograph change-impact --base HEAD --working-tree

# Facts for isthmus
rustograph schema --out schema-facts.json
rustograph routes --role server --out routes.json
rustograph routes --role client --wrappers http-wrappers.json --out calls.json
rustograph reach --roots-from routes.json
rustograph impact --format language-traversal --roots-from calls.json
```

</details>

### Output for agents: `--format agent`

`impact` and `reach` accept `--format agent`. It follows the graph up to 128 steps and prints plain text sized for an agent's context.

| Part | Meaning |
| --- | --- |
| `reached:23 \| depth:3` | Number of symbols reached, and the deepest step |
| `d1`, `d2`, … | Steps from the symbol you asked about, nearest first |
| `[direct]` / `[candidate]` | Every step is confirmed, or at least one is a guess such as a same-name method |
| `... +3 more` | Only the nearest 20 symbols are listed; the rest are counted |
| `truncated:<reasons>` | The traversal itself stopped early |
| `not-found:` | The id is not in the graph. Ids must be exact, so find them with `rustograph search` |
| `unknown:` | Number of repository-wide limitations. It does not mean "nothing else breaks" |

For the full evidence, use `--format language-traversal`. With `--graph`, source previews are left out because line numbers in a saved graph may no longer match your files.

<details>
<summary>JSON from <code>query</code> and plain <code>impact</code></summary>

- The report has `level`, `depth`, `truncated`, every edge kind between neighbors, and the project's `limitations`. Optional fields without a value are omitted: no `tentative` means confirmed, and no `truncated` means complete.
- Each neighbor has `evidence` and a per-relationship `edge_evidence` (`direct` or `candidate`). One tentative hop makes the whole path a candidate. A confirmed reference does not confirm a tentative call between the same two symbols, so read `edge_evidence`, not only `edges`.
- `impact` follows incoming dependencies only. Two symbols that share a dependency do not affect each other. `query` walks both directions.
- Each neighbor appears once per direction, at its shortest depth. The starting symbol is not listed as its own neighbor.
- The default depth is 1, except for MCP `rustograph_impact`, where it is 0. `--depth 0` means no depth limit. `--max` still applies, and `truncated` is true only when a record was actually left out.
- Ids identify declarations within one analyzed revision. Since 0.7.0, declarations that share a path get separate ids, so regenerate everything keyed by id after a source update. See [source identity](docs/MIGRATING-SOURCE-IDENTITY.md).

</details>

### Exit codes, flags and limits

| Code | Meaning |
| --- | --- |
| `0` | Success |
| `1` | A `--strict` check found something |
| `2` | Usage or analysis error |
| `64` | `reach` and `impact --format language-traversal\|agent` only: a usage error (stdout stays empty), or an id that is not in the graph (the output is still written) |

<details>
<summary>Shared flags and numeric limits</summary>

- A flag or argument that a command does not use is a usage error, not silently ignored. Examples: `cycles --out`, `query --format`, `paths --role`. `rustograph help` lists the flags of each command.
- `graph`, `cycles`, `dead`, `rules`, `query`, `impact`, `paths`, `search` and `mcp` take `--dir` or `--graph`, and share `--deps`, `--tests`, `--retain-public`, `--semantic`, `--no-cache`, `--focus`, `--target` and `--exclude-tests`.
- Values above a limit are usage errors. They are never clipped.

| Flag | Commands | Maximum |
| --- | --- | --- |
| `--max` | `query`, `impact`, `search` | 10,000 |
| `--depth` | `query`, `impact` | 64 (`0` = no depth limit) |
| `--max` / `--budget` | `paths` | 1,024 / 1,000,000 |
| `--max-depth` / `--max-reached` | `reach`, `impact --format language-traversal\|agent` | 128 / 100,000 |

</details>

## MCP server

```bash
rustograph mcp                                   # analyzes once at startup
rustograph mcp --graph .rustograph/graph.json    # or serves a saved graph
```

The server speaks JSON-RPC over stdio and offers ten tools: `rustograph_summary`, `rustograph_query`, `rustograph_impact`, `rustograph_paths`, `rustograph_search`, `rustograph_cycles`, `rustograph_dead`, `rustograph_rules`, `rustograph_deps` and `rustograph_change_impact`. Graph queries answer from the startup snapshot, so restart the server after you edit code. A partial id is refused with a list of candidates.

<details>
<summary>Request limits, errors, and how <code>rustograph_deps</code> picks a workspace</summary>

- One request is one line of at most 1 MiB (1,048,576 bytes, without the line ending). A longer line gets a JSON-RPC `-32600` error with `id: null`; the server discards it and reads the next one.
- Tools have the same numeric limits as the CLI and publish them as JSON Schema `maximum`. A larger value returns an `isError` result, and so does a wrong JSON type, such as `"retainPublic": "true"`, a `roots` that is not an array of strings, or an `arguments` that is not an object.
- Responses are never cut short. `rustograph_dead` and `dead --format json` list the document's `limitations` after their own, as the text output does.
- `rustograph_deps` needs the complete workspace graph, so its first call analyzes the `--dir` workspace separately. With `--graph`, it answers only when that is the workspace the snapshot came from (compared as a directory, so symbolic links match). Otherwise, or when the snapshot records no absolute `workspace`, it returns an error. Start the server with the matching `--dir`, or without `--graph`. It never runs `cargo` for a path taken from a snapshot.

</details>

## Rules — .rustograph.yml

```yaml
components:
  core: ["mycrate::core/**"]
  ui:   ["mycrate::ui/**"]
deps:
  ui: [core]
  core: []            # allowlist: anything not listed is a violation
deny:
  core: [ui]          # deny beats allow
signature:
  ui: [ui, core]      # exported signatures may mention only these
baseline: .rustograph/rules-baseline.txt  # known violations (optional)
```

To adopt rules in an existing project, set `baseline:` and run `rules --write-baseline` once. Later `--strict` runs fail only on new violations, and the report counts `baselined` and `stale_baseline` entries. A stale entry means that violation is gone, so you can regenerate the file. Modules that no component covers are reported separately, because an unchecked module has not passed.

<details>
<summary>Configuration errors, baseline paths and SARIF locations</summary>

- A file that would silently turn rules off is an error: an unknown key (`component:` for `components:`), a `deps`, `deny` or `signature` key that names an undefined component, or a file with no components. `rules` exits 2 and MCP `rustograph_rules` returns an error that names the cause. Only keys are checked, so lists may hold component names or module patterns.
- A baseline holds one `rule|from|to|kind` key per line and allows `#` comments.
- `baseline:` is relative to the rules file and must stay inside `--dir`, because the rules file comes from the analyzed repository and `--write-baseline` creates files. Absolute paths, a `..` that leaves `--dir`, and symbolic links that leave it are rejected before anything is read or written. This also holds for a `--config` outside `--dir` and for the MCP server. A `..` that stays inside is fine (`--config sub/.rustograph.yml` can name `../base.txt`), and a `--baseline FILE` you type yourself may point anywhere.
- SARIF locations are URIs relative to the workspace root (`uriBaseId: "%SRCROOT%"`, RFC 3986 percent-encoding), so logs contain no local absolute path. A violation in a file outside the root, such as a `#[path]` module, has no location and its message says so. With `--graph`, the root is the one the snapshot recorded.

</details>

## Git change review — `change-impact`

```bash
rustograph change-impact --base main --head HEAD --depth 2
rustograph change-impact --base HEAD --working-tree    # staged, unstaged and untracked files
```

It maps a patch to declarations in the changed files, then lists their callers and the tests and entry points connected to them. Before and after are analyzed separately, so a deleted function still shows who called it. Use the results to plan a review. They cover whole files, and an empty result does not mean that the change is safe or that tests can be skipped. See [Git change review](docs/CHANGE-IMPACT.md) for capture rules and output fields.

## Facts for isthmus

These commands write the documents that isthmus joins across languages. Every fact uses the same symbol ids as `impact` and `reach`, so a trace can run from an HTTP route to its handler, to a table, and back to client code.

| Command | What it exports | Rules |
| --- | --- | --- |
| `rustograph routes --role server` | axum 0.7/0.8 and actix-web 4 routes (`route-decl`) | [HTTP-ROUTES](docs/HTTP-ROUTES.md) (Korean) |
| `rustograph routes --role client` | reqwest and ureq requests (`route-call`) | [HTTP-CLIENT](docs/HTTP-CLIENT.md) (Korean) |
| `rustograph schema` | SQL, sqlx, diesel and SeaORM table and column uses | [Below](#persistence-facts--schema) |
| `rustograph reach` / `impact --format language-traversal` | What the given symbols depend on, or what depends on them | [LANGUAGE-TRAVERSAL](https://github.com/ictechgy/isthmus/blob/main/docs/LANGUAGE-TRAVERSAL.md) |

Anything that cannot be read from source becomes a `dynamic` fact or a counted limitation. rustograph never invents a route or a table.

### Persistence facts — `schema`

<details>
<summary>What is read, how SQL is scanned, and which symbol owns a fact</summary>

The output is an isthmus `bridge-facts` v1 document (`platform: "rust"`, `target: "persistence"`). isthmus compares it with `schemagraph facts` to find missing or unused schema objects and column drift.

**Sources**

- SQL-looking string literals, also inside `format!`-style macros: relations after `FROM`, `JOIN`, `INTO`, `UPDATE`, `TABLE`, `TRUNCATE` and `COPY`. `schema.table` qualifiers and quoted identifiers are kept.
- `sqlx::query*` macros and functions. Non-literal arguments become `dynamic` facts, and so does `sqlx::query*_file!`, whose SQL lives in a file.
- `diesel::table!` bodies, and structs with `#[diesel(table_name = …)]` or `#[sea_orm(table_name = "…")]`, including `column_name` and `sqlx::rename` columns.
- diesel paths such as `users::table`, `users::dsl::id` and `users::columns::name`, when the workspace declares that `table!`. Other paths of the same shape stay `dynamic`.

Unqualified `query!`, `sql_query` and `table!` count only when the file imports them from `sqlx` or `diesel`. Files that do not parse, unusual `table!` bodies and column attributes without a table are counted in `limitations`.

**SQL text** is read by a token scanner that follows the rules shared by the isthmus persistence engines. These are not relation uses:

- `FROM` directly inside function arguments, as in `EXTRACT(YEAR FROM created_at)`, `TRIM(BOTH ' ' FROM name)` and `SUBSTRING(name FROM 2)`. A subquery inside them still counts.
- An unqualified name that is a CTE of the same `;`-separated statement. Unquoted names ignore case. The rule covers the whole statement, so `WITH users AS (SELECT * FROM users …)` also drops the real `users`.
- The operand of `IS [NOT] DISTINCT FROM`.

`COPY t FROM STDIN` and `COPY INTO 's3://…' FROM t` both refer to `t`. A PostgreSQL dollar quote (`$tag$ … $tag$`) is a string, except in a `DO` block, a function body or text that `EXECUTE` runs. A skipped quote that looks like SQL is counted in `unjoined-dynamic-relations:`.

**Owning symbol** (`symbol.usr`, always a vertex in the graph)

| Where the use is | Owner |
| --- | --- |
| Function, impl method (`Type::method`, `Type::<Trait>::method`), trait default method, `const`/`static` initializer | That item |
| `table_name` attribute or field column | The struct |
| Associated const in an impl | The impl's self type |
| Top-level `table!`, or a file outside the module tree | None; counted in `missing-relation-usrs:` |

</details>

### Server routes — `routes --role server`

<details>
<summary>Supported axum and actix-web patterns</summary>

The output has `platform: "rust"`, `target: "http"` and one `route-decl` per method and path template. `symbol.usr` is the handler.

- **axum** (`dispatch: "specificity"`: static, then parameter, then catch-all): `Router::new().route(..)` chains, method routers (`get`, `post`, `any`, `on(MethodFilter)`, …), `nest`, `merge`, local `let` and reassignment, and crate functions that return routers. Path syntax follows the resolved version: `:id` and `*rest` for 0.7; `{id}`, `{*rest}` and `{{` for 0.8.
- **actix-web** (`dispatch: "registration-order"`, one `order.group` per `App` and one `order.index` per resource): `#[get("/x/{id}")]`-style macros, `web::resource().route(web::get().to(h))`, `web::scope`, `App::route`, `configure`, guards (`narrowed`), `{id:\d+}` (`paramConstraints`), `{tail}*`, and the effect of `NormalizePath` on `trailingSlash`.
- **Not resolved**: non-literal paths, routers built by unknown functions, fallbacks and tower services become dynamic facts, or `route-coverage:` / `framework-provided-routes:` limitations.

Results were checked against the real crates on three test projects with no missing or extra routes. `cargo test` compares against that record offline.

</details>

### Client calls — `routes --role client`

<details>
<summary>Supported clients, URL building and wrappers</summary>

The output has `platform: "rust"`, `target: "http"`, `roles: ["client"]` and one `route-call` per HTTP request. `symbol.usr` is the function or method around the call.

- **reqwest** (0.13, also checked with 0.12): `reqwest::get`, `blocking::get`, verb methods on `Client` and `blocking::Client`, `request(Method::X, url)` and `Request::new`. URLs follow `url::Url::parse` (WHATWG): dot segments are removed and `//` is kept.
- **ureq** 3 (2.x read from its source): free functions and `Agent` methods. ureq 3 uses `http::Uri`, which keeps dot segments.
- **URLs**: literals, `format!`, `concat!`, `+`, constants, statics, associated constants, unmodified local variables, `Url::parse(..)?.join(..)` (`…/v2/catalog` + `tags` is `/v2/tags`), and a base URL in a struct field when every constructor sets the same value. Anything else is a dynamic fact (`channel: null`, with a masked `channelPrefix` when proven) or a counted limitation.
- **Wrappers**: declare your own request functions, methods or endpoint structs in an isthmus `http-wrappers` v1 file (`"language": "rust"`, with the rustograph id as `owner::name`) and pass it with `--wrappers`.
- **Counted gaps**: other clients (hyper, surf, awc, isahc, …), receivers not proven to be a client, relative URLs the client would reject, and undeclared or unresolved wrappers. They appear as `route-call-coverage:`, `ambiguous-base-join:`, `http-wrapper-undeclared:` and `http-wrapper-unresolved:`.

A mock-server test compiled with the real crates matched in all 41 scenarios, and the 48 isthmus `url-compose` cases for this engine pass.

</details>

### Traversal documents — `reach` / `impact --format language-traversal`

<details>
<summary>Options, evidence, revision and missing roots</summary>

```bash
rustograph reach  ID... [--roots-from FILE|-] [--max-depth N] [--max-reached N]
                  [--revision REV] [--generated-at TIMESTAMP] [-- ID...]
rustograph impact --format language-traversal ID... (same options)
```

- **Roots**: positional ids, then `--roots-from` (a JSON array of strings, or a bridge-facts document whose `symbol.usr` values are used; `-` reads stdin). Duplicates are dropped and first-seen order is kept, which is what `reached[].roots` refers to. Empty ids, control characters and more than 10,000 roots are usage errors.
- **Reached symbols** list the roots that reach them (the first 64, plus `rootsTruncated`), the nearest depth and one shortest path (`via`). All roots are followed in one pass.
- **Evidence**: tentative edges are `candidate`, all others `direct`, with a lower bound for each root. `dispatch` and `unresolvedCalls` are not written, because rustograph cannot claim that its count of unresolved calls is complete.
- **Limits**: `--max-depth` 1–128 (default 128; `--depth 0` means 128) and `--max-reached` 1–100,000. A cut sets `truncated` with `depth` or `max-reached`.
- **`project`** is the real path of the workspace, as in `schema`.
- **`revision`** is `--revision`, or git `HEAD` when the work tree is clean. A tree that cannot be checked without running the repository's git configuration, such as one with submodules, gets `revision-unverified:` instead (see [Security](#security-trust-boundary)). With `--graph`, git is not read: the value is `--revision` or the one in the snapshot, and otherwise `revision-unknown:` is added.
- **`graphRevision`** is the SHA-256 of the graph JSON with `root` normalized and `revision` left out, so a snapshot and a fresh analysis of the same commit match.
- **Missing roots** are listed without `symbol`, add a `root-not-found:` limitation, and make the command exit `64` after writing the document.

</details>

## Graph model

Every answer follows from a few rules:

- **Vertices** are `crate`, `module`, `struct`, `enum`, `trait`, `union`, `typealias`, `fn`, `method`, `const`, `static` and `macro`. **Edges** are `depends`, `uses`, `contains`, `call`, `references`, `implements` and `signature`.
- **The symbol graph is the source of truth.** Type, module and crate levels fold its edges onto the owner.
- **Guesses are labeled.** Syntax alone does not say which type `x.m()` runs on, so rustograph adds `tentative: true` edges to the same-name methods it could reach. They count for reachability, which errs toward "alive", and never for cycles or rules.
- **`contains` is ownership, not dependency.** It never feeds cycles or rules.
- **`signature` edges** record the types in a function's public signature. They power the `signature` rule.
- **The graph covers every build.** A `#[cfg]` condition is stored on the vertex or edge. It is not evaluated unless you pass `--target`.

Open a topic below when a specific result surprises you.

<details>
<summary><b>Cycles</b>: what each level counts</summary>

- **Parent and child modules.** A parent that uses its child while the child calls `super::` is normal Rust. `cycles --level module` still reports it and counts such cycles in a `note:` line. `--exclude-nested-modules` (CLI and module level only) leaves them out, for `--strict` too, and the JSON then has `excluded_nested`. A cycle that involves any other module is always reported.
- **Direct recursion** (`fn f() { f() }`) has no edge, so it is not reported. Mutual recursion between two symbols is.
- **Symbol level asks which code calls or uses itself in a loop.** Data types that contain each other (`enum Expr { Block(Box<Stmt>) }` and `struct Stmt { e: Expr }`, or `type Link = Option<Box<Node>>;` and `struct Node { next: Link }`) are one type family, so the edge between them is left out. Code that walks them recursively (`walk_expr` and `walk_stmt`) is still a cycle.
- **Type and module levels ask whether the units can be layered.** Neither `Expr` nor `Stmt` exists without the other, so `--level type` reports the pair, and `--level module` reports their modules when they live apart. Hiding that edge would hide a coupling you must resolve before splitting the code.
- **Constants and macros** fold into their module at type and module levels. An alias or struct that names a module's constant (`type Arr = [AE; LEN];`) forms a cycle with that module when the module's code uses it.
- **Bounds** are dependencies too. `struct Node<V: Visitor>` and a `Visitor` whose default method takes `&Node<Self>` form a type-level cycle. At symbol level they do not, because the edge back leaves the method, which the trait only `contains`.
- **A const parameter's default** is a symbol-level use. With `struct Holder<const N: usize = DEF>`, `const DEF: usize = make();` and a `make` whose body names `Holder`, `cycles --level symbol` reports `DEF -> Holder -> make`.
- **Trait declarations** (supertraits, generic bounds, associated-type bounds and defaults) are not running code, so symbol level ignores them: `trait Node: AsRef<Tree<Self>>` and `struct Tree<N: Node>` are no cycle. Those edges carry `declaration: true`. The initializer of an associated const is code and counts.

</details>

<details>
<summary><b>Types, aliases and bounds</b>: which names become dependencies</summary>

- A struct, enum or union references the workspace types in its fields and every workspace item in its generic bounds, defaults and `where` clause. A type alias also references what its right-hand side names. So `type Result<T, E = Error> = ..` uses `Error`, and `struct D<const N: usize = DEF>` uses `DEF`.
- Bounds, defaults and `where` clauses of traits, functions, methods and impls are read the same way. So are supertraits, associated-type bounds, the associated types an impl sets, and enum discriminants (`A = wire::PING`).
- **Not read**: generic arguments in an impl header (`Local` in `impl Tr<Local> for S`), the types of a trait's own constants without a default, and the signatures of trait methods without a body. An item named only there is still reported as unreachable. Type parameters and `Self` are excluded.
- **Namespaces follow rustc.** A type position looks up types first. An expression position (`[u8; N]`, `Buf<{ N }>`, a const default) looks up values first. A bare argument (`Buf<SIZE>`) tries types, then values. A const parameter hides module items with its name, except that a bare `Buf<N>` prefers a type named `N` when one is in scope.
- An expression that does not resolve as a value but starts with a type (`[u8; S::K]`, `[u8; E::B as usize]`, `[u8; S::len()]`, `<S as Tr>::K`) references that type. The associated item itself gets no edge, and neither does a prefix that is a module or resolves only through another namespace.
- A name in a bound, default or `where` clause that its module does not bind never falls back to a crate-root item, so `I: Iterator` in a submodule is the prelude's trait. Field, alias right-hand-side and signature paths still take that fallback.
- A leading `::` in a bound follows the edition: `T: ::Tr` is a crate-root path in 2015, and `T: ::dep::Tr` names only an external crate from 2018 on.
- A `#[cfg]` on a generic parameter applies to its bound and default edges.
- **`deps`** ignores code that no build compiles (`#[cfg(any())]`, `#[cfg(false)]`, `#[cfg(not(all()))]`, or a module under one). It does not evaluate target or feature conditions, or a `cfg` delivered by `cfg_attr`, so a dependency used only there counts as used.

</details>

<details>
<summary><b>Calls through a type</b>: <code>T::new()</code>, <code>Self</code>, <code>extern crate</code></summary>

- `Self` in an impl is the impl's self type. `<T as Tr>::m()` reaches `T`'s impl method. `<T>::m()` and a function passed as a value (`.map(T::new)`) reach `T`'s method of that name.
- A call through a type (`T::new()`, `E::V(1)`, a derived `T::default()`) also references the type, as `E::W` does, so a type used only that way is not unreachable.
- The prefix links only when it is a struct, enum, union, trait or alias. A local `fn process` beside `use std::process;` is not what `process::exit()` names, and `fn u32` is not what `u32::MAX` names.
- A module prefix (`m::generated()`, `let f = m::gen;`) gets no same-name method candidates, and a call through one gets no type edge. A `mod gone;` whose file is missing is never a target. These paths count as unresolved.
- A path that starts with a type is unresolved when the workspace has a method of that name but none was linked under that type: a trait default called as `S::d()`, or a call through an alias, `A::new()`. It is resolved when no workspace method has the name.
- Type positions (`-> u8`, `<u64>::max`) still fall back to a local `fn` of the same name when no such type is bound, because const arguments and array lengths parse as type paths.
- `extern crate x as y;` binds `y` (crate-wide at the crate root) and counts as a use of `x` for `deps`. Bare macro names from `#[macro_use]` are not linked to a workspace member's macros.

</details>

<details>
<summary><b>Macros, derives and attributes</b></summary>

- A `macro_rules!` definition gets tentative edges to the multi-segment paths in its body (`$crate::m::f`; for `Made::build`, the type and its methods of that name), to single names it calls, constructs or invokes (`helper()`, `Lit { .. }`, `other!()`) when they resolve in the defining module, and to same-name methods (`.kick()`). Names that match a workspace item but do not resolve there are counted in `limitations`.
- A macro call whose arguments are not a comma-separated expression list (`json!({..})`) gets tentative edges to workspace items named in its tokens, unless they are local variables.
- Paths in attributes, derive lists and macro calls resolve in the macro namespace: `#[derive(mylib::Hello)]` is the `#[proc_macro_derive(Hello)]` function even if `mylib` also exports a trait `Hello`.
- If the same path also names another visible item (that trait, or a local `fn info` beside an imported `info!`), that item gets a tentative edge. This keeps it alive in `dead`, because a derive usually implements the trait it is named after.

</details>

<details>
<summary><b>Impls and nested items</b>: who owns the edges</summary>

- Items inside a function body (a nested `fn`, a local `impl` or `macro_rules!`) have no vertex. Their edges belong to the enclosing body.
- The same holds inside `const _: () = { .. };`. What a nested item uses stays reachable even where rustc warns that the item is unused. `limitations` counts such constants.
- An impl on a type outside the workspace graph (`impl Tr for String`, `impl<T: Tr> Ext for T`, `impl Tr for &Local`) has no method vertices. The confirmed edges of its bodies belong to the module that declares it, so `rules` and `cycles` see the dependency where it leaves. `limitations` counts these impls.
- If such an impl implements a workspace trait, the trait's method gets tentative edges to what the body calls, and every method the trait declares references the trait, including defaults the impl does not override. An override with its own `#[cfg]` leaves the default's edge in place. With a trait imported through split `#[cfg]` imports, each alternative gets this under its own condition.
- Modules are retention roots only under `--retain-public` (`pub mod`). Module-owned edges then widen `dead` too.
- What an impl declares outside its methods (associated types and consts, header bounds) belongs to its self type. If that type is in another crate (`impl Has for model::S`), the confirmed edges belong to the declaring module and the type gets tentative copies. These edges carry the `#[cfg]` of the impl's modules, so an impl in `#[cfg(any())] mod off` is no evidence of use.

</details>

<details>
<summary><b>Name fan-out</b>: candidates for <code>x.m()</code> and <code>T::make()</code></summary>

- **Inherent and trait-declared methods** come from the calling crate, its package's library, and every crate it depends on: transitively, and including dev, build and optional dependencies.
- **Trait impl methods** come from the whole workspace, because `dyn` and generic dispatch reach impls in crates that depend on the caller.
- **Static calls through a type parameter** (`T::make()`, `T::Item::make()`, `<T as Codec>::make()`, `.map(T::make)`) and `Self::make()` in a trait default reach trait methods only. When a bound names a workspace trait that declares the method, only that trait and its impls are candidates.
- **Limits**: a call with more than 4,096 candidates gets no edges, and one analysis adds at most 4,194,304 fan-out edges (about 1 GB of memory). Both cases are counted in `limitations`, as are calls whose same-name methods are all out of reach. Methods reached only through such calls are reported unreachable, and their callers are missing from `query`, `impact` and `reach`. The widest call in 27 rust-analyzer crates has 544 candidates.
- Without a resolve graph from `cargo metadata`, candidates are not narrowed by dependency.

</details>

<details>
<summary><b>Metadata</b>: <code>cfg</code>, <code>generated</code>, <code>unsafe</code>, <code>revision</code></summary>

- **`cfg` on a vertex** holds its own `#[cfg(...)]` tokens. On an edge, it marks a dependency that exists only under that condition: a gated `use`, `contains` of a gated item, the body of a gated function, or a path that resolves through a gated `use` or re-export.
- **Split names.** When `#[cfg(unix)] use crate::unix::Sys;` and `#[cfg(windows)] use crate::windows::Sys;` bind one name, both stay and a path gets one edge per alternative. The same holds for two platform globs, a gated `use` beside a glob (unless the glob's condition implies the `use`'s), a gated item beside a `use` of its name (a glob name only when the item has a single declaration; the import's edge carries the negated condition), and impls whose self type or trait is such an import.
- An edge whose condition contradicts its own location letter for letter (`unix` inside `not (unix)`) is left out and counted.
- **`generated: true`** means that one of the file's first 10 lines contains `@generated`, `auto-generated` or `autogenerated`, or both `generated` and `do not edit`, in any letter case. Every vertex from the file gets it. It is a fact, not a filter.
- **`unsafe: true`** marks an `unsafe fn`, an `unsafe trait`, an item that contains an `unsafe {}` block, an edge made inside such a block, and the `implements` edge of an `unsafe impl`.
- **`revision`** is recorded by `graph --out` when the `--dir` work tree is clean. Graph JSON analyzed straight to standard output never has it, while `graph --graph` copies the input's value. Keep snapshots outside the work tree or in an ignored path such as `.rustograph/`; otherwise they make the tree look modified.

</details>

## Known limitations

rustograph parses source with [syn](https://docs.rs/syn). What it cannot see is counted for your project in `limitations`, and the count comes with every answer.

| Blind spot | Effect |
| --- | --- |
| Macro-generated items, such as `impl_op!(u8);` or `thread_local! { .. }` | The items and their calls are missing |
| `dyn`, generic and name-only method calls | Shown as candidates, not confirmed calls |
| Callers outside the workspace | A library's public API looks unused without `--retain-public` |
| Traits that Rust or another crate calls (`Drop`, `Display`, `Iterator`, `From`, …) | The methods look unused without `--retain-external-trait-impls` |
| Examples, integration tests and benches | Not analyzed. Items used only there look unused, even with `--tests` |

`--semantic` narrows the second gap: rust-analyzer resolves method calls by type and reads macro calls inside function bodies. The graph format stays the same.

<details>
<summary><b>Unused code</b>: retention roots, libraries and external traits</summary>

**`dead` starts from these roots**

- `fn main`, plus functions and impl methods with `#[no_mangle]`, `#[unsafe(no_mangle)]` or `#[export_name]`
- `#[used]`, `#[no_mangle]` and `#[global_allocator]` statics
- `#[proc_macro*]` entry points
- Anonymous constants (`const _`), which the compiler always evaluates. Test-only ones count under `--tests`.

**Libraries.** In a crate without a root, every exported item is unreachable unless you pass `--retain-public` (MCP `retainPublic`). The report counts those items and names the crates. Use the flag for a library with users outside the workspace. For a workspace-only library those items really have no caller, and the flag would hide them. Public items of a crate that has a root are not counted, and `const _` alone does not count as a root here.

**External traits.** Rust or another crate calls `Drop::drop`, `Iterator::next`, `Display::fmt`, `From::from` or a `syn` visitor's `visit_*`, so the graph shows no caller. By default those methods, and code only they call, are unreachable; the report counts the ones on reachable types. `--retain-external-trait-impls` (MCP `retainExternalTraitImpls`) keeps them once their type is reachable and counts what it kept. Code reached only through such an impl is then not reported, even if the impl is never called.

An impl is external when none of the workspace traits its type implements has that name or declares that method. Aliases, re-exports, prelude globs and other members' traits are followed to the definition. If the trait path does not resolve at all, a workspace trait with that name and method still makes it a workspace impl. Unused impls of workspace traits, and impls on unreachable types, are still reported.

</details>

<details>
<summary><b>Semantic mode</b>: what changes, and its cache</summary>

- Method calls resolve by receiver type, macro expansions are walked, and `dyn` and generic calls expand to workspace impl candidates, which stay tentative. Bodies that rust-analyzer cannot see (disabled by `cfg`, or macro-generated) and calls it cannot resolve fall back to syntax and are counted.
- `--target` also selects the target that rust-analyzer resolves for.
- Results are cached in `.rustograph/semantic-cache.json`; `--no-cache` turns this off. The key is a hash of the contents of workspace sources and manifests, local `path` dependencies outside the workspace, `.cargo/config[.toml]` in the workspace, its parents and `CARGO_HOME`, `rust-toolchain(.toml)`, the build environment (`RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS`, `CARGO_BUILD_TARGET`, `CARGO_TARGET_*_RUSTFLAGS`, `RUSTC`, wrappers, `RUSTUP_TOOLCHAIN`) and `--target`. Files outside that list which the analysis read, or found missing, such as `#[path]` targets, are checked again before the cache is used.
- A stale or damaged cache is replaced by a fresh analysis. The cache is never read or written through a symbolic link, it is written through a temporary file, and a new `.rustograph/` gets a `.gitignore`.

</details>

<details>
<summary><b>Scope and size limits</b></summary>

- **Targets**: only lib and bin targets of workspace members are analyzed. `cdylib`, `staticlib`, `rlib` and proc-macro libraries count as lib. `limitations` counts the examples, integration tests and benches that were skipped; `cycles` and `rules` do not check their modules.
- **Names from macros**: items a macro generates cannot shadow a glob import, so `Config` may resolve to the glob's `Config` instead of the generated one.
- **Large files**: a module file over 64 MiB is not read.
- **Deep nesting**: a file above a nesting cost of 16,384 is not parsed. A bracket level costs 8 and a chained operator or keyword costs 1, so the limit is about 2,000 brackets or 16,000 operators. The binary analyzes on a 512 MiB stack and exits 2 if it cannot get one. If you call the library directly, run it on a thread with a similar stack.
- **Effect of a skipped file**: its module stays in the graph without its items, so `dead` can report code used only there. `limitations` counts such files and `schema` lists them under `unparsed-sources`. `routes` reports deeply nested ones as `route-coverage:` or `route-call-coverage:`, but neither `routes` nor `deps` reports oversized ones. `--out` does not replace an existing output while one is present, so write to a new path or stdout.
- **Input files**: `--graph` takes a regular file up to 512 MiB and `--wrappers` one up to 64 MiB. Edges and roots in a snapshot that point to missing vertices are dropped and counted.

</details>

## Security: trust boundary

rustograph runs your Rust toolchain as well as parsing source. What that means for you:

| Code you analyze | How to run rustograph |
| --- | --- |
| Your own, or a checkout you trust | Any way you like. `--semantic` also runs its build scripts and procedural macros |
| Untrusted repositories and fork pull requests | In a sandbox without secrets, without `--semantic`, **from a directory outside the checkout**, passing it with `--dir` |

Do not run rustograph inside an untrusted checkout, even without `--semantic`. Its `.cargo/config.toml` can set environment variables such as `LD_PRELOAD`, which is enough to run its code. rustograph does not sandbox the commands it starts.

<details>
<summary><b>Which commands run</b>, and how the toolchain is chosen</summary>

**Commands**

- Every analysis without `--graph` runs `cargo metadata`.
- `--target` runs `rustc --print cfg`, even with `--graph`. An unknown target exits 2. If `rustc` cannot run, the target's cfg values are estimated from its name and `limitations` says so.
- MCP `rustograph_deps` runs `cargo metadata` for `--dir` on its first call. The `--semantic` cache key runs `rustc -vV`.

They run in the current directory, where Cargo reads `.cargo/config.toml` and rustup looks for `rust-toolchain(.toml)`, there and in parent directories. rustograph stops a checkout from choosing which programs run:

- `cargo`, `rustc` and `rustup` come from absolute `PATH` entries only (`/bin:/usr/bin` when `PATH` is unset). Empty and relative entries such as `.` are skipped.
- `RUSTC_WRAPPER` and `RUSTC_WORKSPACE_WRAPPER` are set to empty and `RUSTC` is set, which overrides the matching `build.*` settings. Without a `rustc`, `cargo` does not run.
- The toolchain is chosen once, outside the checkout. `RUSTC` is the `rustc` on `PATH`, or what `rustup which rustc` reports when that is a rustup proxy. For a proxy, `RUSTUP_TOOLCHAIN` is also set from `rustup show active-toolchain`. rustup is asked from a new empty temporary directory, so no `rust-toolchain` file is read.
- Your own `RUSTUP_TOOLCHAIN` and `RUSTC` are used as given. To analyze with a project's toolchain, set `RUSTUP_TOOLCHAIN=<channel>`.
- An unused `rust-toolchain` file adds a `toolchain-file-ignored:` limitation. If `cargo metadata` fails, for example on nightly-only `cargo-features`, the error says that the file was not used and which toolchain ran. If the temporary directory is itself below such a file, or rustup reports no toolchain, the error asks you to set `RUSTUP_TOOLCHAIN` and `RUSTC`.

</details>

<details>
<summary><b>What a checkout can still influence</b></summary>

The rest of its Cargo configuration applies when you run inside it, as with `cargo build`: source replacement, `[patch]`, registries and two settings that rustograph leaves alone.

- **`[env]`** sets variables for the `rustc` that `cargo metadata` starts, and `force = true` overrides yours. `LD_PRELOAD` on Linux or `DYLD_INSERT_LIBRARIES` on macOS can then load a library from the checkout. This applies whenever the current directory is the checkout or a subdirectory.
- **Credential providers** (`registry.global-credential-providers`, `registries.<name>.credential-provider`) still run for registries that need them, because turning them off would also disable yours.

From outside the checkout with `--dir`, its `.cargo/config.toml` and `rust-toolchain.toml` do not apply to the toolchain commands rustograph runs. The configuration of the working directory, its parents and your Cargo home still does. `cargo metadata` can write `Cargo.lock` into the checkout (the analysis fails if it cannot) and can fetch registry and git dependencies, so limit network access if that matters.

With **`--semantic`**, rust-analyzer runs `cargo check` in the analyzed workspace root under that workspace's Cargo configuration, wherever you start rustograph, and then runs its procedural macros. The protections above do not cover those processes.

</details>

<details>
<summary><b>How git is run</b> to record <code>revision</code></summary>

`reach` and `impact --format language-traversal` (without `--revision` or `--graph`), and `graph --out` when it saves a new analysis as JSON, run `git config`, `git ls-files`, `git status` and `git rev-parse` in `--dir`. The checkout cannot choose what they execute:

- `git` comes from an absolute `PATH` entry only. Without one, `revision` is omitted.
- Filter drivers from the repository, user and system configuration are listed before each call and overridden with empty `clean`, `smudge` and `process` commands and `required=false`.
- `core.fsmonitor`, the untracked cache, `log.showSignature` and optional locks are off, so no fsmonitor or `post-index-change` hook runs.
- git never runs inside a submodule. If the index records one, `git status` does not run at all.
- If a driver name contains `=`, a control character or invalid UTF-8, no other git command runs, because `-c` cannot override such a driver.

As a result, `revision` can be missing where you expect it. A file normalized by a filter, such as git-lfs, is compared as raw content and may look modified; in a checkout you trust, run `git status` first. Submodules and driver names that cannot be overridden give `revision-unverified:` (`graph --out` just omits the value). Use `--revision` to record it yourself. The rest of your git configuration, and absolute `PATH` entries that point into the checkout, apply as usual.

</details>

## Development

```bash
cargo build
cargo test                      # unit and fixture tests
scripts/coverage.sh             # tests with a 90% coverage gate; needs cargo-llvm-cov
scripts/verify-cli-contract.sh  # exit codes of the real binary

# rustograph on its own source
cargo run -- rules --strict
cargo run -- cycles --level symbol --strict
cargo run -- dead --retain-public
```

See [CONTRIBUTING](CONTRIBUTING.md) before you send a change, and [SECURITY](SECURITY.md) to report a vulnerability.

## Versions and migration

[CHANGELOG](CHANGELOG.md) (Korean) records every release. Graph document v1 and traversal document v1 are unchanged, and saved graphs stay readable, but analysis results improve between versions. Regenerate snapshots and baselines after an upgrade. Code that uses the Rust library may need changes:

| Upgrading to | What to check |
| --- | --- |
| [0.8](docs/MIGRATING-0.8.md) | Results of `dead`, `rules`, `cycles`, `schema` and `deps`; public Rust structs |
| [0.7](docs/MIGRATING-0.7.md) | Symbol ids, path resolution; new fields in public Rust structs |
| [0.6](docs/MIGRATING-0.6.md) | New `change-impact` command; new fields in Rust result structs |
| [0.5](docs/MIGRATING-0.5.md) | `dead`, reachability and rules need a graph saved with `--level symbol`; `Document::view` and `analysis::dead` return `Result` |

## License

MIT. See [LICENSE](LICENSE).
