# 业务授权上下文（scope/context）与安全变量（snap）设计

- 状态：定稿（重构后的设计）
- 日期：2026-12-01
- 范围：`crates/acts`（acl、snapshot、env、scheduler/shell）、
  `crates/acts-channel`、`crates/acts-cli`、`plugins/*`、`examples/`

## 1. 目标

业务系统有自己的登录与授权。业务请求转成 acts 用户时，把业务凭据放进该 acts
用户的 `context`（`provider`、`token` 以及 tenant/unit 等）。流程表达式读取
`$profile`、`$securets` 这类安全变量时：

1. 引擎不把变量内容写入 store 或流程聚合；值只存在进程内的 snap 缓存里
   （按 run + provider + 变量名，随注册的 fetch timeout 过期，因此 effect 的
   resolve/run 两次 prepare 不会重复拉取）；
2. snap 缓存未命中时，按用户 context 的 `provider` 查 `snap` 注册表，命中则向
   provider 发 `type: "req"` 消息，携带 `{ name, scope, provider, token }`；
3. provider 校验用户安全（provider/token）后用 `snap:reply` 回答，值进入
   snap 缓存的当前 effect 条目，表达式从缓存读取；
4. task data 与 owner context 都不是安全变量来源；
5. 注册、更新、删除 provider 分别走 `snap:add`、`snap:rm`，注册项持久化在
   `snap` 集合。

## 2. 数据模型

```rust
/// 持久化在 `snap` 集合中的一条 provider 注册（集合名固定为 `snap`）。
pub struct SnapProvider {
    pub id: String,          // 行 id = provider
    pub provider: String,    // tenant_id / unit_id / 任意稳定业务键
    pub vars: Vec<String>,   // provider 负责回答的变量名
    pub timeout_ms: u64,     // 单次拉取上界，使用时钳位 [100, 30000]
    pub on_missing: MissingParamAction, // skip | error
    pub secret: String,      // sha256(provider \0 secret)，永不含明文
}
```

- 注册只包含 provider 身份、变量名列表、超时、缺失策略和 secret 哈希；**没有值**。
- 新的 `snap:add` 保存 hash；已存在的 provider 必须用同一个 secret 才能更新，
  否则 `ActError::Denied`。
- `snap:rm` 同样校验 secret；未知 provider 是 `ActError::NotFound`。
- `snap:ls` 返回注册项（provider、vars、timeout_ms、on_missing），从不返回 hash。
- 引擎启动时 `load_snap_vars` 把 `snap` 集合重放进内存注册表。

`ScopePolicy.context` 是用户 context 的封存副本（随 `#owner` 进入流程、子流程继承）。
安全变量路径只读取其中三个概念：

- `provider`：注册表键；
- `token`：业务凭据，原样传给 provider；
- 其余键（`tenant`/`unit`/...）：组成请求的 `scope` 对象。

## 3. 解析位置：`env/resolve`

旧的 `shell/context::resolve_sealed` 在每个 effect prepare 里无条件扫描全部
snapshot 目标。新设计中 `Context::prepare` 只调用
`Environment::resolve(ctx)`：

1. 从 owner context 取 `provider`；没有则什么都不做；
2. 在 `SnapRegistry` 里查该 provider；没有注册或变量不在 `vars` 里则跳过；
3. 只处理本 act 声明里真正引用了的变量（`$profile` 的标识符边界检查），
   避免为未读变量拉取；
4. 每个变量：先看 snap 缓存；未命中则直接发 provider 请求，任务数据与 owner
   context 不作为安全变量来源；
5. 单飞（同 `(provider, name, scope)` 只外呼一次）发 `req`，等待
   `timeout_ms`；`snap:reply` 的数据进入该 run 的 snap 缓存；
6. 超时按 `on_missing`：`skip` 跳过，`error` 让本次 effect 失败。

求值本身仍然同步、无 I/O；异步只发生在 prepare 的拉取段。

```mermaid
sequenceDiagram
    participant B as 业务系统（acts 用户 context）
    participant E as 引擎
    participant P as Provider（snap 注册方）

    B->>E: 启动流程（context: provider/token/tenant/unit）
    E->>E: prepare → env::resolve
    alt snap 缓存已有 $profile
        E->>E: 直接读取
    else 已注册
        E->>P: type=req, inputs.params={name,scope,provider,token}
        P->>P: 校验 provider/token
        P->>E: snap:reply {req_id,data}
        E->>E: 放进 snap 缓存（不落盘）
    else 未注册或超时
        E->>E: on_missing（skip/error）
    end
```

## 4. req 门禁

`req` 消息的 `uses` 是 provider 身份。引擎的 req 门禁只在下面两种情况下投递：

- 订阅者不受限（禁用 ACL 或 `allow = ["*"]`）；
- 订阅者 `context.provider` 与 `uses` 相同。

因此请求中的 `token` 不会落到无关订阅者。provider 自己仍要校验 token——
引擎只负责把请求交给正确的 provider 通道。

`snap:reply` 也按订阅者 context 的 `provider` 校验：与等待中的请求 provider 不一致
则回答 `false`，不唤醒任何等待者。值不会写回任何存储。

## 5. 动作与权限

| action | catalog | 说明 |
| --- | --- | --- |
| `snap:add` | `deploy` | 注册或更新 provider |
| `snap:rm` | `deploy` | 删除 provider（校验 secret） |
| `snap:ls` | `read` | 列出注册项 |
| `snap:reply` | `write` | 回答一次拉取（等待者存在才生效） |

删除的旧动作：`snap:upsert`、`snap:remove`、`snap:get`、`snap:publish`。不再有推模式
或目标自动注册。

## 6. 兼容与迁移

- `Engine::snapshot()` / `SnapshotManager` / `SnapshotOptions` / `SnapshotEntry` /
  `MAX_TTL_SECS` 删除；嵌入式调用者改用 `Engine::register_snap(SnapProviderSpec)` 与
  `Engine::remove_snap(provider, secret)`。
- `snap` 变量不再有持久化缓存路径；值只在进程内 snap 缓存中按注册的 fetch
  timeout 保留，因此 snapshot TTL 清理定时器与 `snapshot_interval_secs` 配置一并删除。
- `pack:publish` 的 `options.var` 元数据不再注册变量；发布包与安全变量注册解耦。
- ACL 用户的 `snapshot` scope 表已删除；是否有权读取由 provider 注册和
  业务 token 决定。
