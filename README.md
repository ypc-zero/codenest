# Fast Project

Windows 本地项目管理器，采用 Tauri 2 + Vue 3 + Rust，界面使用 shadcn-vue、Tailwind CSS 和 Lucide。

## 已实现

- 多来源目录、扫描深度、排除规则、后台扫描与取消。
- 手动添加项目、别名与说明编辑、路径修正、收藏及单层分组。
- 多词搜索、来源和状态筛选、排序、虚拟列表、批量整理。
- IDE 和终端快捷打开、自定义可执行程序、独立参数变量、项目默认工具覆盖。
- SQLite 持久化、来源忽略项、配置导入预览与备份、JSON 导出。
- 浅色、深色、跟随系统主题；单实例窗口，关闭即退出。

## 开发环境

Windows 10/11 x64、Rust MSVC 工具链、Visual Studio C++ 构建工具和 Windows SDK、Node.js 22.12+、pnpm 10、Microsoft Edge WebView2 Runtime。

所有命令在项目根目录的 PowerShell 7 中运行。

```powershell
$ErrorActionPreference = 'Stop'
pnpm install
if ($LASTEXITCODE -ne 0) { throw '依赖安装失败' }
pnpm tauri dev
```

`pnpm dev` 只打开浏览器预览：使用独立示例数据和 localStorage，不访问真实目录，不启动本机程序。真实功能请使用 Tauri 桌面应用。

本机验证中，Debug 配置的 `tauri-plugin-dialog` 构建程序持续收到 Windows“拒绝访问／文件占用”错误，更换缓存目录仍复现；没有修改系统安全设置。Release 编译、Release 测试及真实桌面启动均已通过。若开发时遇到同一问题，可使用 CLI 支持的 `pnpm tauri dev --release`，测试使用 `cargo test --manifest-path src-tauri/Cargo.toml --release`；该热重载启动方式尚未单独完成实机检查。

## 构建独立 Windows 程序

```powershell
$ErrorActionPreference = 'Stop'
pnpm build
if ($LASTEXITCODE -ne 0) { throw '前端构建失败' }
cargo build --manifest-path src-tauri/Cargo.toml --release --features custom-protocol
if ($LASTEXITCODE -ne 0) { throw '桌面构建失败' }
```

生成文件：`src-tauri/target/release/fast-project.exe`。此文件内嵌前端资源，无需运行开发服务器；运行电脑需要 WebView2 Runtime。

需要 Windows 安装包时运行 `pnpm tauri build`。工程已配置中文 NSIS 安装器；初次打包可能下载 NSIS 与 WebView2 引导组件。当前交付的独立 exe 不包含 WebView2，不宣称为已签名安装包。

如系统 Cargo 缓存目录权限受限，可在命令前设置专用缓存：

```powershell
$ErrorActionPreference = 'Stop'
$env:CARGO_HOME = Join-Path (Get-Location) 'tmp\cargo-home'
cargo test --manifest-path src-tauri/Cargo.toml
```

## 验证

```powershell
$ErrorActionPreference = 'Stop'
pnpm test
if ($LASTEXITCODE -ne 0) { throw '前端测试失败' }
cargo test --manifest-path src-tauri/Cargo.toml
if ($LASTEXITCODE -ne 0) { throw 'Rust 测试失败' }
pnpm build
if ($LASTEXITCODE -ne 0) { throw '前端构建失败' }
```

Rust 测试覆盖扫描深度与排除、取消、重复扫描保留元数据、多来源与手动记录、SQLite 重启恢复及失败回滚、参数替换，以及真实子进程工作目录。测试中的 `launch_probe` 是由父测试主动运行的子进程探针，正常测试列表中标为忽略是预期行为。

## 数据与使用说明

应用数据存放在 Windows 当前用户本地应用数据目录的 `local.fast-project.desktop` 下，数据库名称为 `projects.sqlite3`。可在“设置 → 通用与外观”打开数据目录。

配置导入为整体替换，执行前先预览并确认，原配置另存为 `backup-时间-标识.json`。移除项目或来源不删除磁盘项目文件。项目从来源移除后加入忽略列表，可在来源设置恢复。

程序路径不要加外层引号。参数每行一项，例如 VSCode 可配置 `--new-window` 和 `{project_path}` 两行；终端默认以项目目录作为工作目录。支持 `{project_path}`、`{project_name}`、`{project_alias}`，空别名回退为目录名称。

第一版只支持可执行程序，不把批处理或复杂 shell 命令当作通用启动配置；不执行开发服务或构建脚本。

## 实现说明

- `src/components`：项目列表与设置页面，基础组件来自 shadcn-vue。
- `src/composables`：Tauri 通信、确认弹窗、异步提交与反馈。
- `src-tauri/src`：业务模型、SQLite 存储、扫描器、工具启动器和命令入口。
- SQLite 采用版本化快照和事务更新，优先保证配置一致性。扫描目前每项目一笔短事务；大规模目录扫描性能仍需要在目标电脑上评估。
- 工具图标当前统一使用 Lucide 分类图标，尚未读取 exe 内嵌图标。
- 尚未完成签名安装包、全套 Windows 125%/150%/200% 系统缩放验收，以及所有第三方 IDE/终端版本的兼容性实机测试。

详细产品定义见 [需求规格说明书](docs/需求规格说明书.md)，视觉参考见 [UI 设计说明](docs/UI设计说明.md)。

## 版本状态与后续计划

0.1.0 为初步开发完成的基线，已有构建与验证情况见 [实现与验证记录](docs/实现与验证记录.md)，尚未完成正式发布验收。

- [测试与验收计划](docs/测试计划.md)：真实桌面功能、数据可靠性、兼容性、性能及验收标准。
- [下一版规划](docs/下一版规划.md)：先通过 0.1.x 完成验收修复，再推进 0.2.0 的稳定性、操作体验与安装交付。
