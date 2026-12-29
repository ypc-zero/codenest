#requires -Version 7.0
<#
.SYNOPSIS
为 Git 工作台的仓库识别、变更分层、文件预览和切仓验收生成两份本地仓库。
.DESCRIPTION
每次均在系统临时目录创建新目录。所有提交使用固定作者和时间，以便两次生成的样本互相对照。
.PARAMETER AdditionalFiles
额外生成的未跟踪文本文件数。默认 0；设为 994 时，样本 A 共有 1,000 个不同的改动路径。
.PARAMETER IncludeBranchCases
额外建立子项目、关联工作树和无首次提交的仓库，准备可切换、被占用及会覆盖未跟踪文件的分支。
.PARAMETER IncludeSetupCases
另建普通目录、已有忽略文件的目录、身份缺失的空仓库、裸仓库和损坏的 Git 入口，便于重复验证首次使用流程。
.OUTPUTS
基础样本包含 Root、RepositoryA 和 RepositoryB。分支样本另含 Nested、Linked、Unborn。
初始化样本另含 Plain、ExistingIgnore、MissingIdentity、Bare、Broken，均为完整路径。
#>
param(
    [ValidateRange(0, 10000)][int]$AdditionalFiles = 0,
    [switch]$IncludeBranchCases,
    [switch]$IncludeSetupCases
)

$ErrorActionPreference = 'Stop'

<#
.SYNOPSIS
在指定的样本仓库执行 Git，隔离用户的索引、模板、提交签名、过滤器和钩子配置。
.PARAMETER Repository
本次生成的样本目录；Git 子进程以它为工作目录。
.PARAMETER Arguments
按参数边界传入 Git 的子命令与参数，保留含空格和中文的路径。
#>
function Invoke-SampleGit([string]$Repository, [string[]]$Arguments) {
    $start = [System.Diagnostics.ProcessStartInfo]::new('git')
    $start.UseShellExecute = $false
    $start.WorkingDirectory = $Repository
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($name in @($start.Environment.Keys)) {
        if ($name -like 'GIT_*') { [void]$start.Environment.Remove($name) }
    }
    $start.Environment['GIT_CONFIG_NOSYSTEM'] = '1'
    $start.Environment['GIT_CONFIG_GLOBAL'] = $emptyConfig
    $start.Environment['GIT_ATTR_NOSYSTEM'] = '1'
    $start.Environment['GIT_AUTHOR_NAME'] = '工作台样本'
    $start.Environment['GIT_AUTHOR_EMAIL'] = 'fixtures@example.invalid'
    $start.Environment['GIT_COMMITTER_NAME'] = $start.Environment['GIT_AUTHOR_NAME']
    $start.Environment['GIT_COMMITTER_EMAIL'] = $start.Environment['GIT_AUTHOR_EMAIL']
    $start.Environment['GIT_AUTHOR_DATE'] = '2026-01-01T00:00:00+00:00'
    $start.Environment['GIT_COMMITTER_DATE'] = $start.Environment['GIT_AUTHOR_DATE']
    foreach ($arg in @('-c', 'core.autocrlf=false', '-c', "core.excludesFile=$emptyConfig", '-c', "core.attributesFile=$emptyConfig") + $Arguments) {
        $start.ArgumentList.Add($arg)
    }
    $process = [System.Diagnostics.Process]::Start($start)
    try {
        # 同时排空 stdout/stderr，避免管道填满后子进程等待。
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) {
            throw "生成样本失败。git $($Arguments[0])：$($stderr.GetAwaiter().GetResult())"
        }
        [void]$stdout.GetAwaiter().GetResult()
    } finally {
        $process.Dispose()
    }
}

# 路径均位于本次创建的临时目录中，包含中文和空格，用于检验参数边界。
$sampleRoot = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ('codenest-git-' + [Guid]::NewGuid().ToString('N')))).FullName
$repositoryA = (New-Item -ItemType Directory -Path (Join-Path $sampleRoot '样本 A')).FullName
$repositoryB = (New-Item -ItemType Directory -Path (Join-Path $sampleRoot '样本 B')).FullName
$emptyConfig = (New-Item -ItemType File -Path (Join-Path $sampleRoot 'empty.config')).FullName

Invoke-SampleGit $repositoryA @('init', '--template=', '--initial-branch=main', '.')
$layeredFile = Join-Path $repositoryA '说明 文件.txt'
$binaryFile = Join-Path $repositoryA '图标.bin'
$deletedFile = Join-Path $repositoryA '待删除.txt'
Set-Content -LiteralPath $layeredFile -Value '初始内容' -Encoding UTF8
Set-Content -LiteralPath $deletedFile -Value '待删除内容' -Encoding UTF8
Set-Content -LiteralPath (Join-Path $repositoryA '旧名称.txt') -Value '重命名时保留的内容' -Encoding UTF8
[IO.File]::WriteAllBytes($binaryFile, [byte[]](0, 1, 2, 3))
Invoke-SampleGit $repositoryA @('add', '--', '.')
Invoke-SampleGit $repositoryA @('commit', '-m', '建立工作台样本')

# 两条分支分别产生提交，汇合后保留两个父提交和一个标签。
Invoke-SampleGit $repositoryA @('switch', '-c', 'feature/history')
Set-Content -LiteralPath (Join-Path $repositoryA '分支说明.txt') -Value '分支上的新增内容' -Encoding UTF8
Invoke-SampleGit $repositoryA @('add', '--', '分支说明.txt')
Invoke-SampleGit $repositoryA @('commit', '-m', '记录分支内容')
Invoke-SampleGit $repositoryA @('switch', 'main')
Set-Content -LiteralPath (Join-Path $repositoryA '主线说明.txt') -Value '主线上的新增内容' -Encoding UTF8
Invoke-SampleGit $repositoryA @('add', '--', '主线说明.txt')
Invoke-SampleGit $repositoryA @('commit', '-m', '记录主线内容')
Invoke-SampleGit $repositoryA @('merge', '--no-ff', '-m', '合并样本分支', 'feature/history')
Invoke-SampleGit $repositoryA @('tag', 'sample-v1')

# HEAD、暂存区和工作区各保留一个可辨认的版本。
Add-Content -LiteralPath $layeredFile -Value '已暂存的一行' -Encoding UTF8
Invoke-SampleGit $repositoryA @('add', '--', '说明 文件.txt')
Add-Content -LiteralPath $layeredFile -Value '只在工作区的一行' -Encoding UTF8
Invoke-SampleGit $repositoryA @('mv', '--', '旧名称.txt', '新名称.txt')
Remove-Item -LiteralPath $deletedFile
[IO.File]::WriteAllBytes($binaryFile, [byte[]](0, 1, 2, 4))
Set-Content -LiteralPath (Join-Path $repositoryA '未跟踪.txt') -Value '这份文本尚未加入索引' -Encoding UTF8
# 超过 2 MiB，便于观察大文本提示或截断行为。
Set-Content -LiteralPath (Join-Path $repositoryA '长文本.txt') -Value ("大文本样本`n" * 150000) -Encoding UTF8 -NoNewline
if ($AdditionalFiles -gt 0) {
    $extra = (New-Item -ItemType Directory -Path (Join-Path $repositoryA '批量样本')).FullName
    foreach ($index in 1..$AdditionalFiles) {
        Set-Content -LiteralPath (Join-Path $extra ("{0:D4}.txt" -f $index)) -Value "样本 $index" -Encoding UTF8
    }
}

# 第二份仓库使用不同分支并保持干净，离开 A 后的陈旧状态能直接辨认。
Invoke-SampleGit $repositoryB @('init', '--template=', '--initial-branch=release-demo', '.')
Set-Content -LiteralPath (Join-Path $repositoryB 'README.md') -Value '切仓核对用干净仓库' -Encoding UTF8
Invoke-SampleGit $repositoryB @('add', '--', 'README.md')
Invoke-SampleGit $repositoryB @('commit', '-m', '建立干净参照仓库')

# 只在明确请求时扩展样本，保持原有历史页性能和分层改动验收的提交图不变。
$result = [ordered]@{ Root = $sampleRoot; RepositoryA = $repositoryA; RepositoryB = $repositoryB }
if ($IncludeBranchCases) {
    # 空子目录和样本 A 共用 HEAD、工作区及暂存区，关联工作树仅共享分支引用。
    $result.Nested = (New-Item -ItemType Directory -Path (Join-Path $repositoryA '子项目')).FullName
    $result.Linked = Join-Path $sampleRoot '关联工作树'
    $result.Unborn = (New-Item -ItemType Directory -Path (Join-Path $sampleRoot '尚无提交')).FullName
    Invoke-SampleGit $result.Unborn @('init', '--template=', '--initial-branch=main', '.')
    Invoke-SampleGit $repositoryA @('branch', 'qa/keep', 'HEAD')
    Invoke-SampleGit $repositoryA @('worktree', 'add', '-b', 'qa/occupied', $result.Linked, 'HEAD')

    # 仅在关联工作树中提交同名文件，使 qa/conflict 与 A 的未跟踪文件发生真实冲突。
    # 在 A 切换到 qa/keep 可保留全部改动，切换到 qa/conflict 则应被 Git 拒绝。
    Set-Content -LiteralPath (Join-Path $result.Linked '未跟踪.txt') -Value '目标分支中受版本管理的文件' -Encoding UTF8
    Invoke-SampleGit $result.Linked @('add', '--', '未跟踪.txt')
    Invoke-SampleGit $result.Linked @('commit', '-m', '建立未跟踪文件覆盖冲突样本')
    Invoke-SampleGit $result.Linked @('branch', 'qa/conflict', 'HEAD')
}
if ($IncludeSetupCases) {
    # 禁止把普通目录误当成模板仓库。所有初始文件都是固定样本文本，不读取本机项目和凭据。
    $result.Plain = (New-Item -ItemType Directory -Path (Join-Path $sampleRoot '普通 项目')).FullName
    $dependencies = (New-Item -ItemType Directory -Path (Join-Path $result.Plain 'node_modules')).FullName
    Set-Content -LiteralPath (Join-Path $dependencies 'demo.js') -Value '// 临时依赖' -Encoding utf8NoBOM
    Set-Content -LiteralPath (Join-Path $result.Plain '说明.md') -Value '# 首次提交' -Encoding utf8NoBOM
    Set-Content -LiteralPath (Join-Path $result.Plain '.env') -Value 'DEMO_ONLY=1' -Encoding utf8NoBOM
    $result.ExistingIgnore = (New-Item -ItemType Directory -Path (Join-Path $sampleRoot '已有忽略文件')).FullName
    Set-Content -LiteralPath (Join-Path $result.ExistingIgnore '.gitignore') -Value '手动忽略.txt' -Encoding utf8NoBOM

    # 空值只写到本轮临时仓库，避免为测试修改用户的全局姓名和邮箱。
    $result.MissingIdentity = (New-Item -ItemType Directory -Path (Join-Path $sampleRoot '待设置提交身份')).FullName
    Invoke-SampleGit $result.MissingIdentity @('init', '--template=', '--initial-branch=main', '.')
    Invoke-SampleGit $result.MissingIdentity @('config', '--local', 'user.name', '')
    Invoke-SampleGit $result.MissingIdentity @('config', '--local', 'user.email', '')
    Invoke-SampleGit $result.MissingIdentity @('config', '--local', 'user.useConfigOnly', 'true')
    Invoke-SampleGit $result.MissingIdentity @('config', '--local', 'commit.gpgSign', 'false')
    Invoke-SampleGit $result.MissingIdentity @('config', '--local', 'core.hooksPath', '.git/no-hooks')
    Set-Content -LiteralPath (Join-Path $result.MissingIdentity '待暂存.md') -Value '仅用于本地验收。' -Encoding utf8NoBOM

    # 裸仓库没有工作树，损坏的 .git 也不应被当作普通目录重新初始化。
    $result.Bare = (New-Item -ItemType Directory -Path (Join-Path $sampleRoot '裸仓库')).FullName
    Invoke-SampleGit $result.Bare @('init', '--bare', '--template=', '--initial-branch=main', '.')
    $result.Broken = (New-Item -ItemType Directory -Path (Join-Path $sampleRoot '损坏的 Git 入口')).FullName
    Set-Content -LiteralPath (Join-Path $result.Broken '.git') -Value '保留原始入口内容' -Encoding utf8NoBOM
}
[pscustomobject]$result
