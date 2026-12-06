# Rust cho dev C#: đọc hiểu `VerticalSliceSubsRust` qua lăng kính `VerticalSliceSubsDotNetAOT`

Tài liệu này giải thích **toàn bộ source code** của service Rust, mỗi khái niệm đều đặt cạnh **đoạn C# tương đương thật** trong repo gốc [VerticalSliceSubsDotNetAOT](../../VerticalSliceSubsDotNetAOT). Mục tiêu: bạn đã hiểu bản C#, nên chỉ cần học *phần khác biệt*.

> Quy ước
> - `RS:` = repo Rust này. `CS:` = repo C# (`../VerticalSliceSubsDotNetAOT/src/SubscriptionManagement.Api/` nếu không ghi khác).
> - Link dạng [app.rs:36](../src/app.rs#L36) mở thẳng tới dòng code.
> - Code trích trong tài liệu được rút gọn; luôn đối chiếu file thật.

---

## Mục lục

0. [Lộ trình đọc code đề xuất](#0-lộ-trình-đọc-code-đề-xuất)
1. [Bức tranh tổng thể: solution C# ↔ crate Rust](#1-bức-tranh-tổng-thể-solution-c--crate-rust)
2. [Cấu trúc thư mục và hệ thống module](#2-cấu-trúc-thư-mục-và-hệ-thống-module)
3. [Rust cấp tốc cho dev C# (ví dụ lấy từ repo)](#3-rust-cấp-tốc-cho-dev-c-ví-dụ-lấy-từ-repo)
4. [Composition root: `main.rs` + `app.rs` ↔ `Program.cs`](#4-composition-root-mainrs--apprs--programcs)
5. [Configuration: `config.rs` ↔ `IConfiguration`](#5-configuration-configrs--iconfiguration)
6. [Request pipeline và middleware](#6-request-pipeline-và-middleware)
7. [Xử lý lỗi: `Result` thay cho exception](#7-xử-lý-lỗi-result-thay-cho-exception)
8. [Model binding: `shared/json.rs`, `shared/path.rs`](#8-model-binding-sharedjsonrs-sharedpathrs)
9. [Vertical slice chi tiết: module Subscriptions](#9-vertical-slice-chi-tiết-module-subscriptions)
10. [Module Invoices và Plans](#10-module-invoices-và-plans)
11. [Infrastructure: DB, cache, gRPC, outbox, migration](#11-infrastructure-db-cache-grpc-outbox-migration)
12. [Cross-cutting: telemetry, health, OpenAPI, auth](#12-cross-cutting-telemetry-health-openapi-auth)
13. [Testing](#13-testing)
14. [Build, chạy, đóng gói](#14-build-chạy-đóng-gói)
15. [Cheat sheet cú pháp C# → Rust](#15-cheat-sheet-cú-pháp-c--rust)
16. [Bẫy thường gặp với dev C#](#16-bẫy-thường-gặp-với-dev-c)
17. [Bài tập tự luyện](#17-bài-tập-tự-luyện)

---

## 0. Lộ trình đọc code đề xuất

Đọc theo thứ tự này, mỗi bước mở file Rust và file C# cạnh nhau:

| # | Rust | C# tương ứng | Học được gì |
|---|------|--------------|-------------|
| 1 | [Cargo.toml](../Cargo.toml) | `*.csproj`, `Directory.Build.props` | Dependency, binary, profile build |
| 2 | [src/main.rs](../src/main.rs), [src/app.rs](../src/app.rs) | `Program.cs` | Khởi động, "DI", pipeline |
| 3 | [src/modules/subscriptions/model.rs](../src/modules/subscriptions/model.rs) | `Features/Subscriptions/Subscription.cs` | struct, enum, `Result`, `?` |
| 4 | [src/error.rs](../src/error.rs) | `Infrastructure/ApiProblemException.cs`, `ApiExceptionHandler.cs` | Error-as-value, trait `From`, `IntoResponse` |
| 5 | [src/modules/subscriptions/handlers.rs](../src/modules/subscriptions/handlers.rs) | `Features/Subscriptions/*/…Endpoint.cs` + `…Handler.cs` | async, extractor, transaction |
| 6 | [src/modules/subscriptions/store.rs](../src/modules/subscriptions/store.rs) | `SubscriptionStore.cs` | SeaORM thay cho SQL tay |
| 7 | [src/middleware/](../src/middleware) | `CorrelationMiddleware.cs`, `ProblemWriter.cs`, `AccessTokenAuth.cs` | Tower layer |
| 8 | [src/infrastructure/](../src/infrastructure) | `Infrastructure/*` | Cache + circuit breaker, gRPC, outbox |
| 9 | [tests/api/](../tests/api) | test project .NET | Testcontainers, test in-process |

---

## 1. Bức tranh tổng thể: solution C# ↔ crate Rust

### 1.1 Phạm vi port

Bản C# là một **solution nhiều service** (Api, Billing, Payments, Relay, Reporting, Migrator, AppHost Aspire…). Bản Rust **chỉ thay thế 2 thứ**: `SubscriptionManagement.Api` và `SubscriptionManagement.Migrator`. Nó là *drop-in replacement*: cùng route, cùng JSON, cùng RFC 9457 problem, cùng schema PostgreSQL, cùng layout Redis, cùng tên biến môi trường. Các service .NET khác nói chuyện với bản Rust y như với bản .NET.

### 1.2 Project ↔ crate

| C# | Rust | Ghi chú |
|----|------|---------|
| `.slnx` + nhiều `.csproj` | **một** crate, [Cargo.toml](../Cargo.toml) | Một crate có thể chứa 1 library + nhiều binary |
| `SubscriptionManagement.Api.csproj` (exe) | `[[bin]] subscription-api` → [src/main.rs](../src/main.rs) | |
| `SubscriptionManagement.Migrator.csproj` (exe) | `[[bin]] migrator` → [src/bin/migrator.rs](../src/bin/migrator.rs) | |
| (code dùng chung) | `[lib] subscription_management` → [src/lib.rs](../src/lib.rs) | Hai binary và test đều `use subscription_management::…` |
| Test project | `[[test]] api` → [tests/api/main.rs](../tests/api/main.rs) | Integration test |
| `<PackageReference>` | `[dependencies]` | `features = [...]` ≈ bật/tắt phần tùy chọn của package (giảm kích thước binary) |
| `<PublishAot>`, `<Optimize>` | `[profile.release]` (`lto`, `codegen-units`, `strip`) | Rust **luôn** biên dịch native; không cần "AOT mode" |
| `Grpc.Tools` + `<Protobuf Include>` | [build.rs](../build.rs) + `tonic-prost-build` | `build.rs` là script chạy *trước* khi compile crate |
| `global.json` | [rust-toolchain.toml](../rust-toolchain.toml) | Khóa phiên bản compiler |
| `.editorconfig` / `dotnet format` | [rustfmt.toml](../rustfmt.toml) / `cargo fmt` | |
| Roslyn analyzers | `cargo clippy` | |

### 1.3 Thư viện ↔ thư viện

| Vai trò | C# | Rust (crate) |
|---------|----|--------------|
| Web framework | ASP.NET Core Minimal API | `axum` 0.8 (trên `hyper` + `tower`) |
| Async runtime | CLR ThreadPool + `Task` | `tokio` |
| Middleware abstraction | `RequestDelegate`, `IMiddleware` | `tower::Layer` / `axum::middleware::from_fn` |
| JSON | `System.Text.Json` + `JsonSerializerContext` (source-gen) | `serde` + `serde_json` (`#[derive(Serialize, Deserialize)]`, cũng là sinh code lúc compile) |
| PostgreSQL | `Npgsql` + SQL viết tay | `sea-orm` 2 (ORM) trên `sqlx` 0.9 (driver + pool) |
| Redis | `StackExchange.Redis` qua `IDistributedCache` | `redis` (`ConnectionManager`) |
| In-memory cache | `MemoryDistributedCache` | `moka` |
| gRPC client | `Grpc.Net.Client` | `tonic` + `prost` |
| HTTP client | `HttpClient` | `reqwest` |
| JWT | `Microsoft.AspNetCore.Authentication.JwtBearer` | `jsonwebtoken` (+ tự fetch OIDC discovery/JWKS) |
| OpenAPI | `Microsoft.AspNetCore.OpenApi` + `Scalar.AspNetCore` | `utoipa` + `utoipa-scalar` |
| Logging / tracing | `ILogger` + `Activity` + OpenTelemetry | `tracing` + `tracing-subscriber` + `opentelemetry` |
| Exception tự định nghĩa | `class X : Exception` | `thiserror` (`#[derive(Error)]`) |
| `decimal` | `System.Decimal` | `rust_decimal::Decimal` (cùng 96-bit, 28 chữ số) |
| `Guid` | `System.Guid` | `uuid::Uuid` |
| `DateOnly` / `DateTime` (UTC) | BCL | `chrono::NaiveDate` / `chrono::DateTime<Utc>` |
| `.env` | (DotNetEnv / Aspire) | `dotenvy` |
| Testcontainers | `Testcontainers` .NET | `testcontainers` + `testcontainers-modules` |

---

## 2. Cấu trúc thư mục và hệ thống module

### 2.1 Cây thư mục đặt cạnh nhau

```
C# (Api)                                         Rust
─────────────────────────────────────────────    ─────────────────────────────────────────
Program.cs                                       src/main.rs  + src/app.rs  + src/state.rs
Infrastructure/
  ApiProblemException.cs, ApiExceptionHandler.cs src/error.rs
  ProblemWriter.cs                               src/middleware/problem.rs
  CorrelationMiddleware.cs                       src/middleware/correlation.rs
  Validation.cs                                  src/shared/validation.rs
  AppJsonSerializerContext.cs                    (không cần: #[derive(Serialize)] trên từng type)
  Db.cs                                          src/infrastructure/database.rs (+ db.begin()/commit())
  Outbox.cs                                      src/infrastructure/outbox.rs
  CacheOptions.cs                                Settings.cache_ttl trong src/config.rs
  HealthEndpoints.cs, HealthProbe.cs             src/health.rs
  Billing/IBillingGateway.cs + 2 impl            src/infrastructure/billing.rs
ServiceDefaults/AccessTokenAuth.cs               src/middleware/auth.rs
ServiceDefaults/Extensions.cs (OTel)             src/telemetry.rs
Features/
  Subscriptions/
    Subscription.cs, SubscriptionStatus.cs       src/modules/subscriptions/model.rs
    SubscriptionProblems.cs                      model.rs → mod problems
    SubscriptionResponse.cs + các *Command       src/modules/subscriptions/dto.rs
    SubscriptionStore.cs                         src/modules/subscriptions/store.rs + entity.rs
    SubscriptionCache.cs                         src/modules/subscriptions/cache.rs
    SearchSubscriptions/SearchCursor.cs          src/modules/subscriptions/cursor.rs
    CreateSubscriptions/…Endpoint.cs (MapPost)   src/modules/subscriptions/routes.rs
    CreateSubscriptions/…Handler.cs              src/modules/subscriptions/handlers.rs::create
    CancelSubscriptions/…                        handlers.rs::cancel
    … (mỗi use case 1 folder)                    … (mỗi use case 1 hàm)
  Invoices/…                                     src/modules/invoices/…
  Plans/…                                        src/modules/plans/…
Migrator/ (DbUp)                                 src/bin/migrator.rs + src/infrastructure/migrations.rs
```

**Khác biệt về cách cắt slice:** C# cắt *theo use case* (mỗi folder `CreateSubscriptions/`, `CancelSubscriptions/` có Endpoint + Handler). Rust cắt *theo feature* và chia *theo vai trò* bên trong: `routes → handlers → model → store → entity`, `dto` giữ hình dạng wire. Mỗi use case là **một hàm** trong `handlers.rs`. Không có interface/repository một-implementation: handler gọi thẳng hàm của `store`.

### 2.2 Module system ↔ namespace

| C# | Rust | Ví dụ |
|----|------|-------|
| `namespace SubscriptionManagement.Features.Subscriptions;` | Cấu trúc file chính là namespace. `src/modules/subscriptions/model.rs` ⇒ `crate::modules::subscriptions::model` | |
| Khai báo file thuộc project (tự động trong SDK-style csproj) | **Phải khai báo** bằng `mod x;` / `pub mod x;` trong file cha | [src/lib.rs](../src/lib.rs), [src/modules/subscriptions/mod.rs](../src/modules/subscriptions/mod.rs) |
| `using X.Y;` | `use crate::x::y;` | `use crate::error::AppResult;` |
| (namespace cha) | `super::` | `use super::model::Subscription;` |
| `using Alias = X.Y;` | `use x::y as alias;` | `use axum::Json as JsonResponse;` |
| `public` | `pub` | |
| `internal` | `pub(crate)` | |
| `private` (mặc định là private trong class) | **mặc định private trong module** | `fn key(id: Uuid)` trong cache.rs |

> Lưu ý: private trong Rust là **theo module**, không theo type. Mọi thứ trong cùng file (kể cả `mod tests` lồng bên trong) đều thấy được hàm private. Đó là lý do unit test nằm ngay trong file và gọi được hàm private.

`mod.rs` ≈ "file index" của thư mục. Ví dụ [src/modules/subscriptions/mod.rs](../src/modules/subscriptions/mod.rs) chỉ liệt kê `pub mod cache; pub mod cursor; …`.

---

## 3. Rust cấp tốc cho dev C# (ví dụ lấy từ repo)

### 3.1 `struct` + `impl` ↔ `class`

```csharp
// CS: Features/Subscriptions/Subscription.cs
public sealed class Subscription {
  private Subscription(...) { ... }
  public Guid Id { get; }
  public SubscriptionStatus Status { get; private set; }
  public static Subscription Create(...) => new(...);
  public void Cancel() { ... }
}
```

```rust
// RS: src/modules/subscriptions/model.rs
#[derive(Debug, Clone, PartialEq)]
pub struct Subscription {           // dữ liệu
    pub id: Uuid,
    pub status: SubscriptionStatus,
    // ...
}

impl Subscription {                 // hành vi
    pub fn create(...) -> AppResult<Self> { ... }   // "static" vì không có self
    pub fn cancel(&mut self) -> AppResult<()> { ... } // instance method, được sửa self
}
```

- Dữ liệu (`struct`) và method (`impl`) tách khối. Không có kế thừa class.
- `fn create(...)` không nhận `self` ⇒ giống `static`. Gọi `Subscription::create(...)`.
- `&self` ≈ method đọc; `&mut self` ≈ method được thay đổi object; `self` ≈ method **tiêu thụ** object (sau khi gọi, biến cũ không dùng được nữa — xem `validate(self)` ở mục 9.4).
- `#[derive(Debug, Clone, PartialEq)]` ≈ để compiler tự sinh `ToString` debug, copy sâu, `Equals` — giống những gì `record` tự sinh trong C#.
- Không có constructor: tạo bằng struct literal `Self { id: …, … }`. Quy ước đặt tên factory là `new`/`create`.

**Encapsulation:** C# để `Status { get; private set; }`. Bản Rust để field `pub` (đơn giản hóa; bất kỳ module nào cũng có thể gán `subscription.status = …`). Quy tắc nghiệp vụ vẫn đi qua `cancel/pause/resume/renew`, nhưng compiler không cấm đường tắt. Nếu muốn chặt như C#, bỏ `pub` khỏi field và thêm getter.

### 3.2 Ownership, borrowing, `clone()` — khái niệm mới hoàn toàn

C# có GC: mọi reference type chia sẻ thoải mái. Rust không có GC; mỗi giá trị có **một chủ sở hữu**, ra khỏi scope là bị giải phóng (`Drop`). Muốn dùng mà không lấy quyền sở hữu thì **mượn** (borrow):

| Rust | Ý nghĩa | Gần giống C# |
|------|---------|--------------|
| `T` | Sở hữu, truyền vào là *move* | (không có tương đương; giống truyền rồi không được dùng nữa) |
| `&T` | Mượn chỉ đọc, nhiều chỗ cùng lúc được | `in T` / `ReadOnlySpan` / truyền reference nhưng hứa không sửa |
| `&mut T` | Mượn để sửa, **độc quyền** (không ai khác đang mượn) | `ref T` |
| `x.clone()` | Copy sâu tường minh | `with {}` / copy constructor |
| `Arc<T>` | Con trỏ đếm tham chiếu, chia sẻ giữa thread | Gần giống reference thường trong C# (có GC) |

Ví dụ trong repo:

```rust
// handlers.rs — create
let response = SubscriptionResponse::from(&subscription);          // mượn &subscription
state.subscription_cache.put_after_commit(response.clone()).await; // clone vì hàm nhận ownership
...
JsonResponse(response)                                              // response gốc dùng tiếp ở đây
```

`AppState` derive `Clone` ([state.rs:10](../src/state.rs#L10)). Clone nó **rẻ** vì bên trong là `DatabaseConnection` (pool, clone = tăng refcount) và `Arc<…>`. Axum clone state cho mỗi request — tương đương việc DI container trả cùng singleton.

### 3.3 `enum` của Rust mạnh hơn `enum` của C#

Có hai kiểu dùng:

**(a) Enum kiểu C** — y hệt C#:

```rust
// model.rs
pub enum SubscriptionStatus { Active = 1, Canceled = 2, Paused = 3 }
```
```csharp
public enum SubscriptionStatus { Active = 1, Canceled = 2, Paused = 3 }
```

Extension method `ToDb()`/`FromDb()` của C# (`SubscriptionStatusNames`) trở thành method trong `impl SubscriptionStatus` (`as_db`, `from_db`, `parse`).

**(b) Enum mang dữ liệu (sum type / discriminated union)** — C# chưa có, thường mô phỏng bằng interface + nhiều class:

```rust
// RS: infrastructure/billing.rs
pub enum BillingGateway {
    Unconfigured,
    Grpc(BillingServiceClient<Channel>),
}
```
```csharp
// CS: IBillingGateway + UnconfiguredBillingGateway + GrpcBillingGateway, chọn trong Program.cs
public interface IBillingGateway { ... }
public sealed class UnconfiguredBillingGateway : IBillingGateway { ... }
public sealed class GrpcBillingGateway(BillingServiceClient client) : IBillingGateway { ... }
```

Tương tự: `DistributedCache { Redis(RedisCache), Memory(moka::Cache) }` ↔ `IDistributedCache` với `RedisCache`/`MemoryDistributedCache`; `Circuit { Closed{failures}, Open{until}, Probing{since} }` ([infrastructure/cache.rs:176](../src/infrastructure/cache.rs#L176)) — một state machine mà mỗi trạng thái mang dữ liệu riêng.

Lợi ích: `match` bắt buộc xử lý **đủ mọi biến thể** (exhaustive) — thêm biến thể mới, compiler chỉ ra mọi chỗ cần sửa.

### 3.4 `match`, `if let`, `let … else` ↔ pattern matching C#

```rust
match self.price {
    None => errors.add("price", "must not be null"),
    Some(p) if p <= Decimal::ZERO => errors.add("price", "must be greater than 0"),
    Some(_) => {}
}
```
```csharp
if (command.Price is null) errors.Add(...);
else if (command.Price <= 0) errors.Add(...);
```

- `if let Some(x) = opt { … }` ≈ `if (opt is { } x) { … }`.
- `let Self::Grpc(client) = self else { return Err(…) };` ([billing.rs:111](../src/infrastructure/billing.rs#L111)) ≈ "destructure hoặc thoát sớm" — giống guard clause `if (this is not Grpc g) throw …;`.
- `matches!(x, A | B)` ≈ `x is A or B`.

### 3.5 `Option<T>` ↔ nullable, `Result<T, E>` ↔ exception

Đây là khác biệt **quan trọng nhất**.

- Rust không có `null`. Giá trị có thể vắng mặt là `Option<T>` = `Some(v)` | `None`. ⇔ `T?`.
- Rust không có exception cho lỗi nghiệp vụ. Hàm có thể lỗi trả về `Result<T, E>` = `Ok(v)` | `Err(e)`.
- Toán tử `?`: nếu `Err(e)` thì **return sớm** `Err(e.into())`, nếu `Ok(v)` thì lấy `v`. Đây chính là "throw/propagate" nhưng hiển thị tường minh trên chữ ký hàm.

So sánh trực tiếp:

```csharp
// CS: CancelSubscriptionHandler.cs
var subscription = await SubscriptionStore.FindForUpdateAsync(connection, command.Id, token)
  ?? throw SubscriptionProblems.NotFound(command.Id);
subscription.Cancel();   // có thể throw ApiProblemException
```
```rust
// RS: handlers.rs::cancel
let mut subscription = store::find_for_update(&tx, id)
    .await?                                   // lỗi DB  → return Err(AppError::Database)
    .ok_or_else(|| problems::not_found(id))?; // None    → return Err(404 problem)
subscription.cancel()?;                       // 400     → return Err(...)
```

Các combinator hay gặp (đều có trong repo):

| Rust | C# tương đương |
|------|----------------|
| `opt.ok_or_else(\|\| err)?` | `x ?? throw err` |
| `opt.map(f)` | `x is null ? null : f(x)` / `x?.F()` |
| `opt.unwrap_or(d)` / `unwrap_or_default()` | `x ?? d` / `x ?? default` |
| `opt.filter(pred)` | `x is not null && pred(x) ? x : null` |
| `opt.as_deref()` | `Option<String>` → `Option<&str>` (không có tương đương, chỉ đổi kiểu mượn) |
| `res.map_err(f)?` | `try { … } catch (E e) { throw f(e); }` |
| `opt.map(f).transpose()` | `Option<Result<T>>` → `Result<Option<T>>` (xem `store::find`) |
| `x.unwrap()` / `x.expect("msg")` | `x!.Value` — nếu sai thì **panic** (crash request) |
| `bool.then(\|\| v)` | `cond ? v : null` (xem `search`, `next_cursor`) |

### 3.6 Trait ↔ interface (+ extension method + static abstract)

Trait là "hợp đồng hành vi", nhưng khác interface C# ở ba điểm: (1) có thể implement trait cho type **có sẵn** (như extension method), (2) có hằng/hàm "static" trong trait, (3) dispatch thường là tĩnh (generic) thay vì virtual.

Các trait chuẩn bạn sẽ thấy liên tục:

| Trait | Ý nghĩa | C# tương đương | Ví dụ trong repo |
|-------|---------|----------------|------------------|
| `From<A> for B` / `.into()` | Chuyển đổi A → B | implicit operator / factory `B.From(a)` | `impl From<&Subscription> for SubscriptionResponse` ↔ `SubscriptionResponse.From(subscription)` |
| `TryFrom<A> for B` | Chuyển đổi có thể lỗi | `Rehydrate` + `Map(reader)` | `impl TryFrom<entity::Model> for Subscription` ([store.rs:118](../src/modules/subscriptions/store.rs#L118)) |
| `Display` / `Debug` | `ToString()` cho người / cho dev | `ToString()` | `impl Debug for RedisSettings` che URL có password ([config.rs:93](../src/config.rs#L93)) |
| `Default` | Giá trị mặc định | `new T()` không tham số | `ValidationErrors::default()` |
| `Clone` | Copy | `ICloneable` | |
| `Drop` | Dọn dẹp khi ra scope | `IDisposable.Dispose` + `using` | `TelemetryGuard` flush span ([telemetry.rs:22](../src/telemetry.rs#L22)) |
| `Serialize`/`Deserialize` | JSON | `JsonSerializable` | các DTO |
| `IntoResponse` (axum) | Đổi giá trị thành HTTP response | `IResult` | `impl IntoResponse for AppError` |
| `FromRequest`/`FromRequestParts` (axum) | Bind tham số handler | model binding / `IBindableFromHttpContext<T>` | `Json<T>`, `PathId` |

Trait tự định nghĩa trong repo:

```rust
// shared/json.rs — giống "static abstract" member của interface C# 11
pub trait RequestBody: DeserializeOwned {
    const FIELDS: &'static [&'static str];
}
// infrastructure/outbox.rs
pub trait OutboxMessage: Serialize { const TYPE: &'static str; }
impl OutboxMessage for InvoiceIssued { const TYPE: &'static str = "InvoiceIssued"; }
```
⇔ C#: `interface IOutboxMessage { static abstract string Type { get; } }` — bản C# thật dùng hằng trong `OutboxMessageTypes` và truyền tay chuỗi type.

### 3.7 Generic và `impl Trait`

```rust
pub async fn find(db: &impl ConnectionTrait, id: Uuid) -> AppResult<Option<Subscription>>
```
≈
```csharp
public static Task<Subscription?> FindAsync<TDb>(TDb db, Guid id) where TDb : IConnection
```

`&impl ConnectionTrait` cho phép truyền **cả pool** (`&state.db`) **lẫn transaction** (`&tx`) — đúng vai trò `NpgsqlConnection` được truyền vào `SubscriptionStore.*Async` trong C#. Compiler sinh bản riêng cho từng kiểu (monomorphization), không có virtual call.

Trong vị trí trả về, `-> AppResult<impl IntoResponse>` nghĩa là "trả về *một* kiểu cụ thể nào đó implement `IntoResponse`, caller không cần biết tên" ≈ trả về `IResult` nhưng không boxing.

`Box<dyn std::error::Error>` ([app.rs:21](../src/app.rs#L21)) mới là dynamic dispatch ≈ kiểu `Exception` chung.

### 3.8 Closure ↔ lambda

`|x| x + 1` ⇔ `x => x + 1`; `|| problems::not_found(id)` ⇔ `() => SubscriptionProblems.NotFound(id)`. `move || …` = closure lấy ownership của biến bắt được (cần khi gửi sang task khác — `tokio::spawn(async move { … })`).

Con trỏ hàm: `transition: fn(&mut Subscription) -> AppResult<()>` trong [handlers.rs:119](../src/modules/subscriptions/handlers.rs#L119) ⇔ `Action<Subscription>`; truyền `Subscription::pause` ⇔ method group `s => s.Pause()`.

### 3.9 async/await: giống cú pháp, khác ngữ nghĩa

| Điểm | C# `Task` | Rust `Future` |
|------|-----------|---------------|
| Khởi chạy | **Hot**: gọi hàm là chạy | **Lazy**: không `.await` (hoặc `spawn`) thì **không chạy gì cả** |
| Hủy | `CancellationToken` truyền tay | **Drop future = hủy**. Client ngắt kết nối ⇒ axum drop future của handler ⇒ dừng ở điểm `.await` kế tiếp |
| Runtime | Có sẵn trong CLR | Chọn thư viện: `tokio`. `#[tokio::main]` dựng runtime |
| `Task.Run` | | `tokio::spawn` (task chạy độc lập, không bị hủy khi người gọi bị drop) |
| `Task.WhenAll` | | `tokio::join!` ([health.rs:33](../src/health.rs#L33)) |
| `Task.WhenAny` | | `tokio::select!` ([app.rs:83](../src/app.rs#L83)) |
| `Task.Delay` | | `tokio::time::sleep` |
| `.WaitAsync(timeout)` | | `tokio::time::timeout(d, fut)` |

Đó là lý do **không có `CancellationToken` nào trong code Rust**. Và cũng là lý do có trick sau trong [subscriptions/cache.rs:104](../src/modules/subscriptions/cache.rs#L104):

```rust
pub async fn put_after_commit(&self, response: SubscriptionResponse) {
    let cache = self.clone();
    let _ = tokio::spawn(async move { /* ghi cache, lỗi thì retry evict */ }).await;
}
```
C# viết `await cache.PutAsync(result, CancellationToken.None)` để việc ghi cache *không bị hủy* khi client bỏ đi. Rust không có token, nên đẩy việc đó vào một task riêng (`spawn`): nếu request bị drop, task vẫn chạy xong.

### 3.10 Macro và attribute ↔ source generator / attribute

- Kết thúc bằng `!` là macro: `format!` (≈ string interpolation), `tracing::info!` (≈ `logger.LogInformation`), `assert!`, `matches!`, `include_str!` (nhúng file vào binary lúc compile ≈ `EmbeddedResource`).
- `macro_rules! migration` trong [migrations.rs:13](../src/infrastructure/migrations.rs#L13) là macro tự viết, sinh `(tên_file, nội_dung_file)`.
- `#[derive(...)]`, `#[serde(...)]`, `#[utoipa::path(...)]`, `#[tokio::main]`, `#[sea_orm(...)]` là *procedural macro* — **sinh code lúc compile**, giống Roslyn source generator. Không có reflection lúc runtime ⇒ không có vấn đề trimming/AOT như bên .NET (bên C# phải khai báo `AppJsonSerializerContext` cho Native AOT; Rust tự có).
- `#[serde(rename_all = "camelCase")]` ⇔ `JsonSerializerDefaults.Web`.
- `#[cfg(test)]` ⇔ `#if TEST` — chỉ compile khi chạy test.

### 3.11 Chuỗi: `String`, `&str`, `Cow`, `&'static str`

| Rust | Ý nghĩa | C# gần nhất |
|------|---------|-------------|
| `String` | Chuỗi sở hữu, cấp phát heap, sửa được | `string` / `StringBuilder` |
| `&str` | View mượn vào chuỗi | `ReadOnlySpan<char>` |
| `&'static str` | Literal sống suốt chương trình | hằng chuỗi `const string` |
| `Cow<'static, str>` | Hoặc mượn literal, hoặc sở hữu String (tránh cấp phát khi không cần) | (không có) |
| `Arc<str>` | Chuỗi bất biến chia sẻ rẻ | `string` (vốn immutable, chia sẻ được) |

`'a`, `'static` là **lifetime**: chú thích cho compiler biết reference sống bao lâu. Ví dụ `ProblemBody<'a>` ([error.rs:157](../src/error.rs#L157)) chứa reference tới `Problem` và chuỗi path — struct này không được sống lâu hơn dữ liệu nó mượn. Bạn hiếm khi phải tự viết lifetime; cứ đọc là "tham chiếu này mượn từ đâu đó".

### 3.12 Đồng bộ: `Mutex`, `Arc`, `LazyLock`

- `std::sync::Mutex<T>` ⇔ `lock (obj) { … }`, nhưng dữ liệu nằm **bên trong** mutex: không lock thì không chạm được. Dùng cho đoạn ngắn, **không giữ qua `.await`** (xem `pending()` trong subscriptions/cache.rs, `CircuitBreaker` trong infrastructure/cache.rs).
- `tokio::sync::Mutex` ⇔ `SemaphoreSlim(1,1)` — dùng khi phải giữ khóa qua `.await` (xem `Authenticator.metadata` trong [auth.rs:47](../src/middleware/auth.rs#L47): giữ khóa trong lúc fetch JWKS để chỉ một request đi fetch).
- `.unwrap_or_else(|poisoned| poisoned.into_inner())`: Rust "đầu độc" mutex nếu một thread panic khi đang giữ; code ở đây chọn bỏ qua và dùng tiếp.
- `static DOCUMENT: LazyLock<String>` ([openapi.rs:60](../src/openapi.rs#L60)) ⇔ `static readonly Lazy<string>`.

### 3.13 Panic ↔ unhandled exception

`panic!`, `unwrap()`, `expect()` khi gặp lỗi ⇒ panic. Trong code này panic nghĩa là **bug** (ví dụ `expect("validated")` sau khi đã validate). `CatchPanicLayer` ([app.rs:56](../src/app.rs#L56)) bắt panic trong handler và trả 500 — vai trò giống nhánh `default:` của `ApiExceptionHandler`.

---

## 4. Composition root: `main.rs` + `app.rs` ↔ `Program.cs`

### 4.1 Luồng khởi động

```mermaid
flowchart TD
    A["main() — #[tokio::main]"] --> B["dotenvy::dotenv(); Env::from_process()"]
    B --> C{"args[1] == healthcheck?"}
    C -- có --> H["health::probe() → exit 0/1"]
    C -- không --> D["telemetry::init(&env) (giữ guard tới cuối)"]
    D --> E["Settings::from_env(&env)?<br/>lỗi → log + ExitCode::FAILURE"]
    E --> F["app::build_state(&settings)?"]
    F --> G["TcpListener::bind(settings.listen)"]
    G --> I["app::serve(listener, app::router(state, &settings))"]
    I --> J["graceful shutdown khi SIGTERM / Ctrl-C"]
```

| Bước | Rust | C# `Program.cs` |
|------|------|-----------------|
| Chế độ healthcheck | [main.rs:13](../src/main.rs#L13) | `if (args is ["healthcheck", ..]) return await HealthProbe.RunAsync(args);` |
| Builder | (không có) | `WebApplication.CreateSlimBuilder(args)` |
| Logging | `telemetry::init` | `builder.Logging.AddJsonConsole(...)` + `AddServiceDefaults` |
| Đọc + validate config | `Settings::from_env` trả `Result` | `AddOptions<CacheOptions>().Validate(...)` + eager resolve `NpgsqlDataSource` |
| Đăng ký service | `build_state` dựng `AppState` | `builder.Services.AddSingleton(...)` |
| Map endpoint | `router()` merge các `routes()` | `CreateSubscriptionEndpoint.Map(app); …` |
| Chạy | `axum::serve(...).with_graceful_shutdown(...)` | `await app.RunAsync();` (host tự xử lý SIGTERM) |

`let _telemetry = telemetry::init(&env);` — đặt tên biến bắt đầu bằng `_telemetry` (không phải `_`) để guard **sống tới cuối `main`**; khi `main` kết thúc, `Drop` của guard flush các span còn lại (≈ `using var` + `Dispose`). Nếu viết `let _ = …` thì guard bị drop ngay.

### 4.2 "DI container" của Rust: `AppState` + extractor `State`

Không có DI container. Tất cả dependency nằm trong một struct ([state.rs](../src/state.rs)):

```rust
#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub cache: Arc<DistributedCache>,
    pub subscription_cache: SubscriptionCache,
    pub billing: Arc<BillingGateway>,
    pub outbox_enabled: bool,
}
```

Handler xin dependency bằng extractor `State(state): State<AppState>` — giống tham số `NpgsqlDataSource db, SubscriptionCache cache` mà Minimal API inject vào lambda.

| Đăng ký trong C# | Trong `AppState` | Lifetime |
|------------------|------------------|----------|
| `AddSingleton(NpgsqlDataSource.Create(cs))` | `db: DatabaseConnection` (pool) | singleton (clone = chia sẻ pool) |
| `AddSingleton<IDistributedCache>(Redis/Memory)` | `cache: Arc<DistributedCache>` | singleton |
| `AddSingleton<SubscriptionCache>()` | `subscription_cache` (bên trong là `Arc`) | singleton |
| `AddSingleton<IBillingGateway, Unconfigured…>` / `AddTransient<IBillingGateway, GrpcBillingGateway>` | `billing: Arc<BillingGateway>` (enum) | singleton; tonic client clone rẻ, tự quản lý connection |
| `AddSingleton(new OutboxOptions(...))` | `outbox_enabled: bool` | |
| `IOptions<CacheOptions>` | TTL truyền vào `DistributedCache::new` | |
| `AddSingleton(TimeProvider.System)` | hàm tự do `shared::time::now_micros()`, `today()` | không inject được — muốn test thời gian phải đổi thiết kế |
| `ILogger<T>` | macro `tracing::…!` toàn cục | |

`build_state` ([app.rs:21](../src/app.rs#L21)) **không kết nối gì cả**: pool Postgres `connect_lazy`, Redis `new_lazy_with_config`, gRPC `connect_lazy`. Dependency chết lúc khởi động không làm service chết; `/health/ready` sẽ báo. Chỉ connection string sai định dạng mới làm fail startup (giống C# resolve sớm `NpgsqlDataSource`).

### 4.3 Graceful shutdown

[app.rs:62-88](../src/app.rs#L62-L88): `tokio::select!` chờ Ctrl-C **hoặc** SIGTERM (chỉ trên Unix, nhờ `#[cfg(unix)]` ≈ `#if`). Khi có tín hiệu, axum ngừng nhận kết nối mới và đợi request đang chạy xong. C# Generic Host làm việc này tự động.

---

## 5. Configuration: `config.rs` ↔ `IConfiguration`

[src/config.rs](../src/config.rs) tái hiện vừa đủ hành vi của `IConfiguration` để **dùng lại y nguyên biến môi trường** của .NET (compose, Helm, Aspire):

- `Env` ([config.rs:25](../src/config.rs#L25)): `HashMap` key đã `to_ascii_lowercase` ⇒ không phân biệt hoa/thường như .NET. `get()` trả `None` cho giá trị rỗng/khoảng trắng ⇔ `string.IsNullOrWhiteSpace`.
- Key dùng dạng `Section__Key` (dấu `__` là quy ước env var của .NET cho `Section:Key`).
- `Settings::from_env` ([config.rs:109](../src/config.rs#L109)) đọc và **validate tất cả một lần**; lỗi nào cũng trả `ConfigError` ⇒ thoát với mã 1. ⇔ `ValidateOnStart`.

| Key | Rust | Mặc định / ràng buộc |
|-----|------|----------------------|
| `ConnectionStrings__Postgres` | `parse_postgres` ([config.rs:215](../src/config.rs#L215)) | Bắt buộc. Hiểu **cú pháp Npgsql** (`Host=…;Database=…;Maximum Pool Size=…`) hoặc URL `postgres://` |
| `ConnectionStrings__Redis` | `parse_redis` ([config.rs:344](../src/config.rs#L344)) | Tùy chọn; không có ⇒ cache in-memory. Hiểu **cú pháp StackExchange.Redis** (`host:port,password=…,ssl=true`) rồi đổi sang URL `redis://` |
| `Cache__SubscriptionTtl` | `parse_timespan` ([config.rs:416](../src/config.rs#L416)) | Cú pháp `TimeSpan` .NET (`00:05:00`, `1.00:00:01.5`); mặc định 5 phút; phải > 0 |
| `Outbox__Enabled` | `env.bool` | `true`/`false`, mặc định false |
| `Billing__GrpcAddress` | `validate_billing_address` | Phải là `http://host:port` |
| `Auth__Authority`, `Auth__Audience`, `Auth__RequireHttpsMetadata` | khối `auth` | Có Authority ⇒ bắt buộc Audience; Authority phải HTTPS trừ khi tắt |
| `OpenApi__Enabled` | `env.bool` | |
| `ASPNETCORE_URLS` / `ASPNETCORE_HTTP_PORTS` | `listen_address` ([config.rs:164](../src/config.rs#L164)) | Mặc định `0.0.0.0:8080` như Kestrel container |

Bí mật: `RedisSettings` tự implement `Debug` để in `<redacted>` thay vì URL chứa password — ⇔ không bao giờ log connection string.

Các hàm parse thuần (không I/O) nên được unit test ngay trong file (`mod tests` cuối [config.rs](../src/config.rs#L457)).

---

## 6. Request pipeline và middleware

### 6.1 Thứ tự layer — bẫy số 1

```rust
// app.rs::router
let mut app = routes
    .fallback(problem::not_found)                          // 404
    .method_not_allowed_fallback(problem::method_not_allowed) // 405
    .with_state(state);
if let Some(auth_settings) = &settings.auth {
    app = app.layer(from_fn_with_state(authenticator, auth::middleware));
}
app.layer(CatchPanicLayer::custom(problem::panic_response))
   .layer(from_fn(problem::middleware))
   .layer(from_fn(correlation::middleware))
```

Với `Router::layer`, **layer thêm sau cùng là lớp ngoài cùng** (chạy đầu tiên khi request đi vào, cuối cùng khi response đi ra). Ngược với cách đọc `app.UseX()` từ trên xuống trong C#. Pipeline thực tế:

```
request ─► correlation ─► problem ─► catch-panic ─► auth ─► handler / fallback
response ◄─ correlation ◄─ problem ◄─ catch-panic ◄─ auth ◄─┘
```

| Rust (ngoài → trong) | C# `Program.cs` |
|----------------------|-----------------|
| `correlation::middleware` | `app.UseMiddleware<CorrelationMiddleware>()` |
| `problem::middleware` | `app.UseExceptionHandler(...)` + `app.UseStatusCodePages(...)` + `ProblemWriter` |
| `CatchPanicLayer` | nhánh `default` (500) của `ApiExceptionHandler` |
| `auth::middleware` | `app.UseAccessTokenAuth()` (`UseAuthentication` + `UseAuthorization` + kiểm tra role) |
| `.fallback`, `.method_not_allowed_fallback` | `UseStatusCodePages` cho 404/405 |

Một điểm khác nữa: middleware gắn bằng `Router::layer` **chạy sau khi routing** đã chọn route. Nhờ vậy `correlation` đọc được `MatchedPath` (template `/subscriptions/{id}`) để đặt tên span `"GET /subscriptions/{id}"`.

### 6.2 `correlation.rs` ↔ `CorrelationMiddleware.cs`

[correlation.rs:28](../src/middleware/correlation.rs#L28):

1. Lấy header `X-Trace-Id` nếu "hợp lệ" (`is_acceptable`: không rỗng, ≤128 byte, ký tự in được) — giống hệt `IsAcceptable` C#, chống header/log injection.
2. Không có ⇒ `Uuid::new_v4()` ⇔ `Guid.NewGuid()`.
3. Gắn vào `request.extensions_mut().insert(TraceId(...))` ⇔ `context.TraceIdentifier = traceId`. **Request extensions** là "túi đồ" typed theo kiểu, ≈ `HttpContext.Items` nhưng key là *type*.
4. Mở `tracing::info_span!("request", …)` với các thuộc tính OTel ⇔ ASP.NET Core tự tạo `Activity` + `logger.BeginScope(traceId)`. Bỏ qua `/health*`.
5. `set_parent_from_headers` nối trace của caller qua header W3C `traceparent`.
6. Chạy phần còn lại `next.run(request).instrument(span)` — `.instrument` ⇔ "mọi log/span trong future này thuộc span cha này" (giống `Activity.Current` chảy theo `AsyncLocal`).
7. Ghi status code vào span; 5xx ⇒ `otel.status_code = ERROR`; gắn lại header `X-Trace-Id` vào response.

C# phải dùng `Response.OnStarting` vì `UseExceptionHandler` xóa header; Rust không cần vì correlation là lớp ngoài cùng, gắn header **sau khi** mọi lớp bên trong đã tạo xong response.

### 6.3 `problem.rs` — cách viết problem+json

Đây là chỗ thiết kế Rust **khác hẳn** C#, vì một lý do kỹ thuật: trong axum, `IntoResponse` **không truy cập được request** (không có `HttpContext`), nên lúc handler trả lỗi nó không biết `instance` (path) hay `traceId`.

Giải pháp hai pha:

```mermaid
sequenceDiagram
    participant H as Handler
    participant E as AppError/Problem (IntoResponse)
    participant P as problem::middleware
    H->>E: return Err(AppError)
    E->>E: into_problem(): map lỗi → Problem
    E-->>P: Response rỗng body, status, extensions[Problem]
    P->>P: lấy Problem khỏi extensions,<br/>thêm instance + timestamp + traceId
    P-->>P: body = JSON, Content-Type: application/problem+json
```

- [error.rs:249](../src/error.rs#L249): `impl IntoResponse for Problem` — tạo response chỉ có status, nhét `Problem` vào `response.extensions_mut()`.
- [problem.rs:15](../src/middleware/problem.rs#L15): middleware nhớ `path` và `TraceId` **trước** khi gọi `next`, sau đó nếu response có `Problem` trong extensions thì serialize body.
- Nhờ vậy **mọi** nguồn lỗi (handler, extractor từ chối body, 404/405 fallback, auth 401/403, panic) đều ra cùng một format — đúng như `ApiExceptionHandler` + `UseStatusCodePages` + `ProblemWriter` bên C#.

`ProblemBody::serialize` ([error.rs:164](../src/error.rs#L164)) ghi thủ công từng member theo thứ tự cố định (`type, title, status, detail, instance, timestamp, traceId, …extensions, errors`) ⇔ `ProblemWriter.WriteBody` dùng `Utf8JsonWriter`. `assert!` trong `Problem::with` ⇔ `throw InvalidOperationException` khi extension trùng tên member chuẩn.

`format_utc` ([time.rs:25](../src/shared/time.rs#L25)) cố ý tái tạo đúng cách `System.Text.Json` ghi `DateTime` UTC (độ chính xác 100ns, cắt số 0 cuối, hậu tố `Z`) để JSON giống từng byte.

---

## 7. Xử lý lỗi: `Result` thay cho exception

### 7.1 Các kiểu trong [error.rs](../src/error.rs)

```rust
pub struct Problem {               // ⇔ ApiProblemException (phần dữ liệu)
    pub status: StatusCode,
    pub slug: Cow<'static, str>,   // đuôi của "type": https://api.demo/errors/{slug}
    pub title: Cow<'static, str>,
    pub detail: Option<String>,
    pub extensions: Vec<(&'static str, ExtensionValue)>, // ⇔ IReadOnlyDictionary<string, object>
    pub errors: Option<FieldErrors>,                    // ⇔ IReadOnlyDictionary<string, string[]>
}

#[derive(Debug, thiserror::Error)]
pub enum AppError {                // ⇔ các nhánh `case` trong ApiExceptionHandler
    Problem(Box<Problem>),         // lỗi nghiệp vụ dự kiến (404, 409, 400 validation, 503…)
    Database(#[from] sea_orm::DbErr), // ⇔ PostgresException / NpgsqlException
    Internal(String),              // ⇔ InvalidOperationException…
}
pub type AppResult<T> = Result<T, AppError>;
```

- `ExtensionValue { Str, Int, Bool }` ⇔ `object` + `switch` trong `ProblemWriter.WriteValue`, nhưng an toàn kiểu lúc compile (không có nhánh `NotSupportedException`).
- `Box<Problem>`: `Problem` khá lớn; boxing giữ `AppError` nhỏ để `Result` rẻ khi đi qua `?`.
- `#[from]` (thiserror) sinh `impl From<DbErr> for AppError` ⇒ `?` trên lỗi SeaORM tự đổi thành `AppError::Database`.
- `impl From<Problem> for AppError` ([error.rs:243](../src/error.rs#L243)) ⇒ viết `Err(problems::not_found(id).into())` hoặc `.ok_or_else(|| problems::not_found(id))?`.

### 7.2 Map lỗi → HTTP

`AppError::into_problem` ([error.rs:218](../src/error.rs#L218)):

| `AppError` | Kết quả | C# `ApiExceptionHandler` |
|------------|---------|--------------------------|
| `Problem(p)` | `p` nguyên vẹn | `case ApiProblemException` |
| `Database(e)` với SQLSTATE `22003` | 400 `value-out-of-range` | `case PostgresException { SqlState: NumericValueOutOfRange }` |
| còn lại | log `error` + 500 `internal`, **không lộ detail** | `default:` |
| (binding lỗi) | 400 `malformed-request` (tạo ở extractor, xem mục 8) | `case BadHttpRequestException` |
| (client ngắt kết nối) | không cần: future bị drop | `case OperationCanceledException` |

### 7.3 Hàm `problems` theo feature

Mỗi feature có `pub mod problems` (ví dụ [model.rs:130](../src/modules/subscriptions/model.rs#L130)) ⇔ `SubscriptionProblems.cs`. Khác biệt duy nhất: C# **tạo exception để throw**, Rust **tạo giá trị để return**.

```csharp
if (Status == SubscriptionStatus.Canceled) throw SubscriptionProblems.AlreadyCanceled();
```
```rust
if self.status == SubscriptionStatus::Canceled {
    return Err(problems::already_canceled().into());
}
```

---

## 8. Model binding: `shared/json.rs`, `shared/path.rs`

ASP.NET Core Minimal API (với `ThrowOnBadRequest = true` và JSON web defaults) có những hành vi mà extractor mặc định của axum **không** có. Repo tự viết extractor để tái tạo đúng hợp đồng.

### 8.1 `Json<T>` và `OptionalJson<T>` ([json.rs](../src/shared/json.rs))

`impl FromRequest for Json<T>` ⇔ binder cho tham số `[FromBody] T`:

| Tình huống | Kết quả | Ghi chú |
|------------|---------|---------|
| Body rỗng | `Json`: 400 `malformed-request`; `OptionalJson`: `None` | `OptionalJson` ⇔ body nullable (dùng cho `POST /subscriptions/search`) |
| `Content-Type` không phải JSON (`application/json`, `*/*+json`) | 415 | Chỉ kiểm tra khi có body, giống ASP.NET Core |
| JSON hỏng / sai kiểu | 400 `malformed-request` | ⇔ `BadHttpRequestException` |
| Tên property khác hoa/thường | vẫn bind | ⇔ `PropertyNameCaseInsensitive` của web defaults |

Cách làm case-insensitive ([json.rs:84](../src/shared/json.rs#L84)): parse thành `serde_json::Value`, đổi tên key top-level về đúng tên canonical trong `T::FIELDS` (đó là lý do trait `RequestBody` có hằng `FIELDS`), rồi mới deserialize sang `T`. `serde` mặc định phân biệt hoa/thường.

`Rejection = AppError` ⇒ khi bind thất bại, axum trả `AppError` đó như một response — rồi `problem::middleware` render thành problem+json.

### 8.2 `PathId` và `PathText` ([path.rs](../src/shared/path.rs))

`PathId(id): PathId` ⇔ tham số `Guid id` của route `/subscriptions/{id}`. GUID sai định dạng ⇒ 400 `malformed-request` (axum mặc định trả 400 text thuần, không phải problem+json).

Cú pháp `PathId(id): PathId` là **destructuring ngay trong tham số**: lấy field bên trong tuple struct ra thành biến `id`.

---

## 9. Vertical slice chi tiết: module Subscriptions

### 9.1 Bản đồ endpoint

| HTTP | Rust handler | C# | Điểm đáng chú ý |
|------|--------------|----|-----------------|
| `POST /subscriptions` | [handlers.rs:34 `create`](../src/modules/subscriptions/handlers.rs#L34) | `CreateSubscriptions/` | Validate → insert → warm cache → 201 + `Location` |
| `GET /subscriptions/{id}` | [handlers.rs:56 `get_subscription`](../src/modules/subscriptions/handlers.rs#L56) | `GetSubscription/` | Cache-aside; 404 không cache |
| `DELETE /subscriptions/{id}` | [handlers.rs:75 `cancel`](../src/modules/subscriptions/handlers.rs#L75) | `CancelSubscriptions/` | `FOR UPDATE`, outbox có điều kiện, evict cache |
| `POST /subscriptions/{id}/pause` | [handlers.rs:102 `pause`](../src/modules/subscriptions/handlers.rs#L102) | `PauseSubscription/` | dùng chung `change_state` |
| `POST /subscriptions/{id}/resume` | [handlers.rs:112 `resume`](../src/modules/subscriptions/handlers.rs#L112) | `ResumeSubscription/` | dùng chung `change_state` |
| `POST /subscriptions/{id}/renew` | [handlers.rs:140 `renew`](../src/modules/subscriptions/handlers.rs#L140) | `RenewSubscription/` | Tăng kỳ + phát hóa đơn trong 1 transaction |
| `POST /subscriptions/{id}/renewals` | [handlers.rs:178 `start_renewal`](../src/modules/subscriptions/handlers.rs#L178) | `StartRenewal/` | gRPC quote ngoài transaction, outbox `InvoiceIssued`, 202 |
| `POST /subscriptions/search` | [handlers.rs:238 `search`](../src/modules/subscriptions/handlers.rs#L238) | `SearchSubscriptions/` | Keyset pagination, body tùy chọn |
| `GET /subscriptions/{id}/invoices` | [invoices/handlers.rs:37](../src/modules/invoices/handlers.rs#L37) | `Invoices/ListInvoicesBySubscription/` | nằm ở module invoices |

### 9.2 `routes.rs` ↔ các `XxxEndpoint.Map`

```rust
Router::new()
    .route("/subscriptions", post(handlers::create))
    .route("/subscriptions/{id}", get(handlers::get_subscription).delete(handlers::cancel))
```
⇔
```csharp
app.MapPost("/subscriptions", async (...) => ...);
app.MapGet("/subscriptions/{id}", ...);
app.MapDelete("/subscriptions/{id}", ...);
```

`Router<AppState>` nói "router này cần state kiểu `AppState`"; `app.rs` gọi `.with_state(state)` một lần sau khi `merge` tất cả.

### 9.3 `handlers.rs` ↔ Endpoint lambda + Handler gộp lại

C# tách Endpoint (HTTP) và Handler (logic). Rust gộp: **một hàm async** vừa nhận input HTTP vừa điều phối logic. Chữ ký hàm chính là "khai báo binding":

```rust
pub async fn create(
    State(state): State<AppState>,                    // ⇔ inject NpgsqlDataSource, SubscriptionCache
    Json(request): Json<CreateSubscriptionRequest>,   // ⇔ CreateSubscriptionCommand command (body)
) -> AppResult<impl IntoResponse> {
    let new = request.validate()?;                    // ⇔ CreateSubscriptionValidator.Validate(command)
    let subscription = Subscription::create(new.service_name, new.price, new.start_date, new.trial_ends_at)?;
    store::insert(&state.db, &subscription).await?;   // ⇔ db.WithConnectionAsync(... InsertAsync ...)
    let response = SubscriptionResponse::from(&subscription);
    state.subscription_cache.put_after_commit(response.clone()).await;
    let location = format!("/subscriptions/{}", subscription.id);
    Ok((StatusCode::CREATED, [(header::LOCATION, location)], JsonResponse(response)))
    //  ⇔ TypedResults.Created($"/subscriptions/{response.Id}", response)
}
```

Kiểu trả về `(StatusCode, [(header, value)], Json<T>)` — axum implement `IntoResponse` cho tuple, mỗi phần tử đóng góp status / header / body.

Thuộc tính `#[utoipa::path(...)]` phía trên mỗi handler chỉ phục vụ OpenAPI (⇔ metadata `.Produces<T>(201)` hay suy ra từ `TypedResults`).

### 9.4 `dto.rs` ↔ Command/Response records + Validator

- `SubscriptionResponse` ([dto.rs:16](../src/modules/subscriptions/dto.rs#L16)) ⇔ `SubscriptionResponse` record, đúng 6 field hợp đồng. Derive cả `Deserialize` vì nó cũng là **định dạng lưu trong cache**.
- `price: s.price.normalize()` bỏ số 0 thừa (`12.500` → `12.5`) — khớp cách System.Text.Json ghi `decimal` đọc từ Npgsql.
- `CreateSubscriptionRequest` mọi field đều `Option<…>` ⇔ `string? ServiceName, decimal? Price…` — để validation báo "must not be null" thay vì lỗi bind.
- `validate(self) -> AppResult<NewSubscription>` ([dto.rs:62](../src/modules/subscriptions/dto.rs#L62)): nhận `self` (tiêu thụ request) và trả về một kiểu **khác**, không còn `Option`. Đây là pattern "parse, don't validate": sau bước này compiler đảm bảo dữ liệu đầy đủ. C# dùng `command.ServiceName!` (null-forgiving); Rust dùng `.expect("validated")`.
- `ValidationErrors` ([validation.rs](../src/shared/validation.rs)) ⇔ `ValidationErrors.cs`, nhưng là `Vec<(field, Vec<msg>)>` để **giữ thứ tự** field như lúc báo lỗi (C# `Dictionary` giữ thứ tự chèn trong thực tế, Rust `HashMap` thì không).

### 9.5 `model.rs` ↔ `Subscription.cs` (aggregate + state machine)

```mermaid
stateDiagram-v2
    [*] --> Active: create()
    Active --> Paused: pause()
    Paused --> Active: resume()
    Active --> Active: renew() — tăng kỳ 1 tháng
    Active --> Canceled: cancel()
    Paused --> Canceled: cancel()
    Canceled --> Canceled: cancel() ⇒ 400 already-canceled
```

Mọi chuyển trạng thái sai ⇒ 409 `invalid-subscription-transition` với `from`/`to`. Logic giống C# từng dòng; chỉ thay `throw` bằng `return Err(...)`.

`add_months` ([time.rs:19](../src/shared/time.rs#L19)) dùng `checked_add_months` — kẹp về cuối tháng (31/1 + 1 tháng = 28/2) giống `DateOnly.AddMonths`. `checked_*` trả `None` khi tràn thay vì panic; repo đổi `None` thành `AppError::Internal`.

C# có `Rehydrate(...)` để dựng lại từ DB; Rust làm việc đó trong `impl TryFrom<entity::Model> for Subscription` ở store.

### 9.6 `entity.rs` — thứ C# không có

C# đọc DB bằng `NpgsqlDataReader` theo **ordinal** (`r.GetGuid(0)`). Bản Rust dùng SeaORM nên cần một struct mô tả bảng ([entity.rs](../src/modules/subscriptions/entity.rs)):

```rust
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "subscriptions")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub service_name: String,
    pub price: Decimal,
    // ...
}
```

`DeriveEntityModel` sinh ra:
- `Entity` — đại diện bảng (⇔ `DbSet<T>` của EF Core),
- `Column` — enum cột (`Column::Id`, `Column::Status`…) để viết query type-safe,
- `ActiveModel` — bản "có thể ghi", mỗi field là `ActiveValue` (`Set(v)` = ghi cột này, `NotSet` = bỏ qua). ⇔ change tracking của EF, nhưng tường minh.

Tách **entity (hình dạng bảng)** khỏi **model (quy tắc nghiệp vụ)**: status trong DB là `String`, trong model là `SubscriptionStatus`.

### 9.7 `store.rs` ↔ `SubscriptionStore.cs`: SQL tay → SeaORM

README giải thích: bản .NET viết SQL tay chỉ vì EF Core không hỗ trợ Native AOT; Rust không có ràng buộc đó.

| C# (SQL) | Rust (SeaORM) |
|----------|---------------|
| `INSERT INTO subscriptions (...) VALUES ($1..$8)` | `Entity::insert(ActiveModel { id: Set(..), ... }).exec_without_returning(db)` |
| `SELECT ... WHERE id = $1` | `select().filter(Column::Id.eq(id)).one(db)` |
| `... FOR UPDATE` | `.lock_exclusive()` ([store.rs:58](../src/modules/subscriptions/store.rs#L58)) |
| `SELECT EXISTS (SELECT 1 ...)` | `Entity::find_by_id(id).exists(db)` |
| `UPDATE subscriptions SET status=$2, ... WHERE id=$1` | `Entity::update_many().set(ActiveModel{status: Set(..), ..Default::default()}).filter(...)` |
| `WHERE (start_date < @d OR (start_date = @d AND id < @id)) ORDER BY start_date DESC, id DESC LIMIT @l` | `Condition::any().add(lt).add(Condition::all().add(eq).add(lt))` + `order_by_desc` + `limit` |
| `Map(reader)` → `Subscription.Rehydrate(...)` | `.map(Subscription::try_from).transpose()` |

`..Default::default()` trong struct literal ⇔ "các field còn lại lấy mặc định" (với `ActiveModel` là `NotSet`, tức không cập nhật).

Chi tiết riêng của Rust — `trim_scale` ([store.rs:18](../src/modules/subscriptions/store.rs#L18)): cột `price NUMERIC(57,28)` luôn trả 28 chữ số thập phân; với số nguyên lớn, giá trị đó vượt 96-bit của `Decimal`. Hàm PostgreSQL `trim_scale(price)` cắt số 0 thừa trước khi trả về. (Bản C# đọc thẳng bằng `r.GetDecimal(2)`, không có bước này; cả hai bản đều giới hạn `price < 10^28` khi validate để giá trị luôn đọc lại được.)

### 9.8 Transaction ↔ `Db.InTransactionAsync`

```csharp
// CS
await db.InTransactionAsync(async (connection, token) => { ... return true; }, ct);
```
```rust
// RS — cancel
let tx = state.db.begin().await?;
let mut subscription = store::find_for_update(&tx, id).await?.ok_or_else(...)?;
subscription.cancel()?;
store::save_state(&tx, &subscription).await?;
if state.outbox_enabled && invoice_store::has_collected_payment(&tx, id).await? {
    outbox::enqueue(&tx, &SubscriptionCanceled { ... }).await?;
}
tx.commit().await?;
state.subscription_cache.evict_after_commit(id).await;
```

**Rollback ở đâu?** Không thấy dòng rollback nào vì: mọi `?` giữa `begin` và `commit` đều `return` sớm ⇒ biến `tx` ra khỏi scope ⇒ SeaORM **tự rollback khi transaction bị drop mà chưa commit**. ⇔ `await using var transaction` của C# (Dispose mà chưa Commit thì rollback). Cũng áp dụng khi client ngắt kết nối giữa chừng (future bị drop).

Cache được cập nhật **sau commit**, không bao giờ trước — tránh cache trạng thái chưa được ghi.

### 9.9 Hai luồng phức tạp nhất

**Cancel (với outbox):**

```mermaid
sequenceDiagram
    participant C as Client
    participant H as cancel()
    participant DB as PostgreSQL
    participant R as Redis
    C->>H: DELETE /subscriptions/{id}
    H->>DB: BEGIN
    H->>DB: SELECT ... FOR UPDATE (khóa dòng)
    Note over H: subscription.cancel()? — đã hủy ⇒ 400
    H->>DB: UPDATE subscriptions SET status='CANCELED'
    alt Outbox bật và đã có payment thu được
        H->>DB: INSERT outbox_messages (SubscriptionCanceled)
    end
    H->>DB: COMMIT
    H->>R: DEL subs:subscriptions:{id} (task riêng; lỗi ⇒ retry nền)
    H-->>C: 204
```

Khóa `FOR UPDATE` làm các lệnh hủy đồng thời chạy tuần tự: cái đầu thành công, cái sau thấy "already canceled".

**Start renewal (gRPC + outbox, saga):**

```mermaid
sequenceDiagram
    participant C as Client
    participant H as start_renewal()
    participant DB as PostgreSQL
    participant B as Billing (gRPC)
    C->>H: POST /subscriptions/{id}/renewals
    Note over H: outbox tắt ⇒ 503 billing-not-configured
    H->>DB: SELECT (không khóa)
    Note over H: candidate.renew()? — kiểm tra trạng thái trên bản sao
    H->>B: GetRenewalQuote (retry UNAVAILABLE, deadline 2s)
    H->>DB: BEGIN; SELECT ... FOR UPDATE
    H->>DB: UPDATE subscription (kỳ mới)
    H->>DB: INSERT invoice (amount = quote.total)
    H->>DB: INSERT outbox InvoiceIssued (+ traceparent)
    H->>DB: COMMIT
    H-->>C: 202 Accepted, Location: /invoices/{invoiceId}/renewal
```

Gọi Billing **trước** transaction để không giữ khóa dòng trong lúc chờ mạng — giống C#.

### 9.10 `cache.rs` (subscriptions) ↔ `SubscriptionCache.cs`

Cùng ý tưởng cache-aside: key `subscriptions:{id}`, value là JSON của `SubscriptionResponse`, lỗi backend ⇒ log và coi như miss.

Bản Rust **làm thêm** (sau các commit gần đây, C# không có):

1. `put_after_commit` / `evict_after_commit` chạy trong `tokio::spawn` (lý do ở mục 3.9).
2. Nếu ghi/xóa sau commit thất bại, entry trong Redis có thể là **trạng thái cũ**. Khi đó:
   - id được đưa vào `pending: Arc<Mutex<HashSet<Uuid>>>`; `get()` thấy id trong `pending` ⇒ đọc thẳng DB.
   - Một task nền thử **evict** lại với backoff 250ms → nhân đôi → tối đa 5s, cho tới khi thành công hoặc hết TTL (khi đó entry cũ cũng tự hết hạn).
   - Chỉ retry *evict*, không retry *put*: evict trễ chỉ tốn một lần miss; put trễ có thể ghi đè trạng thái mới hơn.
3. `log_failure` hạ log xuống `debug` khi circuit đang mở để không spam.

### 9.11 `cursor.rs` ↔ `SearchCursor.cs`

Cursor = base64url (không padding) của `"yyyy-MM-dd|{uuid}"`, cùng định dạng với bản Java/.NET ⇒ cursor sinh bởi service này dùng được ở service kia. Decode lỗi ở bất kỳ bước nào ⇒ 400 `invalid-cursor`. Chuỗi `.ok().and_then(...)` ≈ LINQ `?.` nối nhau.

Logic phân trang trong `search` ([handlers.rs:238](../src/modules/subscriptions/handlers.rs#L238)) giống hệt C#: lấy `limit + 1` dòng; nếu dư thì cắt và tạo `next_cursor` từ dòng cuối.

---

## 10. Module Invoices và Plans

Cùng bố cục `routes / handlers / model / dto / entity / store`. Chỉ ghi điểm mới.

### 10.1 Invoices

| HTTP | Handler | Ghi chú |
|------|---------|---------|
| `GET /invoices/{id}` | `get_invoice` | |
| `POST /invoices/{id}/pay` | `pay` | `FOR UPDATE`; không phải OPEN ⇒ 409 `invoice-not-payable` |
| `POST /invoices/{id}/settle` | [`settle`](../src/modules/invoices/handlers.rs#L76) | Do Relay gọi trong saga; **idempotent** |
| `POST /invoices/{id}/void` | `void` | Bù trừ (compensation) khi thanh toán thất bại; void lần 2 là no-op |
| `GET /invoices/{id}/renewal` | `renewal_status` | Hỏi Billing qua gRPC |

`Invoice::settle` ([invoices/model.rs:95](../src/modules/invoices/model.rs#L95)): nếu đã PAID **bằng chính payment đó** ⇒ `Ok(())` không làm gì — message bị giao lại nhiều lần vẫn an toàn (at-least-once delivery).

Thứ tự khóa trong `settle`: khóa **subscription trước, invoice sau** — cùng thứ tự với luồng cancel (subscription) ⇒ tránh deadlock, và đảm bảo "capture tới sau khi đã hủy" vẫn phát `SubscriptionCanceled` để hoàn tiền.

`Invoice::issue` làm tròn `amount` bằng `round4` ([money.rs](../src/shared/money.rs)) — làm tròn half-away-from-zero về 4 chữ số giống `NUMERIC(20,4)` của PostgreSQL, để response trả về bằng đúng giá trị được lưu.

Timestamp: DB dùng `timestamp without time zone` chứa giá trị UTC ⇒ entity dùng `DateTime` (naive), model dùng `DateTime<Utc>`; chuyển bằng `naive_utc()` / `and_utc()` ⇔ `Db.ToStoredUtc` / `FromStoredUtc` (đổi `DateTimeKind`).

### 10.2 Plans

- `try_insert` ([plans/store.rs:12](../src/modules/plans/store.rs#L12)) dùng `INSERT … ON CONFLICT (code) DO NOTHING` và kiểm tra số dòng chèn: trùng mã ⇒ 409 `plan-already-exists`. Kiểm tra và chèn là **một câu lệnh nguyên tử**, không có race "SELECT rồi INSERT".
- `PathText(code)` cho path segment kiểu chuỗi.
- `#[serde(default)] pub trial_days: i32` ⇔ `int TrialDays = 0` khi thiếu trong JSON (khác các field `Option` khác).

---

## 11. Infrastructure: DB, cache, gRPC, outbox, migration

### 11.1 [database.rs](../src/infrastructure/database.rs) ↔ `NpgsqlDataSource.Create`

`PgPoolOptions::new().max_connections(..).acquire_timeout(..).connect_lazy_with(options)` rồi bọc bằng `SqlxPostgresConnector::from_sqlx_postgres_pool` thành `DatabaseConnection` của SeaORM. Kích thước pool lấy từ `Maximum Pool Size` trong connection string (mặc định 100, timeout lấy connection 15s — như Npgsql).

### 11.2 [infrastructure/cache.rs](../src/infrastructure/cache.rs) ↔ `IDistributedCache`

`DistributedCache` là enum `Redis | Memory` với ba method `get/set/remove` ⇔ `GetAsync/SetAsync/RemoveAsync`.

**Tương thích dữ liệu Redis với .NET:** bản .NET (`Microsoft.Extensions.Caching.StackExchangeRedis`) lưu mỗi entry thành **hash** `subs:{key}` với các field `absexp` (ticks .NET), `sldexp` (`-1`), `data` (bytes), cộng `PEXPIRE`. Bản Rust ghi **đúng layout đó** ([cache.rs:99](../src/infrastructure/cache.rs#L99)), kể cả quy đổi Unix time sang ticks .NET (`UNIX_EPOCH_TICKS`). Nhờ vậy .NET và Rust chạy song song trong lúc rollout vẫn dùng chung cache.

`redis::pipe().atomic()` ⇔ `MULTI … EXEC` (transaction Redis).

**Circuit breaker** (không có trong bản C#; tương tự Polly `CircuitBreaker`):

```mermaid
stateDiagram-v2
    [*] --> Closed
    Closed --> Closed: lỗi (failures+1 < 3) / thành công (reset 0)
    Closed --> Open: lỗi thứ 3 liên tiếp
    Open --> Open: gọi trong 5s ⇒ fail ngay (CircuitOpen)
    Open --> Probing: hết 5s, cho 1 request thăm dò
    Probing --> Closed: thăm dò thành công
    Probing --> Open: thăm dò thất bại
    Probing --> Probing: thăm dò treo quá timeout ⇒ cho request khác thăm dò
```

Mọi lệnh Redis đi qua `guarded()` ([cache.rs:158](../src/infrastructure/cache.rs#L158)): `admit` → chạy lệnh với `tokio::time::timeout` → báo `succeeded`/`failed`. Lợi ích: khi Redis chết, request không phải mỗi lần chờ hết connect + response timeout; cache bị bỏ qua ngay và đọc DB.

`now: Instant` được **truyền vào** `admit/failed` thay vì gọi `Instant::now()` bên trong ⇒ unit test giả lập thời gian dễ dàng (cùng mục đích với `TimeProvider` bên C#).

### 11.3 [billing.rs](../src/infrastructure/billing.rs) + [build.rs](../build.rs) ↔ `GrpcBillingGateway` + `Grpc.Tools`

- `build.rs` chạy `tonic_prost_build` trên [proto/billing.proto](../proto/billing.proto), sinh client + server. `protoc` được vendor nên không cần cài. [lib.rs:15](../src/lib.rs#L15) dùng `tonic::include_proto!("billing.v1")` để đưa code sinh ra vào module `billing_proto` ⇔ namespace `SubscriptionManagement.Contracts.Grpc`.
- `BillingGateway::new` ⇔ `AddGrpcClient<…>` / `UnconfiguredBillingGateway`.
- `with_retry` ([billing.rs:176](../src/infrastructure/billing.rs#L176)) tái tạo `ServiceConfig.RetryPolicy` của C# bằng tay: tối đa 3 lần, chỉ retry `UNAVAILABLE`, backoff 100ms → ×2 → tối đa 1s có jitter, **tất cả trong deadline tổng 2s**. Mỗi lần gọi đặt `grpc-timeout` bằng thời gian còn lại.
- Map lỗi gRPC → problem: `UNAVAILABLE`/`DEADLINE_EXCEEDED` ⇒ 503; `NOT_FOUND` (GetRenewal) ⇒ 404 `renewal-not-found`; còn lại ⇒ 500. ⇔ các `catch (RpcException ex) when (...)`.
- Trên wire, decimal là chuỗi invariant, ngày `yyyy-MM-dd` ⇔ `ToString(CultureInfo.InvariantCulture)` và `"O"`.
- `telemetry::inject_into(request.metadata_mut())` gắn `traceparent` vào metadata gRPC ⇔ `Grpc.Net.Client` tự propagate `Activity`.

Kiểu generic `with_retry<T, F, Fut>(call: F) where F: FnMut(Duration) -> Fut, Fut: Future<Output = Result<T, Status>>` ⇔ `Func<TimeSpan, Task<T>>`: tham số là một closure trả về future, có thể gọi nhiều lần.

### 11.4 [outbox.rs](../src/infrastructure/outbox.rs) ↔ `Outbox.cs` + `Contracts/Messages.cs`

Transactional outbox: message là một dòng trong `outbox_messages`, ghi **cùng transaction** với thay đổi nghiệp vụ. API không bao giờ nói chuyện với broker; service Relay (.NET) đọc bảng và publish.

```rust
pub async fn enqueue<M: OutboxMessage>(db: &impl ConnectionTrait, message: &M) -> AppResult<()>
```
⇔ `Outbox.EnqueueAsync(connection, OutboxMessageTypes.X, JsonSerializer.Serialize(msg, ctx.X), ct)`. Generic `M: OutboxMessage` gom cả tên type (`M::TYPE`) lẫn serialize vào một lời gọi, không truyền chuỗi type rời rạc.

`traceparent` lấy từ `telemetry::current_traceparent()` ⇔ `Activity.Current.Id` (định dạng W3C) để Relay nối tiếp trace.

Payload là JSON camelCase giống hệt record C# (`InvoiceIssued`, `SubscriptionCanceled`) — được khóa bằng unit test `payloads_use_the_contract_names`.

### 11.5 Migration: [migrations.rs](../src/infrastructure/migrations.rs) + [bin/migrator.rs](../src/bin/migrator.rs) ↔ `SubscriptionManagement.Migrator`

- Script `migrations/V{n}__{mô_tả}.sql` được **nhúng vào binary** bằng `include_str!` (danh sách `FILES`); một test đảm bảo không quên file nào.
- Journal `schema_migrations(version, description, checksum SHA-256, applied_at)` **giống hệt** bản .NET ⇒ DB đã migrate bởi tool này thì tool kia coi là cập nhật.
- `pg_advisory_lock` ⇒ nhiều migrator chạy đồng thời sẽ xếp hàng.
- Mỗi script + dòng journal commit trong **một transaction**.
- Checksum của migration đã áp dụng bị đổi ⇒ lỗi cứng (`MigrationError::Modified`).
- Exit code: 0 OK, 1 lỗi, 2 thiếu connection string.

Ở đây dùng `sqlx` trực tiếp (không qua SeaORM) vì chỉ chạy SQL thô.

---

## 12. Cross-cutting: telemetry, health, OpenAPI, auth

### 12.1 [telemetry.rs](../src/telemetry.rs) ↔ `AddServiceDefaults` + `AddJsonConsole`

| C# | Rust |
|----|------|
| `ILogger.LogInformation("Applied {Version}", v)` | `tracing::info!(version = v, "Applied migration")` |
| Message template `{Field}` | field có tên: `error = %e` (`%` = dùng `Display`), `x = ?v` (`?` = dùng `Debug`) |
| `Activity` / `ActivitySource.StartActivity` | `tracing::Span` / `info_span!` |
| `Activity.SetTag("invoice.id", id)` | `Span::current().record("invoice.id", …)` (field phải được khai báo trước là `Empty` khi tạo span — xem correlation.rs) |
| `logger.BeginScope(...)` | field của span cha, `with_current_span(true)` đưa vào mỗi dòng log JSON |
| Log level từ `Logging:LogLevel:Default` | `log_filter` đọc `RUST_LOG`, rồi `Logging__LogLevel__Default` (đổi tên level .NET), mặc định `info`; thư viện ồn ào giữ ở `warn` |
| OTLP exporter khi có `OTEL_EXPORTER_OTLP_ENDPOINT` | y hệt, `tracer_provider` |

Kiến trúc: `tracing_subscriber::registry()` + 2 layer — một layer ghi log JSON ra stdout, một layer (`tracing_opentelemetry`) chuyển span sang OpenTelemetry. ⇔ logging provider + OpenTelemetry tracing provider đăng ký trong host.

### 12.2 [health.rs](../src/health.rs) ↔ `HealthEndpoints.cs`

| Route | Kiểm tra | C# |
|-------|----------|----|
| `/health/live` | luôn UP | `Predicate = _ => false` |
| `/health/ready` | DB `ping()` | tag `ready` (chỉ `DatabaseHealthCheck`) |
| `/health` | DB + cache song song (`tokio::join!`) | tất cả check |

Body `{"status":"UP"|"DOWN"}`, 200 hoặc 503. `probe()` là chế độ `healthcheck` cho `HEALTHCHECK` của Docker (image distroless không có curl) ⇔ `HealthProbe.RunAsync`.

### 12.3 [openapi.rs](../src/openapi.rs) ↔ `AddOpenApi` + `MapScalarApiReference`

- Mỗi handler có `#[utoipa::path(...)]`; `#[derive(OpenApi)] #[openapi(paths(...))] struct ApiDoc` gom lại. DTO có `#[derive(ToSchema)]`.
- Khác C#: ASP.NET Core suy ra OpenAPI từ endpoint metadata tự động; utoipa cần **khai báo tường minh** và phải liệt kê handler trong `paths(...)` — quên là thiếu trong tài liệu.
- Chỉ map khi `OpenApi__Enabled=true`; khi bật auth, hai route này được cho anonymous.

### 12.4 [auth.rs](../src/middleware/auth.rs) ↔ `AccessTokenAuth.cs` (JwtBearer)

ASP.NET Core có sẵn JwtBearer handler; Rust phải tự làm phần handler đó với `jsonwebtoken` + `reqwest`:

1. **Anonymous**: `/health*`, và `/openapi/v1.json`, `/scalar*` nếu docs bật ⇔ `.AllowAnonymous()`.
2. Lấy `Authorization: Bearer <token>`; thiếu ⇒ 401 với `WWW-Authenticate: Bearer`.
3. Chỉ nhận thuật toán bất đối xứng (RS*, PS*, ES*, EdDSA) — chặn tấn công đổi `alg`.
4. **Metadata**: tải `{authority}/.well-known/openid-configuration` → `jwks_uri` → bộ key. Cache trong `tokio::sync::Mutex<Cached>`; làm mới mỗi 24h, hoặc khi token có `kid` lạ (tối đa mỗi 30s); provider tạm chết thì dùng key cũ ⇔ `ConfigurationManager` của JwtBearer.
5. Validate `iss`, `aud` (bắt buộc), `exp`, `nbf`, leeway 300s (= clock skew mặc định của ASP.NET Core).
6. **Authorization**: request không phải "đọc" ⇒ cần role `admin` trong claim `roles` (chuỗi hoặc mảng — xem `enum Roles` với `#[serde(untagged)]`). "Đọc" = GET/HEAD/OPTIONS **và** `POST /subscriptions/search` ⇔ metadata `AsReadOnlyRequest()` bên C#. Thiếu role ⇒ 403.
7. Không tải được metadata ⇒ 500 (không thể phán quyết), log `error`.

`Authenticator` được truyền vào middleware qua `from_fn_with_state(Arc<Authenticator>, …)` — middleware cũng có thể nhận `State` giống handler.

---

## 13. Testing

### 13.1 Unit test ngay trong file

```rust
#[cfg(test)]
mod tests {
    use super::*;          // thấy cả hàm private

    #[test]
    fn lifecycle_transitions_follow_the_state_machine() { ... }

    #[tokio::test]         // ⇔ async Task test
    async fn unavailable_is_retried_up_to_three_attempts() { ... }

    #[test]
    #[should_panic(expected = "collides")]   // ⇔ Assert.Throws<...>
    fn extensions_cannot_redefine_standard_members() { ... }
}
```

`#[tokio::test(start_paused = true)]` ([billing.rs:258](../src/infrastructure/billing.rs#L258)) chạy với **đồng hồ ảo**: `sleep`/`timeout` tự tua nhanh ⇔ `FakeTimeProvider`.

### 13.2 Integration test: [tests/api/](../tests/api) ↔ `WebApplicationFactory` + Testcontainers

[tests/api/support.rs](../tests/api/support.rs):

- Một PostgreSQL 17 + một Redis 7 thật (Testcontainers) cho cả lần chạy, schema tạo bằng **migrator thật**.
- `TestApp::with(Options)` dựng `Settings` từ `Env` giả, gọi đúng `app::build_state` + `app::router` như production ⇔ `WebApplicationFactory<Program>` với override configuration.
- Gửi request in-process bằng `router.oneshot(request)` (tower `ServiceExt`) ⇔ `factory.CreateClient()` — không mở cổng mạng.
- `FakeBilling`: một **gRPC server thật** dùng phần server sinh từ proto, để test retry/lỗi Billing.
- `SERIAL` mutex: các test chạy tuần tự vì dùng chung DB.
- `InMemorySpanExporter` để assert span/trace.

File test chia theo chủ đề: `subscriptions.rs`, `lifecycle.rs`, `search.rs`, `invoices.rs`, `renewals.rs`, `billing.rs`, `plans.rs`, `auth.rs`, `platform.rs`.

### 13.3 Lệnh

```sh
cargo test --lib                     # chỉ unit test (không cần Docker)
cargo test --test api                # integration test (cần Docker)
cargo test cancel                    # lọc theo tên test chứa "cancel"
cargo test -- --nocapture            # in stdout của test
cargo clippy --all-targets           # analyzer
cargo fmt                            # format
```

---

## 14. Build, chạy, đóng gói

```sh
docker compose up -d postgres redis   # hạ tầng
cp .env.example .env                  # cấu hình local (dotenvy đọc lúc khởi động)
cargo run --bin migrator              # ⇔ dotnet run --project SubscriptionManagement.Migrator
cargo run                             # ⇔ dotnet run (default-run = subscription-api)
cargo build --release                 # ⇔ dotnet publish -c Release -p:PublishAot=true
```

[Dockerfile](../Dockerfile): stage `build` dùng `rust:1-bookworm` build cả hai binary một lần (cache registry + target), stage runtime dùng `distroless/cc-debian12:nonroot` (không shell, không package manager). `HEALTHCHECK` gọi chính binary với tham số `healthcheck`. ⇔ image `runtime-deps` + Native AOT bên .NET.

---

## 15. Cheat sheet cú pháp C# → Rust

| C# | Rust |
|----|------|
| `var x = 1;` | `let x = 1;` (bất biến mặc định) |
| `int x = 1; x++;` | `let mut x = 1; x += 1;` |
| `const int Max = 100;` | `const MAX: i32 = 100;` |
| `string? s` | `Option<String>` |
| `s ?? "d"` | `s.unwrap_or("d")` / `s.unwrap_or_default()` |
| `x?.Foo()` | `x.map(\|v\| v.foo())` / `x.as_ref().map(...)` |
| `throw new E()` | `return Err(e.into());` |
| `await F();` (có thể throw) | `f().await?;` |
| `try { } catch (E e) when (...) { }` | `match r { Err(e) if ... => ..., Ok(v) => ... }` / `map_err` |
| `$"Hi {name}"` | `format!("Hi {name}")` |
| `list.Where(p).Select(f).ToList()` | `iter().filter(p).map(f).collect::<Vec<_>>()` |
| `list.Any(p)` | `iter().any(p)` |
| `list.FirstOrDefault(p)` | `iter().find(p)` (trả `Option`) |
| `Dictionary<K,V>` | `HashMap<K,V>` (không giữ thứ tự) / `BTreeMap` (sắp theo key) |
| `List<T>` | `Vec<T>` |
| `T[]` / `ReadOnlySpan<T>` | `[T; N]` / `&[T]` |
| `x is A or B` | `matches!(x, A \| B)` |
| `switch` expression | `match` |
| `using var r = ...;` | biến bình thường; `Drop` tự chạy cuối scope |
| `lock (o) { ... }` | `let g = m.lock().unwrap(); ...` (mở khóa khi `g` ra scope) |
| `Task.WhenAll(a, b)` | `tokio::join!(a, b)` |
| `Task.Run(...)` | `tokio::spawn(async move { ... })` |
| `static readonly Lazy<T>` | `static X: LazyLock<T>` |
| `[JsonPropertyName("type")]` | `#[serde(rename = "type")]` |
| `record Foo(int A)` | `#[derive(Debug, Clone, PartialEq)] struct Foo { a: i32 }` |
| `interface I { }` + `class C : I` | `trait I { }` + `impl I for C { }` |
| `void M<T>(T x) where T : I` | `fn m<T: I>(x: T)` hoặc `fn m(x: impl I)` |
| `object` / `Exception` | `Box<dyn Any>` / `Box<dyn Error>` |
| `#region tests` / test project | `#[cfg(test)] mod tests` |
| `Debug.Assert` | `debug_assert!` |

---

## 16. Bẫy thường gặp với dev C#

1. **Thứ tự `.layer()` ngược với `app.Use...()`** — layer thêm cuối cùng chạy đầu tiên (mục 6.1).
2. **Future lười** — gọi `store::insert(...)` mà quên `.await` thì *không có gì chạy* (compiler sẽ cảnh báo `unused_must_use`).
3. **Không có CancellationToken** — hủy = drop. Việc nào *phải* chạy xong dù client bỏ đi thì `tokio::spawn` (mục 3.9).
4. **`?` cần `From`** — muốn dùng `?` với một kiểu lỗi mới trong hàm trả `AppResult`, phải có `impl From<LoiMoi> for AppError` (hoặc `map_err`).
5. **`unwrap()`/`expect()` = panic** — chỉ dùng khi chắc chắn không sai (bất biến đã kiểm tra). Lỗi có thể xảy ra phải trả `Result`.
6. **Không giữ `std::sync::MutexGuard` qua `.await`** — có thể chặn thread của runtime/deadlock; dùng `tokio::sync::Mutex` nếu buộc phải giữ.
7. **`HashMap` không giữ thứ tự** — nếu thứ tự output quan trọng (lỗi validation, JSON), dùng `Vec<(K, V)>` hoặc `BTreeMap`.
8. **`String` vs `&str`** — hàm nhận `&str` thì truyền `&s` hoặc `s.as_str()`; cần sở hữu thì `.to_owned()` / `.to_string()`.
9. **Clone không phải lúc nào cũng đắt** — clone `Arc`, `DatabaseConnection`, tonic client chỉ tăng refcount.
10. **Encapsulation theo module** — field `pub` là ai cũng sửa được; private là private *trong module*, không phải trong type.
11. **Quên đăng ký** — module mới phải `pub mod` trong `mod.rs`; route mới phải `merge` trong `app.rs`; handler mới phải thêm vào `paths(...)` trong `openapi.rs`; migration mới phải thêm vào `FILES`.

---

## 17. Bài tập tự luyện

Mỗi bài chạm đúng một khái niệm; làm xong chạy `cargo test`.

1. **Đọc luồng**: đặt breakpoint (VS Code + CodeLLDB / RustRover) ở `handlers::cancel`, gọi `DELETE /subscriptions/{id}` hai lần; quan sát nhánh `already_canceled`.
2. **Thêm field DTO**: thêm `statusLabel` vào `SubscriptionResponse` giống `InvoiceResponse`. Test `response_has_exactly_the_six_contract_fields` sẽ đỏ — đó là hợp đồng; tìm hiểu vì sao không nên đổi (cache, client .NET).
3. **Thêm endpoint đọc**: `GET /plans/{code}/exists` trả `{"exists": bool}` — đụng tới `routes.rs`, `handlers.rs`, `store.rs`, `openapi.rs`.
4. **Thêm luật validation**: `serviceName` không được chứa ký tự điều khiển; viết unit test trong `dto.rs`.
5. **Viết lại một hàm store bằng SQL thô** với `sqlx::query` để so sánh với SeaORM và với `SubscriptionStore.cs`.
6. **Circuit breaker**: đổi `FAILURE_THRESHOLD` thành 5 rồi sửa test cho đúng; đọc lại `admit/failed` để hiểu từng nhánh `match`.
7. **Lỗi mới**: thêm biến thể `AppError::Conflict` và xem compiler bắt bạn xử lý nó ở `into_problem` (exhaustive match).
