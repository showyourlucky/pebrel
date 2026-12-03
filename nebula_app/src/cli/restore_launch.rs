//! 首窗启动形态的全局开关。
//!
//! 单独成文件：`cli.rs` 的主参数表已经贴近行数上限，这里只放参数组和它的解析
//! 测试，避免把启动语义塞进巨大的 `Options`。

use clap::Args;

#[derive(Args, Default, Debug)]
pub struct RestoreLaunchOptions {
    /// Restore the saved workspace even when the launch names a directory.
    ///
    /// Explorer's context menu passes `--working-directory`; that shape normally
    /// starts one fresh tab instead of yesterday's tabs. A context menu that
    /// means "continue where I left off" opts in with this flag: the saved
    /// session is replayed first, then that directory opens in one extra tab.
    /// `-e/--command` still wins, `--shell <id>` still combines with the restore.
    #[cfg(feature = "gpui-shell")]
    #[clap(long, conflicts_with_all = ["daemon", "ref_test"])]
    // 旧 winit 壳不读这个意图：与其静默丢掉参数，不如让组合直接解析失败。
    #[cfg_attr(feature = "legacy-shell", clap(conflicts_with = "legacy_shell"))]
    pub restore_session: bool,
}

#[cfg(all(test, feature = "gpui-shell"))]
mod tests {
    use std::path::PathBuf;

    use clap::Parser as _;

    use super::super::Options;

    #[test]
    fn restore_session_is_opt_in_and_cannot_combine_with_a_daemon_launch() {
        // 默认关闭：普通启动的语义不受影响。
        let ordinary = Options::try_parse_from(["pebrel", "--gpui"]).unwrap();
        assert!(!ordinary.restore_launch.restore_session);
        // 右键菜单形状：目录 + 显式恢复可以共存。
        let menu = Options::try_parse_from([
            "pebrel",
            "--gpui",
            "--restore-session",
            "--working-directory",
            ".",
        ])
        .expect("the installed context menu passes both flags");
        assert!(menu.restore_launch.restore_session);
        assert_eq!(
            menu.window_options.terminal_options.resolved_working_directory(),
            Some(PathBuf::from("."))
        );
        // 不建首窗的 daemon 没有可恢复的工作区，两者不能同时出现。
        assert!(
            Options::try_parse_from(["pebrel", "--restore-session", "--daemon"]).is_err(),
            "--restore-session cannot promise a restore without a window"
        );
        // `--shell <id>` 只换 shell，不表达“跑这条命令”，所以能叠加恢复；clap 保证
        // 它与 `-e` 互斥，`explicit_command` 必为 false。
        let shell = Options::try_parse_from(["pebrel", "--gpui", "--restore-session", "--shell", "cmd"])
            .expect("--restore-session combines with an explicit shell id");
        assert!(shell.window_options.terminal_options.command().is_none());
        assert_eq!(shell.window_options.terminal_options.shell_id().as_deref(), Some("cmd"));
        assert!(
            Options::try_parse_from(["pebrel", "--shell", "cmd", "-e", "whoami"]).is_err(),
            "--shell 与 -e 互斥，--shell 启动永远不带显式命令"
        );
    }
}
