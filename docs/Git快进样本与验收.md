# Git 快进样本与验收

用 `Clean` 检查已获取的上游提交。初始状态下，本地分支落后 3 个提交，两个端点之间有 4 项文件变化。打开预览、切换提交、关闭面板都应保留本地状态。确认快进后，当前分支应直接指向预览的目标提交。

## 生成与接入

在项目根目录使用 PowerShell 7 和 Git 运行[快进样本脚本](../scripts/New-GitAdvanceSamples.ps1)。自动化可直接读取对象字段，跨进程时可取最后一行输出的 JSON。

```powershell
$s = & .\scripts\New-GitAdvanceSamples.ps1 -Verify
$s | ConvertTo-Json -Compress
```

脚本只输出一个路径对象。每次都在系统临时目录中新建 `codenest-git-advance-<32 位小写十六进制 GUID> 快进样本`，不接收已有仓库路径，也不清理旧目录。全部字段均为绝对路径。需要查看生成进度或定位失败现场时可加 `-Verbose`。

- `Root` 是本轮根目录。只将下表中的工作树添加到独立的 CodeNest 测试环境。
- `Peer` 是无远端的同伴仓库，按顺序产生基线和三个更新。`Bare` 是从 `Peer` 获取提交的本机裸仓，也是各验收副本唯一的 `origin`。
- `-Verify` 观察 `Synced` 从落后 2 个提交变为落后 3 个提交，再实际快进到同步。随后核对交付样本的分支、上游、提交标识、领先和落后数、索引与磁盘内容、忽略规则、关联工作树和净变化。失败会抛出异常并保留目录。省略开关仍会生成相同初始状态。

脚本只对 Git 子进程清除继承的 `GIT_*`，使用空白配置和模板、固定提交身份与时间、禁用钩子和提交签名，并限制传输为本机文件协议。它不改调用者的目录或环境变量。另行启动的桌面程序和外部 Git 命令也应使用独立测试数据、空白 Git 配置和本机协议限制。请勿引入个人仓库或真实远端。

## 路径与初始状态

计数以各工作树已获取的 `origin/main` 为准。除 `Linked` 外均检出 `main`。只有 `Clean` 与 `Linked` 共享一个仓库，其他副本各自保存引用、索引和对象。

| 字段 | 领先 / 落后 | 初始状态与核对重点 |
|---|---|---|
| `Clean` | 0 / 3 | 工作树干净，可预览和快进。用它核对两个提交标识、提交列表和净变化。 |
| `Diverged` | 1 / 3 | 本地独有“保留本地独有提交”和 `本地提交.txt`。应拒绝快进，即使文件路径没有冲突。 |
| `Untracked` | 0 / 3 | `新增.txt` 未跟踪，内容为“未跟踪文件的本地原文”。上游要新增同名文件。 |
| `Ignored` | 0 / 3 | `.git/info/exclude` 仅在本副本忽略 `新增.txt`。普通状态显示干净，磁盘仍有“已忽略文件的本地原文”。 |
| `Dirty` | 0 / 3 | `已暂存.txt` 已暂存，`未暂存.txt` 仅改工作树，`草稿.txt` 未跟踪。三个路径都与上游净变化无关。 |
| `Moved` | 0 / 2 | 已获取前两个更新，裸仓还有最后一个更新。预览期间再获取一次可使原目标过期。 |
| `Linked` | 0 / 3 | 关联 `Clean`，检出 `qa/linked`，有独立的 HEAD、索引和磁盘文件。 |
| `Synced` | 0 / 0 | 已通过 `--ff-only` 快进到裸仓的 `main`。可对照快进后的文件和分支状态。 |
| `Overlap` | 0 / 3 | `说明.md` 在基线、索引、工作树各有一份不同内容，状态为 `MM`。上游也修改此路径。 |

## 预览和确认

1. 同时打开 `Clean` 与 `Linked`。在 `Clean` 预览从 HEAD 到 `origin/main` 的变化，记下起点和目标。从基线到目标依次有“修订说明并添加过渡文件”“改名并增删中文文件”“定稿说明并移除过渡文件”三个提交。样本时间固定，按提交关系核对顺序。
2. 切换单次提交和整体比较。首个更新加入 `过渡.txt`，最后一个更新将它移除。该文件不应出现在最终清单中。`说明.md` 被修改两次，整体比较只显示从“基线说明”到“最终说明”的一次变化。
3. 核对最终 4 项变化。新增 `新增.txt`，删除 `删除.txt`，修改 `说明.md`，将 `改名 前.txt` 原样改名为 `改名 后.txt`。合计新增 2 行、删除 2 行。改名两端均含空格。
4. 关闭预览，再次打开并单独确认快进。核对 `Clean` 的 HEAD 与原目标完全一致，索引和工作树干净，历史中没有额外合并提交。与 `Synced` 对照文件内容。`Linked` 仍应检出原来的 `qa/linked`，落后 3 个提交，仍有 `改名 前.txt`。再从 `Linked` 独立确认，检查两棵工作树都同步。

## 拒绝与本地内容保护

- 在 `Diverged` 和 `Synced` 检查原因提示。不能自动合并、变基或创建空提交。
- 分别打开 `Untracked`、`Ignored` 与 `Overlap`。遇到覆盖风险应拒绝执行，分支、索引和文件均须保持原状。尤其要直接核对忽略文件的原文。`Overlap` 的索引应仍为“本地已暂存的说明”，磁盘应仍为“本地未暂存的说明”。
- 在 `Dirty` 填入提交草稿，确认已有暂存时即使路径无关也只能预览。关闭后核对分支、索引和磁盘内容。再从同一工作树的子项目填写另一份草稿，手动取消暂存 `已暂存.txt` 后重新预览、确认快进。核对“仅暂存的本地修改”“仅工作树的本地修改”“未跟踪的本地草稿”三份文件仍在，两个项目各自保留原来的草稿，Git 没有自动搁置。

## 复现确认前上游移动

下面的脚本块另建一轮独立样本，在局部作用域复用隔离的 Git 命令。请打开这次打印的 `Moved`。旧预览应包含 `过渡.txt`，目标是第二个更新。第一次回车仅刷新本地跟踪引用。此后工作台应使旧确认失效，不能直接应用旧目标或替用户确认新目标。

```powershell
& {
    $s = . .\scripts\New-GitAdvanceSamples.ps1 -Verify
    $s.Moved | Out-Host
    $base = Invoke-AdvanceGit $s.Moved @('rev-parse', 'HEAD') -Read
    $tip = Invoke-AdvanceGit $s.Bare @('rev-parse', 'main') -Read
    $index = Invoke-AdvanceGit $s.Moved @('ls-files', '--stage') -Read
    [void](Read-Host '打开 Moved 的快进预览，记下落后 2 个提交的目标后按回车')
    Invoke-AdvanceGit $s.Moved @('fetch', '--no-tags', '--no-write-fetch-head', 'origin')
    Assert-AdvanceGit $s.Moved @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}') "0`t3"
    [void](Read-Host '核对旧确认已失效，尚未确认新目标时按回车')
    Assert-AdvanceGit $s.Moved @('rev-parse', 'HEAD', 'origin/main') "$base`n$tip"
    Assert-AdvanceGit $s.Moved @('ls-files', '--stage') ($index.Replace("`r`n", "`n"))
    Assert-AdvanceGit $s.Moved @('status', '--porcelain=v1', '--untracked-files=all', '--ignored') ''
    Assert-AdvanceFile $s.Moved '说明.md' '基线说明'
    '原分支提交、索引和文件已核对。请重新预览 3 个更新，再单独确认快进。'
}
```

自动化可在相同局部作用域中用桌面操作替换两处 `Read-Host`。生成与自检本身不启动 CodeNest，也不验证界面、草稿或应用的拒绝逻辑。需要单独检查手动获取时，可使用[远端样本](Git远端样本与验收.md)。结束后先关闭相关标签和进程，只清理已经核对过的本轮 `Root` 完整路径，避免按前缀清理临时目录。
