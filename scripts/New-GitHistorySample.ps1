#requires -Version 7.0
<#
.SYNOPSIS
在新临时目录中建立可重复的万级提交仓库，用于测量历史分页与提交图。
.PARAMETER Count
从 main 可达的提交总数，包含根提交、两条分支上的提交和最后一次双亲合并。
.OUTPUTS
新仓库的完整路径。各提交使用空文件树；真实文件和合并差异另用 New-GitWorkbenchSamples.ps1 验证。
#>
param([ValidateRange(4, 100000)][int]$Count = 10000)

$ErrorActionPreference = 'Stop'
$fixtureRoot = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ('fast-history-' + [Guid]::NewGuid().ToString('N')))).FullName
$repository = (New-Item -ItemType Directory -Path (Join-Path $fixtureRoot "历史样本 $Count")).FullName

<#
.SYNOPSIS
在新样本仓库运行 Git。进程使用独立配置，导入时直接流式写入 UTF-8/LF 数据。
.PARAMETER Arguments
按独立参数传给 Git 的命令和选项。
.PARAMETER Feed
需要写入标准输入时提供的脚本块。
#>
function Invoke-FixtureGit([string[]]$Arguments, [scriptblock]$Feed) {
    $start = [Diagnostics.ProcessStartInfo]::new('git')
    $start.UseShellExecute = $false
    $start.WorkingDirectory = $repository
    foreach ($key in @($start.Environment.Keys)) {
        if ($key -like 'GIT_*') { [void]$start.Environment.Remove($key) }
    }
    $start.Environment['GIT_CONFIG_NOSYSTEM'] = '1'
    $start.Environment['GIT_CONFIG_GLOBAL'] = Join-Path $fixtureRoot 'empty.config'
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    if ($Feed) {
        $start.RedirectStandardInput = $true
        $start.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
    }
    $process = [Diagnostics.Process]::Start($start)
    try {
        if ($Feed) {
            $writer = $process.StandardInput
            $writer.NewLine = "`n"
            $writer.AutoFlush = $false
            try { & $Feed $writer } finally { $writer.Close() }
        }
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) { throw "Git $($Arguments[0]) 失败，退出码 $($process.ExitCode)" }
    } finally { $process.Dispose() }
}

Invoke-FixtureGit @('init', '--quiet', '--template=', '--initial-branch=main')
Invoke-FixtureGit @('-c', 'gc.auto=0', 'fast-import', '--quiet', '--done') {
    param($writer)
    # 两条长分支共用根提交，在最新一行合并，第一页边界仍可看到未结束的父线。
    $middle = [int][Math]::Floor($Count / 2)
    for ($i = 1; $i -le $Count; $i++) {
        $branch = if ($i -le $middle -or $i -eq $Count) { 'main' } else { 'topic' }
        $writer.WriteLine("commit refs/heads/$branch")
        $writer.WriteLine("mark :$i")
        $writer.WriteLine("committer History Fixture <fixture@example.invalid> $(1700000000 + $i) +0000")
        $message = "history-$i"
        $writer.WriteLine("data $($message.Length)")
        $writer.WriteLine($message)
        if ($i -gt 1) {
            $parent = if ($i -eq $Count) { $middle } elseif ($i -eq $middle + 1) { 1 } else { $i - 1 }
            $writer.WriteLine("from :$parent")
        }
        if ($i -eq $Count) { $writer.WriteLine("merge :$($i - 1)") }
        $writer.WriteLine()
    }
    $writer.WriteLine('reset refs/tags/merge-sample')
    $writer.WriteLine("from :$Count")
    $writer.WriteLine()
    $writer.WriteLine('done')
}
$repository
