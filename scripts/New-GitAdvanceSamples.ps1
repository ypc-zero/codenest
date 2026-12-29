#requires -Version 7.0
<#
.SYNOPSIS
在全新的系统临时目录中建立 CodeNest 上游预览与快进验收样本，全程只使用本机 Git 仓库。
.DESCRIPTION
从同一基线建立独立副本，再分两次获取同伴提交。仅 Synced 执行快进，Moved 保留倒数第二个上游提交。
每次运行都保留本轮样本，既不接受现有仓库路径，也不清理以往的目录。
.PARAMETER Verify
核对 Synced 获取、快进前后的真实状态，并逐一检查交付工作树、上游和净变化。失败时抛出异常并保留现场。
.OUTPUTS
单个路径对象，包含 Root、Clean、Diverged、Untracked、Ignored、Dirty、Moved、Linked、Synced、
Overlap、Bare 和 Peer。各字段均为绝对路径，适合直接交给桌面验收程序。
#>
[CmdletBinding()]
param([switch]$Verify)

$ErrorActionPreference = 'Stop'

<#
.SYNOPSIS
在样本目录内启动独立的 Git 子进程，隔离调用者的仓库定位、配置、模板、钩子、身份和传输协议。
.PARAMETER Repository
本轮临时根目录的直接子目录。初始化、克隆和后续操作都在指定目录执行，不切换调用者的工作目录。
.PARAMETER Arguments
按参数边界传给 Git 的命令与选项，中文、空格和上游表达式均不经过命令行字符串拼接。
.PARAMETER Read
只返回标准输出中的 UTF-8 文本，保留状态列的行首空格及路径分隔用的空字符。默认不输出内容。
#>
function Invoke-AdvanceGit([string]$Repository, [string[]]$Arguments, [switch]$Read) {
    $root = [IO.Path]::GetDirectoryName($Repository)
    if ([IO.Path]::GetFileName($root) -cnotmatch '^codenest-git-advance-[0-9a-f]{32} 快进样本$') {
        throw "拒绝在快进样本目录外执行 Git 命令（$Repository）。"
    }
    # 空目录兼作主目录、模板和钩子目录，空文件替代全局配置，避免应用用户的 URL 改写和过滤器。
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
    # 固定作者、提交者和时间，确保不同轮次的同一提交具有相同标识。
    $start.Environment['GIT_AUTHOR_NAME'] = '快进样本'
    $start.Environment['GIT_AUTHOR_EMAIL'] = 'advance@example.invalid'
    $start.Environment['GIT_COMMITTER_NAME'] = $start.Environment['GIT_AUTHOR_NAME']
    $start.Environment['GIT_COMMITTER_EMAIL'] = $start.Environment['GIT_AUTHOR_EMAIL']
    $start.Environment['GIT_AUTHOR_DATE'] = '2026-01-01T00:00:00+00:00'
    $start.Environment['GIT_COMMITTER_DATE'] = $start.Environment['GIT_AUTHOR_DATE']
    $options = @(
        '--no-optional-locks', '-c', 'core.autocrlf=false', '-c', 'core.quotepath=false',
        '-c', "core.hooksPath=$empty", '-c', 'commit.gpgSign=false', '-c', 'maintenance.auto=false'
    )
    foreach ($argument in $options + $Arguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        # 同时排空标准输出和错误输出，避免获取进度信息堵塞缓冲区。
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) {
            throw "快进样本执行 git $($Arguments[0]) 失败（$Repository）$($stderr.GetAwaiter().GetResult())"
        }
        if ($Read) { $stdout.GetAwaiter().GetResult().TrimEnd("`r`n".ToCharArray()) }
    } finally {
        $process.Dispose()
    }
}

<#
.SYNOPSIS
精确对照 Git 输出，只统一 Windows 换行，避免忽略索引状态、未跟踪路径或大小写差异。
.PARAMETER Repository
待核对的样本仓库或工作树。
.PARAMETER Arguments
读取引用、提交、索引或工作树的 Git 命令和参数。
.PARAMETER Expected
预期的完整输出。空字符串表示无变更，制表符分隔领先与落后数，空字符分隔净变化路径。
#>
function Assert-AdvanceGit([string]$Repository, [string[]]$Arguments, [string]$Expected) {
    $actual = Invoke-AdvanceGit $Repository $Arguments -Read
    if ($actual.Replace("`r`n", "`n") -cne $Expected) {
        # 将路径分隔符显式展示，避免命令行在首个空字符处截断差异。
        throw "快进样本检查失败（$Repository）git $($Arguments -join ' ')，预期「$Expected」，实际「$actual」。".Replace("`0", '␀')
    }
}

<#
.SYNOPSIS
直接核对磁盘原文，覆盖 Git 普通状态中看不到的忽略文件和索引之外的本地版本。
.PARAMETER Repository
需要核对的工作树根目录。
.PARAMETER Name
样本中固定的顶层文件名。
.PARAMETER Line
预期的单行 UTF-8 内容，写入时统一附加一个 LF。
#>
function Assert-AdvanceFile([string]$Repository, [string]$Name, [string]$Line) {
    $path = Join-Path $Repository $Name
    if ([IO.File]::ReadAllText($path) -cne "$Line`n") {
        throw "快进样本文件与预期原文不符（$path）。"
    }
}

<#
.SYNOPSIS
只读核对最终交付的工作树。用真实分支、上游、提交计数、索引状态、忽略规则和端点差异交叉验证。
.PARAMETER Sample
本轮创建的路径对象。除关联工作树外，每个验收副本都应独立跟踪本机裸仓的 main 分支。
#>
function Test-AdvanceSample($Sample) {
    # 裸仓的线性历史由一个基线和三个后续提交组成。Moved 少获取最后一个提交。
    $base = Invoke-AdvanceGit $Sample.Bare @('rev-parse', 'main~3') -Read
    $previous = Invoke-AdvanceGit $Sample.Bare @('rev-parse', 'main^') -Read
    $tip = Invoke-AdvanceGit $Sample.Bare @('rev-parse', 'main') -Read
    Assert-AdvanceGit $Sample.Bare @('rev-list', '--count', 'main') '4'
    Assert-AdvanceGit $Sample.Peer @('rev-parse', 'HEAD') $tip
    # 每个键对应一个工作树，每个值是包含忽略文件的完整双列状态。空白工作树应完全干净。
    $statuses = [ordered]@{
        Clean = ''
        Diverged = ''
        Untracked = '?? 新增.txt'
        Ignored = '!! 新增.txt'
        Dirty = "M  已暂存.txt`n M 未暂存.txt`n?? 草稿.txt"
        Moved = ''
        Linked = ''
        Synced = ''
        Overlap = 'MM 说明.md'
    }
    foreach ($key in $statuses.Keys) {
        $repo = $Sample.$key
        $branch = if ($key -eq 'Linked') { 'qa/linked' } else { 'main' }
        $upstream = if ($key -eq 'Moved') { $previous } else { $tip }
        $counts = switch ($key) {
            'Diverged' { "1`t3" }
            'Moved'    { "0`t2" }
            'Synced'   { "0`t0" }
            default    { "0`t3" }
        }
        # 分叉副本核对其父提交。已同步副本必须精确落到目标，不能产生额外的合并提交。
        $localRef = if ($key -eq 'Diverged') { 'HEAD^' } else { 'HEAD' }
        $local = if ($key -eq 'Synced') { $tip } else { $base }
        Assert-AdvanceGit $repo @('remote', 'get-url', 'origin') $Sample.Bare
        Assert-AdvanceGit $repo @('symbolic-ref', 'HEAD') "refs/heads/$branch"
        Assert-AdvanceGit $repo @('rev-parse', '--symbolic-full-name', '@{upstream}') 'refs/remotes/origin/main'
        Assert-AdvanceGit $repo @('rev-parse', $localRef, '@{upstream}') "$local`n$upstream"
        Assert-AdvanceGit $repo @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}') $counts
        Assert-AdvanceGit $repo @('status', '--porcelain=v1', '--untracked-files=all', '--ignored') $statuses[$key]
    }

    # 检查关联工作树登记在同一仓库，且 Clean 与 Linked 的两个独立分支均未被 Synced 的快进移动。
    $trees = Invoke-AdvanceGit $Sample.Clean @('worktree', 'list', '--porcelain') -Read
    Assert-AdvanceGit $Sample.Linked @('worktree', 'list', '--porcelain') ($trees.Replace("`r`n", "`n"))
    Assert-AdvanceGit $Sample.Clean @('rev-parse', 'main', 'qa/linked') "$base`n$base"
    Assert-AdvanceGit $Sample.Ignored @('check-ignore', '--', '新增.txt') '新增.txt'
    Assert-AdvanceFile $Sample.Ignored '新增.txt' '已忽略文件的本地原文'
    Assert-AdvanceFile $Sample.Untracked '新增.txt' '未跟踪文件的本地原文'
    Assert-AdvanceGit $Sample.Dirty @('show', ':已暂存.txt') '仅暂存的本地修改'
    Assert-AdvanceFile $Sample.Dirty '未暂存.txt' '仅工作树的本地修改'
    Assert-AdvanceFile $Sample.Dirty '草稿.txt' '未跟踪的本地草稿'
    Assert-AdvanceGit $Sample.Overlap @('show', ':说明.md') '本地已暂存的说明'
    Assert-AdvanceFile $Sample.Overlap '说明.md' '本地未暂存的说明'

    # 比较两个端点，改名只计一次，过渡文件虽在中间提交出现，但不能进入最终文件清单。
    $changes = @('D', '删除.txt', 'R100', '改名 前.txt', '改名 后.txt', 'A', '新增.txt', 'M', '说明.md', '') -join "`0"
    Assert-AdvanceGit $Sample.Clean @('diff', '--name-status', '--find-renames', '-z', 'HEAD', '@{upstream}', '--') $changes
    Assert-AdvanceGit $Sample.Clean @('show', 'origin/main^:过渡.txt') '只在中间提交存在'
    Assert-AdvanceFile $Sample.Synced '说明.md' '最终说明'
    Assert-AdvanceFile $Sample.Synced '新增.txt' '来自上游的新文件'
}

<#
.SYNOPSIS
在唯一的新目录内生成全部样本。裸仓只从 Peer 获取，普通副本只从裸仓获取，所有引用均留在本机。
.PARAMETER Verify
检查 Synced 从旧缓存到新缓存再到完成快进的过程，并在返回前验证全部工作树。
.OUTPUTS
供桌面验收直接打开的一层路径对象，Root、Bare 和 Peer 用于定位本轮目录及核对数据源。
#>
function New-AdvanceSample([switch]$Verify) {
    # 临时目录须位于本机。拒绝 Windows 的 UNC 路径和网络映射盘，避免文件协议访问共享盘。
    $temp = [IO.Path]::GetTempPath()
    if ($IsWindows -and ($temp -match '^[\\/]{2}' -or
        [IO.DriveInfo]::new([IO.Path]::GetPathRoot($temp)).DriveType -eq [IO.DriveType]::Network)) {
        throw '请将系统临时目录设置为本机目录后再生成快进样本。'
    }
    $name = 'codenest-git-advance-' + [Guid]::NewGuid().ToString('N') + ' 快进样本'
    $root = (New-Item -ItemType Directory -Path (Join-Path $temp $name)).FullName
    Write-Verbose "本轮快进样本目录 $root"
    $null = New-Item -ItemType Directory -Path (Join-Path $root '空模板')
    $null = New-Item -ItemType File -Path (Join-Path $root 'empty.config')
    # Root 为唯一的本轮根目录。各子目录平级，中文和空格有助于暴露路径传递问题。
    $sample = [ordered]@{ Root = $root }
    $directories = [ordered]@{
        Clean = '干净 可快进'       # main 停在基线，已获取三个上游提交。
        Diverged = '双方 分叉'      # 本地独有一个提交，上游独有三个提交。
        Untracked = '未跟踪 同名'   # 工作树内已有上游即将新增的未跟踪文件。
        Ignored = '已忽略 同名'     # 同一路径仅在本副本被本地排除规则隐藏。
        Dirty = '本地 无关改动'     # 暂存、未暂存和未跟踪改动均不涉及上游变动路径。
        Moved = '上游 待移动'       # 缓存停在第二次更新，预览期间再获取即可移动。
        Linked = '关联 工作树'      # 关联 Clean 仓库，独立检出 qa/linked 分支。
        Synced = '已经 同步'        # 实际快进到上游目标的对照副本。
        Overlap = '同名 分层改动'   # 上游要修改的说明同时有本地索引和磁盘版本。
        Bare = '本机 裸仓.git'      # 所有普通副本的唯一 origin。
        Peer = '同伴 来源'          # 无远端的提交来源，仅用于给裸仓提供线性历史。
    }
    foreach ($entry in $directories.GetEnumerator()) {
        $sample[$entry.Key] = (New-Item -ItemType Directory -Path (Join-Path $root $entry.Value)).FullName
    }

    # 使用 UTF-8 无 BOM 与 LF。区分各文件内容，让纯改名能被稳定识别，删除和新增不会互相误配。
    $peer = $sample.Peer
    Invoke-AdvanceGit $peer @('init', '--initial-branch=main', '.')
    [IO.File]::WriteAllText((Join-Path $peer '说明.md'), "基线说明`n")
    [IO.File]::WriteAllText((Join-Path $peer '改名 前.txt'), "改名时保留原文`n")
    [IO.File]::WriteAllText((Join-Path $peer '删除.txt'), "此文件将被移除`n")
    [IO.File]::WriteAllText((Join-Path $peer '已暂存.txt'), "暂存前的内容`n")
    [IO.File]::WriteAllText((Join-Path $peer '未暂存.txt'), "工作树原文`n")
    Invoke-AdvanceGit $peer @('add', '--', '.')
    Invoke-AdvanceGit $peer @('commit', '-m', '建立快进样本基线')
    Invoke-AdvanceGit $sample.Bare @('init', '--bare', '--initial-branch=main', '.')
    # 通过本机路径从 Peer 单向获取 main。普通克隆禁用硬链接，只有 Linked 共享 Clean 的引用。
    $publish = @('fetch', '--no-write-fetch-head', '--no-tags', $peer, 'refs/heads/main:refs/heads/main')
    $fetch = @('fetch', '--no-write-fetch-head', '--no-tags', 'origin')
    Invoke-AdvanceGit $sample.Bare $publish
    $copies = @('Clean', 'Diverged', 'Untracked', 'Ignored', 'Dirty', 'Moved', 'Synced', 'Overlap')
    foreach ($key in $copies) {
        Invoke-AdvanceGit $sample[$key] @('clone', '--no-local', '--branch=main', '--', $sample.Bare, '.')
    }
    Invoke-AdvanceGit $sample.Clean @('worktree', 'add', '--track', '-b', 'qa/linked', $sample.Linked, 'origin/main')

    # 第一次更新写入过渡内容，第二次更新改名、删除并新增路径。让两个副本先停在这个缓存位置。
    [IO.File]::WriteAllText((Join-Path $peer '说明.md'), "修订中的说明`n")
    [IO.File]::WriteAllText((Join-Path $peer '过渡.txt'), "只在中间提交存在`n")
    Invoke-AdvanceGit $peer @('add', '--', '.')
    Invoke-AdvanceGit $peer @('commit', '-m', '修订说明并添加过渡文件')
    Invoke-AdvanceGit $peer @('mv', '--', '改名 前.txt', '改名 后.txt')
    Invoke-AdvanceGit $peer @('rm', '--', '删除.txt')
    [IO.File]::WriteAllText((Join-Path $peer '新增.txt'), "来自上游的新文件`n")
    Invoke-AdvanceGit $peer @('add', '--', '新增.txt')
    Invoke-AdvanceGit $peer @('commit', '-m', '改名并增删中文文件')
    Invoke-AdvanceGit $sample.Bare $publish
    Invoke-AdvanceGit $sample.Moved $fetch
    Invoke-AdvanceGit $sample.Synced $fetch
    if ($Verify) {
        Assert-AdvanceGit $sample.Synced @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}') "0`t2"
    }

    # 最后一次更新消除过渡文件，再次修改说明。仅 Moved 有意保留旧缓存，以便实测确认前上游移动。
    [IO.File]::WriteAllText((Join-Path $peer '说明.md'), "最终说明`n")
    Invoke-AdvanceGit $peer @('rm', '--', '过渡.txt')
    Invoke-AdvanceGit $peer @('commit', '-am', '定稿说明并移除过渡文件')
    Invoke-AdvanceGit $sample.Bare $publish
    foreach ($key in $copies) {
        if ($key -ne 'Moved') { Invoke-AdvanceGit $sample[$key] $fetch }
    }
    if ($Verify) {
        Assert-AdvanceGit $sample.Synced @('rev-list', '--left-right', '--count', 'HEAD...@{upstream}') "0`t3"
        Assert-AdvanceGit $sample.Synced @('status', '--porcelain=v1') ''
    }
    Invoke-AdvanceGit $sample.Synced @('merge', '--ff-only', '--no-edit', '@{upstream}')

    # 独有提交从基线分叉。两份同名冲突使用相同上游路径，只有 Ignored 写入仓库私有的排除规则。
    [IO.File]::WriteAllText((Join-Path $sample.Diverged '本地提交.txt'), "本地独有的提交`n")
    Invoke-AdvanceGit $sample.Diverged @('add', '--', '本地提交.txt')
    Invoke-AdvanceGit $sample.Diverged @('commit', '-m', '保留本地独有提交')
    [IO.File]::WriteAllText((Join-Path $sample.Untracked '新增.txt'), "未跟踪文件的本地原文`n")
    $info = [IO.Directory]::CreateDirectory((Join-Path $sample.Ignored '.git/info'))
    [IO.File]::WriteAllText((Join-Path $info.FullName 'exclude'), "/新增.txt`n")
    [IO.File]::WriteAllText((Join-Path $sample.Ignored '新增.txt'), "已忽略文件的本地原文`n")

    # Dirty 的三种修改互不重叠。Overlap 用同一条路径的三份内容检查拒绝后的索引和工作树。
    [IO.File]::WriteAllText((Join-Path $sample.Dirty '已暂存.txt'), "仅暂存的本地修改`n")
    Invoke-AdvanceGit $sample.Dirty @('add', '--', '已暂存.txt')
    [IO.File]::WriteAllText((Join-Path $sample.Dirty '未暂存.txt'), "仅工作树的本地修改`n")
    [IO.File]::WriteAllText((Join-Path $sample.Dirty '草稿.txt'), "未跟踪的本地草稿`n")
    [IO.File]::WriteAllText((Join-Path $sample.Overlap '说明.md'), "本地已暂存的说明`n")
    Invoke-AdvanceGit $sample.Overlap @('add', '--', '说明.md')
    [IO.File]::WriteAllText((Join-Path $sample.Overlap '说明.md'), "本地未暂存的说明`n")

    $result = [pscustomobject]$sample
    if ($Verify) {
        Test-AdvanceSample $result
        Write-Verbose '快进样本自检通过，已保留本轮所有工作树。'
    }
    $result
}

New-AdvanceSample -Verify:$Verify
