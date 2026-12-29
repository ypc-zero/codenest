# Git 推送样本与验收

用 `Push` 预览本地独有的 3 个提交。确认后，只有主裸仓的 `main` 和两棵工作树共享的 `origin/main` 应前进。分叉、缓存过期和钩子拒绝各自使用独立的目标，可按任意顺序检查。

## 生成与核对

在项目根目录用 PowerShell 7 和 Git 运行[推送样本脚本](../scripts/New-GitPushSamples.ps1)。无需登录、网络或全局提交身份。

```powershell
$s = ./scripts/New-GitPushSamples.ps1 -Verify
$s | ConvertTo-Json -Compress
$ids = [IO.File]::ReadAllText((Join-Path $s.Root 'ids.json')) | ConvertFrom-Json
$ids
```

脚本只返回一个对象，所有字段都是绝对目录路径。`Root` 是本轮唯一的系统临时目录，含中文和空格。每次生成都保留旧样本。`-Verify` 只读核对生成结果，失败时抛出异常并保留现场。省略该开关可得到相同初始状态。

需要在操作后复查时，在独立 PowerShell 会话里用下面这行**替换**上面的生成命令。这会把核对函数加载到当前会话。

```powershell
$s = . ./scripts/New-GitPushSamples.ps1 -Verify
```

关闭预览或取消推送后运行 `Test-PushSample $s`。普通推送成功后改用 `Test-PushSample $s -Pushed`。检查拒绝场景时按 `main` 是否已推送选用对应命令。核对成功时没有输出。

脚本只为 Git 子进程清除继承的 `GIT_*`，使用空配置、空模板、固定身份和时间，只允许文件协议。另行启动的桌面程序需使用独立测试标识、临时数据和同样隔离的 Git 环境。只添加本轮工作树，勿添加裸仓或日常项目。

## 各工作树的初始状态

领先和落后以本地缓存为准。`Bare` 是共享主裸仓，`Backup` 是独立备用裸仓，`RejectedBare` 只接收拒绝场景的请求。三个裸仓的 `main` 最初都指向 `ids.json` 中的 `Base`。表中最后四个工作树的本地提交 ID 保存在同名字段里。

| 字段 | 当前分支 | 领先 / 落后 | 核对重点 |
|---|---|---|---|
| `Push` | `main` | 3 / 0 | 跟踪 `origin/main`，`backup/main` 也在基线。已开启 `push.followTags`，本地附注标签 `qa/local-only` 指向 `Tip`。 |
| `Linked` | `qa/linked` | 0 / 0 | 与 `Push` 共用仓库，跟踪同一个 `origin/main`。HEAD、索引和工作树独立。 |
| `Peer` | `main` | 0 / 0 | 同伴副本已切回基线。其 `qa/stale` 提交对应 `ids.json` 的 `Peer`，已送到主裸仓的两条测试分支。 |
| `Diverged` | `qa/diverged` | 1 / 1 | 已获取同伴提交，应提示双方分叉，不能普通推送。 |
| `Stale` | `qa/stale` | 1 / 0 | 缓存仍为 `Base`，裸仓实际已到 `Peer`。不要先获取。离线预览可见 1 个本地提交，实际推送必须被拒绝。 |
| `Rejected` | `main` | 1 / 0 | `origin` 指向 `RejectedBare`。其 `pre-receive` 钩子拒绝更新，界面和应用日志不应回显 `CN_PUSH_TEST_ONLY`、`host.invalid` 或假凭据。 |
| `NoUpstream` | `qa/first-push` | 无上游 | 为 0.1.6 预留。已有 `origin` 和一个本地独有提交，裸仓及远端缓存都没有同名分支。 |

## 0.1.5 桌面核对清单

1. 同时打开 `Push` 和 `Linked`，在 `Push` 填写提交草稿。打开**预览推送**、切换提交、关闭预览。检查没有获取、探测远端或试推。可在隔离进程中用 `GIT_TRACE2_EVENT` 记录 Git 子命令，先确认能记录本地查询。空日志不能证明没有访问远端。
2. 对照 `ids.json` 的完整标识。从 `Base` 到 `Tip` 依次有 `First`、`Second`、`Tip` 三个提交。`过渡.txt` 在首个提交新增，最后删除。净变化只有 4 项，合计新增 2 行、删除 2 行。原样改名 `改名 前.txt` → `改名 后.txt`，删除 `删除.txt`，新增 `新增.txt`，将 `说明.md` 从“基线说明”改为“最终说明”。
3. 选择**推送当前分支…**，核对目标为 `origin` 的 `refs/heads/main`，提交为完整的 `Tip`。取消后应保持原状。重新预览并点击**确认推送**，检查 `Push` 变为 0 / 0，`Linked` 仍在 `Base` 且变为 0 / 3。`Backup` 与 `backup/main` 保持基线。裸仓不应出现标签，`Tag` 是本地附注标签对象的完整 ID。
4. 预览、取消和成功后都核对 `MM 说明.md` 与 `?? 草稿.txt`。索引保留“已暂存的说明”，磁盘保留“未暂存的说明”和“未跟踪的草稿”。提交草稿应保留。逐个检查表中的拒绝场景，确认实际目标和本地状态不变，不执行强制推送、合并或变基。

核对函数按初始样本和仅推送 `main` 两种状态检查。手动获取、主动改写分支或首次发布请另建一轮。脚本不启动桌面程序，界面行为和脱敏效果需单独验收。
