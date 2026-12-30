#requires -Version 7.0
<#
.SYNOPSIS
只读核对 CodeNest v2 合并恢复副本，可同时核对独立重建的原件。
.PARAMETER Source
产品导出的目录，直接包含 manifest.json、index 和编号副本。
.PARAMETER Rebuilt
可选的独立重建目录，直接包含 manifest.json 和 files 目录。
.OUTPUTS
成功时返回核对计数。清单摘要、索引、原件或重建内容不符时抛出错误。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateNotNullOrEmpty()][string]$Source,
    [ValidateNotNullOrEmpty()][string]$Rebuilt
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw '请使用 Windows 上的 PowerShell 7。' }
$checkRebuilt = $PSBoundParameters.ContainsKey('Rebuilt')

# 仅在内存中编译句柄检查。普通路径属性无法保证检查和读取使用同一文件，
# 也无法可靠区分硬链接。沿用 Rust 端的 Windows 打开标志和链接计数规则。
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

/// <summary>逐级固定目录，保留文件的只读句柄到核对结束，失败时统一释放。</summary>
public sealed class CodeNestRecoveryReader : IDisposable
{
    // 只读普通文件。目录仅需读取属性，允许以目录句柄打开，末级重解析点不跟随。
    const uint GenericRead = 0x80000000, ReadAttributes = 0x80;
    const uint BackupSemantics = 0x02000000, OpenReparsePoint = 0x00200000;
    // BY_HANDLE_FILE_INFORMATION 的固定布局。这里只取文件属性和硬链接数量。
    [StructLayout(LayoutKind.Explicit, Size = 52)]
    struct Info {
        [FieldOffset(0)] public FileAttributes Attributes;
        [FieldOffset(40)] public uint Links;
    }

    /// <summary>仅打开已存在的条目，禁止其他进程通过新句柄改写或改名。</summary>
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    static extern SafeFileHandle CreateFileW(string path, uint access, FileShare share,
        IntPtr security, FileMode mode, uint flags, IntPtr template);

    /// <summary>从实际打开的句柄核对类型及链接数。</summary>
    [DllImport("kernel32.dll")]
    static extern bool GetFileInformationByHandle(SafeFileHandle file, out Info info);

    /// <summary>取得规范盘符路径，避免短文件名、替代盘符等别名绕过根目录隔离。</summary>
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    static extern uint GetFinalPathNameByHandleW(SafeFileHandle file, StringBuilder path, uint size, uint flags);

    // 每个成功打开的条目都有所有者。目录用句柄保活，文件由只读流接管。
    readonly List<IDisposable> guards = new List<IDisposable>();

    /// <summary>调用方先固定父目录。显式使用扩展路径，避免长路径截断和尾随点归一化。</summary>
    SafeFileHandle Open(string path, bool directory)
    {
        string full = @"\\?\" + path;
        var handle = CreateFileW(full, directory ? ReadAttributes : GenericRead, FileShare.Read,
            IntPtr.Zero, FileMode.Open, BackupSemantics | OpenReparsePoint, IntPtr.Zero);
        guards.Add(handle);
        if (handle.IsInvalid || !GetFileInformationByHandle(handle, out var info) ||
            (info.Attributes & (FileAttributes.ReparsePoint | FileAttributes.Device)) != 0 ||
            info.Attributes.HasFlag(FileAttributes.Directory) != directory || (!directory && info.Links != 1))
            throw new IOException("无法只读打开，或发现类型不符、重解析点、硬链接。");
        var actual = new StringBuilder(full.Length + 1);
        if (GetFinalPathNameByHandleW(handle, actual, (uint)actual.Capacity, 0) != full.Length ||
            !full.Equals(actual.ToString(), StringComparison.OrdinalIgnoreCase))
            throw new IOException("目录或文件的真实路径与所选路径不符。");
        return handle;
    }

    /// <summary>保持目录及其祖先在逐级枚举期间不能被替换。</summary>
    public void Pin(string directory) => Open(directory, true);

    /// <summary>只通过已核对的文件句柄读取，避免按名字再次打开。</summary>
    public FileStream Read(string path)
    {
        var stream = new FileStream(Open(path, false), FileAccess.Read);
        guards.Add(stream);
        return stream;
    }

    /// <summary>重新从头按块比较原始字节，处理短读、空文件、尾部追加和二进制内容。</summary>
    public static bool Equal(Stream source, Stream rebuilt)
    {
        if (source.Length != rebuilt.Length) return false;
        source.Position = rebuilt.Position = 0;
        // 固定缓冲区使大文件的比较内存不随文件大小增长。
        var a = new byte[65536];
        var b = new byte[a.Length];
        int count;
        while ((count = source.Read(a, 0, a.Length)) != 0) {
            for (int offset = 0; offset < count;) {
                int read = rebuilt.Read(b, offset, count - offset);
                if (read == 0) return false;
                offset += read;
            }
            if (!a.AsSpan(0, count).SequenceEqual(b.AsSpan(0, count))) return false;
        }
        return rebuilt.ReadByte() == -1;
    }

    /// <summary>先释放流再释放目录。SafeFileHandle 可重复释放，流构造失败也能回收句柄。</summary>
    public void Dispose()
    {
        for (int i = guards.Count - 1; i >= 0; i--) guards[i].Dispose();
        guards.Clear();
    }
}
'@

<#
.SYNOPSIS
检查单级 Windows 名称。保留设备即使带扩展名也不能打开，冒号可能指定备用数据流。
.PARAMETER Name
未经拼接的原始路径分量。拒绝 Git 管理目录及其短名、隐藏控制字符和有歧义的空白。
#>
function Assert-Component([string]$Name) {
    $stem = $Name.Split('.')[0].TrimEnd().ToUpperInvariant()
    if (!$Name.Length -or $Name.Length -gt 255 -or !$Name.Equals($Name.Trim()) -or $Name.EndsWith('.') -or
        $Name -match '[<>:"/\\|?*\p{Cc}\u00ad\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]' -or
        $Name -in '.git', 'git~1' -or $stem -cmatch '^(CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|CLOCK\$|(?:COM|LPT)[0-9¹²³])\z') {
        throw '路径包含不安全或有歧义的名称。'
    }
}

<#
.SYNOPSIS
仅接受本机盘符上的普通目录，沿盘根逐级固定，先检查原文再处理相对路径。
.PARAMETER Path
用户指定的目录，可相对当前文件系统位置。拒绝 UNC、设备路径、盘符相对路径和上跳。
#>
function Open-Root([string]$Path) {
    $local = $Path.Replace('/', '\')
    if ($local -match '^\\|^[a-z]:(?!\\)' -or $local -match '(^|\\)\.\.(\\|$)') {
        throw '请指定本机目录，不要使用共享路径、设备路径或上级路径。'
    }
    $full = [IO.Path]::GetFullPath($local, $PWD.ProviderPath).TrimEnd('\')
    if ($full -notmatch '^[a-z]:\\.' -or [IO.DriveInfo]::new($full.Substring(0, 3)).DriveType -notin 'Fixed', 'Removable') {
        throw '请选择本机磁盘上的子目录。'
    }
    $current = $full.Substring(0, 3)
    $reader.Pin($current)
    foreach ($part in $full.Substring(3).Split('\')) {
        Assert-Component $part
        $current = [IO.Path]::Combine($current, $part)
        $reader.Pin($current)
    }
    return $current
}

<#
.SYNOPSIS
按大小写精确匹配字段并拒绝重复键。避免宽松 JSON 转换合并同名键或把字符串转换为日期。
.PARAMETER Element
根对象、索引对象或一条原件记录。
.PARAMETER Fields
该对象的完整字段集合。缺失记录的 sha256 必须省略，不能用 null 替代。
#>
function Assert-Fields([Text.Json.JsonElement]$Element, [string[]]$Fields) {
    $remaining = [Collections.Generic.HashSet[string]]::new($Fields, [StringComparer]::Ordinal)
    foreach ($property in $Element.EnumerateObject()) {
        if (!$remaining.Remove($property.Name)) { throw '清单含未知或重复字段。' }
    }
    if ($remaining.Count) { throw '清单缺少必要字段。' }
}

<#
.SYNOPSIS
摘要必须是 64 个小写十六进制字符。清单和各原件使用相同格式。
#>
function Assert-Digest([string]$Digest) {
    if ($Digest -cnotmatch '^[0-9a-f]{64}\z') { throw 'SHA-256 格式无效。' }
}

<#
.SYNOPSIS
按原生 v2 清单的类型和顺序重排字段，计算不含 manifestSha256 的紧凑 UTF-8 JSON 摘要。
.PARAMETER Root
已通过字段和路径检查的根元素。不能直接散列原始文件，用户可能只调整了缩进或键顺序。
#>
function Assert-ManifestDigest([Text.Json.JsonElement]$Root) {
    $entry = $Root.GetProperty('index')
    $canonical = [ordered]@{
        version = 2
        head = $Root.GetProperty('head').GetString()
        target = $Root.GetProperty('target').GetString()
        commit = $Root.GetProperty('commit').GetString()
        index = [ordered]@{
            backup = $entry.GetProperty('backup').GetString()
            size = $entry.GetProperty('size').GetInt64()
            sha256 = $entry.GetProperty('sha256').GetString()
        }
        files = @(foreach ($record in $Root.GetProperty('files').EnumerateArray()) {
            $item = [ordered]@{
                path = $record.GetProperty('path').GetString()
                missing = $record.GetProperty('missing').GetBoolean()
                backup = $null
                size = $null
            }
            if (!$item.missing) {
                $item.backup = $record.GetProperty('backup').GetString()
                $item.size = $record.GetProperty('size').GetInt64()
                $item['sha256'] = $record.GetProperty('sha256').GetString()
            }
            $item
        })
    }
    $json = ConvertTo-Json -InputObject $canonical -Depth 5 -Compress
    $stream = [IO.MemoryStream]::new([Text.Encoding]::UTF8.GetBytes($json))
    try {
        $actual = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -cne $Root.GetProperty('manifestSha256').GetString()) { throw '清单 SHA-256 不符。' }
    } finally { $stream.Dispose() }
}

<#
.SYNOPSIS
逐级枚举目录，包括隐藏项。只进入清单要求且已固定的目录，拒绝多余条目和大小写变化。
.PARAMETER Expected
区分大小写的相对路径表，值为真表示目录。空目录也必须精确匹配。
#>
function Assert-Tree([string]$Root, [Collections.Generic.Dictionary[string,bool]]$Expected) {
    $pending = [Collections.Generic.Stack[string]]::new()
    $pending.Push('')
    $seen = 0
    while ($pending.Count) {
        $prefix = $pending.Pop()
        foreach ($item in [IO.Directory]::EnumerateFileSystemEntries([IO.Path]::Combine($Root, $prefix))) {
            $key = [IO.Path]::Combine($prefix, [IO.Path]::GetFileName($item))
            if (!$Expected.ContainsKey($key)) { throw '发现未列出的目录或文件。' }
            if ($Expected[$key]) {
                $reader.Pin($item)
                $pending.Push($key)
            }
            $seen++
        }
    }
    if ($seen -ne $Expected.Count) { throw '目录中缺少清单要求的条目。' }
}

<#
.SYNOPSIS
读取指定内部编号，核对原始长度与 SHA-256。提供重建目录时，再逐字节核对对应的明文。
.PARAMETER Name
由脚本生成的 index 或 file-NNNN，绝不使用清单指定的 backup 打开文件。
.PARAMETER Relative
已通过路径检查和目录枚举的重建路径。索引没有重建路径。
#>
function Test-Original([Text.Json.JsonElement]$Record, [string]$Name, [string]$Relative) {
    $size = $Record.GetProperty('size').GetInt64()
    $digest = $Record.GetProperty('sha256').GetString()
    Assert-Digest $digest
    if (!$Name.Equals($Record.GetProperty('backup').GetString()) -or $size -lt 0 -or
        ($Name -eq 'index' -and !$size)) { throw "$Name 的名称或长度记录不符。" }
    $stream = $reader.Read([IO.Path]::Combine($sourceRoot, $Name))
    if ($stream.Length -ne $size) { throw "$Name 长度不符。" }
    if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash.ToLowerInvariant() -cne $digest) {
        throw "$Name 的 SHA-256 不符。"
    }
    if ($checkRebuilt -and $Relative) {
        $plain = $reader.Read([IO.Path]::Combine($rebuiltRoot, $Relative))
        if (![CodeNestRecoveryReader]::Equal($stream, $plain)) { throw "$Name 对应的重建文件字节不符。" }
    }
}

$reader = [CodeNestRecoveryReader]::new()
$document = $null
try {
    $sourceRoot = Open-Root $Source
    if ($checkRebuilt) {
        $rebuiltRoot = Open-Root $Rebuilt
        # 包含分隔符再比较，防止将同名前缀的两个同级目录误判为嵌套。
        $order = [StringComparison]::OrdinalIgnoreCase
        if (("$sourceRoot\").StartsWith("$rebuiltRoot\", $order) -or ("$rebuiltRoot\").StartsWith("$sourceRoot\", $order)) {
            throw '导出目录和重建目录必须相互独立。'
        }
    }

    # 沿用恢复读取端的清单、路径和原件预算。先限制清单长度，再交给严格的 UTF-8 JSON 解析器。
    $manifest = $reader.Read([IO.Path]::Combine($sourceRoot, 'manifest.json'))
    if ($manifest.Length -gt 512KB) { throw '清单超过 512 KiB。' }
    $document = [Text.Json.JsonDocument]::Parse($manifest)
    $root = $document.RootElement
    if ($root.GetProperty('version').GetInt32() -ne 2) { throw '只接受含 SHA-256 的 v2 清单，无法核对旧版。' }
    Assert-Fields $root @('version','head','target','commit','index','files','manifestSha256')
    Assert-Digest $root.GetProperty('manifestSha256').GetString()
    $head = $root.GetProperty('head').GetString()
    foreach ($field in 'head','target','commit') {
        $oid = $root.GetProperty($field).GetString()
        if ($oid -cnotmatch '^(?:[0-9a-f]{40}|[0-9a-f]{64})\z' -or $oid.Length -ne $head.Length) {
            throw '清单中的 Git 提交标识格式无效。'
        }
    }
    $target = $root.GetProperty('target').GetString()
    if ($head -ceq $target -or $root.GetProperty('commit').GetString() -cin @($head, $target)) {
        throw '两个父提交与拟写入提交必须各不相同。'
    }

    $index = $root.GetProperty('index')
    Assert-Fields $index @('backup','size','sha256')
    $files = $root.GetProperty('files')
    if ($files.GetArrayLength() -gt 200) { throw '清单超过 200 项。' }
    $remaining = 128MB - $manifest.Length
    $pathBytes = 0
    $originals = [Collections.Generic.List[object]]::new()
    # 所有记录都参与路径冲突检查，只有实存原件参与目录比对。目录名也须保持相同拼写。
    $paths = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::OrdinalIgnoreCase)
    $export = [Collections.Generic.Dictionary[string,bool]]::new([StringComparer]::Ordinal)
    $tree = [Collections.Generic.Dictionary[string,bool]]::new([StringComparer]::Ordinal)
    $export.Add('manifest.json', $false)
    $export.Add('index', $false)
    $tree.Add('manifest.json', $false)
    $tree.Add('files', $true)
    $number = 0
    foreach ($row in $files.EnumerateArray()) {
        $name = 'file-{0:D4}' -f $number++
        $missing = $row.GetProperty('missing').GetBoolean()
        $fields = @('path','missing','backup','size')
        if (!$missing) { $fields += 'sha256' }
        Assert-Fields $row $fields
        $path = $row.GetProperty('path').GetString()
        $length = [Text.Encoding]::UTF8.GetByteCount($path)
        $pathBytes += $length
        if ($length -gt 4096 -or $pathBytes -gt 64KB) { throw '清单路径过长。' }
        $parts = $path.Split('/')
        if ($checkRebuilt -and !$missing -and $parts.Length -gt 64) { throw '重建路径超过 64 级。' }
        $key = 'files'
        for ($i = 0; $i -lt $parts.Length; $i++) {
            Assert-Component $parts[$i]
            $key = [IO.Path]::Combine($key, $parts[$i])
            $directory = $i -lt $parts.Length - 1
            # 目录存原名，叶节点存空串，区分共享目录、大小写冲突和文件占用父目录。
            if ($paths.ContainsKey($key) -and (!$directory -or !$paths[$key].Equals($key))) {
                throw "$name 的路径重复或存在文件与目录冲突。"
            }
            $paths[$key] = if ($directory) { $key } else { '' }
            if (!$missing) { $tree[$key] = $directory }
        }
        if ($missing) {
            if ($row.GetProperty('backup').ValueKind -ne 'Null' -or $row.GetProperty('size').ValueKind -ne 'Null') {
                throw "$name 缺失项必须显式记录 null 名称和长度。"
            }
            continue
        }
        $export.Add($name, $false)
        $originals.Add([pscustomobject]@{ Record = $row; Name = $name; Relative = $key })
    }

    Assert-ManifestDigest $root
    Assert-Tree $sourceRoot $export
    if ($checkRebuilt) {
        if (!$originals.Count) { throw '没有可重建的原件。' }
        Assert-Tree $rebuiltRoot $tree
        $copy = $reader.Read([IO.Path]::Combine($rebuiltRoot, 'manifest.json'))
        if (![CodeNestRecoveryReader]::Equal($manifest, $copy)) { throw '重建清单与导出清单的原始字节不同。' }
    }
    # 先验证每项声明的长度预算，再读取对应文件，避免对异常大文件计算摘要。
    $remaining -= $index.GetProperty('size').GetInt64()
    if ($remaining -lt 0) { throw '副本超过 128 MiB。' }
    Test-Original $index 'index'
    foreach ($original in $originals) {
        $remaining -= $original.Record.GetProperty('size').GetInt64()
        if ($remaining -lt 0) { throw '副本超过 128 MiB。' }
        Test-Original $original.Record $original.Name $original.Relative
    }
    [pscustomobject]@{
        Version = 2
        IndexBytes = $index.GetProperty('size').GetInt64()
        OriginalFiles = $originals.Count
        Missing = $number - $originals.Count
        RebuiltChecked = $checkRebuilt
        ManifestSha256 = '已核对'
    }
} finally {
    if ($null -ne $document) { $document.Dispose() }
    $reader.Dispose()
}
