//! 休眠标签冷恢复的守门测试。
//!
//! 单独成文件是因为 `session_recovery.rs` 已接近 800 行软目标；
//! 测试仍然放在 `session_recovery` 子模块里，才能直接调用私有的
//! `restore_tab_with_stagger` 并注入输出快照映射。

use super::{NebulaWorkspace, WorkspaceTab, windowing};
use crate::session::{LaunchSession, LayoutSession, TabSession};
use gpui::AppContext as _;
use gpui::TestAppContext;
use gpui_component::Root;
use nebula_terminal::event::VoidListener;
use nebula_terminal::term::grid_content::Scrollback;
use nebula_terminal::term::test::TermSize;
use nebula_terminal::term::{Config as TermConfig, Term};
use nebula_terminal::vte::ansi::{Processor, StdSyncHandler};
use std::collections::BTreeMap;

/// 单 pane 本地标签必须重建为休眠占位（不拉起 Shell），磁盘历史挂到占位上，
/// 再存一次快照仍然是「休眠 + 同一份历史」，否则重启一次就丢一代输出。
#[gpui::test]
fn sleeping_local_tab_restores_as_a_placeholder_with_its_history(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::gpui_shell::init(cx, Default::default());
        windowing::initialize(cx, crate::runtime_api::RuntimeHub::new());
        cx.set_reduce_motion(true);
    });
    let mut workspace = None;
    let (_, mut window) = cx.add_window_view(|window, cx| {
        let entity = cx.new(|cx| {
            NebulaWorkspace::new(
                window,
                None,
                None,
                1,
                crate::runtime_api::RuntimeHub::new(),
                windowing::WorkspaceStartup::Empty,
                windowing::WindowRole::Regular,
                cx,
            )
        });
        workspace = Some(entity.clone());
        Root::new(entity, window, cx)
    });
    let workspace = workspace.unwrap();

    // 目录必须真实存在：`valid_dir` 会拒绝不存在的 cwd，休眠恢复就退化成普通冷启动。
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_string_lossy().into_owned();
    let launch = LaunchSession::Shell {
        name: "missing".into(),
        program: "pebrel-test-missing-shell-executable".into(),
        args: vec![],
    };
    let tab = TabSession {
        cwd: cwd.clone(),
        custom_name: Some("sleepy".into()),
        color: None,
        launch: Some(launch.clone()),
        layout: Some(LayoutSession::Pane {
            custom_name: None,
            cwd,
            agent: None,
            launch: Some(launch),
        }),
        active_pane: 0,
        sleeping: true,
        sidebar_divider: false,
    };

    // 历史快照走 Term 的公开裁剪入口，不手工拼行数据。
    let mut term = Term::new(TermConfig::default(), &TermSize::new(20, 4), VoidListener);
    let mut parser = Processor::<StdSyncHandler>::default();
    parser.advance(&mut term, b"older output\r\n");
    term.nebula_add_prompt_mark();
    parser.advance(&mut term, b"$ ");
    term.nebula_mark_prompt_input();
    let history: Scrollback = term.capture_scrollback(64 * 1024).unwrap();

    window.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            let at = workspace.tabs.len();
            let mut saved_outputs =
                BTreeMap::from([(crate::session::output_snapshot::pane_key(0, 0), history)]);
            assert!(workspace.restore_tab_with_stagger(
                &tab,
                0,
                false,
                at,
                None,
                Some(&mut saved_outputs),
                window,
                cx,
            ));
            assert!(
                matches!(workspace.tabs.as_slice(), [WorkspaceTab::Sleeping(_)]),
                "休眠标签冷恢复不能直接拉起 Shell"
            );
            assert!(saved_outputs.is_empty(), "输出快照已搬到休眠占位上，不能留着重复注入");

            let snapshot = workspace.snapshot_session(cx);
            assert!(snapshot.tabs[0].sleeping, "再存一次必须仍然是休眠态");
            assert_eq!(
                workspace.snapshot_outputs(cx).len(),
                1,
                "占位上的历史要能重新落盘，否则重启一次就丢一代输出"
            );
        })
    });
}
