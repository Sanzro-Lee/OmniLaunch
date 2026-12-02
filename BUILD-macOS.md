# 在 macOS 上构建 OmniLaunch

这个包包含全部源码与构建脚本。

## 前置

```bash
# 1. Xcode 命令行工具(提供 cc / clang)
xcode-select --install

# 2. Rust
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
# 装完重开终端,或 source "$HOME/.cargo/env"
```

Node.js 只在你要重新构建前端时需要 —— 源码里已带入编译好的 UI 资源,
直接用即可。

### 如果 `cc` 报 "You have not agreed to the Xcode license agreements"

说明 `/Applications/Xcode.app` 已装但许可未同意。此时 `/usr/bin/clang`
这个 shim 会拒绝链接,`cargo build` 会在**任何** C 依赖的 build script 上
失败(`error: linking with 'cc' failed: exit status: 69`)。

正规做法是 `sudo xcodebuild -license accept`(要输密码)。
无法 sudo 时可以绕开 shim —— **直接用 CLT 内的 clang 并显式指定 sysroot**,
这条路径不触发许可检查:

```bash
# 建两个同名包装器,放到 PATH 最前面
mkdir -p .build-tools
CCC=/Library/Developer/CommandLineTools/usr/bin/clang
SDK=/Library/Developer/CommandLineTools/SDKs/MacOSX26.5.sdk

for n in cc clang; do
cat > .build-tools/$n <<EOF
#!/bin/sh
exec $CCC -isysroot $SDK -mmacosx-version-min=11.0 "\$@"
EOF
chmod +x .build-tools/$n
done

export PATH="$HOME/.cargo/bin:$PWD/.build-tools:$PATH"
./scripts/package_macos.sh
```

`ls /Library/Developer/CommandLineTools/SDKs/` 选一个实际存在的版本替换
`MacOSX26.5.sdk`。注意 `-isysroot` 必须显式给,因为 `xcrun --show-sdk-path`
同样会被许可检查挡住,rustc 拿不到默认 SDK 路径。

同理,`xcrun` 相关的 warning(`failed running "xcrun" "--sdk" "macosx"`)
是无害的 —— 它只影响 `LC_BUILD_VERSION` 里记录的 SDK 版本号。

## 构建

```bash
chmod +x scripts/*.sh          # 从 zip 解压常见丢失可执行位

./scripts/package_macos.sh                 # 本机架构
./scripts/package_macos.sh --universal     # arm64 + x86_64 通用二进制
```

产物在 `dist/`:

| 文件 | 用途 |
|---|---|
| `OmniLaunch.app` | 直接双击 |
| `OmniLaunch-<ver>-macos-<arch>.dmg` | 分发给用户 |
| `OmniLaunch-<ver>-macos-<arch>.zip` | 兜底 |

## 打包后自检(重要)

```bash
./scripts/diagnose_macos.sh dist/OmniLaunch.app
```

逐项验证插件链路:

- `.app` 结构、`Contents/Resources/runtime/wox.py`
- entitlements(`network.client` / `allow-dyld-env` / `apple-events`)
- Python 解释器位置
- PYTHONPATH 注入是否被 Python 看到
- URL 双重编码补丁(中文查询的关键)
- 已装插件状态

任何一项 ✗ 都意味着插件功能会坏,按提示修。

## 首次运行

1. 双击 dmg,把 OmniLaunch 拖进 Applications
2. 若提示「无法验证开发者」:
   系统设置 → 隐私与安全性 → 找到 OmniLaunch 点「仍要打开」
3. 必须在「系统设置 → 隐私与安全性 → 辅助功能」里勾选 OmniLaunch
   (不勾的话 CapsLock 组合键完全无反应,且不会有任何报错)
4. 按 Alt+Space 呼出搜索框

## 装插件

设置 → 插件 → 填目录路径 → 安装 → 点「配置」填密钥。

联网插件需要 Python 与 requests:

```bash
brew install python3
pip3 install requests
```

### 有道翻译插件必须打补丁

上游 `Wox_Plugin_YouDaoTranslation` 有两处 bug,会直接表现为
「错误代码: 411」或一片空白:
```bash
./scripts/patch_youdao_plugin.sh
```

**根因**:`payload = {'q': parse.quote(text), ...}` 先把中文编码,
`requests` 拼 query string 时**再编码一次**,变成 `%25E6%25B5...`。
有道收到乱码匹配不到词条,返回 `errorCode: 202`(空结果的"成功")。
签名用的是原文,所以 `q` 也必须原样传 —— 编码交给 requests 做。

另外 `timeout=1` 太短(跨境 + TLS 常超 1 秒),一并放宽到 5 秒。

脚本是幂等的,重复运行只提示「无需修改」。**重新安装插件会覆盖
`main.py`,装完重跑一次即可。**

自测:

```bash
cd ~/Library/Application\ Support/OmniLaunch/plugins/Wox_Plugin_YouDaoTranslation-master
PYTHONPATH=/Applications/OmniLaunch.app/Contents/Resources/runtime \
  /opt/anaconda3/bin/python3 main.py \
  '{"method":"query","parameters":["hello"],"proxy":{}}'
# 期望: {"result": [{"Title": "你好 ", "SubTitle": "翻译结果", ...}]}
```

### 插件报「错误代码 411」(时不时出现)

**411 是有道服务端的限流码,不是签名错误。**

实测本机 key 的配额(间隔 0.5s 连续 30 次):

```
1:0 2:0 3:0 4:0 5:0 6:0 7:411 8:411 9:411 10:411
11:0 ... 16:411 ... 20:0 ... 25:411 ...
```

**每 6 次成功就有 4 次 411,周期约 10 秒** —— 配额约
**6 次 / 10 秒 = 0.6 次/秒**。

而启动器原来对**每个按键**都起一个插件子进程(去抖只有 25ms),
`ydt 你好世界` 直接打 6 个请求,必然撞墙。表现就是
"时不时报 411",换个词又好了。

典型误判:去改签名算法、改 `q` 截断方式、改 `len()` 与字节数 ——
**全都无效**,因为请求根本没被服务端接受。

修法分两层:

**前端(`ui/src/launcher.js`)** —— 插件查询独立去抖 400ms,
打字过程中不发请求,停下来才查一次。这是最有效的一层:
请求数从"每按键一次"降到"每次停顿一次"。

**插件(`main.py`)** —— 令牌桶 + 结果缓存:

| 参数 | 值 | 依据 |
|---|---|---|
| `_BURST` | 5 | 一次突发最多 5 次,留余量 |
| `_REFILL` | 1.6s | 0.63 次/秒,对齐实测配额 |
| `_COOLDOWN` | 3.0s | 命中 411 后清空桶再等 |
| `_CACHE_TTL` | 300s | 同词 5 分钟内直接返回 |

桶里有令牌就**零延迟**通过;桶空才阻塞等待。实测:

```
8 次查询(间隔 0.5s):7 次在 0.2s 内返回,第 8 次等 3.25s 后成功
```

宿主插件超时从 4 秒放宽到 8 秒,给补桶等待留出空间。

验证:

```bash
cd ~/Library/Application\ Support/OmniLaunch/plugins/Wox_Plugin_YouDaoTranslation-master
rm -f ~/.omnilaunch_ydt.*
for w in 测试 hello 苹果 世界 学习 工作 朋友 时间; do
  PYTHONPATH=/Applications/OmniLaunch.app/Contents/Resources/runtime \
    /opt/anaconda3/bin/python3 main.py "{\"method\":\"query\",\"parameters\":[\"$w\"],\"proxy\":{}}"
  sleep 0.5
done
# 期望:8 个全部返回翻译结果,没有 411
```

### 插件报「退出码 69: You have not agreed to the Xcode license」

**这说明宿主选错了解释器,不是插件的问题。**

`/usr/bin/python3` 是 Xcode CLI 的 shim,Xcode 许可未同意时执行即退出 69。
插件代码一行都还没跑到。

根因在 `find_python` 与 `run_rpc` 的**PATH 不一致**:

1. `find_python` 在主进程里用 `which("python3")` 验证 —— 主进程 PATH 来自
   launchd,里面含 `/opt/anaconda3/bin`,所以验证通过,返回**裸命令名 `"python3"`**;
2. `run_rpc` spawn 子进程时覆盖了 PATH,顺序是
   `/opt/homebrew/bin:/usr/local/bin:/usr/bin:...` —— **`/usr/bin` 排在
   anaconda 前面**,于是子进程里的 `"python3"` 解析到 `/usr/bin/python3`。

本进程验的是 A,子进程跑的是 B。这就是"日志全对、行为全错"。

修法(两处):

- `find_python` 返回**绝对路径**(新增 `resolve_abs`),不再返回裸命令名;
- 子进程 PATH 改为 **父进程路径保序在前**,FALLBACK 只补缺,不抢位。

另外 `find_python` 现在会**收集全部可用候选**,优先选装了 `requests` 的那个
(新增 `has_requests`)。否则可能选中 WorkBuddy/pyenv 自带的最小 Python,
插件报 `ModuleNotFoundError: requests`——比"找不到 Python"更难懂。

验证:

```bash
RUST_LOG=debug /Applications/OmniLaunch.app/Contents/MacOS/OmniLaunch 2>&1 \
  | grep -E "选中 Python|找到可用的 Python|插件执行"
# 应看到: 选中 Python(已装 requests): /opt/anaconda3/bin/python3
```

## Dock 里出现 OmniLaunch 图标

启动器应该常驻菜单栏、**不占 Dock**。`Info.plist` 里有
`LSUIElement = true`,但**光靠 plist 不够** —— Tauri 创建窗口 /
激活应用时会把 activation policy 拉回 `Regular`,Dock 里就会冒出图标。

所以 `setup` 里必须显式设置:

```rust
#[cfg(target_os = "macos")]
{
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);
}
```

`Accessory` 是 macOS 原生语义:"有 UI 但不算普通应用" ——
不出现在 Dock、不出现在 Cmd+Tab,但窗口、键盘输入、托盘图标都正常。

验证:

```bash
lsappinfo list | grep -A 3 '"OmniLaunch"' | grep type=
# 期望: type="UIElement"
# 若显示 ForegroundApplication,说明策略没生效
```

注意:改完必须重新打包,**旧进程不会自动退出**,
装之前先 `pkill -f "OmniLaunch.app/Contents/MacOS"`。

## 排错

| 现象 | 原因 |
|---|---|
| 按 Alt+Space 没反应 | 没给辅助功能权限 |
| `ModuleNotFoundError: wox` | `Resources/runtime/wox.py` 缺失,重跑 package_macos.sh |
| `ConnectionError` | entitlements 缺 `network.client` |
| 中文查询 `errorCode: 202` | 双重编码补丁没生效,跑 diagnose_macos.sh |
| `ModuleNotFoundError: requests` | `pip3 install requests` |
| 链接报 `exit status: 69` + Xcode 许可 | 见上文「如果 cc 报许可未同意」 |
| 签名报 `AMFIUnserializeXML: syntax error` | entitlements.plist 里有 XML 注释。`plutil -lint` 会放行,但 `AMFIUnserializeXML` 不认,必须用纯键值 plist |

## 已修的问题(源码级)

这三处会让 macOS 从源码构建直接失败,已在本包内修好:

| 位置 | 问题 |
|---|---|
| `omnilaunch/src/platform/mod.rs` | `mod windows;` 少了 `#[cfg(target_os = "windows")]`,导致 macOS 上把 `windows::` 当外部 crate 找,报 `could not find windows in os`。同一行的 `windows_icons` 还叠了 `#[cfg(windows)]` + `#[cfg(target_os=...)]` 两个门,冗余。 |
| `omnilaunch/src/hotkey/macos_hook.rs` | `use core_foundation::runloop::CFRunLoop;` —— 该 crate 不在依赖里,而且这个导入根本没用到(`run_loop` 自己写了 FFI)。另外 `*mut c_void` 不是 `Send`,直接 move 进 `thread::Builder::spawn` 报 `E0277`,改为用 `usize` 中转。 |
| `omnilaunch/src/platform/macos_icons.rs` | `objc2::foundation::CGSize` —— objc2 0.6 已移除这层再导出。改为本地 `#[repr(C)]` 定义 + `Encode` 实现(编码 `{CGSize=dd}`),因为 `objc2-core-foundation` 不是直接依赖。 |
| `omnilaunch/entitlements.plist` | 原文件带大段中文 XML 注释,`codesign` 的 `AMFIUnserializeXML` 解析失败。改为纯键值 plist(注释内容移到本文件说明)。 |
| `scripts/*.sh` | 版本号解析把 `version.workspace = true` 当字符串,产出 `OmniLaunch-version.workspace = true-macos-arm64.dmg`。改为只匹配带引号的字面版本,回落到根 `Cargo.toml`。 |
| `omnilaunch/src/platform/macos.rs` | Spotlight 查询式用了 `kMDItemFSName == '*'`,在 macOS 26 上恒返回 0 行。`available()` 只看退出码(空结果也是 0),于是误判可用,首次扫描写入 count=0 的索引,UI 永远停在「正在建立索引…」。改为裸 `*` 全字段通配 + 按条数判定可用性(阈值 100)。 |
| `omnilaunch/src/state.rs` | 后端返回 0 条时被当成功,落下空缓存。改为返回 `BackendUnavailable` 错误,让 UI 显示「索引失败:…」而不是伪装成"加载中"。 |
| `omnilaunch/src/platform/macos_icons.rs` | **图标提取导致 SIGABRT 崩溃**(详见下节)。四处叠加问题:QuickLook 回调类型错、`initWithBitmapDataPlanes:` 被当类方法、多线程并发进 AppKit、NSException 穿透 Rust 栈帧。 |
| `omnilaunch/Cargo.toml` | `objc2` 未开 `exception` 功能,`catch` 不可用,NSException 直接让进程 abort。改为 `features = ["exception"]`。 |
| `omnilaunch/src/platform/macos.rs` | **搜不到任何应用**。`mdfind` 不返回 `.app` bundle(实测 `/Applications` 下 50 个 `.app`,mdfind 返回 **0** 个)—— 启动器最核心的用途直接失效。改为在 Spotlight 结果之外补一轮应用枚举(见下节)。 |

### 搜不到应用程序(mdfind 不返回 .app)

Spotlight 的 `mdfind '*'` 只返回**被索引的文件**,`.app` 是 bundle 目录,
被整体跳过。实测:

```bash
ls -d /Applications/*.app | wc -l     # 50
mdfind -onlyin /Applications '*' | grep -c '\.app'   # 0
```

所以**不能只靠 mdfind**。`SpotlightBackend::full_scan` 现在做两轮:

1. `mdfind` 取文件(维持原有速度优势);
2. `collect_apps()` 直接枚举标准应用目录,捡回 bundle:
   `/Applications`、`/System/Applications`、`~/Applications`
   (以及两个 `Utilities` 子目录),深度限 2 层
   (覆盖 `Foo.app` 与 `Vendor/Foo.app`),**不进入 bundle 内部**
   (否则 `Contents/MacOS/Foo` 会污染结果并让条目数翻几倍)。

两轮结果用 `HashSet<String>` 按路径去重,避免同名条目出现两次
(某些系统 mdfind 确实会返回 .app)。

验证:清索引重启后,索引里 `.app` 条目从 4 条变成 113 条,
与本机实际顶层应用数量一致(0 缺失)。

### 排错:搜不到应用

```bash
# 索引里有多少 .app
python3 -c "
import struct
d=open('$HOME/Library/Caches/OmniLaunch/index.bin','rb').read()
print('.app 出现', d.count(b'.app'), '次')"

# 索引是否包含某个应用
strings ~/Library/Caches/OmniLaunch/index.bin | grep -c 'Safari.app'
```

若 `.app` 计数只有个位数,说明应用枚举没生效 —— 检查
`app_dirs()` 里的路径在这台机器上是否存在,或应用装在非标准目录
(如 `/opt/apps`),那种情况需要手动加进 `config.toml` 的 `index.roots`。

### 图标提取 SIGABRT 崩溃(Thread 40 abort)

崩溃报告特征:

```
Exception Type:  EXC_CRASH (SIGABRT)
Triggered by Thread: 40  tokio-rt-worker
Application Specific Information: abort() called
```

同时几十个 `tokio-rt-worker` 卡在 `objc_msgSend` / `_CF_forwarding_prep_0`
/ `__psynch_mutexwait`。

根因是 `macos_icons::icon_png` 链路上的**四个叠加缺陷**,任何一个都致命:

**1. 多线程并发进入 AppKit。**
前端对每条搜索结果并行 `invoke("file_icon")`(最多 30 条),
Tauri 的 `spawn_blocking` 把它们摊到多个 tokio worker,
于是多个线程同时给 `NSWorkspace` / `NSImage` / `NSColorSpace` 发消息。
这些对象不是线程安全的。

修法:所有提取串行化,并固定在一个专用后台线程上跑
(`ICON_TX` 派发 + `autoreleasepool`)。

**2. QuickLook 回调参数类型错。**
`generateBestRepresentationForRequest:completionHandler:` 的回调参数
是 `QLThumbnailRepresentation`,**不是** `NSImage`。原代码直接对它发
`setSize:` → `-[QLThumbnailRepresentation setSize:]: unrecognized selector`。

**3. NSException 穿透 Rust 栈帧。**
这条异常发生在 QuickLook 自己的 libdispatch 队列上,不在调用方的
catch 作用域内 → `libc++abi: terminating due to uncaught exception`
→ `abort()`。也就是说**即使把类型改对也救不回来** —— 异常不在我们线程上。

修法:不再用 QuickLook。`NSWorkspace.iconForFile:` 是同步纯 AppKit,
对启动器场景够用(用户要的是"一眼认出是什么文件",不是视频首帧)。
`objc2` 开启 `exception` 功能,`catch_appkit` 包住每一处 AppKit 调用。

**4. `initWithBitmapDataPlanes:` 被当成类方法。**
`msg_send![rep_cls, init...]` 会去找 `+[NSBitmapImageRep init...]`。
必须拆成 `alloc` + `init` 两步。

另外把逐像素 `colorAtX:y:`(256×256 要 39 万次 objc 调用,
每条还重新取一次 `+sRGBColorSpace`)换成
`NSBitmapImageRep` + `NSGraphicsContext` 一次成型 + 读 `bitmapData`。

**验证结果**(独立压测程序,16 线程 × 200 轮真实提取):

```
成功 3200/3200, 耗时 414ms —— 未崩溃
```

各文件输出内容互不相同(文件夹 / 可执行文件 / 文本文件图标各异),
32×32 RGBA,渲染正常。

### 图标全部变成同一张空白图(4196 字节)

症状:应用里所有图标位置都不显示,日志里每条都是
`file_icon xxx: 4196 字节 PNG` —— 连完全不同的文件(应用、头文件、markdown)
都返回**同一长度**。4196 字节正是 32×32 RGBA 用「存储模式 deflate」
编码后的固定大小,说明画出来的是同一张空白图。

**根因:`NSGraphicsContext` 在 Tauri 里失效。**

原先用 `NSBitmapImageRep` + `graphicsContextWithBitmapImageRep:` +
`[NSImage drawInRect:]`。这套在独立命令行程序里完全正常,但一旦进程
调用过 `[NSApplication sharedApplication]`(Tauri 必然调用),
AppKit 在没有活跃绘图循环时**不会把绘制提交进位图缓冲区**,
`drawInRect:` 静默地什么也没画。

实测对照(同一份代码 + 同样 3 个图标):

| 环境 | 结果 |
|---|---|
| 不初始化 NSApplication | 307 / 403 / 450 种颜色,各不相同 ✅ |
| 先 `sharedApplication` | 全部 4196 字节空白 ❌ |

**修法:绕开 AppKit 绘图栈,直接用 CoreGraphics。**

```rust
NSImage.CGImageForProposedRect:context:hints:  →  CGImage
CGContextDrawImage(ctx, rect, cg)              →  画进自己的 CGBitmapContext
```

CG 路径不依赖 NSApplication、不依赖 `currentContext`、不依赖 runloop,
任何线程任何时机都可靠。

**还有一个更隐蔽的坑:`CGImageForProposedRect` 返回的 CGImage
不归调用方所有**(不是 Create/Copy 语义)。我第一次加了
`CGImageRelease(cg)`,结果:单次调用正常,**第二次调用直接
SIGSEGV/SIGTRAP**(exit 139/133)。崩溃点离真正的错误很远,
排查时要留意这类"释放了不该释放的对象"。

验证(三场景 × 6 个图标,hash 全不同且场景 1/2 结果一致):

```
场景 1 无 NSApplication     : 6/6 成功,hash 各异
场景 2 有 NSApplication     : 6/6 成功,hash 与场景 1 完全一致
场景 3 并发 8 线程 × 50 轮   : 400/400 成功,未崩溃
```

### 排错:图标相关

```bash
# 必须能看到 exception 功能
grep 'exception' omnilaunch/Cargo.toml

# 崩溃报告:应出现 Thread "omnilaunch-icons",而不是一堆 tokio-rt-worker
ls -lt ~/Library/Logs/DiagnosticReports/ | grep -i omni | head -3

# 看图标是否真的提取成功(注意看字节数,全都一样就是空白图)
RUST_LOG=debug /Applications/OmniLaunch.app/Contents/MacOS/OmniLaunch 2>&1 | grep file_icon
```

### 排查图标相关问题

```bash
# 必须能看到 exception 功能
grep 'exception' omnilaunch/Cargo.toml

# 崩溃报告:应出现 Thread "omnilaunch-icons",而不是一堆 tokio-rt-worker
ls -lt ~/Library/Logs/DiagnosticReports/ | grep -i omni | head -3
```

若再出现 `abort()` + `unrecognized selector`,说明又有 AppKit 调用
越过了 `catch_appkit`,或用到了已废弃的类方法。定位方法:崩溃报告里
`Thread N Crashed` 上方的 `*** Terminating app due to uncaught exception`,
reason 会直接写出是哪个 selector 打到了哪个类。

### 「一直在建立索引没有结束」的排查

如果 UI 长期停在「正在建立索引…」,先看缓存文件:

```bash
ls -lh ~/Library/Caches/OmniLaunch/index.bin
```

- **44 字节** → 索引是空的,后端返回了 0 条。这版已修。
- **几 MB ~ 几十 MB** → 索引正常,问题在前端桥接(`get_stats` 失败会有单独提示)。

手工验证 Spotlight 是否给出结果:

```bash
mdfind -count '*'                                    # 全盘条数,正常应有数万
mdfind -count "kMDItemFSName == '*'"                 # 老写法,新系统恒为 0
mdfind -onlyin /Users '*' | wc -l                    # 单目录条数
```

若 `mdfind -count '*'` 也是 0,说明 Spotlight 索引本身没建好:

```bash
mdutil -s /                                          # 看 Indexing enabled / disabled
sudo mdutil -E /                                     # 强制重建(耗时,谨慎)
```

不改系统索引也能用 —— 删掉空缓存重启即可,`available()` 判定不可用时会自动回退到 `WalkBackend` 全盘遍历(慢但正确)。

## 目录结构

```
.
├── Cargo.toml              # 工作区定义
├── Cargo.lock              # 锁定依赖版本
├── omnilaunch/             # Tauri 应用
│   ├── src/                # Rust 后端
│   ├── runtime/wox.py      # Wox 插件运行时(内置)
│   ├── entitlements.plist  # macOS 权限声明
│   ├── capabilities/       # Tauri v2 权限
│   └── tauri.conf.json
├── omnilaunch-core/        # 索引与搜索核心
├── ui/                     # 前端(原生 JS,无构建步骤)
├── vendor/                 # 拼音词典
└── scripts/
    ├── package_macos.sh    # 主打包脚本
    ├── package_dmg.sh      # dmg 生成
    └── diagnose_macos.sh   # 插件链路自检
```
