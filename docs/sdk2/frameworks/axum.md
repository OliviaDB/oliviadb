<!-- SPDX-License-Identifier: Apache-2.0 -->
# axum

An axum service with [your structs as the model](../rust/model.md): accounts, a withdrawal that is
done once however often it is sent, a transfer in one transaction and paged postings.

A current Rust toolchain and the `oliviadb` and `oliviadb-server` binaries on your `PATH`
([run the server](../../run.md): release archive, Homebrew or source build).

## 1. The project

`Cargo.toml`:

<!-- test: guide-axum/Cargo.toml -->
```toml
[package]
name = "bank-axum"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1" }
axum = "0.8"
tokio = { version = "1", features = ["macros", "rt-multi-thread", "net", "signal"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"

[workspace]
```

## 2. The model and the service

The structs, the refusals under the application's own names and the use cases, with no web types in
them. Amounts are strings in the JSON, so that no cent is rounded on the way.

`src/lib.rs`:

<!-- test: guide-axum/src/lib.rs -->
```rust
use oliviadb::model::{Children, Cursor, Decimal, EntityDb, RefusalKind, Tx, TxnOptions};
use oliviadb::schema::{Profile, Schema};
use oliviadb::Error;
use serde::Serialize;

pub mod telemetry;

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model, condition(funds = "after balance >= 0"))]
pub struct Account {
    #[olv(key, ty = "string(12)")]
    pub number: String,
    #[olv(field, ty = "string(80)")]
    pub owner: String,
    #[olv(field, ty = "decimal(12,2)")]
    pub balance: Decimal,
    #[olv(children)]
    pub postings: Children<Posting>,
}

#[derive(oliviadb::Node, Debug)]
#[olv(child, parent = Account, unique, model)]
pub struct Posting {
    #[olv(key, ty = "string(36)")]
    pub r#ref: String,
    #[olv(field, ty = "decimal(12,2)")]
    pub amount: Decimal,
}

pub fn schema() -> Schema {
    let mut app = Profile::new("app").service("dev");
    for line in [
        "consistency strong",
        "idempotency keep 1d",
        "txn scope cross",
        "get Account/{id}/**",
        "insert Account",
        "update Account/{id}",
        "insert Account/{id}/Posting",
        "list Account/{id}/Posting limit 100",
        "watch Account/{id}/**",
    ] {
        app = app.line(line);
    }
    Schema::new("bank", 1).node::<Account>().node::<Posting>().profile(app)
}

/// What the application refuses, under its own names.
#[derive(Debug)]
pub enum BankError {
    NotFound,
    Exists,
    InsufficientFunds,
    Unauthorized,
    Invalid(&'static str),
    Db(Error),
}

impl From<Error> for BankError {
    fn from(e: Error) -> Self {
        match &e {
            Error::Refused(r) if r.kind == RefusalKind::NotFound => BankError::NotFound,
            Error::Refused(r) if r.kind == RefusalKind::AlreadyExists => BankError::Exists,
            Error::Refused(r) if r.condition.as_deref() == Some("funds") => BankError::InsufficientFunds,
            _ => BankError::Db(e),
        }
    }
}

impl BankError {
    pub fn status(&self) -> u16 {
        match self {
            BankError::NotFound => 404,
            BankError::Exists => 409,
            BankError::InsufficientFunds => 422,
            BankError::Invalid(_) => 400,
            BankError::Unauthorized => 401,
            BankError::Db(Error::ConcurrentUpdate(_)) => 409,
            BankError::Db(Error::OutcomeUnknown { .. }) => 504,
            BankError::Db(e) if e.kind() == oliviadb::ErrorKind::Unavailable => 503,
            BankError::Db(e) if e.kind() == oliviadb::ErrorKind::InvalidRequest => 400,
            BankError::Db(_) => 500,
        }
    }
}

#[derive(Serialize)]
pub struct AccountView {
    pub number: String,
    pub owner: String,
    pub balance: String,
}

#[derive(Serialize)]
pub struct PostingView {
    pub r#ref: String,
    pub amount: String,
}

#[derive(Serialize)]
pub struct Postings {
    pub items: Vec<PostingView>,
    pub next: Option<String>,
}

fn positive(text: &str) -> Result<Decimal, BankError> {
    match Decimal::parse(text) {
        Ok(amount) if !text.starts_with('-') => Ok(amount),
        _ => Err(BankError::Invalid("not an amount")),
    }
}

pub fn open(db: &EntityDb, number: String, owner: String, balance: &str) -> Result<(), BankError> {
    let account = Account { number, owner, balance: positive(balance)?, postings: Default::default() };
    db.insert(&account)?;
    Ok(())
}

pub fn account(db: &EntityDb, number: &str) -> Result<AccountView, BankError> {
    let a = db.repository::<Account>().get(&db.reference::<Account>(number))?;
    Ok(AccountView { number: a.number.clone(), owner: a.owner.clone(), balance: a.balance.to_string() })
}

pub fn withdraw(db: &EntityDb, number: &str, amount: &str, request: &str) -> Result<(), BankError> {
    positive(amount)?;
    once(db, format!("withdraw:{number}:{request}"), |tx| post(db, tx, number, &format!("-{amount}"), request))
}

/// Both accounts or neither.
pub fn transfer(db: &EntityDb, from: &str, to: &str, amount: &str, request: &str) -> Result<(), BankError> {
    positive(amount)?;
    once(db, format!("transfer:{from}:{request}"), |tx| {
        post(db, tx, from, &format!("-{amount}"), request)?;
        post(db, tx, to, amount, request)
    })
}

/// A transaction under the request's key: a repeated request is done once, also after a restart.
fn once(db: &EntityDb, key: String, work: impl FnMut(&mut Tx) -> Result<(), BankError>) -> Result<(), BankError> {
    match db.run_txn_with(TxnOptions::new().key(key), work) {
        Err(BankError::Db(Error::AlreadyCommitted { .. })) => Ok(()),
        done => done,
    }
}

fn post(db: &EntityDb, tx: &mut Tx, number: &str, amount: &str, name: &str) -> Result<(), BankError> {
    let account = db.reference::<Account>(number);
    let amount = Decimal::parse(amount).map_err(|_| BankError::Invalid("not an amount"))?;
    tx.increment(&account, Account::BALANCE, amount.clone())?;
    tx.require(&account, Account::FUNDS)?;
    tx.insert_under(&account, &Posting { r#ref: name.into(), amount })?;
    Ok(())
}

pub fn postings(db: &EntityDb, number: &str, after: Option<String>, limit: usize) -> Result<Postings, BankError> {
    let mut listing = db.repository::<Posting>().list_of(&db.reference::<Account>(number)).limit(limit.min(100));
    if let Some(cursor) = after {
        listing = listing.after(Cursor::new(cursor));
    }
    let page = listing.page()?;
    let items = page.items.iter().map(|p| PostingView { r#ref: p.r#ref.clone(), amount: p.amount.to_string() }).collect();
    Ok(Postings { items, next: page.cursor.map(|c| c.to_string()) })
}

/// Who calls: the application's own users, from `APP_TOKENS` (`token=user,...`), standing in
/// for your identity provider.
pub fn user_of(authorization: Option<&str>) -> Result<String, BankError> {
    let token = authorization.and_then(|h| h.strip_prefix("Bearer ")).ok_or(BankError::Unauthorized)?;
    let all = std::env::var("APP_TOKENS").unwrap_or_default();
    let mut pairs = all.split(',').filter_map(|pair| pair.split_once('='));
    let user = pairs.find(|(known, _)| *known == token).map(|(_, user)| user.to_string());
    user.ok_or(BankError::Unauthorized)
}

/// The account must be the user's: another owner's account reads as absent.
pub fn own(db: &EntityDb, user: &str, number: &str) -> Result<(), BankError> {
    match account(db, number)? {
        a if a.owner == user => Ok(()),
        _ => Err(BankError::NotFound),
    }
}

/// One client and one `EntityDb` for the process. Fails if the structs and the deployed schema differ.
pub fn connect() -> Result<EntityDb, Box<dyn std::error::Error>> {
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let millis = std::env::var("OLIVIADB_TIMEOUT_MS").unwrap_or_else(|_| "5000".into()).parse()?;
    let mut builder = oliviadb::Client::builder([url])
        .api_key(&std::env::var("OLIVIADB_API_KEY")?)
        .timeout(std::time::Duration::from_millis(millis))
        .traceparent_with(telemetry::current)
        .on_request(|e| telemetry::requested(e.status))
        .on_retry(|_| telemetry::retried());
    if let Ok(ca) = std::env::var("OLIVIADB_CA_FILE") {
        builder = builder.ca_file(ca)?;
    }
    Ok(EntityDb::open(builder.build()?, &schema())?)
}
```

`src/telemetry.rs`:

<!-- test: guide-axum/src/telemetry.rs -->
```rust
//! What the application tells about its use of the database: counts and the caller's trace.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Mutex;

thread_local! {
    static TRACEPARENT: RefCell<Option<String>> = const { RefCell::new(None) };
}

static COUNTS: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

fn count(name: String) {
    *COUNTS.lock().expect("not poisoned").entry(name).or_default() += 1;
}

pub fn requested(status: u16) {
    count(format!("oliviadb_requests_total{{status=\"{status}\"}}"));
}

pub fn retried() {
    count("oliviadb_retries_total".into());
}

/// Prometheus text format.
pub fn metrics() -> String {
    COUNTS.lock().expect("not poisoned").iter().map(|(name, n)| format!("{name} {n}\n")).collect()
}

/// The `traceparent` of the request this thread works for: the client asks for it.
pub fn current() -> Option<String> {
    TRACEPARENT.with(|t| t.borrow().clone())
}

/// Runs `work` for the request that carried `traceparent`.
pub fn traced<R>(traceparent: Option<String>, work: impl FnOnce() -> R) -> R {
    TRACEPARENT.with(|t| *t.borrow_mut() = traceparent);
    let result = work();
    TRACEPARENT.with(|t| *t.borrow_mut() = None);
    result
}
```

`src/bin/schema.rs`:

<!-- test: guide-axum/src/bin/schema.rs -->
```rust
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(oliviadb::schema::cli::run(&bank_axum::schema(), &args));
}
```

## 3. The web layer

`EntityDb` is the application's state. Its calls block, so the handlers run them with `tokio::task::spawn_blocking`.

`src/main.rs`:

<!-- test: guide-axum/src/main.rs -->
```rust
use axum::extract::{FromRequestParts, Path, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bank_axum::{telemetry, AccountView, BankError, Postings};
use oliviadb::model::EntityDb;
use serde::Deserialize;

#[derive(Deserialize)]
struct NewAccount {
    number: String,
    balance: String,
}

#[derive(Deserialize)]
struct Amount {
    amount: String,
}

#[derive(Deserialize)]
struct Transfer {
    from: String,
    to: String,
    amount: String,
}

#[derive(Deserialize)]
struct PageQuery {
    after: Option<String>,
    limit: Option<usize>,
}

/// The refusals as HTTP responses, in one place.
struct Refused(BankError);

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        if status.is_server_error() {
            eprintln!("{:?}", self.0);
        }
        status.into_response()
    }
}

/// The user of the request's bearer token; a handler that takes this needs one.
struct Caller(String);

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Refused> {
        let header = parts.headers.get("authorization").and_then(|v| v.to_str().ok());
        bank_axum::user_of(header).map(Caller).map_err(Refused)
    }
}

tokio::task_local! {
    static TRACEPARENT: Option<String>;
}

async fn traced(request: Request, next: Next) -> Response {
    let header = request.headers().get("traceparent").and_then(|v| v.to_str().ok()).map(String::from);
    TRACEPARENT.scope(header, next.run(request)).await
}

/// The calls of the model block: they run on tokio's blocking threads.
async fn blocking<R: Send + 'static>(
    db: EntityDb,
    work: impl FnOnce(&EntityDb) -> Result<R, BankError> + Send + 'static,
) -> Result<R, Refused> {
    let trace = TRACEPARENT.try_with(Clone::clone).ok().flatten();
    let done = tokio::task::spawn_blocking(move || telemetry::traced(trace, || work(&db))).await;
    done.expect("the work does not panic").map_err(Refused)
}

fn request_key(headers: &HeaderMap) -> Result<String, Refused> {
    let key = headers.get("idempotency-key").and_then(|v| v.to_str().ok());
    key.map(String::from).ok_or(Refused(BankError::Invalid("Idempotency-Key is required")))
}

async fn open(State(db): State<EntityDb>, Caller(user): Caller, Json(a): Json<NewAccount>) -> Result<StatusCode, Refused> {
    blocking(db, move |db| bank_axum::open(db, a.number, user, &a.balance)).await?;
    Ok(StatusCode::CREATED)
}

async fn account(
    State(db): State<EntityDb>,
    Caller(user): Caller,
    Path(number): Path<String>,
) -> Result<Json<AccountView>, Refused> {
    let view = blocking(db, move |db| {
        bank_axum::own(db, &user, &number)?;
        bank_axum::account(db, &number)
    });
    Ok(Json(view.await?))
}

async fn withdraw(
    State(db): State<EntityDb>,
    Caller(user): Caller,
    Path(number): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Amount>,
) -> Result<StatusCode, Refused> {
    let key = request_key(&headers)?;
    blocking(db, move |db| {
        bank_axum::own(db, &user, &number)?;
        bank_axum::withdraw(db, &number, &body.amount, &key)
    })
    .await?;
    Ok(StatusCode::CREATED)
}

async fn transfer(
    State(db): State<EntityDb>,
    Caller(user): Caller,
    headers: HeaderMap,
    Json(t): Json<Transfer>,
) -> Result<StatusCode, Refused> {
    let key = request_key(&headers)?;
    blocking(db, move |db| {
        bank_axum::own(db, &user, &t.from)?;
        bank_axum::transfer(db, &t.from, &t.to, &t.amount, &key)
    })
    .await?;
    Ok(StatusCode::CREATED)
}

async fn postings(
    State(db): State<EntityDb>,
    Caller(user): Caller,
    Path(number): Path<String>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Postings>, Refused> {
    let page = blocking(db, move |db| {
        bank_axum::own(db, &user, &number)?;
        bank_axum::postings(db, &number, q.after, q.limit.unwrap_or(20))
    })
    .await?;
    Ok(Json(page))
}

/// Ends on Ctrl-C or SIGTERM: the running requests finish first.
async fn stop_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut terminate = signal(SignalKind::terminate()).expect("a signal handler");
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // One EntityDb for the application; a clone of it is cheap.
    let db = bank_axum::connect()?;
    let app = Router::new()
        .route("/accounts", post(open))
        .route("/accounts/{number}", get(account))
        .route("/accounts/{number}/withdrawals", post(withdraw))
        .route("/accounts/{number}/postings", get(postings))
        .route("/transfers", post(transfer))
        .route("/metrics", get(|| async { telemetry::metrics() }))
        .layer(middleware::from_fn(traced))
        .with_state(db);
    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".into());
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await?;
    axum::serve(listener, app).with_graceful_shutdown(stop_signal()).await?;
    println!("stopped");
    Ok(())
}
```

## 4. Run it and try it

<!-- test: guide-axum/01-server.sh -->
```sh
cargo run -q --bin schema -- --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

Each line prints the status of one request:

<!-- test: guide-axum/02-run.sh -->
```sh
cargo build -q
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) APP_TOKENS=ann-token=ann,bob-token=bob
PORT=8974 cargo run -q --bin bank-axum > app.log 2>&1 &
app=$!
trap 'kill $app 2>/dev/null || true' EXIT
base=http://127.0.0.1:8974
until curl -s -o /dev/null $base/metrics; do kill -0 $app; sleep 0.5; done
# send TOKEN PATH BODY KEY: prints the status
send() { curl -s -o /dev/null -w '%{http_code}\n' -H 'content-type: application/json' -H "authorization: Bearer $1" -H "Idempotency-Key: $4" -d "$3" $base$2; }
get() { curl -s -H "authorization: Bearer $1" $base$2; echo; }
send ann-token /accounts '{"number":"A-1","balance":"100.00"}' -
send ann-token /accounts '{"number":"A-1","balance":"100.00"}' -
send bob-token /accounts '{"number":"B-1","balance":"0.00"}' -
send ann-token /accounts/A-1/withdrawals '{"amount":"30.00"}' w-1
send ann-token /accounts/A-1/withdrawals '{"amount":"30.00"}' w-1
send ann-token /accounts/A-1/withdrawals '{"amount":"500.00"}' w-2
send bob-token /accounts/A-1/withdrawals '{"amount":"1.00"}' w-3
send nobody /accounts/A-1/withdrawals '{"amount":"1.00"}' w-4
send ann-token /transfers '{"from":"A-1","to":"B-1","amount":"50.00"}' t-1
get ann-token /accounts/A-1
get ann-token /accounts/A-1/postings
curl -s -o /dev/null -w '%{http_code}\n' -H 'authorization: Bearer bob-token' $base/accounts/A-1
curl -s -o /dev/null -w '%{http_code}\n' -H 'authorization: Bearer ann-token' "$base/accounts/A-1/postings?after=junk"
curl -s $base/metrics | grep -q '^oliviadb_requests_total{status="200"}'
kill $app
wait $app || true
tail -1 app.log
```

<!-- test: guide-axum/02-run.out -->
```text
201
409
201
201
201
422
404
401
201
{"number":"A-1","owner":"ann","balance":"20.00"}
{"items":[{"ref":"t-1","amount":"-50.00"},{"ref":"w-1","amount":"-30.00"}],"next":null}
404
400
stopped
```

The second `w-1` is the same request: it was done once. Bob does not see Ann's account. The last line
is the program's own, after SIGTERM.

## Settings

| Variable | Default | What it is |
|---|---|---|
| `OLIVIADB_URL` | `http://127.0.0.1:8443` | the server |
| `OLIVIADB_API_KEY` | required | the key of the service |
| `OLIVIADB_CA_FILE` | the system's trust | the certificate authority of a private server certificate |
| `OLIVIADB_TIMEOUT_MS` | `5000` | how long one request to the database may take (the client alone would wait 30 s) |
| `APP_TOKENS` | none: every request is 401 | `token=user,...`: the users of this application |
| `PORT` | `3000` | where the service listens, on 127.0.0.1 |

Every option of the client is on [connect and configure](../rust/connect.md).

## Who calls, traces and metrics

`user_of` turns the bearer token into a user, and `own` makes another user's account read as absent.
All requests reach the database under the service's key: what a user may see is decided in the
application. `telemetry.rs` counts the requests to the database and hands the caller's W3C
`traceparent` on with each of them; keep `/metrics` away from your users. The server has its own
[metrics](../../observability.md).

## Test the use cases

The use cases have no web types in them, so the test calls them directly, against the development
server that is running.

`tests/flow.rs`:

<!-- test: guide-axum/tests/flow.rs -->
```rust
use bank_axum::{account, connect, open, own, postings, withdraw, BankError};

#[test]
fn a_withdrawal_is_done_once_and_never_overdraws() {
    let db = connect().expect("a server and a key");
    let number = format!("T-{}", std::process::id() % 1_000_000);
    open(&db, number.clone(), "ann".into(), "10.00").expect("opened");

    withdraw(&db, &number, "4.00", "w-1").expect("done");
    withdraw(&db, &number, "4.00", "w-1").expect("the same request again");
    assert!(matches!(withdraw(&db, &number, "7.00", "w-2"), Err(BankError::InsufficientFunds)));
    assert!(matches!(own(&db, "bob", &number), Err(BankError::NotFound)));

    assert_eq!(account(&db, &number).expect("read").balance, "6.00");
    assert_eq!(postings(&db, &number, None, 10).expect("listed").items.len(), 1);
}
```

<!-- test: guide-axum/03-test.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo test -q 2>&1 | grep 'test result: ok. 1 passed' | sed 's/;.*//' 
```

<!-- test: guide-axum/03-test.out -->
```text
test result: ok. 1 passed
```

## Follow the changes

A worker of its own reads the [change stream](../rust/beyond.md). Its key needs the `watch` grant of
the profile.

`src/bin/follow.rs`:

<!-- test: guide-axum/src/bin/follow.rs -->
```rust
//! Follows the changes of one account. The position is kept after each change is handled, so that
//! a restart misses nothing; a change may then be seen twice, never lost.

use oliviadb::{Client, Since};
use serde_json::Value;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?;
    let number = std::env::args().nth(1).ok_or("which account?")?;
    let saved = std::path::Path::new("follow.position");
    let from = std::fs::read_to_string(saved).map_or(Since::Now, Since::Position);
    let stream = client.change_stream_started(&[&format!("Account/{number}")], &from)?;
    println!("following");
    for event in stream {
        let event = event?;
        let change: Value = event.json()?;
        println!("{} {}", change["op"].as_str().unwrap_or(""), change["path"].as_str().unwrap_or("")); // your handler
        if let Some(position) = &event.id {
            std::fs::write(saved, position)?;
        }
    }
    Ok(())
}
```

`src/bin/write.rs` makes something to follow:

<!-- test: guide-axum/src/bin/write.rs -->
```rust
use bank_axum::{connect, open, Account};
use oliviadb::model::Decimal;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = connect()?;
    let mut args = std::env::args().skip(1);
    let (number, what) = (args.next().ok_or("which account?")?, args.next().ok_or("open or change?")?);
    if what == "open" {
        open(&db, number, "ann".into(), "1.00").map_err(|e| format!("{e:?}"))?;
    } else {
        let mut account = db.repository::<Account>().get(&db.reference::<Account>(&number))?;
        account.balance = Decimal::parse("2.00")?;
        db.save(&mut account)?;
    }
    Ok(())
}
```

The follower is stopped, a change is made, and the next start gets it:

<!-- test: guide-axum/04-follow.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
lines() { until [ "$(wc -l < follow.log)" -ge $1 ]; do sleep 0.2; done; sleep 0.5; }

cargo run -q --bin follow -- F-1 > follow.log &
follower=$!
lines 1
cargo run -q --bin write -- F-1 open
lines 2
kill $follower
cargo run -q --bin write -- F-1 change    # nobody is following
cargo run -q --bin follow -- F-1 >> follow.log &
follower=$!
lines 4
kill $follower
cat follow.log
```

<!-- test: guide-axum/04-follow.out -->
```text
following
insert Account/F-1
following
replace Account/F-1
```

## A later request: ETag and If-Match

A client reads in one request and writes in a later one. Send the version of what you showed as the
`ETag` of the `GET` (the node's `version` in double quotes), take it back from the `If-Match` header of
the write, and give it to the write:

```rust
db.save_if_version(&mut customer, Version::parse(if_match.trim_matches('"'))?)?;
```

Answer 412 to the concurrent update that follows when the node was written since, and 400 to a text
that is not a version. The rules, and a program that runs them:
[transactions](../rust/transactions.md#if-version).

## Production

In production deploy the schema first ([schema changes](../rust/deploy.md)), give the key from your
secret store, set the client's `ca_file` for a private certificate authority and name your service in
the profile.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to our axum service as on the axum page of the
    SDK 2.0 guides: model structs in the library, one use case in run_txn under the request's key, the
    refusals mapped to HTTP in one place and tokio::task::spawn_blocking around the calls. Run it and show me the output.
    ```
