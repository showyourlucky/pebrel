use std::mem::size_of;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
use unicode_width::UnicodeWidthChar as _;

use super::cell::Flags;
use super::{Cell, Column, Dimensions, Line, Term, TermMode};
use crate::grid::GridCell as _;

/// A compact, in-memory copy of terminal output for a replacement PTY.
/// Each row stores just the prefix through its last non-default cell.
#[derive(Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Scrollback {
    columns: usize,
    rows: Vec<Vec<Cell>>,
    truncated: bool,
}

impl Scrollback {
    pub fn was_truncated(&self) -> bool {
        self.truncated
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 在恢复的历史回滚区末尾追加一条暗色分隔提示行（自动处理中文宽字符并防止重复叠加）。
    pub fn append_notice_line(&mut self, text: &str) {
        if self.rows.is_empty() || self.columns == 0 || text.trim().is_empty() {
            return;
        }
        let mut cells = Vec::new();
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            let width = ch.width().unwrap_or(0);
            if width == 0 {
                continue;
            }
            if cells.len() + width > self.columns {
                break;
            }
            let mut cell = Cell { c: ch, ..Cell::default() };
            cell.flags.insert(Flags::DIM);
            if width == 2 {
                cell.flags.insert(Flags::WIDE_CHAR);
                cells.push(cell);
                let mut spacer = Cell::default();
                spacer.flags.insert(Flags::DIM | Flags::WIDE_CHAR_SPACER);
                cells.push(spacer);
            } else {
                cells.push(cell);
            }
        }
        if cells.is_empty() {
            return;
        }
        // 连续重启但未输出新内容时，末尾可能已是同一条提示行，避免重复叠加。
        if self.rows.last().is_some_and(|last| *last == cells) {
            return;
        }
        self.rows.push(cells);
    }
}

impl<T> Term<T> {
    /// The start of the live prompt is the last row excluded from the snapshot.
    /// 空提示符边界的唯一实现：`Ok` 是快照结束行，`Err` 是拒绝这条边界的稳定标识。
    ///
    /// 快照裁剪（`scrollback_cutoff`）和休眠诊断（`sleep_block_reason`）都只走这里，
    /// 避免同一套判定被抄成两份、日后改一处漏一处导致日志与实际结果互相矛盾。
    fn prompt_cutoff(&self) -> Result<i32, &'static str> {
        if self.reading.prompt_edited {
            return Err("prompt_edited");
        }
        let Some(prompt) = self.nebula_prompt_input_point() else {
            return Err(if !self.reading.prompt_active {
                "prompt_inactive"
            } else {
                "missing_osc_133_b"
            });
        };
        if self.mode.intersects(TermMode::ALT_SCREEN | TermMode::VI) {
            return Err("alt_screen_or_vi");
        }
        let input_cursor = &self.grid.cursor;
        let insertion_column = if input_cursor.input_needs_wrap {
            self.columns()
        } else {
            input_cursor.point.column.0
        };
        if input_cursor.point.line != prompt.line || insertion_column != prompt.column.0 {
            return Err("cursor_not_at_prompt_start");
        }
        // Moving the cursor back to the start of an unsubmitted buffer does not
        // make it empty. Refuse any visible input to the right of the boundary.
        if self.grid[prompt.line][Column(prompt.column.0.min(self.columns()))..]
            .iter()
            .any(|cell| cell.c != ' ' || cell.zerowidth().is_some())
        {
            return Err("trailing_visible_cells");
        }
        let Some(last_prompt) = self.reading.prompt_marks.back().copied() else {
            return Err("missing_osc_133_a");
        };
        let top = self.grid.topmost_line().0;
        let before_prompt = i32::try_from(
            last_prompt as i64 - self.grid.scrolled_out() as i64 - self.grid.history_size() as i64,
        )
        .map_err(|_| "prompt_line_overflow")?;
        if before_prompt > prompt.line.0 || before_prompt < top {
            return Err("prompt_mark_out_of_range");
        }
        Ok(before_prompt)
    }

    /// The start of the live prompt is the last row excluded from the snapshot.
    fn scrollback_cutoff(&self) -> Option<i32> {
        self.prompt_cutoff().ok()
    }

    pub fn at_unedited_prompt(&self) -> bool {
        self.scrollback_cutoff().is_some()
    }

    /// 诊断当前终端为何未通过“空提示符”休眠检查，供手动休眠失败时输出日志定位。
    pub fn sleep_block_reason(&self) -> Option<&'static str> {
        self.prompt_cutoff().err()
    }

    /// Capture the most recent output, excluding the live prompt and transient
    /// image/reader data. Exceeding the budget omits older rows.
    pub fn capture_scrollback(&self, max_bytes: usize) -> Option<Scrollback> {
        let before_prompt = self.scrollback_cutoff()?;
        Some(self.capture_rows(self.grid.topmost_line().0, before_prompt, max_bytes))
    }

    /// 捕获当前主屏（裁剪底部空白行）与回滚历史，不依赖 OSC 133 提示符标记。
    ///
    /// - 备用屏（如 vim / htop）直接跳过，避免把全屏 TUI 界面存成历史输出；
    /// - 若刚冷启动恢复且历史仍暂存在 `pty_startup.scrollback` 中尚未落盘进网格，
    ///   直接复用该暂存快照，防止首次自动保存把历史误判为空并清掉磁盘快照。
    pub fn capture_screen_scrollback(&self, max_bytes: usize) -> Option<Scrollback> {
        if self.mode.contains(TermMode::ALT_SCREEN) || self.columns() == 0 {
            return None;
        }
        // Windows 冷启动后，恢复的历史在收到 ESC[3J / OSC 133 或 800ms 兜底刷出前暂存于
        // `pty_startup.scrollback`。若此时新 Shell 已打印横幅/提示符，仍须优先保留暂存的旧历史，
        // 避免提前保存或关窗时用这几行新提示符覆盖整份旧历史。
        if let Some(pending) =
            self.pty_startup.scrollback.as_ref().filter(|pending| !pending.is_empty())
        {
            return Some(pending.clone());
        }
        let blank = Cell::default();
        let last_non_empty = (0..self.screen_lines())
            .rev()
            .find(|&row_ix| self.grid[Line(row_ix as i32)][..].iter().any(|cell| *cell != blank));
        let end_exclusive = match last_non_empty {
            Some(row_ix) => (row_ix + 1) as i32,
            None if self.grid.history_size() > 0 => 0,
            None => return None,
        };
        let snapshot = self.capture_rows(self.grid.topmost_line().0, end_exclusive, max_bytes);
        (!snapshot.is_empty()).then_some(snapshot)
    }

    fn capture_rows(&self, top: i32, end_exclusive: i32, max_bytes: usize) -> Scrollback {
        let mut rows = Vec::new();
        let mut used = 0usize;
        let mut truncated = false;
        let blank = Cell::default();
        for line in (top..end_exclusive).rev() {
            let row = &self.grid[Line(line)][..];
            let length = row.iter().rposition(|cell| *cell != blank).map_or(0, |i| i + 1);
            let mut bytes = size_of::<Vec<Cell>>() + length * size_of::<Cell>();
            for cell in &row[..length] {
                bytes = bytes.saturating_add(
                    cell.zerowidth().map_or(0, |chars| size_of::<char>() * chars.len()),
                );
                if let Some(link) = cell.hyperlink() {
                    bytes = bytes.saturating_add(link.id().len() + link.uri().len());
                }
            }
            if bytes > max_bytes.saturating_sub(used) {
                truncated = true;
                break;
            }
            used += bytes;
            let mut cells = row[..length].to_vec();
            for cell in &mut cells {
                cell.discard();
            }
            rows.push(cells);
        }
        rows.reverse();
        Scrollback { columns: self.columns(), rows, truncated }
    }

    pub(in crate::term) fn install_scrollback(&mut self, scrollback: Scrollback) {
        self.grid.seed_scrollback(scrollback.columns, scrollback.rows);
        self.mark_fully_damaged();
    }
}

#[cfg(test)]
mod tests {
    use crate::event::VoidListener;
    use crate::index::Point;
    use crate::term::{Config, test::TermSize};
    use crate::vte::ansi::{Processor, StdSyncHandler};

    use super::*;

    #[test]
    fn snapshot_preserves_output_and_leaves_a_fresh_pty_screen() {
        let mut source = Term::new(Config::default(), &TermSize::new(28, 4), VoidListener);
        let mut parser = Processor::<StdSyncHandler>::default();
        parser.advance(&mut source, "an older line\r\n\x1b[31m中文 🙂\x1b[0m\r\n".as_bytes());
        source.nebula_add_prompt_mark();
        parser.advance(&mut source, b"shell> ");
        source.nebula_mark_prompt_input();
        let snapshot = source.capture_scrollback(1024 * 1024).unwrap();
        let mut resumed = Term::new(Config::default(), &TermSize::new(28, 5), VoidListener);
        resumed.seed_scrollback(snapshot);
        resumed.nebula_add_prompt_mark();
        parser.advance(&mut resumed, b"new shell> ");

        assert_eq!(resumed.history_size(), 2);
        assert_eq!(resumed.grid.cursor.point, Point::new(Line(0), Column(11)));
        let history = resumed
            .bounds_to_string(Point::new(Line(-2), Column(0)), Point::new(Line(-1), Column(27)));
        assert_eq!(history, "an older line\n中文 🙂");
        assert_ne!(resumed.grid[Line(-1)][Column(0)].fg, Cell::default().fg);
    }

    /// 休眠诊断必须和真实裁剪同步：`sleep_block_reason` 说没问题才能捕获快照，
    /// 说有问题时原因要落到具体分支上——两份实现漂移时这条断言会先炸。
    #[test]
    fn sleep_block_reason_agrees_with_the_cutoff_it_reports_on() {
        let mut term = Term::new(Config::default(), &TermSize::new(20, 4), VoidListener);
        let mut parser = Processor::<StdSyncHandler>::default();
        parser.advance(&mut term, b"older line\r\n");
        term.nebula_add_prompt_mark();
        parser.advance(&mut term, b"$ ");

        // 还没收到 OSC 133;B：诊断给出可读原因，快照能力同步关闭。
        assert_eq!(term.sleep_block_reason(), Some("missing_osc_133_b"));
        assert!(!term.at_unedited_prompt());

        term.nebula_mark_prompt_input();
        assert_eq!(term.sleep_block_reason(), None);
        assert!(term.at_unedited_prompt());
        assert!(term.capture_scrollback(1024).is_some());

        // 提示符后面出现了可见输入：两者必须一起拒绝。
        parser.advance(&mut term, b"x");
        assert_eq!(term.sleep_block_reason(), Some("cursor_not_at_prompt_start"));
        assert!(!term.at_unedited_prompt());
        assert!(term.capture_scrollback(1024).is_none());
    }

    fn two_saved_lines() -> Scrollback {
        let mut source = Term::new(Config::default(), &TermSize::new(12, 3), VoidListener);
        let mut parser = Processor::<StdSyncHandler>::default();
        parser.advance(&mut source, b"old first\r\nold second\r\n");
        source.nebula_add_prompt_mark();
        source.nebula_mark_prompt_input();
        source.capture_scrollback(2048).unwrap()
    }

    #[test]
    fn conpty_startup_erase_restores_rows_once() {
        for split in 0..=8 {
            let mut term = Term::new(Config::default(), &TermSize::new(12, 3), VoidListener);
            term.pty_startup.scrollback = Some(two_saved_lines());
            let mut parser = Processor::<StdSyncHandler>::default();
            parser.advance(&mut term, b"\x1b[?1049h\x1b[3J\x1b[?1049l");
            let clears = b"\x1b[2J\x1b[3J";
            parser.advance(&mut term, &clears[..split]);
            parser.advance(&mut term, &clears[split..]);
            term.nebula_add_prompt_mark();
            assert_eq!(term.history_size(), 2);
            assert_eq!(
                term.bounds_to_string(
                    Point::new(Line(-2), Column(0)),
                    Point::new(Line(-1), Column(11))
                ),
                "old first\nold second"
            );
            parser.advance(&mut term, b"\x1b[3J");
            assert_eq!(term.history_size(), 0);
        }
    }

    #[test]
    fn first_prompt_prepends_only_rows_that_fit_before_startup_output() {
        let config = Config { scrolling_history: 2, ..Default::default() };
        let mut term = Term::new(config, &TermSize::new(12, 2), VoidListener);
        term.pty_startup.scrollback = Some(two_saved_lines());
        let mut parser = Processor::<StdSyncHandler>::default();
        parser.advance(&mut term, b"banner one\r\nbanner two\r\n");
        assert_eq!(term.history_size(), 1);
        term.nebula_add_prompt_mark();
        assert_eq!(term.history_size(), 2);
        assert_eq!(
            term.bounds_to_string(Point::new(Line(-2), Column(0)), Point::new(Line(0), Column(11))),
            "old second\nbanner one\nbanner two"
        );
        assert_eq!(term.grid.cursor.point, Point::new(Line(1), Column(0)));
        parser.advance(&mut term, b"\x1b[3J");
        assert_eq!(term.history_size(), 0);
    }

    #[test]
    fn empty_budget_and_unsubmitted_input_do_not_copy_terminal_state() {
        let mut source = Term::new(Config::default(), &TermSize::new(28, 4), VoidListener);
        let mut parser = Processor::<StdSyncHandler>::default();
        parser.advance(&mut source, b"visible history\r\n");
        source.nebula_add_prompt_mark();
        parser.advance(&mut source, b"shell> ");
        source.nebula_mark_prompt_input();
        source.note_prompt_input(false);
        // Windows line editors can keep an edited buffer while drawing a new prompt.
        source.nebula_add_prompt_mark();
        source.nebula_mark_prompt_input();
        assert!(source.capture_scrollback(1024 * 1024).is_none());
        source.note_prompt_input(true);
        let snapshot = source.capture_scrollback(0).unwrap();
        assert!(snapshot.rows.is_empty());
        assert!(snapshot.was_truncated());
        parser.advance(&mut source, b"draft\x1b[5D");
        assert!(source.capture_scrollback(1024 * 1024).is_none());
    }

    #[cfg(feature = "serde")]
    #[test]
    fn screen_scrollback_captures_preserves_pending_and_flushes_without_prompt_marks() {
        let mut source = Term::new(Config::default(), &TermSize::new(24, 4), VoidListener);
        let mut parser = Processor::<StdSyncHandler>::default();
        assert!(source.capture_screen_scrollback(64 * 1024).is_none());

        parser.advance(&mut source, "line-1\r\nline-2 中文\r\n".as_bytes());
        let snapshot = source
            .capture_screen_scrollback(64 * 1024)
            .expect("main screen output must be captured without prompt marks");
        let encoded = serde_json::to_vec(&snapshot).expect("serialize scrollback");
        let decoded: Scrollback = serde_json::from_slice(&encoded).expect("deserialize scrollback");

        let mut target = Term::new(Config::default(), &TermSize::new(24, 4), VoidListener);
        target.seed_scrollback(decoded);
        // 即使尚未收到 ConPTY 清屏或 OSC 133，立即抓屏也不能丢掉待安装的快照。
        assert!(target.capture_screen_scrollback(64 * 1024).is_some());
        // 即使新 Shell 在 800ms 兜底刷出前已经打印了首行横幅/提示符，抓屏也不能覆盖掉待安装的旧历史。
        parser.advance(&mut target, b"C:\\>");
        let preserved = target
            .capture_screen_scrollback(64 * 1024)
            .expect("pending scrollback must survive early shell banner");
        assert_eq!(preserved.rows.len(), 2);
        // 兜底刷出应把历史写入回滚区（不依赖 ESC[3J / OSC 133）。
        target.flush_pending_scrollback();
        assert_eq!(target.history_size(), 2);
        let restored = target
            .bounds_to_string(Point::new(Line(-2), Column(0)), Point::new(Line(-1), Column(23)));
        assert_eq!(restored, "line-1\nline-2 中文");

        // 畸形快照（columns=0 或行宽超限）必须安全跳过/截断，不得 panic 阻断启动。
        let malformed_zero = Scrollback { columns: 0, rows: vec![vec![Cell::default()]], truncated: false };
        target.install_scrollback(malformed_zero);
        let malformed_wide = Scrollback {
            columns: 2,
            rows: vec![vec![Cell { c: 'a', ..Cell::default() }; 5]],
            truncated: false,
        };
        target.install_scrollback(malformed_wide);

        // 备用屏（如 vim / htop）直接跳过捕获。
        parser.advance(&mut source, b"\x1b[?1049hfullscreen tui");
        assert!(source.capture_screen_scrollback(64 * 1024).is_none());
    }

    #[test]
    fn append_notice_line_handles_wide_chars_and_deduplicates() {
        let mut source = Term::new(Config::default(), &TermSize::new(40, 4), VoidListener);
        let mut parser = Processor::<StdSyncHandler>::default();
        parser.advance(&mut source, b"prev output\r\n");
        let mut snapshot = source.capture_screen_scrollback(64 * 1024).unwrap();
        let notice = "── 以上为恢复历史 ──";
        snapshot.append_notice_line(notice);
        snapshot.append_notice_line(notice);
        assert_eq!(snapshot.rows.len(), 2, "duplicate notice lines must not stack");

        let mut target = Term::new(Config::default(), &TermSize::new(40, 4), VoidListener);
        target.seed_scrollback(snapshot);
        target.flush_pending_scrollback();
        let restored = target
            .bounds_to_string(Point::new(Line(-2), Column(0)), Point::new(Line(-1), Column(39)));
        assert_eq!(restored, "prev output\n── 以上为恢复历史 ──");
    }
}
