#requires -Version 7.0

<#
.SYNOPSIS
新建一个停在普通合并冲突中的临时仓库，供只读冲突预览验收。
.DESCRIPTION
沿用 New-GitConflictSamples.ps1 的子进程隔离、索引阶段核对与逐文件摘要。
只在新建的本机临时目录生成样本，不接收目标仓库，不启动桌面，不自动清理。
.PARAMETER Verify
生成后额外核对提交、未合并阶段、工作树原始文本及自检前后的逐文件摘要。
.PARAMETER CheckRoot
对生成时返回的 Root 只读复查，不启动 Git，不新建目录，不更新基准。
.OUTPUTS
生成时返回一个对象，含临时根、桌面仓库、主案例路径、混选结果和三个提交标识。
核对时成功无输出，失败抛出异常。可用 -Verbose 查看目录与通过提示。
.EXAMPLE
$s = & .\scripts\New-GitConflictDraftSamples.ps1 -Verify
& .\scripts\New-GitConflictDraftSamples.ps1 -CheckRoot $s.Root -Verbose
#>
[CmdletBinding(DefaultParameterSetName = 'New')]
param(
    [Parameter(ParameterSetName = 'New')][switch]$Verify,
    [Parameter(Mandatory, ParameterSetName = 'Check')][string]$CheckRoot
)

$ErrorActionPreference = 'Stop'

<#
.SYNOPSIS
枚举临时根下所有普通文件，包含隐藏的 .git 和临时配置，仅排除根下的摘要自身。
.PARAMETER Root
已确认属于本轮样本的绝对路径。遇到链接或读取失败即停止，不接受部分结果。
#>
function Get-DraftSnapshot([string]$Root) {
    foreach ($item in Get-ChildItem -LiteralPath $Root -Force -Recurse) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "拒绝核对链接（$($item.FullName)）。"
        }
        if ($item.PSIsContainer) { continue }
        $path = [IO.Path]::GetRelativePath($Root, $item.FullName)
        if ($path -ceq 'before.sha256') { continue }
        $hash = (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash
        "$hash  $path"
    }
}

<#
.SYNOPSIS
按区分大小写的相对路径和原始字节摘要检查文件增删、改名与内容变化。
.PARAMETER Root
样本根目录，before.sha256 与仓库平级。核对不依赖索引的状态缓存。
#>
function Assert-DraftSnapshot([string]$Root) {
    $manifest = Get-Item -LiteralPath (Join-Path $Root 'before.sha256') -Force
    if ($manifest.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw '拒绝读取链接摘要。' }
    $before = [IO.File]::ReadAllLines($manifest.FullName)
    if (-not $before.Count) { throw '生成时的样本摘要为空。' }
    $after = @(Get-DraftSnapshot $Root)
    $changes = Compare-Object $before $after -CaseSensitive
    if ($changes) {
        $details = foreach ($change in $changes) { "$($change.SideIndicator) $($change.InputObject)" }
        throw "预览样本发生变化（<= 原有，=> 当前）`n$($details -join "`n")"
    }
}

<#
.SYNOPSIS
只在本轮新建的单个仓库执行系统 Git，隔离仓库定位、身份、配置、钩子及模板。
.PARAMETER Arguments
逐项传给 Git，保留中文、空格与路径分隔符，不通过命令解释器拼接。
.PARAMETER Read
仅返回 UTF-8 标准输出，去掉命令尾部换行，保留制表符和 NUL 分隔符。
.PARAMETER ExpectedExitCode
默认要求成功。只有普通合并预期返回 1，随后还要核对合并标记与未合并索引。
#>
function Invoke-DraftGit([string[]]$Arguments, [switch]$Read, [int]$ExpectedExitCode = 0) {
    $start = [Diagnostics.ProcessStartInfo]::new('git')
    $start.WorkingDirectory = $repo
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $start.StandardErrorEncoding = [Text.Encoding]::UTF8
    foreach ($name in @($start.Environment.Keys)) {
        if ($name -like 'GIT_*') { [void]$start.Environment.Remove($name) }
    }
    # 不继承用户属性、模板、过滤器及传输设置。本例只有本地分支，无需任何传输协议。
    $start.Environment['HOME'] = $empty
    $start.Environment['XDG_CONFIG_HOME'] = $empty
    $start.Environment['GIT_CONFIG_NOSYSTEM'] = '1'
    $start.Environment['GIT_CONFIG_GLOBAL'] = Join-Path $root 'empty.config'
    $start.Environment['GIT_ATTR_NOSYSTEM'] = '1'
    $start.Environment['GIT_TEMPLATE_DIR'] = $empty
    $start.Environment['GIT_CEILING_DIRECTORIES'] = $root
    $start.Environment['GIT_ALLOW_PROTOCOL'] = ''
    $start.Environment['GIT_TERMINAL_PROMPT'] = '0'
    # 固定提交身份和时间，确保相同输入下可重现三个端点。
    foreach ($role in 'AUTHOR', 'COMMITTER') {
        $start.Environment["GIT_${role}_NAME"] = '预览样本'
        $start.Environment["GIT_${role}_EMAIL"] = 'draft@example.invalid'
        $start.Environment["GIT_${role}_DATE"] = '2026-01-01T00:00:00+00:00'
    }
    $options = @(
        '--no-optional-locks', '-c', 'core.autocrlf=false', '-c', 'core.quotepath=false',
        '-c', "core.hooksPath=$empty", '-c', 'commit.gpgSign=false', '-c', 'maintenance.auto=false'
    )
    foreach ($argument in $options + $Arguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        # 并行排空两个管道，避免大量冲突信息堵塞子进程。
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        if ($process.ExitCode -ne $ExpectedExitCode) {
            throw "git $($Arguments[0]) 退出码 $($process.ExitCode)，预期 $ExpectedExitCode（$repo）$($stderr.GetAwaiter().GetResult())$($stdout.GetAwaiter().GetResult())"
        }
        if ($Read) { $stdout.GetAwaiter().GetResult().TrimEnd("`r`n".ToCharArray()).Replace("`r`n", "`n") }
    } finally {
        $process.Dispose()
    }
}

<#
.SYNOPSIS
生成连续编号的独立冲突。每两处改动之间放四行不同的共同文本，避免 Git 合并相邻块。
.PARAMETER Count
目标块数，分别测试允许的上限和超出上限一个块。
.PARAMETER Side
基底、上半或下半用于提交。核对时用“合并”生成完整预期文本，不写回工作树。
#>
function Get-BlockText([int]$Count, [string]$Side) {
    $lines = foreach ($i in 1..$Count) {
        if ($Side -eq '合并') {
            "<<<<<<< HEAD`n上半 $i`n=======`n下半 $i`n>>>>>>> incoming"
        } else {
            "$Side $i"
        }
        "第 $i 组甲`n第 $i 组乙`n第 $i 组丙`n第 $i 组丁"
    }
    ($lines -join "`n") + "`n"
}

<#
.SYNOPSIS
按基底、当前分支、来源分支分别构造文本并提交。共同文件默认 LF，04 单独按 CRLF 检出。
.PARAMETER Side
决定每个文件在该次提交中的内容和存在性，区分空片段、没有基底及整侧缺失。
#>
function New-DraftCommit([string]$Side) {
    $files = @{
        '01 多块.txt' = "标题`n颜色=$Side`n共同一`n共同二`n共同三`n共同四`n尺寸=$Side`n页尾`n"
        '02 基底.txt' = "主题=$Side`n"
        '03 空侧.txt' = if ($Side -eq '上半') { "开头`n结尾`n" } else { "开头`n保留=$Side`n结尾`n" }
        '04 换行.txt' = "首行`r`n换行=$Side`r`n末行`r`n"
        '08 上限.txt' = Get-BlockText 200 $Side
        '09 超限.txt' = Get-BlockText 201 $Side
        '10 长标记.txt' = "长度=$Side`n"
    }
    # 两边新增同一路径形成 AA。两个方向的修改/删除各留一个，基底文本不同以免被识别为改名。
    if ($Side -ne '基底') { $files['05 新增.txt'] = "新增=$Side`n" }
    if ($Side -ne '下半') { $files['06 来源删除.txt'] = "当前保留=$Side`n" }
    if ($Side -ne '上半') { $files['07 当前删除.txt'] = "来源保留=$Side`n" }
    foreach ($entry in $files.GetEnumerator()) {
        [IO.File]::WriteAllText((Join-Path $repo $entry.Key), $entry.Value)
    }
    if ($Side -eq '上半') { Invoke-DraftGit @('rm', '--', '07 当前删除.txt') }
    if ($Side -eq '下半') { Invoke-DraftGit @('rm', '--', '06 来源删除.txt') }
    Invoke-DraftGit @('add', '--', '.')
    Invoke-DraftGit @('commit', '-m', "冲突预览样本 $Side")
    Invoke-DraftGit @('rev-parse', 'HEAD') -Read
}

<#
.SYNOPSIS
检查普通合并端点、全部未合并条目的模式和对象，并按原始字节核对每个工作树文件。
.PARAMETER Sample
本次生成的基底、当前和来源提交。阶段 1、2、3 分别使用这三个提交中的原始对象。
#>
function Test-DraftSample($Sample) {
    $heads = Invoke-DraftGit @('rev-parse', 'HEAD', 'ORIG_HEAD', 'MERGE_HEAD') -Read
    if ($heads -cne "$($Sample.Local)`n$($Sample.Local)`n$($Sample.Incoming)" -or
        (Invoke-DraftGit @('merge-base', '--all', 'HEAD', 'MERGE_HEAD') -Read) -cne $Sample.Base) {
        throw '普通合并的分叉点或两端提交不符。'
    }

    # 按 Git 路径顺序列出完整预期。普通 UU 有三个阶段，AA、UD、DU 各缺少一个阶段。
    $expected = [ordered]@{
        '01 多块.txt' = "标题`n<<<<<<< HEAD`n颜色=上半`n=======`n颜色=下半`n>>>>>>> incoming`n共同一`n共同二`n期间编辑=保留`n共同三`n共同四`n<<<<<<< HEAD`n尺寸=上半`n=======`n尺寸=下半`n>>>>>>> incoming`n页尾`n"
        '02 基底.txt' = "<<<<<<< ours`n主题=上半`n||||||| base`n主题=基底`n=======`n主题=下半`n>>>>>>> theirs`n"
        '03 空侧.txt' = "开头`n<<<<<<< HEAD`n=======`n保留=下半`n>>>>>>> incoming`n结尾`n"
        '04 换行.txt' = "首行`r`n<<<<<<< HEAD`r`n换行=上半`r`n=======`r`n换行=下半`r`n>>>>>>> incoming`r`n末行`r`n"
        '05 新增.txt' = "<<<<<<< HEAD`n新增=上半`n=======`n新增=下半`n>>>>>>> incoming`n"
        '06 来源删除.txt' = "当前保留=上半`n"
        '07 当前删除.txt' = "来源保留=下半`n"
        '08 上限.txt' = Get-BlockText 200 '合并'
        '09 超限.txt' = Get-BlockText 201 '合并'
        '10 长标记.txt' = "<<<<<<<<< HEAD`n长度=上半`n=========`n长度=下半`n>>>>>>>>> incoming`n"
    }
    $missing = @{ '05 新增.txt' = 1; '06 来源删除.txt' = 3; '07 当前删除.txt' = 2 }
    $tips = @('', $Sample.Base, $Sample.Local, $Sample.Incoming)
    $records = foreach ($path in $expected.Keys) {
        # 直接解码原始字节，避免读取文本时吞掉 BOM、替换无效 UTF-8 或归一化行尾。
        $bytes = [IO.File]::ReadAllBytes((Join-Path $repo $path))
        $text = [Text.UTF8Encoding]::new($false, $true).GetString($bytes)
        if (-not [string]::Equals($text, $expected[$path], [StringComparison]::Ordinal)) {
            throw "工作树内容、标记或换行不符（$path）。"
        }
        foreach ($stage in 1..3) {
            if ($stage -ne $missing[$path]) {
                [pscustomobject]@{
                    Object = "$($tips[$stage]):$path"  # 提交中该路径的原始 blob。
                    Entry = "$stage`t$path"            # ls-files 的阶段和路径字段。
                }
            }
        }
    }
    $blobs = (Invoke-DraftGit (@('rev-parse') + $records.Object) -Read).Split("`n")
    $entries = for ($i = 0; $i -lt $records.Count; $i++) { "100644 $($blobs[$i]) $($records[$i].Entry)" }
    $actual = Invoke-DraftGit @('ls-files', '--unmerged', '-z') -Read
    if (-not [string]::Equals($actual, (($entries -join "`0") + "`0"), [StringComparison]::Ordinal)) {
        throw '未合并路径、索引阶段、文件模式或对象与原始提交不符。'
    }
}

# 两种入口均只接受本机临时目录。检查入口在任何创建目录或运行 Git 的操作前返回。
$temp = [IO.Path]::GetTempPath()
if ($IsWindows -and ($temp -match '^[\\/]{2}' -or
    [IO.DriveInfo]::new([IO.Path]::GetPathRoot($temp)).DriveType -eq [IO.DriveType]::Network)) {
    throw '请使用本机临时目录生成和核对预览样本。'
}
if ($PSCmdlet.ParameterSetName -eq 'Check') {
    $name = [IO.Path]::GetFileName($CheckRoot)
    if ($name -cnotmatch '^codenest-git-draft-[0-9a-f]{32}$' -or
        $CheckRoot -cne (Join-Path $temp $name) -or
        (Get-Item -LiteralPath $CheckRoot -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw '只读核对仅接受本脚本返回的本机临时样本 Root。'
    }
    Assert-DraftSnapshot $CheckRoot
    Write-Verbose '样本文件清单和字节摘要与生成时一致。'
    return
}

# 每次只创建新仓库，空目录兼作 Git 子进程的模板、主目录和钩子目录。
$name = 'codenest-git-draft-' + [Guid]::NewGuid().ToString('N')
$root = (New-Item -ItemType Directory -Path (Join-Path $temp $name)).FullName
Write-Verbose "本轮预览样本目录 $root"
$empty = (New-Item -ItemType Directory -Path (Join-Path $root '空模板')).FullName
$null = New-Item -ItemType File -Path (Join-Path $root 'empty.config')
$repo = (New-Item -ItemType Directory -Path (Join-Path $root '冲突 预览')).FullName

Invoke-DraftGit @('init', '--initial-branch=main', '.')
# 标记长度和工作树换行由 Git 自己生成，其他样本使用默认七字符标记。
[IO.File]::WriteAllText((Join-Path $repo '.gitattributes'), "*.txt text eol=lf`n04*.txt text eol=crlf`n10*.txt conflict-marker-size=9`n")
$base = New-DraftCommit '基底'
Invoke-DraftGit @('checkout', '-b', 'incoming')
$incoming = New-DraftCommit '下半'
Invoke-DraftGit @('checkout', 'main')
$local = New-DraftCommit '上半'
Invoke-DraftGit @('merge', '--no-commit', '--no-edit', 'incoming') -ExpectedExitCode 1
if ((Invoke-DraftGit @('rev-parse', 'MERGE_HEAD') -Read) -cne $incoming -or
    -not (Invoke-DraftGit @('ls-files', '--unmerged') -Read)) {
    throw "普通合并未留下预期的未解决现场（$root）。"
}
# 仅用 Git 从未合并索引重建 02 的 diff3 表示，其余文件保留此次合并的标记。
Invoke-DraftGit @('checkout', '--conflict=diff3', '--', '02 基底.txt')

# 模拟合并停下后用户在两块之间插入一行，不暂存。三份索引版本均不含这行。
$multi = Join-Path $repo '01 多块.txt'
$original = [IO.File]::ReadAllText($multi)
[IO.File]::WriteAllText($multi, $original.Replace("共同二`n", "共同二`n期间编辑=保留`n"))
$result = [pscustomobject]@{
    Root = $root             # 交给 -CheckRoot 的根路径，含仓库外的原始摘要。
    Conflicted = $repo       # 仅将此仓库加入桌面测试环境。
    MultiBlock = $multi      # 两块混选和外部编辑复核用的绝对文件路径。
    ExpectedMixed = "标题`n颜色=上半`n共同一`n共同二`n期间编辑=保留`n共同三`n共同四`n尺寸=下半`n页尾`n" # 第一块上、第二块下，含末尾 LF。
    Base = $base             # 唯一共同基点，阶段 1。
    Local = $local           # main 当前提交，同时为 ORIG_HEAD，阶段 2。
    Incoming = $incoming     # incoming 提交，同时为 MERGE_HEAD，阶段 3。
}
[IO.File]::WriteAllLines((Join-Path $root 'before.sha256'), [string[]](Get-DraftSnapshot $root))
if ($Verify) {
    Test-DraftSample $result
    Assert-DraftSnapshot $root
    Write-Verbose '提交、未合并索引、工作树原文与自检前后摘要均已核对。'
}
$result
