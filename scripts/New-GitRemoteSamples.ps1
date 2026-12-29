#requires -Version 7.0
<#
.SYNOPSIS
在新的临时目录中建立 CodeNest 离线跟踪与手动获取样本，所有远端都指向同一个本地裸仓。
.DESCRIPTION
固定提交身份、时间和文件内容。生成结束时 Peer 已推送第二个提交，Local 的两个远端仍缓存第一个提交。
.PARAMETER Verify
先在另一套独立样本中检查各类跟踪状态，执行一次真实的本机获取并核对改动。检查通过后清理验证副本。
.OUTPUTS
仅返回一份初始状态的路径对象，含 Root、Bare、Local、Peer、Linked、Diverged、Gone、NoRemote、NoUpstream。
#>
[CmdletBinding()]
param([switch]$Verify)

$ErrorActionPreference = 'Stop'

<#
.SYNOPSIS
仅为 Git 子进程准备空配置、空模板和固定身份，限制传输协议为本地文件，不改调用方的环境或工作目录。
.PARAMETER Repository
本轮临时根目录下的一级仓库目录。初始化和克隆也以这个目录为工作目录，避免从项目目录发现仓库。
.PARAMETER Arguments
逐个传入的 Git 参数，中文和空格路径无需手动转义。
.PARAMETER Read
读取检查命令的 UTF-8 标准输出。构造样本的命令默认不向 PowerShell 管道写入内容。
#>
function Invoke-SampleGit([string]$Repository, [string[]]$Arguments, [switch]$Read) {
    $root = [IO.Path]::GetDirectoryName($Repository)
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
    # 同时隔离默认忽略规则、属性文件及父仓库探测，禁止通过外部 Git 配置改写本地远端。
    $start.Environment['HOME'] = $empty
    $start.Environment['XDG_CONFIG_HOME'] = $empty
    $start.Environment['GIT_CONFIG_NOSYSTEM'] = '1'
    $start.Environment['GIT_CONFIG_GLOBAL'] = Join-Path $root 'empty.config'
    $start.Environment['GIT_ATTR_NOSYSTEM'] = '1'
    $start.Environment['GIT_TEMPLATE_DIR'] = $empty
    $start.Environment['GIT_CEILING_DIRECTORIES'] = $root
    $start.Environment['GIT_ALLOW_PROTOCOL'] = 'file'
    $start.Environment['GIT_TERMINAL_PROMPT'] = '0'
    $start.Environment['GIT_AUTHOR_NAME'] = '远端样本'
    $start.Environment['GIT_AUTHOR_EMAIL'] = 'remote@example.invalid'
    $start.Environment['GIT_COMMITTER_NAME'] = $start.Environment['GIT_AUTHOR_NAME']
    $start.Environment['GIT_COMMITTER_EMAIL'] = $start.Environment['GIT_AUTHOR_EMAIL']
    $start.Environment['GIT_AUTHOR_DATE'] = '2026-01-01T00:00:00+00:00'
    $start.Environment['GIT_COMMITTER_DATE'] = $start.Environment['GIT_AUTHOR_DATE']
    $options = @(
        '--no-optional-locks', '-c', 'core.autocrlf=false', '-c', 'core.quotepath=false',
        '-c', "core.hooksPath=$empty", '-c', 'commit.gpgSign=false', '-c', 'push.gpgSign=false'
    )
    foreach ($argument in $options + $Arguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        # 同时读取两个管道，避免克隆、推送或获取时因进度输出占满缓冲区而卡住。
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) {
            throw "远端样本执行 git $($Arguments[0]) 失败（$Repository）$($stderr.GetAwaiter().GetResult())"
        }
        if ($Read) { $stdout.GetAwaiter().GetResult().TrimEnd() }
    } finally {
        $process.Dispose()
    }
}

<#
.SYNOPSIS
创建一整套独立仓库。先让两个远端缓存相同基线，再由 Peer 推进裸仓，最后只刷新分叉副本的缓存。
.OUTPUTS
一层路径对象。所有仓库目录都直接位于本次创建的 Root 内，各普通副本有自己的对象库和索引。
#>
function New-RemoteSample {
    # 每次均创建新目录，根目录本身包含中文与空格，便于检查路径在命令行和界面间传递的结果。
    $name = 'codenest-git-remote-' + [Guid]::NewGuid().ToString('N') + ' 远端样本'
    $root = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) $name)).FullName
    $null = New-Item -ItemType Directory -Path (Join-Path $root '空模板')
    $null = New-Item -ItemType File -Path (Join-Path $root 'empty.config')
    $sample = [ordered]@{ Root = $root }
    $directories = [ordered]@{
        Bare = '本机 裸仓.git'
        Local = '本地 副本'
        Peer = '同伴 副本'
        Linked = '关联 工作树'
        Diverged = '双方 分叉'
        Gone = '上游 已消失'
        NoRemote = '没有 远端'
        NoUpstream = '未设置 上游'
    }
    foreach ($entry in $directories.GetEnumerator()) {
        $sample[$entry.Key] = (New-Item -ItemType Directory -Path (Join-Path $root $entry.Value)).FullName
    }

    # Peer 负责模拟外部更新。文本统一写入 UTF-8 和 LF，让相同内容生成可对照的提交。
    Invoke-SampleGit $sample.Bare @('init', '--bare', '--initial-branch=main', '.')
    Invoke-SampleGit $sample.Peer @('init', '--initial-branch=main', '.')
    Invoke-SampleGit $sample.Peer @('remote', 'add', 'origin', $sample.Bare)
    [IO.File]::WriteAllText((Join-Path $sample.Peer '已暂存.txt'), "暂存前的内容`n")
    [IO.File]::WriteAllText((Join-Path $sample.Peer '未暂存.txt'), "工作树原文`n")
    Invoke-SampleGit $sample.Peer @('add', '--', '.')
    Invoke-SampleGit $sample.Peer @('commit', '-m', '建立远端样本基线')
    Invoke-SampleGit $sample.Peer @('push', '--set-upstream', 'origin', 'main')

    # 禁用本地克隆的硬链接优化。Local 与 Linked 共享引用，两个分支各自跟踪 origin/main。
    $clone = @('clone', '--no-local', '--branch=main', '--', $sample.Bare, '.')
    Invoke-SampleGit $sample.Local $clone
    Invoke-SampleGit $sample.Local @('remote', 'add', 'backup', $sample.Bare)
    Invoke-SampleGit $sample.Local @('fetch', '--no-tags', '--no-write-fetch-head', 'backup')
    Invoke-SampleGit $sample.Local @('worktree', 'add', '--track', '-b', 'qa/linked', $sample.Linked, 'origin/main')
    [IO.File]::WriteAllText((Join-Path $sample.Local '已暂存.txt'), "只加入索引的修改`n")
    Invoke-SampleGit $sample.Local @('add', '--', '已暂存.txt')
    [IO.File]::WriteAllText((Join-Path $sample.Local '未暂存.txt'), "只保留在工作树的修改`n")
    [IO.File]::WriteAllText((Join-Path $sample.Local '未跟踪.txt'), "尚未加入索引的新文件`n")

    # 两个兄弟提交都从基线出发。仅 Diverged 获取对方的提交，Local 仍与旧缓存同步。
    Invoke-SampleGit $sample.Diverged $clone
    [IO.File]::WriteAllText((Join-Path $sample.Diverged '本地提交.txt'), "本地独有的一次提交`n")
    Invoke-SampleGit $sample.Diverged @('add', '--', '本地提交.txt')
    Invoke-SampleGit $sample.Diverged @('commit', '-m', '只在分叉副本提交')
    [IO.File]::WriteAllText((Join-Path $sample.Peer '同伴更新.txt'), "同伴新增的一次提交`n")
    Invoke-SampleGit $sample.Peer @('add', '--', '同伴更新.txt')
    Invoke-SampleGit $sample.Peer @('commit', '-m', '同伴推送一次更新')
    Invoke-SampleGit $sample.Peer @('push', 'origin', 'main')
    Invoke-SampleGit $sample.Diverged @('fetch', 'origin')

    # 先建立真实上游再删除临时远端分支。保留 main 的跟踪配置，避免将上游消失误判成从未设置。
    Invoke-SampleGit $sample.Gone $clone
    Invoke-SampleGit $sample.Gone @('push', '--set-upstream', 'origin', 'main:refs/heads/retired')
    Invoke-SampleGit $sample.Gone @('push', 'origin', '--delete', 'retired')
    Invoke-SampleGit $sample.NoRemote $clone
    Invoke-SampleGit $sample.NoRemote @('remote', 'remove', 'origin')
    Invoke-SampleGit $sample.NoUpstream $clone
    Invoke-SampleGit $sample.NoUpstream @('branch', '--unset-upstream')
    [pscustomobject]$sample
}

<#
.SYNOPSIS
比较 Git 的实际输出与样本约定。保留行首空格以区分已暂存和未暂存，统一换行符以便在 Windows 比较。
.PARAMETER Repository
本次验证副本中的仓库路径。
.PARAMETER Arguments
用于核对分支、上游、引用或分层变更的只读 Git 命令。
.PARAMETER Expected
预期的完整输出，空字符串表示没有匹配的引用或配置。
#>
function Assert-SampleGit([string]$Repository, [string[]]$Arguments, [string]$Expected) {
    $actual = Invoke-SampleGit $Repository $Arguments -Read
    if ($actual.Replace("`r`n", "`n") -cne $Expected) {
        throw "远端样本检查失败（$Repository）git $($Arguments -join ' ')，预期「$Expected」，实际「$actual」。"
    }
}

<#
.SYNOPSIS
记录当前分支、提交、本地引用、备用远端、索引条目和所有工作树文件摘要，供获取前后逐项比较。
.PARAMETER Repository
本轮验证用 Local 或 Linked。样本工作树中的业务文件都位于顶层，.git 是仓库元数据入口。
#>
function Get-SampleSnapshot([string]$Repository) {
    @(
        Invoke-SampleGit $Repository @('symbolic-ref', 'HEAD') -Read
        Invoke-SampleGit $Repository @('rev-parse', 'HEAD') -Read
        Invoke-SampleGit $Repository @('for-each-ref', 'refs/heads', 'refs/tags', 'refs/remotes/backup') -Read
        Invoke-SampleGit $Repository @('ls-files', '--stage') -Read
        Invoke-SampleGit $Repository @('status', '--porcelain=v1', '--untracked-files=all') -Read
        foreach ($file in Get-ChildItem -LiteralPath $Repository -File -Force | Sort-Object Name) {
            if ($file.Name -ne '.git') { $file.Name; (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash }
        }
    ) -join "`n"
}

<#
.SYNOPSIS
在专用验证副本中检查初始状态和一次指定 origin 的获取，只有 origin 的跟踪信息应该前进。
.PARAMETER Sample
由 New-RemoteSample 单独创建的验证样本，不会作为脚本结果返回。
#>
function Test-RemoteSample($Sample) {
    $base = Invoke-SampleGit $Sample.Bare @('rev-parse', 'main^') -Read
    $tip = Invoke-SampleGit $Sample.Bare @('rev-parse', 'main') -Read
    $counts = @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}')
    $upstream = @('for-each-ref', '--format=%(upstream)', 'refs/heads/main')
    $status = @('status', '--porcelain=v1', '--untracked-files=all')
    Assert-SampleGit $Sample.Peer @('rev-parse', 'HEAD') $tip
    Assert-SampleGit $Sample.Local @('remote') "backup`norigin"
    Assert-SampleGit $Sample.Local @('symbolic-ref', 'HEAD') 'refs/heads/main'
    Assert-SampleGit $Sample.Local $upstream 'refs/remotes/origin/main'
    Assert-SampleGit $Sample.Local @('rev-parse', 'HEAD', 'origin/main', 'backup/main') "$base`n$base`n$base"
    Assert-SampleGit $Sample.Local $counts "0`t0"
    Assert-SampleGit $Sample.Local $status "M  已暂存.txt`n M 未暂存.txt`n?? 未跟踪.txt"
    Assert-SampleGit $Sample.Linked @('symbolic-ref', 'HEAD') 'refs/heads/qa/linked'
    Assert-SampleGit $Sample.Linked $status ''
    Assert-SampleGit $Sample.Diverged $counts "1`t1"
    Assert-SampleGit $Sample.Gone $upstream 'refs/remotes/origin/retired'
    Assert-SampleGit $Sample.Gone @('for-each-ref', 'refs/remotes/origin/retired') ''
    Assert-SampleGit $Sample.NoRemote @('remote') ''
    Assert-SampleGit $Sample.NoUpstream @('remote') 'origin'
    Assert-SampleGit $Sample.NoUpstream $upstream ''

    $localBefore = Get-SampleSnapshot $Sample.Local
    $linkedBefore = Get-SampleSnapshot $Sample.Linked
    Invoke-SampleGit $Sample.Local @('fetch', '--no-tags', '--no-write-fetch-head', 'origin')
    Assert-SampleGit $Sample.Local @('rev-parse', 'origin/main', 'backup/main') "$tip`n$base"
    Assert-SampleGit $Sample.Local $counts "0`t1"
    Assert-SampleGit $Sample.Linked $counts "0`t1"
    if ((Get-SampleSnapshot $Sample.Local) -cne $localBefore -or (Get-SampleSnapshot $Sample.Linked) -cne $linkedBefore) {
        throw '获取后本地分支、HEAD、标签、备用远端、索引或工作树发生了意外变化。'
    }
}

if ($Verify) {
    $probe = New-RemoteSample
    Write-Verbose "独立验证目录 $($probe.Root)"
    Test-RemoteSample $probe
    # 只清理成功验证且确实位于系统临时目录下的本次副本。失败时保留现场，便于定位。
    $target = Get-Item -LiteralPath $probe.Root
    # GetTempPath 自带末尾分隔符，DirectoryInfo.Parent 则通常不含分隔符。
    $temp = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath())
    if ($target.Parent.FullName -ne $temp -or $target.LinkType -or
        $target.Name -cnotmatch '^codenest-git-remote-[0-9a-f]{32} 远端样本$') {
        throw "验证目录不符合预期，已保留 $($probe.Root)"
    }
    Remove-Item -LiteralPath $target.FullName -Recurse -Force
    Write-Verbose '离线验证通过，正在创建初始状态的验收样本。'
}
New-RemoteSample
