# OmniLaunch

<img src="docs/assets/banner.png" alt="OmniLaunch — Wox / CapsLock+ / Everything / Alfred 四合一, macOS + Windows" width="100%">

把 **Wox**(启动器)、**Everything**(秒搜全盘)、**CapsLock+**(键盘层)、**Alfred**(macOS 效率工具)合成一个跨平台软件。

Windows / macOS / Linux 三平台,Rust + Tauri 2,单个二进制。

**[⬇ 下载](../../releases)** · **[功能说明](#功能)** · **[插件兼容](#wox-插件兼容)**

---

## 实测性能

1,000,000 条目索引,release 构建,`cargo test --release --test perf -- --nocapture`:

实测环境:Windows 11,双盘 224 万条目。

| 指标 | 数值 |
|---|---|
| 首次启动(冷,全量扫描 + 建索引 + 落盘) | **10.4 s** |
| 之后每次启动(热,读磁盘缓存) | **1.8 – 2.1 s** |
| 单次搜索(热点查询,200 命中) | **14 – 22 ms** |
| 索引内存(224 万条目) | **~560 MB** |
| 磁盘缓存 | **356 MB** |

热启动比冷启动快 **5.1×**。缓存按配置指纹校验,改了索引范围/排除项自动失效重建。

对比:同规模数据用 SQLite + `LIKE '%q%'` 是 200–800 ms/次,不可用。

---

## 它到底做了什么

### 1. Everything 的能力 —— 但不需要装 Everything

`omnilaunch-core/src/index/` 是**列式内存索引**:

- 所有文件名拼进一个大 `String`,条目只存 `(offset, len)`
- 元数据是平行的 `Vec<u32>` / `Vec<u64>` / `Vec<u8>`
- 100 万条目 = 172 MB,CPU cache 友好

为什么不 SQLite:关系库对全表模糊匹配无能为力,`LIKE '%q%'` 走不了索引。

**平台后端按「用系统已有的索引」优先排序**,这是让首次启动从几分钟变成两秒的关键:

| 平台 | 首选 | 降级 | 增量 |
|---|---|---|---|
| Windows | Everything IPC(装了且在跑就直接借它的索引) | 目录遍历 | NTFS USN Journal |
| macOS | Spotlight(`mdfind` + `-onlyin`) | 目录遍历 | FSEvents |
| Linux | `plocate` / `locate` 数据库 | 目录遍历 | inotify |

### 2. Wox 的能力 —— 但热键和插件协议修好了

浮动搜索框 + 模糊匹配 + 插件触发词(`calc 1+1`、`g 关键词`)。

**搜索性能的真正难点**不在索引而在排序。100 万条目每条跑一次 Skim 评分 = 600 ms。
这里的解法是三级预过滤(`omnilaunch-core/src/search.rs`):

1. **子序列预过滤** —— 模糊匹配的必要条件,一次线性扫描否掉 95% 候选,零分配
2. **廉价打分** —— O(查询长度) 算前缀/词边界/连续性,决定谁进前 200
3. **只有入选者才跑 Skim** —— 只为了拿高亮位置,此时条目数 ≤ 200

这就是 621 ms → 28 ms 的来源。

### 3. CapsLock+ 的能力 —— 状态机在核心库,平台钩子在 shell 层

CapsLock 变成「Hyper 修饰键」,**短按仍然切换大小写**:

- 按下时吞掉事件,启动 350 ms 定时器
- 超时未松手 → 进入修饰模式,不产生任何输出
- 超时前松手 → 补发一次 CapsLock(切换大小写)
- 修饰模式下 `Caps+H/J/K/L` → 方向键,`Caps+W/E/R/T` → 窗口管理

状态机 `omnilaunch/src/hotkey/caps_layer.rs` 是**纯逻辑、无 IO**,11 个单测覆盖了
短按、长按、快速组合、注入防死循环、按键重复、单次触发等边界。

---

## 平台能力边界(诚实版)

这一点必须说清楚,因为网上大量介绍含糊其辞:

| 能力 | Windows | macOS | Linux/X11 | Linux/Wayland |
|---|---|---|---|---|
| 全局热键 `Alt+Space` | ✅ | ✅ | ✅ | ✅ |
| 拦截并改写按键 | ✅ `WH_KEYBOARD_LL` | ✅ `CGEventTap` | ✅ `XRecord` | ❌ **不可能** |
| 文件实时增量 | ✅ USN Journal | ✅ FSEvents | ✅ inotify | ✅ inotify |

**Wayland 拦截不了全局按键,这是协议的安全模型决定的,不是实现问题。**
任何声称支持的软件实际上都是在让你改 XKB 配置。所以本项目直接给了方案:

```bash
# 生成 XKB 配置,把 CapsLock 映射成 Hyper 键
omnilaunch --wayland-setup
# 然后 Hyper 组合键作为普通全局快捷键注册 —— 这是 Wayland 允许的
```

macOS 需要「辅助功能」权限,没给时 `CGEventTapCreate` 会**静默返回 NULL**。
所以代码里主动检查并把原因显示在设置页,而不是假装能用。

---

## 首次呼出"闪一下就消失"

这是**三个时间窗口**没对齐的结果,不是单个 bug。

### 时序错位

```
show_launcher()
  ├─ set_panel_mode(true)   ← 原来在这里,错
  ├─ win.show()
  ├─ 此时 Windows 投递 Focused(false)   ← WebView 还没就绪
  └─ 失焦处理器看到 panel_mode=true → 立刻隐藏   ← 用户看到"闪一下"
```

第二次按就正常,是因为窗口已初始化过,不再产生那个假事件。

### 三道防线

1. **panel_mode 延后到抢完焦点才置 true** —— 顺序本身是第一因。
2. **显示后 600ms 内忽略失焦** —— WebView2 首次初始化实测会拖到 500ms 上下。250ms 不够(真实复现过)。
3. **失焦后延迟 350ms 再确认** —— 远程桌面(UU/ToDesk/向日葵)会周期性抢占前台,产生短暂的真实 `Focused(false)`。350ms 内容焦点回来了就不隐藏。

第 3 条是关键:只做前两条,在远程会话下窗口依然会在 1.5 秒后自己消失。日志里能看到 `失焦确认,隐藏启动器`,而用户根本没动鼠标。

### 顺带修的两件事

- **热键改成开关**:窗口已聚焦时再按一次应收起(Spotlight/Alfred/Wox 一致)。原来会重复"显示"一次,视觉上闪动且状态被重置。
- **隐藏后 200ms 冷却**:用户点别处让窗口消失后立刻按热键,原来会立刻弹回来。冷却只作用于"呼出"方向,不影响正常使用。

### 怎么复现(给后续维护者)

`scripts/verify_hotkey_flash.mjs` —— 启动打包版,用 `keybd_event` 合成三次 Alt+Space,统计日志里的显示/隐藏次数。断言:

| 操作 | 期望 |
|---|---|
| 第 1 次 | 显示 1 / 隐藏 0(不闪退) |
| 第 2 次 | 显示 1 / 隐藏 1(开关生效) |
| 第 3 次 | 显示 2 / 隐藏 1(重新呼出不闪退) |

**注意**:这个脚本自身踩过一个坑 —— 统计 "启动器已显示" 时会把
"启动器已显示且聚焦,按热键 → 隐藏" 也数进去(子串匹配)。必须用
行尾锚定的正则 `启动器已显示\s*$`,否则测试永远误报失败。

## CapsLock 键位布局

## 分配原则:字母区全给光标

用户每天按几千次光标键、几次窗口键。把 `n`/`p` 分给窗口管理是**资源错配** ——
高位键位配低频需求。所以:

- **字母区**:全部光标移动
- **标点** `,` `.`:翻页(紧邻方向键区)
- **F 键区**:窗口管理(低频、高影响,放这里不冲突)

| 键 | 行为 |
|---|---|
| `A` / `E` | 行首 / 行尾(readline `^A` `^E`) |
| `B` / `F` | 左移 / 右移一字符(readline `^B` `^F`) |
| `N` / `P` | 下一行 / 上一行 |
| `H/J/K/L` | 四方向(Vim) |
| `W` / `Q` | 按词右移 / 左移(Ctrl+←/→) |
| `U` / `I` | Home / End |
| `,` / `.` | PageUp / PageDown |
| `Backspace` | 删除整行 |
| `D` | 删除一个字符 |
| `V` | 粘贴纯文本 |
| `F1`~`F4` | 窗口左半/右半/最大化/居中 |
| `Space` | 唤出搜索框 |

### 回车即复制

| 结果类型 | 按回车的行为 |
|---|---|
| 计算器 | 复制数值到剪贴板 |
| 插件(翻译) | 复制译文 |
| 插件(错误/操作项) | 不复制,走插件自己的动作 |
| 文件 | 打开文件 |

**计算器复制的是纯数字**,不是展示用的带千分位版本:

```
输入 1000+24
展示 1,024      ← 看着清楚
复制 1024       ← 粘到 Excel 能直接求和
```

`1,024` 粘进 Excel 会被识别成文本,求和时直接跳过 ——
用户还得手动改成数字格式。展示和复制是两个需求,不能共用一个字段。

### 插件限流(411 的真因)

前端有 400ms 去抖,但那只是**减少**请求,挡不住:

- 连击回车重试
- 切窗口回来,状态恢复又触发一次
- 插件结果晚到导致 UI 重渲染
- 以后的 CLI / IPC 调用(前端那层根本不在链路上)

有道配额实测约 **0.6 次/秒**,连发两个就 411。用户看到
「错误代码:411」时完全不知道是自己按太快。

现在加了**后端节流**,按插件分别限流:

| 场景 | 处理 |
|---|---|
| 同插件同关键词,60 秒内 | 直接返回缓存,不打网络 |
| 同插件不同关键词,间隔 < 1.8 秒 | 返回上次结果 + 「查询太频繁,稍候再试」 |
| 其他插件 | 不受影响(独立限流) |

**为什么必须在后端做**:前端那层只服务 UI 输入框。任何其他调用路径
(重试、状态恢复、CLI)都绕过它。真正的防线在 `query_plugin` 里。

实测(模拟连击):

```
测试      → 放行(真实请求)
测试      → 命中缓存(狂按回车)
测试      → 命中缓存
你好      → 限流,需等 1.8s(带旧结果)
```

### 删除整行为什么是三段式

Windows **没有**原生"删除整行"快捷键。`Ctrl+Backspace` 只删一个词,
`Ctrl+Shift+K` 是编辑器私有键(记事本、浏览器地址栏、Excel 全无效)。

所以展开成:`Home → Shift+End → Delete`。

为什么这个顺序安全:
- 先 `Home` 定位行首,**不依赖当前光标在哪**;
- `Shift+End` 只选中不删除,所以光标在行中间时不会误删前半行;
- 最后 `Delete` 清选区。

副作用:选区在屏幕上可见约一帧(看起来闪一下)。这是"任何标准文本框都能用"
必须付出的代价。实现上三步之间**不 sleep**,一口气发完 ——
中间留间隙的话,用户正好在打字时新字符会被一起选中删掉。

## 计算器

直接输入算式,结果置顶显示。按 `Enter` 复制结果(不关窗口,方便连续算)。

| 输入 | 结果 |
|---|---|
| `2*(3+4)` | 14 |
| `2^10` | 1,024 |
| `1,000+2,500` | 3,500 |
| `3万+2万` | 50,000 |
| `200*15%` | 30 |
| `sqrt(16)` | 4 |
| `１＋２`(全角) | 3 |
| `6×7`(中文符号) | 42 |

**支持**:`+ - * / % ^`、括号、一元负号、百分号后缀、千分位、
数学函数(`sqrt sin cos tan log ln abs floor ceil round`)、
常量(`pi e`)、中文单位(`万` `亿`)、全角符号与全角数字。

**不支持的**:变量、赋值、任何标识符求值。函数名是白名单,未知名直接报错。

### 为什么自己写解析器

没有安全的 `eval` 可用:
- 引 `rhai` / `lua` 让二进制大几百 KB,而我们只需要四则运算
- JS 的 `eval` 在 WebView 里虽有沙箱,但表达式错误时抛异常,
  无法给出"位置 + 原因"的友好提示

递归下降解析器 300 行,能精确报错,还能写测试。

### 两个踩过的解析 bug

**1. `%` 的歧义** —— `50%` 是后缀(0.5),`10%3` 是取模(1)。
最初无条件把 `%` 当后缀吞掉,导致 `10%3` 报"多余的输入 3"。
判据是**看下一个 token 是不是数字**。

**2. 浮点误差** —— `0.1+0.2` 产出 `0.30000000000000004`。
只在格式化时修正不够:调用方拿到的 `value` 还是脏值。
现在 `eval` 内部就做 `snap_to_clean`(12 位有效数字)。

## 文件选择器

设置 → 插件 → 「选择…」按钮。

Tauri v2 的文件对话框需要**显式授予权限**,否则命令被 reject,
按钮看起来"点了没反应"(连错误提示都没有)。已加:

```json
"permissions": [
  "dialog:default",
  "dialog:allow-open"
]
```

点「选择…」先弹目录选择;取消后再弹 zip 文件选择。

## Wox 插件兼容

**支持 Wox 插件 Python / JavaScript / 可执行文件三类。**

### 协议:argv 传 JSON,stdout 读 JSON

Wox **不是** stdin 流式通信,而是**一次执行 + 命令行参数**:

```bash
python main.py '{"method":"query","parameters":["hello"],"proxy":{}}'
```

插件 `print(json.dumps({"result":[...]}))` 后退出。官方 `wox.py` 就是读
`sys.argv[1]` 再反射调用 `query()`。

所以兼容层**一次查询 = 一次 spawn**,不维护常驻进程。代价是几十毫秒启动开销,
换来插件崩溃不影响主程序。

### 触发词是动态的

早期版本触发词是硬编码白名单 `["calc","=","g",...]`,插件装了也不生效 ——
因为它的 `ActionKeyword`(如 `ydt`)永远进不了白名单。用户看到的就是
"插件装了、触发词也写了,但没反应"。

现在:内置触发词 + **扫描已安装插件的 ActionKeyword**,合并判断。

实测:

| 输入 | 是否触发 |
|---|---|
| `ydt hello` | ✓ |
| `ydt 你好` | ✓ |
| `calc 1+2` | ✓ |
| `hello world` | ✗(普通查询) |
| `ydt` | ✗(没有空格) |

判据是**必须有空格** —— 用户敲完触发词才可能跟参数。

### 安装方式

设置 → 插件 → 填路径 → 安装。支持目录和 `.zip`。

**会自动读取 `%APPDATA%\Wox\Plugins`** —— 装了 Wox 的用户,已有插件直接可用,
不用重装。

### 有道翻译插件

**插件地址**:[wangjunchi/Wox_Plugin_YouDaoTranslation](https://github.com/wangjunchi/Wox_Plugin_YouDaoTranslation)

```bash
git clone https://github.com/wangjunchi/Wox_Plugin_YouDaoTranslation
```

1. 把插件下载到本地(上面这条命令)
2. 设置 → 插件 → 填刚下载的目录路径 → **安装**
3. 点该插件的 **「配置」** 按钮,填 `appID` 和 `appKey`
   (去 [ai.youdao.com](https://ai.youdao.com) 注册应用即可获得)
4. **保存配置**
5. 输入 `ydt 你好`,回车复制译文

不需要创建、编辑或打开任何 JSON 文件。

> **密钥说明**:有道控制台「应用总览」里有三项,只需要前两个。
> - `应用 ID` → 填 `appID`,16 位十六进制
> - `应用密钥` → 填 `appKey`,**32 位**
> - `APlkey` → **不用**,那是第三方接入专用,不参与签名
>
> 填错长度时输入框会立刻标红提示,不用等到请求失败。

### 内置 wox.py(关键)

几乎所有 Wox 插件都**不打包** `wox.py`,它们的 `main.py` 第一行是:

```python
from wox import Wox, WoxAPI
```

这依赖 Wox 主程序把 `wox.py` 放进 Python 的 `sys.path`。
用户直接从 GitHub 下插件丢进来会报:

```
ModuleNotFoundError: No module named 'wox'
```

所以 OmniLaunch **内置了一份 `runtime/wox.py`**,运行时把它加入
`PYTHONPATH`,插件代码一行都不用改。

实测(真实的有道翻译插件,**零修改**):

```bash
# 用发布包里的 runtime 直接跑
cd ~/AppData/Roaming/OmniLaunch/plugins/yd_translation
PYTHONPATH="<dist>/runtime" python main.py '{"method":"query","parameters":["test"],"proxy":{}}'
# → {"result": [{"Title": "错误代码：108", ...}]}
```

返回 108 是**应用 ID 无效**(我用的是示例密钥)。整条链路已通:
解释器 → 内置 wox.py → 插件代码 → 网络请求 → 结果解析。
填上自己的有道密钥就能出真实翻译。

顺带设置了 `PYTHONIOENCODING=utf-8`:Windows 下 Python 默认按 GBK
写 stdout,插件返回中文会乱码甚至 `UnicodeEncodeError`。

### 配置文件自动补齐

Wox 插件普遍有 `.example` 模板约定:用户要手工复制成真配置再填值。
对不熟悉的用户来说,这等于"装完就报错"。

**安装时自动把所有 `*.example` 复制成去掉 `.example` 的文件**(已存在的绝不覆盖)。

然后 **在设置页点「配置」直接填表单** —— 不需要打开任何文件:

```
┌─ 插件配置 ────────────────────── 关闭 ┐
│ ⚠ 该配置还是模板值,请填上你自己的信息  │
│                                        │
│ url                                    │
│ [http://openapi.youdao.com/api      ]  │
│ API 地址,一般不用改                    │
│                                        │
│ appID                                  │
│ [你的应用 ID                        ]  │
│ 服务商控制台里的「应用 ID」            │
│                                        │
│ appKey  [密钥]                         │
│ [••••••••••                         ]  │
│ 服务商控制台里的「应用密钥」           │
│                                        │
│ [保存配置]                             │
└────────────────────────────────────────┘
```

### 配置项会实时校验

填错不会等到请求失败才告诉你。粘贴密钥时立刻校验:

| 字段 | 校验 | 错误提示 |
|---|---|---|
| `appID` | 必须 16 位十六进制 | 应用 ID 应为 16 位,当前 N 位 |
| `appKey` | 必须 32 位 | 应用密钥应为 32 位,当前 N 位。**注意:不是「应用ID」(16 位),也不是「APlkey」** |
| 所有字段 | 不能为空、不能是占位文本 | 必填 / 这还是模板里的占位文本 |

**为什么这条特别重要**:有道 API 在密钥不对时只返回 `202 签名检验失败`。
这句话不告诉用户任何信息——不知道是长度错、还是复制错字段。
用户看到的就是"怎么配置都不对"。

实测踩过的具体案例:把「应用ID」(16 位)复制到了「应用密钥」框里。
现在粘贴时立刻显示:

```
✗ 应用密钥应为 32 位,当前 16 位。注意:不是「应用ID」(16 位),
  也不是「APlkey」—— 要在有道控制台「应用总览」里点「应用密钥」
  的显示按钮复制完整值。
```

### 有道智云的字段对照

控制台「应用总览」里能看到的三个值,**只有前两个是需要的**:

| 控制台显示 | 是否需要的 | 格式 |
|---|---|---|
| `应用 ID` | ✓ 填到 `appID` | 16 位十六进制,如 `2559011a769ce1a4` |
| `应用密钥` | ✓ 填到 `appKey` | **32 位**字符串 |
| `APlkey` | ✗ 不用 | 第三方接入专用,不是签名密钥 |

`APlkey` 这个字段最容易让人误会——名字里带 key,但它不参与签名计算。
插件要的是「应用密钥」。

键名、默认值、是否机密全部从 `.example` 自动推断:

| 键名特征 | 处理 |
|---|---|
| 含 `key` / `secret` / `token` | 密码框 + 「密钥」标签 |
| 含 `url` / `endpoint` | 占位 `https://…` |
| 含 `appid` | 提示"控制台里的应用 ID" |
| `salt` | 提示"随便填" |

**用户永远看不到花括号。** JSON 的合法性、类型保持(整数不会被写成
`8080.0`)、原子写入都由后端保证。

有道插件实测:

```bash
# 装完自动生成 api.json
PYTHONPATH="<dist>/runtime" python main.py '{"method":"query","parameters":["hello"],"proxy":{}}'
# → {"result": [{"title": "错误代码：108", ...}]}
```

108 是密钥无效(示例值),说明插件已跑通,填真密钥就出翻译。

设置页会显示橙色警告:

```
⚠ 缺少配置 api.json —— 插件运行时会报错,请先填好配置
```

### 错误信息必须能行动

原始 stderr 是 Python traceback,直接塞进 UI 毫无用处:

```
Traceback (most recent call last):
  File "main.py", line 156, in <module>
FileNotFoundError: [Errno 2] No such file or directory: 'api.json'
```

用户看到的只是被截断的 `Traceback (most recent call last): File "C://Users//...`——
**关键信息被埋在最后一行**。

现在做错误归类,输出可操作的指引:

| 原始错误 | 转换后 |
|---|---|
| `FileNotFoundError: ... 'api.json'` | 缺少配置文件 `api.json`。做法:把 `api.json.example` 复制一份改名,填上配置。插件目录: … |
| `ModuleNotFoundError: 'requests'` | 缺少 Python 模块 `requests`。做法:在该插件目录执行 `pip install requests` |
| `ModuleNotFoundError: 'wox'` | 应用内置运行时缺失,请重装完整版 |
| `SyntaxError` | 插件代码有语法错误(可能是 Python 2) |
| `Permission denied` | 没有执行权限,macOS/Linux 下试试 `chmod +x` |

### 插件 URL 双重编码修复(中文查询失败的真因)

有道插件输入中文返回 `errorCode: 202`(签名检验失败),英文正常。
**这不是密钥问题** —— 密钥是对的。

真因在插件第 80 行:

```python
payload = {'q': parse.quote(text), ...}   # 手动编码一次
requests.get(url, params=payload)         # requests 又编码一次
```

双重编码后 `测试` → `%E6%B5%8B%E8%AF%95` → `%25E6%25B5...`,
服务端按错值算签名,必然对不上。

英文 `hello` 编码后还是 `hello`,所以看不出问题。

**实测证明**:

| 请求 | errorCode | 结果 |
|---|---|---|
| `q=测试`(编码 1 次) | **0** | `['Test']` ✓ |
| `q=%E6%B5%8B...`(编码 2 次) | **202** | `None` ✗ |

**处理**:内置 `wox.py` 里包一层 `requests.get/post`,
对含 `%XX` 转义的参数值先 unquote 一次。插件代码一行不改。

```python
def _wox_fix_encoded(v):
    if not isinstance(v, str): return v
    if not re.search(r"%[0-9A-Fa-f]{2}", v): return v   # 纯文本不动
    return unquote(v)
```

判据是"值里含 `%XX` 转义",没手动编码的插件完全不受影响。

实测结果(用打包版 runtime):

| 输入 | 结果 |
|---|---|
| 测试 | Test |
| 你好 | Hello |
| 人工智能 | Artificial intelligence |
| hello | 你好 |

顺带一条:别让用户去猜。插件返回 `202` 时,我们至少能在 UI 里
校验密钥长度;但"密钥对、查询词是中文"这种组合,只有实际测试才能发现。

### macOS 对等支持

插件、计算器、图标提取在两端用的是**同一份代码**。真正需要按平台处理的只有四件事:

| 项 | Windows | macOS |
|---|---|---|
| 解释器 | `py` 优先(防商店劫持) | `python3` 优先,兜底 `/opt/homebrew/bin` |
| 运行时目录 | `<exe>/runtime` | `<.app>/Contents/Resources/runtime` |
| 子进程 PATH | 继承 | **必须补全**,`.app` 拿不到 shell PATH |
| 解压后权限 | 不需要 | 必须 `chmod +x`(zip 不保存权限位) |

#### macOS 的两个致命坑

**1. entitlements 缺项 —— 最坏失败模式**

`.app` 开 Hardened Runtime 后默认禁止一切敏感操作。插件需要:

| entitlement | 缺了会怎样 |
|---|---|
| `network.client` | 有道翻译报 `ConnectionError`(不是权限错误) |
| `allow-dyld-environment-variables` | **PYTHONPATH 被剥离**,`from wox import Wox` 报 ModuleNotFoundError |
| `automation.apple-events` | 打开文件/定位静默失败 |

**这最坑的地方**:打包脚本原来在签名失败时会"退回无 entitlements 的 ad-hoc 签名"。
结果应用能双击打开,但插件全坏,打包时只有一条黄色警告。

现在改成**硬失败**:签不上就 abort,签完还要把实际生效的 entitlements 读回来逐项检查,
缺任何一项就拒绝产出这个包。

**2. Python 子进程找不到 PATH**

双击启动的 `.app` 由 launchd 拉起,`PATH` 只有 `/usr/bin:/bin:/usr/sbin:/sbin`。
家酿的 Python 在 `/opt/homebrew/bin`,不在其中。

更麻烦的是:即使我们用绝对路径启动 Python,插件内部再 spawn 别的程序(如 `curl`)
依然找不到。所以显式补全 `PATH`:

```rust
let extra = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
cmd.env("PATH", format!("{extra}:{existing}"));
```

而且 `which python3 --version` 必须加**超时**:缺 Command Line Tools 时它会
弹 GUI 安装对话框并永久挂住,把整个插件查询卡死。

#### macOS 自检脚本

打包或装完后跑这个,提前发现"配置对但跑不起来":

```bash
./scripts/diagnose_macos.sh                    # 检查 /Applications 里的
./scripts/diagnose_macos.sh /path/to.app       # 检查指定 .app
```

它会逐项验证:

- `.app` 结构、主程序可执行
- `Contents/Resources/runtime/wox.py` 在不在
- entitlements 三项是否真的生效
- Python 解释器位置与版本
- `PYTHONPATH` 注入能否被 Python 看到
- **双重编码补丁是否生效**(中文查询的真假阳性测试)
- 已安装插件的触发词、缺哪些配置

#### macOS 打包

```bash
./scripts/package_macos.sh              # 本机架构
./scripts/package_macos.sh --universal  # arm64 + x86_64 通用二进制
```

产物:

| 文件 | 用途 |
|---|---|
| `dist/OmniLaunch.app` | 直接双击运行 |
| `dist/OmniLaunch-<ver>-macos-<arch>.dmg` | **分发给用户用这个** |
| `dist/OmniLaunch-<ver>-macos-<arch>.zip` | 兜底(CI 环境不便挂载镜像时) |

#### DMG 是怎么做的

用 macOS 自带的 `hdiutil`,不依赖 create-dmg 或 brew:

```bash
./scripts/package_dmg.sh                     # 用 dist/OmniLaunch.app
./scripts/package_dmg.sh /path/to/App.app    # 指定 .app
```

四个阶段:

```bash
hdiutil create -srcfolder STAGE -fs HFS+ -format UDRW   # 可写镜像
hdiutil attach ... -mountpoint /Volumes/OmniLaunch      # 挂载
osascript → 设置窗口布局(左边 app 右边 Applications)
hdiutil convert -format UDZO -imagekey zlib-level=9     # 压缩
hdiutil verify                                          # 校验
```

用户拿到 dmg:双击挂载 → 把 `OmniLaunch` 拖进 `Applications` → 推出镜像。

**三个容易踩的坑**:

1. **临时 dmg 不能放在暂存目录里**
   `hdiutil create -srcfolder STAGE` 会把 STAGE 里所有东西打进镜像。
   如果 tmp.dmg 也在 STAGE 里,就是"镜像包含它自己" —— hdiutil 报错
   或产出畸形镜像(体积暴涨、挂载后看不到 app)。
   必须用独立的 `WORK` 目录。

2. **不要显式指定 `-size`**
   配合 `-srcfolder` 时 hdiutil 会先建空卷再拷内容。写死 140MB 而
   .app 一旦超了就直接 `no space left`。让它自己算容量。

3. **打包前必须校验 prerequisites**
   runtime/wox.py、`network.client`、`allow-dyld-env` —— 这三项缺了,
   dmg 用户装完插件全坏。zip 用户可能因为自己解压反而"看起来正常",
   问题被掩盖。所以 dmg 脚本开头就检查,不满足直接失败。

### 为什么 C# 插件不支持

C# 插件编译成 DLL,由 .NET runtime 托管,依赖 `Wox.Plugin.dll`。
要兼容等于实现一个 Wox 主程序的 .NET 宿主 —— 工作量远超收益。

这类插件在列表里标为"不支持"并说明原因,**不静默隐藏**。
静默失败会让用户以为"装错了"。

### 容错细节

| 场景 | 处理 |
|---|---|
| `plugin.json` 带注释/尾随逗号 | 清洗后解析(网上插件常见) |
| 插件先 print 调试信息再 print JSON | 逐行倒序找最后一个合法 JSON |
| 插件卡在网络请求 | 4 秒超时后 kill |
| 插件非零退出 | 捕获 stderr 前 300 字符显示 |
| 找不到 Python | 明确提示装 Python 或设 `OMNILAUNCH_PYTHON` |
| Windows 弹黑框 | `CREATE_NO_WINDOW` |

### 一个踩过的路径 bug

```text
can't open file 'D://...//.plugin_test//test_ydt//.plugin_test//test_ydt//main.py'
```

`Command::current_dir(&p.dir)` 会让相对路径的 entry 二次拼接。
所以 spawn 前必须把 entry 转成**绝对路径**。

## 真实图标与缩略图

结果列表显示的是**从系统 Shell 提取的真实图标**,不是按扩展名生成的色块:

- `.exe` / `.lnk` → 目标程序自己的图标(记事本就是笔记本)
- 图片 → 内容缩略图(保持宽高比)
- 视频 → 首帧缩略图
- 目录 → 系统文件夹图标
- 文档 → 注册的文档类型图标

### 为什么必须走 Shell

图标可能来自四个地方,自己解析覆盖不全:

| 来源 | 例子 | 自己解析能覆盖吗 |
|---|---|---|
| exe 内嵌资源 | `.lnk` 指向的程序 | 部分(要解 PE 的 `.rsrc`) |
| 系统图标库 | `shell32.dll` 按索引 | 不能(要遍历资源表) |
| 注册表 `DefaultIcon` | 各种文件关联 | 能 |
| 应用注册的缩略图提供者 | Office / PDF / 视频解码器 | 不能 |

`SHGetFileInfoW` + `IShellItemImageFactory` 一行把四种全包了。

### 三个踩过的坑

**1. COM 未初始化** —— `SHCreateItemFromParsingName` 返回 `E_INVALIDARG`,
`SHGetFileInfoW` 返回 0。两个都不报明确错误,表现就是"什么都拿不到"。
必须先 `CoInitializeEx`。

**2. 正斜杠路径** —— Shell API 只认反斜杠。`C:/Windows/notepad.exe`
会让两个 API 全部失败。索引里的路径可能来自任何地方,
所以在入口统一 `normalize_path`。

**3. 从已移空的 fragment 查节点** ——

```js
el.results.replaceChildren(frag);        // 子节点被移入 DOM,frag 空了
loadIcons(frag.querySelectorAll(...));   // 返回空列表 → 图标永不加载
```

必须从 `el.results` 查。

### 性能

缩略图很贵(解码 jpg/png,视频还要抽帧),所以:

- **缓存**:按 `路径+尺寸` 缓存,用 `mtime+size` 判失效,上限 2048 条
- **异步**:`file_icon` 走 `spawn_blocking`,不阻塞 Tauri runtime
- **不阻塞渲染**:先显示占位符,图标到了替换上去
- **目录不做缩略图**:资源管理器那种文件堆叠预览代价高、辨识度差

### macOS 实现

| 场景 | API |
|---|---|
| 图片/视频/PDF | `QLThumbnailGenerator` |
| 文件/App 图标 | `NSWorkspace.iconForFile` |

PNG 编码在 `platform/png.rs`,两个平台共用 —— 手写编码器,
存储模式 deflate(图标只有几十 KB,引压缩库省不下什么,但会让二进制大 1MB)。

## macOS 版本

代码已完整实现,构建与使用见 **[docs/MACOS.md](docs/MACOS.md)**。

```bash
# 在 Mac 上
./scripts/package_macos.sh              # 本机架构
./scripts/package_macos.sh --universal  # arm64 + x86_64 通用二进制
```

### 这次修掉的四个 macOS 专属 bug

移植代码"能编译"不等于"能用"。逐个排查发现:

1. **`CGEventTap` 层级写错** —— 代码里写 `kCGSessionEventTap = 1`,
   而文件头注释明明说"用 `kCGHIDEventTap`,位置最靠前"。
   Session 层靠后,**系统快捷键会先吃掉按键**,很多应用里 CapsLock 组合键完全无效。
   已改为 `kCGHIDEventTap = 0`,注入也走同一层。

2. **`execute` 不处理 `Sequence`/`DeleteLine`** —— 状态机产出 `DeleteLine`,
   执行层只认 `SendKey`,于是 Caps+Backspace 在 macOS 上**完全无效**。
   改为复用 `caps_layer::expand()`,与 Windows 同一套逻辑。

3. **keycode 表漏了 N、M、Comma、Period 和全部 F 键** ——
   `N` 是"下一行"的键,漏了就是"按了没反应"。
   这个 bug 是被新写的跨平台测试当场抓出来的。

4. **`bundle.macOS.entitlements` 指向不存在的文件** ——
   macOS 打包会直接中断,错误信息是 `failed to read entitlements`,
   很难一眼看出是路径问题。已补文件并加测试。

### 为什么把 keycode 表抽成独立模块

`macos_hook.rs` 整个文件被 `cfg(target_os = "macos")` 门控,
在 Windows 上**一行都不会编译**,里面的测试自然也不会跑。

所以 `hotkey/macos_keys.rs` 刻意**不门控平台** —— 它是纯数据 + 纯函数,
在 Windows 上也能编译和测试。这样 macOS 特有的映射错误能在提交阶段
就被发现,不用等到 Mac 上构建失败(反馈周期几分钟)。

同一个思路:`tests/cross_platform.rs` 校验打包配置(图标存在性、
entitlements 路径、最低系统版本、窗口 flags),全部跨平台可跑。

### 无法在 Windows 上构建 macOS 版

`tauri` 的 C 依赖需要 macOS SDK。交叉编译要 osxcross 之类工具链,
维护成本远超收益。macOS 构建必须在 Mac 上进行。

但**核心库可以交叉验证**:

```bash
cargo check -p omnilaunch-core --target aarch64-apple-darwin   # 通过
```

拼音表、倒排索引、搜索算法这一整块完全可移植,已在 Windows 上验证交叉编译通过。

## 零外部依赖

OmniLaunch 是**自包含**的。不需要安装或运行 Wox、Everything、CapsLock+
中的任何一个 —— 它们只是设计灵感来源,不是运行时依赖。

| 能力 | Wox / Everything / CapsLock+ 的做法 | OmniLaunch 的做法 |
|---|---|---|
| 文件索引 | Everything 常驻服务建 NTFS 索引 | 自己遍历 + 落盘缓存 + USN 增量 |
| 搜索 | Everything IPC | 自建倒排索引优先，Windows 索引未命中时可选调用 Everything IPC |
| 全局热键 | Wox 自己注册 | `RegisterHotKey` 自建 |
| CapsLock 层 | CapsLock+ 装钩子 | `SetWindowsHookExW(WH_KEYBOARD_LL)` 自建 |

实测验证:把 Everything 和 Wox 进程全部结束后启动 OmniLaunch,日志如下,
索引/热键/钩子全部正常,且**一次都没提到 Everything**(因为它没在运行):

```
索引后端: Windows 原生遍历 + USN Journal 增量
全局热键已注册: Alt+Space
已加载 22 条 CapsLock 绑定
键盘钩子已安装: HHOOK(0x1e790ef5)
索引缓存命中: 2244481 条,355.7 MB
USN watcher 启动,监听根: ["C://", "D://"]
```

### 为什么不做"借用 Everything 索引"的优化

看着很划算:Everything 已经建好 NTFS 索引,白拿多好。但代价是:

- 用户必须先装 Everything,安装门槛凭空抬高;
- Everything 升级改 IPC 协议,搜索直接不可用;
- 被杀软拦消息、被关掉、被卸载,都会连带把功能搞挂;
- 每个用户机器上的 Everything 版本/配置都不同,问题无法复现。

Everything 是可选后备，不是运行前置条件。没有它或 IPC 不可用时，OmniLaunch 继续使用自建索引。
`omnilaunch/tests/no_external_deps.rs` 覆盖不拉起第三方程序、自建索引确定选择和 IPC 后备条件。

白名单里只允许系统自带工具:`explorer` / `open` / `xdg-open`(在文件管理器中定位)
和 `mdfind`(macOS 自带的 Spotlight CLI,系统组件)。

### 自动更新

设置 → 关于 → 检查更新会验证签名并在用户确认后安装。构建 updater 包前设置
`TAURI_SIGNING_PRIVATE_KEY_PATH` 指向 Tauri 私钥。私钥不要提交到仓库，发布机应使用
受保护的密钥存储。发布脚本只发布已签名的 Windows NSIS 与 macOS app 更新包，
并生成 `latest.json`。此更新通道适用于 updater 已启用的安装包。

## 索引缓存

全盘扫描 224 万条目要 8.5 秒,加上建索引共 10 秒。启动器每次开机等 10 秒是灾难。
所以索引会**落盘缓存**:

```
首次启动:扫描 8.5s → 建索引 1.9s → 写缓存 356MB
之后启动:读缓存 1.8s → 立即可搜
```

格式是**二进制**不是 JSON:224 万条 JSON 约 900 MB、解析 8 秒以上,
二进制版 356 MB、1.8 秒。

设计要点:

- **只存 name 与 path**,`parent` 由 path 推导。三个字段全存时缓存 553 MB,
  砍掉冗余的 parent 后降到 356 MB。
- **配置指纹校验**:根目录、排除项、隐藏文件开关任何一项变了,缓存自动失效重建。
  否则用户会看到「我加了排除项却不生效」。
- **损坏即丢弃**:magic / 版本 / 长度任一不符都返回 `None`,静默回落到全量扫描。
  索引是可再生的,不值得为它做兼容迁移,更不该因为缓存坏了就启动失败。
- **临时文件 + rename 落盘**:断电或强杀不会留下半截文件。

点「重建索引」会先删缓存,保证真的重扫——否则会立刻命中缓存、按钮看起来像坏的。

## 窗口架构

两个独立窗口,不是一个页面里的两个区域。这不是可选项:

| 窗口 | 尺寸 | 边框 | 行为 |
|---|---|---|---|
| `main`(启动器) | 720×460 | 无边框、透明、置顶 | 失焦即隐藏,`Esc` 关闭 |
| `settings`(设置) | 800×660 可缩放 | 系统标题栏 | 独立存活,可最小化 |

为什么必须分开:启动器有「失焦即隐藏」逻辑。设置页如果塞在同一个窗口里,
用户在设置项上点一下别处,整个设置界面就消失了。而且 720×460 的浮层
放不下配置表单。

对应文件:`ui/index.html`(启动器)+ `ui/settings.html`(设置),
两个页面各自引用自己的脚本,不共享状态。

> **踩坑记录**:`.panel { display: flex }` 的优先级高于浏览器默认的
> `[hidden] { display: none }`,导致 `hidden` 属性完全失效,
> 两个区域叠在一屏渲染。修法是 `[hidden] { display: none !important }`。
> 这条规则现在由 `omnilaunch/tests/ui_contract.rs` 钉死。

## 目录结构

```
omnilaunch-core/          # 无 GUI 依赖,可独立测试
  src/index/mod.rs        #   列式索引 + 排除规则预编译
  src/search.rs           #   三级预过滤 + 廉价打分 + Skim 收尾
  src/pinyin_table.rs     #   20992 汉字的拼音首字母表(23 KB 常量)
  src/plugin/mod.rs       #   插件协议 + 触发词路由
  tests/perf.rs           #   100 万条目基准(带断言,CI 跑)

omnilaunch/               # Tauri 外壳
  src/platform/           #   Windows / macOS / Linux 索引后端
  src/hotkey/             #   CapsLock 状态机 + 三平台钩子
  src/commands.rs         #   前端命令
  src/config.rs           #   TOML 配置(坏文件自动备份不算崩)

ui/                       # 无框架、无构建步骤
  index.html              #   启动器浮层
  settings.html           #   设置窗口(独立)
  src/style.css
  src/launcher.js         #   启动器逻辑
  src/settings.js         #   设置页逻辑
  src/util.js             #   共用纯函数(转义/高亮/格式化)

scripts/
  gen_pinyin_table.py     # 从 pypinyin 字典生成拼音表
  gen_icons.py            # 生成 png/ico/icns(不依赖 PIL/ImageMagick)
  verify_ui.mjs           # 无头 Chrome 验证两个页面不串渲染
```

---

## 构建

```bash
# 依赖
rustup target add ...      # 按需
# Linux 额外需要:libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev

cargo test -p omnilaunch-core          # 28 个单测
cargo test -p omnilaunch-core --release --test perf -- --nocapture   # 基准
cargo build -p omnilaunch --release    # 打应用
```

---

## CapsLock 层:为什么改了配置不生效

用户报「capslock+a/b/e/f 不能移动光标」。三个问题叠在一起:

### 1. 钩子硬编码了默认绑定,完全不读配置

`windows_hook::install()` 里写的是 `CapsLayer::with_defaults()` ——
**一个硬编码的 Vec**。用户在 `config.toml` 里写 `[caps.bindings]` 再多也没用,
那份配置从来没被读过。

这是最典型的一类错误:配置项存在、能解析、能序列化、有默认值,
唯独**没有接到消费端**。所有测试都绿,因为没人测"改配置是否影响行为"。

修法:`install_caps_layer` 接收 `bindings` 参数,
`CapsLayer::from_config()` 在安装时一次性解析成 `Vec<(Key, Action)>`。
钩子回调里只查 Vec,不碰配置锁 —— 回调必须 O(1) 且零分配。

### 2. 默认键位把光标拱手让给了窗口管理

旧默认表:

| 键 | 旧行为 | 问题 |
|---|---|---|
| `a` | 无 | 行首空缺 |
| `b` | 无 | 左移空缺 |
| `e` | **窗口右半屏** | 被占用,行尾做不了 |
| `f` | 无 | 右移空缺 |

新默认表**光标优先**。用户在编辑器里最高频的是移动光标,不是摆窗口:

| 键 | 行为 | 来源 |
|---|---|---|
| `a` | 行首(Home) | readline `^A` |
| `e` | 行尾(End) | readline `^E` |
| `b` | 左移一字符 | readline `^B` |
| `f` | 右移一字符 | readline `^F` |
| `h/j/k/l` | 四方向 | Vim |
| `w` / `q` | 按词右/左移(Ctrl+←/→) | — |
| `r/t/y/n` | 窗口左半/右半/最大化/居中 | 让位给光标 |
| `u/i/o/p` | Home/End/PageUp/PageDown | — |

两套方向键并存(`a/b/e/f` 与 `h/j/k/l`)不冗余:
前者是终端用户的肌肉记忆,行内移动一步到位;后者四方向齐全。

### 3. `SendInput` 返回值被丢弃

远程桌面(UU/ToDesk/向日葵)或目标进程以管理员权限运行时,
`SendInput` 会被 UIPI **静默拦截**,返回的写入数小于请求数。
原代码丢弃了返回值,于是"没发出去"和"发了但无效"在日志里一模一样。

现在会明确告警:

```text
SendInput 只写入了 0/2 个事件:目标窗口可能以更高权限运行,
或被远程桌面会话限制。按下的键不会有任何效果。
```

如果远程会话下看到这条日志,解决办法是让 OmniLaunch 与目标程序
运行在同一权限级别(都以管理员运行,或都以普通用户运行)。

### 配置迁移

`config_version` 升到 3。旧配置(空的 `[caps.bindings]` 或 v2 默认键位)
会自动补齐 `a/b/e/f` 并迁移窗口键位。迁移**只覆盖仍是旧默认值的键**,
用户显式改过的不动。

## 两个隐蔽的下标 / 参数类 bug

这两个 bug 都不会让程序崩溃,但都让核心交互失效,且**日志里看不出原因**。

### 1. `Ranked` 缺 `is_dir` → 报 "missing required key isDir"

前端写的是 `invoke("open_result", { path, isDir: r.is_dir })`。
但 `Ranked` 结构体当时**没有 `is_dir` 字段**,于是 `r.is_dir` 是 `undefined`。

关键机制:`JSON.stringify({ isDir: undefined })` 会得到 `{}` ——
**值为 undefined 的键被整个丢掉**。后端于是收到 `{ path }`,报:

```text
invalid args `isDir` for command `open_result`: missing required key isDir
```

这句报错把人引向"参数名写错了",而真实原因是**数据侧压根没这个字段**。
这类错位骗得过编译器、骗得过 review,只有把序列化结果打出来对比才发现。

`omnilaunch-core/tests/search_contract.rs` 现在锁死契约:
前端读的每个字段,序列化结果里必须存在。

### 2. keydown 双注册 → 方向键一下跳两格

同一份 handler 同时挂在 `window` 的**捕获阶段**和 `document` 的**冒泡阶段**:

```js
window.addEventListener("keydown", onKeyDown, true);   // 捕获:先触发
document.addEventListener("keydown", onKeyDown);       // 冒泡:再触发
```

看起来像"双保险",实际是**双倍执行** —— 按一下 ↓ 移动两格。
现在只在 window 捕获阶段注册一次,并加了 `stopPropagation`。

顺带修的两个体验问题:
- 方向键到边界不再循环(循环会让"到底了"不可感知);
- Enter/Tab 加 250ms 防抖(按住不放会连续打开十几个文件)。

## `window.__TAURI__` 与 withGlobalTauri

这个 UI 刻意**不引打包器**(没有 node_modules、没有 vite),直接用原生 ES module
加 `window.__TAURI__` 全局对象调后端。而 `withGlobalTauri` 正是 Tauri 决定
是否注入这个全局对象的开关。

配错了会怎样 —— 这是本项目最阴险的一个坑:

- 页面 HTML/CSS **完全正常渲染**,看起来软件启动了;
- 所有 `invoke` 恒失败,数据全是 `—`,点什么都没反应;
- 前端把异常吞进空 catch,界面永远停在「正在加载」,用户完全无从判断。

**静默失败伪装成加载中**,比直接崩溃难查十倍。

三道防线,任何一道都能拦住它:

1. **构建期断言**(`omnilaunch/build.rs`):`withGlobalTauri` 不是 `true`
   就直接 panic,连编译产物都不给你。配置错根本流不到用户手里。
2. **前端自检**(`launcher.js` / `settings.js`):启动时检查 `window.__TAURI__`,
   缺失就显示「后端桥接不可用」并给出排查方向,不再假装加载中。
3. **契约测试**(`frontend_contract.rs`):
   - 配置里 `withGlobalTauri` 与代码是否依赖全局对象必须一致;
   - 前端每个 `invoke("xxx")` 都必须在 `generate_handler!` 里注册过
     (打错字或漏注册,编译期看不出来)。

## 设置页为什么点不动(Esc 也关不掉)

三个独立故障叠在一起,表现却都是「界面像死了」,很容易误判成一个 bug:

1. **顶层解构 `window.__TAURI__.core`** — 桥接晚到一步,模块求值抛错,
   后面所有 `addEventListener` **一行都不会执行**。标签点不动、按钮没反应、
   Esc 无响应,全是因为这个。
   修法:可选链探测 + 降级 Promise,让 DOM 交互先全部挂上。

2. **设置窗口没在 capabilities 里授权** — `invoke` 被 ACL 静默拒绝,
   按钮看起来能点但毫无效果。日志里也不报错。
   修法:`"windows": ["main", "settings"]`。

3. **Windows 前台锁** — 无边框浮层靠 `SetForegroundWindow` 拿焦点,
   但该调用受前台锁限制,非前台进程调用会被**静默忽略**。
   结果:窗口显示了,但键盘输入全丢,Esc 收不到。
   修法:`AttachThreadInput` 挂到前台线程输入队列(Windows 文档记载的合法用法),
   再叠一次 WebView 层 `focus()`,并给输入框加多轮焦点重试。

`omnilaunch/tests/frontend_contract.rs` 把这三条都钉成了测试。

## 踩过的坑(给后续维护者)

1. **`rfd` 的 gtk-sys 冲突**:`tauri-plugin-dialog` 默认特性会拉 `rfd` 0.16 →
   `gtk-sys` 0.18,和 tauri 2.13 的 `gtk` 0.19 都 `links = "gtk-3"`,
   **Cargo 直接拒绝解析整个依赖图**。修复:`default-features = false`。

2. **`inner.len()` 在插入循环里 = O(n²)**:这个 bug 让 100 万条目 rebuild
   从 1 秒变成 1300 秒。删墓碑让 `len()` 必须扫描,所以循环里要用
   `capacity_used()`。现在代码里留了注释。

3. **Rust 字符串字面量的 `\` 续行会吞缩进**:生成代码时用 `concat!` + 逐块字面量,
   不要用 `b"\` 续行,否则表里会混进空格和换行。<sup>导致过 20992 → 21268 的长度错位。</sup>

4. **`SendInput` 不能在键盘钩子调用栈里同步调用**:钩子等输入队列清空,
   注入的按键在排队,直接死锁。必须丢到工作线程。

5. **拼音表不能取「并集最低位」字母**:「信」= `xìn,shēn`,取低位得到 `s`,
   用户敲 `wx` 搜不到「微信」。必须取字典第一位读音。

---

## 里程碑

- [x] **M1** 核心索引 + 搜索 + CAPSLOCK 状态机 + Windows 钩子
- [x] **M2** Everything IPC 查询回放、USN Journal 监听与索引协调刷新
- [x] **M3** 插件独立进程、超时控制与全局并发限制
- [x] **M4** 内置 Wox Python 兼容运行时
- [x] **M5** 剪贴板历史、跨平台应用扫描与启动
- [x] **M6** 开机自启设置、签名更新检查与安装

---

MIT
