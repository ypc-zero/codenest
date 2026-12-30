#requires -Version 7.0

<#
.SYNOPSIS
生成四份 main 跟踪本机 origin/main 的普通合并样本，保留桌面验收所需的原始现场。
.PARAMETER Verify
在另一临时根目录的副本中实际合并、中止、备份和恢复，再检查四份桌面样本未变。
.PARAMETER CheckRoot
只读取本脚本返回的临时根目录和生成时的摘要，不启动 Git 或创建文件。
.EXAMPLE
$s = & .\scripts\New-GitMergeSamples.ps1 -Verify -Verbose
& .\scripts\New-GitMergeSamples.ps1 -CheckRoot $s.Root -Verbose
.OUTPUTS
生成时返回一个对象，含绝对路径、完整提交标识及说明。只读核对成功时无对象，失败时抛出异常。
#>
[CmdletBinding(DefaultParameterSetName = 'New')]
param(
    [Parameter(ParameterSetName = 'New')][switch]$Verify,
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$CheckRoot
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# 固定路径同时限定恢复实验的范围。备份中不接受任意文件名或仓库路径。
$paths = @(
    '普通 冲突.txt'  # 外部文本使用 CRLF、中文和无末尾换行，不能经过 Git 的文本转换。
    '清空 文件.txt'  # 已存在的零字节文件必须有备份实体。
    '删除 文件.txt'  # 缺失状态单独登记，不能用空文件代替。
    '原始 数据.bin'  # 包含 NUL 和无效 UTF-8，始终按字节处理。
)
# 检查包括被忽略和未跟踪的文件，避免把额外编辑误判为干净工作树。
$statusArgs = @('status', '--porcelain=v1', '-z', '--untracked-files=all', '--ignored')
# 将系统临时目录规范到与新建目录的父路径相同的形式。
$temp = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath([IO.Path]::GetTempPath()))

<#
.SYNOPSIS
读取本轮所有普通文件，包括隐藏的 Git 对象、索引、引用、配置和操作标记。排除根摘要本身。
.PARAMETER Root
本轮临时根目录。遇到链接即失败，不向链接目标递归。
.PARAMETER Repository
直接检查单个仓库时不排除任何文件，即使工作树恰好出现同名摘要也要发现。
#>
function Get-MergeSnapshot([string]$Root, [switch]$Repository) {
    $manifest = Join-Path $Root 'before.sha256'
    foreach ($item in Get-ChildItem -LiteralPath $Root -Force -Recurse) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "样本包含链接（$($item.FullName)）。" }
        if ($item.PSIsContainer -or (-not $Repository -and $item.FullName -ceq $manifest)) { continue }
        $hash = (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash
        "$hash  $([IO.Path]::GetRelativePath($Root, $item.FullName))"
    }
}

<#
.SYNOPSIS
逐项核对相对路径和 SHA-256，报告新增、删除和字节变化。不依赖 Git 的状态缓存。
.PARAMETER Root
要检查的样本目录。
.PARAMETER Before
生成时的清单，或拒绝恢复之前在内存中保存的现场。
.PARAMETER Repository
与采样时保持一致，单个工作树的所有路径都要纳入对照。
#>
function Assert-MergeSnapshot([string]$Root, [string[]]$Before, [switch]$Repository) {
    $changes = Compare-Object $Before @(Get-MergeSnapshot $Root -Repository:$Repository) -CaseSensitive
    if ($changes) {
        $details = foreach ($change in $changes) { "$($change.SideIndicator) $($change.InputObject)" }
        throw "合并样本发生变化（<= 原有，=> 当前）`n$($details -join "`n")"
    }
}

<#
.SYNOPSIS
只为本次运行分配全新目录，绝不清空或复用旧目录。
#>
function New-MergeRoot {
    $name = 'codenest-git-merge-' + [Guid]::NewGuid().ToString('N') + ' 合并样本'
    (New-Item -ItemType Directory -Path (Join-Path $temp $name)).FullName
}

<#
.SYNOPSIS
沿用冲突样本的 Git 子进程隔离方式。只允许本次生成阶段注册的绝对路径，禁用外部协议和用户配置。
.PARAMETER Repository
新建仓库的工作目录，调用者所在目录不变。
.PARAMETER Arguments
逐项传递给 Git 的参数，包括含空格和中文的文件名。
.PARAMETER ExpectedExitCode
默认要求成功。真实冲突必须返回 1，并另查合并标记和索引。
.PARAMETER Read
返回规范化换行的文本输出。磁盘原文另由字节接口读取。
#>
function Invoke-MergeGit([string]$Repository, [string[]]$Arguments, [int]$ExpectedExitCode = 0, [switch]$Read) {
    if ($repositories -cnotcontains $Repository -or
        (Get-Item -LiteralPath $Repository -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "拒绝在本轮独立仓库外运行 Git（$Repository）。"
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
    # 空模板同时隔离用户目录和钩子。固定提交者与时间，便于对照两轮的完整提交号。
    $start.Environment['HOME'] = $empty
    $start.Environment['XDG_CONFIG_HOME'] = $empty
    $start.Environment['GIT_TEMPLATE_DIR'] = $empty
    $start.Environment['GIT_CONFIG_NOSYSTEM'] = '1'
    $start.Environment['GIT_CONFIG_GLOBAL'] = Join-Path $root 'empty.config'
    $start.Environment['GIT_ATTR_NOSYSTEM'] = '1'
    $start.Environment['GIT_CEILING_DIRECTORIES'] = [IO.Path]::GetDirectoryName($Repository)
    $start.Environment['GIT_ALLOW_PROTOCOL'] = 'file'
    $start.Environment['GIT_TERMINAL_PROMPT'] = '0'
    foreach ($role in 'AUTHOR', 'COMMITTER') {
        $start.Environment["GIT_${role}_NAME"] = '合并样本'
        $start.Environment["GIT_${role}_EMAIL"] = 'merge@example.invalid'
        $start.Environment["GIT_${role}_DATE"] = '2026-01-01T00:00:00+00:00'
    }
    $options = @(
        '--no-optional-locks', '-c', 'core.autocrlf=false', '-c', 'core.quotepath=false',
        '-c', "core.hooksPath=$empty", '-c', 'commit.gpgSign=false', '-c', 'maintenance.auto=false'
    )
    foreach ($argument in $options + $Arguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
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
按序逐字符核对命令输出，保留空格、大小写及 NUL 分隔符。
.PARAMETER Repository
新建的桌面或实验副本。
.PARAMETER Arguments
只读 Git 命令和参数。
.PARAMETER Expected
完整期望值，空串表示无改动或无未合并项。
#>
function Assert-MergeGit([string]$Repository, [string[]]$Arguments, [string]$Expected) {
    $actual = Invoke-MergeGit $Repository $Arguments -Read
    if (-not [string]::Equals($actual, $Expected, [StringComparison]::Ordinal)) {
        throw "git $($Arguments -join ' ') 检查失败（$Repository），预期「$Expected」，实际「$actual」。".Replace("`0", '␀')
    }
}

<#
.SYNOPSIS
为共同基点、本地、上游或解决结果写入四份不同的原文，确保每个路径都能产生真实冲突。
.PARAMETER Repository
本轮新建的工作树。
.PARAMETER Side
三份文本的版本标记。
.PARAMETER Byte
二进制末字节，依次用 1、2、3、4 区分四个版本。
#>
function Set-MergeFiles([string]$Repository, [string]$Side, [byte]$Byte) {
    foreach ($name in $paths[0..2]) {
        [IO.File]::WriteAllText((Join-Path $Repository $name), "$Side $name`n")
    }
    [IO.File]::WriteAllBytes((Join-Path $Repository $paths[3]), [byte[]](0, 255, $Byte))
}

<#
.SYNOPSIS
核对当前分支、跟踪目标、唯一基点及双方独有提交数，防止误用快进或过期目标。
.PARAMETER Repository
未完成合并的工作树或尚未合并的干净分叉。
.PARAMETER Local
该工作树的预期本地提交。
#>
function Assert-MergeTips([string]$Repository, [string]$Local) {
    Assert-MergeGit $Repository @('symbolic-ref', 'HEAD') 'refs/heads/main'
    Assert-MergeGit $Repository @('remote', 'get-url', 'origin') $sample.Bare
    Assert-MergeGit $Repository @('rev-parse', '--symbolic-full-name', '@{upstream}') 'refs/remotes/origin/main'
    Assert-MergeGit $Repository @('rev-parse', 'HEAD', '@{upstream}') "$Local`n$($sample.Upstream)"
    Assert-MergeGit $Repository @('merge-base', '--all', 'HEAD', '@{upstream}') $sample.Base
    Assert-MergeGit $Repository @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}') "1`t1"
}

<#
.SYNOPSIS
检查真实冲突或解决后待提交状态。重新从磁盘解析两端提交和索引，不依赖上次 Git 的退出码。
.PARAMETER Repository
本轮正在普通合并的副本。
.PARAMETER Resolved
要求四个路径已暂存且无未解决阶段，合并标记仍存在。
#>
function Assert-MergePending([string]$Repository, [switch]$Resolved) {
    Assert-MergeGit $Repository @('rev-parse', 'HEAD', 'ORIG_HEAD', 'MERGE_HEAD') "$($sample.Local)`n$($sample.Local)`n$($sample.Upstream)"
    if ($Resolved) {
        Assert-MergeGit $Repository @('ls-files', '--unmerged') ''
        $expected = foreach ($name in $paths) { "M  $name" }
        $actual = Invoke-MergeGit $Repository $statusArgs -Read
        if (Compare-Object $expected $actual.TrimEnd([char]0).Split("`0") -CaseSensitive) { throw '解决结果未完整暂存。' }
        return
    }
    # 每个路径必须恰有基点、本地、上游三个阶段，逐项与提交中记录的 blob 标识对照。
    $specs = foreach ($name in $paths) {
        foreach ($tip in $sample.Base, $sample.Local, $sample.Upstream) { "${tip}:$name" }
    }
    $blobs = (Invoke-MergeGit $Repository (@('rev-parse') + $specs) -Read).Split("`n")
    $index = 0
    $expected = foreach ($name in $paths) {
        foreach ($stage in 1..3) { "100644 $($blobs[$index++]) $stage`t$name" }
    }
    $actual = Invoke-MergeGit $Repository @('ls-files', '--unmerged') -Read
    if (Compare-Object $expected $actual.Split("`n") -CaseSensitive) { throw "冲突索引阶段不符（$Repository）。" }
}

<#
.SYNOPSIS
逐字节比对四个路径。只有显式的 null 表示删除，零长度数组必须对应普通文件。
.PARAMETER Directory
实验副本或仓库外的备份目录。
.PARAMETER Expected
以固定文件名为键、字节数组或 null 为值的预期状态。
#>
function Assert-MergeBytes([string]$Directory, $Expected) {
    foreach ($name in $paths) {
        $file = Join-Path $Directory $name
        if ($null -eq $Expected[$name]) {
            if (Test-Path -LiteralPath $file) { throw "应已删除（$file）。" }
            continue
        }
        $actual = [IO.File]::ReadAllBytes($file)
        if (-not [Collections.StructuralComparisons]::StructuralEqualityComparer.Equals($Expected[$name], $actual)) {
            throw "逐字节核对失败（$file）。"
        }
    }
}

<#
.SYNOPSIS
仅在实验副本尝试恢复。先核对中止后完整现场与全部备份，任一条件不满足时不写任何路径。
.PARAMETER Repository
已确认中止成功的独立实验副本。
.PARAMETER Baseline
中止后核对过的工作树与 .git 摘要，必须完整匹配。
.PARAMETER Backup
仓库外的备份目录，含独立的删除凭据。
.PARAMETER Edits
本次实验记录的原始字节，用于验证备份。实际恢复从磁盘读取。
.OUTPUTS
返回拒绝原因或“已恢复”。备份损坏、读取和写入错误直接中断实验。
#>
function Restore-MergeExperiment([string]$Repository, [string[]]$Baseline, [string]$Backup, $Edits) {
    $marker = Join-Path $Backup 'deleted.txt'
    if (-not [IO.File]::Exists($marker) -or [IO.File]::ReadAllText($marker) -cne $paths[2]) {
        return '缺少删除凭据'
    }
    Assert-MergeBytes $Backup $Edits
    if (Compare-Object $Baseline @(Get-MergeSnapshot $Repository -Repository) -CaseSensitive) {
        return '中止后现场已变'
    }
    foreach ($name in $paths) {
        $target = Join-Path $Repository $name
        if ($name -ceq $paths[2]) {
            [IO.File]::Delete($target)
        } else {
            [IO.File]::Copy((Join-Path $Backup $name), $target, $true)
        }
    }
    Assert-MergeBytes $Repository $Edits
    '已恢复'
}

<#
.SYNOPSIS
在额外副本中模拟外部编辑和直接中止，检查丢失、两次拒绝及有完整证据时的恢复。
.PARAMETER Repository
刚发生真实冲突的实验工作树。
.PARAMETER Original
本轮合并前保留的四份原文，用于证明直接中止丢失了编辑。
#>
function Test-MergeRecovery([string]$Repository, $Original) {
    # 直接写工作树，模拟外部编辑器，保持 Git 索引的 12 条未合并记录。
    $edits = [ordered]@{
        $paths[0] = [Text.Encoding]::UTF8.GetBytes("外部编辑`r`n无末尾换行") # 混合换行边界。
        $paths[1] = [byte[]]::new(0)                                      # 存在且为空。
        $paths[2] = $null                                                 # 明确删除。
        $paths[3] = [byte[]](0, 255, 128, 13, 10, 0)                      # 非文本内容。
    }
    foreach ($name in $paths) {
        $file = Join-Path $Repository $name
        if ($null -eq $edits[$name]) { [IO.File]::Delete($file) }
        else { [IO.File]::WriteAllBytes($file, $edits[$name]) }
    }
    Assert-MergeBytes $Repository $edits
    Assert-MergePending $Repository

    # 从磁盘备份，删除凭据和空文件实体各自独立。中止前先回读每个字节。
    $backup = (New-Item -ItemType Directory -Path (Join-Path $sample.VerifyRoot '期间编辑备份')).FullName
    $marker = Join-Path $backup 'deleted.txt'
    foreach ($name in $paths) {
        $file = Join-Path $Repository $name
        if ($name -ceq $paths[2]) { [IO.File]::WriteAllText($marker, $name) }
        else { [IO.File]::Copy($file, (Join-Path $backup $name)) }
    }
    Assert-MergeBytes $backup $edits
    if ([IO.File]::ReadAllText($marker) -cne $paths[2]) { throw '删除凭据不符。' }
    Invoke-MergeGit $Repository @('merge', '--abort')
    Assert-MergeTips $Repository $sample.Local
    Assert-MergeGit $Repository $statusArgs ''
    if (Test-Path -LiteralPath (Join-Path $Repository '.git/MERGE_HEAD')) { throw '中止后仍有合并标记。' }
    Assert-MergeBytes $Repository $Original
    Write-Verbose '已确认直接中止后四个路径均回到合并前，期间编辑全部丢失。'

    # 先将最后一个目标改为新内容，确保前面三个路径也不会被部分恢复。
    $baseline = @(Get-MergeSnapshot $Repository -Repository)
    $last = Join-Path $Repository $paths[3]
    [IO.File]::WriteAllBytes($last, [byte[]](255, 0, 77))
    $changed = @(Get-MergeSnapshot $Repository -Repository)
    if ((Restore-MergeExperiment $Repository $baseline $backup $edits) -cne '中止后现场已变') {
        throw '恢复没有拒绝覆盖已有编辑。'
    }
    Assert-MergeSnapshot $Repository $changed -Repository
    # 撤销本实验刚注入的改动，再单独撤下删除凭据，避免两个拒绝条件互相遮蔽。
    [IO.File]::WriteAllBytes($last, $Original[$paths[3]])
    Assert-MergeSnapshot $Repository $baseline -Repository
    $hidden = Join-Path $backup 'deleted.saved'
    [IO.File]::Move($marker, $hidden)
    if ((Restore-MergeExperiment $Repository $baseline $backup $edits) -cne '缺少删除凭据') {
        throw '证据不足时未拒绝恢复。'
    }
    Assert-MergeSnapshot $Repository $baseline -Repository
    [IO.File]::Move($hidden, $marker)
    if ((Restore-MergeExperiment $Repository $baseline $backup $edits) -cne '已恢复') { throw '实验恢复未成功。' }
    Assert-MergeGit $Repository @('diff', '--cached', '--name-only') ''
    Write-Verbose '已有编辑、缺少凭据均拒绝且现场未变。补齐凭据后文本、空文件、删除和二进制均恢复。'
}

<#
.SYNOPSIS
在额外临时目录复制两份干净分叉。核对真实双亲合并及冲突，另起无配置 PowerShell 模拟重启。
#>
function Test-MergeExperiment {
    $sample.VerifyRoot = New-MergeRoot
    Write-Verbose "实验目录 $($sample.VerifyRoot)"
    $clean = Join-Path $sample.VerifyRoot '干净实验'
    $conflict = Join-Path $sample.VerifyRoot '冲突实验'
    Copy-Item -LiteralPath $sample.Clean -Destination $clean -Recurse -Force
    Copy-Item -LiteralPath $sample.Conflict -Destination $conflict -Recurse -Force
    # 实验阶段缩小允许范围，Git 仅在两个副本执行，不访问远端。
    $repositories = @($clean, $conflict)
    Assert-MergeTips $clean $sample.CleanLocal
    Assert-MergeTips $conflict $sample.Local
    foreach ($repo in $repositories) { Assert-MergeGit $repo $statusArgs '' }

    Invoke-MergeGit $clean @('merge', '--no-edit', $sample.Upstream)
    Assert-MergeGit $clean @('show', '-s', '--format=%P', 'HEAD') "$($sample.CleanLocal) $($sample.Upstream)"
    Assert-MergeGit $clean $statusArgs ''
    Assert-MergeGit $clean @('diff', '--name-only', $sample.Upstream, 'HEAD', '--') '本地 独有.txt'
    Assert-MergeGit $clean @('diff', '--name-only', $sample.CleanLocal, 'HEAD', '--', '本地 独有.txt') ''
    if (Test-Path -LiteralPath (Join-Path $clean '.git/MERGE_HEAD')) { throw '干净合并未完成。' }
    Write-Verbose '真实非快进合并已产生预期双亲提交，工作树干净。'

    $original = @{}
    foreach ($name in $paths) { $original[$name] = [IO.File]::ReadAllBytes((Join-Path $conflict $name)) }
    Invoke-MergeGit $conflict @('merge', '--no-edit', $sample.Upstream) -ExpectedExitCode 1
    Assert-MergePending $conflict
    $before = @(Get-MergeSnapshot $sample.VerifyRoot)
    [IO.File]::WriteAllLines((Join-Path $sample.VerifyRoot 'before.sha256'), [string[]]$before)
    # 新进程只接收根路径，从磁盘读取现场，无需继承任何样本变量或 Git 进程。
    & (Join-Path $PSHOME 'pwsh') -NoProfile -NonInteractive -File $PSCommandPath -CheckRoot $sample.VerifyRoot
    if ($LASTEXITCODE -ne 0) { throw '新进程未能核对冲突现场。' }
    Assert-MergePending $conflict
    Assert-MergeSnapshot $sample.VerifyRoot $before
    Write-Verbose '新进程重读后，冲突现场、合并标记和索引阶段均保留。'
    Test-MergeRecovery $conflict $original
}

# 只读入口先返回，禁止向其传入任意项目路径。拒绝网络盘和链接形式的摘要。
if ($IsWindows -and ($temp -match '^[\\/]{2}' -or
    [IO.DriveInfo]::new([IO.Path]::GetPathRoot($temp)).DriveType -eq [IO.DriveType]::Network)) {
    throw '合并样本需要本机临时目录。'
}
if ($PSCmdlet.ParameterSetName -eq 'Check') {
    $name = [IO.Path]::GetFileName($CheckRoot)
    if ($name -cnotmatch '^codenest-git-merge-[0-9a-f]{32} 合并样本$' -or
        $CheckRoot -cne (Join-Path $temp $name) -or
        (Get-Item -LiteralPath $CheckRoot -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw '只读核对仅接受本脚本生成的临时样本 Root。'
    }
    $manifest = Get-Item -LiteralPath (Join-Path $CheckRoot 'before.sha256') -Force
    if ($manifest.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw '拒绝读取链接指向的摘要。' }
    Assert-MergeSnapshot $CheckRoot ([IO.File]::ReadAllLines($manifest.FullName))
    Write-Verbose '全部仓库和根目录文件均与生成时的逐文件摘要一致。'
    return
}

# 防止调用者将临时目录指到已有工作树或裸仓内。生成模式没有可写路径参数。
for ($dir = [IO.DirectoryInfo]::new($temp); $null -ne $dir; $dir = $dir.Parent) {
    if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw '拒绝使用经链接重定向的临时目录。' }
    if ((Test-Path -LiteralPath (Join-Path $dir.FullName '.git')) -or
        ((Test-Path -LiteralPath (Join-Path $dir.FullName 'HEAD')) -and
         (Test-Path -LiteralPath (Join-Path $dir.FullName 'objects')))) {
        throw '临时目录位于已有仓库内，拒绝生成。'
    }
}
$root = New-MergeRoot
Write-Verbose "桌面样本目录 $root"
$empty = (New-Item -ItemType Directory -Path (Join-Path $root '空模板')).FullName
$null = New-Item -ItemType File -Path (Join-Path $root 'empty.config')
$sample = [ordered]@{
    Root = $root                                  # 桌面样本及其生成时摘要。
    Clean = Join-Path $root '干净 合并'           # 分叉，两端修改不同文件。
    Conflict = Join-Path $root '预期 冲突'        # 分叉，尚未开始合并。
    Pending = Join-Path $root '冲突 现场'         # 已发生冲突，保留三个索引阶段。
    Resolved = Join-Path $root '解决 待提交'      # 全部暂存，保留 MERGE_HEAD。
    Peer = Join-Path $root '同伴 来源'            # 制作基点和唯一上游提交。
    Bare = Join-Path $root '本机 裸仓.git'        # 仅提供本机 origin/main。
}
$repositories = @($sample.Clean, $sample.Conflict, $sample.Pending, $sample.Resolved, $sample.Peer, $sample.Bare)
foreach ($repo in $repositories) { $null = New-Item -ItemType Directory -Path $repo }

# 先发布共同基点，四份克隆都不共享对象硬链接。发布过程只在本轮裸仓内从同伴读取。
$peer = $sample.Peer
Invoke-MergeGit $peer @('init', '--initial-branch=main', '.')
[IO.File]::WriteAllText((Join-Path $peer '.gitattributes'), "*.txt text eol=lf`n*.bin binary`n")
Set-MergeFiles $peer '共同' 1
Invoke-MergeGit $peer @('add', '--', '.')
Invoke-MergeGit $peer @('commit', '-m', '建立普通合并共同基点')
$sample.Base = Invoke-MergeGit $peer @('rev-parse', 'HEAD') -Read # 唯一共同祖先。
Invoke-MergeGit $sample.Bare @('init', '--bare', '--initial-branch=main', '.')
$publish = @('fetch', '--no-tags', '--no-write-fetch-head', $peer, 'refs/heads/main:refs/heads/main')
Invoke-MergeGit $sample.Bare $publish
$worktrees = @($sample.Clean, $sample.Conflict, $sample.Pending, $sample.Resolved)
foreach ($repo in $worktrees) {
    Invoke-MergeGit $repo @('clone', '--no-local', '--branch=main', '--', $sample.Bare, '.')
    if ($repo -ceq $sample.Clean) {
        [IO.File]::WriteAllText((Join-Path $repo '本地 独有.txt'), "本地新增`n")
    } else {
        Set-MergeFiles $repo '本地' 2
    }
    Invoke-MergeGit $repo @('add', '--', '.')
    Invoke-MergeGit $repo @('commit', '-m', '本地独有提交')
}
$sample.CleanLocal = Invoke-MergeGit $sample.Clean @('rev-parse', 'HEAD') -Read # 无冲突分叉本地端。
$sample.Local = Invoke-MergeGit $sample.Conflict @('rev-parse', 'HEAD') -Read # 另三份副本的同一本地端。
Set-MergeFiles $peer '上游' 3
Invoke-MergeGit $peer @('commit', '-am', '上游修改文本与二进制')
$sample.Upstream = Invoke-MergeGit $peer @('rev-parse', 'HEAD') -Read # 四个工作树共享的远端跟踪端点。
Invoke-MergeGit $sample.Bare $publish
foreach ($repo in $worktrees) { Invoke-MergeGit $repo @('fetch', '--no-tags', '--no-write-fetch-head', 'origin') }

# 两份副本进入真实普通合并。后一份写入第四版并暂存，绝不提交解决结果。
foreach ($repo in $sample.Pending, $sample.Resolved) {
    Invoke-MergeGit $repo @('merge', '--no-edit', 'origin/main') -ExpectedExitCode 1
    Assert-MergePending $repo
}
Set-MergeFiles $sample.Resolved '已解决' 4
Invoke-MergeGit $sample.Resolved (@('add', '--') + $paths)
Assert-MergePending $sample.Resolved -Resolved
$sample.Description = '四份 main 均领先、落后 origin/main 各 1 个提交。Clean 和 Conflict 未合并，Pending 冲突中，Resolved 已解决待提交。'
$before = @(Get-MergeSnapshot $root)
[IO.File]::WriteAllLines((Join-Path $root 'before.sha256'), [string[]]$before)
if ($Verify) {
    Assert-MergeGit $sample.Bare @('rev-parse', 'refs/heads/main') $sample.Upstream
    foreach ($repo in $worktrees) {
        $tip = if ($repo -ceq $sample.Clean) { $sample.CleanLocal } else { $sample.Local }
        Assert-MergeTips $repo $tip
        if ($repo -in $sample.Clean, $sample.Conflict) {
            Assert-MergeGit $repo $statusArgs ''
            if (Test-Path -LiteralPath (Join-Path $repo '.git/MERGE_HEAD')) { throw "意外合并标记（$repo）。" }
        }
    }
    Test-MergeExperiment
    Assert-MergeSnapshot $root $before
    Write-Verbose '桌面样本与实验前的逐文件摘要一致。'
}
[pscustomobject]$sample
