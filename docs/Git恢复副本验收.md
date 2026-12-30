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

**`ManifestSha256` 显示“已核对”时，脚本已独立复算清单摘要。** 从严格解析的字段重建紧凑 UTF-8 JSON，不带 BOM、换行及摘要字段自身。根字段顺序为 `version, head, target, commit, index, files`，索引为 `backup, size, sha256`，文件按清单顺序逐项写入 `path, missing, backup, size, sha256`。缺失项省略最后一项。比较小写十六进制 SHA-256，重建清单还须与导出清单原始字节相同。

摘要无法证明清单来源可信、检测清单与内容被同步替换并重新计算摘要，或确认仓库历史、父序和真实净变化。旧版 [0.1.14](releases/0.1.14.md) 的 v1 缺少摘要，本脚本直接拒绝，不补写摘要。

## 通过条件

| 核对对象 | 规则 |
|---|---|
| 导出目录 | 只含 `manifest.json`、非空 `index` 和清单规定的 `file-NNNN`。逐项核对 `backup`、字节数 `size` 和小写 `sha256`，同长度替换也应失败。 |
| 清单 | `version` 为数字 2，保留 `head`、`target`、`commit`、`index`、`files`。检查提交标识格式和字段类型，拒绝重复、未知或缺少的字段。沿用恢复读取端的上限，清单 512 KiB、200 项、单路径 UTF-8 4096 字节、路径合计 64 KiB、副本合计 128 MiB。 |
| 缺失与空文件 | 编号取 `files` 从零开始的下标。若第 1 项存在、第 2 项缺失、第 3 项为空文件，应只有 `file-0000` 和零字节的 `file-0002`。缺失项的 `missing` 为 `true`，`backup`、`size` 显式为 `null`，省略 `sha256`。空文件有自己的长度和摘要。 |
| 重建目录 | 根下只有原文 `manifest.json` 和 `files/`。在 `files/` 下按原相对路径逐字节比较实存原件，最多 64 级（含文件名）。缺失项跳过，仅创建实存原件所需的父目录。没有原件时不能重建。根下不允许复制原索引。 |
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

在 Windows PowerShell 7.6.11 中，初版结构和文件检查拒绝了 55 个格式、内容和路径异常样本及 6 个硬链接、目录联接样本。补充清单摘要复算后，另测含中文及表情符号的路径、空文件、缺失项和 200 项边界。混合样本与 200 项样本通过两种核对，零记录及全缺失仅通过导出核对。改写路径或等长替换原件均被拒绝。产品生成目录的实测见 [0.1.15 记录](releases/0.1.15.md)。
