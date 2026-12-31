# Redis Viewer for OpenIDEA

在 OpenIDEA 里查 Redis 键、看过期时间、验证缓存内容。无需离开编辑器，也不用切换到终端。

[下载安装包](https://github.com/Leo-Lion-h/openidea-redis-viewer/releases/latest) · [反馈问题](https://github.com/Leo-Lion-h/openidea-redis-viewer/issues/new) · [English](#english) · [MIT](LICENSE)

| 按前缀浏览键 | 在只读命令台核对数据 |
| --- | --- |
| ![按冒号分组的购物车、订单和用户键](docs/images/browse.png) | ![用 TYPE、HGETALL 和 TTL 检查示例用户](docs/images/console.png) |

截图来自当前源码，使用示例数据。插件市场、GitHub Release 和主分支的版本可能不同。

## 快速开始

1. 安装支持 --json 的 **redis-cli**。macOS 可通过 Homebrew 安装 Redis。运行 redis-cli --version 确认命令可用。
2. 打开 **设置 → 插件 → 插件市场**，搜索 **Redis Viewer**。也可以下载 Release 中的 .oiplugin 文件，通过插件页齿轮菜单选择 **从磁盘安装插件**。
3. 按提示授权。如果 OpenIDEA 找不到 redis-cli，在 **已安装 → Redis Viewer → 权限** 中选择本机可执行文件。
4. 点击右侧 **Redis**，新建连接并选择 **保存并连接**。如果图标不见了，点击侧栏的 **… → 更多工具窗口 → Redis** 即可重新打开。

## 从一个键开始

假设你在排查用户缓存为什么没过期。

- **找键**　输入 user:1001 优先精确查找。只知道前缀时输入 user:*，用「全量筛选」分批扫描当前数据库。可以暂停后继续。普通搜索最多自动加载 1,000 个键。
- **看内容**　点击键查看类型、TTL、编码和内存占用。支持 String、Hash、List、Set、Sorted Set 和 Stream。JSON 字符串自动格式化，大字符串只预览部分内容。
- **核对结果**　在命令台依次运行 TYPE user:1001 和 TTL user:1001。写命令、AUTH 和 SELECT 会被拦截，请在键浏览页切换 DB。
- **重复查询**　历史面板按连接和数据库展示记录。点击筛选条件会重新搜索，点击命令只回填，按回车才执行。

全量扫描使用 SCAN。大库扫描会产生额外请求，数据变化时结果不代表某一时刻的快照。目前支持单机 Redis，暂不支持 Cluster 和 Sentinel。

## 语言与反馈

从 0.1.4 起，面板加载时读取系统 WebView 提供的语言。中文环境使用简体中文，其他语言使用英文。调整系统语言后，重新加载插件或重启 OpenIDEA。连接名、键名和查询结果保留原文。

如果这个工具帮你解决了问题，欢迎在 [GitHub 主页](https://github.com/Leo-Lion-h/openidea-redis-viewer) 点 **Star**。也可以直接点面板右上角的 **反馈 ↗** [提交 Issue](https://github.com/Leo-Lion-h/openidea-redis-viewer/issues/new)。请附上系统、OpenIDEA、插件及 redis-cli 版本，说明复现步骤和预期结果。请勿贴出密码、内部地址或真实业务数据。

## 权限与本地数据

| 权限 | 用途 |
| --- | --- |
| process:redis-cli | 直接启动本机 redis-cli，通过 REDISCLI_AUTH 环境变量传递密码。更换可执行文件后可能需要重新授权。 |
| storage | 在本机插件目录保存连接信息、密码及最近 100 条筛选和命令记录。请保护本机账户，避免在命令中输入敏感内容。 |
| clipboard | 复制键名和值。 |

建议使用只读 Redis 账户。修改主机、端口或 TLS 后，需重新输入密码或明确清除已保存的密码。Star 和反馈入口仅打开固定的 GitHub 页面，不会附带连接信息或查询内容。

## English

**Browse Redis keys, inspect values and check TTLs without leaving OpenIDEA.** Redis Viewer supports standalone Redis, prefix grouping, resumable scans, formatted JSON and a read-only console.

1. Install redis-cli with --json support. Find **Redis Viewer** in the OpenIDEA plugin marketplace or install a [release package](https://github.com/Leo-Lion-h/openidea-redis-viewer/releases/latest) from disk.
2. Grant access to your local redis-cli, plugin storage and clipboard. Open **More Tool Windows → Redis**, add a connection and choose **Save & connect**.
3. Search for an exact key or run a **Full scan** with a pattern such as user:*. In **History**, selecting a command fills the input without executing it.

The panel uses Simplified Chinese for Chinese locales and English otherwise. Passwords and the last 100 filters and commands are stored locally. Use a read-only account. Remove secrets and private data before [reporting an issue](https://github.com/Leo-Lion-h/openidea-redis-viewer/issues/new).

## 本地开发

准备 Rust stable、wasm32-wasip2 目标和 OpenIDEA 插件 CLI。在仓库根目录执行 cargo test，再执行 openidea-plugin build 和 openidea-plugin check。使用 openidea-plugin link 将本地目录链接到 IDE，调试完成后执行 openidea-plugin unlink。

- [src/lib.rs](src/lib.rs) 负责连接、查询、命令限制和宿主交互。
- [web/index.html](web/index.html) 包含工具窗口、主题和双语界面。
- [vendor/openidea-plugin](vendor/openidea-plugin) 为随仓库提供的 [OpenIDEA Rust SDK](https://github.com/l0ng-ai/openidea)。
