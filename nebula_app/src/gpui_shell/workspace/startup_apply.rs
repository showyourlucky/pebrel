//! 首窗启动意图的落地：会话回放、定目录标签与显式启动。
//!
//! 单独成文件：`workspace.rs` 已经贴近行数上限，而“首窗该显示什么”本来就和窗口
//! 几何、会话持久化是不同的职责。

use gpui::{Context, Window};

use super::NebulaWorkspace;
use super::windowing::WorkspaceStartup;

impl NebulaWorkspace {
    /// 把首窗启动意图落到工作区（会话回放 / 定目录标签 / 显式启动）。
    ///
    /// 只有首窗恢复全局 session，避免每个新窗口重复回放同一批 PTY；
    /// `--restore-session` 带目录启动在回放后再把该目录补成一个额外标签。
    pub(super) fn apply_workspace_startup(
        &mut self,
        startup: WorkspaceStartup,
        runtime: &nebula_settings::RuntimeSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match startup {
            WorkspaceStartup::RestoreUpdate(session) => {
                if !self.restore_update_session(&session, runtime.resume_ai, window, cx) {
                    self.add_terminal_at(Self::cold_start_cwd(), None, window, cx);
                }
            },
            WorkspaceStartup::RestoreOrDefault => {
                if !runtime.restore_session
                    || !self.try_restore_session(runtime.resume_ai, window, cx)
                {
                    self.add_terminal_at(Self::cold_start_cwd(), None, window, cx);
                }
            },
            WorkspaceStartup::RestoreThen(inner) => {
                // `--restore-session`（右键菜单「在此打开」）：先回放上次会话，再
                // 执行内部意图，把点名的目录 / shell 补成新标签并激活。设置里关掉
                // 会话恢复、没有可恢复的快照或断路器跳闸时，`try_restore_session`
                // 什么都不做，随后照常执行内部意图，结果与不带该参数一致。
                if runtime.restore_session {
                    self.try_restore_session(runtime.resume_ai, window, cx);
                }
                self.apply_workspace_startup(*inner, runtime, window, cx);
            },
            WorkspaceStartup::NewTerminal { cwd } => {
                self.add_terminal_at(cwd.or_else(Self::cold_start_cwd), None, window, cx);
            },
            WorkspaceStartup::LaunchTerminal { cwd, launch, hold } => {
                self.add_terminal_with_hold(launch, cwd, hold, window, cx);
            },
            WorkspaceStartup::Empty => {},
        }
    }
}
