//! 只比较调用方已核对的两份字节。既不接收真实路径，也不重新读取备份或工作树。

use super::{run, transport, GitDiff, PATCH_OPTIONS, PREVIEW_LIMIT};
use std::{fs::File, io::Write, path::Path};

/// 临时文件可能含敏感内容，错误不能附带路径、原文或 Git 诊断。
const PREPARE_ERROR: &str = "无法准备差异预览，请检查临时目录权限和磁盘空间。";
/// 只有 Git 完整输出差异时才能展示，不能把执行失败误报为两侧相同。
const DIFF_ERROR: &str = "无法生成完整差异，请检查本机 Git 后重试。";

/// 从备份到当前文件生成标准补丁。缺失为 None，存在但为空为 Some(&[])。
/// 输入与输出分别受预览预算约束，任一超限都不向界面发送部分正文。
pub(crate) fn compare(before: Option<&[u8]>, current: Option<&[u8]>) -> Result<GitDiff, String> {
    let sides = [before, current];
    if sides
        .iter()
        .flatten()
        .any(|bytes| bytes.len() > PREVIEW_LIMIT)
    {
        return Ok(GitDiff::large());
    }
    if before == current {
        let message = match before {
            None => "备份和当前位置均无文件。",
            Some([]) => "备份和当前文件均为空文件。",
            Some(_) => "当前文件与备份内容相同。",
        };
        return Ok(GitDiff::new("notice", message));
    }
    // 检查整份输入，包括差异块之外的内容，避免长文件末尾的 NUL 或无效编码被忽略。
    for bytes in sides.into_iter().flatten() {
        if bytes.contains(&0) {
            return Ok(GitDiff::new("binary", "二进制文件，无法显示文本差异。"));
        }
        if std::str::from_utf8(bytes).is_err() {
            return Ok(GitDiff::new(
                "binary",
                "文件不是有效的 UTF-8 文本，无法显示差异。",
            ));
        }
    }

    let mut builder = tempfile::Builder::new();
    builder.prefix("codenest-diff-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // 共享临时目录中，从创建时起就只允许当前用户进入。
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let scratch = builder.tempdir().map_err(|_| PREPARE_ERROR)?;
    let result = diff_in(scratch.path(), before, current);
    // 写入或比较失败也要清理，并让调用方知道是否有临时副本未能删除。
    scratch
        .close()
        .map_err(|_| "临时差异文件未能清理，请检查系统临时目录。")?;
    result
}

/// 只在本次专用的空目录中独占创建文件。Git 在各平台都用 /dev/null 表示缺失侧，
/// 因而新增或删除零字节文件也会产生带文件模式的补丁头。
fn diff_in(dir: &Path, before: Option<&[u8]>, current: Option<&[u8]>) -> Result<GitDiff, String> {
    let mut cmd = transport::isolated(dir);
    // --no-index 仍会发现上级仓库。显式指向临时目录内不存在的 Git 目录，
    // 并关闭系统及个人属性，防止继承过滤器、外部差异驱动或换行转换。
    cmd.env("GIT_DIR", "no-repository")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .args([
            "-c",
            if cfg!(windows) {
                "core.attributesFile=NUL"
            } else {
                "core.attributesFile=/dev/null"
            },
            "diff",
            "--no-index",
        ])
        .args(PATCH_OPTIONS)
        .args(["--text", "--"]);
    for (name, data) in [("before", before), ("current", current)] {
        if let Some(bytes) = data {
            File::create_new(dir.join(name))
                .and_then(|mut file| file.write_all(bytes))
                .map_err(|_| PREPARE_ERROR)?;
            cmd.arg(name);
        } else {
            cmd.arg("/dev/null");
        }
    }

    let output = run(cmd, PREVIEW_LIMIT).map_err(|_| DIFF_ERROR)?;
    // 有界读取在溢出时可能主动终止 Git，须优先判断长度。相同输入已提前返回，
    // 此处仅接受 --no-index 表示“有差异”的退出码 1 和非空的完整补丁。
    if output.stdout.len() > PREVIEW_LIMIT {
        return Ok(GitDiff::large());
    }
    if output.status.code() != Some(1) || !output.stderr.is_empty() || output.stdout.is_empty() {
        return Err(DIFF_ERROR.into());
    }
    let patch = String::from_utf8(output.stdout).map_err(|_| DIFF_ERROR)?;
    Ok(GitDiff::new("patch", patch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// 验证缺失侧对应 Git 的空设备，空文件也保留新增或删除方向。
    #[test]
    fn distinguishes_absence_from_empty_files() {
        let absent = compare(None, None).unwrap();
        let empty = compare(Some(b""), Some(b"")).unwrap();
        assert_eq!((absent.kind, empty.kind), ("notice", "notice"));
        assert_ne!(absent.content, empty.content);
        for bytes in [b"".as_slice(), b"line\n"] {
            let added = compare(None, Some(bytes)).unwrap();
            let deleted = compare(Some(bytes), None).unwrap();
            assert_eq!((added.kind, deleted.kind), ("patch", "patch"));
            assert!(added
                .content
                .starts_with("diff --git a/current b/current\nnew file mode "));
            assert!(deleted
                .content
                .starts_with("diff --git a/before b/before\ndeleted file mode "));
            if !bytes.is_empty() {
                assert!(added.content.contains("--- /dev/null\n+++ b/current\n"));
                assert!(added.content.ends_with("\n+line\n"));
                assert!(deleted.content.contains("--- a/before\n+++ /dev/null\n"));
                assert!(deleted.content.ends_with("\n-line\n"));
            }
        }
    }

    /// 与备份相同不伪造差异。不同内容保留两处修改、CRLF、中文及末尾无换行标记。
    #[test]
    fn preserves_all_hunks_and_original_line_endings() {
        let before = "原文\r\n1\n2\n3\n4\n5\n6\n7\n旧末行".as_bytes();
        let current = "改动\n1\n2\n3\n4\n5\n6\n7\n新末行".as_bytes();
        assert_eq!(compare(Some(before), Some(before)).unwrap().kind, "notice");
        let diff = compare(Some(before), Some(current)).unwrap();
        assert_eq!(diff.kind, "patch");
        assert!(diff.content.starts_with("diff --git a/before b/current\n"));
        assert_eq!(diff.content.matches("\n@@ ").count(), 2);
        assert!(diff.content.contains("\n-原文\r\n+改动\n"));
        assert!(diff.content.ends_with(
            "\n-旧末行\n\\ No newline at end of file\n+新末行\n\\ No newline at end of file\n"
        ));
    }

    /// 即使坏字节出现在末尾或只存在于备份侧，也不能有损转码或回显原文。
    #[test]
    fn rejects_binary_and_invalid_utf8_before_running_git() {
        let mut binary = vec![b'x'; 10_000];
        binary.push(0);
        let nul = compare(None, Some(&binary)).unwrap();
        let invalid = compare(Some(b"secret\xff"), Some(b"safe")).unwrap();
        assert_eq!((nul.kind, invalid.kind), ("binary", "binary"));
        assert!(nul.content.contains("二进制"));
        assert!(invalid.content.contains("UTF-8"));
        assert!(!invalid.content.contains("secret"));
    }

    /// 输入超限和两份合规输入生成的补丁超限均只返回提示，绝不传输截断结果。
    #[test]
    fn bounds_input_and_patch_independently() {
        let oversized = vec![b'x'; PREVIEW_LIMIT + 1];
        let old = vec![b'a'; PREVIEW_LIMIT / 2];
        let new = vec![b'b'; PREVIEW_LIMIT / 2];
        for diff in [
            compare(None, Some(&oversized)).unwrap(),
            compare(Some(&oversized), None).unwrap(),
            compare(Some(&old), Some(&new)).unwrap(),
        ] {
            assert_eq!(diff.kind, "large");
            assert_eq!(diff.content, GitDiff::large().content);
        }
    }

    /// 上级目录中的无效 .git 会使常规仓库发现失败，隔离比较应不受影响。
    /// 同时验证已有同名文件不会被覆盖，失败时不泄露临时路径或文件内容。
    #[test]
    fn ignores_parent_repository_and_refuses_existing_files() {
        let parent = tempfile::tempdir().unwrap();
        fs::write(parent.path().join(".git"), b"invalid gitfile").unwrap();
        let dir = tempfile::tempdir_in(parent.path()).unwrap();
        let diff = diff_in(dir.path(), Some(b"old\n"), Some(b"new\n")).unwrap();
        assert!(diff.content.ends_with("\n-old\n+new\n"));
        assert!(!diff.content.contains(&*dir.path().to_string_lossy()));
        let failed = diff_in(dir.path(), Some(b"secret"), None);
        assert_eq!(failed.unwrap_err(), PREPARE_ERROR);
        assert_eq!(fs::read(dir.path().join("before")).unwrap(), b"old\n");
    }
}
