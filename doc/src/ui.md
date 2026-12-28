# 声明式 UI

人类活动（IRQ 步骤）除了 `assign` 之外还可以声明 `ui`：把“这个活动要展示什么表单、
按钮和提示”放进模型。引擎本身**不包含渲染器**；内核只负责鉴权、读取活动的原始 UI
声明并路由到 `uses` 包对应的 UI Provider，由插件把声明转成协议消息流发给客户端。
随仓库提供的方言是 `acts.ui.a2ui`（A2UI v1.0，`acts-plugin-ui`）。

```text
流程模型 Step.ui ──► 客户端 ui:fetch ──► 内核鉴权/路由 ──► UiProvider (acts.ui.a2ui)
                                                           │
                     type: "ui" 消息流 (createSurface →     │
                     updateComponents → updateDataModel) ◄──┘
                                                           │
渲染器 action ──► act:complete / act:submit / … ──► 写回流程变量
```

## 启用插件

`acts-plugin-ui` 依赖 `acts` 的 `ui` feature（无需手动再开）。把它注册到引擎：

```rust
use acts::{ActPlugin, Engine};
use acts_plugin_ui::UiPlugin;

#[tokio::main]
async fn main() -> acts::Result<()> {
    let engine = Engine::builder()
        .add_plugin(&UiPlugin::new())
        .start()
        .await?;
    Ok(())
}
```

直接使用 `acts` 内核而不加载插件时，需要显式启用 `ui` feature；未启用时所有 `ui:*`
动作都会返回明确的“not built with the ui feature”错误。

`UiPlugin` 在 `prepare` 中：

- 注册提供者 `acts.ui.a2ui` 和同名包（`uses: acts.ui.a2ui` 既是包 id，也是
  provider 路由名）；
- 维护 `ui_datas` 中的存储声明（`ui:publish`/`ui:get`/`ui:rm`）；
- 订阅步骤终态消息，在活动结束时发送 `deleteSurface`（`state: completed`）关闭
  表面。

需要允许数据源访问本地地址或限制主机时，用 `UiPlugin::with_config`：

```rust
use acts_plugin_ui::{UiConfig, UiPlugin};

// 仅用于本地演示：允许访问回环/内网地址和指定主机
let config = UiConfig {
    allowed_hosts: vec!["127.0.0.1".to_string()],
    allow_private_addresses: true,
    ..UiConfig::default()
};
let plugin = UiPlugin::with_config(config);
```

默认 `UiConfig` 拒绝私有地址和回环地址、不跟随重定向、数据源超时 5 秒、响应体上限
1 MiB。`UiConfig::dev()` 是允许私有地址的演示预设，不要在生产环境使用。

## 模型声明

在步骤上写 `uses: acts.ui.a2ui` 和 `ui`：

```yml
id: expense
name: 报销审批
rn: orders:expense
exposes:
  - { name: decision }
  - { name: amount, type: number }
  - { name: remark }
steps:
  - id: submit
    uses: acts.ui.a2ui
    assign:
      owner: alice
    ui:
      sendDataModel: true
      dataModel:
        amount: 0
        remark: ""
      components:
        - { id: root, component: Column, children: [title, amount_field, remark_field, submit_button] }
        - { id: title, component: Text, text: "报销申请" }
        - id: amount_field
          component: TextField
          label: 金额
          variant: number
          value: { "@path": "/amount" }
        - id: remark_field
          component: TextField
          label: 说明
          variant: longText
          value: { "@path": "/remark" }
        - id: submit_button
          component: Button
          variant: primary
          child: submit_label
          action:
            event:
              name: submit
              context:
                decision: submit
                amount: { "@path": "/amount" }
                remark: { "@path": "/remark" }
        - { id: submit_label, component: Text, text: "提交" }
```

`ui` 的值是 provider 原生 JSON，支持两种互斥的形态：

- **简单形态**：`components`（A2UI flat adjacency list，必须恰好有一个
  `id: "root"`）、可选的 `catalogId`、`sendDataModel`、`theme`、`dataModel`、
  `dataSource`；
- **透传形态**：`envelopes`，作者直接写 A2UI v1.0 envelope 数组，支持
  `{{surface}}`/`{{pid}}`/`{{tid}}` 占位符。

### dataModel 与模板

- `dataModel` 中字符串里的 `${{ … }}` 在 **`ui:fetch` 时**按活动作用域求值（普通
  变量名、`$assign.*`、`$parent`/`$root` 等）；整个字符串是一个模板时保持表达式
  的值类型（数字、布尔、对象），嵌入字符串时按字符串拼接。
- `components`、`theme` 和 `catalogId` **不参与**模板求值。
- 模板无法求值时 `ui:fetch` 返回 `400`，活动保持等待，不会产生半渲染的表面。
- 组件通过 `{ "@path": "/amount" }` 绑定 dataModel，不要把流程数据直接写进组件
  属性里；交互组件通过 `action.event.context` 把提交值绑定回 dataModel 或字面量。

### dataSource

`dataSource` 声明由**引擎侧**抓取的命名 JSON 数据源：

```yml
ui:
  dataModel:
    user: "${{ actor }}"
  dataSource:
    profile:
      url: "https://hr.example.com/api/profile?user=${{ actor }}"
      method: GET
      headers: { X-Tenant: "acme" }
      timeoutMs: 5000
      maxBytes: 1048576
      path: "/profile"          # 结果按 JSON Pointer 原样写入，缺省 "/<name>"
      lazy: false
    children:
      url: "https://hr.example.com/api/org/children?parent=${{ args.parentId }}"
      lazy: true                # 只由组件 {"@call": "ds:children"} 触发
  components:
    - { id: root, component: Text, text: { "@path": "/profile/name" } }
```

- 非 lazy 源在 `ui:fetch` 的渲染流程里抓取并合并进 dataModel；lazy 源在渲染器的
  `{"@call": "ds:<name>"}` 映射到 `ui:data` 时按需抓取，`args` 进入 `${{ args.* }}`
  作用域。
- 抓取遵守 `UiConfig` 的出站约束：主机白名单、默认拒绝私有地址、重定向默认关闭、
  超时和响应体上限、只接受 JSON 响应；响应原样写入 `path`，不扁平化或裁剪。
- 数据源失败：静态源使整个 `ui:fetch` 失败（400）；lazy 源使 `ui:data` 失败。

### 决策动作映射

`action.event.context` 决定客户端提交的字段。A2UI 渲染器发出的 `action` 由客户端
翻译成现有的 `act:*` / `ui:*` 动作：

| `action.name` | 客户端映射 | 含义 |
| ------------- | ---------- | ---- |
| 模型自定义（如 `submit`/`approve`/`reject`） | `act:complete { pid, tid, outputs: context (+ dataModel?) }` | 默认决策；`sendDataModel: true` 时 dataModel 放入 `outputs.dataModel` |
| `refresh` | `ui:fetch { pid, tid }` | 重新渲染表面（幂等） |
| `back` / `abort` / `cancel` / `error` | `act:back` / `act:abort` / `act:cancel` / `act:error` | 流程控制 |
| 其他 | 客户端本地处理 | 不进入引擎 |

`ui:fetch` 之前，内核会向 provider 请求由布局推导的决策 JSON Schema，并校验
`act:complete`/`act:submit` 的载荷；不满足时返回 `400` 且活动继续等待。按钮的
`context` 绑定决定哪些 key 必须存在及其字面量/类型（`ChoicePicker` 的值作为枚举、
`TextField` 的 `number` 作为数字等）。

## 存储并复用 UI 声明

声明既可以内联在 `Step.ui`，也可以先通过 `ui:publish` 存到引擎的 `ui_datas`
集合，再在步骤 `params` 里按 id 引用：

```rust
use acts_channel::{ActsChannel, Vars};
use serde_json::json;

let mut client = ActsChannel::connect_with_password(&url, &user, &password).await?;

let declaration = json!({
    "dataModel": { "remark": "" },
    "components": [
        { "id": "root", "component": "Column", "children": ["remark", "ok"] },
        { "id": "remark", "component": "TextField", "value": { "@path": "/remark" } },
        { "id": "ok", "component": "Button", "action": { "event": {
            "name": "approve",
            "context": { "decision": "approve", "remark": { "@path": "/remark" } }
        }}}
    ]
});
client.send::<serde_json::Value>("ui:publish", Vars::new()
    .with("id", "expense-form")
    .with("provider", "acts.ui.a2ui")
    .with("name", "报销表单")
    .with("desc", "报销申请表单")
    .with("rn", "orders:expense")       // 可选：模型资源范围
    .with("declaration", declaration)
).await?;
```

```yml
- id: approve
  uses: acts.ui.a2ui
  params:
    data: expense-form                 # 显式 data 优先于内联 ui
  assign:
    owner: "${{ approver }}"
```

动作：

| 动作 / HTTP 路由 | 授权类别 | 载荷 | 说明 |
| ---------------- | -------- | ---- | ---- |
| `ui:fetch` / `POST /api/ui/fetch` | 显式授权或活动 owner/有效代办人 | `{ pid, tid }` | 渲染并发送 envelope 流；回复 `{ provider, surfaceId, envelopes }` 元数据 |
| `ui:data` / `POST /api/ui/data` | 同上 | `{ pid, tid, source, args? }` | lazy 数据源请求；回复 `{ value }` |
| `ui:publish` / `POST /api/ui/publish` | `deploy` | `{ id, provider, declaration, name?, desc?, rn? }` | 新增或替换一条声明；`provider` 必须与 provider 名一致（a2ui 为 `acts.ui.a2ui`） |
| `ui:get` / `POST /api/ui/get` | `read` | `{ id }` | 读回 `{ id, name, desc, provider, rn, declaration }` |
| `ui:rm` / `POST /api/ui/rm` | `deploy` | `{ id }` | 删除声明 |

存储声明的 `rn` 是模型资源范围：调用者发布/替换/删除时自己的资源策略必须覆盖它；
`ui:fetch` 时声明的 `rn` 必须覆盖本次运行模型的 `rn`（无 `rn` 的声明可被任何运行
引用，但无 `rn` 的运行只能引用无限制的声明）。

## 客户端流程

1. **订阅消息**：`OnMessage` 需要 `msg:sub` 权限。订阅消息 `type: "ui"`（可同时订阅
   `step` 以发现活动进入等待状态）。

```rust
use acts_channel::{ActsChannel, ActsOptions, Vars};
use serde_json::Value;

let mut client = ActsChannel::connect_with_password(&url, &user, &password).await?;
let options = ActsOptions {
    r#type: Some("*".to_string()), // 同时接收 step / ui 消息
    ..ActsOptions::default()
};
let _sub = client.subscribe(
    "my-ui-client",
    |message| {
        if message.r#type == "step" && message.state == "interrupted" {
            // 活动已进入等待决策：调用 ui:fetch 获取声明对应的 envelope 流
        }
        if message.r#type == "ui" {
            let envelope: Value = message.inputs.get("ui").unwrap();
            let provider: String = message.inputs.get("provider").unwrap();
            let surface: String = message.inputs.get("surfaceId").unwrap();
            // 把 envelope 交给 A2UI 渲染器；state == "completed" 是 deleteSurface
            let _ = (envelope, provider, surface);
        }
    },
    |error| eprintln!("subscription error: {error}"),
    &options,
).await?;
```

2. **请求渲染**：活动公告 `step` 的 `Created`（或无 `owner` 的等待状态）后，调用
   `ui:fetch { pid, tid }`：

```rust
let reply: Value = client
    .send("ui:fetch", Vars::new().with("pid", &pid).with("tid", &tid))
    .await?
    .data
    .unwrap();
// reply = { "provider": "acts.ui.a2ui", "surfaceId": "p1/t1", "envelopes": 3 }
```

`ui:fetch` 的回复只包含元数据；真正的 envelope 通过 `type: "ui"` 消息按顺序发送，
每条消息的 `inputs` 包含：

- `inputs.ui`：一条 A2UI v1.0 envelope（`createSurface`、`updateComponents`、
  `updateDataModel` 或 `deleteSurface`）；
- `inputs.provider`：`"acts.ui.a2ui"`；
- `inputs.surfaceId`：`"{pid}/{tid}"`；
- `inputs.options`：`{ pid, tid }`，可用于 `ChannelOptions` 的 glob 过滤。

3. **提交决策**：渲染器把 action 转成 `act:complete`（携带 `pid`、`tid` 和
   `outputs`）。例如：

```rust
let outputs = Vars::new()
    .with("decision", "approve")
    .with("remark", "looks good");
client.complete(&pid, &tid, outputs).await?;
```

4. **刷新与关闭**：流程变量或转办/代办变化后，重新调用 `ui:fetch` 即可刷新（幂等）；
   活动终态时插件自动发送 `deleteSurface`（`state: "completed"`），客户端应移除对应
   surface。

## 权限与安全

- `ui:fetch`/`ui:data` 的授权：对动作有显式授权，或是该活动的 `owner`/有效
  `delegatee`；`ui:fetch` 返回 `403` 表示两者都不是，`404` 表示任务/声明/provider
  不存在，`409` 表示活动已经结束，`400` 表示声明或数据源失败。
- `type: "ui"` 消息不进入 ack/重投递系统，是瞬态渲染载荷；投递仍按运行模型的 `rn`
  和活动人员做资源门控，没有相应权限的订阅者收不到 envelope。
- 模板只读活动作用域，不能执行 I/O；网络访问只发生在引擎侧 `dataSource` 抓取，
  并受 `UiConfig` 约束。
- 决策载荷在写入持久状态前按 provider 推导的 Schema 校验；客户端校验只是 UX，
  服务端校验才是保证。

## 完整示例

- `examples/plugins/a2ui`：单进程终端渲染器，展示 `ui:fetch` → envelope 流 → 决策
  的完整流程；
- `examples/plugins/a2ui-web`：浏览器端通过 SSE 接收 envelope，展示 dataSource
  静态/懒加载、模型向导和审批；包含 `model.yml` 与 `model-wizard.yml` 可运行模型。
