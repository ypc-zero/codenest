//! 单文件写回前备份。冲突与丢弃分开存放，固定目录名仅由后端决定。
//! 只在新目录中写入固定名称。旧目录、失败残留及返回值释放后的副本均保留原样。

use super::{
    clone_stage::{create_directory, handle_identity, Parent},
    merge_backup::{exact_entries, identity, validate_paths},
    recovery_export, validate_oid, PREVIEW_LIMIT,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
};

/// 顺序同时约定创建和持有句柄的次序。最后写入清单，避免把部分副本当成完整备份。
const NAMES: [&str; 3] = ["original", "result", "manifest.json"];
/// 不向界面透传路径、冲突内容或底层克隆和恢复模块的错误。
const INVALID: &str = "无法核对文件备份的路径、标识或文本，请刷新并重新核对。";
/// 包括独占创建、同步、重读及并发保护失败。调用方必须停止写回并保留现场。
const UNSAFE: &str = "无法安全保存或核对文件备份，请保留现场并检查当前工作树的 Git 管理目录。";

/// 持有此值期间才可使用原文执行写回或恢复。释放时只关闭句柄，不删除备份。
pub(super) struct Backup {
    /// 含冲突标记的工作区原始字节，保留 BOM、混合换行和末尾空行。
    pub(super) original: Vec<u8>,
    /// 三个文件均只共享读取，阻止写入、删除及改名，直至操作完成。
    _files: [File; 3],
    /// 固定备份目录本身，防止将整组已验证文件换走。
    _directory: File,
    /// 逐级固定本机 Git 管理目录及其祖先，避免上级路径被替换。
    _parent: Parent,
}

/// 仅由已核对的参数及原始字节生成。读取时重建并逐字节比较，磁盘清单不能指定读取路径。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Manifest<'a> {
    /// 目录名中的完整键，防止把其他目录的整套副本改名后复用。
    key: &'a str,
    /// 上层绑定冲突现场的摘要，由调用方独立提供。
    context: &'a str,
    /// 仓库内的原始 Git 相对路径，仅作为数据保存。
    path: &'a str,
    /// 含标记原文的字节数，零表示空文件。
    original_len: usize,
    /// 对未转换换行和编码的原文计算的小写 SHA-256。
    original_sha256: String,
    /// 试选拼接结果的字节数，也允许为零。
    result_len: usize,
    /// 对将要写回的全部结果字节计算的小写 SHA-256。
    result_sha256: String,
}

/// 生成唯一的紧凑 JSON 表示，额外字段、重复键或尾部追加都会使重读失败。
fn manifest(
    key: &str,
    context: &str,
    path: &str,
    before: &[u8],
    after: &[u8],
) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&Manifest {
        key,
        context,
        path,
        original_len: before.len(),
        original_sha256: format!("{:x}", Sha256::digest(before)),
        result_len: after.len(),
        result_sha256: format!("{:x}", Sha256::digest(after)),
    })
    .map_err(|_| INVALID.into())
}

/// 只接受 64 位小写十六进制，排除普通 Git SHA-1 标识、路径片段及大小写别名。
fn valid_id(value: &str) -> bool {
    value.len() == 64 && validate_oid(value).is_ok()
}

/// 纯路径计算，不探测磁盘、不创建目录。目录必须由上层从当前工作树解析。
pub(super) fn location(dir: &Path, key: &str) -> Result<PathBuf, String> {
    Kind::Conflict.location(dir, key)
}

/// 两类写入共享路径及原件保护，旧版冲突备份沿用原位置和原清单格式。
#[derive(Clone, Copy)]
pub(super) enum Kind {
    /// 普通合并中写回冲突试选结果。
    Conflict,
    /// 仅撤回工作树中已确认的未暂存文本。
    Discard,
}

impl Kind {
    /// 每份备份位于当前工作树的专属管理目录，不允许客户端提供父目录或前缀。
    pub(super) fn location(self, dir: &Path, key: &str) -> Result<PathBuf, String> {
        if !valid_id(key) {
            return Err(INVALID.into());
        }
        let name = match self {
            Self::Conflict => "conflict",
            Self::Discard => "discard",
        };
        Ok(dir.join(format!("codenest-{name}-{key}")))
    }
}

/// 与冲突试选一致，按字节限制每份文本。空文件有效，拒绝二进制及无效 UTF-8。
fn valid_text(bytes: &[u8]) -> bool {
    bytes.len() <= PREVIEW_LIMIT && !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}

/// 新建句柄有写入或删除权限，必须先释放再以只共享读取的模式打开。
/// 逐项核对切换前后的完整卷和文件标识，随后仍须通过受保护的句柄复核内容。
fn protect(path: &Path, directory: bool, created: Option<File>) -> Result<File, String> {
    let expected = created.as_ref().map(handle_identity).transpose()?;
    drop(created);
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    }
    let file = options.open(path).map_err(|_| UNSAFE)?;
    identity(&file, directory)?;
    if let Some(id) = expected {
        if handle_identity(&file)? != id {
            return Err(UNSAFE.into());
        }
    }
    Ok(file)
}

/// 只在本次独占创建的目录内新建文件。切换至只读保护后按名称重开核对，禁止尾部追加。
fn checked_file(path: &Path, expected: &[u8], create: bool) -> Result<File, String> {
    let writer = create
        .then(|| recovery_export::save(path, expected))
        .transpose()?;
    let file = protect(path, false, writer)?;
    recovery_export::verify(path, expected, identity(&file, false)?)?;
    Ok(file)
}

/// 统一创建、复用与只读加载的终检。先固定目录，按顺序保护原文、结果与清单。
/// 结果和清单按预期字节核验，不按磁盘声称的大小分配内存。
fn checked(
    kind: Kind,
    dir: &Path,
    key: &str,
    context: &str,
    path: &str,
    before: Option<&[u8]>,
    after: &[u8],
) -> Result<Backup, String> {
    // 仅还原 canonicalize 产生的本机盘符形式。网络和设备路径仍由 Parent 拒绝。
    #[cfg(windows)]
    let dir = match dir.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(disk) if disk.as_bytes().get(1) == Some(&b':') => Path::new(disk),
        _ => dir,
    };
    let root = kind.location(dir, key)?;
    let parent = Parent::open(dir)?;
    // 仅在保存且目录确实缺失时尝试独占创建。竞争失败直接退出，绝不向旧目录补写。
    let created = match fs::symlink_metadata(&root) {
        Err(error) if before.is_some() && error.kind() == io::ErrorKind::NotFound => {
            Some(create_directory(&parent.directory, &root).map_err(|_| UNSAFE)?)
        }
        Ok(_) => None,
        Err(_) => return Err(UNSAFE.into()),
    };
    let create = created.is_some();
    let directory = protect(&root, true, created)?;
    if root.canonicalize().map_err(|_| UNSAFE)?.file_name() != root.file_name() {
        return Err(UNSAFE.into());
    }
    if create {
        exact_entries(&root, std::iter::empty())?;
    } else {
        exact_entries(&root, NAMES.into_iter())?;
    }
    let [source, result, manifest_path] = NAMES.map(|name| root.join(name));
    let (source_file, original) = match before {
        Some(bytes) => (checked_file(&source, bytes, create)?, bytes.to_vec()),
        None => {
            // 恢复时调用方没有原文。从受保护的文件本身最多读取上限加一字节，避免截断误判。
            let file = protect(&source, false, None)?;
            let mut bytes = Vec::new();
            (&file)
                .take(PREVIEW_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| UNSAFE)?;
            if !valid_text(&bytes) {
                return Err(UNSAFE.into());
            }
            (file, bytes)
        }
    };
    let result_file = checked_file(&result, after, create)?;
    let json = manifest(key, context, path, &original, after)?;
    let manifest_file = checked_file(&manifest_path, &json, create)?;
    exact_entries(&root, NAMES.into_iter())?;
    Ok(Backup {
        original,
        _files: [source_file, result_file, manifest_file],
        _directory: directory,
        _parent: parent,
    })
}

/// 在任何磁盘访问前验证输入。仅 Windows 提供此处需要的共享模式，其他平台拒绝操作。
fn validate(key: &str, context: &str, path: &str, after: &[u8]) -> Result<(), String> {
    if !cfg!(windows) || !valid_id(key) || !valid_id(context) || !valid_text(after) {
        return Err(INVALID.into());
    }
    validate_paths(vec![path]).map_err(|_| INVALID.into())
}

/// 写回前同步保存原文、结果及清单。已有目录必须与本次参数和两份字节完全一致。
pub(super) fn save(
    dir: &Path,
    key: &str,
    context: &str,
    path: &str,
    before: &[u8],
    after: &[u8],
) -> Result<Backup, String> {
    Kind::Conflict.protect(dir, key, context, path, Some(before), after)
}

/// 按调用方提供的现场、路径和结果只读核验旧备份，绝不创建目录或根据清单打开文件。
pub(super) fn load(
    dir: &Path,
    key: &str,
    context: &str,
    path: &str,
    after: &[u8],
) -> Result<Backup, String> {
    Kind::Conflict.protect(dir, key, context, path, None, after)
}

impl Kind {
    /// 仅提供原件时允许独占创建；还原时必须已存在，且磁盘原文、结果和清单均通过校验。
    pub(super) fn protect(
        self,
        dir: &Path,
        key: &str,
        context: &str,
        path: &str,
        before: Option<&[u8]>,
        after: &[u8],
    ) -> Result<Backup, String> {
        validate(key, context, path, after)?;
        if before.is_some_and(|bytes| !valid_text(bytes)) {
            return Err(INVALID.into());
        }
        checked(self, dir, key, context, path, before, after).map_err(|_| UNSAFE.into())
    }
}

/// 全部样本均在独立临时目录模拟工作树专属 Git 目录，不读写真实仓库。
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use tempfile::{tempdir, TempDir};

    /// 模拟调用方计算的目录键，与现场摘要使用不同的值。
    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    /// 模拟绑定索引及合并现场的完整摘要。
    const CONTEXT: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    /// 用中文和多级路径验证原路径只存在于清单。
    const PATH: &str = "示例/选择.txt";
    /// 含 BOM 和混合行尾的冲突原件，结束标记后没有换行。
    const BEFORE: &[u8] = b"\xef\xbb\xbf<<<<<<< HEAD\r\nA\r\n=======\nB\n>>>>>>> other";
    /// 选择当前侧的结果，保留原始 BOM 和 CRLF。
    const AFTER: &[u8] = b"\xef\xbb\xbfA\r\n";

    /// 用同一组参数创建或复用备份。
    fn write_sample(dir: &Path) -> Result<Backup, String> {
        save(dir, KEY, CONTEXT, PATH, BEFORE, AFTER)
    }

    /// 模拟重启后只掌握现场、路径与试选结果的加载请求。
    fn read_sample(dir: &Path) -> Result<Backup, String> {
        load(dir, KEY, CONTEXT, PATH, AFTER)
    }

    /// 返回已释放保护句柄的完整备份，便于模拟两次操作之间的外部修改。
    fn sample() -> (TempDir, PathBuf) {
        let dir = tempdir().unwrap();
        let root = location(dir.path(), KEY).unwrap();
        assert!(!root.exists());
        assert!(read_sample(dir.path()).is_err());
        assert!(!root.exists());
        assert_eq!(write_sample(dir.path()).unwrap().original, BEFORE);
        (dir, root)
    }

    /// 核实固定布局、精确原件、两份摘要和可重复使用性，包括多个只读持有者并存。
    #[test]
    fn exact_round_trip_and_reuse() {
        let (dir, root) = sample();
        assert_eq!(root, dir.path().join(format!("codenest-conflict-{KEY}")));
        assert_eq!(fs::read(root.join("original")).unwrap(), BEFORE);
        assert_eq!(fs::read(root.join("result")).unwrap(), AFTER);
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(json["context"], CONTEXT);
        assert_eq!(json["path"], PATH);
        assert_eq!(json["originalLen"], BEFORE.len());
        assert_eq!(json["resultLen"], AFTER.len());
        assert_eq!(
            json["originalSha256"],
            format!("{:x}", Sha256::digest(BEFORE))
        );
        assert_eq!(json["resultSha256"], format!("{:x}", Sha256::digest(AFTER)));
        let loaded = read_sample(dir.path()).unwrap();
        let reused = write_sample(&dir.path().canonicalize().unwrap()).unwrap();
        assert_eq!(loaded.original, BEFORE);
        assert_eq!(reused.original, BEFORE);
    }

    /// 持有返回值时同时拒绝改写、改名、删除和整个目录替换，释放后不留进程内锁。
    #[test]
    fn guards_last_until_drop() {
        let dir = tempdir().unwrap();
        let root = location(dir.path(), KEY).unwrap();
        for action in [write_sample, read_sample] {
            let guard = action(dir.path()).unwrap();
            for name in NAMES {
                let file = root.join(name);
                assert!(OpenOptions::new().write(true).open(&file).is_err());
                assert!(fs::rename(&file, root.join("moved")).is_err());
                assert!(fs::remove_file(&file).is_err());
            }
            assert!(fs::rename(&root, dir.path().join("moved")).is_err());
            drop(guard);
            for name in NAMES {
                let writer = OpenOptions::new()
                    .write(true)
                    .open(root.join(name))
                    .unwrap();
                assert!(read_sample(dir.path()).is_err());
                drop(writer);
            }
        }
        fs::rename(&root, dir.path().join("moved")).unwrap();
    }

    /// 相同键不能复用到其他现场、路径、原文或结果，拒绝后旧备份仍可加载。
    #[test]
    fn mismatches_preserve_existing_backup() {
        let (dir, _) = sample();
        let base = dir.path();
        assert!(load(base, KEY, KEY, PATH, AFTER).is_err());
        assert!(load(base, KEY, CONTEXT, "other", AFTER).is_err());
        assert!(load(base, KEY, CONTEXT, PATH, BEFORE).is_err());
        assert!(save(base, KEY, CONTEXT, PATH, AFTER, AFTER).is_err());
        assert!(save(base, KEY, CONTEXT, PATH, BEFORE, BEFORE).is_err());
        assert_eq!(read_sample(base).unwrap().original, BEFORE);
    }

    /// 逐一篡改、移除和硬链接三个文件。拒绝后不得修复内容、补齐文件或删除硬链接。
    #[test]
    fn damaged_or_shared_files_are_never_repaired() {
        for name in NAMES {
            let (dir, root) = sample();
            let file = root.join(name);
            let mut changed = fs::read(&file).unwrap();
            let old = changed.clone();
            changed[old.len() / 2] ^= 1;
            fs::write(&file, &changed).unwrap();
            assert!(read_sample(dir.path()).is_err());
            assert!(write_sample(dir.path()).is_err());
            assert_eq!(fs::read(&file).unwrap(), changed);
            fs::remove_file(&file).unwrap();
            assert!(write_sample(dir.path()).is_err());
            assert!(!file.exists());
            fs::write(&file, &old).unwrap();
            let alias = dir.path().join("alias");
            fs::hard_link(&file, &alias).unwrap();
            assert!(read_sample(dir.path()).is_err());
            assert!(write_sample(dir.path()).is_err());
            assert_eq!(fs::read(alias).unwrap(), old);
        }
    }

    /// 即使磁盘清单与原文的摘要完全匹配，也不能放宽对恢复原件的文本和长度限制。
    #[test]
    fn load_checks_original_independently_of_manifest() {
        let (dir, root) = sample();
        let oversized = vec![b'a'; 256 * 1024 + 1];
        for bytes in [b"\0".as_slice(), b"\xff", &oversized] {
            fs::write(root.join("original"), bytes).unwrap();
            let json = manifest(KEY, CONTEXT, PATH, bytes, AFTER).unwrap();
            fs::write(root.join("manifest.json"), json).unwrap();
            assert!(read_sample(dir.path()).is_err());
        }
    }

    /// 额外目录、大小写别名和 JSON 尾随空格虽不改变预期正文，仍不属于原样备份。
    #[test]
    fn only_exact_names_and_manifest_are_accepted() {
        let (dir, root) = sample();
        let extra = root.join("other");
        fs::create_dir(&extra).unwrap();
        assert!(read_sample(dir.path()).is_err());
        assert!(write_sample(dir.path()).is_err());
        fs::remove_dir(extra).unwrap();
        fs::rename(root.join("result"), root.join("RESULT")).unwrap();
        assert!(read_sample(dir.path()).is_err());
        fs::rename(root.join("RESULT"), root.join("result")).unwrap();
        let file = root.join("manifest.json");
        let mut json = fs::read(&file).unwrap();
        json.push(b' ');
        fs::write(&file, &json).unwrap();
        assert!(read_sample(dir.path()).is_err());
        assert!(write_sample(dir.path()).is_err());
        assert_eq!(fs::read(file).unwrap(), json);
    }

    /// 通过目录联接指向一套字节完全一致的备份，或将联接作为管理目录，均须失败。
    #[test]
    fn junctions_are_rejected() {
        use std::{os::windows::process::CommandExt, process::Command};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let (dir, root) = sample();
        let name = root.file_name().unwrap().to_str().unwrap();
        fs::rename(&root, dir.path().join("target")).unwrap();
        assert!(Command::new("cmd.exe")
            .current_dir(dir.path())
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/d", "/c", "mklink", "/J", name, "target"])
            .output()
            .unwrap()
            .status
            .success());
        assert!(write_sample(dir.path()).is_err());
        assert!(read_sample(dir.path()).is_err());
        assert!(write_sample(&root).is_err());
        assert!(!location(&dir.path().join("target"), KEY).unwrap().exists());
    }

    /// 非法输入不得留下目录。边界按每份字节单独计量，允许原文或结果恰好为空。
    #[test]
    fn input_validation_and_text_limits() {
        let dir = tempdir().unwrap();
        let base = dir.path();
        for id in [
            "",
            &KEY[..40],
            &KEY.to_uppercase(),
            &"g".repeat(64),
            "../bad",
        ] {
            assert!(location(base, id).is_err());
            assert!(save(base, KEY, id, PATH, BEFORE, AFTER).is_err());
        }
        for path in ["", "../a", ".git/index", "a:b", "NUL", "a//b"] {
            assert!(save(base, KEY, CONTEXT, path, BEFORE, AFTER).is_err());
        }
        let oversized = vec![b'a'; 256 * 1024 + 1];
        for bytes in [b"\0".as_slice(), b"\xff", &oversized] {
            assert!(save(base, KEY, CONTEXT, PATH, bytes, AFTER).is_err());
            assert!(save(base, KEY, CONTEXT, PATH, BEFORE, bytes).is_err());
        }
        assert_eq!(fs::read_dir(base).unwrap().count(), 0);
        let limit = &oversized[1..];
        for (key, before, after) in [(KEY, limit, &[][..]), (CONTEXT, &[][..], limit)] {
            save(base, key, CONTEXT, PATH, before, after).unwrap();
            assert_eq!(
                load(base, key, CONTEXT, PATH, after).unwrap().original,
                before
            );
        }
    }
}
