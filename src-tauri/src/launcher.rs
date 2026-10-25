use crate::model::{Project, Tool};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// 仅解析可执行文件，不接受批处理脚本，避免隐式进入 cmd。
pub fn resolve_program(value: &str) -> Option<PathBuf> {
    let path = Path::new(value);
    let executable =
        |p: &Path| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if path.is_absolute() {
        return executable(path).then(|| path.to_path_buf());
    }
    if value.contains(['/', '\\']) {
        return None;
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|dir| {
            let candidate = dir.join(if value.to_lowercase().ends_with(".exe") {
                value.to_string()
            } else {
                format!("{value}.exe")
            });
            executable(&candidate).then_some(candidate)
        })
    })
}

/// 为常用 IDE 和终端提供保守的可编辑模板，只有真实找到 exe 时才启用。
pub fn defaults() -> Vec<Tool> {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let programs = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into());
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let templates = [
        (
            "vscode",
            "VSCode",
            "editor",
            vec![
                format!("{local}\\Programs\\Microsoft VS Code\\Code.exe"),
                format!("{programs}\\Microsoft VS Code\\Code.exe"),
                "Code.exe".into(),
            ],
            vec!["{project_path}"],
        ),
        (
            "cursor",
            "Cursor",
            "editor",
            vec![
                format!("{local}\\Programs\\cursor\\Cursor.exe"),
                "Cursor.exe".into(),
            ],
            vec!["{project_path}"],
        ),
        (
            "pwsh",
            "PowerShell 7",
            "terminal",
            vec![
                format!("{programs}\\PowerShell\\7\\pwsh.exe"),
                "pwsh.exe".into(),
            ],
            vec!["-NoExit"],
        ),
        (
            "powershell",
            "Windows PowerShell",
            "terminal",
            vec![format!(
                "{windows}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
            )],
            vec!["-NoExit"],
        ),
        (
            "wt",
            "Windows Terminal",
            "terminal",
            vec!["wt.exe".into()],
            vec!["-d", "{project_path}"],
        ),
        (
            "explorer",
            "文件资源管理器",
            "other",
            vec![format!("{windows}\\explorer.exe")],
            vec!["{project_path}"],
        ),
    ];
    templates
        .into_iter()
        .map(|(id, name, kind, candidates, args)| {
            let program = candidates
                .iter()
                .find_map(|p| resolve_program(p))
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            Tool {
                id: id.into(),
                name: name.into(),
                kind: kind.into(),
                enabled: !program.is_empty(),
                program,
                args: args.iter().map(|s| s.to_string()).collect(),
                cwd: "{project_path}".into(),
                favorite: id == "vscode" || id == "pwsh",
            }
        })
        .collect()
}

/// 单次遍历模板原文，避免项目名称中的花括号再次被变量替换。
pub fn expand(template: &str, project: &Project) -> String {
    let mut output = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        output.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            output.push_str(&rest[start..]);
            return output;
        };
        let token = &rest[start..=start + end];
        output.push_str(match token {
            "{project_path}" => &project.path,
            "{project_name}" => &project.name,
            "{project_alias}" => {
                if project.alias.is_empty() {
                    &project.name
                } else {
                    &project.alias
                }
            }
            _ => token,
        });
        rest = &rest[start + end + 1..];
    }
    output.push_str(rest);
    output
}

/// 启动已保存工具，参数保持独立；终端在新控制台中运行。
pub fn launch(tool: &Tool, project: &Project) -> Result<(), String> {
    if !tool.enabled {
        return Err("此工具已停用".into());
    }
    if !Path::new(&project.path).is_dir() {
        return Err("项目目录不可用，请先修正路径".into());
    }
    let program =
        resolve_program(&tool.program).ok_or("程序不存在，请在打开方式中修正可执行文件路径")?;
    let cwd = expand(&tool.cwd, project);
    if !Path::new(&cwd).is_absolute() || !Path::new(&cwd).is_dir() {
        return Err("工作目录必须是存在的绝对目录".into());
    }
    let mut command = Command::new(program);
    command
        .args(tool.args.iter().map(|arg| expand(arg, project)))
        .current_dir(cwd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NEW_CONSOLE 供终端使用；GUI 程序不需要额外控制台。
        command.creation_flags(if tool.kind == "terminal" {
            0x00000010
        } else {
            0x08000000
        });
    }
    let mut child = command.spawn().map_err(|e| format!("启动程序失败：{e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
