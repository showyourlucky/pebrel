use super::Term;
use super::grid_content::Scrollback;

#[derive(Default)]
pub(super) struct PtyStartup {
    /// The side-loaded ConPTY host already received its initial DA1 reply on conin.
    pub(super) primed_da1: bool,
    pub(super) scrollback: Option<Scrollback>,
}

impl<T> Term<T> {
    pub(crate) fn suppress_primed_da1(&mut self) {
        self.pty_startup.primed_da1 = true;
    }

    /// ConPTY can erase saved lines before the replacement shell's first prompt.
    pub fn seed_scrollback(&mut self, scrollback: Scrollback) {
        if cfg!(windows) {
            self.pty_startup.scrollback = Some(scrollback);
        } else {
            self.install_scrollback(scrollback);
        }
    }

    pub(super) fn finish_scrollback_startup(&mut self) {
        if let Some(snapshot) = self.pty_startup.scrollback.take() {
            self.install_scrollback(snapshot);
        }
    }

    /// 兜底刷出尚未安装的启动回滚历史：用于不发 `ESC[3J` 且未启用 OSC 133 的 Shell（如 cmd / 普通 Bash）。
    pub fn flush_pending_scrollback(&mut self) -> bool {
        let Some(snapshot) = self.pty_startup.scrollback.take() else {
            return false;
        };
        self.install_scrollback(snapshot);
        true
    }

    /// 当前是否仍有等待 ConPTY 启动清屏/提示符后才安装的恢复历史。
    pub fn has_pending_scrollback(&self) -> bool {
        self.pty_startup.scrollback.is_some()
    }

    /// 当前主屏或回滚区是否已收到可见输出（用于判断慢启动 Shell 是否已开始吐出首帧内容）。
    pub fn has_visible_screen_output(&self) -> bool {
        use super::{Cell, Dimensions as _, Line};
        if self.grid.history_size() > 0 {
            return true;
        }
        let blank = Cell::default();
        (0..self.screen_lines())
            .any(|row_ix| self.grid[Line(row_ix as i32)][..].iter().any(|cell| *cell != blank))
    }
}
