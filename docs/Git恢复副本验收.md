# CodeNest 0.1.15 · Git 恢复副本验收

用 [Test-CodeNestRecovery.ps1](../scripts/Test-CodeNestRecovery.ps1) 独立核对 **v2 导出副本**。提供重建目录后，还会逐字节核对重建的文件和清单。脚本只读，不调用 Git 或 CodeNest，不执行副本中的内容，不恢复文件、不写回索引、不清理现场。

## 如何运行

在 Windows 上使用 PowerShell 7，进入源码根目录。选择可信的本机磁盘，将两份明文放在仓库和 Git 管理目录外，核对期间暂停同步和编辑。把示例路径替换为产品实际生成的子目录，直接指向含 `manifest.json` 的那一级。

```powershell
# 只核对导出副本。
pwsh -NoProfile -NonInteractive -File .\scripts\Test-CodeNestRecovery.ps1 -Source 'D:\验收\导出副本'

# 同时核对独立重建结果，两个目录不得相同或相互包含。
pwsh -NoProfile -NonInteractive -File .\scripts\Test-CodeNestRecovery.ps1 -Source 'D:\验收\导出副本' -Rebuilt 'D:\验收\重建结果'
```

通过时进程退出码为 `0`。核对 `IndexBytes`（原索引字节数）、`OriginalFiles`（含空文件的原件数）、`Missing`（原先缺失数）和 `RebuiltChecked`（是否同时核对了重建结果）。失败时抛错，进程退出码非零。保留原始现场和两份目录，先查清失败原因，勿用部分副本覆盖工作树。

**`ManifestSha256` 仅检查格式。** 脚本要求根字段 `manifestSha256` 为 64 位小写十六进制，规范编码及摘要值由 Rust 原生端另验。重建清单必须与导出清单原始字节相同。即使两者一致，脚本也无法证明清单来源可信、检测清单与内容被同步替换，或确认仓库历史、父序和真实净变化。旧版 [0.1.14](releases/0.1.14.md) 的 v1 缺少摘要，本脚本直接拒绝，不补写摘要。

## 通过条件

| 核对对象 | 规则 |
|---|---|
| 导出目录 | 只含 `manifest.json`、非空 `index` 和清单规定的 `file-NNNN`。逐项核对 `backup`、字节数 `size` 和小写 `sha256`，同长度替换也应失败。 |
| 清单 | `version` 为数字 2，保留 `head`、`target`、`commit`、`index`、`files`。检查提交标识格式和字段类型，拒绝重复、未知或缺少的字段。沿用恢复读取端的上限，清单 512 KiB、200 项、单路径 UTF-8 4096 字节、路径合计 64 KiB、副本合计 128 MiB。 |
| 缺失与空文件 | 编号取 `files` 从零开始的下标。若第 1 项存在、第 2 项缺失、第 3 项为空文件，应只有 `file-0000` 和零字节的 `file-0002`。缺失项的 `missing` 为 `true`，`backup`、`size` 显式为 `null`，省略 `sha256`。空文件有自己的长度和摘要。 |
| 重建目录 | 根下只有原文 `manifest.json` 和 `files/`。在 `files/` 下按原相对路径逐字节比较实存原件，缺失项跳过，仅创建实存原件所需的父目录。没有原件时 `files/` 为空。根下不允许复制原索引。 |
| 隔离 | 根路径支持本机盘符或相对当前位置，拒绝上跳、网络和设备路径。所有记录含缺失项都检查相对路径，仅以 `/` 分段。拒绝空段、点段、反斜杠、盘符、数据流语法、设备名、Git 管理目录、大小写冲突和文件占用父路径。按原名枚举，额外隐藏文件和空目录也失败。 |

## 复测方法与边界

先在一次性样本中生成含中文子目录、二进制、空文件和缺失项的完整副本。记录两个目录的条目、最后写入时间和文件 SHA-256，分别执行两种命令，再对照记录。每个拒绝用例使用新的测试副本，避免一个错误掩盖另一个错误。

| 在测试副本上改变一项 | 预期 |
|---|---|
| 改动索引或二进制原件的一个字节，保持长度不变 | SHA-256 不符 |
| 改编号、漏掉空文件、给缺失项添加 `sha256: null` 或补出空文件 | 名称、字段或目录不符 |
| 只给重建清单末尾加空格，或只改重建文件的最后一个字节 | 原始字节不符 |
| 添加隐藏文件、额外目录或根级 `index` 到重建结果 | 出现未列出的条目 |
| 把缺失项路径改成 `../x`、`NUL.txt` 或已有文件的子路径 | 单独核对导出目录也拒绝 |
| 用目录联接替代 `files/`，或让原件与其他文件形成硬链接 | 句柄核对失败 |

复用 [发布校验脚本](../scripts/Test-CodeNestRelease.ps1) 的 `Get-FileHash` 和 [恢复读取](../src-tauri/src/git_merge_recovery.rs)、[原件保护](../src-tauri/src/git_merge_backup.rs)、[独立导出](../src-tauri/src/git_recovery_export.rs) 的检查规则。脚本用 PowerShell 自带的 `Add-Type` 在内存中调用 Windows [CreateFileW](https://learn.microsoft.com/windows/win32/api/fileapi/nf-fileapi-createfilew) 和 [GetFileInformationByHandle](https://learn.microsoft.com/windows/win32/api/fileapi/nf-fileapi-getfileinformationbyhandle)，逐级固定目录，拒绝重解析点和多硬链接文件。受限语言模式、无法确认真实路径或无法只读打开时会停止。未枚举 NTFS 备用数据流，不检查 ACL，也不提供并发修改下的原子快照。

本次在 Windows PowerShell 7.6.11 环境用独立构造的 v2 样本验证。混合内容、零记录、全缺失和 200 项边界分别通过两种调用，分开生成样本和核对后，前后条目、最后写入时间及文件摘要一致。55 个格式、内容和路径异常样本与 6 个硬链接、目录联接样本均被拒绝。未运行上游脚本，未用实际产品生成的 v2 目录联调。合并后仍需以同一现场的实际导出和重建结果重复上述核对。
