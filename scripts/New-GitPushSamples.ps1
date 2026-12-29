#requires -Version 7.0
<#
.SYNOPSIS
在唯一的本机临时目录中建立普通推送、拒绝推送和首次发布分支的离线样本。
.DESCRIPTION
各场景使用不同的目标分支或裸仓。完整提交和标签标识保存在 Root 下的 ids.json。
不接受已有仓库路径，不修改调用者的 Git 配置，不清理本轮或以往的样本。
.PARAMETER Verify
只读核对待交付的全部样本，不执行待验收的推送。检查失败时抛出异常并保留现场。
.OUTPUTS
一个路径对象，含 Root、Bare、Push、Linked、Peer、Backup、Diverged、Stale、NoUpstream、
Rejected 和 RejectedBare。各字段均为绝对目录路径。
#>
[CmdletBinding()]
param([switch]$Verify)

$ErrorActionPreference = 'Stop'

<#
.SYNOPSIS
用隔离的配置、模板、身份和文件协议运行 Git。仅修改子进程的环境，保留样本自身的接收钩子。
.PARAMETER Repository
本次推送样本根目录下的一级仓库目录，初始化和克隆也在该目录中运行。
.PARAMETER Arguments
按原始参数边界传递给 Git 的子命令和选项，保留中文、空格及引用表达式。
.PARAMETER Read
返回去除末尾换行的 UTF-8 标准输出，保留状态列的前导空格和路径间的空字符。默认不输出。
#>
function Invoke-PushGit([string]$Repository, [string[]]$Arguments, [switch]$Read) {
    # 先消解路径中的上级目录，再核对临时根目录和样本名称，防止核对时误选日常仓库。
    $root = [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($Repository))
    if (-not [IO.Path]::IsPathFullyQualified($Repository) -or
        [IO.Path]::GetDirectoryName($root) -ne [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath()) -or
        [IO.Path]::GetFileName($root) -cnotmatch '^codenest-git-push-[0-9a-f]{32} 推送样本$') {
        throw "拒绝在推送样本目录外执行 Git 命令（$Repository）。"
    }
    # 不继承外部的仓库定位、配置注入、URL 改写、凭据助手或模板钩子。
    $empty = Join-Path $root '空模板'
    $start = [Diagnostics.ProcessStartInfo]::new('git')
    $start.UseShellExecute = $false
    $start.WorkingDirectory = $Repository
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $start.StandardErrorEncoding = [Text.Encoding]::UTF8
    foreach ($name in @($start.Environment.Keys)) {
        if ($name -like 'GIT_*') { [void]$start.Environment.Remove($name) }
    }
    $start.Environment['HOME'] = $empty
    $start.Environment['XDG_CONFIG_HOME'] = $empty
    $start.Environment['GIT_CONFIG_NOSYSTEM'] = '1'
    $start.Environment['GIT_CONFIG_GLOBAL'] = Join-Path $root 'empty.config'
    $start.Environment['GIT_ATTR_NOSYSTEM'] = '1'
    $start.Environment['GIT_TEMPLATE_DIR'] = $empty
    $start.Environment['GIT_CEILING_DIRECTORIES'] = $root
    $start.Environment['GIT_ALLOW_PROTOCOL'] = 'file'
    $start.Environment['GIT_TERMINAL_PROMPT'] = '0'
    # 固定身份和时间，使不同轮次的同一提交和附注标签可以直接对照。
    $start.Environment['GIT_AUTHOR_NAME'] = '推送样本'
    $start.Environment['GIT_AUTHOR_EMAIL'] = 'push@example.invalid'
    $start.Environment['GIT_AUTHOR_DATE'] = '2026-01-01T00:00:00+00:00'
    $start.Environment['GIT_COMMITTER_NAME'] = $start.Environment['GIT_AUTHOR_NAME']
    $start.Environment['GIT_COMMITTER_EMAIL'] = $start.Environment['GIT_AUTHOR_EMAIL']
    $start.Environment['GIT_COMMITTER_DATE'] = $start.Environment['GIT_AUTHOR_DATE']
    $options = @(
        '--no-optional-locks', '-c', 'core.autocrlf=false', '-c', 'core.quotepath=false',
        '-c', 'commit.gpgSign=false', '-c', 'push.gpgSign=false', '-c', 'maintenance.auto=false'
    )
    foreach ($argument in $options + $Arguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        # 同时排空两个管道，避免克隆、获取和推送的进度信息阻塞子进程。
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) {
            throw "推送样本执行 git $($Arguments[0]) 失败（$Repository）$($stderr.GetAwaiter().GetResult())"
        }
        if ($Read) { $stdout.GetAwaiter().GetResult().TrimEnd("`r`n".ToCharArray()).Replace("`r`n", "`n") }
    } finally {
        $process.Dispose()
    }
}

<#
.SYNOPSIS
逐字比较 Git 输出，保留大小写、双列状态和文件名边界。
.PARAMETER Repository
本轮需要核对的工作树或裸仓。
.PARAMETER Arguments
检查提交、引用、分支配置或文件内容的只读 Git 参数。
.PARAMETER Expected
预期的完整输出。空字符串表示没有匹配的引用、上游或工作树改动。
#>
function Assert-PushGit([string]$Repository, [string[]]$Arguments, [string]$Expected) {
    $actual = Invoke-PushGit $Repository $Arguments -Read
    if (-not [string]::Equals($actual, $Expected, [StringComparison]::Ordinal)) {
        throw "推送样本检查失败（$Repository）git $($Arguments -join ' ')，预期「$Expected」，实际「$actual」。".Replace("`0", '␀')
    }
}

<#
.SYNOPSIS
在指定工作树从基线创建一条独有提交，用不同文件区分同伴更新、各个本地分支和首次发布。
.PARAMETER Repository
准备在当前分支提交的样本副本。
.PARAMETER Name
新文件的名称（不含扩展名），同时用于文件原文和提交标题。
#>
function Add-PushCommit([string]$Repository, [string]$Name) {
    [IO.File]::WriteAllText((Join-Path $Repository "$Name.txt"), "$Name`n")
    Invoke-PushGit $Repository @('add', '--', "$Name.txt")
    Invoke-PushGit $Repository @('commit', '-m', $Name)
}

<#
.SYNOPSIS
只读核对生成时记录的完整标识、各裸仓全部引用、两棵关联工作树、独立副本和未提交内容。
.PARAMETER Sample
本轮脚本返回的目录对象。可在关闭预览或拒绝推送后再次核对同一批样本。
.PARAMETER Pushed
预期 Push 已成功推送 main，只有 Bare 的 main 和共享的 origin/main 应前进到原本地提交。
.PARAMETER Published
预期 NoUpstream 已首次发布同名分支并设置上游。可与 Pushed 组合，两个操作互不依赖。
#>
function Test-PushSample($Sample, [switch]$Pushed, [switch]$Published) {
    $ids = [IO.File]::ReadAllText((Join-Path $Sample.Root 'ids.json')) | ConvertFrom-Json
    $base = $ids.Base
    $main = if ($Pushed) { $ids.Tip } else { $base }
    # 精确比较全部引用，可同时发现误送的标签、备用远端改动和意外创建的分支。
    $refs = @('for-each-ref', '--format=%(refname) %(objectname)')
    $publishedRef = if ($Published) { "refs/heads/qa/first-push $($ids.NoUpstream)`n" } else { '' }
    Assert-PushGit $Sample.Bare $refs "refs/heads/main $main`nrefs/heads/qa/diverged $($ids.Peer)`n${publishedRef}refs/heads/qa/stale $($ids.Peer)"
    Assert-PushGit $Sample.Backup $refs "refs/heads/main $base"
    Assert-PushGit $Sample.RejectedBare $refs "refs/heads/main $base"
    Assert-PushGit $Sample.Bare @('rev-parse', 'qa/stale^') $base
    if ($ids.Stale -ceq $ids.Peer) { throw '缓存过期样本必须与实际远端各有一个独有提交。' }
    if (-not [IO.File]::Exists((Join-Path $Sample.RejectedBare 'hooks/pre-receive'))) {
        throw '拒绝样本缺少 pre-receive 钩子。'
    }

    # Linked 和 Push 共用远端跟踪引用。Peer、Stale 等副本没有获取其他分支后续的推进。
    $branches = [ordered]@{
        Push = 'main'                 # 本地三次提交及分层修改所在的主工作树。
        Linked = 'qa/linked'          # 本地仍在基线，跟踪主工作树的同一个 origin/main。
        Peer = 'main'                 # 同伴切回基线，缓存的 main 不随 Push 的操作移动。
        Diverged = 'qa/diverged'      # 已获取同伴的独有提交。
        Stale = 'qa/stale'            # 仍缓存同伴推进之前的基线。
        NoUpstream = 'qa/first-push'  # 初始仅本地存在，首次发布后跟踪 origin 上的同名分支。
        Rejected = 'main'             # 使用另一座带拒绝钩子的裸仓。
    }
    $status = @('status', '--porcelain=v1', '--untracked-files=all')
    foreach ($key in $branches.Keys) {
        $repo = $Sample.$key
        $branch = $branches[$key]
        $origin = if ($key -eq 'Rejected') { $Sample.RejectedBare } else { $Sample.Bare }
        $upstream = switch ($key) {
            'NoUpstream' { if ($Published) { "refs/remotes/origin/$branch" } else { '' } }
            'Linked' { 'refs/remotes/origin/main' }
            default { "refs/remotes/origin/$branch" }
        }
        Assert-PushGit $repo @('remote', 'get-url', '--push', '--all', 'origin') $origin
        Assert-PushGit $repo @('symbolic-ref', 'HEAD') "refs/heads/$branch"
        Assert-PushGit $repo @('for-each-ref', '--format=%(upstream)', "refs/heads/$branch") $upstream
        if ($key -ne 'Push') { Assert-PushGit $repo $status '' }
    }
    $counts = @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}')
    $ahead = if ($Pushed) { 0 } else { 3 }
    Assert-PushGit $Sample.Push $counts "$ahead`t0"
    Assert-PushGit $Sample.Push @('rev-list', '--reverse', 'HEAD') "$base`n$($ids.First)`n$($ids.Second)`n$($ids.Tip)"
    Assert-PushGit $Sample.Push @('remote', 'get-url', '--push', '--all', 'backup') $Sample.Backup
    # 在同伴更新前克隆的旁支缓存能暴露额外的整仓获取，即使 main 的缓存看起来正确。
    Assert-PushGit $Sample.Push @('rev-parse', 'origin/main', 'backup/main', 'origin/qa/diverged', 'origin/qa/stale') "$main`n$base`n$base`n$base"
    Assert-PushGit $Sample.Push @('config', '--bool', 'push.followTags') 'true'
    Assert-PushGit $Sample.Push @('cat-file', '-t', 'qa/local-only') 'tag'
    Assert-PushGit $Sample.Push @('rev-parse', 'qa/local-only', 'qa/local-only^{}') "$($ids.Tag)`n$($ids.Tip)"
    $trees = Invoke-PushGit $Sample.Push @('worktree', 'list', '--porcelain') -Read
    Assert-PushGit $Sample.Linked @('worktree', 'list', '--porcelain') $trees
    Assert-PushGit $Sample.Linked @('rev-parse', 'HEAD', 'origin/main') "$base`n$main"
    Assert-PushGit $Sample.Peer @('rev-parse', 'HEAD', 'origin/main', 'qa/stale') "$base`n$base`n$($ids.Peer)"
    foreach ($key in @('Diverged', 'Stale', 'Rejected', 'NoUpstream')) {
        Assert-PushGit $Sample.$key @('rev-parse', 'HEAD', 'HEAD^') "$($ids.$key)`n$base"
    }
    Assert-PushGit $Sample.Diverged @('rev-parse', '@{upstream}') $ids.Peer
    Assert-PushGit $Sample.Diverged $counts "1`t1"
    foreach ($repo in @($Sample.Stale, $Sample.Rejected)) {
        Assert-PushGit $repo @('rev-parse', '@{upstream}') $base
        Assert-PushGit $repo $counts "1`t0"
    }
    # 首次发布既要核对服务器，也要核对独立副本写入的唯一配置和本机缓存。其他工作树不得被顺便获取。
    $publishedTracking = 'refs/remotes/origin/qa/first-push'
    $trackedTip = if ($Published) { $ids.NoUpstream } else { '' }
    Assert-PushGit $Sample.NoUpstream @('for-each-ref', '--format=%(objectname)', $publishedTracking) $trackedTip
    Assert-PushGit $Sample.Push @('for-each-ref', $publishedTracking) ''
    Assert-PushGit $Sample.NoUpstream @('rev-parse', 'origin/main', 'origin/qa/diverged', 'origin/qa/stale') "$base`n$base`n$base"
    if ($Published) {
        Assert-PushGit $Sample.NoUpstream @('config', '--local', '--get-all', 'branch.qa/first-push.remote') 'origin'
        Assert-PushGit $Sample.NoUpstream @('config', '--local', '--get-all', 'branch.qa/first-push.merge') 'refs/heads/qa/first-push'
        Assert-PushGit $Sample.NoUpstream $counts "0`t0"
    }

    # 始终用原始端点比较，成功推送后仍可核对当时的预览。过渡文件不计入净变化。
    $changes = @('D', '删除.txt', 'R100', '改名 前.txt', '改名 后.txt', 'A', '新增.txt', 'M', '说明.md', '') -join "`0"
    Assert-PushGit $Sample.Push @('diff', '--name-status', '--find-renames', '-z', $base, $ids.Tip, '--') $changes
    Assert-PushGit $Sample.Push @('show', 'HEAD^:过渡.txt') '只在中间提交存在'
    Assert-PushGit $Sample.Push $status "MM 说明.md`n?? 草稿.txt"
    Assert-PushGit $Sample.Push @('show', 'HEAD:说明.md') '最终说明'
    Assert-PushGit $Sample.Push @('show', ':说明.md') '已暂存的说明'
    if ([IO.File]::ReadAllText((Join-Path $Sample.Push '说明.md')) -cne "未暂存的说明`n" -or
        [IO.File]::ReadAllText((Join-Path $Sample.Push '草稿.txt')) -cne "未跟踪的草稿`n") {
        throw '推送样本的工作树说明或未跟踪草稿已被改写。'
    }
}

<#
.SYNOPSIS
只读核对 NoUpstream 从添加备用远端到向异名上游普通推送的一个阶段。
.DESCRIPTION
仅查询本轮的配置、引用、提交和工作树，不执行远端操作。成功时无输出，失败时只报告核对项。
本流程与 Test-PushSample 的首次发布共用同一分支，请从新一轮样本开始，分开验收。
.PARAMETER Sample
点调用脚本返回的路径对象，NoUpstream 使用现有的 Backup 裸仓，Push 的备用缓存应始终不变。
.PARAMETER Stage
Initial 仅有 origin，Added 已添加 backup，Fetched 已获取 backup/main，Linked 已关联该上游，
Pushed 已将本地 qa/first-push 的提交快进推送到 backup/main。每次操作后单独核对对应阶段。
.EXAMPLE
$s = . ./scripts/New-GitPushSamples.ps1 -Verify
Test-RemoteSetupSample $s -Stage Initial
#>
function Test-RemoteSetupSample {
    param(
        [Parameter(Mandatory, Position = 0)]$Sample,
        [Parameter(Mandatory)][ValidateSet('Initial', 'Added', 'Fetched', 'Linked', 'Pushed')][string]$Stage
    )

    $check = '远端、获取映射和分支配置的取值及唯一性'
    try {
        $repo = $Sample.NoUpstream
        # 每步保留前一步的结果。添加不获取，获取不关联，关联不推送。
        $added = $Stage -ne 'Initial'
        $fetched = $Stage -in 'Fetched', 'Linked', 'Pushed'
        $linked = $Stage -in 'Linked', 'Pushed'

        # 按 Git 的「键 + 换行 + 值 + 空字符」逐项消去预期记录。顺序无关，重复项和空值都不能被覆盖。
        $expected = [Collections.Generic.HashSet[string]]::new([string[]]@(
            "remote.origin.url`n$($Sample.Bare)"
            "remote.origin.fetch`n+refs/heads/*:refs/remotes/origin/*"
            "branch.main.remote`norigin"
            "branch.main.merge`nrefs/heads/main"
            if ($added) {
                "remote.backup.url`n$($Sample.Backup)"
                "remote.backup.fetch`n+refs/heads/*:refs/remotes/backup/*"
            }
            if ($linked) {
                "branch.qa/first-push.remote`nbackup"
                "branch.qa/first-push.merge`nrefs/heads/main"
            }
        ), [StringComparer]::Ordinal)
        # 不展开外部配置，拒绝额外的工作树配置、地址改写及可能触发过滤器或按需下载的设置。
        $keys = '^(remote|branch|url|push|include|includeif|filter)\.|^extensions\.(worktreeconfig|partialclone)$'
        $config = Invoke-PushGit $repo @('config', '--local', '--no-includes', '--null', '--get-regexp', $keys) -Read
        foreach ($entry in $config.Split([char]0, [StringSplitOptions]::RemoveEmptyEntries)) {
            if (-not $expected.Remove($entry)) { throw '存在重复、额外或错误的配置。' }
        }
        if ($expected.Count) { throw '缺少预期配置。' }
        $remotes = if ($added) { "backup`norigin" } else { 'origin' }
        Assert-PushGit $repo @('remote') $remotes

        # Invoke-PushGit 已限定临时目录。只读取同一轮的原始标识，避免用误推或误取的引用反推预期值。
        $check = '样本目录和基线'
        foreach ($path in @($repo, $Sample.Bare, $Sample.Backup, $Sample.Push)) {
            if ([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($path)) -cne $Sample.Root) {
                throw '样本目录不属于同一轮。'
            }
        }
        $ids = [IO.File]::ReadAllText((Join-Path $Sample.Root 'ids.json')) | ConvertFrom-Json -ErrorAction Stop
        $base = $ids.Base
        $tip = $ids.NoUpstream
        $target = if ($Stage -eq 'Pushed') { $tip } else { $base }

        # 同时比较引用名、对象和符号指向，防止同一提交上的错误分支或别名冒充目标。
        $check = '本地分支及远端跟踪引用'
        $refs = @('for-each-ref', '--format=%(refname) %(objectname)%(if)%(symref)%(then) -> %(symref)%(end)')
        $localRefs = @(
            "refs/heads/main $base"
            "refs/heads/qa/first-push $tip"
            if ($fetched) {
                # 应用获取时关闭自动跟随 HEAD，命令行 Git 则可能附带创建指向 main 的符号引用。
                if (Invoke-PushGit $repo ($refs + 'refs/remotes/backup/HEAD') -Read) {
                    "refs/remotes/backup/HEAD $target -> refs/remotes/backup/main"
                }
                "refs/remotes/backup/main $target"
            }
            "refs/remotes/origin/HEAD $base -> refs/remotes/origin/main"
            "refs/remotes/origin/main $base"
            "refs/remotes/origin/qa/diverged $base"
            "refs/remotes/origin/qa/stale $base"
        ) -join "`n"
        Assert-PushGit $repo $refs $localRefs

        $check = '当前分支、提交和工作树'
        Assert-PushGit $repo @('symbolic-ref', 'HEAD') 'refs/heads/qa/first-push'
        Assert-PushGit $repo @('rev-parse', 'HEAD', 'HEAD^') "$tip`n$base"
        Assert-PushGit $repo @('-c', 'core.fsmonitor=false', 'status', '--porcelain=v1', '--untracked-files=all') ''

        # 获取不能自动关联上游。关联后比较 Git 实际解析的上游，推送前领先一次，推送后两端同步。
        $check = '异名上游和领先落后数'
        $upstream = if ($linked) { 'refs/remotes/backup/main' } else { '' }
        Assert-PushGit $repo @('for-each-ref', '--format=%(upstream)', 'refs/heads/qa/first-push') $upstream
        if ($fetched) {
            $range = if ($linked) { 'HEAD...@{upstream}' } else { 'HEAD...refs/remotes/backup/main' }
            $ahead = if ($Stage -eq 'Pushed') { 0 } else { 1 }
            Assert-PushGit $repo @('rev-list', '--left-right', '--count', $range) "$ahead`t0"
        }

        # origin 裸仓的旁支已被同伴推进，本地缓存仍在基线。备用裸仓只允许 main 前进。
        $check = '主裸仓的默认分支和完整引用'
        Assert-PushGit $Sample.Bare @('symbolic-ref', 'HEAD') 'refs/heads/main'
        Assert-PushGit $Sample.Bare $refs "refs/heads/main $base`nrefs/heads/qa/diverged $($ids.Peer)`nrefs/heads/qa/stale $($ids.Peer)"
        $check = '备用裸仓的默认分支和完整引用'
        Assert-PushGit $Sample.Backup @('symbolic-ref', 'HEAD') 'refs/heads/main'
        Assert-PushGit $Sample.Backup $refs "refs/heads/main $target"
        $check = '普通推送副本的备用远端缓存'
        $pushRefs = $refs + 'refs/remotes/backup/main' + 'refs/remotes/backup/qa/first-push'
        Assert-PushGit $Sample.Push $pushRefs "refs/remotes/backup/main $base"
    } catch {
        # 旧断言会附带 Git 原文、路径和实际值。本入口只输出受控的阶段与核对项。
        throw "远端设置样本核对失败（$Stage，$check）。"
    }
}

<#
.SYNOPSIS
从同一基线建立三个独立裸仓和各工作树。先分配独立目标，再让同伴只推进分叉和过期场景。
.OUTPUTS
全部目录的绝对路径。原始完整标识另存到本轮根目录，以便桌面操作后重复核对。
#>
function New-PushSample {
    # 文件协议也能访问共享盘，Windows 下提前拒绝 UNC 或映射的网络临时目录。
    $temp = [IO.Path]::GetTempPath()
    if ($IsWindows -and ($temp -match '^[\\/]{2}' -or
        [IO.DriveInfo]::new([IO.Path]::GetPathRoot($temp)).DriveType -eq [IO.DriveType]::Network)) {
        throw '请将系统临时目录设置为本机目录后再生成推送样本。'
    }
    $name = 'codenest-git-push-' + [Guid]::NewGuid().ToString('N') + ' 推送样本'
    $root = (New-Item -ItemType Directory -Path (Join-Path $temp $name)).FullName
    Write-Verbose "本轮推送样本目录 $root"
    $null = New-Item -ItemType Directory -Path (Join-Path $root '空模板')
    $null = New-Item -ItemType File -Path (Join-Path $root 'empty.config')
    $sample = [ordered]@{ Root = $root }  # 本轮唯一的临时根目录，含原始标识和各个平级仓库。
    $directories = [ordered]@{
        Bare = '本机 裸仓.git'           # 共享主裸仓，分别接收 main 和两条测试分支。
        Push = '普通 推送'               # main 领先三次，保留分层修改、未跟踪文件和附注标签。
        Linked = '关联 工作树'           # 共享 Push 的引用和对象，独立检出 qa/linked。
        Peer = '同伴 副本'               # 创建基线和同伴提交，最后检出 main。
        Backup = '备用 裸仓.git'         # 普通推送样本保持基线，异名上游验收时接收 NoUpstream 的提交。
        Diverged = '双方 分叉'           # 已知本地和远端各有一次独有提交。
        Stale = '缓存 过期'              # 尚未获取同伴更新，只有实际推送才发现分叉。
        NoUpstream = '首次 发布'         # 已有本地提交和 origin，当前分支尚无上游。
        Rejected = '接收 拒绝'           # 本地可快进推送，接收端主动拒绝。
        RejectedBare = '拒绝 裸仓.git'   # 只在这座裸仓安装 pre-receive，避免影响其他场景。
    }
    foreach ($entry in $directories.GetEnumerator()) {
        $sample[$entry.Key] = (New-Item -ItemType Directory -Path (Join-Path $root $entry.Value)).FullName
    }

    # 固定 UTF-8 无 BOM 和 LF。各文件原文不同，确保纯改名不会误配为另一对增删。
    $peer = $sample.Peer
    Invoke-PushGit $peer @('init', '--initial-branch=main', '.')
    [IO.File]::WriteAllText((Join-Path $peer '说明.md'), "基线说明`n")
    [IO.File]::WriteAllText((Join-Path $peer '改名 前.txt'), "改名时保留原文`n")
    [IO.File]::WriteAllText((Join-Path $peer '删除.txt'), "此文件将被移除`n")
    Invoke-PushGit $peer @('add', '--', '.')
    Invoke-PushGit $peer @('commit', '-m', '建立推送样本基线')
    foreach ($bare in @($sample.Bare, $sample.Backup, $sample.RejectedBare)) {
        Invoke-PushGit $bare @('init', '--bare', '--initial-branch=main', '.')
    }
    # 仅主裸仓登记为同伴的 origin。另两个裸仓用本机绝对路径各接收一次基线。
    Invoke-PushGit $peer @('remote', 'add', 'origin', $sample.Bare)
    Invoke-PushGit $peer @('push', '-u', 'origin', 'main')
    Invoke-PushGit $peer @('push', 'origin', 'main:refs/heads/qa/diverged', 'main:refs/heads/qa/stale')
    Invoke-PushGit $peer @('push', $sample.Backup, 'main:refs/heads/main')
    Invoke-PushGit $peer @('push', $sample.RejectedBare, 'main:refs/heads/main')
    # 禁用克隆硬链接。只让关联工作树与 Push 共享本地引用、远端缓存及对象库。
    foreach ($key in @('Push', 'NoUpstream', 'Rejected', 'Diverged', 'Stale')) {
        $origin = if ($key -eq 'Rejected') { $sample.RejectedBare } else { $sample.Bare }
        $branch = if ($key -in 'Diverged', 'Stale') { 'qa/' + $key.ToLowerInvariant() } else { 'main' }
        Invoke-PushGit $sample[$key] @('clone', '--no-local', '--branch', $branch, '--', $origin, '.')
    }
    $push = $sample.Push
    Invoke-PushGit $push @('worktree', 'add', '--track', '-b', 'qa/linked', $sample.Linked, 'origin/main')
    Invoke-PushGit $push @('remote', 'add', 'backup', $sample.Backup)
    Invoke-PushGit $push @('fetch', '--no-tags', '--no-write-fetch-head', 'backup')

    # 三次提交合并比较后有四项变化。首尾两次修改说明，中间提交保留过渡文件。
    [IO.File]::WriteAllText((Join-Path $push '说明.md'), "修订中的说明`n")
    [IO.File]::WriteAllText((Join-Path $push '过渡.txt'), "只在中间提交存在`n")
    Invoke-PushGit $push @('add', '--', '.')
    Invoke-PushGit $push @('commit', '-m', '修订说明并添加过渡文件')
    Invoke-PushGit $push @('mv', '--', '改名 前.txt', '改名 后.txt')
    Invoke-PushGit $push @('rm', '--', '删除.txt')
    [IO.File]::WriteAllText((Join-Path $push '新增.txt'), "待推送的新文件`n")
    Invoke-PushGit $push @('add', '--', '新增.txt')
    Invoke-PushGit $push @('commit', '-m', '改名并增删中文文件')
    [IO.File]::WriteAllText((Join-Path $push '说明.md'), "最终说明`n")
    Invoke-PushGit $push @('rm', '--', '过渡.txt')
    Invoke-PushGit $push @('commit', '-am', '定稿说明并移除过渡文件')
    # 标签指向待推送提交，普通推送须显式避免随附标签。未提交版本均不应进入预览。
    Invoke-PushGit $push @('tag', '-a', 'qa/local-only', '-m', '只应留在本地的附注标签')
    Invoke-PushGit $push @('config', 'push.followTags', 'true')
    [IO.File]::WriteAllText((Join-Path $push '说明.md'), "已暂存的说明`n")
    Invoke-PushGit $push @('add', '--', '说明.md')
    [IO.File]::WriteAllText((Join-Path $push '说明.md'), "未暂存的说明`n")
    [IO.File]::WriteAllText((Join-Path $push '草稿.txt'), "未跟踪的草稿`n")

    # 让两条目标分支分别前进到同一个同伴提交。只获取 Diverged，故 Stale 仍显示领先一次。
    Add-PushCommit $sample.Diverged '分叉副本独有的提交'
    Add-PushCommit $sample.Stale '过期副本独有的提交'
    Invoke-PushGit $peer @('switch', '--track', 'origin/qa/stale')
    Add-PushCommit $peer '同伴独有的提交'
    Invoke-PushGit $peer @('push', 'origin', 'HEAD:refs/heads/qa/diverged', 'HEAD:refs/heads/qa/stale')
    Invoke-PushGit $peer @('switch', 'main')
    Invoke-PushGit $sample.Diverged @('fetch', '--no-tags', '--no-write-fetch-head', 'origin')
    Invoke-PushGit $sample.NoUpstream @('switch', '--no-track', '-c', 'qa/first-push')
    Add-PushCommit $sample.NoUpstream '仅本地的首次发布提交'
    Add-PushCommit $sample.Rejected '等待接收端拒绝的提交'

    # 只打印固定的假地址与标记，不解析输入、不访问网络。Git for Windows 可直接运行带 shebang 的脚本。
    $hooks = [IO.Directory]::CreateDirectory((Join-Path $sample.RejectedBare 'hooks'))
    $hook = Join-Path $hooks.FullName 'pre-receive'
    [IO.File]::WriteAllText($hook, "#!/bin/sh`necho 'CN_PUSH_TEST_ONLY https://placeholder:sample-only@host.invalid/repo?token=fake-only' >&2`nexit 1`n")
    if (-not $IsWindows) {
        chmod +x -- $hook
        if ($LASTEXITCODE -ne 0) { throw "无法设置接收钩子的可执行权限（$hook）。" }
    }

    # 单独落盘，保证返回对象只含目录。即使推送后跟踪引用移动，也能按原始 ID 核对。
    $ids = [ordered]@{
        Base = Invoke-PushGit $peer @('rev-parse', 'main') -Read                 # 各样本共同基线。
        First = Invoke-PushGit $push @('rev-parse', 'HEAD~2') -Read              # 首次修改说明并引入过渡文件。
        Second = Invoke-PushGit $push @('rev-parse', 'HEAD^') -Read              # 改名、删除和新增文件。
        Tip = Invoke-PushGit $push @('rev-parse', 'HEAD') -Read                  # 主分支预期送达的最终提交。
        Tag = Invoke-PushGit $push @('rev-parse', 'refs/tags/qa/local-only') -Read  # 附注标签对象本身。
        Peer = Invoke-PushGit $peer @('rev-parse', 'qa/stale') -Read             # 两条拒绝分支的实际远端提交。
        Diverged = Invoke-PushGit $sample.Diverged @('rev-parse', 'HEAD') -Read  # 本地已知分叉端点。
        Stale = Invoke-PushGit $sample.Stale @('rev-parse', 'HEAD') -Read        # 本地缓存过期端点。
        NoUpstream = Invoke-PushGit $sample.NoUpstream @('rev-parse', 'HEAD') -Read  # 首次发布候选提交。
        Rejected = Invoke-PushGit $sample.Rejected @('rev-parse', 'HEAD') -Read  # 钩子应拒绝的本地提交。
    }
    [IO.File]::WriteAllText((Join-Path $root 'ids.json'), ($ids | ConvertTo-Json))
    [pscustomobject]$sample
}

$result = New-PushSample
if ($Verify) { Test-PushSample $result }
$result
