#requires -Version 7.0
<#
.SYNOPSIS
核对 CodeNest Windows x64 独立交付程序、源码配置和同目录校验清单。
.DESCRIPTION
只读检查文件，不启动桌面程序。默认核对本机构建目录，也可核对下载的同版本发布包。校验值不能替代发布者签名。
.PARAMETER Directory
待检查的目录。目录内须同时包含 CodeNest.exe 与 SHA256.txt，默认指向本仓库 output/codenest。
.OUTPUTS
通过时输出应用、版本、平台、文件大小和 SHA-256。任何一项不一致都会抛出错误。
#>
param([string]$Directory = (Join-Path $PSScriptRoot '../output/codenest'))

$ErrorActionPreference = 'Stop'

<#
.SYNOPSIS
读取 Windows PE 头的签名与机器类型，确认程序是 x86-64，避免仅凭文件名判断平台。
.PARAMETER Path
使用调用方传入的绝对路径只读打开程序，出错时也释放文件句柄。
#>
function Test-CodeNestWindowsX64([string]$Path) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        # DOS 头偏移 0x3c 指向 PE 签名，签名后两字节为机器类型。0x8664 代表 AMD64。
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw '未找到 MZ 文件头。' }
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw '交付程序不是 Windows x64 格式。'
        }
    } finally {
        $reader.Dispose()
    }
}

# 从本脚本所在仓库读取版本，与调用位置无关。只检查 Cargo 中的主包，避免误用依赖版本。
$root = Split-Path -Parent $PSScriptRoot
$package = [IO.File]::ReadAllText((Join-Path $root 'package.json')) | ConvertFrom-Json
$tauri = [IO.File]::ReadAllText((Join-Path $root 'src-tauri/tauri.conf.json')) | ConvertFrom-Json
$cargo = [IO.File]::ReadAllText((Join-Path $root 'src-tauri/Cargo.toml'))
$packageSection = [regex]::Match($cargo, '(?ms)^\[package\]\s*(.*?)(?=^\[|\z)').Groups[1].Value

# Cargo.lock 顶层的 version 是格式号。按表头划分包，避免借用相邻依赖或其他表的版本。
$lock = [IO.File]::ReadAllText((Join-Path $root 'src-tauri/Cargo.lock'))
$lockPackages = [regex]::Matches($lock, '(?ms)^[ \t]*\[\[package\]\].*?(?=^[ \t]*\[|\z)')
# 先按完整包名确认唯一性，再取版本，防止同名包中只有一个版本符合时误通过。
$lockedApp = $lockPackages.Where({ $_.Value -cmatch '(?m)^[ \t]*name[ \t]*=[ \t]*"codenest"[ \t]*(?:#.*)?\r?$' })
if ($lockedApp.Count -ne 1) {
    throw "Cargo.lock 中应有且仅有一个名为 codenest 的 [[package]]，实际找到 $($lockedApp.Count) 个。"
}

# 两份 Cargo 文件都只读取包表内独占一行的版本字段，允许行尾注释、LF 和 CRLF。
$versionPattern = '(?m)^[ \t]*version[ \t]*=[ \t]*"([^"\r\n]+)"[ \t]*(?:#.*)?\r?$'
$cargoVersion = [regex]::Match($packageSection, $versionPattern).Groups[1].Value
$lockedVersions = [regex]::Matches($lockedApp[0].Value, $versionPattern)
if (!$package.version -or $package.version -cne $tauri.version -or $package.version -cne $cargoVersion -or
    $lockedVersions.Count -ne 1 -or $package.version -cne $lockedVersions[0].Groups[1].Value) {
    throw 'package.json、tauri.conf.json、Cargo.toml 与 Cargo.lock 的应用版本必须一致。'
}

# 源码检出不带发布附件。明确提示两个文件的来源，避免将缺失的本地交付目录误判为损坏。
if (!(Test-Path -LiteralPath (Join-Path $Directory 'CodeNest.exe') -PathType Leaf) -or
    !(Test-Path -LiteralPath (Join-Path $Directory 'SHA256.txt') -PathType Leaf)) {
    throw ("目录 $Directory 缺少 CodeNest.exe 或 SHA256.txt。请从源码生成这两个文件，" +
        "或先确认 GitHub Releases 已发布同版本 v$($package.version)，再下载两个附件并用 -Directory 指定目录。" +
        "核对其他已发布版本时，请先检出对应标签。")
}

# 先检查正式标识、文件的 Windows 版本资源以及内嵌标识，防止把同名隔离验收程序交给用户。
$file = Get-Item -LiteralPath (Join-Path $Directory 'CodeNest.exe')
Test-CodeNestWindowsX64 $file.FullName
$info = $file.VersionInfo
if ($tauri.identifier -cne 'local.codenest.desktop' -or $info.ProductName -cne 'CodeNest' -or
    $info.ProductVersion -cne $package.version -or $info.FileVersion -cne $package.version) {
    throw '程序的产品名、文件版本、产品版本或应用标识与交付配置不一致。'
}
$embedded = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($file.FullName))
if (!$embedded.Contains($tauri.identifier) -or $embedded -match 'local\.codenest\.(branch|sync|dev)-qa-') {
    throw '未核对到正式应用标识，或检测到隔离验收标识。'
}

# 沿用交付目录中“散列值、两个空格、文件名”的单行格式，兼容 LF 和 CRLF。
$manifest = (Get-Item -LiteralPath (Join-Path $Directory 'SHA256.txt')).FullName
$digest = (Get-FileHash -Algorithm SHA256 -LiteralPath $file.FullName).Hash
if ([IO.File]::ReadAllText($manifest).TrimEnd([char[]]"`r`n") -cne "$digest  CodeNest.exe") {
    throw 'SHA256.txt 与 CodeNest.exe 不匹配。'
}
[pscustomobject]@{
    Product = $info.ProductName
    Version = $info.ProductVersion
    Platform = 'Windows x64'
    Bytes = $file.Length
    SHA256 = $digest
}
