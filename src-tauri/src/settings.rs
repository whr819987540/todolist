//! 应用设置，保存在数据根目录下的 `.settings.json`。
//!
//! 工作区只认子目录，这个文件不会被当成工作区。

use crate::store::{atomic_write, check_component, strip_bom, PROJECT_SEP};
use chrono::Local;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub const SETTINGS_FILE: &str = ".settings.json";

/// 编辑区自定义背景色的默认值：豆沙绿
const DEFAULT_CUSTOM_COLOR: &str = "#c7edcc";

/// 快速记录默认存到的工作区和项目，不在时第一次保存时自动建
pub const DEFAULT_QUICK_WORKSPACE: &str = "收件箱";
pub const DEFAULT_QUICK_PROJECT: &str = "快速记录";

/// 定时保存的可调范围（秒）：1 秒到 1 小时；前端 settings.tsx 的 SAVE_DELAY_LIMITS 与此一致
pub const SAVE_DELAY_RANGE: RangeInclusive<u32> = 1..=3600;

/// 自动备份保留几份的可调范围；前端 settings.tsx 的 AUTO_BACKUP_KEEP_LIMITS 与此一致
pub const AUTO_BACKUP_KEEP_RANGE: RangeInclusive<u32> = 1..=100;

/// 快捷键格式如 `Ctrl+Alt+T`，None 表示不使用；文件里缺的字段取默认值
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// 全局快捷键：显示主窗口 / 隐藏到托盘
    pub toggle_shortcut: Option<String>,
    /// 全局快捷键：弹出快速记录小窗
    pub quick_capture_shortcut: Option<String>,
    /// 快速记录存到哪个项目；工作区、项目改名或移动后跟着改，不在了保存时自动建
    #[serde(deserialize_with = "lenient_target")]
    pub quick_capture_target: QuickTarget,
    /// 应用内快捷键（窗口在前台且选中了待办时生效）：标记完成 / 未完成
    pub toggle_done_shortcut: Option<String>,
    /// 应用内快捷键：用默认程序打开选中的待办
    pub open_external_shortcut: Option<String>,
    /// 应用内快捷键：右侧编辑区左右分屏（已经左右分着时合并回一边）
    pub split_right_shortcut: Option<String>,
    /// 应用内快捷键：右侧编辑区上下分屏（已经上下分着时合并回一边）
    pub split_down_shortcut: Option<String>,
    /// 左侧工作区 / 项目 / 待办列表的字号（px）
    pub sidebar_font_size: u32,
    /// 右侧待办正文编辑区的字号（px）
    pub editor_font_size: u32,
    /// 右侧待办编辑区的背景色
    pub editor_background: EditorBackground,
    /// 背景色选「自定义」时用的颜色，`#rrggbb`；选别的背景色时也保留，再选「自定义」还是它
    pub editor_custom_color: String,
    /// auto save 开着时，待办的标题或正文改动后多久自动保存（秒），从第一处未保存的修改算起
    pub save_delay_secs: u32,
    /// auto save：定时保存，以及编辑器失去焦点、窗口失去焦点时立即保存；
    /// 关掉时只在 Ctrl+S、切换待办和从托盘退出时保存
    pub auto_save: bool,
    /// 打开软件时显示首页还是回到上次的位置
    pub startup_view: StartupView,
    /// 开机自启时不显示主窗口，只在托盘里（开机自启本身记在注册表里，见 autostart.rs）
    pub autostart_hidden: bool,
    /// 界面主题：浅色、深色或跟随系统
    pub theme: Theme,
    /// 编辑快捷键（正文里的加粗、标题等）里用户改过的：命令 → 快捷键，None 表示不使用。
    /// 没改过的不记，用前端 editShortcuts.ts 里的默认值
    #[serde(deserialize_with = "lenient_edit_shortcuts")]
    pub edit_shortcuts: BTreeMap<String, Option<String>>,
    /// 每天自动备份待办数据（见 data_backup.rs）
    pub auto_backup: bool,
    /// 自动备份存到的目录；空表示默认的（数据目录旁边的「数据目录名-backups」）
    pub auto_backup_dir: String,
    /// 自动备份保留最近几份，多的删掉最旧的
    pub auto_backup_keep: u32,
    /// 自动备份时同时上传到 WebDAV（那里同样只留最近 auto_backup_keep 份）
    pub auto_backup_webdav: bool,
    /// 启动后和每隔一段时间检查 GitHub 上有没有新版本（见 lib.rs 的「自动更新」）
    pub auto_update: bool,
}

/// 快速记录存到的项目
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickTarget {
    pub workspace: String,
    pub project: String,
}

impl Default for QuickTarget {
    fn default() -> Self {
        Self {
            workspace: DEFAULT_QUICK_WORKSPACE.into(),
            project: DEFAULT_QUICK_PROJECT.into(),
        }
    }
}

/// 手改坏的快速记录目标用默认的，不能连累整个设置文件读不出来
fn lenient_target<'de, D: Deserializer<'de>>(d: D) -> Result<QuickTarget, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).unwrap_or_default())
}

/// 手改坏的编辑快捷键只丢掉坏的那几项，不能连累整个设置文件读不出来
fn lenient_edit_shortcuts<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Option<String>>, D::Error> {
    use serde_json::Value;
    let Value::Object(map) = Value::deserialize(d)? else {
        return Ok(BTreeMap::new());
    };
    Ok(map
        .into_iter()
        .filter_map(|(id, v)| match v {
            Value::Null => Some((id, None)),
            Value::String(s) if !s.trim().is_empty() => Some((id, Some(s.trim().to_string()))),
            _ => None,
        })
        .collect())
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            toggle_shortcut: Some("Ctrl+Alt+T".into()),
            quick_capture_shortcut: Some("Ctrl+Alt+N".into()),
            quick_capture_target: QuickTarget::default(),
            toggle_done_shortcut: Some("Ctrl+Alt+D".into()),
            open_external_shortcut: Some("Ctrl+Alt+O".into()),
            split_right_shortcut: Some("Alt+Shift+Equal".into()),
            split_down_shortcut: Some("Alt+Shift+Minus".into()),
            sidebar_font_size: 14,
            editor_font_size: 15,
            editor_background: EditorBackground::default(),
            editor_custom_color: DEFAULT_CUSTOM_COLOR.into(),
            save_delay_secs: 180,
            auto_save: false,
            startup_view: StartupView::default(),
            autostart_hidden: true,
            theme: Theme::default(),
            edit_shortcuts: BTreeMap::new(),
            auto_backup: true,
            auto_backup_dir: String::new(),
            auto_backup_keep: 10,
            auto_backup_webdav: false,
            auto_update: true,
        }
    }
}

/// 界面主题，窗口标题栏跟着切换
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    Light,
    Dark,
    /// 跟随 Windows 的深浅色设置；认不出的值也按它处理
    #[default]
    #[serde(other)]
    System,
}

/// 打开软件时显示的界面
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StartupView {
    /// 回到上次的位置：侧栏选中的工作区、右侧打开的待办（前端记在数据目录的 `.state.json` 里）
    LastPosition,
    /// 首页；认不出的值也按它处理
    #[default]
    #[serde(other)]
    Home,
}

/// 待办编辑区的背景色，只在浅色模式下区分；深色模式下编辑区总是深色背景
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EditorBackground {
    /// 白色，和界面其他部分一致
    White,
    /// 用户按 RGB 设置的颜色（`editor_custom_color`）
    Custom,
    /// 护眼米色；认不出的值（手改的文件、新版本的备份）也按它处理，免得整个设置文件读不出来
    #[default]
    #[serde(other)]
    Beige,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShortcutAction {
    ToggleWindow,
    QuickCapture,
    ToggleDone,
    OpenExternal,
    SplitRight,
    SplitDown,
}

impl ShortcutAction {
    pub const ALL: [Self; 6] = [
        Self::ToggleWindow,
        Self::QuickCapture,
        Self::ToggleDone,
        Self::OpenExternal,
        Self::SplitRight,
        Self::SplitDown,
    ];
    /// 全局快捷键（在任何程序里都能用，要向系统注册）
    pub const GLOBAL: [Self; 2] = [Self::ToggleWindow, Self::QuickCapture];

    pub fn label(self) -> &'static str {
        match self {
            Self::ToggleWindow => "显示 / 隐藏主窗口",
            Self::QuickCapture => "快速记录",
            Self::ToggleDone => "标记完成 / 未完成",
            Self::OpenExternal => "用默认程序打开",
            Self::SplitRight => "左右分屏",
            Self::SplitDown => "上下分屏",
        }
    }
}

/// 可以单独调字号的区域
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FontArea {
    Sidebar,
    Editor,
}

impl FontArea {
    pub const ALL: [Self; 2] = [Self::Sidebar, Self::Editor];

    /// 可调范围，前端 settings.tsx 的 FONT_LIMITS 与此一致
    pub fn range(self) -> RangeInclusive<u32> {
        match self {
            Self::Sidebar => 12..=20,
            Self::Editor => 12..=32,
        }
    }
}

impl Settings {
    /// 从设置文件（设置备份包里的也是）的内容读出设置：一项一项地读，哪一项类型不对就那一项用默认值，别的照用
    /// （整个一起读的话，一项不对就全读不出来、全部回到默认）。返回读出的设置和有没有读不了的项；
    /// 整个不是 JSON 对象时为 Err
    pub fn from_json(bytes: &[u8]) -> Result<(Settings, bool), String> {
        use serde_json::{Map, Value};
        let Value::Object(fields) = serde_json::from_slice(strip_bom(bytes)).map_err(|e| e.to_string())? else {
            return Err("不是一个 JSON 对象".into());
        };
        let mut good = Map::new();
        let mut bad = false;
        for (key, value) in fields {
            // 只有这一项的对象：别的项按缺的取默认值，读得出来就说明这一项没毛病（不认得的项读的时候本来就不管）
            let alone = Value::Object(Map::from_iter([(key.clone(), value.clone())]));
            if serde_json::from_value::<Settings>(alone).is_ok() {
                good.insert(key, value);
            } else {
                bad = true;
            }
        }
        let settings = serde_json::from_value(Value::Object(good)).map_err(|e| e.to_string())?;
        Ok((settings, bad))
    }

    pub fn shortcut(&self, action: ShortcutAction) -> Option<&str> {
        match action {
            ShortcutAction::ToggleWindow => self.toggle_shortcut.as_deref(),
            ShortcutAction::QuickCapture => self.quick_capture_shortcut.as_deref(),
            ShortcutAction::ToggleDone => self.toggle_done_shortcut.as_deref(),
            ShortcutAction::OpenExternal => self.open_external_shortcut.as_deref(),
            ShortcutAction::SplitRight => self.split_right_shortcut.as_deref(),
            ShortcutAction::SplitDown => self.split_down_shortcut.as_deref(),
        }
    }

    pub fn set_shortcut(&mut self, action: ShortcutAction, shortcut: Option<String>) {
        let slot = match action {
            ShortcutAction::ToggleWindow => &mut self.toggle_shortcut,
            ShortcutAction::QuickCapture => &mut self.quick_capture_shortcut,
            ShortcutAction::ToggleDone => &mut self.toggle_done_shortcut,
            ShortcutAction::OpenExternal => &mut self.open_external_shortcut,
            ShortcutAction::SplitRight => &mut self.split_right_shortcut,
            ShortcutAction::SplitDown => &mut self.split_down_shortcut,
        };
        *slot = shortcut;
    }

    pub fn font_size(&self, area: FontArea) -> u32 {
        match area {
            FontArea::Sidebar => self.sidebar_font_size,
            FontArea::Editor => self.editor_font_size,
        }
    }

    /// 超出范围时取最近的边界值
    pub fn set_font_size(&mut self, area: FontArea, size: u32) {
        let slot = match area {
            FontArea::Sidebar => &mut self.sidebar_font_size,
            FontArea::Editor => &mut self.editor_font_size,
        };
        *slot = size.clamp(*area.range().start(), *area.range().end());
    }

    /// 手改过的设置文件或备份包里，字号、保存间隔可能超出范围，颜色可能写错；
    /// 加快速记录（分屏）之前的设置里，别的快捷键（含改过的编辑快捷键）可能已经设成了快速记录（分屏）的默认按键，
    /// 这时后加的让给它、设为不使用
    pub fn normalize(&mut self) {
        use ShortcutAction::*;
        // 后加的快捷键让给加它之前就有的（以前的设置文件里可能已经用了它的默认按键）：快速记录让给显示 / 隐藏主窗口、
        // 标记完成、用默认程序打开；分屏的两个再让给这些、快速记录和改过的编辑快捷键，上下分屏还让给左右分屏
        let edits: Vec<String> = self.edit_shortcuts.values().flatten().cloned().collect();
        let yields: [(ShortcutAction, &[ShortcutAction], bool); 3] = [
            (QuickCapture, &[ToggleWindow, ToggleDone, OpenExternal], false),
            (SplitRight, &[ToggleWindow, ToggleDone, OpenExternal, QuickCapture], true),
            (SplitDown, &[ToggleWindow, ToggleDone, OpenExternal, QuickCapture, SplitRight], true),
        ];
        for (action, older, to_edits) in yields {
            let Some(mine) = self.shortcut(action).map(str::to_string) else { continue };
            let taken = older.iter().filter_map(|a| self.shortcut(*a)).any(|o| same_keys(o, &mine))
                || (to_edits && edits.iter().any(|e| same_keys(e, &mine)));
            if taken {
                self.set_shortcut(action, None);
            }
        }
        for area in FontArea::ALL {
            self.set_font_size(area, self.font_size(area));
        }
        self.save_delay_secs = self.save_delay_secs.clamp(*SAVE_DELAY_RANGE.start(), *SAVE_DELAY_RANGE.end());
        self.auto_backup_keep =
            self.auto_backup_keep.clamp(*AUTO_BACKUP_KEEP_RANGE.start(), *AUTO_BACKUP_KEEP_RANGE.end());
        self.auto_backup_dir = self.auto_backup_dir.trim().to_string();
        self.editor_custom_color =
            parse_color(&self.editor_custom_color).unwrap_or_else(|| DEFAULT_CUSTOM_COLOR.into());
        // 快速记录存到的项目（可以是子项目：「父项目/子项目」，可以有好几级）照原样记着：可以是外部建的、名字不合新建时
        // 规则的（超过 64 个字、以空格开头），存的时候已有的照原样用、不在的才按新建的规则建（store.rs 的 resolve_place）。
        // 不可能是工作区、项目文件夹的（空的、只有空白、有不能用的字符、`.` 开头的）用默认的
        let t = &self.quick_capture_target;
        if !place_name_ok(&t.workspace) || !t.project.split(PROJECT_SEP).all(place_name_ok) {
            self.quick_capture_target = QuickTarget::default();
        }
    }
}

/// 能不能是工作区、项目文件夹的名字（宽松：只看会不会出错、是不是根本不可能，新建时的规则见 store.rs 的 normalize_name）
fn place_name_ok(name: &str) -> bool {
    check_component(name, "").is_ok() && !name.starts_with('.') && !name.trim().is_empty()
}

/// 两个快捷键是不是同一组按键：不分大小写、修饰键的顺序，`KeyN` 和 `N`、`Digit1` 和 `1` 算一样
fn same_keys(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let mut parts: Vec<String> = s
            .split('+')
            .map(|p| {
                let p = p.trim().to_ascii_uppercase();
                let p = if p == "CONTROL" { "CTRL".to_string() } else { p };
                match (p.strip_prefix("KEY"), p.strip_prefix("DIGIT")) {
                    (Some(k), _) if k.len() == 1 => k.to_string(),
                    (_, Some(d)) if d.len() == 1 => d.to_string(),
                    _ => p,
                }
            })
            .collect();
        parts.sort();
        parts
    };
    norm(a) == norm(b)
}

/// 认 `#rrggbb`（不区分大小写，`#` 可省略），统一成小写的 `#rrggbb`
pub fn parse_color(text: &str) -> Option<String> {
    let hex = text.trim().trim_start_matches('#');
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| format!("#{}", hex.to_ascii_lowercase()))
}

/// 手改坏了的设置文件 path 留一份副本（文件名后面加 `.broken-年月日时分秒`），再换成读出来的 settings。
/// 副本留不下来时不换，原文件不动（之后在软件里改设置时才会换掉）
fn keep_broken_copy(path: &Path, settings: &Settings) {
    let copy = path.with_file_name(format!("{SETTINGS_FILE}.broken-{}", Local::now().format("%Y%m%d%H%M%S")));
    if fs::copy(path, &copy).is_ok() {
        if let Ok(json) = serde_json::to_vec_pretty(settings) {
            let _ = atomic_write(path, &json);
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
    current: Mutex<Settings>,
}

impl SettingsStore {
    /// 读数据目录里的设置文件。没有（第一次用）、读不了（被别的程序占着等）、是空的时用默认设置，不动文件。
    /// 手改坏了的：坏的那几项（类型不对；整个读不出来时是全部）用默认值，别的照用（见 Settings::from_json），
    /// 原文件留一份副本 `.settings.json.broken-时间`（同 .todos.json 损坏时），再把读出来的写回去，下次启动不再留一份
    pub fn load(root: &Path) -> Self {
        let path = root.join(SETTINGS_FILE);
        let bytes = fs::read(&path).ok().filter(|b| !String::from_utf8_lossy(strip_bom(b)).trim().is_empty());
        let (mut current, bad) = match &bytes {
            Some(b) => Settings::from_json(b).unwrap_or_else(|_| (Settings::default(), true)),
            None => (Settings::default(), false),
        };
        current.normalize();
        if bad {
            keep_broken_copy(&path, &current);
        }
        Self {
            path,
            current: Mutex::new(current),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Settings> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> Settings {
        self.lock().clone()
    }

    pub fn save(&self, mut next: Settings) -> Result<(), String> {
        next.normalize();
        let mut cur = self.lock();
        let json = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
        atomic_write(&self.path, &json).map_err(|e| format!("保存设置失败：{e}"))?;
        *cur = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("todolist-settings-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_fields_use_defaults() {
        let tmp = TempRoot::new("missing");
        // 加字号之前的设置文件
        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"toggleShortcut":"Ctrl+Alt+Y"}"#).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"));
        assert_eq!(s.font_size(FontArea::Sidebar), 14);
        assert_eq!(s.font_size(FontArea::Editor), 15);
        assert_eq!(s.editor_background, EditorBackground::Beige);
        assert_eq!(s.editor_custom_color, DEFAULT_CUSTOM_COLOR);
        assert_eq!(s.save_delay_secs, 180);
        assert!(!s.auto_save);
        assert_eq!(s.startup_view, StartupView::Home);
        assert!(s.autostart_hidden);
        assert_eq!(s.theme, Theme::System);
        assert_eq!(s.quick_capture_shortcut.as_deref(), Some("Ctrl+Alt+N"));
        assert_eq!(s.quick_capture_target, QuickTarget::default());
        // 加自动更新之前的设置文件：照样自动检查更新
        assert!(s.auto_update);
    }

    #[test]
    fn quick_capture_shortcut_yields_to_existing_ones() {
        let tmp = TempRoot::new("quick-key");
        // 加快速记录之前，显示 / 隐藏主窗口已经改成了 Ctrl+Alt+N（写法不同也算）
        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"toggleShortcut":"alt+ctrl+KeyN"}"#).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.toggle_shortcut.as_deref(), Some("alt+ctrl+KeyN"));
        assert_eq!(s.quick_capture_shortcut, None);
        // 标记完成、用默认程序打开已经是 Ctrl+Alt+N 的也一样（备份包恢复时同样经过 normalize）
        for field in ["toggleDoneShortcut", "openExternalShortcut"] {
            let json = format!(r#"{{"toggleShortcut":"Ctrl+Alt+Y","{field}":"Ctrl+Alt+N"}}"#);
            fs::write(tmp.0.join(SETTINGS_FILE), json).unwrap();
            let s = SettingsStore::load(&tmp.0).get();
            assert_eq!(s.quick_capture_shortcut, None, "{field}");
            assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"), "{field}");
            let kept = if field == "toggleDoneShortcut" { &s.toggle_done_shortcut } else { &s.open_external_shortcut };
            assert_eq!(kept.as_deref(), Some("Ctrl+Alt+N"), "{field}");
        }
        // 不重复时照常用默认的
        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"toggleShortcut":"Ctrl+Alt+Y"}"#).unwrap();
        assert_eq!(SettingsStore::load(&tmp.0).get().quick_capture_shortcut.as_deref(), Some("Ctrl+Alt+N"));
        assert!(same_keys("Ctrl+Shift+1", "shift+control+Digit1"));
        assert!(!same_keys("Ctrl+Alt+N", "Ctrl+N"));
    }

    #[test]
    fn split_shortcuts_default_and_yield_to_existing_ones() {
        let tmp = TempRoot::new("split-keys");
        // 加分屏之前的设置文件：照常用默认的
        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"toggleShortcut":"Ctrl+Alt+Y"}"#).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.split_right_shortcut.as_deref(), Some("Alt+Shift+Equal"));
        assert_eq!(s.split_down_shortcut.as_deref(), Some("Alt+Shift+Minus"));
        // 以前已经把别的快捷键、编辑快捷键设成了分屏的默认按键（写法不同也算）：分屏让给它，设为不使用
        fs::write(
            tmp.0.join(SETTINGS_FILE),
            br#"{"toggleDoneShortcut":"shift+alt+Equal","editShortcuts":{"strike":"Alt+Shift+Minus"}}"#,
        )
        .unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.toggle_done_shortcut.as_deref(), Some("shift+alt+Equal"));
        assert_eq!(s.split_right_shortcut, None);
        assert_eq!(s.split_down_shortcut, None);
        // 改过、存过的照原样读出来
        let store = SettingsStore::load(&tmp.0);
        let mut next = store.get();
        next.toggle_done_shortcut = Some("Ctrl+Alt+D".into());
        next.split_right_shortcut = Some("Ctrl+Alt+Backslash".into());
        store.save(next).unwrap();
        assert_eq!(SettingsStore::load(&tmp.0).get().split_right_shortcut.as_deref(), Some("Ctrl+Alt+Backslash"));
        assert_eq!(ShortcutAction::SplitDown.label(), "上下分屏");
        // 让给快速记录；手改成两个分屏用同一组按键的，上下分屏让给左右分屏
        fs::write(
            tmp.0.join(SETTINGS_FILE),
            br#"{"quickCaptureShortcut":"Alt+Shift+Equal","splitDownShortcut":"Ctrl+Alt+K","splitRightShortcut":"ctrl+alt+K"}"#,
        )
        .unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.quick_capture_shortcut.as_deref(), Some("Alt+Shift+Equal"));
        assert_eq!(s.split_right_shortcut.as_deref(), Some("ctrl+alt+K"));
        assert_eq!(s.split_down_shortcut, None);
        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"quickCaptureShortcut":"Alt+Shift+Equal"}"#).unwrap();
        assert_eq!(SettingsStore::load(&tmp.0).get().split_right_shortcut, None);
    }

    #[test]
    fn quick_capture_target_roundtrip_and_bad_values() {
        let tmp = TempRoot::new("quick");
        let store = SettingsStore::load(&tmp.0);
        let mut next = store.get();
        next.quick_capture_target = QuickTarget { workspace: "工作".into(), project: "灵感".into() };
        next.quick_capture_shortcut = None;
        store.save(next).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.quick_capture_target, QuickTarget { workspace: "工作".into(), project: "灵感".into() });
        assert_eq!(s.quick_capture_shortcut, None);

        // 可以存到子项目里，好几级的也行
        let mut next = store.get();
        next.quick_capture_target = QuickTarget { workspace: "工作".into(), project: "需求/前端".into() };
        store.save(next).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.quick_capture_target, QuickTarget { workspace: "工作".into(), project: "需求/前端".into() });
        let mut next = store.get();
        next.quick_capture_target = QuickTarget { workspace: "工作".into(), project: "需求/前端/组件".into() };
        store.save(next).unwrap();
        assert_eq!(SettingsStore::load(&tmp.0).get().quick_capture_target.project, "需求/前端/组件");

        // 外部建的项目名字可能不合新建时的规则（超过 64 个字、以空格开头）：照原样记着，不换回默认的
        // （存的时候已有的照原样用，不在的才按新建的规则建，见 store.rs 的 resolve_place）
        let long = "长".repeat(70);
        for target in [
            QuickTarget { workspace: "工作".into(), project: long.clone() },
            QuickTarget { workspace: " 外部".into(), project: format!("需求/ 前端/{long}") },
            QuickTarget { workspace: long.clone(), project: "快速记录".into() },
        ] {
            let mut next = store.get();
            next.quick_capture_target = target.clone();
            store.save(next).unwrap();
            assert_eq!(store.get().quick_capture_target, target);
            assert_eq!(SettingsStore::load(&tmp.0).get().quick_capture_target, target);
        }

        // 手改坏的、不可能是文件夹名字的用默认的，别的设置照常读出来
        for bad in [
            r#""收件箱""#,
            r#"{"workspace":"a/b","project":"x"}"#,
            r#"{"workspace":"w"}"#,
            r#"{"workspace":"w","project":"a/../c"}"#,
            r#"{"workspace":"w","project":"a//b"}"#,
            r#"{"workspace":"w","project":"a/ /b"}"#,
            r#"{"workspace":"","project":"x"}"#,
            r#"{"workspace":".recycle","project":"x"}"#,
            r#"{"workspace":"w","project":"a/.assets"}"#,
            r#"{"workspace":"w","project":"a\u0007"}"#,
        ] {
            let json = format!(r#"{{"toggleShortcut":"Ctrl+Alt+Y","quickCaptureTarget":{bad}}}"#);
            fs::write(tmp.0.join(SETTINGS_FILE), json).unwrap();
            let s = SettingsStore::load(&tmp.0).get();
            assert_eq!(s.quick_capture_target, QuickTarget::default(), "{bad}");
            assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"));
        }
    }

    #[test]
    fn theme_roundtrip_and_bad_values() {
        let tmp = TempRoot::new("theme");
        let store = SettingsStore::load(&tmp.0);
        let mut next = store.get();
        next.theme = Theme::Dark;
        store.save(next).unwrap();
        let text = fs::read_to_string(tmp.0.join(SETTINGS_FILE)).unwrap();
        assert!(text.contains(r#""theme": "dark""#), "{text}");
        assert_eq!(SettingsStore::load(&tmp.0).get().theme, Theme::Dark);

        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"toggleShortcut":"Ctrl+Alt+Y","theme":"sepia"}"#).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.theme, Theme::System);
        assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"));
    }

    #[test]
    fn startup_view_roundtrip_and_bad_values() {
        let tmp = TempRoot::new("startup");
        let store = SettingsStore::load(&tmp.0);
        let mut next = store.get();
        next.startup_view = StartupView::LastPosition;
        store.save(next).unwrap();
        let text = fs::read_to_string(tmp.0.join(SETTINGS_FILE)).unwrap();
        assert!(text.contains(r#""startupView": "lastPosition""#), "{text}");
        assert_eq!(SettingsStore::load(&tmp.0).get().startup_view, StartupView::LastPosition);

        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"toggleShortcut":"Ctrl+Alt+Y","startupView":"somewhere"}"#).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.startup_view, StartupView::Home);
        assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"));
    }

    #[test]
    fn save_options_roundtrip_and_clamp() {
        let tmp = TempRoot::new("save");
        let store = SettingsStore::load(&tmp.0);
        let mut next = store.get();
        next.auto_save = true;
        next.save_delay_secs = 30;
        store.save(next).unwrap();
        let text = fs::read_to_string(tmp.0.join(SETTINGS_FILE)).unwrap();
        assert!(text.contains(r#""autoSave": true"#), "{text}");
        assert!(text.contains(r#""saveDelaySecs": 30"#), "{text}");
        let s = SettingsStore::load(&tmp.0).get();
        assert!(s.auto_save);
        assert_eq!(s.save_delay_secs, 30);

        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"saveDelaySecs":0}"#).unwrap();
        assert_eq!(SettingsStore::load(&tmp.0).get().save_delay_secs, 1);
        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"saveDelaySecs":99999}"#).unwrap();
        assert_eq!(SettingsStore::load(&tmp.0).get().save_delay_secs, 3600);
    }

    #[test]
    fn editor_background_roundtrip_and_bad_values() {
        let tmp = TempRoot::new("background");
        let store = SettingsStore::load(&tmp.0);
        let mut next = store.get();
        next.editor_background = EditorBackground::Custom;
        next.editor_custom_color = "#FFAA00".into();
        store.save(next).unwrap();
        let text = fs::read_to_string(tmp.0.join(SETTINGS_FILE)).unwrap();
        assert!(text.contains(r#""editorBackground": "custom""#), "{text}");
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.editor_background, EditorBackground::Custom);
        assert_eq!(s.editor_custom_color, "#ffaa00");

        // 认不出的背景色、写错的颜色不能连累其他设置
        fs::write(
            tmp.0.join(SETTINGS_FILE),
            br#"{"toggleShortcut":"Ctrl+Alt+Y","editorBackground":"green","editorCustomColor":"rgb(1,2,3)"}"#,
        )
        .unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.editor_background, EditorBackground::Beige);
        assert_eq!(s.editor_custom_color, DEFAULT_CUSTOM_COLOR);
        assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"));
    }

    #[test]
    fn edit_shortcuts_roundtrip_and_bad_values() {
        let tmp = TempRoot::new("edit-shortcuts");
        let store = SettingsStore::load(&tmp.0);
        assert!(store.get().edit_shortcuts.is_empty());
        let mut next = store.get();
        next.edit_shortcuts.insert("bold".into(), Some("Ctrl+Alt+B".into()));
        next.edit_shortcuts.insert("strike".into(), None);
        store.save(next).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.edit_shortcuts.get("bold"), Some(&Some("Ctrl+Alt+B".to_string())));
        assert_eq!(s.edit_shortcuts.get("strike"), Some(&None));

        // 写坏的项丢掉，其余的和别的设置照常
        fs::write(
            tmp.0.join(SETTINGS_FILE),
            br#"{"toggleShortcut":"Ctrl+Alt+Y","editShortcuts":{"bold":"Ctrl+Alt+B","italic":3,"code":"  ","link":null}}"#,
        )
        .unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"));
        assert_eq!(s.edit_shortcuts.len(), 2);
        assert_eq!(s.edit_shortcuts.get("link"), Some(&None));
        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"toggleShortcut":"Ctrl+Alt+Y","editShortcuts":"oops"}"#).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"));
        assert!(s.edit_shortcuts.is_empty());
    }

    /// 数据目录里留下的设置文件副本（.settings.json.broken-时间）
    fn broken_copies(root: &Path) -> Vec<PathBuf> {
        let prefix = format!("{SETTINGS_FILE}.broken-");
        fs::read_dir(root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .map(|e| e.path())
            .collect()
    }

    /// docs/requirements.md「基础」：设置文件里手改坏的那一项（类型不对）用默认值，别的照用；原文件留一份副本
    #[test]
    fn a_bad_field_keeps_the_others_and_a_copy() {
        let tmp = TempRoot::new("bad-field");
        let original = "\u{feff}{\"toggleShortcut\":\"Ctrl+Alt+Y\",\"sidebarFontSize\":\"大\",\"theme\":\"dark\",\
            \"autoSave\":1,\"editorFontSize\":18,\"quickCaptureShortcut\":null,\"autoBackupKeep\":-3,\"startupView\":\"lastPosition\"}";
        fs::write(tmp.0.join(SETTINGS_FILE), original).unwrap();
        let s = SettingsStore::load(&tmp.0).get();
        assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"));
        assert_eq!(s.theme, Theme::Dark);
        assert_eq!(s.editor_font_size, 18);
        assert_eq!(s.quick_capture_shortcut, None);
        assert_eq!(s.startup_view, StartupView::LastPosition);
        // 坏的几项用默认值
        assert_eq!(s.sidebar_font_size, 14);
        assert!(!s.auto_save);
        assert_eq!(s.auto_backup_keep, 10);
        // 原文件原样留了一份
        let copies = broken_copies(&tmp.0);
        assert_eq!(copies.len(), 1, "{copies:?}");
        assert_eq!(fs::read_to_string(&copies[0]).unwrap(), original);
        // 设置文件换成了能读的（下次启动不再留一份），读出来和这次的一样
        let (saved, bad) = Settings::from_json(&fs::read(tmp.0.join(SETTINGS_FILE)).unwrap()).unwrap();
        assert!(!bad);
        assert_eq!(saved.toggle_shortcut.as_deref(), Some("Ctrl+Alt+Y"));
        assert_eq!(saved.theme, Theme::Dark);
        assert_eq!(SettingsStore::load(&tmp.0).get().editor_font_size, 18);
    }

    /// 整个文件读不出来（不是 JSON、不是对象）：全部用默认值，原文件同样留一份
    #[test]
    fn an_unreadable_file_uses_defaults_and_keeps_a_copy() {
        for (i, original) in ["不是 JSON", r#"{"toggleShortcut":"Ctrl+Alt+Y""#, "[1, 2]", r#""Ctrl+Alt+Y""#].into_iter().enumerate() {
            let tmp = TempRoot::new(&format!("unreadable-{i}"));
            fs::write(tmp.0.join(SETTINGS_FILE), original).unwrap();
            let s = SettingsStore::load(&tmp.0).get();
            assert_eq!(s.toggle_shortcut.as_deref(), Some("Ctrl+Alt+T"), "{original}");
            let copies = broken_copies(&tmp.0);
            assert_eq!(copies.len(), 1, "{original}");
            assert_eq!(fs::read_to_string(&copies[0]).unwrap(), original);
            assert!(Settings::from_json(&fs::read(tmp.0.join(SETTINGS_FILE)).unwrap()).is_ok_and(|(_, bad)| !bad));
        }
    }

    /// 没有毛病的不留副本：缺的项（以前的版本）、不认得的项（以后的版本）、超出范围的数值、认不出的主题这类本来就照规矩换掉的；
    /// 没有文件、空文件也不留
    #[test]
    fn good_files_leave_no_copy() {
        let tmp = TempRoot::new("no-copy");
        for content in [
            r#"{"toggleShortcut":"Ctrl+Alt+Y"}"#,
            r#"{"toggleShortcut":"Ctrl+Alt+Y","以后才有的":{"a":1}}"#,
            r#"{"sidebarFontSize":3,"theme":"sepia","editShortcuts":"oops","quickCaptureTarget":"收件箱"}"#,
            "",
            "  \n",
        ] {
            fs::write(tmp.0.join(SETTINGS_FILE), content).unwrap();
            SettingsStore::load(&tmp.0);
            assert!(broken_copies(&tmp.0).is_empty(), "{content}");
            assert_eq!(fs::read_to_string(tmp.0.join(SETTINGS_FILE)).unwrap(), content, "不动文件");
        }
        fs::remove_file(tmp.0.join(SETTINGS_FILE)).unwrap();
        SettingsStore::load(&tmp.0);
        assert!(broken_copies(&tmp.0).is_empty());
        assert!(!tmp.0.join(SETTINGS_FILE).exists());
    }

    #[test]
    fn colors_are_parsed() {
        assert_eq!(parse_color("#C7EDCC").as_deref(), Some("#c7edcc"));
        assert_eq!(parse_color(" c7edcc ").as_deref(), Some("#c7edcc"));
        assert_eq!(parse_color("#c7edc"), None);
        assert_eq!(parse_color("#c7edcg"), None);
        assert_eq!(parse_color(""), None);
    }

    #[test]
    fn font_sizes_are_clamped() {
        let tmp = TempRoot::new("clamp");
        fs::write(tmp.0.join(SETTINGS_FILE), br#"{"sidebarFontSize":3,"editorFontSize":100}"#).unwrap();
        let store = SettingsStore::load(&tmp.0);
        assert_eq!(store.get().font_size(FontArea::Sidebar), 12);
        assert_eq!(store.get().font_size(FontArea::Editor), 32);

        let mut next = store.get();
        next.set_font_size(FontArea::Editor, 18);
        next.sidebar_font_size = 99;
        store.save(next).unwrap();
        let saved = SettingsStore::load(&tmp.0).get();
        assert_eq!(saved.font_size(FontArea::Editor), 18);
        assert_eq!(saved.font_size(FontArea::Sidebar), 20);
    }
}
