// 正式版 GUI 不额外弹出控制台窗口。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Windows 应用入口，核心逻辑在库中以支持独立测试。
fn main() {
    fast_project_lib::run()
}
