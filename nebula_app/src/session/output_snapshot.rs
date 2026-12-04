//! 本机终端输出快照的持久化存储（独立于 `session.json`，不污染共享工作区导出）。

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nebula_terminal::term::grid_content::Scrollback;
use serde::Deserialize;

/// 单个 pane 落盘时的内存快照上限（512 KiB）。
pub(crate) const MAX_PANE_OUTPUT_BYTES: usize = 512 * 1024;

/// 整个 `session-output.json` 文件的字节上限（16 MiB），防止极端多标签写爆磁盘。
const MAX_ARCHIVE_BYTES: usize = 16 * 1024 * 1024;

const ARCHIVE_VERSION: u32 = 1;

/// 上次成功落盘的内容指纹，用于在 1 Hz 自动保存时跳过无变化的重复写盘。
static LAST_WRITTEN_HASH: Mutex<Option<(u64, u64)>> = Mutex::new(None);

#[derive(Deserialize)]
struct OutputArchive {
    version: u32,
    layout_hash: u64,
    panes: BTreeMap<String, Scrollback>,
}

/// 生成与 `session.json` 中 tab / pane 顺序一一对应的本机输出键。
pub(crate) fn pane_key(tab_ix: usize, pane_ix: usize) -> String {
    format!("{tab_ix}:{pane_ix}")
}

/// 解析与 `session.json` 同源的本机输出快照路径（自动继承普通/管理员存储隔离）。
fn archive_path() -> io::Result<PathBuf> {
    Ok(crate::platform::session_storage::path()?.with_file_name("session-output.json"))
}

/// 读取上次保存的本机终端输出快照；文件不存在、损坏、缺少或与当前会话结构指纹不匹配时返回空映射，不阻断启动。
pub(crate) fn load(expected_layout_hash: u64) -> BTreeMap<String, Scrollback> {
    let Ok(path) = archive_path() else {
        return BTreeMap::new();
    };
    let panes = load_from(&path, expected_layout_hash);
    if !panes.is_empty() {
        log::info!("已从 {} 加载 {} 个终端输出快照", path.display(), panes.len());
    }
    panes
}

fn load_from(path: &Path, expected_layout_hash: u64) -> BTreeMap<String, Scrollback> {
    let Ok(bytes) = std::fs::read(path) else {
        return BTreeMap::new();
    };
    if bytes.len() > MAX_ARCHIVE_BYTES {
        log::warn!("本机终端输出快照超过上限（{} 字节），已忽略", bytes.len());
        return BTreeMap::new();
    }
    match serde_json::from_slice::<OutputArchive>(&bytes) {
        Ok(archive) if archive.version == ARCHIVE_VERSION => {
            if archive.layout_hash != expected_layout_hash {
                log::warn!(
                    "本机终端输出快照结构指纹不匹配（归档={:#x}，当前={expected_layout_hash:#x}），已跳过恢复以避免标签串台",
                    archive.layout_hash
                );
                return BTreeMap::new();
            }
            if let Ok(mut guard) = LAST_WRITTEN_HASH.lock() {
                *guard = Some(fnv1a_128(&bytes));
            }
            archive.panes
        },
        Ok(_) => BTreeMap::new(),
        Err(error) => {
            log::warn!("解析本机终端输出快照失败，已忽略: {error}");
            BTreeMap::new()
        },
    }
}

/// 原子保存当前所有窗口的终端输出快照；内容未变时跳过写盘，空映射时清理旧文件。
pub(crate) fn save(panes: BTreeMap<String, Scrollback>, layout_hash: u64) {
    let Ok(path) = archive_path() else {
        return;
    };
    let count = panes.len();
    match save_to(&path, panes, layout_hash) {
        Ok(true) => log::info!("已保存 {} 个终端输出快照到 {}", count, path.display()),
        Ok(false) => {},
        Err(error) => log::warn!("保存本机终端输出快照失败: {error}"),
    }
}

fn save_to(
    path: &Path,
    panes: BTreeMap<String, Scrollback>,
    layout_hash: u64,
) -> io::Result<bool> {
    if panes.is_empty() {
        clear_at(path);
        return Ok(false);
    }
    let bytes = encode_bounded(panes, layout_hash)?;
    let hash = fnv1a_128(&bytes);
    if LAST_WRITTEN_HASH.lock().ok().is_some_and(|guard| *guard == Some(hash)) && path.exists() {
        return Ok(false);
    }
    crate::atomic_file::write(path, &bytes)?;
    if let Ok(mut guard) = LAST_WRITTEN_HASH.lock() {
        *guard = Some(hash);
    }
    Ok(true)
}

fn clear_at(path: &Path) {
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    if let Ok(mut guard) = LAST_WRITTEN_HASH.lock() {
        *guard = None;
    }
}

/// 序列化输出归档；若总体超过 16 MiB，按数值顺序（tab_ix, pane_ix）裁掉最早的条目，
/// 单遍序列化避免极端多标签时在主线程反复全量编码。
fn encode_bounded(panes: BTreeMap<String, Scrollback>, layout_hash: u64) -> io::Result<Vec<u8>> {
    encode_bounded_with_limit(panes, layout_hash, MAX_ARCHIVE_BYTES)
}

fn parse_pane_key(key: &str) -> (usize, usize) {
    key.split_once(':')
        .and_then(|(tab, pane)| Some((tab.parse().ok()?, pane.parse().ok()?)))
        .unwrap_or((usize::MAX, usize::MAX))
}

fn encode_bounded_with_limit(
    panes: BTreeMap<String, Scrollback>,
    layout_hash: u64,
    max_bytes: usize,
) -> io::Result<Vec<u8>> {
    let mut entries: Vec<(String, Scrollback)> = panes.into_iter().collect();
    entries.sort_by_key(|(key, _)| parse_pane_key(key));

    // 逐条序列化一次，从最新（尾部）往前挑出能装进预算的条目，自然淘汰最早的条目。
    let header = format!(r#"{{"version":{ARCHIVE_VERSION},"layout_hash":{layout_hash},"panes":{{"#);
    let footer = b"}}";
    let mut encoded_entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(entries.len());
    for (key, scrollback) in entries {
        let key_json = serde_json::to_vec(&key).map_err(io::Error::other)?;
        let val_json = serde_json::to_vec(&scrollback).map_err(io::Error::other)?;
        encoded_entries.push((key_json, val_json));
    }

    let mut used = header.len() + footer.len();
    let mut keep_start = encoded_entries.len();
    for (index, (key_json, val_json)) in encoded_entries.iter().enumerate().rev() {
        let comma = usize::from(keep_start < encoded_entries.len());
        let entry_len = comma + key_json.len() + 1 + val_json.len();
        if used.saturating_add(entry_len) > max_bytes {
            break;
        }
        used += entry_len;
        keep_start = index;
    }

    let mut bytes = Vec::with_capacity(used);
    bytes.extend_from_slice(header.as_bytes());
    for (i, (key_json, val_json)) in encoded_entries[keep_start..].iter().enumerate() {
        if i > 0 {
            bytes.push(b',');
        }
        bytes.extend_from_slice(key_json);
        bytes.push(b':');
        bytes.extend_from_slice(val_json);
    }
    bytes.extend_from_slice(footer);
    Ok(bytes)
}

fn fnv1a_128(bytes: &[u8]) -> (u64, u64) {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for (index, &byte) in bytes.iter().enumerate() {
        h1 ^= u64::from(byte);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= u64::from(byte).wrapping_add((index as u64).wrapping_mul(31));
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    (h1, h2)
}

#[cfg(test)]
mod tests {
    use nebula_terminal::event::VoidListener;
    use nebula_terminal::grid::Dimensions;
    use nebula_terminal::term::{Config, Term};
    use nebula_terminal::vte::ansi::{Processor, StdSyncHandler};

    use super::*;

    struct Size;
    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            16
        }
        fn screen_lines(&self) -> usize {
            6
        }
        fn columns(&self) -> usize {
            32
        }
    }

    #[test]
    fn output_snapshot_round_trips_and_clears_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-output.json");

        let mut term = Term::new(Config::default(), &Size, VoidListener);
        let mut parser = Processor::<StdSyncHandler>::default();
        parser.advance(&mut term, b"C:>echo hello\r\nhello\r\n");
        let snapshot = term.capture_screen_scrollback(MAX_PANE_OUTPUT_BYTES).unwrap();

        let panes = BTreeMap::from([(pane_key(0, 0), snapshot)]);
        assert!(save_to(&path, panes, 0x1234).unwrap());
        assert!(path.exists());

        // 结构指纹不匹配时必须拒绝加载，防止崩溃窗口期输出错配到错误标签。
        assert!(load_from(&path, 0x9999).is_empty());

        let loaded = load_from(&path, 0x1234);
        assert!(loaded.contains_key("0:0"));

        // 缺少 layout_hash 的归档必须拒绝加载，防止未经校验的输出串台。
        std::fs::write(&path, r#"{"version":1,"panes":{}}"#).unwrap();
        assert!(load_from(&path, 0x1234).is_empty());

        assert!(!save_to(&path, BTreeMap::new(), 0).unwrap());
        assert!(!path.exists());
    }

    #[test]
    fn encode_bounded_evicts_oldest_numeric_pane_first() {
        let make_snapshot = |text: &[u8]| {
            let mut term = Term::new(Config::default(), &Size, VoidListener);
            let mut parser = Processor::<StdSyncHandler>::default();
            parser.advance(&mut term, text);
            term.capture_screen_scrollback(MAX_PANE_OUTPUT_BYTES).unwrap()
        };

        let s2 = make_snapshot(b"tab-2\r\n");
        let s10 = make_snapshot(b"tab-10\r\n");
        let single_bytes = encode_bounded_with_limit(
            BTreeMap::from([(pane_key(10, 0), s10.clone())]),
            0xabcd,
            usize::MAX,
        )
        .unwrap();

        // 预算仅够容纳 1 条时，应按数值序淘汰更早的 "2:0" 并保留 "10:0"（而非按字符串字典序淘汰 "10:0"）。
        let panes = BTreeMap::from([(pane_key(2, 0), s2), (pane_key(10, 0), s10)]);
        let encoded = encode_bounded_with_limit(panes, 0xabcd, single_bytes.len()).unwrap();
        let archive: OutputArchive = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(archive.layout_hash, 0xabcd);
        assert!(!archive.panes.contains_key("2:0"));
        assert!(archive.panes.contains_key("10:0"));
    }
}
