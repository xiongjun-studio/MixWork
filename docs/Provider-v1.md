# 在 MixWork 桌面版接入自研 CLI

已有命令能从标准输入读取提示词、把完整答复写到标准输出时，可直接选「纯文本」。要让 CLI 按调用阶段处理请求、报告进度和区分认证失败等问题，可选择 `mixwork.provider/v1`。两种方式都支持返回结构化答复。

## 通过配置文件添加

可以把下面这段话交给有本机文件访问权限的 AI。将方括号里的内容换成你认可的安装位置或包名。

> 请按 MixWork 仓库的 docs/Provider-v1.md 和 schemas/mixwork.providers.v1.schema.json 接入 [指定的 CLI]。只分析这个可信程序的说明、包入口和非交互用法，确认它支持只读调用、从 stdin 读请求并向 stdout 返回最终回复。不要猜启动参数，不要读取或写入密钥，不要调用模型。无法确认时只报告缺少的条件。确认兼容后生成单项 JSON 数组，显式填 structured=false 和 enabled=true。用本机 MixWork 的 --mixwork-providers path 确认目标文件，再依次用 check -、add、check 校验、追加和核对。遇到冲突停止，保留原配置。最后报告文件路径、服务 ID 和选用步骤。

在「运行设置 → 管理模型服务 → 通过配置文件添加」可核对实际路径。保存后回到「运行设置」，点「刷新服务」，选中新服务即可。首次验证请用不含敏感信息的普通对话。

| 系统 | 默认文件 |
| --- | --- |
| macOS | `~/.mixwork/providers.json` |
| Windows | `%USERPROFILE%\.mixwork\providers.json` |

文件由当前用户的各工作目录共用。若启动时设置了非空的 `MIXWORK_PROVIDERS_FILE`，只读取它指向的文件。终端和从图标打开的应用可能使用不同的环境，请核对路径。修改环境变量后需重启后台。应用不会从项目目录自动查找配置。

### 配置格式

[配置文件 Schema](../schemas/mixwork.providers.v1.schema.json) · [Windows Node.js 模板](../examples/providers.json)（默认停用，替换路径后将 `enabled` 改为 `true`）。以下是 macOS 写法，假定脚本默认支持非交互问答。

```json
[
  {
    "id": "inhouse-cli",
    "label": "内部助手",
    "command": "/opt/homebrew/bin/node",
    "args": ["/Users/me/My AI/cli.mjs"],
    "protocol": "text",
    "structured": false,
    "enabled": true,
    "timeoutSeconds": 120
  }
]
```

使用 UTF-8 JSON 数组，最多 32 项、64 KiB。不要添加注释、额外字段或在数组内放入 `$schema`。文件只保存启动设置，账号登录由 CLI 维护。

| 字段 | 约定 |
| --- | --- |
| `id` | 必填，唯一且稳定，匹配 `^[a-z][a-z0-9_-]{0,39}$`。保留 `claude`、`codex`、`demo`、`preview`、`providers-file`。 |
| `label` | 必填，唯一的显示名称，最多 64 个 UTF-16 单元，首尾无空白，避开内置名称。 |
| `command` | 必填，可执行文件绝对路径，最长 4096 字节。Windows 使用 .exe。 |
| `args` | 默认 `[]`。最多 32 个非空字符串，每项最多 2048 字节。每个参数单独传递，不拼接 shell 命令或提示词，不放令牌。 |
| `protocol` | 默认 `text`。仅当实现下文请求和事件协议时使用 `mixwork.provider/v1`，仅桌面版支持。 |
| `structured` | 仅普通对话请显式写 `false`。为兼容旧配置省略时为 `true`。经验证能按不同阶段的要求返回 JSON 后才用于自主协作或长期目标。 |
| `enabled` | 默认 `true`。设为 `false` 可保留配置并停用。 |
| `timeoutSeconds` | 可选，1–900 的整数。省略时沿用 `MIXWORK_CLI_TIMEOUT_MS`，未设置时为 120 秒。 |

### 校验和追加

以下命令适用于已支持 `--mixwork-providers` 的桌面构建。`new.json` 仅包含本次要新增的条目。也可直接编辑正式文件，保存前先用 `check 文件路径` 检查完整候选文件。

```sh
# macOS，按实际安装位置调整
mw="/Applications/MixWork.app/Contents/MacOS/MixWork"
"$mw" --mixwork-providers path
"$mw" --mixwork-providers check - < new.json &&
  "$mw" --mixwork-providers add < new.json &&
  "$mw" --mixwork-providers check
```

Windows 和 macOS 均可通过 Node.js 管道调用。将以下代码保存为 `register.mjs`，用 `node register.mjs "MixWork.exe 的完整路径" new.json` 运行。macOS 传入应用包内的二进制路径。

```js
import { readFileSync } from 'node:fs'
import { spawnSync } from 'node:child_process'
const [exe, file] = process.argv.slice(2)
const rows = readFileSync(file)
function run(args, input = '') {
  const p = spawnSync(exe, ['--mixwork-providers', ...args], { input, encoding: 'utf8' })
  if (p.error) throw p.error
  if (p.status !== 0 || !JSON.parse(p.stdout).ok) throw new Error(p.stderr || '调用失败')
  console.log(p.stdout.trim())
}
run(['path'])
run(['check', '-'], rows)
run(['add'], rows)
run(['check'])
```

- `path` 返回实际文件路径。`check` 检查正式文件，附加文件路径可只检查候选文件，`-` 表示从标准输入读取。校验覆盖字段、重复项及已启用程序的可执行性。使用 `node` 或 `node.exe` 时，第一个参数必须是已存在的入口脚本绝对路径。不要单独启动 Node，它可能把提示词当成代码执行。
- `add` 从标准输入读取非空数组，首次创建文件，后续合并写入。相同配置重复提交会跳过。同一 ID 的配置不同、名称冲突或原文件损坏时整批拒绝。成功返回 `{"ok":true,"path":"…","added":["inhouse-cli"],"count":1}`。失败向标准错误写 JSON 并返回退出码 1。
- 以上命令不会启动被接入的程序。通过校验只说明配置符合要求，登录、模型能力和数据去向仍需另行确认。刷新服务不会主动切到新服务。
- 如需更改或停用，在文件中修改对应条目。后台会在后续调用时重新读取配置，已有任务可能绑定了服务 ID。请先暂停相关任务，更换程序或服务提供方时使用新 ID。只允许可信的人或工具写入该文件。

## 选择 Windows 可执行文件或 Node.js 脚本

打开「运行设置 → 管理模型服务 → 添加 CLI」，按实际启动方式填写。每个启动参数单独一行，带空格的路径也不加引号。

| 现有程序 | CLI 可执行文件 | 启动参数 |
| --- | --- | --- |
| 打包为独立程序 | 选择自己的 `.exe` | 默认就从标准输入读取时留空，否则填程序支持的非交互参数 |
| Node.js 脚本 | 选择 `node.exe`，macOS 选择 `node` | 第一行是入口脚本的绝对路径，例如 `D:\My CLI\main.mjs`，其他参数逐行追加 |
| npm 安装的命令 | 找到包中 `bin` 对应的入口脚本，按上一行配置 | Windows 的 `.cmd`、`.ps1` 启动包装文件不能直接选作 `.exe` |

可用 `node -p "process.execPath"` 确认 Node.js 的实际路径。只选择运行时还不足以启动脚本。MixWork 使用独立工作目录，请不要依赖当前目录寻找入口文件。

每次调用需要在没有交互终端的情况下读完标准输入，把答复写到标准输出并以退出码 0 结束。启动后等待按键、进入聊天界面、只接受命令行参数作为提问，或输出自定义流式事件的 CLI，需要使用其批处理模式或增加适配脚本。不要在启动参数里填密钥。

普通问答先选「纯文本」。仅返回文字的程序取消勾选「模型支持按提示返回结构化 JSON」，连接测试应只输出 `OK`。勾选后，测试应只输出 `{"ok":true}`，长期目标还需按每一阶段的提示返回相应的 JSON。保存后点「测试」，通过后点「选用」。只有实现下文事件格式时才选择 `mixwork.provider/v1`。

## 先验证本机调用

仓库附带[离线示例](../examples/provider-v1.mjs)。它使用 Node.js 24 或更新版本，返回固定结果，无需安装依赖、登录或调用模型。请用不含敏感信息的新对话验证，避免将示例当作真实分析或复核服务。

在项目根目录运行以下命令。输出的两行分别是 Node 可执行文件和示例脚本的绝对路径。

```sh
node -e "console.log(process.execPath); console.log(require('node:path').resolve('examples/provider-v1.mjs'))"
```

1. 打开「运行设置」→「管理模型服务」→「添加 CLI」，名称填「离线协议演示」。
2. 将第一行路径填入「CLI 可执行文件」，第二行路径填入「启动参数」。每个参数独占一行，路径含空格也无需引号。
3. 协议选 `mixwork.provider/v1`，部署位置选「本机运行」。保存并确认命令。
4. 点击「测试」，测试通过后点击「选用」。新建普通对话发送一条消息，应看到「自研 CLI 离线演示」和固定答复。可在操作记录中核对进度及模型标识 `offline-demo`。

示例只支持探测、普通对话、无成员的直接答复和对该固定答复的复核。它收到其他阶段会报告 `invalid`。换成真实 CLI 后，请先验证实际业务输入，再授权长期目标。测试只验证固定探测请求，真实服务可能按次计费。

## 请求与回复

MixWork 每次启动一个进程，通过标准输入写一行 UTF-8 JSON 后关闭输入。程序可以读到 EOF 再处理。提示词中的换行按 JSON 规则转义。标准输出按行写 JSON 事件，接受 LF 或 CRLF。不要输出欢迎语、日志、Markdown 围栏或彩色控制符。

探测时，标准输入形如

```json
{"schema":"mixwork.provider/v1","type":"request","stage":"probe","prompt":"仅返回一个 JSON 对象，ok 为 true。"}
```

程序可以先报告进度，然后写出唯一的最终结果并以状态码 0 退出。

```jsonl
{"type":"progress","percent":50}
{"type":"result","output":{"ok":true},"model":"internal-demo"}
```

失败时写一条错误事件并退出。例如，登录过期时可以返回

```json
{"type":"error","code":"auth"}
```

- `progress` 可省略或多次发送。`percent` 为 0 至 100 的整数。每跨入更高的 10% 区间最多记一次，重复或倒退的进度不会增加记录。100% 仍需后续的最终结果。
- `result.output` 可为非空文本或 JSON 对象。可选的 `model` 只填写简短公开的模型标识，例如 `glm-5.4`。不合规的标识会被忽略。
- `error.code` 支持 `auth`（认证失败）、`busy`（繁忙）、`invalid`（请求无效）、`unavailable`（服务暂不可用）。其他字符串统一显示通用错误。禁止携带诊断原文、凭据或推理过程。
- 成功必须同时满足结果有效、程序退出码为 0。重复结果、结果后的进度、未知事件、额外字段、无效 UTF-8 和格式错误都会导致失败。空白行会忽略。标准输出与标准错误合计最多 2 MiB，协作单步答复另限 128 KiB。测试最多等待 30 秒。

[JSON Schema](../schemas/mixwork.provider.v1.schema.json) 可验证每一行的结构。事件顺序、退出状态和各阶段的业务内容由桌面端另行检查。

## 用同一协议支持不同阶段

`stage` 标明本次调用的用途。`prompt` 包含完整任务要求、材料和所需返回格式。适配器通常只需把它原样传给只读模型，并将模型的可见答复放入 `result.output`。请避免依赖提示词内部的分段和措辞。示例仅为比对固定测试数据，才读取复核提示词末尾的候选答复。

| stage | 用途 | output 的主要内容 |
| --- | --- | --- |
| `probe` | 测试连接 | `{"ok":true}` |
| `chat` | 普通对话 | 可读文本，或含 title、summary、body、question、options 的对象 |
| `plan` | 规划协作 | 组队理由、成员列表。无成员时直接附答复。长期目标还需议题和验收标准 |
| `member` | 成员独立核对 | 引文、发现、提名、异议和后续信号 |
| `deliver` | 汇总 | 完整结构化答复 |
| `review` | 独立复核 | 是否通过、理由、贡献名单。长期目标还需验收依据与后续状态 |
| `revise` | 按复核意见修正 | 完整修正版答复 |

只支持普通问答时，请关闭「模型支持按提示返回结构化 JSON」。需要用于自主协作、交叉复核或长期目标时，CLI 应按每次请求中的具体约定返回对象。外层协议合法并不能保证内层答复通过业务校验。

### 长期目标的多步计划

在长期目标的 `plan` 结果中，`issue` 和 `criterion` 描述本轮核对。多步任务可以附上 `steps`，只列本轮之后的工作。例如在已汇总入库的情况下，可以在原规划对象中加入以下字段。

```json
{
  "steps": [
    {"task":"计算发货后的账面结余","criterion":"按品种列明入库减发货的算式"},
    {"task":"核对盘点差额","criterion":"按品种列明实盘减账面结余的差异和方向"}
  ]
}
```

最多 5 项。每项仅含 `task` 和 `criterion`，分别限 160 和 200 字。不可重复、跳步或夹带执行参数。省略 `steps` 时沿用尚未开始的后续工作。撤换旧任务或修改条件时需在 `planChange` 中说明理由，限 300 字。撤销全部后续工作需显式传入空数组并说明理由。

复核时如有 `pendingSteps`，确认可以执行第一项才返回 `"outcome":"advance","next":"S1"`，也可将 `next` 设为第一项的完整任务文本。缺材料时返回 `wait` 并说明所缺内容。不能在待办未清时直接返回 `complete`。仅有 `heldSteps` 数量时无法确认原文，应等待或拒绝。没有多步计划的旧服务仍可用 `advance` 和具体的 `next` 文本安排一项后续核对。

### 能力选择和来源建议

长期目标的 `plan` 输入增加 `capabilities`。每组都是含 `id` 与 `label` 的数组。`tool` 是当前可用工具，`method` 对应成员的 `skill`，`learned` 是本批适用的已验证技能，`cli` 只列授权角色，`channel` 另有 `state`。兼容原有 `available` 和 `availableSkills`。以下两种返回方式都是可选的。

- 在 `members` 或 `reserve` 使用 `{"key":"验收","useSkill":"L1"}`。仅限本次提供的编号，不能另带任何字段。未知编号或覆盖工具会使方案校验失败。独立成员依然需要先自行核对材料。
- 需要用户提供来源时，可在规划对象中加入 `"sourceRequest":{"kind":"inbox","need":"承运人回执","purpose":"核对签收时间"}`。`kind` 从本轮 `channel` 中选择。`ready` 代表已有正常渠道，`waiting` 代表已启用但尚未就绪，`paused` 代表已暂停，`not_connected` 代表未接入且可添加，`full` 代表已无新增名额。`need` 和 `purpose` 分别限 80 和 160 个字符，均为单行纯文本。不要附带路径、命令或其他参数。

`review` 收到 `sourceRequest` 时，宿主附上该类型的 `sourceStatus` 对象，包含 `id`、`label` 和 `state`。请根据真实渠道状态独立确认材料是否必要、渠道是否适合。仅在同意并等待材料时，在正常通过的复核对象中附上 `"sourceOk":true` 和 `"outcome":"wait"`。缺失确认、请求裁决或同时提交 `accessRequest` 时不会显示渠道建议。用户仍需亲自确认添加渠道或投递。不能指定新服务、安装程序或读取未授权文件。

### 长期目标的协作建议

规划阶段可能收到可选的 `teamSuggestion`，包含成员 `key`、职责 `focus`、原方法 `original`、候选方法 `alternative`、是否可补位 `allowStandby` 和已验证批次 `verified`。先按本批材料决定必要分工。可以忽略建议，已有 CLI 不需要改变响应格式。

- 若当前成员仍需同一分工，可在其 `alternatives` 中提供同一来源下的其他适用方法。系统只会在本轮可用选项中选择。
- 仅在 `allowStandby` 为真、该成员确实可选且其他成员能完成必要核对时，可在规划结果顶层加上 `"standby":"成员的 key"`。该成员仍需列在 `members` 内。已有 `reserve` 时保留原补位安排。不能将用户指定、必需的独立核对、反证或技能标注改成按需参与。
- 复核仍按当轮 `reports` 的实际成员编号评估贡献。判断试用、保留和撤回由本机完成，CLI 无需返回评分或试用状态。

## 运行和数据边界

只接入可信的只读程序。CLI 在临时目录中启动，仍可能拥有当前用户的权限。请在 CLI 内禁用工具执行与写入，避免把提示词拼为命令。使用受控的登录方式，勿把令牌写进参数。标准错误也不要输出秘密。

真实调用可能包含对话、裁决、文件内容和成员报告。提交前请确认模型服务的数据去向。MixWork 会在本机保存发送的提示词和可见答复。CLI 应只返回允许记录的内容。

### 常见配置问题

| 情况 | 处理方式 |
| --- | --- |
| 只有交互式终端界面 | 提供非交互模式，或写一个适配程序从标准输入读取请求，等待完整结果并退出。 |
| 测试通过，协作仍失败 | 检查提示中要求的各阶段对象。勾选结构化能力后，探测只验证能否返回 `{"ok":true}`。关闭时应返回文本 `OK`。 |
| CLI 依赖终端里的令牌 | 桌面后台只传递少量环境变量。通过 CLI 自带的登录、系统凭据存储或企业认证代理提供凭据。 |
| 在终端能运行，桌面端找不到脚本 | 填写解释器的绝对路径，把脚本的绝对路径作为第一行参数。启动目录是临时目录。不会自动展开波浪号、变量或管道。 |
| 无法停用、删除或替换 | 先核对服务是否正在执行测试、主任务或复核。暂停目标保留服务绑定，结束目标后才能更换程序或删除。 |
| 测试失败后仍可选用 | 测试是一次独立诊断。若暂时不应再使用，请停用。没有自动切换到第三方的机制。 |

每个数据目录可管理 32 个服务。每项最多 32 个参数，单个参数最多 2048 字节。超时按进程计，默认 120 秒。并发限制按登记的标识计算，多个实例指向同一网关时不会自动合并额度。服务位置由人填写，不会限制程序的网络访问。授权核对路径和参数，未锁定可执行文件、脚本或后端模型的内容。升级或更换文件后请重新测试。

通过界面添加的服务设置及测试状态保存在本机 `model-services.sqlite`，历史表记录服务标识、时间、动作和版本。请保护该文件及备份。通过配置文件添加的服务只在文件中维护，需单独备份。
