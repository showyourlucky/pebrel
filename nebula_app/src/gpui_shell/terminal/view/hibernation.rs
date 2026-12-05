use std::path::PathBuf;
use std::sync::Arc;

use nebula_terminal::Term;
use nebula_terminal::sync::FairMutex;
use nebula_terminal::term::grid_content::Scrollback;

use super::TerminalView;
use crate::gpui_shell::terminal::session::EventProxy;
use crate::platform::shell;
use crate::session::LaunchSession;

const MAX_SLEEP_BYTES: usize = 4 * 1024 * 1024;

pub(in crate::gpui_shell) struct SleepCandidate {
    pub cwd: PathBuf,
    pub launch: LaunchSession,
    shell_pid: u32,
    term: Arc<FairMutex<Term<EventProxy>>>,
    input_epoch: u64,
}

impl SleepCandidate {
    pub fn capture(&self, manual: bool) -> Option<Scrollback> {
        if !self.cwd.is_dir() {
            let msg = format!("休眠标签被拒: 工作目录无效 ({})", self.cwd.display());
            log_capture_rejection(manual, &msg);
            return None;
        }
        if let Err(reason) = ensure_no_child_processes(self.shell_pid) {
            let msg = format!("休眠标签被拒: {reason}");
            log_capture_rejection(manual, &msg);
            return None;
        }
        let history = {
            let term = self.term.lock();
            match term.capture_scrollback(MAX_SLEEP_BYTES) {
                Some(history) => history,
                None => {
                    let msg = format!(
                        "休眠标签被拒: 捕获回滚历史失败 (原因={:?})",
                        term.sleep_block_reason()
                    );
                    log_capture_rejection(manual, &msg);
                    return None;
                },
            }
        };
        if let Err(reason) = ensure_no_child_processes(self.shell_pid) {
            let msg = format!("休眠标签被拒: 捕获期间无法确认进程树状态: {reason}");
            log_capture_rejection(manual, &msg);
            return None;
        }
        Some(history)
    }
}

/// 单次校验复用同一份进程快照生成拒绝原因，不为诊断额外重复查询。
fn ensure_no_child_processes(shell_pid: u32) -> Result<(), String> {
    let processes = crate::process_tree::descendants(shell_pid)
        .map_err(|error| format!("进程树查询失败: {error}"))?;
    if matches!(processes.as_slice(), [root] if root.pid == shell_pid) {
        return Ok(());
    }
    let children = processes
        .into_iter()
        .filter(|process| process.pid != shell_pid)
        .map(|process| format!("{}({})", process.executable, process.pid))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!("检测到子进程残留 [{children}]"))
}

/// 自动重试属于预期流程，只走 debug；手动操作失败保留警告及独立诊断日志。
fn log_capture_rejection(manual: bool, message: &str) {
    if manual {
        log::warn!("{message}");
        crate::logging::debug_log(message);
    } else {
        log::debug!("{message}");
    }
}

impl TerminalView {
    /// 捕获当前主屏与回滚历史用于会话持久化恢复（跳过全屏备用屏）。
    pub(in crate::gpui_shell) fn capture_screen_scrollback(&self) -> Option<Scrollback> {
        let session = self.session.as_ref()?;
        session
            .term
            .lock()
            .capture_screen_scrollback(crate::session::output_snapshot::MAX_PANE_OUTPUT_BYTES)
    }

    pub(in crate::gpui_shell) fn has_been_idle_for(&self, timeout: std::time::Duration) -> bool {
        !self.output_visible && self.sleep_idle_since.elapsed() >= timeout
    }

    pub(in crate::gpui_shell) fn supports_sleep(&self) -> bool {
        self.exec_context.as_ref().is_some_and(|context| context.wsl_distribution().is_none())
            && matches!(self.session_launch, LaunchSession::Shell { .. } | LaunchSession::Default)
            && self.session.as_ref().is_some_and(|session| session.shell_pid != 0)
    }

    pub(super) fn observe_sleep_readiness(&mut self, name: &str, value: &str) {
        if !shell::POWERSHELL_SLEEP_READINESS {
            return;
        }
        if name == crate::completion_context::SHELL_VAR {
            self.power_shell_sleep_epoch = None;
        } else if name == "pebrel_sleep_ready"
            && self.suggest.completion_context.owns_current(value)
        {
            self.power_shell_sleep_epoch = Some(self.prompt_input_epoch);
        }
    }

    pub(in crate::gpui_shell) fn sleep_candidate(&self) -> Option<SleepCandidate> {
        if !self.supports_sleep()
            || self.error.is_some()
            || self.exited.is_some()
            || self.command_running
            || self.running_program.is_some()
            || self.pending_runtime_submit.is_some()
            || self.pending_shell_command.is_some()
            || self.recovery.target.is_some()
            || self.marked_text.is_some()
            || !self.suggest.line_buf.is_empty()
            || !self.port_forwards.is_empty()
        {
            return None;
        }
        let session = self.session.as_ref()?;
        let launch = match &self.session_launch {
            LaunchSession::Shell { .. } => self.session_launch.clone(),
            LaunchSession::Default => {
                let (name, shell) = shell::hibernation_default_shell()?;
                LaunchSession::Shell {
                    name,
                    program: shell.program().to_owned(),
                    args: shell.args().to_vec(),
                }
            },
            _ => return None,
        };
        if let LaunchSession::Shell { program, .. } = &launch
            && shell::requires_sleep_readiness_report(program)
            && self.power_shell_sleep_epoch != Some(self.prompt_input_epoch)
        {
            return None;
        }
        if !session.term.lock().at_unedited_prompt() {
            return None;
        }
        Some(SleepCandidate {
            cwd: self.working_directory()?.into(),
            launch,
            shell_pid: session.shell_pid,
            term: Arc::clone(&session.term),
            input_epoch: self.prompt_input_epoch,
        })
    }

    /// 手动休眠被拒时返回具体拦截原因，便于日志排查。
    pub(in crate::gpui_shell) fn diagnose_sleep_block(&self) -> String {
        if !self.supports_sleep() {
            return "supports_sleep=false".to_owned();
        }
        if self.error.is_some() {
            return "terminal_error".to_owned();
        }
        if self.exited.is_some() {
            return "shell_exited".to_owned();
        }
        if self.command_running {
            return "command_running=true".to_owned();
        }
        if let Some(program) = &self.running_program {
            return format!("running_program={program}");
        }
        if self.pending_runtime_submit.is_some() {
            return "pending_runtime_submit".to_owned();
        }
        if self.pending_shell_command.is_some() {
            return "pending_shell_command".to_owned();
        }
        if self.recovery.target.is_some() {
            return "agent_recovery_pending".to_owned();
        }
        if self.marked_text.is_some() {
            return "ime_marked_text".to_owned();
        }
        if !self.suggest.line_buf.is_empty() {
            return format!("suggest_line_buf_non_empty(len={})", self.suggest.line_buf.len());
        }
        if !self.port_forwards.is_empty() {
            return "port_forwards_active".to_owned();
        }
        let Some(session) = self.session.as_ref() else {
            return "no_session".to_owned();
        };
        let launch = match &self.session_launch {
            LaunchSession::Shell { .. } => self.session_launch.clone(),
            LaunchSession::Default => match shell::hibernation_default_shell() {
                Some((name, shell)) => LaunchSession::Shell {
                    name,
                    program: shell.program().to_owned(),
                    args: shell.args().to_vec(),
                },
                None => return "default_launch_unsupported_on_windows".to_owned(),
            },
            other => return format!("unsupported_launch={other:?}"),
        };
        if let LaunchSession::Shell { program, .. } = &launch
            && shell::requires_sleep_readiness_report(program)
            && self.power_shell_sleep_epoch != Some(self.prompt_input_epoch)
        {
            return format!(
                "powershell_sleep_not_ready(reported={:?}, current_epoch={})",
                self.power_shell_sleep_epoch, self.prompt_input_epoch
            );
        }
        if let Some(reason) = session.term.lock().sleep_block_reason() {
            return format!("term_prompt_not_ready({reason})");
        }
        if self.working_directory().is_none() {
            return "working_directory_unknown".to_owned();
        }
        "unknown".to_owned()
    }

    pub(in crate::gpui_shell) fn matches_sleep_candidate(
        &self,
        candidate: &SleepCandidate,
    ) -> bool {
        self.prompt_input_epoch == candidate.input_epoch
            && self.sleep_candidate().is_some_and(|current| {
                current.cwd == candidate.cwd
                    && current.launch == candidate.launch
                    && current.shell_pid == candidate.shell_pid
                    && Arc::ptr_eq(&current.term, &candidate.term)
            })
    }
}
