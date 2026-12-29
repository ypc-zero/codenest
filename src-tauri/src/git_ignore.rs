//! 初始化向导的可选忽略规则。预览与落盘共用一份内置数据，调用方只能指定模板标识。

use serde::Deserialize;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

/// 与浏览器预览共用的 UTF-8 模板，在编译时嵌入，运行时无需从项目目录读取配置。
const TEMPLATES: &str = include_str!("../../src/lib/gitIgnoreTemplates.json");
/// 初始化允许使用的完整标识集合。新增模板需要同时更新数据和此白名单。
const TEMPLATE_IDS: [&str; 4] = ["node", "python", "rust", "java"];
/// 唯一可创建的文件名。模板标识和用户输入都不参与路径拼接。
const IGNORE_FILE: &str = ".gitignore";

/// 浏览器展示和后端保存的单份模板，拒绝意外字段以便及时发现两端契约偏差。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Template {
    /// 初始化请求中精确匹配的稳定标识。
    id: String,
    /// 向导选项的展示名称，不参与文件名或内容生成。
    label: String,
    /// 预览的完整文件正文，包括注释、空行和结尾换行。
    content: String,
}

/// 初始化前后共用同一套检查。每个白名单标识都必须有且只有一份有效预览。
fn select(template: Option<&str>) -> Result<Option<Template>, String> {
    let Some(id) = template else {
        return Ok(None);
    };
    if !TEMPLATE_IDS.contains(&id) {
        return Err("不支持的 .gitignore 模板，请重新选择。".into());
    }
    let templates: Vec<Template> = serde_json::from_str(TEMPLATES)
        .map_err(|e| format!("无法读取内置 .gitignore 模板：{e}"))?;
    if templates.len() != TEMPLATE_IDS.len()
        || TEMPLATE_IDS
            .iter()
            .any(|expected| !templates.iter().any(|item| item.id == *expected))
        || templates
            .iter()
            .any(|item| item.label.trim().is_empty() || item.content.trim().is_empty())
    {
        return Err("内置 .gitignore 模板缺失、重复或内容为空。".into());
    }
    Ok(templates.into_iter().find(|item| item.id == id))
}

/// 在执行 Git 初始化之前核对选择。未选择模板时直接通过，空字符串不代表默认选项。
pub fn validate(template: Option<&str>) -> Result<(), String> {
    select(template).map(|_| ())
}

/// 仅供新仓库初始化成功后的受保护回调调用，根目录由调用方核实并保持稳定。
/// 未选择时不访问磁盘。成功时仅写入预览原文，不运行 Git 命令或修改暂存区。
pub fn create(root: &Path, template: Option<&str>) -> Result<(), String> {
    let Some(selected) = select(template)? else {
        return Ok(());
    };
    let metadata = fs::symlink_metadata(root).map_err(|e| format!("无法核对仓库根目录：{e}"))?;
    if !metadata.is_dir() || super::is_link(&metadata) {
        return Err("仓库根目录无效或已变为链接，未创建 .gitignore。".into());
    }

    // 由文件系统一次完成占位和打开，避免检查后被并发创建的文件、目录或悬空链接抢占。
    let path = root.join(IGNORE_FILE);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| {
            // 部分平台对同名目录返回权限错误。只在打开失败后查询元数据，绝不跟随链接。
            if e.kind() == io::ErrorKind::AlreadyExists || fs::symlink_metadata(&path).is_ok() {
                "仓库根目录已有 .gitignore 文件、链接或目录，已保留原内容。".to_owned()
            } else {
                format!("无法新建 .gitignore：{e}")
            }
        })?;
    // 写入或同步失败时不能按路径回删，其他进程有可能已将该路径换成用户文件。
    file.write_all(selected.content.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("写入 .gitignore 失败，文件可能不完整，请检查后再提交：{e}"))
}

#[cfg(test)]
#[path = "git_ignore_tests.rs"]
mod tests;
