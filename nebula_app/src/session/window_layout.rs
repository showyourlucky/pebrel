//! Window boundaries share the same atomic document as the compatible flat tabs.
use super::{Session, WindowState};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowLayout {
    tab_count: usize,
    active_tab: usize,
    active: bool,
    window: Option<WindowState>,
    /// 窗口自己的折叠列表；缺失表示旧格式，空列表表示明确全部展开。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    collapsed_groups: Option<Vec<String>>,
}

pub(crate) fn combine_sessions(
    sessions: impl IntoIterator<Item = (bool, Session)>,
) -> Option<Session> {
    let mut combined = None;
    for (active, session) in sessions {
        let combined = combined.get_or_insert_with(|| Session::new(0, Vec::new()));
        if active {
            combined.active_tab = combined.tabs.len().saturating_add(session.active_tab);
        }
        combined.window_layout.push(WindowLayout {
            tab_count: session.tabs.len(),
            active_tab: session.active_tab,
            active,
            window: session.window,
            collapsed_groups: Some(session.collapsed_groups.clone()),
        });
        combined.boot_attempts = combined.boot_attempts.max(session.boot_attempts);
        for key in session.collapsed_groups {
            if !combined.collapsed_groups.contains(&key) {
                combined.collapsed_groups.push(key);
            }
        }
        combined.tabs.extend(session.tabs);
    }
    if let Some(session) = combined.as_mut() {
        session.active_tab = session.active_tab.min(session.tabs.len().saturating_sub(1));
    }
    combined
}

impl Session {
    pub(crate) fn startup_window_state(&self) -> Option<WindowState> {
        if self.boot_attempts >= super::MAX_BOOT_ATTEMPTS {
            return None;
        }
        self.window
            .or_else(|| {
                self.window_layout
                    .iter()
                    .find(|layout| layout.active)
                    .and_then(|layout| layout.window)
            })
            .or_else(|| self.window_layout.first().and_then(|layout| layout.window))
            .filter(|window| window.width > 0 && window.height > 0)
    }

    /// Open the previously active window last so native activation restores it.
    /// Invalid boundaries are an error, never permission to drop or duplicate tabs.
    pub(crate) fn into_update_windows(self) -> std::io::Result<Vec<Session>> {
        if self.window_layout.is_empty() {
            return Ok(vec![self]);
        }
        let total = self
            .window_layout
            .iter()
            .try_fold(0usize, |count, layout| count.checked_add(layout.tab_count));
        if total != Some(self.tabs.len())
            || self.window_layout.len() > 32
            || self.window_layout.iter().filter(|layout| layout.active).count() > 1
            || self
                .window_layout
                .iter()
                .any(|layout| layout.active_tab > layout.tab_count.saturating_sub(1))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Invalid saved window boundaries",
            ));
        }
        let multi_window = self.window_layout.len() > 1;
        let combined_layout_hash = multi_window.then(|| self.output_layout_hash());
        let mut tabs = self.tabs.into_iter();
        let mut windows = Vec::new();
        let mut active = None;
        let mut tab_offset = 0usize;
        for layout in self.window_layout {
            let mut window =
                Session::new(layout.active_tab, tabs.by_ref().take(layout.tab_count).collect());
            window.boot_attempts = self.boot_attempts;
            window.clean_exit = self.clean_exit;
            window.window = layout.window;
            // 新格式以窗口状态为准；旧格式没有窗口字段时才沿用全局并集。
            window.collapsed_groups =
                layout.collapsed_groups.unwrap_or_else(|| self.collapsed_groups.clone());
            if tab_offset > 0 {
                window.output_tab_offset = Some(tab_offset);
            }
            window.output_layout_hash = combined_layout_hash;
            tab_offset = tab_offset.saturating_add(layout.tab_count);
            if layout.active {
                active = Some(window);
            } else {
                windows.push(window);
            }
        }
        windows.extend(active);
        Ok(windows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::TabSession;

    fn window(cwds: &[&str], active: usize) -> Session {
        Session::new(
            active,
            cwds.iter().map(|cwd| TabSession::single((*cwd).into(), None, None)).collect(),
        )
    }

    #[test]
    fn startup_geometry_survives_atomic_empty_and_multiwindow_roundtrips() {
        let first = WindowState {
            width: 1300,
            height: 800,
            position: Some((-1500, 120)),
            display: Some([7; 16]),
            ..Default::default()
        };
        let active =
            WindowState { width: 1100, height: 700, maximized: true, ..Default::default() };
        let mut left = window(&["/first"], 0);
        left.window = Some(first);
        let mut right = window(&[], 0);
        right.window = Some(active);
        let combined = combine_sessions([(false, left), (true, right)]).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.json");
        crate::session::save_to(&path, &combined).unwrap();
        let mut loaded = crate::session::load_from(&path).unwrap();
        assert_eq!(loaded.startup_window_state(), Some(active));
        assert_eq!(loaded.clone().into_update_windows().unwrap()[0].window, Some(first));
        loaded.boot_attempts = super::super::MAX_BOOT_ATTEMPTS;
        assert_eq!(loaded.startup_window_state(), None);
        let legacy: WindowState =
            serde_json::from_str(r#"{"width":900,"height":650,"maximized":false}"#).unwrap();
        assert_eq!(legacy.position, None);
        assert_eq!(legacy.display, None);
    }

    #[test]
    fn saved_workspace_retains_window_boundaries_and_active_tabs_for_update() {
        let mut first = window(&["/first", "/second"], 1);
        let mut second = window(&["/third"], 0);
        let combined = combine_sessions([(true, first.clone()), (false, second.clone())]).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.json");
        crate::session::save_to(&path, &combined).unwrap();
        let loaded = crate::session::load_from(&path).unwrap();
        assert_eq!(loaded.tabs.len(), 3, "the flat workspace remains compatible");
        assert_eq!(loaded.active_tab, 1);
        let expected_hash = loaded.output_layout_hash();
        first.output_layout_hash = Some(expected_hash);
        second.output_tab_offset = Some(2);
        second.output_layout_hash = Some(expected_hash);
        assert_eq!(loaded.into_update_windows().unwrap(), vec![second, first]);
    }

    /// 多窗口保存是把各窗口 tabs 直接拼接，逐标签的休眠标志必须原样带过去；
    /// 否则一个窗口的「运行态」会覆盖另一个窗口的休眠态。
    #[test]
    fn combined_windows_keep_each_tabs_sleeping_flag() {
        let mut sleeping = window(&["/sleeping"], 0);
        sleeping.tabs[0].sleeping = true;
        let combined =
            combine_sessions([(false, sleeping), (true, window(&["/running"], 0))]).unwrap();
        assert!(combined.tabs[0].sleeping);
        assert!(!combined.tabs[1].sleeping);

        let json = serde_json::to_string(&combined).unwrap();
        let restored: Session = serde_json::from_str(&json).unwrap();
        assert!(restored.tabs[0].sleeping, "落盘后仍要保留休眠归属");
        assert!(!restored.tabs[1].sleeping);
    }

    #[test]
    fn moving_tabs_between_windows_changes_the_snapshot_even_if_flat_tabs_match() {
        let before = combine_sessions([
            (false, window(&["/first"], 0)),
            (true, window(&["/second", "/third"], 0)),
        ])
        .unwrap();
        let after = combine_sessions([
            (false, window(&["/first", "/second"], 0)),
            (true, window(&["/third"], 0)),
        ])
        .unwrap();
        assert_eq!(before.tabs, after.tabs);
        assert_ne!(before.window_layout, after.window_layout);
        assert_ne!(before, after, "autosave must persist window-only changes");
    }

    #[test]
    fn sidebar_collapsed_groups_round_trip_per_window_including_explicit_empty() {
        let mut first = window(&["/same"], 0);
        first.collapsed_groups = vec!["dir:/same".into()];
        let second = window(&["/same"], 0);
        let combined = combine_sessions([(true, first.clone()), (false, second.clone())]).unwrap();
        // 同一项目在两扇窗口中分别折叠和展开，序列化后仍须保留窗口归属。
        let json = serde_json::to_string(&combined).unwrap();
        let loaded: Session = serde_json::from_str(&json).unwrap();
        let restored = loaded.into_update_windows().unwrap();
        assert!(restored[0].collapsed_groups.is_empty(), "展开窗口不能继承其它窗口的折叠状态");
        assert_eq!(restored[1].collapsed_groups, first.collapsed_groups);

        // 交换折叠归属不改变全局并集，但必须改变快照，触发自动保存。
        let mut first_expanded = first;
        first_expanded.collapsed_groups.clear();
        let mut second_collapsed = second;
        second_collapsed.collapsed_groups = vec!["dir:/same".into()];
        let swapped =
            combine_sessions([(true, first_expanded), (false, second_collapsed)]).unwrap();
        assert_eq!(combined.collapsed_groups, swapped.collapsed_groups);
        assert_ne!(combined, swapped, "窗口折叠状态变化必须触发保存");
    }

    #[test]
    fn sidebar_collapsed_groups_legacy_window_layout_uses_global_fallback() {
        let mut combined =
            combine_sessions([(false, window(&["/first"], 0)), (true, window(&["/second"], 0))])
                .unwrap();
        combined.collapsed_groups = vec!["shell:PWSH".into()];
        let mut json = serde_json::to_value(&combined).unwrap();
        // 模拟旧格式：窗口布局不含折叠字段，只能沿用原有的全局列表。
        for layout in json["window_layout"].as_array_mut().unwrap() {
            layout.as_object_mut().unwrap().remove("collapsed_groups");
        }
        let loaded: Session = serde_json::from_value(json).unwrap();
        for restored in loaded.into_update_windows().unwrap() {
            assert_eq!(restored.collapsed_groups, combined.collapsed_groups);
        }
    }

    #[test]
    fn legacy_session_is_one_window_and_explicit_empty_session_stays_empty() {
        for legacy in [window(&["/old"], 0), window(&[], 0)] {
            assert_eq!(legacy.clone().into_update_windows().unwrap(), vec![legacy]);
        }
    }

    #[test]
    fn damaged_boundaries_cannot_silently_discard_tabs() {
        let original = combine_sessions([(true, window(&["/first"], 0))]).unwrap();
        for count in [0, 2, usize::MAX] {
            let mut damaged = original.clone();
            damaged.window_layout[0].tab_count = count;
            assert!(damaged.into_update_windows().is_err());
        }
        let mut damaged = original;
        damaged.window_layout[0].active_tab = 1;
        assert!(damaged.into_update_windows().is_err());
    }
}
