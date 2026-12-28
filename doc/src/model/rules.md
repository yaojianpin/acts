# 步骤规则（rules）

`rules` 是声明在**步骤**上的输入校验与启动期短路规则。它回答的是“这个活动一启动
就该失败、跳过，还是直接替客户端做决定”：规则在活动启动时、公告 `Created` 之前
按声明顺序求值，**第一条命中的规则**执行它的 `action`，后面的规则不再评估。

```yml
id: expense-approval
steps:
  - id: review
    uses: acts.core.irq
    vars:
      - { name: amount, value: 0 }
    params:
      key: review
    rules:
      - if: "amount <= 0"                    # 命中：活动失败（默认 action: error）
        message: amount must be positive
      - if: "$parent.approver == $root.director"  # 命中：跳过重复的连岗审批
        action: skip
        message: the director post is the same person as the manager
      - if: "$root.amount <= $root.limit"    # 命中：自动提交
        action: submit
        message: within the auto-approval limit
        params:
          auto_approved: true
```

规则是模型的一部分：随 `model:deploy` 持久化，重启/重放时重新评估；它不引入新的
状态机，也不替代 `if`（步骤守卫）、`catches`（异常处理）或 `join`（会签）。

## 声明结构

```rust
pub struct ValidationRule {
    /// 条件表达式（必填）
    pub r#if: String,
    /// 失败消息 / 跳过原因 / 决策消息（可选）
    pub message: Option<String>,
    /// 命中时执行的动作，默认 `error`
    pub action: EventAction,
    /// 动作的输入或失败/跳过的原因（可选，字面量）
    pub params: Option<Vars>,
}
```

`rules` 的每一项有两种写法：

- **裸字符串**：`"amount > 0"`，等价于 `{ if: "amount > 0", action: error }`。
- **对象**：`{ if, message?, action?, params? }`；`if` 必填且不能为空白，
  未知字段在反序列化时拒绝。

| 字段 | 必填 | 说明 |
| ---- | ---- | ---- |
| `if` | 是 | 条件表达式，语法与分支守卫 `if` 相同；不写 `${{ }}`，直接写变量名和运算符，如 `amount > 0`、`$root.amount <= $root.limit` |
| `message` | 否 | `error` 的失败消息（缺省为 `validation failed: <if>`）；`skip` 的跳过原因；决策动作会把它作为 `message` 输入写入终态记录 |
| `action` | 否 | 条件成立时执行的动作，默认 `error`；见下表 |
| `params` | 否 | 字面量对象，不解析 `${{ }}`；决策动作作为 inputs，`error`/`skip` 读取其中的字符串 `ecode`/`message` |

## 动作语义

| `action` | 条件成立时的结果 | 客户端可见性 |
| -------- | ---------------- | ------------ |
| `error`（默认） | 活动失败，错误码 `validation_failed`；错误消息取 `params.message` > 规则 `message` > `validation failed: <if>`；错误码可由 `params.ecode` 覆盖 | 不公告 `Created`；只看到失败/错误（`catches` 可接管） |
| `skip` | 活动标记为 `Skipped`，流程继续到下一步 | 不公告 `Created` |
| `next` | 启动活动并写入 `Complete` 作为第一个持久决策，相当于自动通过 | 不公告 `Created`；只看到完成/终态 |
| `submit` | 启动活动并写入 `Submit` 作为第一个决策 | 不公告 `Created`；只看到提交/终态 |
| `abort` | 启动活动并写入 `Abort` 作为第一个决策 | 不公告 `Created`；只看到终止 |
| `remove` | 启动活动并写入 `Remove` 作为第一个决策 | 不公告 `Created`；只看到移除 |

- `next`/`submit`/`abort`/`remove` 使用规则的 `params` 作为决策 inputs，和客户端
  自己提交的 inputs 走同一条路径，最终写到活动自己的作用域（同名覆盖步骤变量）。
  规则的 `message` 会作为 `message` 输入一并落盘，除非 `params.message` 已经给出。
- `error` 从 `params` 读取字符串 `ecode` 与 `message`（优先于规则的 `message`）；
  其他键和非字符串值被忽略。`error` 不会把 `params` 写入作用域。
- `skip` 从 `params` 读取字符串 `message` 作为跳过原因（优先于规则的 `message`）。
- `back`/`cancel`/`push`/`transfer`/`delegate`/`undelegate`/`remind` 等需要目标或额外
  上下文，不能作为启动期规则动作：条件命中时以 `validation_failed` 失败，文本点名
  “cannot be applied when the act starts”。

## 求值时机与顺序

活动启动（`ExecuteTask`）时按以下顺序执行：

1. 步骤守卫 `if`/`while` 与运行次数上限；
2. `assign.owner` 解析（如果声明了承办人）；
3. 包参数解析/校验（`rules` 看到的是解析后的参数）；
4. 按声明顺序逐条评估 `rules`；
5. 没有规则命中 → 正常启动，公告 `Created`；
6. 第一条命中 → 执行其动作，**不公告 `Created`**。

条件为 `true` 时命中；`false` 或 `null` 表示不命中，继续下一条。条件**无法求值**
（编译错误、未知变量、非布尔值、超出表达式预算等）直接以
`validation_failed` 失败，**无论声明的 `action` 是什么**——配置错误不会被动作
吞掉。命中后后面的规则不再评估；规则也没有 `else`、权重或优先级字段，顺序就是
优先级。

规则在每个启动 generation 上评估一次；`back` 重入或重试会按当时快照重新评估。

## 表达式作用域

`if` 使用与分支守卫相同的表达式语言，可读：

- 步骤变量（`vars`）与祖先作用域；
- 已解析的包参数：**同名参数覆盖同名变量**；
- `$parent`：上一步骤执行后的数据；`$root`：流程根数据；
- 内置函数 `$get`/`$data`/`$inputs`/`$step_*`/`$env` 等（见表达式说明）。

规则在活动启动时求值，包尚未执行，因此不能依赖包的 outputs；`$data`/`$inputs`
只包含启动前已经解析的内容。表达式受 `acts-expr` 的预算约束。

## 终态记录与持久化

规则命中后没有 `Created`，但一定产生终态记录，原因写在 `outputs` 里：

- `error`：失败记录的 `ecode`（默认 `validation_failed`）与 `message`；
- `skip`：跳过记录的 `message`（没有原因时省略该字段）；
- 决策动作：终态记录的 `outputs.message` 和规则 `params` 中的字段。

自动决策不是内存里的状态改写：启动计划把动作映射为持久操作（
`next`→`Complete`、`submit`→`Submit`、`abort`→`Abort`、`remove`→`Remove`），
写入 `#action@<sequence>` 事实并 seed `ApplyAction`，重放时不会重复追加决策。
动作由引擎发起，没有认证主体，不会改变承办关系。

## 与 assign / 授权的关系

- `assign.owner` 在规则之前解析。声明了 `assign` 的活动即使命中 `skip`/`error`，
  owner 也必须先解析成功；否则以 `assignment_failed` 失败，规则不会吸收该错误。
- 规则不改变授权：客户端决策仍按 `#assignment`/`#delegation` 检查；规则触发的
  `next`/`submit` 等是引擎决策，不冒充 owner 的客户端操作。
- 推送活动（pushed act）不在模型声明中，没有 `rules`；它仍可携带 `assign`。

## 示例

### 参数校验（默认 `error`）

```yml
- id: review
  uses: acts.core.irq
  vars:
    - { name: amount, value: 0 }
  rules:
    - if: "amount <= 0"
      message: amount must be positive
```

命中时活动失败、不公告 `Created`；错误码 `validation_failed`，消息为
`amount must be positive`。需要自定义错误码时：

```yml
    - if: "amount <= 0"
      message: amount must be positive
      params:
        ecode: AMOUNT_INVALID
```

### 连岗跳过（`skip`）

```yml
steps:
  - id: manager_approval
    uses: acts.core.irq
    vars:
      - { name: approver, value: u1 }
  - id: director_approval
    uses: acts.core.irq
    vars:
      - { name: approver, value: u1 }
    rules:
      - if: "$parent.approver == $root.director"
        action: skip
        message: the manager already holds the director post
  - id: final
```

`director_approval` 被跳过且不向客户端发送 `Created`；`Skipped` 记录的
`outputs.message` 携带跳过原因，流程继续到 `final`。

### 额度自动通过（`submit` / `next`）

```yml
- id: approval
  uses: acts.core.irq
  rules:
    - if: "$root.amount <= $root.limit"
      action: submit
      message: within the auto-approval limit
      params:
        auto_approved: true
```

条件成立时活动不等待客户端，直接以规则的 `params`（以及 `message`）作为决策
inputs 完成；后续步骤看到的 `auto_approved` 为 `true`。

### 可捕获的失败

`error` 走标准错误传播，和包执行失败一样可以被 `catches` 接管：

```yml
- id: review
  uses: acts.core.irq
  rules:
    - if: "amount <= 0"
      message: amount must be positive
  catches:
    - id: handle_invalid
      uses: acts.transform.set
      params:
        outcome: retry
```

## 边界

| 情况 | 行为 |
| ---- | ---- |
| `if` 为空或只有空白 | 反序列化拒绝 |
| 未知字段 | 反序列化拒绝，只接受 `if`/`message`/`action`/`params` |
| 条件无法求值 | `validation_failed`，文本包含表达式与求值错误 |
| 不支持的 `action` | 命中时 `validation_failed`，文本点名动作，不会静默降级 |
| 规则全部不命中 | 正常启动，行为与没有 `rules` 相同 |
| 规则命中后 | 不产生 `Created`；客户端应从终态/错误消息读取原因 |

`Step.rules` 默认为空数组，旧模型不声明 `rules` 时行为不变。
