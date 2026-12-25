# Redis Viewer for OpenIDEA

在 OpenIDEA 里直接浏览和查询 Redis 的插件：多连接管理、键空间浏览与搜索、类型化值查看、TTL、只读命令台与查询历史。

![icon](icon.svg)

## 功能

- **多连接管理**：保存多个 Redis 实例（主机、端口、DB、TLS、密码），支持编辑、删除、切换和重连。密码只保存在本机插件存储目录，编辑连接时可选择保留或清除已存密码。
- **键空间浏览**：基于 `SCAN` 增量加载（不会在大库上阻塞），按 `:` 前缀分组为可折叠的树。支持 `*`、`?`、`[]` 通配搜索；普通搜索词会先用 `EXISTS` 精确检查，未命中再回退到模糊 `SCAN`。搜索时自动分批扫描直到命中或游标结束，实时显示扫描进度，可暂停后从当前游标继续；游标未结束前不会误报“没有匹配的键”。搜索栏旁的「全量筛选」会自动扫描整个 DB 直到游标结束，找出全部匹配键，支持暂停后继续，结果超过 1000 条时使用虚拟列表渲染。可在 0–15 号 DB 间切换并显示各 DB 的键数量。
- **类型化值查看**：支持 string、hash、list、set、zset、stream。显示类型、TTL 实时倒计时、编码、内存占用和总项数；JSON 字符串自动格式化；大字符串截断预览；hash/set/list/zset 支持分页「加载更多」。
- **只读命令台**：可直接执行 `PING`、`GET`、`HGETALL`、`SCAN`、`INFO` 等只读查询命令，带命令历史和结果格式化。写命令以及 `SELECT`、`AUTH`、`HELLO`、`QUIT`、`RESET` 会在插件侧被拦截。
- **查询历史**：筛选条件和只读命令按连接与 DB 保存在本机，合计保留最近 100 条；点击筛选可重新执行，点击命令只回填不自动执行。被拦截的写命令及认证命令不会记录。
- **复制**：一键复制键名、值或命令结果。
- 界面跟随 OpenIDEA 的浅色/深色主题。

## 权限说明

插件申请了以下能力，均用于完成上述功能：

- **`process:redis-cli`（高）**：OpenIDEA 插件运行在 WebAssembly 沙箱中，只有 HTTP(S) 取回能力，没有原始 TCP，无法直接与 Redis 的 RESP 协议通信。因此插件调用本机已安装的 `redis-cli` 来连接 Redis 并执行浏览与只读查询。插件只直接启动 `redis-cli` 子进程，不经过 shell；主机、端口、命令等作为独立参数传入；连接密码通过 `REDISCLI_AUTH` 环境变量传递，不出现在命令行参数中；不读写项目文件，也不执行任意本地命令。授权时 OpenIDEA 会把 `redis-cli` 固定为绝对路径并记录文件哈希，二进制被替换后需要重新授权。
- **`storage`（低）**：在本机插件存储目录保存 Redis 连接配置（主机、端口、库、TLS 标记和密码），仅当前插件可读。
- **`clipboard`（中）**：将键名、值或查询结果复制到系统剪贴板。

插件没有申请网络权限，页面内没有外链脚本或远程资源。

## 环境要求

- OpenIDEA 1.0.62 或更高版本（插件 API 1.19+）。
- 本机已安装 `redis-cli`（例如 macOS Homebrew：`brew install redis`），版本建议 6.2+（需要 `--json` 输出）。

## 安装

### 从插件市场安装

在 OpenIDEA 中打开 `设置 › 插件 › 插件市场`，搜索 **Redis Viewer** 安装，并按提示授权 `process:redis-cli`。如果 IDE 找不到 `redis-cli`，在 `设置 › 插件 › 已安装 › Redis Viewer` 中为 `process:redis-cli` 选择可执行文件（如 `/opt/homebrew/bin/redis-cli`）。

### 本地开发链接

1. 构建 WASM 组件到 `dist/plugin.wasm`（见下文）。
2. 编辑 `~/Library/Application Support/ai.l0ng.openidea/plugins/links.json`，把本目录加入 `paths`：

   ```json
   { "paths": ["/path/to/openidea-redis-viewer"] }
   ```

3. 在 IDE 的 `设置 › 插件 › 已安装` 中找到「为开发而链接」下的 Redis Viewer，点击授权并勾选所需权限。

## 使用

1. 点击右侧工具条中的 **Redis** 图标，或通过 `视图 › 工具窗口 › Redis` / 命令面板执行 `Redis Viewer: 打开 Redis 面板`。
2. 填写主机、端口、DB（需要时填写密码），点击「保存并连接」。
3. 在「键浏览」里选择 DB、搜索或展开分组查看键；点击键查看值。
4. 在「命令台」里输入只读命令，回车执行；`↑` / `↓` 浏览历史。

## 构建

需要 Rust stable 工具链并安装 `wasm32-wasip2` 目标：

```sh
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
mkdir -p dist
cp target/wasm32-wasip2/release/openidea_plugin_redis_viewer.wasm dist/plugin.wasm
```

也可以使用 OpenIDEA 官方插件 CLI（见 [openidea-plugins](https://github.com/l0ng-ai/openidea-plugins)）：

```sh
openidea-plugin build
openidea-plugin pack . --key /path/to/hanliqun.key --publisher hanliqun
```

## 目录结构

- `plugin.toml`：插件清单、视图与命令贡献、能力声明。
- `src/lib.rs`：WASM 后端，负责连接配置存储、调用 `redis-cli`、SCAN/键详情/只读命令的 RPC 处理。
- `web/index.html`：工具窗界面（单文件，无外部依赖）。
- `vendor/openidea-plugin`：随仓库携带的 OpenIDEA Rust 插件 SDK（来自 [l0ng-ai/openidea](https://github.com/l0ng-ai/openidea) `sdk/rust/openidea-plugin`）。

## 已知限制

- 仅支持单机（standalone）Redis，暂不支持 Cluster / Sentinel。
- 命令台为只读，写操作请使用 `redis-cli` 或其他客户端。
- 连接配置（含密码）以本机插件存储保存，请确保本机账户安全。
- 默认浏览按需加载，普通搜索最多自动加载 1000 个键；需要完整结果时使用「全量筛选」。大集合按页加载，每页 200 项。

## 许可

[MIT](LICENSE)
