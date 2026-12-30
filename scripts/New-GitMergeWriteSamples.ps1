#requires -Version 7.0

<#
.SYNOPSIS
为普通合并写入生成完全独立的临时工作树。生成时只返回一个对象，核验失败抛出异常。
.PARAMETER Verify
在额外副本实测合并、提交失败、重启和改动保全。桌面样本仍可从头验收。
.PARAMETER CheckRoot
只读核对本脚本生成的 Root，默认逐文件比较生成时的 SHA-256。
.PARAMETER Merged
仅允许 Clean 完成指定双亲合并，同时检查实际检出、索引、引用和其他样本。
.EXAMPLE
$s = & .\scripts\New-GitMergeWriteSamples.ps1 -Verify -Verbose
& .\scripts\New-GitMergeWriteSamples.ps1 -CheckRoot $s.Root
# 在桌面仅对 Clean 完成合并后执行
& .\scripts\New-GitMergeWriteSamples.ps1 -CheckRoot $s.Root -Merged
#>
[CmdletBinding(DefaultParameterSetName = 'New')]
param(
    [Parameter(ParameterSetName = 'New')][switch]$Verify,
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$CheckRoot,
    [Parameter(ParameterSetName = 'Check')][switch]$Merged
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# 旧脚本提供真实的分叉、冲突和二进制样本，也负责在新进程中核对实验现场。
$generator = Join-Path $PSScriptRoot 'New-GitMergeSamples.ps1'
$temp = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath([IO.Path]::GetTempPath()))
$cleanName = '干净 写入'                   # 唯一允许桌面合并的工作树。
$incoming = '上游 新增.txt'                # 同名忽略文件会被默认合并覆盖。
$localFile = '本地 独有.txt'               # 第一父独有，必须原样保留。
$manifest = '写入基准.json'                # 仓库外留存原始摘要、预期检出字节和固定端点。
$statusArgs = @('status', '--porcelain=v1', '-z', '--ignored', '--untracked-files=all')
$repositories = @()                       # 仅登记新建的工作树。检查模式只登记经核对的 Clean。

<# .SYNOPSIS
分配全新临时根目录。重启实验沿用旧脚本认可的目录格式，便于复用其无 Git 只读入口。
#>
function New-WriteRoot([switch]$Restart) {
    $id = [Guid]::NewGuid().ToString('N')
    $name = if ($Restart) { "codenest-git-merge-$id 合并样本" } else { "codenest-merge-write-$id 合并写入" }
    (New-Item -ItemType Directory -Path (Join-Path $temp $name)).FullName
}

<# .SYNOPSIS
按 0.1.12 的隔离方式逐项传参。只读核对也禁用可选锁、替换对象、外部配置和延迟获取。
.PARAMETER Code
预期退出码。允许显式区分真实冲突、提交被锁拒绝和成功。
.PARAMETER Read
按 UTF-8 读取命令输出，保留路径分隔用的 NUL。实际文件始终按字节比对。
#>
function Invoke-SampleGit([string]$Repo, [string[]]$Arguments, [int]$Code = 0, [switch]$Read) {
    if ($repositories -cnotcontains $Repo -or
        (Get-Item -LiteralPath $Repo -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "拒绝在样本外执行 Git（$Repo）。"
    }
    $start = [Diagnostics.ProcessStartInfo]::new('git')
    $start.WorkingDirectory = $Repo
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = $start.StandardErrorEncoding = [Text.Encoding]::UTF8
    foreach ($key in @($start.Environment.Keys)) {
        if ($key -like 'GIT_*') { [void]$start.Environment.Remove($key) }
    }
    $start.Environment['GIT_CONFIG_NOSYSTEM'] = '1'
    $start.Environment['GIT_CONFIG_GLOBAL'] = Join-Path $root 'empty.config'
    $start.Environment['GIT_ATTR_NOSYSTEM'] = '1'
    $start.Environment['GIT_TEMPLATE_DIR'] = $empty
    $start.Environment['HOME'] = $start.Environment['XDG_CONFIG_HOME'] = $empty
    $start.Environment['GIT_CEILING_DIRECTORIES'] = [IO.Path]::GetDirectoryName($Repo)
    $start.Environment['GIT_ALLOW_PROTOCOL'] = if ($CheckRoot) { '' } else { 'file' }
    $start.Environment['GIT_NO_LAZY_FETCH'] = '1'
    $start.Environment['GIT_TERMINAL_PROMPT'] = '0'
    $options = @('--no-optional-locks', '--no-replace-objects', '-c', 'core.quotepath=false',
        '-c', "core.hooksPath=$empty", '-c', 'core.fsmonitor=false', '-c', 'maintenance.auto=false')
    foreach ($arg in $options + $Arguments) { $start.ArgumentList.Add($arg) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        if ($process.ExitCode -ne $Code) {
            throw "git $($Arguments[0]) 退出码 $($process.ExitCode)，预期 $Code（$Repo）$($stderr.GetAwaiter().GetResult())$($stdout.GetAwaiter().GetResult())"
        }
        if ($Read) { $stdout.GetAwaiter().GetResult().TrimEnd("`r`n".ToCharArray()).Replace("`r`n", "`n") }
    } finally {
        $process.Dispose()
    }
}

<# .SYNOPSIS
精确核对一次 Git 输出，区分大小写、行首空格和空输出。
#>
function Assert-SampleGit([string]$Repo, [string[]]$Arguments, [string]$Expected) {
    $actual = Invoke-SampleGit $Repo $Arguments -Read
    if (-not [string]::Equals($actual, $Expected, [StringComparison]::Ordinal)) {
        throw "git $($Arguments -join ' ') 不符（$Repo），预期「$Expected」，实际「$actual」。".Replace("`0", '␀')
    }
}

<# .SYNOPSIS
包含隐藏文件、未跟踪和被忽略字节。保留 0.1.12 的摘要格式，拒绝重解析点。
.PARAMETER Desktop
排除根清单自身。其余场合连清单一起比较。
#>
function Get-WriteSnapshot([string]$Directory, [switch]$Desktop) {
    foreach ($item in Get-ChildItem -LiteralPath $Directory -Recurse -Force) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "样本含链接（$($item.FullName)）。" }
        if ($item.PSIsContainer) { continue }
        $path = [IO.Path]::GetRelativePath($Directory, $item.FullName)
        if ($Desktop -and $path -ceq $manifest) { continue }
        "$((Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash)  $path"
    }
}

<# .SYNOPSIS
逐项比较文件名和字节指纹，明确报告新增、丢失或改写的文件。
#>
function Assert-WriteSnapshot([string[]]$Before, [string[]]$After) {
    $changes = Compare-Object $Before $After -CaseSensitive
    if ($changes) {
        $detail = foreach ($change in $changes) { "$($change.SideIndicator) $($change.InputObject)" }
        throw "样本变化（<= 原有，=> 当前）`n$($detail -join "`n")"
    }
}

<# .SYNOPSIS
仅放行普通合并会改写的 Clean 元数据和工作区。保留原对象、配置、远端引用和其他仓库。
.PARAMETER After
另外允许生成新的松散对象。旧对象仍须逐一存在。
#>
function Get-ProtectedFiles([string[]]$Lines, [switch]$After) {
    foreach ($line in $Lines) {
        $path = $line.Substring(66).Replace('\', '/')
        if (-not $path.StartsWith("$cleanName/", [StringComparison]::Ordinal)) { $line; continue }
        $relative = $path.Substring($cleanName.Length + 1)
        if (-not $relative.StartsWith('.git/', [StringComparison]::Ordinal)) { continue }
        if ($relative -cmatch '^\.git/(index|ORIG_HEAD|COMMIT_EDITMSG|refs/heads/main|logs/(HEAD|refs/heads/main))$') { continue }
        if ($After -and $relative -cmatch '^\.git/objects/[0-9a-f]{2}/[0-9a-f]{38}$' -and
            $baseline.Files -cnotcontains $line) { continue }
        $line
    }
}

<# .SYNOPSIS
检查结果与生成时的预测。父提交从原始提交头读取，不依赖提交消息、作者或提交时间。
同时验证物理文件和索引，避免仅凭 status 的缓存判断已正确检出。
#>
function Assert-WriteResult([string]$Repo, $Expected) {
    # 空操作目录没有文件摘要，须单独排除。非空操作标记已由保护清单拦截。
    foreach ($operation in 'rebase-apply', 'rebase-merge', 'sequencer', 'MERGE_HEAD') {
        if (Test-Path -LiteralPath (Join-Path $Repo ".git/$operation")) { throw "仍有操作标记 $operation。" }
    }
    Assert-SampleGit $Repo @('symbolic-ref', 'HEAD') 'refs/heads/main'
    Assert-SampleGit $Repo @('rev-parse', '--symbolic-full-name', '@{upstream}') 'refs/remotes/origin/main'
    Assert-SampleGit $Repo @('rev-parse', 'ORIG_HEAD', '@{upstream}', 'HEAD^{tree}') "$($Expected.Head)`n$($Expected.Target)`n$($Expected.Tree)"
    $header = (Invoke-SampleGit $Repo @('cat-file', 'commit', 'HEAD') -Read).Split("`n`n", 2)[0]
    $parents = $header.Split("`n") -clike 'parent *'
    if (($parents -join "`n") -cne "parent $($Expected.Head)`nparent $($Expected.Target)") { throw '合并双亲或顺序不符。' }
    Assert-SampleGit $Repo @('diff', '--cached', '--no-ext-diff', '--no-textconv', '--name-only', 'HEAD', '--') ''
    $index = Invoke-SampleGit $Repo @('ls-files', '-v', '-z') -Read
    foreach ($entry in $index.TrimEnd([char]0).Split("`0")) {
        if (-not $entry.StartsWith('H ', [StringComparison]::Ordinal)) { throw "索引项状态异常（$entry）。" }
    }
    Assert-SampleGit $Repo $statusArgs ''
    Assert-SampleGit $Repo @('diff-tree', '-r', '--no-commit-id', '--name-status', $Expected.Head, 'HEAD', '--') $Expected.Net
    $checkout = @(Get-WriteSnapshot $Repo | Where-Object { $_.Substring(66) -cnotmatch '^\.git[\\/]' })
    Assert-WriteSnapshot $Expected.Checkout $checkout
}

<# .SYNOPSIS
仅在全量备份、可信基准和失败现场完全匹配时，向全新目录恢复。
任何证据缺失或新编辑都保留现场，绝不向失败的仓库覆写文件。
#>
function Restore-WriteCopy([string]$Source, [string]$Backup, [string[]]$Proof, [string]$OutputPath) {
    if (-not $Proof -or (Compare-Object $Proof @(Get-WriteSnapshot $Backup) -CaseSensitive)) { return '证据不足' }
    if (Compare-Object $Proof @(Get-WriteSnapshot $Source) -CaseSensitive) { return '已有新编辑' }
    if (Test-Path -LiteralPath $OutputPath) { throw '拒绝向已有目录恢复。' }
    Copy-Item -LiteralPath $Backup -Destination $OutputPath -Force -Recurse
    Assert-WriteSnapshot $Proof @(Get-WriteSnapshot $OutputPath)
    '副本已恢复'
}

<# .SYNOPSIS
在合并停在提交前时注入索引锁让提交真实失败。重启后核对改名、两版内容和额外文件。
#>
function Test-WriteFailure([string]$Lab, [string]$Repo) {
    Invoke-SampleGit $Repo @('merge', '--no-commit', $sample.Target)
    $renamed = '改名 草稿.txt'
    Invoke-SampleGit $Repo @('mv', '--', $localFile, $renamed)
    [IO.File]::AppendAllText((Join-Path $Repo $renamed), "仅工作区保留`r`n")
    [IO.File]::WriteAllBytes((Join-Path $Repo '未跟踪.bin'), [byte[]](0, 255, 4))
    $null = [IO.Directory]::CreateDirectory((Join-Path $Repo '.git/info'))
    [IO.File]::WriteAllText((Join-Path $Repo '.git/info/exclude'), "/忽略.bin`n")
    [IO.File]::WriteAllBytes((Join-Path $Repo '忽略.bin'), [byte[]](0, 128, 5))
    # 锁只在实验副本中创建，保留以模拟异常退出，不擅自解除。
    $null = New-Item -ItemType File -Path (Join-Path $Repo '.git/index.lock')
    $proof = @(Get-WriteSnapshot $Repo)
    Invoke-SampleGit $Repo @('commit', '-m', '模拟被锁中断') -Code 128
    Assert-WriteSnapshot $proof @(Get-WriteSnapshot $Repo)
    $backup = Join-Path $Lab '完整备份'
    Copy-Item -LiteralPath $Repo -Destination $backup -Recurse -Force
    Assert-WriteSnapshot $proof @(Get-WriteSnapshot $backup)

    # 另起进程只读磁盘，复用旧脚本对隐藏文件、原始索引和操作标记的核对。
    $before = @(Get-WriteSnapshot $Lab)
    [IO.File]::WriteAllLines((Join-Path $Lab 'before.sha256'), [string[]]$before)
    & (Join-Path $PSHOME 'pwsh') -NoProfile -NonInteractive -File $generator -CheckRoot $Lab
    if ($LASTEXITCODE -ne 0) { throw '重启未能辨认备份和失败现场。' }
    Assert-SampleGit $Repo @('rev-parse', 'HEAD', 'ORIG_HEAD', 'MERGE_HEAD') "$($sample.Head)`n$($sample.Head)`n$($sample.Target)"
    Assert-SampleGit $Repo @('show', ":$renamed") '本地新增'
    if ([IO.File]::ReadAllText((Join-Path $Repo $renamed)) -cne "本地新增`n仅工作区保留`r`n") {
        throw '重启后改名文件未暂存内容不符。'
    }
    $status = (Invoke-SampleGit $Repo $statusArgs -Read).Split("`0")
    foreach ($entry in "RM $renamed", $localFile, '?? 未跟踪.bin', '!! 忽略.bin') {
        if ($status -cnotcontains $entry) { throw "重启后缺少 $entry。" }
    }

    $copy = Join-Path $Lab '恢复到独立副本'
    if ((Restore-WriteCopy $Repo $backup $proof $copy) -cne '副本已恢复') { throw '恢复副本失败。' }
    $blocked = Join-Path $Lab '不应生成'
    $incomplete = Join-Path $Lab '不完整备份'
    Copy-Item -LiteralPath $backup -Destination $incomplete -Recurse -Force
    [IO.File]::Move((Join-Path $incomplete '.git/index'), (Join-Path $Lab '撤下的索引'))
    if ((Restore-WriteCopy $Repo $incomplete $proof $blocked) -cne '证据不足') { throw '缺少索引仍然恢复。' }
    Assert-WriteSnapshot $proof @(Get-WriteSnapshot $Repo)
    [IO.File]::AppendAllText((Join-Path $Repo $renamed), '重启后新编辑')
    $changed = @(Get-WriteSnapshot $Repo)
    if ((Restore-WriteCopy $Repo $backup $proof $blocked) -cne '已有新编辑') { throw '新编辑未阻止恢复。' }
    if (Test-Path -LiteralPath $blocked) { throw '拒绝恢复时不应产生部分副本。' }
    Assert-WriteSnapshot $changed @(Get-WriteSnapshot $Repo)
    Assert-WriteSnapshot $proof @(Get-WriteSnapshot $backup)
    Write-Verbose '提交被锁拒绝，重启后改名、部分暂存、未跟踪、忽略文件均保留。两类不安全恢复都被拒绝。'
}

<# .SYNOPSIS
在独立目录用真实 Git 进行正反两组实验。成功副本也走一次公开的只读验收入口。
#>
function Test-WriteSamples {
    $sample.VerifyRoot = New-WriteRoot
    $sample.Lab = New-WriteRoot -Restart
    Write-Verbose "合并副本 $($sample.VerifyRoot)，失败实验 $($sample.Lab)"
    foreach ($item in Get-ChildItem -LiteralPath $root -Force) {
        Copy-Item -LiteralPath $item.FullName -Destination $sample.VerifyRoot -Recurse -Force
    }
    $clean = Join-Path $sample.VerifyRoot $cleanName
    $failed = Join-Path $sample.Lab '提交失败'
    $conflict = Join-Path $sample.Lab '真实冲突'
    $ignored = Join-Path $sample.Lab '覆盖风险'
    Copy-Item -LiteralPath $sample.Clean -Destination $failed -Recurse -Force
    Copy-Item -LiteralPath $sample.Conflict -Destination $conflict -Recurse -Force
    Copy-Item -LiteralPath $sample.Ignored -Destination $ignored -Recurse -Force
    $repositories = @($clean, $failed, $conflict, $ignored)
    Invoke-SampleGit $clean @('merge', '--no-edit', '--no-overwrite-ignore', $sample.Target)
    & $PSCommandPath -CheckRoot $sample.VerifyRoot -Merged
    Write-Verbose '双亲顺序、结果树、ORIG_HEAD、实际检出和净变化一致。'
    Invoke-SampleGit $conflict @('merge', '--no-edit', $sample.Target) -Code 1
    Assert-SampleGit $conflict @('rev-parse', 'MERGE_HEAD') $sample.Target
    if ((Invoke-SampleGit $conflict @('ls-files', '-u') -Read).Split("`n").Count -ne 12) { throw '真实冲突应有 12 条索引记录。' }
    # 在专用副本复现默认合并覆盖同名忽略文件，桌面验收必须事先拒绝。
    Invoke-SampleGit $ignored @('merge', '--no-edit', $sample.Target)
    if ([IO.File]::ReadAllText((Join-Path $ignored $incoming)) -cne "上游新增`n") { throw '未复现忽略文件覆盖。' }
    Test-WriteFailure $sample.Lab $failed
    & $PSCommandPath -CheckRoot $root
}

# 两种模式都拒绝网络临时目录、重解析点及现有 Git 仓库内部的临时目录。
if ($IsWindows -and ($temp -match '^[\\/]{2}' -or
    [IO.DriveInfo]::new([IO.Path]::GetPathRoot($temp)).DriveType -eq [IO.DriveType]::Network)) {
    throw '需要本机临时目录。'
}
for ($dir = [IO.DirectoryInfo]::new($temp); $null -ne $dir; $dir = $dir.Parent) {
    if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint -or
        (Test-Path -LiteralPath (Join-Path $dir.FullName '.git')) -or
        ((Test-Path -LiteralPath (Join-Path $dir.FullName 'HEAD')) -and
         (Test-Path -LiteralPath (Join-Path $dir.FullName 'objects')))) { throw '临时目录位于链接或已有仓库内。' }
}
if ($PSCmdlet.ParameterSetName -eq 'Check') {
    $name = [IO.Path]::GetFileName($CheckRoot)
    if ($name -cnotmatch '^codenest-merge-write-[0-9a-f]{32} 合并写入$' -or
        $CheckRoot -cne (Join-Path $temp $name) -or
        (Get-Item -LiteralPath $CheckRoot -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw '仅接受本脚本生成的临时 Root。'
    }
    $root = $CheckRoot
    $empty = Join-Path $root '空模板'
    $actual = @(Get-WriteSnapshot $root -Desktop)
    $baseline = [IO.File]::ReadAllText((Join-Path $root $manifest)) | ConvertFrom-Json
    if ($Merged) {
        Assert-WriteSnapshot @(Get-ProtectedFiles $baseline.Files) @(Get-ProtectedFiles $actual -After)
        $repositories = @(Join-Path $root $cleanName)
        Assert-WriteResult $repositories[0] $baseline
        Assert-WriteSnapshot $actual @(Get-WriteSnapshot $root -Desktop)
    } else {
        Assert-WriteSnapshot $baseline.Files $actual
    }
    Write-Verbose '样本只读核对通过。'
    return
}

# 复用旧脚本制作分叉。只改全量复制的独立工作树，并在新根内建立自己的本机裸仓。
$seed = & $generator
$root = New-WriteRoot
Write-Verbose "桌面样本 $root"
$empty = (New-Item -ItemType Directory -Path (Join-Path $root '空模板')).FullName
$null = New-Item -ItemType File -Path (Join-Path $root 'empty.config')
$sample = [ordered]@{
    Root = $root                                  # 只读入口接收的根目录。
    SeedRoot = $seed.Root                         # 旧版种子，原样保留。
    Clean = Join-Path $root $cleanName            # 桌面可写分叉。
    Conflict = Join-Path $root '预期 冲突'        # 未开始合并，预期四处冲突。
    Dirty = Join-Path $root '部分 暂存'           # 同一路径的暂存和未暂存内容不同。
    Ignored = Join-Path $root '忽略 覆盖'         # 与上游新增文件同名。
    Peer = Join-Path $root '同伴 来源'            # 生成上游和校验实际检出。
    Bare = Join-Path $root '本机 裸仓.git'        # 仅供这一组样本跟踪。
    Base = $seed.Base                             # 唯一共同基点。
    Head = $seed.CleanLocal                       # 预期第一父。
    ConflictHead = $seed.Local                    # 冲突分叉本地端。
}
$peer = $sample.Peer
Copy-Item -LiteralPath $seed.Peer -Destination $peer -Recurse -Force
$repositories = @($peer, $sample.Clean, $sample.Conflict, $sample.Dirty, $sample.Ignored)
foreach ($repo in $peer, $sample.Clean, $sample.Conflict) {
    if ($repo -cne $peer) {
        $source = if ($repo -ceq $sample.Clean) { $seed.Clean } else { $seed.Conflict }
        Copy-Item -LiteralPath $source -Destination $repo -Recurse -Force
    }
    Invoke-SampleGit $repo @('config', '--local', 'user.name', '合并写入样本')
    Invoke-SampleGit $repo @('config', '--local', 'user.email', 'merge-write@example.invalid')
    Invoke-SampleGit $repo @('config', '--local', 'core.autocrlf', 'false')
}
[IO.File]::WriteAllText((Join-Path $peer $incoming), "上游新增`n")
Invoke-SampleGit $peer @('add', '--', $incoming)
Invoke-SampleGit $peer @('commit', '--amend', '-m', '上游修改四份文件并新增文本')
$sample.Target = Invoke-SampleGit $peer @('rev-parse', 'HEAD') -Read # 固定第二父。
Invoke-SampleGit $peer @('clone', '--bare', '--no-local', '--', $peer, $sample.Bare)
foreach ($repo in $sample.Clean, $sample.Conflict) {
    Invoke-SampleGit $repo @('remote', 'set-url', 'origin', $sample.Bare)
    Invoke-SampleGit $repo @('fetch', '--no-tags', '--no-write-fetch-head', 'origin')
    Assert-SampleGit $repo @('symbolic-ref', 'HEAD') 'refs/heads/main'
    $tip = if ($repo -ceq $sample.Clean) { $sample.Head } else { $sample.ConflictHead }
    Assert-SampleGit $repo @('rev-parse', 'HEAD', '@{upstream}') "$tip`n$($sample.Target)"
    Assert-SampleGit $repo @('merge-base', '--all', 'HEAD', '@{upstream}') $sample.Base
    Assert-SampleGit $repo @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}') "1`t1"
    Assert-SampleGit $repo $statusArgs ''
}

# 先在 Dirty 计算预期树，避免提前把预测对象写进桌面 Clean。
Copy-Item -LiteralPath $sample.Clean -Destination $sample.Dirty -Recurse -Force
Copy-Item -LiteralPath $sample.Clean -Destination $sample.Ignored -Recurse -Force
$sample.Tree = Invoke-SampleGit $sample.Dirty @('merge-tree', '--write-tree', $sample.Head, $sample.Target) -Read
$diffArgs = @('diff-tree', '-r', '--no-commit-id', '--name-status')
$sample.Net = Invoke-SampleGit $sample.Dirty ($diffArgs + @($sample.Head, $sample.Tree, '--')) -Read
Assert-SampleGit $peer ($diffArgs + @($sample.Base, $sample.Target, '--')) $sample.Net
[IO.File]::WriteAllText((Join-Path $sample.Dirty $localFile), "仅暂存版本`n")
Invoke-SampleGit $sample.Dirty @('add', '--', $localFile)
[IO.File]::AppendAllText((Join-Path $sample.Dirty $localFile), '仅工作区版本')
[IO.File]::WriteAllText((Join-Path $sample.Dirty '未跟踪.txt'), '未跟踪草稿')
Assert-SampleGit $sample.Dirty $statusArgs "MM $localFile`0?? 未跟踪.txt`0"
$null = [IO.Directory]::CreateDirectory((Join-Path $sample.Ignored '.git/info'))
[IO.File]::WriteAllText((Join-Path $sample.Ignored '.git/info/exclude'), "/$incoming`n")
[IO.File]::WriteAllText((Join-Path $sample.Ignored $incoming), '不可覆盖的本机内容')
Assert-SampleGit $sample.Ignored $statusArgs "!! $incoming`0"

# 工作区应恰好等于同伴的所有文件加第一父独有文件，包含二进制和属性文件。
$checkout = @(Get-WriteSnapshot $peer | Where-Object { $_.Substring(66) -cnotmatch '^\.git[\\/]' })
$checkout += "$((Get-FileHash -LiteralPath (Join-Path $sample.Clean $localFile)).Hash)  $localFile"
$baseline = @{
    Files = @(Get-WriteSnapshot $root -Desktop)
    Head = $sample.Head
    Target = $sample.Target
    Tree = $sample.Tree
    Net = $sample.Net
    Checkout = $checkout
}
[IO.File]::WriteAllText((Join-Path $root $manifest), ($baseline | ConvertTo-Json -Depth 4))
if ($Verify) { Test-WriteSamples }
& $generator -CheckRoot $seed.Root
[pscustomobject]$sample
