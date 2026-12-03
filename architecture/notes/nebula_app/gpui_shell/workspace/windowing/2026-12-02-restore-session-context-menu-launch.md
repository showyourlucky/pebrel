# Restore the previous session when a context-menu launch names a directory (`--restore-session`)

## Status

Implemented on top of `v2.6.7`. The Windows context menu still has to list the flag, so the default
behavior is unchanged.

## Context

Explorer's "Open in Pebrel" verb is `pebrel.exe --gpui --working-directory "%V"`
(`scripts/installer.iss`). A launch that names a directory has always meant "open exactly this
directory", so the first window starts one fresh tab instead of replaying the previous workspace;
[`2026-11-11-directory-launch-window-size.md`](2026-11-11-directory-launch-window-size.md) keeps the
same trade-off in its rejected alternatives. Users still read the result as "session restore is
broken", so the caller needs a way to say "and I also want the last session".

## Evidence

- Launch intent has one entry point: `initial_startup(cwd, command, fresh_window)`
  (`nebula_app/src/gpui_shell/workspace/windowing/startup.rs`). `cwd.is_some()` falls straight
  through to `WorkspaceStartup::NewTerminal`.
- The first-window consumer is `NebulaWorkspace::new` (`nebula_app/src/gpui_shell/workspace.rs`;
  `RestoreOrDefault` is the arm that replays a session). Restore itself is complete:
  `try_restore_session` reuses tab order, custom names, colors, split trees, per-pane working
  directories, launch identity and AI sessions.
- Window geometry follows only registered intents (`windowing/startup_geometry.rs`,
  `load_restore_from`), so a new intent that is not added there loses the previous size.
- The directory argument is quote sensitive: `--working-directory "%V"` arrives as `D:"` at a drive
  root because the trailing backslash eats its closing quote, so a new flag has to precede it in the
  registry command (`cli.rs::repair_context_menu_dir`, `scripts/tests/installer.tests.ps1`).
- A resident instance takes the directory through ATTACH plus `tab.new` before any of this runs
  (`main.rs::try_hand_over_to_resident`).

## Decision

Add an opt-in global flag `--restore-session` (off by default, conflicts with `--daemon`,
`--ref_test` and the legacy shell). It wraps the resolved launch intent through
`with_restore(startup, fresh_window, explicit_command, restore_session)`:

- off (default): the resulting intent is byte-for-byte what the caller resolved before.
- on: wrap the intent in `WorkspaceStartup::RestoreThen(Box<WorkspaceStartup>)`. The first
  window runs `try_restore_session` and then applies the inner intent, so the requested
  directory or shell becomes one extra active tab. When restore is unavailable (setting off,
  empty snapshot, crash breaker) it degrades to the inner intent alone.
- The wrapper has one layer only: an already wrapped intent is returned unchanged, and
  `RestoreOrDefault` is reused as-is instead of being wrapped, so one session is never
  replayed twice.
- `-e/--command` and `--hold` still win; both are explicit new-work intents. `--shell <id>`
  only swaps the shell, so it stays combinable with the restore (clap keeps it exclusive
  with `-e`).
- Window geometry replays only when the restore actually runs: `load_restore` takes the
  already-sampled `restore_session` setting and `effective_startup` unfolds the wrapper when
  restore is off, so a user who disabled session restore is not moved to the previous
  position.
## Rejected alternatives

- Make the Explorer verb restore by default: it changes what every right-click means and hands
  users a dozen tabs and PTYs they did not ask for.
- Rewrite the first restored tab's working directory to the requested one: it breaks "the last
  session comes back exactly as it was" and silently deletes a tab the user had.
- Restore only and drop the directory argument: right-click then looks like it did nothing.
- Reuse `--new-instance`: a separate instance never reads or writes the automatic workspace
  (`session_storage.rs`), which is the opposite semantic.
- Read a hidden process-level switch instead of a CLI flag: the caller (the registry command) could
  not express the intent, and it would be invisible to tests and `--help`.

## Consequences

- The context menu only restores once the installer or the user puts `--restore-session` into the
  registry command, ahead of `--working-directory`; changing only this code does nothing visible.
- Restore and the extra tab happen in the cold first window. A resident instance still takes ATTACH
  plus a new tab, because replaying a live window would duplicate its sessions.
- The legacy winit shell (`legacy-shell` feature) does not recognize the intent and stays as it is.

## Validation

- `gpui_shell::workspace::windowing::startup::startup_tests::restore_session_flag_wraps_the_requested_startup_in_a_restore_step`
  (off, with a directory, without a directory, `--hold`, `-e`, `--shell`, single wrapper layer).
- `gpui_shell::workspace::windowing::startup_geometry::tests::restore_session_geometry_follows_the_restore_setting`
  (position replayed with the setting on, size only with it off).
- `cli::restore_launch::tests::restore_session_is_opt_in_and_cannot_combine_with_a_daemon_launch`
  (default value, coexistence with `--working-directory` and `--shell`, conflict with `--daemon`).
- `cargo check -p nebula` and `cargo test -p nebula --bin pebrel restore_session`.

## Supersedes

None. It exists beside
[`2026-11-11-directory-launch-window-size.md`](2026-11-11-directory-launch-window-size.md): that note
records "no restore by default", this one adds the explicit opt-in next to it.

## Revisit when

The installer writes the flag into the default context menu, or the menu starts reading a user
setting; and when session restore is widened past the single-window boundary.
