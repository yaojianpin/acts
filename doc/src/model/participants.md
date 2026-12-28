# 参与人计算规则

人类活动的“人从哪来”由两部分组成：

- `assign.owner`：**单个承办人**，由内核本地解析，解析结果必须恰好是一个参与人；
- `assign.candidates`（以及 `assign` 下的命名池）：**候选人池**，可包含业务数据，
  由 `CandidateExpr` 表达式计算，结果用于容器 fan-out 或取单 owner。

`CandidateExpr` 是引擎与业务系统之间的数据契约。云引擎只解析本地原子（用户、
上下文变量、用户变量、集合运算和 `${{ }}` 字符串）；角色、组、资源负责人和关系
等业务原子由 `uses` 包（默认 `acts.core.users`）发给业务系统解析。

## 表达式语法

`assign.candidates.params`（以及命名池的 `params`）接受两种形态：字符串（用户 id
或 `${{ }}` 表达式）或带 `kind` 的对象：

```yml
assign:
  candidates:
    params:
      kind: owners_of
      resource: { resource: team, name: platform }
      duty: principal
```

| `kind` | 字段 | 含义 |
| ------ | ---- | ---- |
| `user` | `name` | 一个静态业务用户 |
| `role` | `name` | 角色成员（业务系统解析） |
| `group` | `name` | 组成员（业务系统解析） |
| `owners_of` | `resource`, `duty` | 资源负责人/成员（业务系统解析） |
| `context` | `var` | 运行时上下文变量（见下表） |
| `relate` | `from`, `rel`, `duty?` | 对 `from` 的每个参与人做关系变换；`rel` 可为字符串或 `{ rel, value }` |
| `any_of` | `operands` | 并集 |
| `all_of` | `operands` | 交集 |
| `except` | `base`, `minus` | 差集（`base - minus`） |

### `owners_of.resource` 与 `duty`

`ResourceRef` 的 `resource` 取值为：

| `resource` | 示例 | 说明 |
| ---------- | ---- | ---- |
| `project` | `{ resource: project, name: P1 }` | 项目 |
| `department` | `{ resource: department, name: rd-dept }` | 部门 |
| `unit` | `{ resource: unit, name: HQ }` | 单位/公司 |
| `team` | `{ resource: team, name: platform }` | 团队（新增） |

`duty` 缺省为 `all`；内置词为 `all`、`principal`、`deputy`、`member`，其他裸词
（例如 `assistant`）解析为 `Custom`，由业务目录决定其含义；显式写法是
`{ custom: on_call }`。`ResourceRef::new(kind, name)` 也支持 `team`，`kind()`
返回 `"team"`。

### 上下文变量 `context.var`

```json
{ "kind": "context", "var": { "type": "initiator" } }
{ "kind": "context", "var": { "type": "current_actor" } }
{ "kind": "context", "var": { "type": "previous_approver" } }
{ "kind": "context", "var": { "type": "previous_approver_nth", "back": 1 } }
{ "kind": "context", "var": { "type": "var", "name": "owner_unit", "ty": "unit", "duty": "principal" } }
```

| 变量 | 含义 | 解析方 |
| ---- | ---- | ------ |
| `initiator` | 流程发起人：启动参数里的业务变量 `actor`；未传为空。不是 ACL 用户 | 内核 |
| `current_actor` | 最近一次决策的业务 actor（`act:*` 的 `actor` option）；尚无决策时等于 `initiator` | 内核 |
| `previous_approver` | 当前操作人之前的那次决策 actor；按决策次数计数，不按人去重 | 内核 |
| `previous_approver_nth` | 更早的决策：`back: 0` 与 `previous_approver` 相同，`back: 1` 再往前一次 | 内核 |
| `var`，`ty` 为 `user`/`users`（默认 `user`） | 工作流变量本身就是用户或用户列表 | 内核 |
| `var`，`ty` 为 `role`/`group`/`project`/`department`/`unit` | 按 `duty` 解析业务成员/负责人 | `uses` 包 / 业务系统 |

> `team` 目前通过 `owners_of` 的 `ResourceRef` 使用；`context.var` 的 `ty` 列表
> 仍是 `user`、`users`、`role`、`group`、`project`、`department`、`unit`。

表达式也可以直接写 `$initiator`、`$actor`、`$previous_approver(n)`；这些值来自
**业务变量 `actor`**（启动参数或 `act:*` 的 options），与 ACL 主体无关。

### `relate`

`relate` 先解析 `from`，再对每个参与人应用关系：

- 命名字符串：`department_of`、`unit_of`、`project_of`、`manager_of`、
  `reports_of`、`assistant_of`；
- 部署自定义：`{ rel: resource, value: department_of }`（`rel` 是命名空间，
  `value` 是关系名）。

如果关系结果是资源（例如 `department_of` 返回部门），再用 `duty`（缺省 `all`）
查该资源的参与人；如果结果是人员，直接并入结果并去重。业务系统负责解释关系的
具体边界。

## 计算规则

### 1. 先本地，后 uses

活动启动时，引擎先检查表达式是否**全部由本地原子**组成：

- 本地原子：字符串（用户 id / `${{ }}`）、`user`、`context` 的
  `initiator`/`current_actor`/`previous_approver*`、`context.var` 的 `user`/`users`、
  以及由本地操作数组成的 `any_of`/`all_of`/`except`。
- 业务原子：`role`、`group`、`owners_of`、`relate`，以及 `context.var` 的
  `role`/`group`/`project`/`department`/`unit`。

全部本地时由内核直接计算，不发起任何请求；只要含有一个业务原子，整个池就交给
`uses` 指定的包（默认 `acts.core.users`）计算：

1. 引擎先执行 `prepare_params`：把表达式里的本地原子和 `${{ }}` 字符串替换成
   已解析的用户节点（`user`/`any_of`）；业务原子保持原样；
2. `uses` 包是 IRQ 活动，把准备好的表达式发给业务系统，业务系统用自己的目录解析；
3. 业务系统返回参与人；池答案落到声明活动下。

全本地但解析失败（例如未知变量、参与者缺少 id）时活动启动失败，不会伪造空池，
也不会把引擎已经知道不存在的值发给业务系统。含业务原子时，业务系统不在线活动会
等待（和普通 IRQ 审批一样），不会让引擎启动失败。

### 2. 并集、交集与差集

参与人按 `id` 比较，`Participant` 至少包含 `id`（`code`/`name` 缺省等于 `id`），
输出总是去重并保留首次出现的顺序：

| 表达式 | 规则 |
| ------ | ---- |
| `any_of` | 并集：依次合并操作数，按 `id` 去重，保留首次出现顺序；空 `operands` 是空集 |
| `all_of` | 交集：保留第一个操作数中、同时出现在所有其余操作数中的 `id`（保持第一个操作数的顺序）；任一操作数为空则结果为空；空 `operands` 是空集 |
| `except` | 差集：`base` 中除去 `minus` 里出现过的 `id`，保持 `base` 顺序 |

合并后的结果再次按 `id` 去重；没有 `id` 的参与人视为非法并让活动失败。**空集合
本身不是错误**：候选池可以是空的（后续 fan-out 没有活动），但 `assign.owner` 要求
恰好一个参与人。

### 3. 单承办人（`assign.owner`）

`assign.owner` 是字符串：用户 id 或 `${{ }}` 表达式，由内核本地解析。解析为空、
多于一个参与人或者表达式无法求值时，活动失败（不会退化成“无人审批”）。错误示例：

```text
assign.owner resolved to 2 participants (u1, u2); a human act has exactly one
owner — declare assign.candidates and fan out with block/parallel/sequence for
a multi-approver step
```

需要业务数据时，先用候选池算出参与人，再取唯一结果：

```yml
- id: owner
  uses: acts.core.users
  params:
    kind: relate
    from: { kind: context, var: { type: current_actor } }
    rel: department_of
    duty: principal

- id: approve
  uses: acts.core.irq
  assign:
    owner: "${{ owner.participants[0].id }}"
```

如果业务系统可能返回多个参与人，应由工作流显式选择第一个或改用 fan-out，不要
依赖 `assign.owner` 静默挑选。

### 4. 业务系统应答契约

`acts.core.users` 收到的是已经本地化过的表达式，业务系统返回：

```json
{
  "participants": [
    { "id": "u1", "code": "alice", "name": "Alice" },
    { "id": "u2", "code": "bob", "name": "Bob" }
  ],
  "ids": ["u1", "u2"],
  "count": 2
}
```

- `participants` 是可选的参与人记录（`id` 必填，`code`/`name` 可省略并回退到
  `id`）；`ids` 是便捷的 id 列表；`count` 是数量。
- 只需要 fan-out 时可以只返回 `ids`；需要显示姓名/工号时返回 `participants`。
  两者都提供时 fan-out 和 `$assign` 会同时暴露 `users`/`ids`/`count`。
- `assign` 校验单 owner 和非空 `id`；业务目录的成员、角色、关系边界由业务系统
  负责，引擎不维护用户目录，也没有 `[owner]` 配置。

### 5. 池的落点与继承

- `assign.candidates`（规范池）计算结果落到声明活动作用域：
  `$assign.candidates.users`、`$assign.candidates.ids`、`$assign.candidates.count`，
  以及 `$assign.ids`/`$assign.participants`/`$assign.count` 兼容别名；fan-out 容器
  读取 `$assign.candidates.ids`（或裸 `@candidates`）驱动子活动。
- `assign` 下的其他 key 是**命名池**，计算规则与 `candidates` 完全一致，结果落在
  `$assign.<key>.users`/`.ids`/`.count`。
- 容器声明的池只计算一次；容器生成的子活动沿作用域链继承计算结果，不会在子活动
  下重复发 `#cand` 请求。子活动自己声明了池 key 时使用自己的声明，未声明的 key
  从最近的非容器祖先补齐。
- 池答案变量是 `@` 继承变量：只在声明活动及其子孙可见，不向上折叠，也不会泄漏到
  后续步骤。

### 6. 与 `rules`、转办代办的关系

- `assign.owner` 在步骤 `rules` 之前解析；owner 解析失败以 `assignment_failed`
  失败，规则不会吸收该错误。
- 候选池只决定“谁可以被分配”，不改变决策授权；授权仍以任务的
  `#assignment`/`#delegation` 为准。
- 转办/代办只改运行时承办关系，不改模型里的参与人表达式。

## 示例

### 按团队负责人审批

```yml
- id: approve
  uses: acts.core.irq
  assign:
    candidates:
      params:
        kind: owners_of
        resource: { resource: team, name: platform }
        duty: principal
    owner: "${{ $assign.candidates.ids[0] }}"
```

### 角色候选池 + 或签

```yml
- id: review
  uses: acts.core.parallel
  assign:
    candidates:
      params:
        kind: role
        name: reviewer
  params:
    in: "${{ $assign.candidates.ids }}"
    join: any
    steps:
      - uses: acts.core.irq
        assign:
          owner: "${{ $item.value }}"
```

### 上下文 + 关系 + 集合运算

```yml
assign:
  candidates:
    params:
      kind: any_of
      operands:
        - { kind: context, var: { type: initiator } }
        - kind: all_of
          operands:
            - kind: owners_of
              resource: { resource: department, name: rd-dept }
              duty: principal
            - kind: context
              var: { type: var, name: owner_unit, ty: unit, duty: principal }
        - kind: except
          base:
            kind: owners_of
            resource: { resource: project, name: P1 }
            duty: member
          minus: { kind: context, var: { type: current_actor } }
```

本地可算出的部分（`initiator`、`owner_unit`、`current_actor`）在请求业务系统前
替换为 `user` 节点；`role`/`group`/`owners_of`/`relate` 等保留给业务系统。

### 命名池与直接使用 `acts.core.users`

```yml
- id: prepare
  uses: acts.core.users
  params:
    kind: relate
    from: { kind: context, var: { type: current_actor } }
    rel: { rel: resource, value: department_of }
    duty: principal

- id: approve
  uses: acts.core.irq
  assign:
    owner: "${{ prepare.participants[0].id }}"

- id: finance
  uses: acts.core.irq
  assign:
    owner: "${{ $assign.finance.ids[0] }}"
    finance:
      kind: owners_of
      resource: { resource: team, name: finance }
      duty: member
```
