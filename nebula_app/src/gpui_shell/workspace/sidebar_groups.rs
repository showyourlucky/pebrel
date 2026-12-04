//! A visual grouping of the existing tabs, shared by rendering and row geometry.

use super::tab_menu_surface::TabMenuSurface;
use super::*;
use crate::i18n::{Message, UiLanguage};
use gpui_component::{ElementExt as _, button::ButtonCustomVariant, menu::PopupMenuItem};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    rc::Rc,
    time::Instant,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SidebarGrouping {
    #[default]
    None,
    Project,
    Shell,
}

impl SidebarGrouping {
    fn from_setting(mode: nebula_settings::SidebarGroupingMode) -> Self {
        match mode {
            nebula_settings::SidebarGroupingMode::None => Self::None,
            nebula_settings::SidebarGroupingMode::Project => Self::Project,
            nebula_settings::SidebarGroupingMode::Shell => Self::Shell,
        }
    }

    fn as_setting(self) -> nebula_settings::SidebarGroupingMode {
        match self {
            Self::None => nebula_settings::SidebarGroupingMode::None,
            Self::Project => nebula_settings::SidebarGroupingMode::Project,
            Self::Shell => nebula_settings::SidebarGroupingMode::Shell,
        }
    }

    fn message(self) -> Message {
        match self {
            Self::None => Message::ChromeTabGroupingNone,
            Self::Project => Message::ChromeTabGroupingProject,
            Self::Shell => Message::ChromeTabGroupingShell,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SidebarTabOrder {
    #[default]
    Created,
    Recent,
    Manual,
}

impl SidebarTabOrder {
    fn from_setting(mode: nebula_settings::SidebarTabOrderMode) -> Self {
        match mode {
            nebula_settings::SidebarTabOrderMode::Created => Self::Created,
            nebula_settings::SidebarTabOrderMode::Recent => Self::Recent,
            nebula_settings::SidebarTabOrderMode::Manual => Self::Manual,
        }
    }

    fn as_setting(self) -> nebula_settings::SidebarTabOrderMode {
        match self {
            Self::Created => nebula_settings::SidebarTabOrderMode::Created,
            Self::Recent => nebula_settings::SidebarTabOrderMode::Recent,
            Self::Manual => nebula_settings::SidebarTabOrderMode::Manual,
        }
    }

    fn message(self) -> Message {
        match self {
            Self::Created => Message::ChromeTabGroupingOrderCreated,
            Self::Recent => Message::ChromeTabGroupingOrderRecent,
            Self::Manual => Message::ChromeTabGroupingOrderManual,
        }
    }

    fn sort(self, indices: &mut [usize], meta: &[TabMeta]) {
        match self {
            Self::Created => indices.sort_by_key(|&ix| meta[ix].sidebar_created),
            Self::Recent => indices.sort_by_key(|&ix| {
                let item = &meta[ix];
                (std::cmp::Reverse(item.sidebar_selected), item.sidebar_created)
            }),
            Self::Manual => {},
        }
    }
}

struct GroupMenu {
    panel: Entity<TabMenuSurface>,
    _dismiss: gpui::Subscription,
}

#[derive(Default)]
pub(super) struct SidebarTabLayout {
    grouping: SidebarGrouping,
    pub(super) order: SidebarTabOrder,
    collapsed: BTreeSet<TabGroup>,
    last_selected: Option<crate::runtime_api::tabs::TabId>,
    menu: Option<GroupMenu>,
    trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl SidebarTabLayout {
    pub(super) fn from_runtime(runtime: &nebula_settings::RuntimeSettings) -> Self {
        let mut layout = Self::default();
        layout.apply_runtime(runtime);
        layout
    }

    /// 热应用已保存的设置，不再写盘；其它设置刷新时保留当前分组的折叠状态。
    pub(super) fn apply_runtime(&mut self, runtime: &nebula_settings::RuntimeSettings) {
        let grouping = SidebarGrouping::from_setting(runtime.sidebar_grouping);
        if self.grouping != grouping {
            self.collapsed.clear();
            self.grouping = grouping;
        }
        self.order = SidebarTabOrder::from_setting(runtime.sidebar_tab_order);
    }

    /// 切换侧栏分组模式并同步持久化到用户设置；仅分组语义变化时清空折叠状态。
    pub(super) fn set_grouping(&mut self, grouping: SidebarGrouping) {
        if self.grouping != grouping {
            self.collapsed.clear();
            self.grouping = grouping;
        }
        // 其它窗口可能已改过共享配置，不能拿本窗口的旧值判断是否需要保存。
        let saved = match nebula_settings::RawSettings::try_load() {
            Ok(saved) => saved,
            Err(error) => {
                log::warn!("读取侧栏分组模式失败，未保存设置: {error}");
                return;
            },
        };
        let saved_grouping = saved
            .value("sidebar_grouping")
            .and_then(nebula_settings::SidebarGroupingMode::from_settings)
            .unwrap_or_default();
        // 已保存值相同就不重写文件，避免重复点击触发无谓磁盘写入。
        if saved_grouping == grouping.as_setting() {
            return;
        }
        if let Err(error) = nebula_settings::persist_keys(&[(
            "sidebar_grouping",
            grouping.as_setting().as_str().to_owned(),
        )]) {
            log::warn!("保存侧栏分组模式失败: {error}");
        }
    }

    /// 切换侧栏排序模式并同步持久化到用户设置。
    pub(super) fn set_order(&mut self, order: SidebarTabOrder) {
        self.order = order;
        // 其它窗口可能已改过共享配置，不能拿本窗口的旧值判断是否需要保存。
        let saved = match nebula_settings::RawSettings::try_load() {
            Ok(saved) => saved,
            Err(error) => {
                log::warn!("读取侧栏排序模式失败，未保存设置: {error}");
                return;
            },
        };
        let saved_order = saved
            .value("sidebar_tab_order")
            .and_then(nebula_settings::SidebarTabOrderMode::from_settings)
            .unwrap_or_default();
        // 已保存值相同就不重写文件，避免连续拖拽反复触发磁盘写入。
        if saved_order == order.as_setting() {
            return;
        }
        if let Err(error) = nebula_settings::persist_keys(&[(
            "sidebar_tab_order",
            order.as_setting().as_str().to_owned(),
        )]) {
            log::warn!("保存侧栏排序模式失败: {error}");
        }
    }

    pub(super) fn collapsed_keys(&self) -> Vec<String> {
        self.collapsed.iter().map(TabGroup::to_key).collect()
    }

    pub(super) fn restore_collapsed_keys(&mut self, keys: &[String]) {
        self.collapsed = keys.iter().filter_map(|key| TabGroup::from_key(key)).collect();
    }
}

#[derive(Clone, Copy)]
enum MenuCommand {
    Group(SidebarGrouping),
    Order(SidebarTabOrder),
    Divider,
    GroupsVisibility,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum TabGroup {
    Directory { path: String, distro: Option<String> },
    Host(String),
    Shell(String),
    Agents,
    Terminal,
    Files,
    Settings,
}

impl TabGroup {
    fn to_key(&self) -> String {
        match self {
            Self::Directory { path, distro: None } => format!("dir:{path}"),
            Self::Directory { path, distro: Some(distro) } => format!("wsl:{distro}\0{path}"),
            Self::Host(host) => format!("host:{host}"),
            Self::Shell(shell) => format!("shell:{shell}"),
            Self::Agents => "agents".to_owned(),
            Self::Terminal => "terminal".to_owned(),
            Self::Files => "files".to_owned(),
            Self::Settings => "settings".to_owned(),
        }
    }

    fn from_key(raw: &str) -> Option<Self> {
        if let Some(path) = raw.strip_prefix("dir:") {
            return Some(Self::Directory { path: path.to_owned(), distro: None });
        }
        if let Some(rest) = raw.strip_prefix("wsl:") {
            let (distro, path) = rest.split_once('\0')?;
            return Some(Self::Directory {
                path: path.to_owned(),
                distro: Some(distro.to_owned()),
            });
        }
        if let Some(host) = raw.strip_prefix("host:") {
            return Some(Self::Host(host.to_owned()));
        }
        if let Some(shell) = raw.strip_prefix("shell:") {
            return Some(Self::Shell(shell.to_owned()));
        }
        match raw {
            "agents" => Some(Self::Agents),
            "terminal" => Some(Self::Terminal),
            "files" => Some(Self::Files),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    pub(super) fn label(&self, language: UiLanguage) -> SharedString {
        match self {
            Self::Directory { path, distro } => {
                let name = path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(path);
                match distro {
                    Some(distro) => format!("{distro} · {name}").into(),
                    None => name.to_owned().into(),
                }
            },
            Self::Host(name) | Self::Shell(name) => name.clone().into(),
            Self::Agents => language.text(Message::ChromeTabGroupingAgents).into(),
            Self::Terminal => language.text(Message::ChromeTabGroupingTerminal).into(),
            Self::Files => language.text(Message::ChromeTabGroupingFiles).into(),
            Self::Settings => language.text(Message::CommonSettings).into(),
        }
    }

    pub(super) fn directory_path(&self) -> Option<SharedString> {
        match self {
            Self::Directory { path, distro: Some(distro) } => {
                Some(format!("{distro} · {path}").into())
            },
            Self::Directory { path, distro: None } => Some(path.clone().into()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SidebarTabRow {
    Group { group: TabGroup, count: usize, collapsed: bool },
    Divider,
    Tab(usize),
}

pub(super) enum SidebarTabRows {
    Flat(usize),
    Projected { rows: Vec<SidebarTabRow>, hidden: BTreeMap<usize, usize> },
}

impl SidebarTabRows {
    fn grouped(
        groups: impl IntoIterator<Item = (usize, TabGroup)>,
        collapsed: &BTreeSet<TabGroup>,
    ) -> Self {
        let mut members = BTreeMap::<_, (usize, Vec<_>)>::new();
        for (order, (ix, group)) in groups.into_iter().enumerate() {
            members.entry(group).or_insert_with(|| (order, Vec::new())).1.push(ix);
        }
        let mut members = members.into_iter().collect::<Vec<_>>();
        members.sort_unstable_by_key(|(_, (order, _))| *order);
        let mut rows = Vec::new();
        let mut hidden = BTreeMap::new();
        for (group, (_, tabs)) in members {
            let closed = collapsed.contains(&group);
            let heading = rows.len();
            rows.push(SidebarTabRow::Group { group, count: tabs.len(), collapsed: closed });
            if closed {
                hidden.extend(tabs.into_iter().map(|tab| (tab, heading)));
            } else {
                rows.extend(tabs.into_iter().map(SidebarTabRow::Tab));
            }
        }
        Self::Projected { rows, hidden }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Flat(len) => *len,
            Self::Projected { rows, .. } => rows.len(),
        }
    }

    pub(super) fn row(&self, slot: usize) -> Option<SidebarTabRow> {
        match self {
            Self::Flat(len) => (slot < *len).then_some(SidebarTabRow::Tab(slot)),
            Self::Projected { rows, .. } => rows.get(slot).cloned(),
        }
    }

    pub(super) fn index_of(&self, tab: usize) -> Option<usize> {
        match self {
            Self::Flat(len) => (tab < *len).then_some(tab),
            Self::Projected { rows, .. } => {
                rows.iter().position(|row| *row == SidebarTabRow::Tab(tab))
            },
        }
    }

    pub(super) fn reveal_index_of(&self, tab: usize) -> Option<usize> {
        self.index_of(tab).or_else(|| match self {
            Self::Projected { hidden, .. } => hidden.get(&tab).copied(),
            Self::Flat(_) => None,
        })
    }

    /// A grouped drag can reorder members, but cannot change what directory or shell they use.
    pub(super) fn group_span(&self, tab: usize) -> Option<(usize, Range<usize>)> {
        let Self::Projected { rows, .. } = self else { return None };
        let slot = self.index_of(tab)?;
        let is_heading = |row: &SidebarTabRow| matches!(row, SidebarTabRow::Group { .. });
        let start = rows[..slot].iter().rposition(is_heading).map_or(0, |index| index + 1);
        let end = rows[slot..].iter().position(is_heading).map_or(rows.len(), |n| slot + n);
        Some((slot, start..end))
    }
}

fn local_tab_directory_group(cwd: &str, distro: Option<&str>) -> Option<TabGroup> {
    let cwd = cwd.trim();
    if cwd.is_empty() || cwd.chars().any(char::is_control) {
        return None;
    }
    let path = cwd.trim_end_matches(['/', '\\']);
    Some(TabGroup::Directory {
        path: if path.is_empty() { cwd } else { path }.to_owned(),
        distro: distro.map(str::to_owned),
    })
}

impl NebulaWorkspace {
    fn sidebar_tab_group(&self, ix: usize, cx: &App) -> TabGroup {
        let tab = &self.tabs[ix];
        if tab.is_settings() {
            return TabGroup::Settings;
        }
        if let WorkspaceTab::Sleeping(saved) = tab {
            if self.sidebar_tab_layout.grouping == SidebarGrouping::Project {
                return local_tab_directory_group(&saved.cwd.to_string_lossy(), None)
                    .unwrap_or(TabGroup::Terminal);
            }
            return self.sidebar_shell_group(ix);
        }
        let Some(terminal) = tab.focused_view() else { return TabGroup::Files };
        let terminal = terminal.read(cx);
        if self.sidebar_tab_layout.grouping == SidebarGrouping::Project {
            if let Some(host) = terminal.ssh_destination.as_ref() {
                return TabGroup::Host(host.clone());
            }
            if let Some(group) = local_tab_directory_group(&terminal.cwd, terminal.wsl_distro()) {
                return group;
            }
        } else {
            let agent = terminal
                .ai_session
                .as_ref()
                .map(|session| session.source.as_str())
                .or(terminal.running_program.as_deref())
                .and_then(crate::ai_agents::AgentKind::parse);
            if agent.is_some() {
                return TabGroup::Agents;
            }
            return self.sidebar_shell_group(ix);
        }
        TabGroup::Terminal
    }

    fn sidebar_shell_group(&self, ix: usize) -> TabGroup {
        self.tab_meta[ix]
            .shell_tag
            .as_deref()
            .filter(|shell| !shell.is_empty())
            .map_or(TabGroup::Terminal, |shell| TabGroup::Shell(shell.to_uppercase()))
    }

    fn sidebar_order_matches_storage(&self) -> bool {
        match self.sidebar_tab_layout.order {
            SidebarTabOrder::Manual => true,
            SidebarTabOrder::Created => self.created_order_is_storage_order(),
            SidebarTabOrder::Recent => false,
        }
    }

    fn created_order_is_storage_order(&self) -> bool {
        self.tab_meta.windows(2).all(|pair| pair[0].sidebar_created <= pair[1].sidebar_created)
    }

    fn sidebar_tab_indices(&self) -> Vec<usize> {
        let mut indices: Vec<_> = (0..self.tabs.len()).collect();
        self.sidebar_tab_layout.order.sort(&mut indices, &self.tab_meta);
        indices
    }

    pub(super) fn sidebar_tab_rows(&self, cx: &App) -> SidebarTabRows {
        let layout = &self.sidebar_tab_layout;
        if layout.grouping == SidebarGrouping::None
            && self.sidebar_order_matches_storage()
            && self.tab_meta.iter().all(|meta| !meta.sidebar_divider)
        {
            return SidebarTabRows::Flat(self.tabs.len());
        }
        let indices = self.sidebar_tab_indices();
        if layout.grouping != SidebarGrouping::None {
            return SidebarTabRows::grouped(
                indices.into_iter().map(|ix| (ix, self.sidebar_tab_group(ix, cx))),
                &layout.collapsed,
            );
        }
        let rows = indices
            .into_iter()
            .flat_map(|ix| {
                std::iter::once(SidebarTabRow::Tab(ix))
                    .chain(self.tab_meta[ix].sidebar_divider.then_some(SidebarTabRow::Divider))
            })
            .collect();
        SidebarTabRows::Projected { rows, hidden: BTreeMap::new() }
    }

    pub(super) fn reorder_sidebar_tabs(
        &mut self,
        source: usize,
        target: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if source == target {
            return;
        }
        let mut order = self.sidebar_tab_indices();
        if self.sidebar_tab_layout.grouping == SidebarGrouping::None {
            let Some(from) = order.iter().position(|&ix| ix == source) else { return };
            let Some(to) = order.iter().position(|&ix| ix == target) else { return };
            order.remove(from);
            order.insert(to, source);
        } else {
            // Reorder only the slots occupied by this group. A drag inside a
            // group should not move its heading past a neighboring group.
            let group = self.sidebar_tab_group(source, cx);
            let mut members: Vec<_> =
                order.iter_mut().filter(|ix| self.sidebar_tab_group(**ix, cx) == group).collect();
            let Some(from) = members.iter().position(|ix| **ix == source) else { return };
            let Some(to) = members.iter().position(|ix| **ix == target) else { return };
            if from < to {
                for i in from..to {
                    *members[i] = *members[i + 1];
                }
            } else {
                for i in (to + 1..=from).rev() {
                    *members[i] = *members[i - 1];
                }
            }
            *members[to] = source;
        }
        self.sidebar_tab_layout.set_order(SidebarTabOrder::Manual);
        self.reorder_tabs(order, window, cx);
    }

    pub(super) fn mark_sidebar_tab_selected(&mut self) {
        let Some(meta) = self.tab_meta.get_mut(self.active) else { return };
        let last = &mut self.sidebar_tab_layout.last_selected;
        if last.as_ref() != Some(&meta.runtime_id) {
            *last = Some(meta.runtime_id.clone());
            meta.sidebar_selected = Some(Instant::now());
        }
    }

    pub(super) fn toggle_sidebar_tab_group(
        &mut self,
        group: TabGroup,
        all: bool,
        cx: &mut Context<Self>,
    ) {
        let was_collapsed = self.sidebar_tab_layout.collapsed.contains(&group);
        if all {
            self.sidebar_tab_layout.collapsed =
                if was_collapsed { BTreeSet::new() } else { self.sidebar_groups(cx) };
        } else if was_collapsed {
            self.sidebar_tab_layout.collapsed.remove(&group);
        } else {
            self.sidebar_tab_layout.collapsed.insert(group);
        }
        self.tabs_scroll_grab = None;
        cx.notify();
    }

    fn sidebar_groups(&self, cx: &App) -> BTreeSet<TabGroup> {
        if self.sidebar_tab_layout.grouping == SidebarGrouping::None {
            return BTreeSet::new();
        }
        (0..self.tabs.len()).map(|ix| self.sidebar_tab_group(ix, cx)).collect()
    }

    fn apply_sidebar_menu_command(&mut self, command: MenuCommand, cx: &mut Context<Self>) {
        match command {
            MenuCommand::Group(grouping) => {
                self.sidebar_tab_layout.set_grouping(grouping);
                self.tabs_scroll = 0;
            },
            MenuCommand::Order(order) => {
                self.sidebar_tab_layout.set_order(order);
                self.tabs_scroll = 0;
            },
            MenuCommand::Divider if self.sidebar_tab_layout.grouping == SidebarGrouping::None => {
                if let Some(meta) = self.tab_meta.get_mut(self.active) {
                    meta.sidebar_divider = !meta.sidebar_divider;
                }
            },
            MenuCommand::GroupsVisibility => {
                let groups = self.sidebar_groups(cx);
                let collapsed = &mut self.sidebar_tab_layout.collapsed;
                if groups.is_subset(collapsed) {
                    collapsed.clear();
                } else {
                    *collapsed = groups;
                }
            },
            MenuCommand::Divider => {},
        }
        self.tabs_scroll_grab = None;
        self.reveal_active_tab(cx);
        cx.notify();
    }

    pub(super) fn sidebar_group_control(
        &self,
        header_group: SharedString,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        let language = crate::gpui_shell::config::ui_language(cx);
        let label = language.text(Message::ChromeTabGroupingLabel);
        let grouping = self.sidebar_tab_layout.grouping;
        let open = self.sidebar_tab_layout.menu.is_some();
        let trigger_bounds = self.sidebar_tab_layout.trigger_bounds.clone();
        let palette = cx.theme();
        let ink = palette.foreground;
        let chrome = crate::gpui_shell::theme::tab_bar_background(cx);
        let hover_group: SharedString = "sidebar-filter-hover".into();
        let icon = gpui::svg()
            .path(crate::gpui_shell::assets::nav::TAB_GROUPING)
            .debug_selector(|| "sidebar-tab-grouping-icon".into())
            .size(px(SIDEBAR_HEADER_ICON))
            .text_color(palette.muted_foreground)
            .group_hover(hover_group.clone(), |style| style.text_color(ink));
        let trigger = Button::new("sidebar-tab-grouping")
            .debug_selector(|| "sidebar-tab-grouping".into())
            .custom(
                ButtonCustomVariant::new(cx)
                    .foreground(palette.muted_foreground)
                    .hover(palette.list_hover)
                    .active(ink.opacity(0.13)),
            )
            .xsmall()
            .rounded(px(8.0))
            .relative()
            .size(px(SIDEBAR_HEADER_ACTION))
            .px_0()
            .cursor_pointer()
            .aria_label(label)
            .tooltip(label)
            .invisible()
            .group_hover(header_group, |style| style.visible())
            .focus_visible(|style| style.visible())
            .selected(open)
            .when(open, |button| button.bg(palette.list_hover))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.toggle_sidebar_group_menu(window, cx);
            }))
            .child(icon)
            .when(grouping != SidebarGrouping::None, |button| {
                button.child(
                    div()
                        .absolute()
                        .top(px(4.0))
                        .right(px(4.0))
                        .size(px(10.0))
                        .rounded_full()
                        .border_2()
                        .border_color(chrome)
                        .bg(palette.primary),
                )
            });
        div()
            .id("sidebar-filter-hit-area")
            .size(px(SIDEBAR_HEADER_ACTION))
            .flex_shrink_0()
            .group(hover_group)
            .on_prepaint(move |bounds, _, _| trigger_bounds.set(bounds))
            .child(trigger)
            .into_any_element()
    }

    fn toggle_sidebar_group_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.sidebar_tab_layout.menu.as_ref() {
            open.panel.update(cx, |panel, cx| panel.dismiss(window, cx));
            return;
        }
        self.tab_menu = None;
        let language = crate::gpui_shell::config::ui_language(cx);
        let layout = &self.sidebar_tab_layout;
        let grouping = layout.grouping;
        let order = layout.order;
        let trigger_bounds = layout.trigger_bounds.clone();
        let groups = self.sidebar_groups(cx);
        let all_collapsed = !groups.is_empty() && groups.is_subset(&layout.collapsed);
        let divider = self.tab_meta.get(self.active).is_some_and(|meta| meta.sidebar_divider);
        let divider_allowed = grouping == SidebarGrouping::None && !self.tabs.is_empty();
        let workspace = cx.weak_entity();
        let command = |message, command: MenuCommand| {
            let workspace = workspace.clone();
            PopupMenuItem::new(language.text(message)).on_click(move |_, _, cx| {
                let _ =
                    workspace.update(cx, |this, cx| this.apply_sidebar_menu_command(command, cx));
            })
        };
        let width = px(236.0);
        let panel = TabMenuSurface::build(cx, width, |mut menu| {
            menu = menu
                .grouping(trigger_bounds)
                .item(PopupMenuItem::label(language.text(Message::ChromeTabGroupingSection)));
            for choice in [SidebarGrouping::None, SidebarGrouping::Project, SidebarGrouping::Shell]
            {
                menu = menu.choice(
                    command(choice.message(), MenuCommand::Group(choice)),
                    grouping == choice,
                    None,
                );
            }
            menu = menu
                .separator()
                .item(PopupMenuItem::label(language.text(Message::ChromeTabGroupingOrderSection)));
            for choice in
                [SidebarTabOrder::Created, SidebarTabOrder::Recent, SidebarTabOrder::Manual]
            {
                menu = menu.choice(
                    command(choice.message(), MenuCommand::Order(choice)),
                    order == choice,
                    (choice == SidebarTabOrder::Created)
                        .then(|| language.text(Message::ChromeTabGroupingOrderDefault)),
                );
            }
            menu.separator()
                .with_hint(
                    command(
                        if divider {
                            Message::ChromeTabGroupingDividerRemove
                        } else {
                            Message::ChromeTabGroupingDividerInsert
                        },
                        MenuCommand::Divider,
                    )
                    .disabled(!divider_allowed),
                    language.text(if grouping == SidebarGrouping::None {
                        Message::ChromeTabGroupingDividerBelow
                    } else {
                        Message::ChromeTabGroupingDividerUngrouped
                    }),
                )
                .with_hint(
                    command(
                        if all_collapsed {
                            Message::ChromeTabGroupingExpandAll
                        } else {
                            Message::ChromeTabGroupingCollapseAll
                        },
                        MenuCommand::GroupsVisibility,
                    )
                    .disabled(groups.is_empty()),
                    language.text(Message::ChromeTabGroupingGroupModifier),
                )
        });
        let previous_focus = window.focused(cx);
        panel.update(cx, |panel, _| panel.remember_focus(previous_focus));
        let dismiss = cx.subscribe(&panel, |this, _, _: &gpui::DismissEvent, cx| {
            this.sidebar_tab_layout.menu = None;
            cx.notify();
        });
        panel.focus_handle(cx).focus(window, cx);
        self.sidebar_tab_layout.menu = Some(GroupMenu { panel, _dismiss: dismiss });
        cx.notify();
    }

    fn sidebar_group_menu_visible(&self, cx: &App) -> bool {
        !self.sidebar_collapsed
            && !self.settings_open
            && !self.reader_focus_active(cx)
            && self.tabs_position == nebula_settings::TabsPositionName::Sidebar
    }

    pub(super) fn render_sidebar_group_menu(&self, cx: &App) -> Option<gpui::Deferred> {
        if !self.sidebar_group_menu_visible(cx) {
            return None;
        }
        let open = self.sidebar_tab_layout.menu.as_ref()?;
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopLeft)
                    .position(self.tabs_list_origin)
                    .snap_to_window_with_margin(px(8.0))
                    .child(open.panel.clone()),
            )
            .with_priority(2),
        )
    }

    pub(super) fn dismiss_hidden_sidebar_group_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sidebar_group_menu_visible(cx) {
            if let Some(open) = self.sidebar_tab_layout.menu.take() {
                open.panel.update(cx, |panel, cx| panel.dismiss(window, cx));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "gpui-test-support")]
    #[test]
    fn sidebar_order_rechecks_saved_mode_without_rewriting_unchanged_settings() {
        let _settings_lock = crate::gpui_shell::settings_fixture::lock_theme_studio();
        let _settings_bytes = crate::gpui_shell::settings_fixture::SettingsBytesGuard::capture();
        nebula_settings::persist_keys(&[("sidebar_tab_order", "created".into())])
            .expect("准备侧栏排序设置失败");
        let runtime = nebula_settings::RuntimeSettings::load();
        let mut first_window = SidebarTabLayout::from_runtime(&runtime);
        let mut second_window = SidebarTabLayout::from_runtime(&runtime);

        // 两个侧栏各自持有窗口内存，但保存到同一个用户配置文件。
        first_window.set_order(SidebarTabOrder::Manual);
        second_window.set_order(SidebarTabOrder::Recent);
        assert!(first_window.order == SidebarTabOrder::Manual);
        assert_eq!(
            nebula_settings::RuntimeSettings::load().sidebar_tab_order,
            nebula_settings::SidebarTabOrderMode::Recent,
        );

        // 模拟第一扇窗口再次拖拽，再走字号等无关设置使用的热应用入口。
        first_window.set_order(SidebarTabOrder::Manual);
        first_window.apply_runtime(&nebula_settings::RuntimeSettings::load());
        assert!(first_window.order == SidebarTabOrder::Manual, "热应用不能覆盖刚保存的手动排序");

        // 固定旧修改时间，无须 sleep，就能识别相同模式是否仍然重写了文件。
        let path = nebula_settings::settings_path();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .expect("打开排序设置文件失败")
            .set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
            .expect("设置排序文件的测试修改时间失败");
        let before = std::fs::metadata(&path).and_then(|meta| meta.modified()).unwrap();
        first_window.set_order(SidebarTabOrder::Manual);
        let after = std::fs::metadata(&path).and_then(|meta| meta.modified()).unwrap();
        assert_eq!(before, after, "已保存的模式相同时不得重复写盘");
    }

    #[cfg(feature = "gpui-test-support")]
    #[test]
    fn sidebar_grouping_rechecks_saved_mode_without_rewriting_unchanged_settings() {
        let _settings_lock = crate::gpui_shell::settings_fixture::lock_theme_studio();
        let _settings_bytes = crate::gpui_shell::settings_fixture::SettingsBytesGuard::capture();
        nebula_settings::persist_keys(&[("sidebar_grouping", "project".into())])
            .expect("准备侧栏分组设置失败");
        let runtime = nebula_settings::RuntimeSettings::load();
        let mut first_window = SidebarTabLayout::from_runtime(&runtime);
        let mut second_window = SidebarTabLayout::from_runtime(&runtime);
        let collapsed = vec!["dir:/project".to_owned()];
        first_window.restore_collapsed_keys(&collapsed);

        // 第二扇窗口修改共享分组后，第一扇窗口重新点选当前分组仍须写回磁盘并保留折叠。
        second_window.set_grouping(SidebarGrouping::Shell);
        assert_eq!(
            nebula_settings::RuntimeSettings::load().sidebar_grouping,
            nebula_settings::SidebarGroupingMode::Shell,
        );
        first_window.set_grouping(SidebarGrouping::Project);
        first_window.apply_runtime(&nebula_settings::RuntimeSettings::load());
        assert_eq!(first_window.grouping, SidebarGrouping::Project, "热应用不能覆盖刚保存的分组");
        assert_eq!(first_window.collapsed_keys(), collapsed, "同分组重选不得清空已有折叠状态");

        // 已保存分组相同时不得重复写盘。
        let path = nebula_settings::settings_path();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .expect("打开分组设置文件失败")
            .set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
            .expect("设置分组文件的测试修改时间失败");
        let before = std::fs::metadata(&path).and_then(|meta| meta.modified()).unwrap();
        first_window.set_grouping(SidebarGrouping::Project);
        let after = std::fs::metadata(&path).and_then(|meta| meta.modified()).unwrap();
        assert_eq!(before, after, "已保存的分组相同时不得重复写盘");
    }

    #[test]
    fn sidebar_settings_hot_reload_preserves_folds_until_grouping_changes() {
        let mut runtime =
            nebula_settings::RuntimeSettings::from_raw(&nebula_settings::RawSettings::from_text(
                "sidebar_grouping=project\nsidebar_tab_order=manual\n",
            ));
        let mut layout = SidebarTabLayout::from_runtime(&runtime);
        let collapsed = vec!["dir:/project".to_owned()];
        layout.restore_collapsed_keys(&collapsed);

        // 无关设置及排序改变不能清掉用户手动折叠的项目。
        runtime.sidebar_width += 1.0;
        runtime.sidebar_tab_order = nebula_settings::SidebarTabOrderMode::Recent;
        layout.apply_runtime(&runtime);
        assert_eq!(layout.grouping, SidebarGrouping::Project);
        assert!(layout.order == SidebarTabOrder::Recent);
        assert_eq!(layout.collapsed_keys(), collapsed);

        // 分组语义变为 Shell 后，项目键不应留到下一次切回项目模式。
        runtime.sidebar_grouping = nebula_settings::SidebarGroupingMode::Shell;
        layout.apply_runtime(&runtime);
        assert_eq!(layout.grouping, SidebarGrouping::Shell);
        assert!(layout.collapsed_keys().is_empty());
    }

    #[test]
    fn sidebar_settings_hot_reload_restores_factory_modes() {
        let runtime =
            nebula_settings::RuntimeSettings::from_raw(&nebula_settings::RawSettings::from_text(
                "sidebar_grouping=shell\nsidebar_tab_order=manual\n",
            ));
        let mut layout = SidebarTabLayout::from_runtime(&runtime);
        layout.restore_collapsed_keys(&["shell:PWSH".into()]);
        let defaults =
            nebula_settings::RuntimeSettings::from_raw(&nebula_settings::RawSettings::default());

        // 重置后立即应用默认模式，不能等到重建窗口才更新。
        layout.apply_runtime(&defaults);
        assert_eq!(layout.grouping, SidebarGrouping::None);
        assert!(layout.order == SidebarTabOrder::Created);
        assert!(layout.collapsed_keys().is_empty());
    }

    #[test]
    fn grouped_rows_keep_tab_indices_and_allow_drag_only_within_the_group() {
        let shell = |name: &str| TabGroup::Shell(name.to_owned());
        let rows = SidebarTabRows::grouped(
            [shell("BASH"), shell("ZSH"), shell("BASH")].into_iter().enumerate(),
            &BTreeSet::new(),
        );
        assert_eq!(rows.len(), 5);
        assert_eq!(
            rows.row(0),
            Some(SidebarTabRow::Group { group: shell("BASH"), count: 2, collapsed: false })
        );
        assert_eq!(rows.row(1), Some(SidebarTabRow::Tab(0)));
        assert_eq!(rows.row(2), Some(SidebarTabRow::Tab(2)));
        assert_eq!(rows.index_of(1), Some(4));
        assert_eq!(rows.group_span(2), Some((2, 1..3)));

        let drag = TabDrag {
            source: 0,
            cross_window: None,
            cross_window_target: None,
            press_x: 0.0,
            press_y: 0.0,
            axis: TabDragAxis::Vertical,
            pitch: 32.0,
            offset: 320.0,
            active: true,
            force_tear_out: false,
            dock: None,
        };
        assert_eq!(NebulaWorkspace::sidebar_drag_slot(&drag, &rows), 2);
        assert_eq!(NebulaWorkspace::sidebar_drag_slot(&drag, &SidebarTabRows::Flat(4)), 3);
    }

    #[test]
    fn recently_used_order_preserves_tab_identity_and_collapsed_rows_reveal_the_group() {
        let now = Instant::now();
        let ago = now - Duration::from_secs(1);
        let tabs = [
            TabMeta { sidebar_created: Some(ago), ..Default::default() },
            TabMeta {
                sidebar_created: Some(now),
                sidebar_selected: Some(now),
                ..Default::default()
            },
            TabMeta {
                sidebar_created: Some(now),
                sidebar_selected: Some(ago),
                ..Default::default()
            },
        ];
        let mut order = [0, 1, 2];
        SidebarTabOrder::Recent.sort(&mut order, &tabs);
        assert_eq!(order, [1, 2, 0]);
        let shell = |name: &str| TabGroup::Shell(name.to_owned());
        let rows = SidebarTabRows::grouped(
            order.into_iter().map(|ix| (ix, shell(if ix == 0 { "BASH" } else { "ZSH" }))),
            &[shell("ZSH")].into_iter().collect(),
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.reveal_index_of(1), Some(0));
        assert_eq!(rows.reveal_index_of(2), Some(0));
        assert_eq!(rows.index_of(2), None);
        assert_eq!(rows.index_of(0), Some(2));
        SidebarTabOrder::Created.sort(&mut order, &tabs);
        assert_eq!(order, [0, 1, 2]);
    }

    #[test]
    fn equal_directory_names_do_not_merge_different_projects_or_wsl_guests() {
        let rows = SidebarTabRows::grouped(
            [
                TabGroup::Directory { path: "/one/app".to_owned(), distro: None },
                TabGroup::Directory { path: "/two/app".to_owned(), distro: None },
                TabGroup::Directory {
                    path: "/one/app".to_owned(),
                    distro: Some("Ubuntu".to_owned()),
                },
            ]
            .into_iter()
            .enumerate(),
            &BTreeSet::new(),
        );
        assert_eq!(rows.len(), 6);
        let (_, group) = rows.group_span(0).unwrap();
        assert!(!group.contains(&rows.index_of(1).unwrap()));
        assert!(!group.contains(&rows.index_of(2).unwrap()));
    }
}
