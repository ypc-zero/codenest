#requires -Version 7.0

<#
.SYNOPSIS
在本机新建两份独立的分叉副本，仅在 Conflicted 中发起普通合并并保留真实冲突。
.DESCRIPTION
生成模式不接收仓库路径。只在本轮新建的临时目录中写入，不启动桌面，不修改已有仓库或用户配置。
.PARAMETER Verify
生成后核对分叉、上游、合并状态、索引各阶段和磁盘内容，再确认自检未改变现场。
.PARAMETER CheckRoot
只读比对本脚本生成的 Root 与生成时的逐文件摘要。不启动 Git，不创建或更新样本。
.EXAMPLE
$s = & .\scripts\New-GitConflictSamples.ps1 -Verify
& .\scripts\New-GitConflictSamples.ps1 -CheckRoot $s.Root -Verbose
.OUTPUTS
生成时返回一个对象，包含 Root、Diverged、Conflicted、Bare、Peer 的绝对路径，
Base、Local、Upstream 的完整提交标识及 Description 说明。只读比对成功时无输出，失败时抛出异常。
#>
[CmdletBinding(DefaultParameterSetName = 'New')]
param(
    [Parameter(ParameterSetName = 'New')][switch]$Verify,
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$CheckRoot
)

$ErrorActionPreference = 'Stop'

# 本轮各仓库平级。两个工作树均为普通克隆，独立保存 HEAD、索引、引用和对象。
$directories = [ordered]@{
    Diverged = '双方 分叉'       # main 与 origin/main 各有一个独有提交，尚未开始合并。
    Conflicted = '合并 冲突'     # 与 Diverged 同源，仅此副本保留未完成的合并。
    Bare = '本机 裸仓.git'       # 两个副本唯一的 origin。
    Peer = '同伴 来源'           # 创建共同基点和上游独有提交，不连接外部远端。
}

<#
.SYNOPSIS
读取两个工作树（包括隐藏的 .git）和裸仓的全部文件，按相对路径记录原始字节的 SHA-256。
.PARAMETER Root
本轮样本根目录。摘要保存在仓库外，避免摘要文件自身影响比对。
#>
function Get-ConflictSnapshot([string]$Root) {
    foreach ($key in 'Diverged', 'Conflicted', 'Bare') {
        $repo = Join-Path $Root $directories[$key]
        if ((Get-Item -LiteralPath $repo -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "拒绝跟随样本目录链接（$repo）。"
        }
        foreach ($item in Get-ChildItem -LiteralPath $repo -Recurse -Force) {
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "样本中出现链接（$($item.FullName)）。"
            }
            if ($item.PSIsContainer) { continue }
            $hash = (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash
            "$hash  $([IO.Path]::GetRelativePath($Root, $item.FullName))"
        }
    }
}

<#
.SYNOPSIS
比对文件的增删、改名和内容变化，不运行可能刷新索引的状态命令。
.PARAMETER Root
包含生成时 before.sha256 的样本根目录。
#>
function Assert-ConflictSnapshot([string]$Root) {
    $manifest = Get-Item -LiteralPath (Join-Path $Root 'before.sha256') -Force
    if ($manifest.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw '拒绝读取链接指向的样本摘要。' }
    $before = [IO.File]::ReadAllLines($manifest.FullName)
    $after = @(Get-ConflictSnapshot $Root)
    $changes = Compare-Object $before $after -CaseSensitive
    if ($changes) {
        $details = foreach ($change in $changes) { "$($change.SideIndicator) $($change.InputObject)" }
        throw "冲突样本与生成时不一致（<= 原有，=> 当前）`n$($details -join "`n")"
    }
}

<#
.SYNOPSIS
仅在本轮新建的仓库中运行 Git。隔离子进程的仓库定位、配置、模板、钩子、传输和提交身份。
.PARAMETER Repository
本轮根目录下的绝对仓库路径，不改变调用者所在目录。
.PARAMETER Arguments
逐项传入原生命令，保留中文、空格和上游引用的字面值。
.PARAMETER Read
返回 UTF-8 标准输出，统一行尾，保留前导空格、制表符和路径分隔空字符。
.PARAMETER ExpectedExitCode
默认要求成功，仅生成冲突的那次普通合并显式要求退出码为 1。
#>
function Invoke-ConflictGit([string]$Repository, [string[]]$Arguments, [switch]$Read, [int]$ExpectedExitCode = 0) {
    if (-not [IO.Path]::IsPathFullyQualified($Repository) -or
        $directories.Values -cnotcontains [IO.Path]::GetFileName($Repository) -or
        [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($Repository)) -cne $root) {
        throw "拒绝在本轮样本目录外执行 Git 命令（$Repository）。"
    }
    $start = [Diagnostics.ProcessStartInfo]::new('git')
    $start.WorkingDirectory = $Repository
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $start.StandardErrorEncoding = [Text.Encoding]::UTF8
    foreach ($name in @($start.Environment.Keys)) {
        if ($name -like 'GIT_*') { [void]$start.Environment.Remove($name) }
    }
    # 仅允许本机文件传输，禁用系统属性和配置，避免继承 URL 改写、过滤器或个人模板。
    $start.Environment['HOME'] = $empty
    $start.Environment['XDG_CONFIG_HOME'] = $empty
    $start.Environment['GIT_CONFIG_NOSYSTEM'] = '1'
    $start.Environment['GIT_CONFIG_GLOBAL'] = Join-Path $root 'empty.config'
    $start.Environment['GIT_ATTR_NOSYSTEM'] = '1'
    $start.Environment['GIT_TEMPLATE_DIR'] = $empty
    $start.Environment['GIT_CEILING_DIRECTORIES'] = $root
    $start.Environment['GIT_ALLOW_PROTOCOL'] = 'file'
    $start.Environment['GIT_TERMINAL_PROMPT'] = '0'
    # 两个独立副本分别生成相同的本地提交，便于从同一对端点比较合并前后。
    $start.Environment['GIT_AUTHOR_NAME'] = '冲突样本'
    $start.Environment['GIT_AUTHOR_EMAIL'] = 'conflict@example.invalid'
    $start.Environment['GIT_AUTHOR_DATE'] = '2026-01-01T00:00:00+00:00'
    $start.Environment['GIT_COMMITTER_NAME'] = $start.Environment['GIT_AUTHOR_NAME']
    $start.Environment['GIT_COMMITTER_EMAIL'] = $start.Environment['GIT_AUTHOR_EMAIL']
    $start.Environment['GIT_COMMITTER_DATE'] = $start.Environment['GIT_AUTHOR_DATE']
    $options = @(
        '--no-optional-locks', '-c', 'core.autocrlf=false', '-c', 'core.quotepath=false',
        '-c', "core.hooksPath=$empty", '-c', 'commit.gpgSign=false', '-c', 'maintenance.auto=false'
    )
    foreach ($argument in $options + $Arguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        # 并行读取两路输出。唯一一次普通合并必须返回 1，随后另核对 MERGE_HEAD 和未合并阶段。
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        if ($process.ExitCode -ne $ExpectedExitCode) {
            throw "git $($Arguments[0]) 退出码 $($process.ExitCode)，预期 $ExpectedExitCode（$Repository）$($stderr.GetAwaiter().GetResult())$($stdout.GetAwaiter().GetResult())"
        }
        if ($Read) { $stdout.GetAwaiter().GetResult().TrimEnd("`r`n".ToCharArray()).Replace("`r`n", "`n") }
    } finally {
        $process.Dispose()
    }
}

<#
.SYNOPSIS
按完整字符串核对 Git 的只读输出，不忽略大小写、状态列或路径分隔符。
.PARAMETER Repository
本轮待核对的仓库。
.PARAMETER Arguments
只读命令及参数。
.PARAMETER Expected
预期结果，空字符串表示没有改动或未合并项。
#>
function Assert-ConflictGit([string]$Repository, [string[]]$Arguments, [string]$Expected) {
    $actual = Invoke-ConflictGit $Repository $Arguments -Read
    if (-not [string]::Equals($actual, $Expected, [StringComparison]::Ordinal)) {
        throw "冲突样本检查失败（$Repository）git $($Arguments -join ' ')，预期「$Expected」，实际「$actual」。".Replace("`0", '␀')
    }
}

<#
.SYNOPSIS
只读核对两个独立副本的提交关系、真实索引对象及冲突后保留的工作树内容。
.PARAMETER Sample
生成时记录的仓库绝对路径、共同基点、本地提交和上游提交。
#>
function Test-ConflictSample($Sample) {
    Assert-ConflictGit $Sample.Bare @('rev-parse', 'refs/heads/main') $Sample.Upstream
    foreach ($repo in $Sample.Diverged, $Sample.Conflicted) {
        Assert-ConflictGit $repo @('remote', 'get-url', 'origin') $Sample.Bare
        Assert-ConflictGit $repo @('symbolic-ref', 'HEAD') 'refs/heads/main'
        Assert-ConflictGit $repo @('rev-parse', '--symbolic-full-name', '@{upstream}') 'refs/remotes/origin/main'
        Assert-ConflictGit $repo @('rev-parse', 'HEAD', '@{upstream}') "$($Sample.Local)`n$($Sample.Upstream)"
        Assert-ConflictGit $repo @('merge-base', '--all', 'HEAD', '@{upstream}') $Sample.Base
        Assert-ConflictGit $repo @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}') "1`t1"
    }
    Assert-ConflictGit $Sample.Diverged @('status', '--porcelain=v1', '--untracked-files=all', '--ignored') ''
    if ([IO.File]::Exists((Join-Path $Sample.Diverged '.git/MERGE_HEAD'))) { throw '分叉副本不应进入合并。' }

    $repo = $Sample.Conflicted
    Assert-ConflictGit $repo @('rev-parse', 'ORIG_HEAD', 'MERGE_HEAD') "$($Sample.Local)`n$($Sample.Upstream)"
    # 按 Git 的路径字节序列出全部未合并项。阶段 1、2、3 分别对应共同基点、本地、上游。
    $stages = [ordered]@{
        '两端 新增.txt' = 2, 3       # 无共同基点版本。
        '二进制 数据.bin' = 1, 2, 3  # 三份不同的二进制原文。
        '修改 删除.txt' = 1, 2       # 上游已删除。
        '改名 上游.txt' = 3          # 同一原件的上游目标。
        '改名 原件.txt' = 1          # 两端均已移走的源路径。
        '改名 本地.txt' = 2          # 同一原件的本地目标。
        '普通 冲突.txt' = 1, 2, 3    # 同一行的文本冲突。
    }
    $tips = @('', $Sample.Base, $Sample.Local, $Sample.Upstream)
    # 一次解析各端点上的原始对象，按相同顺序逐一对照路径、阶段和内容标识。
    $objects = foreach ($entry in $stages.GetEnumerator()) {
        foreach ($stage in $entry.Value) { "$($tips[$stage]):$($entry.Key)" }
    }
    $blobs = (Invoke-ConflictGit $repo (@('rev-parse') + $objects) -Read).Split("`n")
    $index = 0
    $entries = foreach ($entry in $stages.GetEnumerator()) {
        foreach ($stage in $entry.Value) { "100644 $($blobs[$index++]) $stage`t$($entry.Key)" }
    }
    Assert-ConflictGit $repo @('ls-files', '--unmerged', '-z') (($entries -join "`0") + "`0")
    # 两份文本使用不同的原文，便于在桌面切换文件时发现误用上一份预览的情况。
    $suffixes = @{ '普通 冲突.txt' = '修改'; '两端 新增.txt' = '新增' }
    foreach ($name in $suffixes.Keys) {
        $suffix = $suffixes[$name]
        $text = [IO.File]::ReadAllText((Join-Path $repo $name))
        if ($text -cne "<<<<<<< HEAD`n本地$suffix`n=======`n上游$suffix`n>>>>>>> origin/main`n") {
            throw "文本冲突标记或原文不符（$name）。"
        }
    }
    if (([IO.File]::ReadAllBytes((Join-Path $repo '二进制 数据.bin')) -join ',') -cne '0,255,2' -or
        [IO.File]::ReadAllText((Join-Path $repo '修改 删除.txt')) -cne "本地保留的修改`n" -or
        [IO.File]::Exists((Join-Path $repo '改名 原件.txt'))) { throw '二进制、修改删除或改名源路径不符。' }
    foreach ($name in '改名 本地.txt', '改名 上游.txt') {
        if ([IO.File]::ReadAllText((Join-Path $repo $name)) -cne "只改路径的原件`n") { throw "改名原文不符（$name）。" }
    }
}

# 只接受本机临时目录。只读入口在创建任何文件、启动任何 Git 进程之前返回。
$temp = [IO.Path]::GetTempPath()
if ($IsWindows -and ($temp -match '^[\\/]{2}' -or
    [IO.DriveInfo]::new([IO.Path]::GetPathRoot($temp)).DriveType -eq [IO.DriveType]::Network)) {
    throw '请使用本机临时目录生成和核对冲突样本。'
}
if ($PSCmdlet.ParameterSetName -eq 'Check') {
    $name = [IO.Path]::GetFileName($CheckRoot)
    if ($name -cnotmatch '^codenest-git-conflict-[0-9a-f]{32} 冲突样本$' -or
        $CheckRoot -cne (Join-Path $temp $name) -or
        (Get-Item -LiteralPath $CheckRoot -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw '只读核对仅接受本脚本返回的本机临时样本 Root。'
    }
    Assert-ConflictSnapshot $CheckRoot
    Write-Verbose '两个工作树和裸仓的逐文件摘要均与生成时一致。'
    return
}

# 始终新建唯一目录，不复用、不清理旧样本。空模板兼作子进程的主目录和钩子目录。
$name = 'codenest-git-conflict-' + [Guid]::NewGuid().ToString('N') + ' 冲突样本'
$root = (New-Item -ItemType Directory -Path (Join-Path $temp $name)).FullName
Write-Verbose "本轮冲突样本目录 $root"
$empty = (New-Item -ItemType Directory -Path (Join-Path $root '空模板')).FullName
$null = New-Item -ItemType File -Path (Join-Path $root 'empty.config')
$sample = [ordered]@{ Root = $root }
foreach ($entry in $directories.GetEnumerator()) {
    $sample[$entry.Key] = (New-Item -ItemType Directory -Path (Join-Path $root $entry.Value)).FullName
}

# 共同基点使用 UTF-8 无 BOM 和 LF。二进制含空字节和无效 UTF-8 字节，显式禁用文本合并。
$peer = $sample.Peer
Invoke-ConflictGit $peer @('init', '--initial-branch=main', '.')
[IO.File]::WriteAllText((Join-Path $peer '.gitattributes'), "*.txt text eol=lf`n*.bin binary`n")
[IO.File]::WriteAllText((Join-Path $peer '普通 冲突.txt'), "共同版本`n")
[IO.File]::WriteAllText((Join-Path $peer '修改 删除.txt'), "待修改或删除`n")
[IO.File]::WriteAllText((Join-Path $peer '改名 原件.txt'), "只改路径的原件`n")
[IO.File]::WriteAllBytes((Join-Path $peer '二进制 数据.bin'), [byte[]](0, 255, 1))
Invoke-ConflictGit $peer @('add', '--', '.')
Invoke-ConflictGit $peer @('commit', '-m', '建立冲突样本共同基点')
$sample.Base = Invoke-ConflictGit $peer @('rev-parse', 'HEAD') -Read
Invoke-ConflictGit $sample.Bare @('init', '--bare', '--initial-branch=main', '.')
$publish = @('fetch', '--no-tags', '--no-write-fetch-head', $peer, 'refs/heads/main:refs/heads/main')
Invoke-ConflictGit $sample.Bare $publish

# 两个副本均从共同基点克隆，禁用本地硬链接。上游在同一行、同一路径作不同选择。
foreach ($repo in $sample.Diverged, $sample.Conflicted, $peer) {
    if ($repo -ceq $peer) {
        $side = '上游'
        Invoke-ConflictGit $repo @('rm', '--', '修改 删除.txt')
        [IO.File]::WriteAllBytes((Join-Path $repo '二进制 数据.bin'), [byte[]](0, 255, 3))
    } else {
        $side = '本地'
        Invoke-ConflictGit $repo @('clone', '--no-local', '--branch=main', '--', $sample.Bare, '.')
        [IO.File]::WriteAllText((Join-Path $repo '修改 删除.txt'), "本地保留的修改`n")
        [IO.File]::WriteAllBytes((Join-Path $repo '二进制 数据.bin'), [byte[]](0, 255, 2))
    }
    [IO.File]::WriteAllText((Join-Path $repo '普通 冲突.txt'), "${side}修改`n")
    [IO.File]::WriteAllText((Join-Path $repo '两端 新增.txt'), "${side}新增`n")
    Invoke-ConflictGit $repo @('mv', '--', '改名 原件.txt', "改名 $side.txt")
    Invoke-ConflictGit $repo @('add', '--', '.')
    Invoke-ConflictGit $repo @('commit', '-m', "${side}独有的五类改动")
}
$sample.Local = Invoke-ConflictGit $sample.Diverged @('rev-parse', 'HEAD') -Read
$sample.Upstream = Invoke-ConflictGit $peer @('rev-parse', 'HEAD') -Read
Invoke-ConflictGit $sample.Bare $publish
foreach ($repo in $sample.Diverged, $sample.Conflicted) {
    Invoke-ConflictGit $repo @('fetch', '--no-tags', '--no-write-fetch-head', 'origin')
}

# 不以退出码或本地化诊断单独判定冲突。保留原始索引、合并元数据和全部冲突文件。
Invoke-ConflictGit $sample.Conflicted @('merge', '--no-commit', '--no-edit', 'origin/main') -ExpectedExitCode 1
Assert-ConflictGit $sample.Conflicted @('rev-parse', 'MERGE_HEAD') $sample.Upstream
if (-not (Invoke-ConflictGit $sample.Conflicted @('ls-files', '--unmerged') -Read)) {
    throw "合并未留下未解决的索引阶段（$root）。"
}
$sample.Description = '两份 main 均领先、落后 origin/main 各 1 个提交。Diverged 干净，Conflicted 保留普通合并的五类冲突。'
$result = [pscustomobject]$sample
[IO.File]::WriteAllLines((Join-Path $root 'before.sha256'), [string[]](Get-ConflictSnapshot $root))
if ($Verify) {
    Test-ConflictSample $result
    Assert-ConflictSnapshot $root
    Write-Verbose '分叉、合并状态、冲突各阶段、工作树文件与只读摘要均已核对。'
}
$result
