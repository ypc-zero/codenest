# CodeNest

CodeNest（原 Fast Project）是 Windows 上的本地项目与 Git 工作台。把常用代码目录加入工作台后，可以按名称、别名、说明或路径搜索项目，再用编辑器、终端或文件资源管理器打开。项目清单和配置保存在本机。

## 下载与使用

**[下载 CodeNest 0.1.0（Windows x64）](https://github.com/ypc-zero/codenest/releases/download/v0.1.0/CodeNest.exe)** · [SHA-256 清单](https://github.com/ypc-zero/codenest/releases/download/v0.1.0/SHA256.txt) · [从源码构建](docs/开发与构建.md)

运行需要 Microsoft Edge WebView2 Runtime。CodeNest 使用[浮岛双栏 v5](docs/UI设计说明.md)，可在列表上方筛选，按 `Ctrl+K` 搜索项目或输入 `>` 运行命令，按 `Ctrl+,` 打开设置。

**从 Fast Project 升级**时先退出旧版。CodeNest 在新库没有已保存配置时，自动读取并校验旧版项目、分组、来源和工具设置。迁移完成后两个版本分别保存更改。旧数据库和备份仍在 `%LOCALAPPDATA%\local.fast-project.desktop`。已有用户的外观和 Git 面板宽度仍使用该目录中的 WebView2 数据，请保留旧目录。

1. **添加项目。** 管理单个目录时，点击工作台的“添加项目”。要一次导入多个项目，在“设置 → 项目来源”点击“添加目录”，选择父目录并保存规则。默认扫描直接子目录，重复添加会定位到已有项目。
2. **查找和整理。** 按 `Ctrl+K` 搜索，多个词可分别命中不同字段。用来源、状态或左侧分组缩小范围。勾选项目后可批量移动分组、收藏或移除。
3. **打开项目。** 在“设置 → 打开方式”选择默认编辑器和终端。双击项目用默认编辑器打开，行内的终端按钮在项目目录启动终端。单个项目可在“编辑资料与默认工具”中覆盖全局设置。

### 试用 Git 工作台

安装 Git for Windows 后，在 CodeNest 中点击项目行的 **Git** 按钮可以查看当前分支和改动文件。在“已暂存”或“未暂存”下点开同一文件，可以分别查看两次比较的结果。未跟踪的文本文件可直接预览，在编辑器中继续修改后点击“刷新”即可重读。

**创建本地提交。** 在“改动”页点击文件旁的“暂存”，把这个文件当前的完整版本加入暂存区。点击“取消暂存”会保留磁盘上的修改。如果同一文件已出现在两个分组，而你想提交先前暂存的版本，直接核对“已暂存”分组、填写说明并提交即可。成功后可在“历史”中查看新提交。

提交沿用本机 Git 的配置、钩子和签名设置。工作台会清除从启动终端继承的 `GIT_*` 环境变量，包括临时指定的作者和提交者身份。需要为某个仓库指定身份时，可在该项目的终端用 `git config --local user.name "你的名字"` 和 `git config --local user.email "你的邮箱"` 设置，再回到工作台使用保留的草稿提交。

点击 **历史** 查看分支和合并线，选择“全部分支”或指定分支可调整显示范围。“显示远端跟踪分支”读取上次获取后保存在本机的引用。选中一次合并，在右侧切换“比较父提交”，再点文件即可看到这次合并相对该父提交引入了哪些改动。浏览期间仍停留在原工作分支。

## 目录与配置

- **移除和恢复。** 移除项目只影响工作台记录，磁盘文件会保留。来自扫描的项目会加入相应来源的忽略列表，可在来源规则中恢复。忽略父项目后，扫描仍会按设置的深度查找子项目。
- **目录移动。** 同一路径重新可用后，点击“刷新”更新状态。如果项目已经迁到新路径，在项目的更多菜单中选择“修正项目路径”，可保留别名、说明和分组。
- **自定义工具。** 程序栏填写 exe 路径或 PATH 中的程序名，省略外层引号。在参数列表中每项填写一个参数，例如 VSCode 可依次填入 `--new-window` 和 `{project_path}`。另支持 `{project_name}`、`{project_alias}`，空别名使用目录名。
- **备份和恢复配置。** 在“设置 → 通用与外观”打开数据目录或导入、导出 JSON。SQLite 数据库位于 `%LOCALAPPDATA%\local.codenest.desktop\projects.sqlite3`。默认导出为 `codenest-config.json`。导入会先预览，确认后整体替换，并把原配置保存为同目录下的 `backup-时间-标识.json`。

## 历史版本

以下程序保留 Fast Project 发布时的界面和文件名，二者共用旧版项目清单。

- [0.1.0 修复版](https://github.com/ypc-zero/codenest/releases/download/fast-project-archive/FastProject-0.1.0-windows-x64.exe) · [SHA-256](https://github.com/ypc-zero/codenest/releases/download/fast-project-archive/SHA256.txt)
- [Git 试用版](https://github.com/ypc-zero/codenest/releases/download/fast-project-archive/FastProject-Git-preview-windows-x64.exe) · [SHA-256](https://github.com/ypc-zero/codenest/releases/download/fast-project-archive/SHA256.txt)

## 项目文档

| 想了解什么 | 文档 |
|---|---|
| 下一轮先做什么、如何分工和验收 | [下一轮需求清单与执行计划](docs/下一轮需求与执行计划.md) |
| 从源码启动、运行测试或构建 Windows 程序 | [开发与构建](docs/开发与构建.md) |
| 查看当前修复版的 10 项修复、复测结果及验证范围 | [功能逻辑审核与修复记录（2026-12-10）](docs/功能逻辑审核-2026-12-10.md) |
| 执行发布验收，查看还需实机验证的场景 | [测试与验收计划](docs/测试计划.md) |
| 查阅项目、扫描、分组与工具的业务规则 | [需求规格说明书](docs/需求规格说明书.md) |
| 查看主要页面的布局、交互和四张概念图 | [UI 设计说明](docs/UI设计说明.md) |
| 追溯首版实现、历史构建和浏览器检查 | [首版实现与验证记录（2026-10-20）](docs/实现与验证记录.md) |
| 查看 0.1.x 验收任务和 0.2.0 计划 | [下一版规划](docs/下一版规划.md) |
| 了解未来 Git 客户端的功能顺序、图形化提交历史和性能目标 | [Git 工作台规划](docs/Git工作台规划.md) |
