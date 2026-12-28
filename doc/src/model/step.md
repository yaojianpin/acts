# 步骤

步骤(Step)是流程的基本执行单元。每个步骤可以使用一个内置或自定义包(`uses`)，并传递参数(`params`)。步骤按顺序执行，也可以包含分支、异常处理和超时处理。

```yml
name: test
steps:
    - id: step1
      name: step 1
      uses: acts.core.irq
      params:
        key: act1

    - id: step2
      name: step 2
      uses: acts.transform.set
      params:
        a: 10
```

步骤包含的属性有：

| key  | 名 称  | 说 明 |
| ---- | ------- | ---- |
| id | 标识 | 步骤节点的唯一标识 |
| name | 名称 | 有意义的名称，可以是中文等任意字符 |
| desc | 描述 | 步骤描述信息 |
| tag | 标签 | 标签设置 |
| rn | 资源名 | 用于权限控制的资源名称 |
| uses | 包名 | 使用的包名称，如 `acts.core.irq`、`acts.transform.set` 等 |
| params | 参数 | 传递给包的参数 |
| vars | 变量 | 本地变量定义 |
| if | 条件 | 根据条件判断是否跳过当前步骤执行，如 `${{ a }} > 0` |
| while | 循环条件 | 循环：条件满足时反复执行当前步骤 |
| catches | 异常 | 步骤错误后进行异常处理，类型为 `Step` 列表 |
| timeouts | 超时 | 超时处理，类型为 `Step` 列表 |
| branches | 分支 | 步骤分支，一个步骤可以有多个分支 |
| next | 下一步 | 当步骤完成后，可直接跳转到指定步骤执行 |
| rules | 规则 | 启动前的输入校验/跳过/自动决策规则，见[步骤规则](./rules.md) |
| ui | 声明式 UI | 人类活动的 UI 声明，见[声明式 UI](../ui.md) |
| options | 选项 | 额外选项，如 `exposes` 导出变量 |
| metadata | 元数据 | 用于UI样式的额外信息，不发送给客户端 |

`rules` 在活动启动时、公告 `Created` 之前求值：第一条命中规则可让活动失败、跳过
或自动完成；详见[步骤规则](./rules.md)。`ui` 只对人类决策活动有意义，由
`uses` 包对应的 UI Provider 渲染，详见[声明式 UI](../ui.md)。

带 `while` 的步骤是有界循环：每轮迭代前都会重新求值条件，满足则重复执行；
条件不满足时该步骤被跳过，流程按声明顺序落到它后面的步骤：

```yml
steps:
    - id: add
      while: index < input
      uses: acts.transform.set
      params:
          value: ${{ value + index }}
          index: ${{ index + 1 }}

    - id: end
```

`if` 条件不满足时步骤同样被跳过并落到后面的步骤（此时不会执行指向自身或向后的
`next`），因此 `if` 与 `next` 保持原有语义，`while` 与 `next` 不能同时使用。

## 变量命名约定

变量名的前缀决定它的可见性与传递方式：

| 前缀 | 类别 | 规则 |
| ---- | ---- | ---- |
| （无前缀） | 公开变量 | 随任务完成折叠进父作用域，后续任务都能读到 |
| `@` | 继承变量 | 只在**声明它的步骤及其子孙**可见：不随任务完成向上折叠，也不随回退/向后跳转带到祖先作用域；后续（后驱）任务读不到它 |
| `#` | 私有变量 | 引擎自有事实（`#model`、`#candidates` 等标记）：表达式、`$inputs`、outputs、行投影、`$env` 一律不可见 |

规则要点：

- `@` 变量写在声明任务自己的作用域里，子孙沿作用域链就近读取；声明任务结束后
  它不再向上传递——`assign` 的候选池应答（`@candidates`、`@<池名>`、
  `@participants`、`@count`）就是这样：只服务声明容器及其 fan-out 子活动，
  不会漏进后面的步骤。
- `#` 前缀与 `#cand`/`#push`/`#item` 等内核合成节点 id 的保留字一致：模型不要
  声明 `#` 或 `@` 开头的变量名与节点 id。

## 多活动步骤

当步骤需要执行多个活动时，可以使用 `acts.core.block` 包，在 `params` 中嵌套定义子活动列表：

```yml
steps:
    - id: step1
      uses: acts.core.block
      params:
        mode: sequence
        acts:
          - uses: acts.core.irq
            params:
              key: act1
          - uses: acts.core.msg
            params:
              key: msg1
```

`acts.core.parallel` 可以对集合进行并行执行，`acts.core.sequence` 可以对集合进行顺序执行。
