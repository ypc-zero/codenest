# Git 远端样本与验收

用一个本机裸仓模拟远端。打开 `Local` 时，工作台应显示本地与上次获取的缓存同步。确认获取 `origin` 后，应显示本地落后 1 个提交，原来的改动和提交草稿都还在。

## 生成与离线自检

在项目根目录用 PowerShell 7 运行[样本脚本](../scripts/New-GitRemoteSamples.ps1)。需要安装 Git，无需服务、网络、账户或全局 Git 配置。

```powershell
$sample = & .\scripts\New-GitRemoteSamples.ps1 -Verify -Verbose
$sample | Format-List
```

`-Verify` 先在另一套独立样本上检查跟踪状态，实际执行一次 `git fetch --no-tags --no-write-fetch-head origin`，比较获取前后的两个工作树。检查失败会抛出异常并保留验证目录。通过后只清理这份验证副本，再创建并返回初始样本。日常生成可省略 `-Verify -Verbose`。

每次只返回一个平坦的路径对象。`Root` 位于系统临时目录，名称为 `codenest-git-remote-<32 位小写十六进制 GUID> 远端样本`，包含中文和空格。其余字段均为该目录下的绝对路径。脚本只为 Git 子进程设置空配置、空模板、禁用钩子与签名、固定提交身份和时间，并限制传输为本机文件协议。调用方的工作目录和环境变量保持原样。

## 对照各类仓库

只把本轮输出中的工作树添加到隔离的 CodeNest 验收环境。应用请使用独立的测试数据和空白 Git 配置，脚本的子进程设置不会传到另行启动的应用。

| 字段 | 初始状态与检查重点 |
|---|---|
| `Bare` | 本机裸仓，`main` 有两个提交。仅作传输端，不作为普通项目打开。 |
| `Local` | `main` 跟踪 `origin/main`。`origin`、`backup` 指向同一裸仓，各自的 `main` 缓存都停在基线。相对缓存领先 0、落后 0。 |
| `Peer` | 干净的第二份普通副本，已推送“同伴推送一次更新”，与裸仓同步。该提交新增 `同伴更新.txt`。 |
| `Linked` | `Local` 的关联工作树，独立分支 `qa/linked` 也跟踪 `origin/main`。共享引用，索引独立，工作树干净。 |
| `Diverged` | 本地和已缓存的 `origin/main` 各有一个独有提交，应同时显示领先 1、落后 1。 |
| `Gone` | `main` 仍配置了 `origin/retired` 上游。临时分支及其跟踪引用都已删除，应提示跟踪目标消失。 |
| `NoRemote` | 有提交的 `main`，没有远端，无可选的获取目标。 |
| `NoUpstream` | 已有 `origin` 和 `origin/main`，当前 `main` 没有设置上游，不应推断为同步。 |

## 工作台手动验收

1. 打开 `Local` 和 `Linked`。在 `Local` 的提交说明中填写“获取后保留这份草稿”，选中已暂存的文件。`Linked` 保持干净，此时没有提交说明框。记下两个分支和三个文件的状态。打开历史、切换标签、恢复焦点和刷新都不应主动获取。此时缓存仍指向基线。
2. 点击 `Local` 顶栏的 **↑0 ↓0**，核对“远端与上游”中的工作树和 `origin`。先改选 `backup`，然后关闭面板，检查引用、改动和草稿保持原样。关闭预览不会执行获取。已经开始获取后，“收起”只关闭面板，需点“取消获取”才能请求停止。
3. 再次选择 `origin` 并确认。两个工作树都应读到更新后的 `origin/main`，各自落后 1。`backup/main` 仍停在基线。历史中查看全部分支并显示远端引用，应能看到同伴的新提交。本地分支没有合并或移动，两个工作树都不应出现 `同伴更新.txt`。
4. 回到改动页，核对 `Local` 的提交草稿、选中项和差异仍在。`Linked` 保持干净。`Local` 已暂存的 `已暂存.txt` 显示“只加入索引的修改”，未暂存的 `未暂存.txt` 显示“只保留在工作树的修改”，未跟踪的 `未跟踪.txt` 显示“尚未加入索引的新文件”。

下面的可选命令会**另建一轮样本**，可配合上面步骤在关闭预览和确认获取后分别检查磁盘。请使用这次打印的路径。脚本块在局部作用域加载同一套隔离命令，按提示在工作台完成操作后再回车。

```powershell
& {
    $s = . .\scripts\New-GitRemoteSamples.ps1
    $s | Format-List | Out-Host
    $base = Invoke-SampleGit $s.Local @('rev-parse', 'HEAD') -Read
    $tip = Invoke-SampleGit $s.Bare @('rev-parse', 'main') -Read
    $localBefore = Get-SampleSnapshot $s.Local
    $linkedBefore = Get-SampleSnapshot $s.Linked
    # 关闭预览后仍应看到基线，确认获取后才应看到裸仓的新提交。
    $checks = [ordered]@{
        '完成离线查看并关闭预览后按回车' = $base
        '在 Local 确认获取 origin 并等待刷新后按回车' = $tip
    }
    foreach ($check in $checks.GetEnumerator()) {
        [void](Read-Host $check.Key)
        Assert-SampleGit $s.Local @('rev-parse', 'origin/main') $check.Value
        Assert-SampleGit $s.Bare @('rev-parse', 'main') $tip
        if ((Get-SampleSnapshot $s.Local) -cne $localBefore -or (Get-SampleSnapshot $s.Linked) -cne $linkedBefore) {
            throw '分支、HEAD、标签、backup、索引或文件发生了意外变化。'
        }
    }
    Assert-SampleGit $s.Local @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}') "0`t1"
    '两次磁盘核对通过。请在工作台核对 Local 的草稿。'
}
```

对照使用 `git ls-files --stage` 检查索引的路径、模式和对象标识，用分层状态及工作树文件的 SHA-256 检查内容，包括未跟踪文件。Fetch 会下载 Git 对象，在本例中只应推进所选远端的跟踪引用。草稿和确认操作需在界面核对，脚本不读取应用数据库。

## 复测与清理

- **改选备用远端**。另生成初始样本，仅获取 `backup`。`backup/main` 前进，`origin/main` 保持原值，当前分支相对上游仍为同步。
- **模拟获取失败**。另生成样本，仅在该轮 `Root` 内临时改名 `Bare` 目录。确认获取应失败，引用、索引、文件和草稿保留。恢复原名后手动重试。该场景只模拟本机目标不可用，不覆盖真实网络和凭据交互。
- **再次模拟同伴提交**。在上面脚本块结束前，可用下列命令让 `Peer` 再推进本轮裸仓一次。刷新仍应显示上次获取的结果，再次确认获取 `origin` 后才会落后 2 个提交。这里的推送仅用于构造验收数据。

```powershell
[IO.File]::AppendAllText((Join-Path $s.Peer '同伴更新.txt'), "再次更新`n")
Invoke-SampleGit $s.Peer @('commit', '-am', '同伴再次更新')
Invoke-SampleGit $s.Peer @('push', 'origin', 'main')
```

结束后先关闭相关标签和占用样本的进程。只清理本轮输出中核对过的 `Root` 完整路径，不要按前缀批量清理临时目录。
