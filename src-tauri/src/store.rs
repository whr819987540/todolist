//! 数据存储层。
//!
//! 目录结构（根目录默认为 `~/TodoList`）：
//!
//! ```text
//! TodoList/
//!   {工作区}/
//!     {项目}/
//!       .todos.json          标题、完成状态、置顶、标签、优先级、创建/修改时间等元数据
//!       20260926-153012.md   待办正文（Markdown 纯文本）
//!       .assets/{待办 id}/   这条待办的图片（附件目录），正文里写成相对地址 `.assets/{待办 id}/{文件名}`
//!       .projects.json       有子项目时：下一级子项目的顺序（手动排序时）
//!       {子项目}/            项目文件夹里的子文件夹是子项目，里面同样是 .todos.json、.md、.assets 和 .projects.json；子项目里还可以有子项目，层数不限
//!     .projects.json         顶层项目的顺序，和这个工作区的项目是不是手动排序
//!   .state.json              界面状态：上次的位置、各待办的编辑位置等，内容由前端决定
//!   .recycle/                软件的回收站：删除的工作区、项目、待办先放在这里，可以恢复
//!     {条目 id}/entry.json   原来在哪里、标题和完成状态等
//!     {条目 id}/{原名}       删除的 .md 文件或目录
//!     {条目 id}/.assets/{待办 id}/   删除的待办的图片，和在项目文件夹里时的相对位置一样
//!   .restoring-…/            恢复待办数据时的临时文件夹（data_backup.rs），恢复完就删掉
//!     new/  old/             解压出来的备份、换下来的现在的数据
//!     journal.json           换之前写下的记录（replace_data），中途退出时下次启动凭它换回（recover_restore）
//! ```
//!
//! 接口里的项目用路径表示：顶层项目是它的名字，下一级用 / 连起来，如「父项目/子项目/孙项目」（名字里不能有 /，不会混淆）。
//!
//! Windows 上很多程序（资源管理器、用默认程序打开的编辑器、系统回收站）打不开超过 MAX_PATH（260）的路径，
//! Rust 自己倒是能读写。层级多、名字长时路径会超过它，所以新建、移动、改名、恢复前先算好完整路径的长度，超过了就不做，
//! 说明原因；还给软件的回收站留出了路径变长的余地，删除后还能整个移到系统回收站（[`PATH_LIMIT`]、`check_grow`）。
//!
//! 项目的顺序（.projects.json，每一层一个：工作区文件夹里的是顶层项目的，哪一级的项目文件夹里的是它下一级子项目的）
//! 按项目的名字记、不分大小写。按名字排要用中文的拼音顺序，在前端排；这里只给出各项目在它那一层的顺序里排第几
//! （没排过的没有）和工作区是不是手动排序，改名、移动、删除、恢复时跟着改。
//!
//! Markdown 文件是“待办是否存在”的唯一依据：元数据里有但文件不在的条目会被清理，
//! 文件在但元数据里没有的（例如用户手动拷进来的 .md）会被自动补登记。
//!
//! 正文一律按 UTF-8 写入；拷进来的文件可能是 GBK 或带 BOM 的 UTF-16，读取时识别编码，
//! 认不出来的只读，不允许在软件里保存，免得把原文件覆盖成乱码。读出来的换行统一成 \n，保存时原文件以 \r\n 为主的换回 \r\n。
//!
//! 左侧列表显示的正文开头（预览）要读每个 .md 的开头，待办多了很慢（窗口每次获得焦点都要重新加载），
//! 所以缓存在内存里，按文件的修改时间和大小判断是否失效；全文搜索用的正文全文同样缓存在内存里。
//! 都不写进任何文件（数据目录可能用网盘同步，多写一个文件就多一次同步冲突的机会）。
//!
//! 运行期间监听数据目录（watch.rs），文件在外部变化时通知前端刷新；这里每次写完都记下写过的文件、文件夹现在的样子
//! （OwnWrites），监听到的变化和记下的一样就是软件自己写的，不引起刷新。
//!
//! 待办的图片放在项目文件夹的附件目录 `.assets` 里（`.` 开头，不算子项目，监听时也不看），每条待办一个子目录，
//! 跟着待办移动、进出回收站；待办换了 id（重名）时子目录跟着改名，正文里指向它的链接也改掉（relink_assets）。

use chrono::Local;
use encoding_rs::{DecoderResult, Encoding, GB18030, UTF_8};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Deserializer, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const META_FILE: &str = ".todos.json";
/// 项目的顺序：工作区文件夹里的记着顶层项目的顺序和这个工作区是不是手动排序，项目（哪一级都行）文件夹里的记着它的
/// 下一级子项目的顺序
pub const ORDER_FILE: &str = ".projects.json";
pub const UI_STATE_FILE: &str = ".state.json";
const TRASH_DIR: &str = ".trash";
pub const RECYCLE_DIR: &str = ".recycle";
const ENTRY_FILE: &str = "entry.json";
/// 项目文件夹里放图片的附件目录（`.` 开头，不算子项目），每条待办一个子目录：`.assets/{待办 id}/{文件名}`
pub const ASSETS_DIR: &str = ".assets";
/// 能插入、显示的图片的扩展名（小写）
pub const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "avif"];
/// 软件回收站里放了这么多天的，移到系统回收站
pub const RECYCLE_KEEP_DAYS: i64 = 30;
const PREVIEW_CHARS: usize = 200;
const PREVIEW_READ_BYTES: u64 = 4096;
const MAX_NAME_CHARS: usize = 64;
const MAX_TITLE_CHARS: usize = 200;
/// 标签名最多这么多个字
const MAX_TAG_CHARS: usize = 20;
/// 优先级：0 无、1 低、2 中、3 高
const MAX_PRIORITY: u8 = 3;
/// 全文搜索最多返回这么多条
const MAX_SEARCH_HITS: usize = 2000;
/// 全文搜索的结果里，命中处前后各带多少个字
const SNIPPET_BEFORE: usize = 16;
const SNIPPET_AFTER: usize = 60;
/// 软件自己写过的文件、文件夹，这么久之内监听到的变化才认成是自己写的（监听时一阵变化合起来最多攒 2 秒）
const OWN_WRITE_TTL: Duration = Duration::from_secs(10);

pub type Result<T> = std::result::Result<T, String>;

// ---------------------------------------------------------------------------
// 持久化结构
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TodoMeta {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    done_at: Option<i64>,
    /// 置顶：在列表里排在最前面（已完成的仍排在未完成的后面）
    #[serde(default, skip_serializing_if = "is_false")]
    pinned: bool,
    /// 手动排序时的位置（从小到大）；没拖动排过的（新建的、移过来的）没有，手动排序时排在最前面
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order: Option<i64>,
    /// 标签（clean_tag 规整过，同一条里不区分大小写地去了重，先加的在前）；没有时不写。
    /// 手改得不合规则的读的时候去掉，读不懂的整项当没有，不至于把整个元数据文件当成损坏的
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "lenient_tags")]
    tags: Vec<String>,
    /// 优先级：3 高、2 中、1 低；无（0）时不写，读不懂的当无
    #[serde(default, skip_serializing_if = "is_zero", deserialize_with = "lenient_priority")]
    priority: u8,
}

fn is_false(v: &bool) -> bool {
    !v
}

fn is_zero(v: &u8) -> bool {
    *v == 0
}

/// 读 `tags`：一组文字里规整得了的留下（clean_tags），别的（不是文字、不合规则的）去掉；不是一组文字时当没有
fn lenient_tags<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<String>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let raw = v.as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(clean_tags(raw.iter().filter_map(|t| clean_tag(t.as_str()?).ok())))
}

/// 读 `priority`：1～3 的整数照用，别的当无
fn lenient_priority<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<u8, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_u64().filter(|p| (1..=MAX_PRIORITY as u64).contains(p)).map_or(0, |p| p as u8))
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct MetaFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    todos: Vec<TodoMeta>,
}

impl MetaFile {
    fn find(&self, id: &str) -> Option<usize> {
        self.todos.iter().position(|t| t.id == id)
    }
}

/// 一层项目（工作区的顶层，或一个项目里的下一级子项目）的顺序（ORDER_FILE）。手改得读不懂的项当没有，
/// 整个读不出来时当成没有这个文件（照常按名字排）
#[derive(Debug, Default, Serialize, Deserialize)]
struct ProjectOrder {
    #[serde(default)]
    version: u32,
    /// 这个工作区的项目手动排序（只看工作区文件夹里的）；换成按名称时顺序留着，换回手动排序时恢复
    #[serde(default, skip_serializing_if = "is_false", deserialize_with = "lenient_bool")]
    manual: bool,
    /// 这一层的项目（自己的名字）从前到后；没列出的排在后面
    #[serde(default, deserialize_with = "lenient_names")]
    order: Vec<String>,
}

impl ProjectOrder {
    /// 名字（小写）→ 排第几；同一个名字（不分大小写）写了几次的按第一次
    fn ranks(&self) -> HashMap<String, i64> {
        let mut out = HashMap::new();
        for (i, name) in self.order.iter().enumerate() {
            out.entry(name.to_lowercase()).or_insert(i as i64);
        }
        out
    }

    /// 名字是 name（不分大小写）的排在第几
    fn position(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        self.order.iter().position(|n| n.to_lowercase() == name)
    }
}

/// 读 `manual`：不是 true / false 的当 false
fn lenient_bool<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(d)?.as_bool().unwrap_or(false))
}

/// 读 `order`：一组文字里的文字留下，别的去掉；不是一组时当没有
fn lenient_names<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<String>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let raw = v.as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(raw.iter().filter_map(|n| n.as_str().map(str::to_string)).collect())
}

// ---------------------------------------------------------------------------
// 返回给前端的结构
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoSummary {
    pub id: String,
    pub title: String,
    /// 正文开头（去掉 Markdown 标记、合并成一行），标题为空时在左侧显示
    pub preview: String,
    pub done: bool,
    pub created_at: i64,
    /// 元数据修改时间与 .md 文件修改时间中较新的一个（外部编辑器改过也能体现）
    pub updated_at: i64,
    pub done_at: Option<i64>,
    pub pinned: bool,
    /// 手动排序时的位置，没排过的为 null
    pub order: Option<i64>,
    /// 标签，按加上的先后
    pub tags: Vec<String>,
    /// 优先级：3 高、2 中、1 低、0 无
    pub priority: u8,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNode {
    /// 项目路径：顶层项目是名字，子项目是「父项目/子项目」，再往下一样用 / 连起来
    pub name: String,
    /// 只是这个项目自己的待办，不含子项目的
    pub todos: Vec<TodoSummary>,
    /// 手动排序时在它那一层（工作区的顶层，或它的父项目里）排第几（从小到大）；没排过的为 null，排在后面
    pub order: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceTree {
    pub name: String,
    /// 全部项目：每个项目后面跟着它的各级子项目（同一级的还没排序，前端按名字或手动排序的顺序排）
    pub projects: Vec<ProjectNode>,
    /// 这个工作区的项目手动排序；false 时按名字排
    pub manual_order: bool,
}

/// 一个工作区里的项目路径（快速记录选择存到哪里时用，不读待办），各级子项目跟在它的父项目后面
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceProjects {
    pub name: String,
    pub projects: Vec<String>,
    /// 这个工作区的项目手动排序
    pub manual_order: bool,
    /// 排过的项目（路径）在它那一层排第几，同 ProjectNode 的 order；没排过的不在里面
    pub order: BTreeMap<String, i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInfo {
    pub name: String,
    /// 顶层项目的个数（子项目不另算）
    pub project_count: usize,
    /// 待办数，包括子项目里的
    pub todo_count: usize,
    pub done_count: usize,
    pub updated_at: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoDetail {
    pub summary: TodoSummary,
    pub content: String,
    pub path: String,
    /// .md 文件的修改时间，保存时回传用于检测外部修改冲突
    pub mtime: i64,
    /// .md 文件现在的编码；保存后一律变成 UTF-8
    pub encoding: TextEncoding,
}

/// 正文文件的编码
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TextEncoding {
    #[serde(rename = "UTF-8")]
    Utf8,
    /// 带 BOM 的 UTF-16（记事本里的“Unicode”）
    #[serde(rename = "UTF-16")]
    Utf16,
    /// 中文 Windows 的 ANSI 编码（按兼容 GBK 的 GB18030 解码）
    #[serde(rename = "GBK")]
    Gbk,
    /// 认不出来：尽量显示，但不能在软件里保存
    #[serde(rename = "unknown")]
    Unknown,
}

/// 全文搜索命中的一条待办（正文里有关键字）
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub workspace: String,
    pub project: String,
    pub id: String,
    /// 正文里第一处命中附近的一段，合并成一行，前后被截掉的地方加省略号
    pub snippet: String,
}

/// 完成记录里的一条：已完成的待办和它在哪里
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoneTodo {
    pub workspace: String,
    /// 项目路径：子项目是「父项目/子项目」，再往下一级是「父项目/子项目/孙项目」，层数不限
    pub project: String,
    pub todo: TodoSummary,
}

/// 软件回收站里一项是什么
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecycleKind {
    Todo,
    Project,
    Workspace,
}

/// 回收站里每一项的说明（entry.json）
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecycleFile {
    kind: RecycleKind,
    /// 原来在哪个工作区（删除的是工作区时是它自己）
    workspace: String,
    /// 原来在哪个项目（项目路径，子项目是「父项目/子项目」，可以有好几级；删除的是项目时是它自己；删除工作区时没有）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    /// 删除的文件 / 目录在这一项里的名字（原来的名字；子项目是它自己的名字，不带父项目）
    name: String,
    deleted_at: i64,
    /// 删除的待办的标题、完成状态等，恢复时还原
    #[serde(default, skip_serializing_if = "Option::is_none")]
    todo: Option<TodoMeta>,
    /// 删除的待办的正文开头，没有标题时显示
    #[serde(default)]
    preview: String,
    /// 删除的项目、工作区里有几条待办
    #[serde(default)]
    todo_count: usize,
    /// 移到系统回收站的时间：从系统回收站还原回来的，按它重新算 30 天，不按删除时间（否则下次启动又被移走）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    purged_at: Option<i64>,
}

impl RecycleFile {
    fn new(kind: RecycleKind, workspace: &str, project: Option<&str>, name: &str, todo_count: usize) -> Self {
        Self {
            kind,
            workspace: workspace.into(),
            project: project.map(Into::into),
            name: name.into(),
            deleted_at: now_ms(),
            todo: None,
            preview: String::new(),
            todo_count,
            purged_at: None,
        }
    }
}

/// 回收站列表里的一项
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecycleEntry {
    pub id: String,
    pub kind: RecycleKind,
    pub workspace: String,
    pub project: Option<String>,
    /// 待办的标题（没有标题时为空，显示 preview）、项目名或工作区名
    pub title: String,
    pub preview: String,
    pub done: bool,
    pub deleted_at: i64,
    /// 项目、工作区里有几条待办
    pub todo_count: usize,
}

/// 恢复到了哪里
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Restored {
    pub kind: RecycleKind,
    pub workspace: String,
    pub project: Option<String>,
    /// 恢复的待办现在的 id（文件名被占用时换了一个）
    pub todo_id: Option<String>,
    /// 项目、工作区原来的名字被占用了，改了名（加「（恢复）」）
    pub renamed: bool,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResult {
    pub restored: Vec<Restored>,
    /// 没恢复成的原因
    pub errors: Vec<String>,
}

/// 彻底删除（移到系统回收站）的结果
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeResult {
    /// 移到系统回收站的
    pub moved: usize,
    /// 里面的路径太长、系统回收站放不下，留在软件的回收站里的
    pub too_long: usize,
    /// 移不走（有文件被别的程序占用等）、留在软件的回收站里的，每项一条原因（带着标题）
    pub errors: Vec<String>,
}

/// 回收站里的一项彻底删除得怎么样
enum Purged {
    /// 已经不在了
    Gone,
    Moved,
    /// 路径太长，留在软件的回收站里
    TooLong,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveResult {
    /// false 表示文件在外部被修改过、本次没有写入
    pub saved: bool,
    pub summary: TodoSummary,
    pub mtime: i64,
}

/// 存进附件目录的一张图片（粘贴、拖进来的）
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedImage {
    /// 写进正文的地址：相对于 .md 文件，用 / 分隔，如 `.assets/20261010-101010/图片-20261010-101010.png`
    pub link: String,
    /// 存成的文件名
    pub name: String,
    /// 字节数（太大时前端提示一下）
    pub size: u64,
    /// 项目很深、图片的路径会超过 PATH_LIMIT，名字截短了（前端提示一下）
    pub shortened: bool,
}

/// 正文里一张本地图片对应的文件
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageFile {
    /// 规整过（去掉了 . 和 ..）的绝对路径，前端经 asset 协议读
    pub path: String,
    /// 修改时间：图片在外部被替换后，前端用的地址跟着变，不用 WebView 缓存里旧的
    pub modified: i64,
}

/// 一条待办在哪里（另存为新待办时，从哪条复制附件目录）
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoRef {
    pub workspace: String,
    pub project: String,
    pub id: String,
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

pub struct Store {
    root: PathBuf,
    // 所有读写串行化：操作都很快，且元数据文件需要读-改-写。预览和全文的缓存也由这把锁保护
    lock: Mutex<MemCache>,
}

impl Store {
    pub fn new(root: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            lock: Mutex::new(MemCache::default()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn guard(&self) -> MutexGuard<'_, MemCache> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 拿着锁执行 f：备份待办数据时每读一个文件拿一次，免得和保存、改名、移动同时进行
    /// （Windows 上文件夹里有文件开着时，这个文件夹改不了名）
    pub fn locked<T>(&self, f: impl FnOnce() -> T) -> T {
        let _g = self.guard();
        f()
    }

    fn ws_dir(&self, ws: &str) -> Result<PathBuf> {
        check_component(ws, "工作区")?;
        let dir = self.root.join(ws);
        if !dir.is_dir() {
            return Err(format!("工作区「{ws}」不存在"));
        }
        Ok(dir)
    }

    /// 项目（或子项目，路径是「父项目/子项目」，可以有好几级）的目录
    fn project_dir(&self, ws: &str, project: &str) -> Result<PathBuf> {
        let ws_dir = self.ws_dir(ws)?;
        let dir = project_parts(project)?.iter().fold(ws_dir, |d, p| d.join(p));
        if !dir.is_dir() {
            return Err(format!("项目「{}」不存在", project_label(project)));
        }
        Ok(dir)
    }

    fn todo_file(dir: &Path, id: &str) -> Result<PathBuf> {
        check_component(id, "待办")?;
        let path = dir.join(format!("{id}.md"));
        if !path.is_file() {
            return Err("待办不存在，可能已被删除或移动".into());
        }
        Ok(path)
    }

    /// 建好文件夹 dir（连同不在的上级文件夹），记下新建的这些是软件自己建的
    fn create_dirs(&self, dir: &Path) -> io::Result<()> {
        let missing: Vec<PathBuf> = dir
            .ancestors()
            .take_while(|d| *d != self.root && !d.is_dir())
            .map(Path::to_path_buf)
            .collect();
        fs::create_dir_all(dir)?;
        for d in &missing {
            note_own(d);
        }
        Ok(())
    }

    /// 同 create_dirs，建的是项目（和不在的各级父项目）的文件夹：新建的项目是没排过的，它那一层的顺序里记着的同名旧名字
    /// （外部删掉、改名的）去掉，免得占了那个位置
    fn create_project_dirs(&self, dir: &Path) -> io::Result<()> {
        let missing: Vec<PathBuf> = dir
            .ancestors()
            .take_while(|d| *d != self.root && !d.is_dir())
            .map(Path::to_path_buf)
            .collect();
        self.create_dirs(dir)?;
        for d in &missing {
            if let (Some(level), Some(name)) = (d.parent().filter(|p| *p != self.root), d.file_name()) {
                let _ = forget_in_order(level, &name.to_string_lossy());
            }
        }
        Ok(())
    }

    // ----- 路径（给“打开 / 在资源管理器中显示”用） -----

    pub fn workspace_path(&self, ws: &str) -> Result<PathBuf> {
        self.ws_dir(ws)
    }

    pub fn project_path(&self, ws: &str, project: &str) -> Result<PathBuf> {
        self.project_dir(ws, project)
    }

    pub fn todo_path(&self, ws: &str, project: &str, id: &str) -> Result<PathBuf> {
        Self::todo_file(&self.project_dir(ws, project)?, id)
    }

    // ----- 工作区 -----

    pub fn list_workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        let _g = self.guard();
        let mut out = Vec::new();
        for (name, dir) in list_subdirs(&self.root)? {
            let mut info = WorkspaceInfo {
                name,
                project_count: 0,
                todo_count: 0,
                done_count: 0,
                updated_at: mtime_ms(&dir).unwrap_or(0),
            };
            for (project, pdir) in project_dirs(&dir)? {
                info.project_count += !project.contains(PROJECT_SEP) as usize;
                for t in scan_project(&pdir, None)? {
                    info.todo_count += 1;
                    info.done_count += t.done as usize;
                    info.updated_at = info.updated_at.max(t.updated_at);
                }
            }
            out.push(info);
        }
        Ok(out)
    }

    /// 全部工作区和其中的项目路径（包括各级子项目）和项目的顺序，只列目录
    pub fn list_projects(&self) -> Result<Vec<WorkspaceProjects>> {
        let _g = self.guard();
        list_subdirs(&self.root)?
            .into_iter()
            .map(|(name, dir)| {
                let dirs = project_dirs(&dir)?;
                let (manual_order, order) = project_ranks(&dir, &dirs);
                let projects = dirs.into_iter().map(|(p, _)| p).collect();
                Ok(WorkspaceProjects { name, projects, manual_order, order: order.into_iter().collect() })
            })
            .collect()
    }

    pub fn create_workspace(&self, name: &str) -> Result<String> {
        let _g = self.guard();
        let name = normalize_name(name, "工作区")?;
        create_child_dir(&self.root, &name, "工作区")?;
        Ok(name)
    }

    pub fn rename_workspace(&self, name: &str, new_name: &str) -> Result<String> {
        let mut g = self.guard();
        let dir = self.ws_dir(name)?;
        let new_name = normalize_name(new_name, "工作区")?;
        if new_name != name {
            check_grow(&dir, &dir, &self.root.join(&new_name), &new_name)?;
        }
        rename_dir(&dir, &self.root, name, &new_name, "工作区")?;
        g.forget_under(&dir);
        Ok(new_name)
    }

    /// 放进软件的回收站，返回回收站里这一项的 id（撤销删除时用）
    pub fn delete_workspace(&self, name: &str) -> Result<String> {
        let mut g = self.guard();
        let dir = self.ws_dir(name)?;
        let mut count = 0;
        for (_, pdir) in project_dirs(&dir)? {
            count += markdown_files(&pdir)?.len();
        }
        let id = self.recycle(&dir, None, RecycleFile::new(RecycleKind::Workspace, name, None, name, count))?;
        g.forget_under(&dir);
        Ok(id)
    }

    pub fn load_workspace(&self, ws: &str) -> Result<WorkspaceTree> {
        let mut g = self.guard();
        let dir = self.ws_dir(ws)?;
        let dirs = project_dirs(&dir)?;
        let (manual_order, ranks) = project_ranks(&dir, &dirs);
        let mut projects = Vec::new();
        let mut scanned = HashSet::new();
        for (name, pdir) in dirs {
            projects.push(ProjectNode {
                order: ranks.get(&name).copied(),
                name,
                todos: scan_project(&pdir, Some(&mut g))?,
            });
            scanned.insert(pdir);
        }
        // 已经不在的项目（删除、改名、移走了）不再占着缓存
        g.dirs.retain(|d, _| !d.starts_with(&dir) || scanned.contains(d));
        Ok(WorkspaceTree {
            name: ws.to_string(),
            projects,
            manual_order,
        })
    }

    // ----- 项目 -----

    /// 新建项目。新建的是没排过的，手动排序时排在后面（项目的顺序里留着同名的旧名字时去掉）
    pub fn create_project(&self, ws: &str, name: &str) -> Result<String> {
        let _g = self.guard();
        let dir = self.ws_dir(ws)?;
        let name = normalize_name(name, "项目")?;
        check_new_folder(&dir.join(&name), &place_label(ws, Some(&name)))?;
        create_child_dir(&dir, &name, "项目")?;
        let _ = forget_in_order(&dir, &name);
        Ok(name)
    }

    /// 在项目 parent（可以是子项目）里新建子项目，返回子项目的路径（「父项目/子项目」）
    pub fn create_sub_project(&self, ws: &str, parent: &str, name: &str) -> Result<String> {
        let _g = self.guard();
        let dir = self.project_dir(ws, parent)?;
        let name = normalize_name(name, "子项目")?;
        let path = join_project(Some(parent), &name);
        check_new_folder(&dir.join(&name), &place_label(ws, Some(&path)))?;
        create_child_dir(&dir, &name, "子项目")?;
        let _ = forget_in_order(&dir, &name);
        Ok(path)
    }

    /// 改项目（或子项目）自己的名字，返回改名后的路径；子项目改名后还在原来的父项目里，它的各级子项目跟着。
    /// 在项目的顺序里位置不变
    pub fn rename_project(&self, ws: &str, project: &str, new_name: &str) -> Result<String> {
        let _g = self.guard();
        let pdir = self.project_dir(ws, project)?;
        let (parent, name) = split_project(project);
        let what = if parent.is_some() { "子项目" } else { "项目" };
        let new_name = normalize_name(new_name, what)?;
        let parent_dir = pdir.parent().ok_or("无效的项目名称")?;
        let renamed = join_project(parent, &new_name);
        if new_name != name {
            check_grow(&pdir, &pdir, &parent_dir.join(&new_name), &place_label(ws, Some(&renamed)))?;
        }
        rename_dir(&pdir, parent_dir, name, &new_name, what)?;
        if name != new_name {
            let _ = rename_in_order(parent_dir, name, &new_name);
        }
        Ok(renamed)
    }

    /// 放进软件的回收站（连同它的各级子项目），返回回收站里这一项的 id；它那一层的顺序里去掉它
    pub fn delete_project(&self, ws: &str, project: &str) -> Result<String> {
        let mut g = self.guard();
        let pdir = self.project_dir(ws, project)?;
        let (_, name) = split_project(project);
        let mut count = markdown_files(&pdir)?.len();
        for (_, sdir) in project_dirs(&pdir)? {
            count += markdown_files(&sdir)?.len();
        }
        let id = self.recycle(&pdir, None, RecycleFile::new(RecycleKind::Project, ws, Some(project), name, count))?;
        g.forget_under(&pdir);
        if let Some(level) = pdir.parent() {
            let _ = forget_in_order(level, name);
        }
        Ok(id)
    }

    /// 把项目（或子项目）连同其中的待办和各级子项目移到工作区 target 的顶层（parent 为 None），或者放进那里的
    /// 项目 parent（可以是子项目）里成为它的子项目；名字不变，返回移过去后的路径。
    /// 不能放进它自己或它自己的子项目里；那里已有同名项目、移过去后路径太长时不移动。
    /// 原来那一层的顺序里去掉它，它自己里面各级子项目的顺序跟着它走；只是从按名称排的工作区移到手动排序的工作区时去掉
    /// （留着的是以前手动排序时的，没在用，看到的是按名字的，移过去后照样按名字）。order 是放下的位置：新的那一层从前到后的
    /// 名字（含它），记成那一层的顺序（同 reorder_projects，那个工作区改成手动排序），没给时它在那里是没排过的
    pub fn move_project(
        &self,
        ws: &str,
        project: &str,
        target: &str,
        parent: Option<&str>,
        order: Option<&[String]>,
    ) -> Result<String> {
        let _g = self.guard();
        let pdir = self.project_dir(ws, project)?;
        let (_, name) = split_project(project);
        let dst_parent = match parent {
            None => self.ws_dir(target)?,
            Some(p) => self.project_dir(target, p)?,
        };
        if dst_parent.starts_with(&pdir) {
            return Err("不能放进它自己或它的子项目里".into());
        }
        if Some(dst_parent.as_path()) == pdir.parent() {
            return Err(if parent.is_some() { "已经在该项目中" } else { "已经在该工作区中" }.into());
        }
        // Windows 不区分大小写，exists 也会认出只差大小写的同名项目
        let dst = dst_parent.join(name);
        if dst.exists() {
            return Err(match parent {
                Some(p) => format!("项目「{}」中已有同名子项目「{name}」", project_label(p)),
                None => format!("工作区「{target}」中已有同名项目「{name}」"),
            });
        }
        let moved = join_project(parent, name);
        check_grow(&pdir, &pdir, &dst, &place_label(target, Some(&moved)))?;
        let src_manual = read_order(&self.ws_dir(ws)?).manual;
        let dst_manual = read_order(&self.ws_dir(target)?).manual;
        fs::rename(&pdir, &dst).map_err(|e| format!("移动失败，可能有文件正被其他程序占用：{e}"))?;
        note_own(&pdir);
        note_own(&dst);
        // 顺序是附带的：已经移过去了，记不下时不报错（只是排在后面）
        if let Some(from) = pdir.parent() {
            let _ = forget_in_order(from, name);
        }
        if !src_manual && dst_manual {
            clear_orders_under(&dst);
        }
        match order {
            // 那个工作区本来按名称排时，别的各层留着的旧顺序去掉；从手动排序的工作区移过来的这个，里面的顺序是看得到的，留着
            Some(names) => {
                let _ = self.place_projects(target, parent, names, src_manual.then_some(dst.as_path()));
            }
            // 在那里是没排过的：那一层记着的同名旧名字（外部删掉、改名的）去掉
            None => {
                let _ = forget_in_order(&dst_parent, name);
            }
        }
        Ok(moved)
    }

    // ----- 项目的顺序 -----

    /// 手动排序项目：names 是工作区 ws 的顶层（parent 为 None）或项目 parent（哪一级都行）里的下一级子项目从前到后的
    /// 名字，记成那一层的顺序，这个工作区改成手动排序。不算修改，修改时间不变
    pub fn reorder_projects(&self, ws: &str, parent: Option<&str>, names: &[String]) -> Result<()> {
        let _g = self.guard();
        self.place_projects(ws, parent, names, None)
    }

    /// 同 reorder_projects（调用方拿着锁）。本来按名称排时，别的各层（各级项目里）留着的旧顺序（上次手动排序留下的）
    /// 也去掉：调整前看到的是按名字的，调整后别的层还是那样；keep（从手动排序的工作区移过来的项目）里面的不去掉
    fn place_projects(&self, ws: &str, parent: Option<&str>, names: &[String], keep: Option<&Path>) -> Result<()> {
        let ws_dir = self.ws_dir(ws)?;
        let dir = match parent {
            None => ws_dir.clone(),
            Some(p) => self.project_dir(ws, p)?,
        };
        let mut top = read_order(&ws_dir);
        if !top.manual {
            top.order.clear();
            for (_, pdir) in project_dirs(&ws_dir)? {
                if pdir != dir && !keep.is_some_and(|k| pdir.starts_with(k)) {
                    clear_order(&pdir)?;
                }
            }
        }
        top.manual = true;
        if parent.is_some() {
            write_order(&dir, ProjectOrder { order: names.to_vec(), ..Default::default() })?;
        } else {
            top.order = names.to_vec();
        }
        write_order(&ws_dir, top)
    }

    /// 工作区 ws 的项目改成手动排序（manual 为 true）或按名称。按名称时记下的顺序留着，换回手动排序时恢复
    pub fn set_projects_manual(&self, ws: &str, manual: bool) -> Result<()> {
        let _g = self.guard();
        let dir = self.ws_dir(ws)?;
        let mut o = read_order(&dir);
        if o.manual == manual {
            return Ok(());
        }
        o.manual = manual;
        write_order(&dir, o)
    }

    // ----- 待办 -----

    /// 同 create_todo_from，不复制附件目录（单元测试里用）
    #[cfg(test)]
    pub fn create_todo(&self, ws: &str, project: &str, title: &str, content: &str) -> Result<TodoSummary> {
        self.create_todo_from(ws, project, title, content, None)
    }

    /// 新建待办；content 是正文（新建空白待办时为空）。正文在同一次调用里写好，
    /// 不会出现先有一个空文件、再保存正文的中间状态（外部修改冲突时「另存为新待办」用）。
    /// 给了 from（另存为新待办时原来那条）时，复制一份它的附件目录给新的这条，正文里指向原来附件目录的链接改成新的 id，
    /// 免得以后删了原来那条图片就没了；复制失败时照常新建，链接不改。新的这条也带上原来那条现在的标签和优先级
    /// （原来那条已经不在了时没有）
    pub fn create_todo_from(
        &self,
        ws: &str,
        project: &str,
        title: &str,
        content: &str,
        from: Option<&TodoRef>,
    ) -> Result<TodoSummary> {
        let _g = self.guard();
        let dir = self.project_dir(ws, project)?;
        let mut meta = read_meta(&dir)?;
        let id = unique_id(&dir, &meta);
        let path = dir.join(format!("{id}.md"));
        // 软件里建的项目都留够了待办文件名的长度；在外部建的很深的文件夹可能不够，这时只要待办文件本身打得开就行
        if path_len(&path) > MAX_PATH_CHARS {
            return Err(too_long(path_len(&path), MAX_PATH_CHARS, &place_label(ws, Some(project))));
        }
        let new_assets = assets_dir(&dir, &id);
        let copied = from.filter(|f| self.copy_assets(f, &new_assets));
        let content = match copied.and_then(|f| rewrite_asset_links(content, &f.id, &id)) {
            Some(relinked) => Cow::Owned(relinked),
            None => Cow::Borrowed(content),
        };
        // 没建成时复制过来的图片也删掉
        let discard_assets = || {
            if copied.is_some() {
                let _ = fs::remove_dir_all(&new_assets);
                note_own(&new_assets);
                remove_empty_assets(&dir);
            }
        };
        let written = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| format!("创建待办文件失败：{e}"))
            .and_then(|mut file| {
                let done = file.write_all(content.as_bytes()).and_then(|_| file.sync_all());
                drop(file);
                done.map_err(|e| {
                    let _ = fs::remove_file(&path);
                    format!("写入待办正文失败：{e}")
                })
            });
        if let Err(e) = written {
            discard_assets();
            return Err(e);
        }
        note_own(&path);
        let now = now_ms();
        let (tags, priority) = from.and_then(|f| self.todo_meta(f)).map(|m| (m.tags, m.priority)).unwrap_or_default();
        let entry = TodoMeta {
            id,
            title: clean_title(title),
            done: false,
            created_at: now,
            updated_at: now,
            done_at: None,
            pinned: false,
            order: None,
            tags,
            priority,
        };
        meta.todos.push(entry.clone());
        // 元数据写不进去（.todos.json 只读、正被占着）：刚建的正文和图片删掉再报错，不留下一条没有标题的待办，
        // 再试也不会建出重复的
        if let Err(e) = write_meta(&dir, &meta) {
            let _ = fs::remove_file(&path);
            note_own(&path);
            discard_assets();
            return Err(e);
        }
        Ok(summary_of(&entry, now, make_preview(&content)))
    }

    /// 快速记录：第一行当标题、其余当正文，存成工作区 ws 的项目 project（可以是子项目）里的一条新待办；
    /// 工作区、项目不在时先建
    pub fn quick_capture(&self, ws: &str, project: &str, text: &str) -> Result<TodoSummary> {
        let (title, content) = split_quick_note(text);
        if title.is_empty() && content.is_empty() {
            return Err("没有要记的内容".into());
        }
        self.create_todo_creating_project(ws, project, &title, &content, None)
    }

    /// 同 create_todo_from，但工作区、项目（可以是子项目）不在时先建：快速记录，和离开一条待办时存不上、
    /// 原来的项目也不在了，另存到快速记录存到的项目里时用。存到哪里见 resolve_place
    pub fn create_todo_creating_project(
        &self,
        ws: &str,
        project: &str,
        title: &str,
        content: &str,
        from: Option<&TodoRef>,
    ) -> Result<TodoSummary> {
        let (ws, project) = {
            let _g = self.guard();
            let (ws, project) = self.resolve_place_locked(ws, project)?;
            let dir = project.split(PROJECT_SEP).fold(self.root.join(&ws), |d, p| d.join(p));
            if !dir.is_dir() {
                check_new_folder(&dir, &place_label(&ws, Some(&project)))?;
                self.create_project_dirs(&dir)
                    .map_err(|e| format!("创建项目「{}」失败：{e}", project_label(&project)))?;
            }
            (ws, project)
        };
        self.create_todo_from(&ws, &project, title, content, from)
    }

    /// 快速记录（和另存到快速记录存到的项目）存到工作区 ws 的项目 project 时，磁盘上用的名字：从工作区往下一级级看，
    /// 已经有这个名字（一字不差）的文件夹的照原样用——外部建的名字可能不合新建时的规则（超过 64 个字、以空格开头等），
    /// 照样能存，不按规整后的名字另建一个；没有的按新建的规则规整（去掉首尾空白）、检查，不合规的报错。
    /// 返回（工作区，项目路径）
    pub fn resolve_place(&self, ws: &str, project: &str) -> Result<(String, String)> {
        let _g = self.guard();
        self.resolve_place_locked(ws, project)
    }

    fn resolve_place_locked(&self, ws: &str, project: &str) -> Result<(String, String)> {
        let mut dir = self.root.clone();
        let mut names = Vec::new();
        for (i, raw) in std::iter::once(ws).chain(project.split(PROJECT_SEP)).enumerate() {
            // 不直接看 dir.join(raw) 在不在：Windows 上会去掉末尾的空格和点、不分大小写，「灵感 」会当成「灵感」
            let existing = list_subdirs(&dir).is_ok_and(|subs| subs.iter().any(|(name, _)| name == raw));
            let name = if existing { raw.to_string() } else { normalize_name(raw, if i == 0 { "工作区" } else { "项目" })? };
            dir.push(&name);
            names.push(name);
        }
        let ws = names.remove(0);
        Ok((ws, names.join(&PROJECT_SEP.to_string())))
    }

    pub fn read_todo(&self, ws: &str, project: &str, id: &str) -> Result<TodoDetail> {
        let _g = self.guard();
        let dir = self.project_dir(ws, project)?;
        let path = Self::todo_file(&dir, id)?;
        let (meta, idx) = meta_with_entry(&dir, id)?;
        let bytes = fs::read(&path).map_err(|e| format!("读取待办失败：{e}"))?;
        let Decoded { text: content, encoding, .. } = decode_text(&bytes, true);
        let mtime = mtime_ms(&path).unwrap_or(0);
        Ok(TodoDetail {
            summary: summary_of(&meta.todos[idx], mtime, make_preview(&content)),
            content,
            path: path.to_string_lossy().into_owned(),
            mtime,
            encoding,
        })
    }

    pub fn save_todo_content(
        &self,
        ws: &str,
        project: &str,
        id: &str,
        content: &str,
        base_mtime: Option<i64>,
        force: bool,
    ) -> Result<SaveResult> {
        let mut g = self.guard();
        let dir = self.project_dir(ws, project)?;
        let path = Self::todo_file(&dir, id)?;
        let (meta, idx) = meta_with_entry(&dir, id)?;
        let current = mtime_ms(&path).unwrap_or(0);
        if let (Some(base), false) = (base_mtime, force) {
            if base != current {
                return Ok(SaveResult {
                    saved: false,
                    summary: summary_of(&meta.todos[idx], current, read_preview(&path)),
                    mtime: current,
                });
            }
        }
        let old = fs::read(&path).ok().map(|b| decode_text(&b, true));
        // 认不出编码的文件界面上是只读的，这里再挡一次；force 是用户在冲突对话框里明确选了覆盖
        if old.as_ref().is_some_and(|d| d.encoding == TextEncoding::Unknown) && !force {
            return Err("正文文件不是 UTF-8 或 GBK 编码，为免损坏原文件不能在这里保存，请用默认程序打开编辑".into());
        }
        // 正文按原样保存：编辑器里的换行统一成了 \n，原文件以 \r\n 为主（Windows 的记事本、VS Code 等写的）时换回 \r\n，
        // 不能改一个字就把整个文件的换行都换掉。编码照需求转存为 UTF-8
        let data = match old {
            Some(d) if d.crlf => Cow::Owned(content.replace("\r\n", "\n").replace('\n', "\r\n")),
            _ => Cow::Borrowed(content),
        };
        atomic_write(&path, data.as_bytes()).map_err(|e| format!("保存失败：{e}"))?;
        // 很快地连着保存两次、长度又一样时，修改时间和大小可能都没变，缓存认不出来，这里直接丢掉
        g.forget_todo(&dir, id);
        let mtime = mtime_ms(&path).unwrap_or_else(now_ms);
        Ok(SaveResult {
            saved: true,
            summary: summary_of(&meta.todos[idx], mtime, make_preview(content)),
            mtime,
        })
    }

    pub fn set_todo_title(
        &self,
        ws: &str,
        project: &str,
        id: &str,
        title: &str,
    ) -> Result<TodoSummary> {
        self.update_meta(ws, project, id, |m| {
            let title = clean_title(title);
            if m.title == title {
                return false;
            }
            m.title = title;
            true
        })
    }

    pub fn set_todo_done(&self, ws: &str, project: &str, id: &str, done: bool) -> Result<TodoSummary> {
        self.update_meta(ws, project, id, |m| {
            if m.done == done {
                return false;
            }
            m.done = done;
            m.done_at = done.then(now_ms);
            true
        })
    }

    /// 置顶 / 取消置顶。只是在列表里的位置，不算修改了这条待办，修改时间不变
    pub fn set_todo_pinned(&self, ws: &str, project: &str, id: &str, pinned: bool) -> Result<TodoSummary> {
        self.change_meta(ws, project, id, false, |m| {
            let changed = m.pinned != pinned;
            m.pinned = pinned;
            changed
        })
    }

    /// 设置标签，tags 是全部标签（按先后）：逐个规整（clean_tag），有不合规则的什么都不改、返回原因；不区分大小写地去重，
    /// 保留先出现的写法。和置顶一样不算修改，修改时间不变
    pub fn set_todo_tags(&self, ws: &str, project: &str, id: &str, tags: &[String]) -> Result<TodoSummary> {
        let tags = clean_tags(tags.iter().map(|t| clean_tag(t)).collect::<Result<Vec<_>>>()?);
        self.change_meta(ws, project, id, false, |m| {
            let changed = m.tags != tags;
            m.tags = tags;
            changed
        })
    }

    /// 设置优先级（0 无、1 低、2 中、3 高）。不算修改，修改时间不变
    pub fn set_todo_priority(&self, ws: &str, project: &str, id: &str, priority: u8) -> Result<TodoSummary> {
        if priority > MAX_PRIORITY {
            return Err("无效的优先级".into());
        }
        self.change_meta(ws, project, id, false, |m| {
            let changed = m.priority != priority;
            m.priority = priority;
            changed
        })
    }

    /// 工作区 workspaces（不在的跳过）里所有带标签 from（不区分大小写）的待办，这个标签改名成 to（先规整，不合规则时
    /// 什么都不改、返回原因）；已经有 to（不区分大小写）的去掉 from，就是合并。不算修改，修改时间不变。返回改了几条
    pub fn rename_tag(&self, workspaces: &[String], from: &str, to: &str) -> Result<usize> {
        let to = clean_tag(to)?;
        self.edit_tags(workspaces, |tags| rename_tag_in(tags, from, &to))
    }

    /// 工作区 workspaces（不在的跳过）里所有待办上去掉标签 tag（不区分大小写），待办本身不动。不算修改。返回改了几条
    pub fn remove_tag(&self, workspaces: &[String], tag: &str) -> Result<usize> {
        self.edit_tags(workspaces, |tags| {
            let before = tags.len();
            tags.retain(|t| !same_tag(t, tag));
            tags.len() != before
        })
    }

    /// 逐个项目改 workspaces 里的待办的标签（f 返回 true 表示改了这一条），有改动的项目写一次元数据；返回改了几条
    fn edit_tags(&self, workspaces: &[String], mut f: impl FnMut(&mut Vec<String>) -> bool) -> Result<usize> {
        let _g = self.guard();
        let mut n = 0;
        for ws in workspaces {
            let Ok(ws_dir) = self.ws_dir(ws) else { continue };
            for (_, dir) in project_dirs(&ws_dir)? {
                let mut meta = read_meta(&dir)?;
                let mut changed = 0;
                for m in &mut meta.todos {
                    changed += f(&mut m.tags) as usize;
                }
                if changed > 0 {
                    write_meta(&dir, &meta)?;
                    n += changed;
                }
            }
        }
        Ok(n)
    }

    /// 手动排序：ids 是项目里待办从前到后的顺序，依次记下位置；没列出的（排序期间新建的）去掉位置，排在最前面。
    /// 不算修改，修改时间不变
    pub fn reorder_todos(&self, ws: &str, project: &str, ids: &[String]) -> Result<()> {
        let _g = self.guard();
        let dir = self.project_dir(ws, project)?;
        let mut meta = read_meta(&dir)?;
        let index: HashMap<&str, i64> = ids.iter().enumerate().map(|(i, id)| (id.as_str(), i as i64)).collect();
        let mut changed = false;
        for m in &mut meta.todos {
            let order = index.get(m.id.as_str()).copied();
            changed |= m.order != order;
            m.order = order;
        }
        if changed {
            write_meta(&dir, &meta)?;
        }
        Ok(())
    }

    /// 修改一条元数据；`f` 返回 true 表示确有改动，此时刷新修改时间并落盘
    fn update_meta(
        &self,
        ws: &str,
        project: &str,
        id: &str,
        f: impl FnOnce(&mut TodoMeta) -> bool,
    ) -> Result<TodoSummary> {
        self.change_meta(ws, project, id, true, f)
    }

    /// 修改一条元数据；`f` 返回 true 表示确有改动，此时落盘，touch 为 true 时同时刷新修改时间
    fn change_meta(
        &self,
        ws: &str,
        project: &str,
        id: &str,
        touch: bool,
        f: impl FnOnce(&mut TodoMeta) -> bool,
    ) -> Result<TodoSummary> {
        let _g = self.guard();
        let dir = self.project_dir(ws, project)?;
        let path = Self::todo_file(&dir, id)?;
        let (mut meta, idx) = meta_with_entry(&dir, id)?;
        let entry = &mut meta.todos[idx];
        if f(entry) {
            if touch {
                entry.updated_at = now_ms();
            }
            write_meta(&dir, &meta)?;
        }
        Ok(summary_of(
            &meta.todos[idx],
            mtime_ms(&path).unwrap_or(0),
            read_preview(&path),
        ))
    }

    /// 放进软件的回收站（连同标题、完成状态等，恢复时还原；图片的附件目录放在同一项里），返回回收站里这一项的 id
    pub fn delete_todo(&self, ws: &str, project: &str, id: &str) -> Result<String> {
        let mut g = self.guard();
        let dir = self.project_dir(ws, project)?;
        let path = Self::todo_file(&dir, id)?;
        let (mut meta, idx) = meta_with_entry(&dir, id)?;
        let mut file = RecycleFile::new(RecycleKind::Todo, ws, Some(project), &format!("{id}.md"), 0);
        file.todo = Some(meta.todos[idx].clone());
        file.preview = read_preview(&path);
        let assets = assets_dir(&dir, id);
        let rid = self.recycle(&path, Some(&assets), file)?;
        // 先放进回收站、再从元数据里去掉：中途退出时它完整地在回收站里（标题等在说明里），元数据里剩下的一条没有文件，
        // 下次扫描时去掉。元数据写不进去时撤回，不留下「其实进了回收站、却说删除失败」的样子；撤不回来时它已经完整地在
        // 回收站里了，就算删掉了（同上，剩下的那条下次扫描时去掉）
        meta.todos.remove(idx);
        if let Err(e) = write_meta(&dir, &meta) {
            if self.unrecycle(&rid, &path, &assets) {
                return Err(format!("删除失败：{e}"));
            }
        }
        g.forget_todo(&dir, id);
        remove_empty_assets(&dir);
        Ok(rid)
    }

    /// 把待办移动到另一个项目（可以在别的工作区里），图片的附件目录跟着过去。目标项目里若有同名文件会换一个新 id，
    /// 这时附件目录改成新 id，正文里指向它的链接跟着改（relink_assets）
    pub fn move_todo(
        &self,
        ws: &str,
        project: &str,
        id: &str,
        target_ws: &str,
        target: &str,
    ) -> Result<TodoSummary> {
        let _g = self.guard();
        let src_dir = self.project_dir(ws, project)?;
        let dst_dir = self.project_dir(target_ws, target)?;
        if src_dir == dst_dir {
            return Err("已经在该项目中".into());
        }
        let src_path = Self::todo_file(&src_dir, id)?;
        let (mut src_meta, idx) = meta_with_entry(&src_dir, id)?;
        let mut dst_meta = read_meta(&dst_dir)?;

        let mut entry = src_meta.todos.remove(idx);
        let mut new_id = entry.id.clone();
        if id_taken(&dst_dir, &dst_meta, &new_id) {
            new_id = unique_id(&dst_dir, &dst_meta);
        }
        let dst_path = dst_dir.join(format!("{new_id}.md"));
        let place = place_label(target_ws, Some(target));
        let (src_assets, dst_assets) = (assets_dir(&src_dir, id), assets_dir(&dst_dir, &new_id));
        // 图片的路径比 .md 长（多了 .assets\{id}\文件名），移到更深的项目里时也要都放得下
        check_grow(&src_path, &src_path, &dst_path, &place)?;
        if src_assets.is_dir() {
            check_assets_grow(&src_assets, &src_assets, &dst_assets, &place)?;
        }
        entry.id = new_id.clone();
        // 在目标项目里还没排过位置，手动排序时排在最前面
        entry.order = None;
        // 先登记到目标、再移文件、最后从源里去掉：哪一步失败、中途退出，标题、完成状态、标签等都还在一份元数据里，
        // 最多在目标或源里留一条没有文件的（下次扫描时去掉）。登记不上时什么都不动
        dst_meta.todos.push(entry.clone());
        write_meta(&dst_dir, &dst_meta).map_err(|e| format!("移动失败：{e}"))?;
        // 移不动时去掉目标里的登记（去不掉的话那一条没有文件，下次扫描时去掉）
        let unregister = |mut meta: MetaFile| {
            meta.todos.pop();
            let _ = write_meta(&dst_dir, &meta);
        };
        // 图片先移过去：移不动（被别的程序占用）时这条待办整个不移
        let moved_assets = match move_assets(&src_assets, &dst_assets) {
            Ok(moved) => moved,
            Err(e) => {
                unregister(dst_meta);
                return Err(format!("移动失败，图片可能正被其他程序占用：{e}"));
            }
        };
        if let Err(e) = fs::rename(&src_path, &dst_path) {
            if moved_assets {
                let _ = move_assets(&dst_assets, &src_assets);
                remove_empty_assets(&dst_dir);
            }
            unregister(dst_meta);
            return Err(format!("移动失败，文件可能正被其他程序占用：{e}"));
        }
        note_own(&src_path);
        note_own(&dst_path);
        if new_id != id {
            relink_assets(&dst_path, id, &new_id);
        }
        remove_empty_assets(&src_dir);
        // 已经移好了：源的元数据写不进去时不算失败，留在那里的一条没有文件，下次扫描时去掉
        if let Err(e) = write_meta(&src_dir, &src_meta) {
            eprintln!("移动待办后没能从 {} 的元数据里去掉它，下次扫描时去掉：{e}", src_dir.display());
        }
        Ok(summary_of(
            &entry,
            mtime_ms(&dst_path).unwrap_or(0),
            read_preview(&dst_path),
        ))
    }

    // ----- 图片（附件目录） -----

    /// 粘贴的图片（data，扩展名 ext）存进待办 id 的附件目录，名字是「图片-年月日-时分秒.扩展名」，同名时加 -2、-3…；
    /// 图片的路径不能超过 PATH_LIMIT，项目很深、放不下时名字截短，一个字都放不下时不存（fitting_names）
    pub fn save_image(&self, ws: &str, project: &str, id: &str, ext: &str, data: &[u8]) -> Result<SavedImage> {
        let _g = self.guard();
        let dir = self.project_dir(ws, project)?;
        Self::todo_file(&dir, id)?;
        let ext = ext.to_ascii_lowercase();
        if !is_image_ext(&ext) {
            return Err(format!("不能插入 .{ext} 格式的图片"));
        }
        let assets = assets_dir(&dir, id);
        let room = image_name_room(&assets, &ext, &place_label(ws, Some(project)))?;
        self.create_dirs(&assets).map_err(|e| format!("保存图片失败：{e}"))?;
        let stem = format!("图片-{}", Local::now().format("%Y%m%d-%H%M%S"));
        for (name, shortened) in fitting_names(&stem, &ext, room) {
            let path = assets.join(&name);
            let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("保存图片失败：{e}")),
            };
            let written = file.write_all(data).and_then(|_| file.sync_all());
            drop(file);
            note_own(&path);
            if let Err(e) = written {
                let _ = fs::remove_file(&path);
                note_own(&path);
                return Err(format!("保存图片失败：{e}"));
            }
            return Ok(SavedImage { link: asset_link(id, &name), name, size: data.len() as u64, shortened });
        }
        // 同名的太多、加上序号放不下了
        Err(too_long(PATH_LIMIT + 1, PATH_LIMIT, &place_label(ws, Some(project))))
    }

    /// 拖进来的图片文件 source 复制一份到待办 id 的附件目录（原文件不动），保留原名（不能用在文件名里的字符换成 _）；
    /// 附件目录里已有同名文件时，内容一样的直接用它，不一样的加 -2、-3…。路径太长时同 save_image
    pub fn import_image(&self, ws: &str, project: &str, id: &str, source: &Path) -> Result<SavedImage> {
        let _g = self.guard();
        let dir = self.project_dir(ws, project)?;
        Self::todo_file(&dir, id)?;
        let shown = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = source.extension().and_then(|e| e.to_str()).unwrap_or_default();
        if !is_image_ext(&ext.to_ascii_lowercase()) {
            return Err(format!("「{shown}」不是图片"));
        }
        let size = match fs::metadata(source) {
            Ok(md) if md.is_file() => md.len(),
            _ => return Err(format!("找不到「{shown}」")),
        };
        let stem = clean_file_stem(&source.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default());
        let assets = assets_dir(&dir, id);
        let room = image_name_room(&assets, ext, &place_label(ws, Some(project)))?;
        self.create_dirs(&assets).map_err(|e| format!("复制图片失败：{e}"))?;
        for (name, shortened) in fitting_names(&stem, ext, room) {
            let path = assets.join(&name);
            if path.exists() {
                if same_content(source, &path) {
                    return Ok(SavedImage { link: asset_link(id, &name), name, size, shortened });
                }
                continue;
            }
            let copied = fs::copy(source, &path);
            note_own(&path);
            copied.map_err(|e| format!("复制「{shown}」失败：{e}"))?;
            return Ok(SavedImage { link: asset_link(id, &name), name, size, shortened });
        }
        // 同名的太多、加上序号放不下了
        Err(too_long(PATH_LIMIT + 1, PATH_LIMIT, &place_label(ws, Some(project))))
    }

    /// 正文里本地图片的地址 src（已经去掉了 Markdown 的转义）指向的文件：相对地址相对于项目文件夹（.md 所在的
    /// 文件夹），也可以是绝对路径。只认图片扩展名的、在的文件
    pub fn image_file(&self, ws: &str, project: &str, src: &str) -> Result<ImageFile> {
        let dir = {
            let _g = self.guard();
            self.project_dir(ws, project)?
        };
        let path = normalize_path(&dir.join(src));
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        if !is_image_ext(&ext) {
            return Err("不是图片文件".into());
        }
        let md = fs::metadata(&path).ok().filter(|m| m.is_file()).ok_or("找不到图片")?;
        Ok(ImageFile {
            path: path.to_string_lossy().into_owned(),
            modified: to_ms(md.modified()).unwrap_or(0),
        })
    }

    /// 待办 r 现在的元数据（另存为新待办时带上原来那条的标签、优先级）；它或所在的项目已经不在时返回 None
    fn todo_meta(&self, r: &TodoRef) -> Option<TodoMeta> {
        let dir = self.project_dir(&r.workspace, &r.project).ok()?;
        let meta = read_meta(&dir).ok()?;
        meta.find(&r.id).map(|i| meta.todos[i].clone())
    }

    /// 另存为新待办：待办 from 的附件目录复制一份到 to；复制成了返回 true。没有附件目录、复制过去路径太长（存到了更深的
    /// 项目里、新的 id 更长，见 check_grow）、复制失败（删掉复制了一半的）时返回 false，那时新的那条的正文还指向原来那条的图片
    fn copy_assets(&self, from: &TodoRef, to: &Path) -> bool {
        let Ok(dir) = self.project_dir(&from.workspace, &from.project) else { return false };
        if check_component(&from.id, "待办").is_err() {
            return false;
        }
        let src = assets_dir(&dir, &from.id);
        if !src.is_dir() || to.exists() || check_assets_grow(&src, &src, to, "").is_err() {
            return false;
        }
        let copied = to.parent().is_some_and(|p| self.create_dirs(p).is_ok()) && copy_dir(&src, to).is_ok();
        if !copied {
            let _ = fs::remove_dir_all(to);
            note_own(to);
            return false;
        }
        true
    }

    // ----- 全文搜索 -----

    /// 在正文全文里查找关键字（不区分大小写），返回正文里有关键字的待办和命中处附近的一段。
    /// workspaces 为 None 时查全部工作区；不存在的工作区跳过。标题由前端自己匹配，这里只查正文
    pub fn search(&self, workspaces: Option<&[String]>, keyword: &str) -> Result<Vec<SearchHit>> {
        let needle = fold(keyword.trim());
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let mut g = self.guard();
        let list = match workspaces {
            Some(names) => names.iter().filter_map(|ws| Some((ws.clone(), self.ws_dir(ws).ok()?))).collect(),
            None => list_subdirs(&self.root)?,
        };
        let mut hits = Vec::new();
        // 读不了的工作区、项目（正在外部被删、被占用）跳过，不让整个搜索失败
        for (workspace, ws_dir) in list {
            let Ok(projects) = project_dirs(&ws_dir) else { continue };
            for (project, pdir) in projects {
                let Ok(texts) = g.project_texts(&pdir) else { continue };
                for (id, text) in texts {
                    if hits.len() >= MAX_SEARCH_HITS {
                        return Ok(hits);
                    }
                    if let Some(at) = text.folded.find(&needle) {
                        hits.push(SearchHit {
                            workspace: workspace.clone(),
                            project: project.clone(),
                            id,
                            snippet: snippet(&text, at, needle.chars().count()),
                        });
                    }
                }
            }
        }
        Ok(hits)
    }

    // ----- 完成记录 -----

    /// 已完成的待办（完成记录用），顺序不定。workspaces 为 None 时是全部工作区，不存在的跳过；
    /// 给了 since 时只要完成时间不早于它的，没有完成时间的（以前的版本留下的）不算。
    /// 和 load_workspace 一样扫描各级项目（project_dirs：层数不限，点开头的文件夹如附件目录、回收站不算）的元数据，
    /// 只给列出的这些读正文开头（文件没变就用缓存），不读全文
    pub fn list_done(&self, workspaces: Option<&[String]>, since: Option<i64>) -> Result<Vec<DoneTodo>> {
        let wanted = |done: bool, done_at: Option<i64>| {
            done && since.is_none_or(|s| done_at.is_some_and(|t| t >= s))
        };
        let mut g = self.guard();
        let list = match workspaces {
            Some(names) => names.iter().filter_map(|ws| Some((ws.clone(), self.ws_dir(ws).ok()?))).collect(),
            None => list_subdirs(&self.root)?,
        };
        let mut out = Vec::new();
        // 读不了的工作区、项目（正在外部被删、被占用）跳过，同全文搜索
        for (workspace, ws_dir) in list {
            let Ok(projects) = project_dirs(&ws_dir) else { continue };
            let mut scanned = HashSet::new();
            for (project, pdir) in projects {
                let Ok(todos) = scan_project_for(&pdir, Some(&mut g), |m| wanted(m.done, m.done_at)) else {
                    continue;
                };
                scanned.insert(pdir);
                out.extend(todos.into_iter().filter(|t| wanted(t.done, t.done_at)).map(|todo| DoneTodo {
                    workspace: workspace.clone(),
                    project: project.clone(),
                    todo,
                }));
            }
            // 同 load_workspace：已经不在的项目（在外部删除、改名了）不再占着缓存。没在侧栏打开过的工作区也是，
            // 不然完成记录读过一次后它们的缓存一直留到退出
            g.dirs.retain(|d, _| !d.starts_with(&ws_dir) || scanned.contains(d));
        }
        Ok(out)
    }

    // ----- 界面状态 -----

    /// 读界面状态文件（内容由前端决定，这里原样读写）；还没有时返回 None
    pub fn read_ui_state(&self) -> Result<Option<String>> {
        let _g = self.guard();
        match fs::read(self.root.join(UI_STATE_FILE)) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(strip_bom(&bytes)).into_owned())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("读取界面状态失败：{e}")),
        }
    }

    pub fn write_ui_state(&self, data: &str) -> Result<()> {
        let _g = self.guard();
        atomic_write(&self.root.join(UI_STATE_FILE), data.as_bytes()).map_err(|e| format!("保存界面状态失败：{e}"))
    }

    // ----- 恢复待办数据（data_backup.rs） -----

    /// 用临时文件夹 staging 里 new 的工作区和 .state.json 换掉数据目录里现在的。拿着锁做，期间别的操作（保存、快速记录等）等着：
    /// 先调 before（把现在的数据备份到 before_zip，失败了就什么都不动），再在 staging 里写下记录（journal.json：现在的、换进来的
    /// 各是哪些，恢复前的数据备份在哪里），然后把现在的移进 old、new 里的移过来，最后记下换完了、删掉 old。
    /// 中途失败时换回原来的；换不回来时记录和 old、new 都留着，下次启动时 recover_restore 接着换回。程序在中途退出时也一样。
    /// 软件的回收站和数据目录里别的文件（设置等）不动。移走、移进来的工作区记成软件自己写的（old、new 在数据目录里点开头的
    /// 临时文件夹里，监听时本来就不算）
    pub fn replace_data<T>(&self, staging: &Path, before_zip: &Path, before: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut g = self.guard();
        let done = before()?;
        let (old, journal_path) = (staging.join(STAGED_OLD), staging.join(SWAP_JOURNAL));
        let mut journal = SwapJournal {
            version: SWAP_JOURNAL_VERSION,
            phase: SwapPhase::Swapping,
            current: data_items(&self.root)?,
            incoming: data_items(&staging.join(STAGED_NEW))?,
            before: before_zip.to_string_lossy().into_owned(),
        };
        fs::create_dir_all(&old).map_err(|e| format!("恢复失败：{e}"))?;
        // 第一次改名之前记录要先落盘：之后哪一步退出都能凭它换回来
        write_journal(&journal_path, &journal).map_err(|e| format!("恢复失败，无法在临时文件夹里写下记录：{e}。现在的数据没有改动"))?;
        for (name, from, to) in swap_moves(&self.root, staging, &journal) {
            if let Err(e) = move_into(&from, &to) {
                let back = roll_back(&self.root, staging, &journal);
                if back.is_ok() {
                    let _ = drop_journal(staging);
                } else {
                    // 一半一半的数据交还给用户了，之后可能在软件里改：下次启动换回时不再删掉换进来的
                    mark_exposed(staging);
                }
                // 没能全部换回来时数据目录里是一半一半的：缓存整个丢掉
                *g = MemCache::default();
                return Err(rollback_error(&name, e, back, &old));
            }
        }
        // 路径没变、内容全换了：缓存整个丢掉
        *g = MemCache::default();
        // 先记下换完了再删换下来的：删到一半退出时下次启动接着删，不当成换到一半
        journal.phase = SwapPhase::Done;
        if write_journal(&journal_path, &journal).is_err() {
            // 记录停在换到一半、old 留着，下次启动看出已经换完、收尾；这期间界面接着用换进来的数据（会再写 .state.json）
            mark_exposed(staging);
        } else if fs::remove_dir_all(&old).is_ok() {
            let _ = drop_journal(staging);
        }
        Ok(done)
    }

    /// 启动时（别的地方用到存储层之前）处理恢复待办数据时中途退出（崩溃、断电、被结束）留下的临时文件夹 staging：
    /// 还没开始换的删掉；换到一半的换回原来的数据；已经换完的删掉换下来的原来的数据——只在恢复前的数据备份里确实有它们时：
    /// backup_holds(恢复前的数据备份, Some(old)) 看备份里是不是正是 old 里的这些，(…, None) 只看备份还在不在、读不读得出。
    /// 说不清、做不到的什么都不删，原样留着，交给用户（见 SwapRecovery）
    pub fn recover_restore(&self, staging: &Path, backup_holds: impl Fn(&Path, Option<&Path>) -> bool) -> SwapRecovery {
        let mut g = self.guard();
        let result = recover_swap(&self.root, staging, backup_holds);
        if result != SwapRecovery::Discarded {
            *g = MemCache::default();
        }
        result
    }

    // ----- 软件的回收站 -----

    fn recycle_root(&self) -> PathBuf {
        self.root.join(RECYCLE_DIR)
    }

    /// 把 path（待办的 .md、项目或工作区的目录）连同说明放进回收站，返回这一项的 id；assets 是待办的附件目录（图片），
    /// 在的话放进这一项的 `.assets` 里，和在项目文件夹里时的相对位置一样（在系统回收站里打开 .md 也看得到图片）。
    /// 先写说明再移文件，移不动（被别的程序占用）时什么都不留
    fn recycle(&self, path: &Path, assets: Option<&Path>, file: RecycleFile) -> Result<String> {
        let root = self.recycle_root();
        fs::create_dir_all(&root).map_err(|e| format!("删除失败：{e}"))?;
        let base = Local::now().format("%Y%m%d-%H%M%S-%3f").to_string();
        let id = (1..)
            .map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") })
            .find(|id| !root.join(id).exists())
            .expect("infinite iterator");
        let dir = root.join(&id);
        let json = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        let written = fs::create_dir(&dir).and_then(|_| fs::write(dir.join(ENTRY_FILE), json));
        if let Err(e) = written {
            let _ = fs::remove_dir_all(&dir);
            return Err(format!("删除失败：{e}"));
        }
        let mut moved_assets = None;
        if let Some(from) = assets {
            let to = dir.join(ASSETS_DIR).join(from.file_name().unwrap_or_default());
            match move_assets(from, &to) {
                Ok(true) => moved_assets = Some((from, to)),
                Ok(false) => {}
                Err(e) => {
                    let _ = fs::remove_dir_all(&dir);
                    return Err(format!("删除失败，图片可能正被其他程序占用：{e}"));
                }
            }
        }
        if let Err(e) = fs::rename(path, dir.join(&file.name)) {
            // 图片移回去；万一移不回去，这一项留着（里面有图片），不能连同图片一起删掉
            if moved_assets.as_ref().is_none_or(|(from, to)| fs::rename(to, from).is_ok()) {
                let _ = fs::remove_dir_all(&dir);
            }
            return Err(format!("删除失败，可能有文件正被其他程序占用：{e}"));
        }
        note_own(path);
        Ok(id)
    }

    /// 撤回刚放进回收站的一项 rid（recycle 之后元数据写不进去时）：删除的 path 和图片 assets 移回原处，删掉这一项。
    /// 移不回去时返回 false，这一项完整地留在回收站里（还能从那里恢复）
    fn unrecycle(&self, rid: &str, path: &Path, assets: &Path) -> bool {
        let dir = self.recycle_root().join(rid);
        let (Some(name), Some(assets_name)) = (path.file_name(), assets.file_name()) else { return false };
        let recycled_assets = dir.join(ASSETS_DIR).join(assets_name);
        // 先移图片：移不回去时什么都没动；正文移不回去时图片再放回这一项里
        let moved_assets = match move_assets(&recycled_assets, assets) {
            Ok(moved) => moved,
            Err(_) => return false,
        };
        if fs::rename(dir.join(name), path).is_err() {
            if moved_assets && move_assets(assets, &recycled_assets).is_err() {
                eprintln!("撤回删除时图片 {} 没能放回回收站的 {rid} 里", assets.display());
            }
            return false;
        }
        note_own(path);
        let _ = fs::remove_dir_all(&dir);
        true
    }

    /// 回收站里的东西，最近删除的在前
    pub fn list_recycle(&self) -> Result<Vec<RecycleEntry>> {
        let _g = self.guard();
        let mut out: Vec<RecycleEntry> = self
            .recycle_entries()?
            .into_iter()
            .map(|(id, f)| RecycleEntry {
                title: match &f.todo {
                    Some(t) => t.title.clone(),
                    None => f.name.clone(),
                },
                done: f.todo.as_ref().is_some_and(|t| t.done),
                id,
                kind: f.kind,
                workspace: f.workspace,
                project: f.project,
                preview: f.preview,
                deleted_at: f.deleted_at,
                todo_count: f.todo_count,
            })
            .collect();
        out.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at).then_with(|| b.id.cmp(&a.id)));
        Ok(out)
    }

    /// 回收站里的各项（id 和说明）；说明读不出来、删除的东西已经不在的跳过
    fn recycle_entries(&self) -> Result<Vec<(String, RecycleFile)>> {
        let root = self.recycle_root();
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in fs::read_dir(&root).map_err(|e| format!("读取回收站失败：{e}"))?.flatten() {
            let Some(id) = entry.file_name().to_str().map(str::to_string) else { continue };
            if let Some(f) = read_recycle_file(&entry.path()) {
                out.push((id, f));
            }
        }
        Ok(out)
    }

    /// 恢复到原来的位置。原来的工作区、项目已经不在时重新建；项目、工作区原来的名字被占用时改名（加「（恢复）」）；
    /// 待办的 id（文件名）被占用时换一个。一项失败不影响其他的
    pub fn restore(&self, ids: &[String]) -> RestoreResult {
        let mut g = self.guard();
        let mut result = RestoreResult::default();
        for id in ids {
            match self.restore_one(&mut g, id) {
                Ok(r) => result.restored.push(r),
                Err(e) => result.errors.push(e),
            }
        }
        result
    }

    fn restore_one(&self, g: &mut MemCache, id: &str) -> Result<Restored> {
        check_component(id, "回收站里的项")?;
        let dir = self.recycle_root().join(id);
        let gone = || "回收站里已经没有这一项，可能已经恢复或彻底删除了".to_string();
        let f = read_recycle_file(&dir).ok_or_else(gone)?;
        let payload = dir.join(&f.name);
        check_component(&f.workspace, "工作区")?;
        let restored = match f.kind {
            RecycleKind::Todo => {
                let project = f.project.clone().ok_or_else(gone)?;
                // 项目（和它的各级父项目）不在了时逐级重新建
                let pdir = project_parts(&project)?.iter().fold(self.root.join(&f.workspace), |d, p| d.join(p));
                self.create_project_dirs(&pdir).map_err(|e| format!("恢复失败：{e}"))?;
                let mut meta = read_meta(&pdir)?;
                let stem = f.name.strip_suffix(".md").unwrap_or(&f.name).to_string();
                let mut todo = f.todo.clone().unwrap_or_else(|| {
                    let now = now_ms();
                    TodoMeta {
                        id: stem.clone(),
                        title: if is_generated_id(&stem) { String::new() } else { stem.clone() },
                        done: false,
                        created_at: now,
                        updated_at: now,
                        done_at: None,
                        pinned: false,
                        order: None,
                        tags: Vec::new(),
                        priority: 0,
                    }
                });
                let mut new_id = stem.clone();
                if id_taken(&pdir, &meta, &new_id) {
                    new_id = unique_id(&pdir, &meta);
                }
                // 原来的文件名还空着时就是原来的路径，一定能恢复；换了文件名、变长了才检查（图片的路径一样）
                let path = pdir.join(format!("{new_id}.md"));
                let place = place_label(&f.workspace, Some(&project));
                check_grow(&payload, &pdir.join(&f.name), &path, &place)?;
                // 图片（这一项里的 .assets）一起回去
                let (from_assets, to_assets) = (assets_dir(&dir, &stem), assets_dir(&pdir, &new_id));
                if from_assets.is_dir() {
                    check_assets_grow(&from_assets, &assets_dir(&pdir, &stem), &to_assets, &place)?;
                }
                todo.id = new_id.clone();
                // 原来排的位置在别的待办调整过顺序后不一定还对，当成新来的排在最前面
                todo.order = None;
                // 先登记、再把文件移回去：登记不上时什么都不动，这一项照样在回收站里，标题等不会丢；
                // 移不动时去掉登记（去不掉的话那一条没有文件，下次扫描时去掉）
                meta.todos.push(todo);
                write_meta(&pdir, &meta)?;
                let unregister = |mut meta: MetaFile| {
                    meta.todos.pop();
                    let _ = write_meta(&pdir, &meta);
                };
                let moved_assets = match move_assets(&from_assets, &to_assets) {
                    Ok(moved) => moved,
                    Err(e) => {
                        unregister(meta);
                        return Err(format!("恢复失败：{e}"));
                    }
                };
                if let Err(e) = fs::rename(&payload, &path) {
                    if moved_assets {
                        let _ = move_assets(&to_assets, &from_assets);
                        remove_empty_assets(&pdir);
                    }
                    unregister(meta);
                    return Err(format!("恢复失败：{e}"));
                }
                note_own(&path);
                if new_id != stem {
                    relink_assets(&path, &stem, &new_id);
                }
                g.forget_todo(&pdir, &new_id);
                Restored {
                    kind: f.kind,
                    workspace: f.workspace.clone(),
                    project: Some(project),
                    todo_id: Some(new_id),
                    renamed: false,
                }
            }
            RecycleKind::Project => {
                // 子项目恢复到原来的父项目里（父项目和更上面的项目不在了时逐级重新建）；以前的版本记的项目没有父项目
                let parent = f.project.as_deref().and_then(|p| split_project(p).0);
                let mut dir = self.root.join(&f.workspace);
                if let Some(p) = parent {
                    dir = project_parts(p)?.iter().fold(dir, |d, x| d.join(x));
                }
                let (name, renamed) = free_name(&dir, &f.name);
                let project = join_project(parent, &name);
                // 恢复到原来的地方、用原来的名字时一定能恢复（删除前就在那里）；名字被占用、加了「（恢复）」变长了才检查
                check_grow(&payload, &dir.join(&f.name), &dir.join(&name), &place_label(&f.workspace, Some(&project)))?;
                self.create_project_dirs(&dir).map_err(|e| format!("恢复失败：{e}"))?;
                fs::rename(&payload, dir.join(&name)).map_err(|e| format!("恢复失败：{e}"))?;
                note_own(&dir.join(&name));
                g.forget_under(&dir.join(&name));
                // 恢复的是没排过的，手动排序时排在后面
                let _ = forget_in_order(&dir, &name);
                Restored { kind: f.kind, workspace: f.workspace.clone(), project: Some(project), todo_id: None, renamed }
            }
            RecycleKind::Workspace => {
                let (name, renamed) = free_name(&self.root, &f.name);
                check_grow(&payload, &self.root.join(&f.name), &self.root.join(&name), &name)?;
                fs::rename(&payload, self.root.join(&name)).map_err(|e| format!("恢复失败：{e}"))?;
                note_own(&self.root.join(&name));
                g.forget_under(&self.root.join(&name));
                Restored { kind: f.kind, workspace: name, project: None, todo_id: None, renamed }
            }
        };
        let _ = fs::remove_dir_all(&dir);
        Ok(restored)
    }

    /// 彻底删除：从软件的回收站移到系统回收站，返回移走了几项、几项路径太长留在了软件的回收站里
    /// 一项移不走（有文件被别的程序占用等）时接着处理别的，原因记在 errors 里，那一项原样留在软件的回收站里
    pub fn purge(&self, ids: &[String]) -> Result<PurgeResult> {
        let _g = self.guard();
        for id in ids {
            check_component(id, "回收站里的项")?;
        }
        let mut r = PurgeResult::default();
        for id in ids {
            let dir = self.recycle_root().join(id);
            match self.purge_dir(&dir) {
                Ok(Purged::Moved) => r.moved += 1,
                Ok(Purged::TooLong) => r.too_long += 1,
                Ok(Purged::Gone) => {}
                Err(e) => r.errors.push(e),
            }
        }
        Ok(r)
    }

    /// 清空软件的回收站（都移到系统回收站；路径太长的留下）
    pub fn empty_recycle(&self) -> Result<PurgeResult> {
        let ids: Vec<String> = {
            let _g = self.guard();
            self.recycle_entries()?.into_iter().map(|(id, _)| id).collect()
        };
        self.purge(&ids)
    }

    /// 放了超过 days 天的移到系统回收站（启动时调用；路径太长的留下，下次启动再试）
    pub fn purge_expired(&self, days: i64) -> Result<PurgeResult> {
        let cutoff = now_ms() - days * 86_400_000;
        let ids: Vec<String> = {
            let _g = self.guard();
            self.recycle_entries()?
                .into_iter()
                .filter(|(_, f)| f.purged_at.unwrap_or(f.deleted_at) < cutoff)
                .map(|(id, _)| id)
                .collect()
        };
        self.purge(&ids)
    }

    /// 把回收站里的一项连同说明整个移到系统回收站：从系统回收站还原时回到软件的回收站，还能从那里恢复到原来的位置。
    /// 先把目录改成看得懂的名字（标题或名称加上 id），在系统回收站里认得出是什么。
    /// 系统回收站（资源管理器）处理不了超过 MAX_PATH 的路径（会失败，也可能不放进回收站直接删掉）：里面最长的路径超过时
    /// 不交给它，留在软件的回收站里（返回 TooLong），还能恢复；改名后会超过时把标题截短，再不行只用 id。
    /// 移不走时改回原来的名字和说明（不记下移走的时间，放满 30 天的下次启动再试），返回带着标题的原因
    fn purge_dir(&self, dir: &Path) -> Result<Purged> {
        let Some(mut f) = read_recycle_file(dir) else {
            return Ok(Purged::Gone);
        };
        // 里面最长的路径在这一项目录下面的那一段（含开头的分隔符）
        let deepest = deepest_inside(dir);
        if path_len(dir) + deepest > MAX_PATH_CHARS {
            return Ok(Purged::TooLong);
        }
        let parent_len = dir.parent().map_or(0, path_len);
        let name_room = MAX_PATH_CHARS - deepest - parent_len - 1;
        let entry = dir.join(ENTRY_FILE);
        let original = fs::read(&entry).ok();
        // 移走的时间跟着进系统回收站：从那里还原回来后从这时算起，不会因为删除得早又马上被移走
        f.purged_at = Some(now_ms());
        if let Ok(json) = serde_json::to_vec_pretty(&f) {
            let _ = fs::write(&entry, json);
        }
        let id = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let readable = dir.with_file_name(readable_entry_name(&f, &id, name_room));
        let target = if readable != dir && !readable.exists() && fs::rename(dir, &readable).is_ok() {
            readable
        } else {
            dir.to_path_buf()
        };
        if let Err(e) = self.move_to_trash(&target) {
            // 改不回原来的名字时这一项在回收站里换了个 id，照样列得出来、能恢复
            let now = if target == dir || fs::rename(&target, dir).is_ok() { dir } else { target.as_path() };
            if let Some(bytes) = original {
                let _ = fs::write(now.join(ENTRY_FILE), bytes);
            }
            let label: String = entry_label(&f).chars().take(20).collect();
            return Err(format!("「{label}」{e}"));
        }
        Ok(Purged::Moved)
    }

    // ----- 删除 -----

    /// 优先放进系统回收站；回收站不可用时退而移到数据目录下的 .trash。
    /// 单元测试里不碰系统回收站（Linux 上会真的放进用户的回收站），直接移到 .trash
    fn move_to_trash(&self, path: &Path) -> Result<()> {
        let target = path.to_path_buf();
        // trash 在 Windows 上会初始化 COM，放到全新线程里做，避免和当前线程的 COM 模式冲突
        let recycled = !cfg!(test)
            && std::thread::spawn(move || trash::delete(&target))
                .join()
                .map(|r| r.is_ok())
                .unwrap_or(false);
        if recycled {
            return Ok(());
        }
        let trash_dir = self.root.join(TRASH_DIR);
        fs::create_dir_all(&trash_dir).map_err(|e| format!("删除失败：{e}"))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let dest = trash_dir.join(format!("{}-{name}", Local::now().format("%Y%m%d-%H%M%S%3f")));
        fs::rename(path, dest).map_err(|e| format!("删除失败，可能有文件正被其他程序占用：{e}"))
    }
}

// ---------------------------------------------------------------------------
// 项目扫描与元数据
// ---------------------------------------------------------------------------

/// 预览缓存里的一条：文件的修改时间和大小都没变就直接用
struct CachedPreview {
    stamp: FileStamp,
    preview: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl FileStamp {
    fn of(md: &fs::Metadata) -> Self {
        Self {
            modified: md.modified().ok(),
            len: md.len(),
        }
    }
}

/// 全文缓存里的一条：文件的修改时间和大小都没变就直接用
struct CachedText {
    stamp: FileStamp,
    /// 正文（按识别出的编码解码，换行统一成 \n）
    text: String,
    /// 逐字转成小写的正文，字数和 text 一样，用来不区分大小写地查找
    folded: String,
}

/// 内存缓存。dirs：正文开头（预览），项目目录 → 待办 id → 预览；texts：全文搜索用的正文全文，项目目录 → 待办 id → 全文。
/// 每次扫描（搜索）一个项目目录后，这个目录只留这次扫到的文件；工作区改名、删除时整个丢掉
#[derive(Default)]
struct MemCache {
    dirs: HashMap<PathBuf, HashMap<String, CachedPreview>>,
    texts: HashMap<PathBuf, HashMap<String, CachedText>>,
}

impl MemCache {
    fn forget_under(&mut self, dir: &Path) {
        self.dirs.retain(|d, _| !d.starts_with(dir));
        self.texts.retain(|d, _| !d.starts_with(dir));
    }

    /// 项目目录 dir 里的一条待办的正文变了
    fn forget_todo(&mut self, dir: &Path, id: &str) {
        if let Some(m) = self.dirs.get_mut(dir) {
            m.remove(id);
        }
        if let Some(m) = self.texts.get_mut(dir) {
            m.remove(id);
        }
    }

    /// 项目里每条待办的正文全文（待办 id → 全文）：文件没变的用缓存，变了的、新的重新读，多的时候并行读
    fn project_texts(&mut self, dir: &Path) -> Result<Vec<(String, &CachedText)>> {
        let files = markdown_files(dir)?;
        let mut cached = self.texts.remove(dir).unwrap_or_default();
        let mut fresh: HashMap<String, CachedText> = HashMap::with_capacity(files.len());
        let mut missing = Vec::new();
        for (id, path, md) in &files {
            let stamp = FileStamp::of(md);
            match cached.remove(id) {
                Some(c) if c.stamp == stamp => {
                    fresh.insert(id.clone(), c);
                }
                _ => missing.push((id, path.as_path(), stamp)),
            }
        }
        let paths: Vec<&Path> = missing.iter().map(|(_, p, _)| *p).collect();
        for ((id, _, stamp), text) in missing.iter().zip(read_all(&paths, read_text)) {
            let folded = fold(&text);
            fresh.insert((*id).clone(), CachedText { stamp: *stamp, text, folded });
        }
        let texts = self.texts.entry(dir.to_path_buf()).or_insert(fresh);
        Ok(files.into_iter().filter_map(|(id, _, _)| texts.get(&id).map(|t| (id, t))).collect())
    }
}

/// 扫描项目目录，把元数据和实际的 .md 文件对齐，返回全部待办摘要。
/// 给了预览缓存时带上正文开头（文件没变就用缓存的，不重新读），否则预览为空
fn scan_project(dir: &Path, previews: Option<&mut MemCache>) -> Result<Vec<TodoSummary>> {
    scan_project_for(dir, previews, |_| true)
}

/// 同 scan_project，但只给 want 为 true 的待办带上正文开头，别的预览为空、不读文件
/// （缓存里还有效的照样留着，下次 load_workspace 用得上）。完成记录只要已完成的那些
fn scan_project_for(
    dir: &Path,
    previews: Option<&mut MemCache>,
    want: impl Fn(&TodoMeta) -> bool,
) -> Result<Vec<TodoSummary>> {
    let (meta, files) = reconcile(dir)?;
    // id → 在 files 里的位置；待办多时逐个比对太慢
    let index: HashMap<String, usize> = files.iter().enumerate().map(|(i, (id, _, _))| (id.clone(), i)).collect();
    let entries: Vec<(&TodoMeta, &PathBuf, &fs::Metadata)> = meta
        .todos
        .iter()
        .map(|m| {
            let (_, path, md) = &files[index[&m.id]];
            (m, path, md)
        })
        .collect();
    let previews_of = match previews {
        None => vec![String::new(); entries.len()],
        Some(cache) => {
            // 这个目录原来缓存的预览；扫完后只留这次扫到的文件
            let mut cached = cache.dirs.remove(dir).unwrap_or_default();
            // 修改时间、大小取自列目录，在读开头之前：读的过程中文件又被改了的话，下次扫描对不上，会重新读
            let stamps: Vec<FileStamp> = entries.iter().map(|(_, _, md)| FileStamp::of(md)).collect();
            let mut fresh: HashMap<String, CachedPreview> = HashMap::with_capacity(entries.len());
            let mut out = vec![String::new(); entries.len()];
            let mut missing = Vec::new();
            for (i, ((m, _, _), stamp)) in entries.iter().zip(&stamps).enumerate() {
                match cached.remove(&m.id) {
                    Some(c) if c.stamp == *stamp => {
                        if want(m) {
                            out[i] = c.preview.clone();
                        }
                        fresh.insert(m.id.clone(), c);
                    }
                    _ if want(m) => missing.push(i),
                    _ => {}
                }
            }
            let paths: Vec<&Path> = missing.iter().map(|&i| entries[i].1.as_path()).collect();
            for (i, preview) in missing.into_iter().zip(read_previews(&paths)) {
                fresh.insert(entries[i].0.id.clone(), CachedPreview { stamp: stamps[i], preview: preview.clone() });
                out[i] = preview;
            }
            cache.dirs.insert(dir.to_path_buf(), fresh);
            out
        }
    };
    Ok(entries
        .into_iter()
        .zip(previews_of)
        .map(|((m, _, md), preview)| summary_of(m, to_ms(md.modified()).unwrap_or(0), preview))
        .collect())
}

/// 读项目目录 dir 的元数据，和目录里实际的 .md 对齐：文件已经不在的、重复的去掉，没登记的（外部放进来的）补登记，
/// 有变化时写回。是读取时顺带做的：写不回去（.todos.json 是只读的、正被别的程序占着）时不报错，返回对齐后的，
/// 下次扫描再写——不然侧栏、首页整个加载不出来。返回对齐后的元数据和目录里的正文文件（markdown_files）
fn reconcile(dir: &Path) -> Result<(MetaFile, Vec<(String, PathBuf, fs::Metadata)>)> {
    let mut meta = read_meta(dir)?;
    let files = markdown_files(dir)?;
    let present: HashSet<&str> = files.iter().map(|(id, _, _)| id.as_str()).collect();

    let before = meta.todos.len();
    let mut seen = HashSet::new();
    meta.todos
        .retain(|m| present.contains(m.id.as_str()) && seen.insert(m.id.clone()));
    let mut changed = meta.todos.len() != before;

    for (id, _, md) in &files {
        if !seen.insert(id.clone()) {
            continue;
        }
        let modified = to_ms(md.modified()).unwrap_or_else(now_ms);
        let created = to_ms(md.created()).unwrap_or(modified);
        meta.todos.push(TodoMeta {
            id: id.clone(),
            // 自己生成的 id 没有可读性，标题留空让左侧显示正文开头；外部拷进来的文件用文件名当标题
            title: if is_generated_id(id) { String::new() } else { id.clone() },
            done: false,
            created_at: created,
            updated_at: created,
            done_at: None,
            pinned: false,
            order: None,
            tags: Vec::new(),
            priority: 0,
        });
        changed = true;
    }
    if changed {
        if let Err(e) = write_meta(dir, &meta) {
            eprintln!("没能补登记 {} 里的待办，下次再试：{e}", dir.display());
        }
    }
    Ok((meta, files))
}

/// 读回收站里一项的说明；读不出来，或删除的东西已经不在时返回 None
fn read_recycle_file(dir: &Path) -> Option<RecycleFile> {
    let bytes = fs::read(dir.join(ENTRY_FILE)).ok()?;
    let f: RecycleFile = serde_json::from_slice(strip_bom(&bytes)).ok()?;
    // 名字是原来的文件 / 目录名，不能带路径
    check_component(&f.name, "回收站里的项").ok()?;
    dir.join(&f.name).exists().then_some(f)
}

/// 回收站里一项叫什么：待办的标题（没有时用正文开头），项目名或工作区名
fn entry_label(f: &RecycleFile) -> String {
    match &f.todo {
        Some(t) if !t.title.trim().is_empty() => t.title.clone(),
        Some(_) if !f.preview.is_empty() => f.preview.clone(),
        Some(_) => "空白待办".into(),
        None => f.name.clone(),
    }
}

/// 回收站里一项移到系统回收站时用的目录名：待办的标题（没有时用正文开头）、项目名或工作区名，加上 id（保证不重名）。
/// 不能用在文件名里的字符换成 _，太长的截短；整个名字不超过 max_len 个字符（不然里面的路径太长），放不下时标题再截短，
/// 一个字都放不下就只用 id
fn readable_entry_name(f: &RecycleFile, id: &str, max_len: usize) -> String {
    let label: String = entry_label(f)
        .chars()
        .map(|c| if INVALID_CHARS.contains(&c) || c.is_control() { '_' } else { c })
        .take(40)
        .collect();
    let mut label: Vec<char> = label.trim().trim_start_matches('.').trim_end_matches(['.', ' ']).chars().collect();
    let fixed = id.encode_utf16().count() + 2;
    while !label.is_empty() && fixed + label.iter().map(|c| c.len_utf16()).sum::<usize>() > max_len {
        label.pop();
    }
    let label: String = label.into_iter().collect();
    let label = label.trim_end_matches(['.', ' ']);
    if label.is_empty() {
        id.to_string()
    } else {
        format!("{label}（{id}）")
    }
}

/// 目录 dir 下面最长的路径比 dir 自己长多少个字符（含开头的分隔符）；空目录是 0
fn deepest_inside(dir: &Path) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(dir.to_path_buf(), 0)];
    while let Some((d, rel)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        for entry in entries.flatten() {
            let here = rel + 1 + path_len(Path::new(&entry.file_name()));
            deepest = deepest.max(here);
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push((entry.path(), here));
            }
        }
    }
    deepest
}

/// 数据目录（或解压出来的备份）里算待办数据的：工作区文件夹（点开头的不算）和 .state.json（符号链接都不算，同备份时）
fn data_items(dir: &Path) -> Result<Vec<String>> {
    let mut items: Vec<String> = list_subdirs(dir)?.into_iter().map(|(name, _)| name).collect();
    if fs::symlink_metadata(dir.join(UI_STATE_FILE)).is_ok_and(|m| m.is_file()) {
        items.push(UI_STATE_FILE.into());
    }
    Ok(items)
}

/// 把 from 改名成 to，记下是软件自己写的
fn rename_own(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)?;
    note_own(from);
    note_own(to);
    Ok(())
}

/// 替换数据时移不动 name（多半正被其他程序占用）的提示；back 是换回原来的数据成没成
fn rollback_error(name: &str, e: io::Error, back: std::result::Result<(), String>, old: &Path) -> String {
    match back {
        Ok(()) => format!("恢复失败，「{name}」可能有文件正被其他程序占用：{e}。现在的数据没有改动"),
        Err(back) => format!(
            "恢复失败，「{name}」可能有文件正被其他程序占用：{e}；而且没能把原来的数据全部换回来（{back}）。\
             原来的数据在自动备份目录里恢复前的备份中，没换回来的部分在 {}；关掉占用文件的程序后重新打开软件，会再试着换回来",
            old.display()
        ),
    }
}

// ---------------------------------------------------------------------------
// 恢复待办数据时换掉工作区：记录和中途退出后的处理
// ---------------------------------------------------------------------------

/// 恢复用的临时文件夹（data_backup.rs 建在数据目录里，点开头）里解压出来的备份
pub const STAGED_NEW: &str = "new";
/// 临时文件夹里换下来的现在的数据
pub const STAGED_OLD: &str = "old";
/// 临时文件夹里换之前写下的记录
pub const SWAP_JOURNAL: &str = "journal.json";
/// 删不掉的记录改名成这个（drop_journal），不再算记录
const JOURNAL_DROPPED: &str = ".journal.json.old";
/// 换回原来的数据时，没换回来就交还给过用户的（见 EXPOSED_MARK），new 改名成这个留着、不删：
/// 里面换进来过的备份内容在数据目录里待过，可能在软件里改过
pub const STAGED_USED: &str = "new-换回前用过";
/// 临时文件夹里的标记：没换回来就交还给用户了（替换失败、没能全部换回；启动时没能处理），软件照常能用，
/// 之后数据目录里一半一半的数据可能在软件里改过
const EXPOSED_MARK: &str = "exposed";
const SWAP_JOURNAL_VERSION: u32 = 1;

/// 换到了哪一步
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SwapPhase {
    /// 正在换（或者换失败了、没能全部换回来）：中途退出的话下次启动时换回原来的；已经全部换完的收尾
    Swapping,
    /// 已经换完，只差删掉 old
    Done,
}

/// 换之前写下的记录（临时文件夹里的 journal.json）。换的时候每一项都只在一处：现在的数据要么在数据目录、要么在 old 里，
/// 换进来的要么在 new、要么在数据目录里（改名是原子的，不会两边都有或都没有；换回去时也只改名、不覆盖已有的）。
/// 所以凭这两份名单和磁盘上现在的样子就知道换到了哪里，不用每改一次名就写一次记录；现在的和换进来的有同名的工作区时，
/// 数据目录里的那个是谁，看另一份在不在 old / new 里
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwapJournal {
    version: u32,
    phase: SwapPhase,
    /// 换之前数据目录里的工作区和 .state.json（data_items）
    current: Vec<String>,
    /// new 里的
    incoming: Vec<String>,
    /// 恢复前的数据备份（完整路径）
    before: String,
}

/// 处理恢复中途留下的临时文件夹的结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwapRecovery {
    /// 还没开始换（没有记录，只有解压、下载到一半的）：删掉了，数据没动过
    Discarded,
    /// 换到一半：换回了原来的数据。used 是留着没删的换进来过的备份内容（见 STAGED_USED）
    RolledBack { before: String, used: Option<String> },
    /// 已经换完：删掉了换下来的原来的数据（恢复前的数据备份里正是它们）
    Finished { before: String },
    /// 说不清换到了哪里、换不回来、恢复前的数据备份对不上：临时文件夹原样留着，没删数据。reason 是为什么；
    /// backup_bad 是恢复前的数据备份找不到、读不出来或者和 old 对不上（old 里的可能是原来的数据仅有的一份）；
    /// retry 是下次启动时还会再试（记录读不懂、以前的版本留下的这些再试也一样，不算）
    Kept { reason: String, before: Option<String>, backup_bad: bool, retry: bool },
}

/// 先写到临时文件、落盘后再改名换上：任何时候退出，记录要么是原来的、要么是新的，不会只写了一半
fn write_journal(path: &Path, journal: &SwapJournal) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(journal).map_err(io::Error::other)?;
    let tmp = path.with_file_name(format!(".{SWAP_JOURNAL}.tmp"));
    let mut file = File::create(&tmp)?;
    file.write_all(&json)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

/// 记下没换回来就交还给用户了（EXPOSED_MARK）：之后再换回时 new 里的不当成备份的副本删掉（留在 STAGED_USED），
/// 界面这期间又写的 .state.json 让给原来的那份。写不上（被杀毒软件等短暂地占着）时稍等再试几次
fn mark_exposed(staging: &Path) {
    let mark = staging.join(EXPOSED_MARK);
    for attempt in 0..4 {
        if mark.is_file() || File::create(&mark).and_then(|f| f.sync_all()).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50 << attempt));
    }
    eprintln!("没能在 {} 里记下数据交还给了用户", staging.display());
}

/// 改名、删除失败是不是一会儿就好的：拒绝访问、共享冲突（刚移过的文件夹常被杀毒软件、索引服务短暂地开着）
fn transient(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || (cfg!(windows) && e.raw_os_error() == Some(32))
}

/// 做 f，一会儿就好的失败（transient）稍等再试几次（一共等不到 1 秒）
fn retrying<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut wait = 50;
    loop {
        match f() {
            Err(e) if wait <= 400 && transient(&e) => {
                std::thread::sleep(Duration::from_millis(wait));
                wait *= 2;
            }
            result => return result,
        }
    }
}

/// 把 from 改名成 to，记下是软件自己写的；to 已经有了（文件、文件夹，大小写不同的同名也算）时不动、返回错误：
/// Windows 上文件改名会把同名的文件顶掉，那样「每一项只在一处」就不成立了。一会儿就好的失败稍等再试几次
fn move_into(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} 已经有同名的了", to.display())));
    }
    retrying(|| rename_own(from, to))
}

/// 删掉记录（换回、收尾做完了，old 已经空了）。删不掉（被占着）时稍等再试，还不行就改名成 JOURNAL_DROPPED：没有记录、
/// old 是空的临时文件夹下次启动当成还没开始换的，不会再凭记录去找已经收拾掉的东西
fn drop_journal(staging: &Path) -> io::Result<()> {
    let journal = staging.join(SWAP_JOURNAL);
    match retrying(|| fs::remove_file(&journal)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => retrying(|| fs::rename(&journal, staging.join(JOURNAL_DROPPED))),
        _ => Ok(()),
    }
}

/// dir 里直接放着的（不跟进符号链接、目录联接，同 list_subdirs 不把它们当工作区）：名字 → 是不是文件夹；dir 不在时是空的
fn dir_entries(dir: &Path) -> io::Result<HashMap<String, bool>> {
    let mut out = HashMap::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        if let (false, Some(name)) = (kind.is_symlink(), entry.file_name().to_str()) {
            out.insert(name.to_string(), kind.is_dir());
        }
    }
    Ok(out)
}

/// 数据目录、old、new 里现在各有什么，交还给过用户没有
struct SwapSides {
    root: HashMap<String, bool>,
    old: HashMap<String, bool>,
    new: HashMap<String, bool>,
    exposed: bool,
}

impl SwapSides {
    fn read(root: &Path, staging: &Path) -> std::result::Result<Self, String> {
        let read = |dir: &Path| dir_entries(dir).map_err(|e| format!("读不了 {}：{e}", dir.display()));
        // 换回之后 new 已经改名成 STAGED_USED、还没删掉记录就退出了：把它当成 new
        let (new, used) = (staging.join(STAGED_NEW), staging.join(STAGED_USED));
        let new = if fs::symlink_metadata(&new).is_err() && used.is_dir() { used } else { new };
        Ok(Self {
            root: read(root)?,
            old: read(&staging.join(STAGED_OLD))?,
            new: read(&new)?,
            exposed: staging.join(EXPOSED_MARK).exists(),
        })
    }

    /// 数据目录里的 .state.json 不是记录里的哪一份（现在的那份在 old 里或者没有，备份里的那份在 new 里或者没有）：
    /// 交还给用户之后界面又写了一份。它只是界面状态，换回时让给原来的那份
    fn stray_state(&self, journal: &SwapJournal) -> bool {
        let elsewhere = |list: &Vec<String>, side: &HashMap<String, bool>| !list.iter().any(|n| n == UI_STATE_FILE) || has(side, UI_STATE_FILE);
        self.exposed
            && has(&self.root, UI_STATE_FILE)
            && elsewhere(&journal.current, &self.old)
            && elsewhere(&journal.incoming, &self.new)
    }
}

/// side 里有没有数据里的 name：工作区是文件夹，.state.json 是文件；按名字原样比（Windows 上大小写不同的是别的东西）
fn has(side: &HashMap<String, bool>, name: &str) -> bool {
    side.get(name) == Some(&(name != UI_STATE_FILE))
}

/// 记录里的名单能不能用：版本认得、名字都是一层的普通名字（不会指到临时文件夹、数据目录外面去）、没有重复的
fn check_journal(journal: &SwapJournal) -> std::result::Result<(), String> {
    if journal.version != SWAP_JOURNAL_VERSION {
        return Err(format!("记录 {SWAP_JOURNAL} 的版本（{}）不认得", journal.version));
    }
    for list in [&journal.current, &journal.incoming] {
        let mut seen = HashSet::new();
        for name in list.iter() {
            if check_component(name, "").is_err() || !seen.insert(name.as_str()) {
                return Err(format!("记录 {SWAP_JOURNAL} 里的「{name}」不对"));
            }
        }
    }
    Ok(())
}

/// 每一项现在在哪里：现在的数据在不在数据目录里（不在就在 old 里），换进来的在不在数据目录里（不在就在 new 里）。
/// 两份名单里都有的名字（备份里和现在都有「工作」）：数据目录里的「工作」是谁，看另一份——现在的在 old 里，数据目录里的
/// 就是换进来的；换进来的还在 new 里，数据目录里的就是现在的。说不清的（几处都有或都没有，外部动过）返回错误，什么都不做
fn locate(journal: &SwapJournal, sides: &SwapSides) -> std::result::Result<(Vec<(String, bool)>, Vec<(String, bool)>), String> {
    let unclear = |name: &str| format!("说不清「{name}」换到了哪里（数据目录、old、new 里都有或都没有，可能在外部动过）");
    let stray = sides.stray_state(journal);
    let in_root = |name: &str| has(&sides.root, name) && !(stray && name == UI_STATE_FILE);
    let in_both: HashSet<&str> = journal.current.iter().filter(|n| journal.incoming.contains(n)).map(String::as_str).collect();
    let mut cur = Vec::new();
    for name in &journal.current {
        let both = in_both.contains(name.as_str());
        let (r, o, n) = (in_root(name), has(&sides.old, name), has(&sides.new, name));
        let in_root = match (r, o) {
            // 同名的换进来的还在 new 里，数据目录里的才是现在的
            (true, false) if !both || n => true,
            (false, true) => false,
            // 现在的在 old 里，数据目录里的是换进来的
            (true, true) if both && !n => false,
            _ => return Err(unclear(name)),
        };
        cur.push((name.clone(), in_root));
    }
    let mut inc = Vec::new();
    for name in &journal.incoming {
        let both = in_both.contains(name.as_str());
        let (r, o, n) = (in_root(name), has(&sides.old, name), has(&sides.new, name));
        let in_root = match (r, n) {
            // 同名的现在的已经在 old 里，数据目录里的才是换进来的
            (true, false) if !both || o => true,
            (false, true) => false,
            // 换进来的还在 new 里，数据目录里的是现在的
            (true, true) if both && !o => false,
            _ => return Err(unclear(name)),
        };
        inc.push((name.clone(), in_root));
    }
    Ok((cur, inc))
}

/// 换数据时依次改的名：(名字, 从哪里, 到哪里)。先把现在的都移进 old，再把 new 里的移进数据目录
fn swap_moves(root: &Path, staging: &Path, journal: &SwapJournal) -> Vec<(String, PathBuf, PathBuf)> {
    let (new, old) = (staging.join(STAGED_NEW), staging.join(STAGED_OLD));
    let out = journal.current.iter().map(|n| (n.clone(), root.join(n), old.join(n)));
    out.chain(journal.incoming.iter().map(|n| (n.clone(), new.join(n), root.join(n)))).collect()
}

/// 从磁盘上现在的样子换回原来的数据要改的名：先把在数据目录里的换进来的移回 new（腾出名字），再把在 old 里的原来的移回数据目录
fn rollback_moves(root: &Path, staging: &Path, journal: &SwapJournal) -> std::result::Result<Vec<(String, PathBuf, PathBuf)>, String> {
    let (cur, inc) = locate(journal, &SwapSides::read(root, staging)?)?;
    let (new, old) = (staging.join(STAGED_NEW), staging.join(STAGED_OLD));
    let out = inc.into_iter().filter(|(_, in_root)| *in_root).map(|(n, _)| (n.clone(), root.join(&n), new.join(&n)));
    Ok(out.chain(cur.into_iter().filter(|(_, in_root)| !*in_root).map(|(n, _)| (n.clone(), old.join(&n), root.join(&n)))).collect())
}

/// 换回原来的数据（rollback_moves）。都只改名、不覆盖已有的（交还给用户后界面又写的 .state.json 让给原来的那份）；
/// 移不动（被别的程序占用）时停下，已经移了的不动，磁盘上仍然是「每一项只在一处」，之后可以接着换回
fn roll_back(root: &Path, staging: &Path, journal: &SwapJournal) -> std::result::Result<(), String> {
    let sides = SwapSides::read(root, staging)?;
    let moves = rollback_moves(root, staging, journal)?;
    let new = staging.join(STAGED_NEW);
    if !moves.is_empty() {
        fs::create_dir_all(&new).map_err(|e| format!("建不了 {}：{e}", new.display()))?;
    }
    let state = root.join(UI_STATE_FILE);
    if sides.stray_state(journal) && moves.iter().any(|(_, _, to)| *to == state) {
        fs::remove_file(&state).map_err(|e| format!("换不回 {UI_STATE_FILE}：{e}"))?;
        note_own(&state);
    }
    for (name, from, to) in moves {
        move_into(&from, &to).map_err(|e| format!("移不动「{name}」（可能有文件正被其他程序占用）：{e}"))?;
    }
    Ok(())
}

/// 删掉临时文件夹里用完的。先删记录（删不掉时别的都不动，下次启动再来）：之后再退出也不会凭记录去找已经删掉的；
/// 再删解压出来的备份（换回去了、或者已经都移走了）、下载的备份、标记；old 空了才删，别的不认得的（STAGED_USED 等）不删，
/// 临时文件夹也就留着
fn remove_staging(staging: &Path) {
    let _ = fs::remove_file(staging.join(format!(".{SWAP_JOURNAL}.tmp")));
    if drop_journal(staging).is_err() {
        return;
    }
    let _ = fs::remove_file(staging.join(JOURNAL_DROPPED));
    let _ = fs::remove_dir_all(staging.join(STAGED_NEW));
    let _ = fs::remove_file(staging.join("download.zip"));
    let _ = fs::remove_file(staging.join(EXPOSED_MARK));
    let _ = fs::remove_dir(staging.join(STAGED_OLD));
    let _ = fs::remove_dir(staging);
}

/// 换回原来的数据之后收拾临时文件夹：交还给过用户的，new 里换进来过的可能在数据目录里待过、改过，先改名成 STAGED_USED 留着
/// （改不了名就什么都不删，返回错误），再 remove_staging。返回留着的 STAGED_USED
fn after_rollback(staging: &Path, exposed: bool) -> std::result::Result<Option<String>, String> {
    let (new, used) = (staging.join(STAGED_NEW), staging.join(STAGED_USED));
    if exposed && fs::symlink_metadata(&new).is_ok() {
        retrying(|| fs::rename(&new, &used)).map_err(|e| format!("换回了原来的数据，但没能把换进来过的备份内容（new）改名留着：{e}"))?;
    }
    remove_staging(staging);
    Ok(used.is_dir().then(|| used.to_string_lossy().into_owned()))
}

/// 见 Store::recover_restore
fn recover_swap(root: &Path, staging: &Path, backup_holds: impl Fn(&Path, Option<&Path>) -> bool) -> SwapRecovery {
    let journal_path = staging.join(SWAP_JOURNAL);
    let old = staging.join(STAGED_OLD);
    let kept = |reason: String, retry: bool| SwapRecovery::Kept { reason, before: None, backup_bad: false, retry };
    // 有记录、却处理不了而原样留着时，一半一半的数据就交还给用户了（之后可能在软件里改），记下来（EXPOSED_MARK）：
    // 哪天记录读得出来了，换回时不把 new 当成副本删掉
    let kept_journal = |reason: String, retry: bool| {
        mark_exposed(staging);
        kept(reason, retry)
    };
    let journal = match fs::read(&journal_path) {
        Ok(bytes) => match serde_json::from_slice::<SwapJournal>(strip_bom(&bytes)) {
            Ok(journal) => journal,
            Err(e) => return kept_journal(format!("记录换到哪一步的 {SWAP_JOURNAL} 读不懂（{e}）"), false),
        },
        // 没有记录：还没开始换（记录在第一次改名之前就落盘了），解压、下载到一半的删掉。old 里有东西的（以前的版本换到一半
        // 留下的）不删
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return match dir_entries(&old) {
                Ok(entries) if entries.is_empty() => match after_rollback(staging, staging.join(EXPOSED_MARK).exists()) {
                    Ok(_) => SwapRecovery::Discarded,
                    Err(reason) => kept(reason, true),
                },
                Ok(_) => kept("没有记录换到了哪一步（可能是以前的版本留下的），old 里可能有原来的数据".into(), false),
                Err(e) => kept(format!("读不了 {}：{e}", old.display()), true),
            };
        }
        Err(e) => return kept_journal(format!("读不了记录 {SWAP_JOURNAL}：{e}"), true),
    };
    let before = journal.before.clone();
    if let Err(reason) = check_journal(&journal) {
        return kept_journal(reason, false);
    }
    let keep = |reason: String, backup_bad: bool| {
        mark_exposed(staging);
        SwapRecovery::Kept { reason, before: Some(before.clone()), backup_bad, retry: true }
    };
    let sides = match SwapSides::read(root, staging) {
        Ok(sides) => sides,
        Err(reason) => return keep(reason, false),
    };
    let finished = match journal.phase {
        // 已经换完、删 old 删到一半（或删完了、还没删掉记录）
        SwapPhase::Done => true,
        SwapPhase::Swapping => match locate(&journal, &sides) {
            Err(reason) => return keep(reason, false),
            // 改完了最后一个名、还没来得及记下换完了
            Ok((cur, inc)) => cur.iter().all(|(_, in_root)| !in_root) && inc.iter().all(|(_, in_root)| *in_root),
        },
    };
    if !finished {
        if let Err(reason) = roll_back(root, staging, &journal) {
            return keep(format!("没能换回原来的数据：{reason}"), false);
        }
        return match after_rollback(staging, sides.exposed) {
            Ok(used) => SwapRecovery::RolledBack { before, used },
            Err(reason) => keep(reason, false),
        };
    }
    // 换完了：换下来的原来的数据只在恢复前的数据备份里正是它们时才删（备份目录在拔掉的 U 盘上、备份坏了、对不上时留着）；
    // 已经记下换完了的（原来删到一半了）只看备份还在不在
    let check_old = (journal.phase == SwapPhase::Swapping).then_some(old.as_path());
    if !sides.old.is_empty() && !backup_holds(Path::new(&before), check_old) {
        return keep(
            format!("恢复已经做完，但恢复前的数据备份 {before} 找不到、读不出来或者和换下来的原来的数据对不上，换下来的原来的数据留在 old 里没有删"),
            true,
        );
    }
    if journal.phase == SwapPhase::Swapping {
        let done = SwapJournal { phase: SwapPhase::Done, ..journal.clone() };
        if let Err(e) = write_journal(&journal_path, &done) {
            return keep(format!("恢复已经做完，但记不下换完了（{e}），换下来的原来的数据留在 old 里没有删"), false);
        }
    }
    if let Err(e) = fs::remove_dir_all(&old) {
        if e.kind() != io::ErrorKind::NotFound {
            return keep(format!("恢复已经做完，但换下来的原来的数据（old）没删掉：{e}"), false);
        }
    }
    remove_staging(staging);
    SwapRecovery::Finished { before }
}

/// 数据目录（或解压出来的备份）里有几个工作区、几条待办（包括子项目里的），和左侧、首页的算法一样
pub fn count_data(root: &Path) -> Result<(usize, usize)> {
    let workspaces = list_subdirs(root)?;
    let mut todos = 0;
    for (_, dir) in &workspaces {
        for (_, pdir) in project_dirs(dir)? {
            todos += markdown_files(&pdir)?.len();
        }
    }
    Ok((workspaces.len(), todos))
}

/// 在 parent 里恢复名为 name 的目录用的名字：被占用时加「（恢复）」「（恢复 2）」…；返回名字和是否改了名
fn free_name(parent: &Path, name: &str) -> (String, bool) {
    if !parent.join(name).exists() {
        return (name.to_string(), false);
    }
    let name = (1..)
        .map(|n| if n == 1 { format!("{name}（恢复）") } else { format!("{name}（恢复 {n}）") })
        .find(|n| !parent.join(n).exists())
        .expect("infinite iterator");
    (name, true)
}

/// 项目目录里的正文文件：(待办 id, 路径, 文件信息)；跳过 . 开头的（保存时的临时文件等）
fn markdown_files(dir: &Path) -> Result<Vec<(String, PathBuf, fs::Metadata)>> {
    let mut files = Vec::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("读取项目目录失败：{e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(md) = entry.metadata() else { continue };
        if !md.is_file() || !is_markdown(&path) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.is_empty() || stem.starts_with('.') {
            continue;
        }
        files.push((stem.to_string(), path, md));
    }
    Ok(files)
}

/// 读一批文件的开头生成预览
fn read_previews(paths: &[&Path]) -> Vec<String> {
    read_all(paths, read_preview)
}

/// 逐个文件调用 read，结果和 paths 一一对应。打开、读文件的时间主要花在等系统（和杀毒软件扫描）上，
/// 刚启动、缓存还是空的时候要读几千个，所以多的时候分给几个线程一起读
fn read_all<T: Send + Clone + Default>(paths: &[&Path], read: fn(&Path) -> T) -> Vec<T> {
    const PARALLEL_MIN: usize = 16;
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
    if paths.len() < PARALLEL_MIN {
        return paths.iter().map(|p| read(p)).collect();
    }
    let chunk = paths.len().div_ceil(threads);
    std::thread::scope(|s| {
        let handles: Vec<_> = paths
            .chunks(chunk)
            .map(|part| (part.len(), s.spawn(move || part.iter().map(|p| read(p)).collect::<Vec<_>>())))
            .collect();
        handles
            .into_iter()
            .flat_map(|(len, h)| h.join().unwrap_or_else(|_| vec![T::default(); len]))
            .collect()
    })
}

/// 读取元数据并定位某条待办；元数据缺这一条时先对齐、补登记（reconcile，写不回去时用对齐后的）
fn meta_with_entry(dir: &Path, id: &str) -> Result<(MetaFile, usize)> {
    let meta = read_meta(dir)?;
    if let Some(idx) = meta.find(id) {
        return Ok((meta, idx));
    }
    let (meta, _) = reconcile(dir)?;
    let idx = meta.find(id).ok_or("待办不存在，可能已被删除或移动")?;
    Ok((meta, idx))
}

fn read_meta(dir: &Path) -> Result<MetaFile> {
    let path = dir.join(META_FILE);
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(MetaFile::default()),
        Err(e) => return Err(format!("读取元数据失败：{e}")),
    };
    match serde_json::from_slice::<MetaFile>(strip_bom(&bytes)) {
        Ok(m) => Ok(m),
        Err(_) => {
            // 损坏的元数据留档后重建（正文都在 .md 里，丢的只是标题/完成状态）
            let backup = dir.join(format!("{META_FILE}.broken-{}", Local::now().format("%Y%m%d%H%M%S")));
            if fs::rename(&path, backup).is_ok() {
                note_own(&path);
            }
            Ok(MetaFile::default())
        }
    }
}

fn write_meta(dir: &Path, meta: &MetaFile) -> Result<()> {
    let data = MetaFile {
        version: 1,
        todos: meta.todos.clone(),
    };
    let json = serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?;
    atomic_write(&dir.join(META_FILE), &json).map_err(|e| format!("写入元数据失败：{e}"))
}

// ---------------------------------------------------------------------------
// 项目的顺序：每一层（工作区的顶层、各级项目里的下一级子项目）一个 ORDER_FILE，放在那一层的文件夹（工作区、父项目）里
// ---------------------------------------------------------------------------

/// 读文件夹 dir 里记着的那一层项目的顺序；没有、读不出来、手改坏了（不是 JSON、格式不对）的当成没有
fn read_order(dir: &Path) -> ProjectOrder {
    fs::read(dir.join(ORDER_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(strip_bom(&bytes)).ok())
        .unwrap_or_default()
}

/// 写那一层项目的顺序：先去掉已经没有对应项目（dir 里的文件夹）的名字和重复的；什么都不用记（没有顺序、
/// 不是手动排序）时删掉这个文件
fn write_order(dir: &Path, mut o: ProjectOrder) -> Result<()> {
    let present: HashSet<String> = list_subdirs(dir)?.into_iter().map(|(n, _)| n.to_lowercase()).collect();
    let mut seen = HashSet::new();
    o.order.retain(|n| {
        let key = n.to_lowercase();
        present.contains(&key) && seen.insert(key)
    });
    if !o.manual && o.order.is_empty() {
        return clear_order(dir);
    }
    o.version = 1;
    let json = serde_json::to_vec_pretty(&o).map_err(|e| e.to_string())?;
    let path = dir.join(ORDER_FILE);
    if fs::read(&path).is_ok_and(|old| old == json) {
        return Ok(());
    }
    let time = dir_time(dir);
    atomic_write(&path, &json).map_err(|e| format!("保存项目的顺序失败：{e}"))?;
    restore_dir_time(dir, time);
    Ok(())
}

/// 删掉文件夹 dir 里记着的项目的顺序；没有时什么都不做
fn clear_order(dir: &Path) -> Result<()> {
    let path = dir.join(ORDER_FILE);
    let time = dir_time(dir);
    match fs::remove_file(&path) {
        Ok(()) => {
            note_own(&path);
            restore_dir_time(dir, time);
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("保存项目的顺序失败：{e}")),
    }
}

/// 那一层的顺序里去掉名字是 name（不分大小写）的项目：删掉、移走了，或者新建、恢复了同名的（没排过，排在后面）。
/// 没记着它时什么都不写
fn forget_in_order(dir: &Path, name: &str) -> Result<()> {
    let mut o = read_order(dir);
    let Some(i) = o.position(name) else { return Ok(()) };
    o.order.remove(i);
    write_order(dir, o)
}

/// 项目改名后，在那一层的顺序里的位置不变；没记着它时什么都不写。记着的旧名字（外部删掉、改名的）里有和新名字同名的
/// 去掉：不然写的时候去重会留下前面那个，位置就变了
fn rename_in_order(dir: &Path, old: &str, new: &str) -> Result<()> {
    let mut o = read_order(dir);
    let Some(i) = o.position(old) else { return Ok(()) };
    let new_key = new.to_lowercase();
    let mut at = 0;
    o.order.retain(|n| {
        let keep = at == i || n.to_lowercase() != new_key;
        at += 1;
        keep
    });
    let i = o.position(old).unwrap_or(0);
    o.order[i] = new.to_string();
    write_order(dir, o)
}

/// 文件夹 dir 和它下面各级项目文件夹里记着的项目的顺序都去掉（项目从按名称排的工作区移到手动排序的工作区时）
fn clear_orders_under(dir: &Path) {
    let _ = clear_order(dir);
    for (_, d) in project_dirs(dir).unwrap_or_default() {
        let _ = clear_order(&d);
    }
}

/// 文件夹现在的修改时间（写项目的顺序前记下，写完放回去）
fn dir_time(dir: &Path) -> Option<SystemTime> {
    fs::metadata(dir).and_then(|m| m.modified()).ok()
}

/// 把文件夹的修改时间放回 time：项目的顺序写在工作区、父项目的文件夹里，写临时文件再改名、删掉文件都会改掉文件夹的
/// 修改时间，首页工作区卡片的「更新于」看的就是工作区文件夹的修改时间，调整顺序不算修改。放不回去时不管
fn restore_dir_time(dir: &Path, time: Option<SystemTime>) {
    let Some(time) = time else { return };
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        // 打开文件夹要带 FILE_FLAG_BACKUP_SEMANTICS
        OpenOptions::new().write(true).custom_flags(0x0200_0000).open(dir)
    };
    #[cfg(not(windows))]
    let f = File::open(dir);
    if let Ok(f) = f {
        let _ = f.set_modified(time);
    }
}

/// 工作区 ws_dir 里的项目（project_dirs 列出的路径和目录）在各自那一层的顺序里排第几（路径 → 位置，没排过的不在里面），
/// 和这个工作区的项目是不是手动排序。哪一级的项目都按它所在的文件夹（工作区、父项目）里的顺序；每个文件夹只读一次，
/// 只读有子项目的
fn project_ranks(ws_dir: &Path, projects: &[(String, PathBuf)]) -> (bool, HashMap<String, i64>) {
    let top = read_order(ws_dir);
    let mut levels: HashMap<&Path, HashMap<String, i64>> = HashMap::new();
    levels.insert(ws_dir, top.ranks());
    let mut out = HashMap::new();
    for (path, dir) in projects {
        let Some(level) = dir.parent() else { continue };
        let ranks = levels.entry(level).or_insert_with(|| read_order(level).ranks());
        if let Some(&r) = ranks.get(&split_project(path).1.to_lowercase()) {
            out.insert(path.clone(), r);
        }
    }
    (top.manual, out)
}

fn summary_of(m: &TodoMeta, file_mtime: i64, preview: String) -> TodoSummary {
    TodoSummary {
        id: m.id.clone(),
        title: m.title.clone(),
        preview,
        done: m.done,
        created_at: m.created_at,
        updated_at: m.updated_at.max(file_mtime),
        done_at: m.done_at,
        pinned: m.pinned,
        order: m.order,
        tags: m.tags.clone(),
        priority: m.priority,
    }
}

/// 生成形如 `20260926-153012` 的 id，同一秒内重复则追加 `-2`、`-3`…
fn unique_id(dir: &Path, meta: &MetaFile) -> String {
    let base = Local::now().format("%Y%m%d-%H%M%S").to_string();
    if !id_taken(dir, meta, &base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !id_taken(dir, meta, id))
        .expect("infinite iterator")
}

/// 项目目录 dir 里 id 已经有人用了：元数据里有、有这个 .md，或者有这个附件目录（外部留下的、没有对应待办的）
fn id_taken(dir: &Path, meta: &MetaFile, id: &str) -> bool {
    meta.find(id).is_some() || dir.join(format!("{id}.md")).exists() || assets_dir(dir, id).exists()
}

fn is_generated_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() >= 15
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'-'
        && b[9..15].iter().all(u8::is_ascii_digit)
        && (b.len() == 15 || (b[15] == b'-' && b.len() > 16 && b[16..].iter().all(u8::is_ascii_digit)))
}

// ---------------------------------------------------------------------------
// 文本处理
// ---------------------------------------------------------------------------

pub(crate) fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
}

struct Decoded {
    /// 正文，换行统一成 \n（编辑器、搜索、预览、比较内容时都不用管原来是哪种换行）
    text: String,
    encoding: TextEncoding,
    /// 原来的换行以 \r\n 为主（Windows 的记事本等写的）：保存时换回 \r\n
    crlf: bool,
}

/// 识别编码并解码正文：有 BOM 按 BOM，没有就先试 UTF-8、再试 GBK；都不行时尽量解出来并标记为 Unknown。
/// `complete` 为 false 表示 bytes 只是文件开头，末尾可能截在字符中间。
fn decode_text(bytes: &[u8], complete: bool) -> Decoded {
    let bom = Encoding::for_bom(bytes);
    let body = &bytes[bom.map_or(0, |(_, len)| len)..];
    let found = match bom {
        Some((enc, _)) => {
            let kind = if enc == UTF_8 { TextEncoding::Utf8 } else { TextEncoding::Utf16 };
            decode_strict(enc, body, complete).map(|t| (t, kind))
        }
        None => decode_strict(UTF_8, body, complete)
            .map(|t| (t, TextEncoding::Utf8))
            .or_else(|| decode_strict(GB18030, body, complete).map(|t| (t, TextEncoding::Gbk))),
    };
    let (text, encoding) = found.unwrap_or_else(|| {
        let enc = bom.map_or(UTF_8, |(enc, _)| enc);
        (enc.decode_without_bom_handling(body).0.into_owned(), TextEncoding::Unknown)
    });
    let crlf_count = text.matches("\r\n").count();
    let crlf = crlf_count > text.matches('\n').count() - crlf_count;
    Decoded { text: text.replace("\r\n", "\n"), encoding, crlf }
}

/// 按指定编码严格解码：有非法字节，或解出了 NUL（正常文本不会有，多半是不带 BOM 的 UTF-16 或二进制文件，
/// GBK 也能把它们“解”成功）都返回 None
fn decode_strict(enc: &'static Encoding, bytes: &[u8], last: bool) -> Option<String> {
    let mut decoder = enc.new_decoder_without_bom_handling();
    let mut out = String::with_capacity(decoder.max_utf8_buffer_length_without_replacement(bytes.len())?);
    match decoder.decode_to_string_without_replacement(bytes, &mut out, last) {
        (DecoderResult::InputEmpty, _) if !out.contains('\0') => Some(out),
        _ => None,
    }
}

fn read_preview(path: &Path) -> String {
    let mut buf = Vec::new();
    if let Ok(f) = File::open(path) {
        let _ = f.take(PREVIEW_READ_BYTES).read_to_end(&mut buf);
    }
    // 读满了说明后面还有内容，截断位置可能落在多字节字符中间
    let text = decode_text(&buf, (buf.len() as u64) < PREVIEW_READ_BYTES).text;
    make_preview(text.trim_end_matches('\u{FFFD}'))
}

/// 全文搜索用：读整个正文（识别编码），读不了的当成空的
fn read_text(path: &Path) -> String {
    fs::read(path).map(|b| decode_text(&b, true).text).unwrap_or_default()
}

/// 不区分大小写地比较时用的写法：逐字转成小写。转小写后变成好几个字的（极少见）保持原样，
/// 这样转换前后字数一样，查到的位置能对回原文
fn fold(text: &str) -> String {
    text.chars()
        .map(|c| {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) => l,
                _ => c,
            }
        })
        .collect()
}

/// 全文搜索的结果里显示的一段：命中处（folded 里的字节位置 at，关键字 len 个字）前后各带一些字，
/// 空白（含换行）合并成一个空格，前后被截掉的地方加省略号
fn snippet(t: &CachedText, at: usize, len: usize) -> String {
    let start = t.folded[..at].chars().count();
    let from = start.saturating_sub(SNIPPET_BEFORE);
    let to = start + len + SNIPPET_AFTER;
    let mut out = String::new();
    if from > 0 {
        out.push('…');
    }
    let mut space = false;
    for c in t.text.chars().skip(from).take(to - from) {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() && !out.ends_with('…') {
            out.push(' ');
        }
        space = false;
        out.push(c);
    }
    if t.text.chars().nth(to).is_some() {
        out.push('…');
    }
    out
}

/// 取正文开头的若干字符：去掉标题/列表/引用等 Markdown 行首标记，多行合并为一行
pub fn make_preview(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0;
    for line in text.lines() {
        let line = strip_line_marker(line.trim());
        if line.is_empty() || line.starts_with("```") || line.starts_with("---") {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
            count += 1;
        }
        for ch in line.chars() {
            if count >= PREVIEW_CHARS {
                return out;
            }
            out.push(ch);
            count += 1;
        }
    }
    out
}

fn strip_line_marker(mut s: &str) -> &str {
    s = s.trim_start_matches(['#', '>']).trim_start();
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = s.strip_prefix(marker) {
            s = rest.trim_start();
            break;
        }
    }
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        if let Some(rest) = s[digits..].strip_prefix(". ") {
            s = rest.trim_start();
        }
    }
    for marker in ["[ ] ", "[x] ", "[X] "] {
        if let Some(rest) = s.strip_prefix(marker) {
            s = rest.trim_start();
            break;
        }
    }
    s
}

/// 快速记录的一段文字拆成标题和正文：第一行（跳过开头的空行）当标题，其余当正文（去掉开头的空行和结尾的空白）；
/// 第一行比标题的长度上限还长时，整段都当正文、标题留空（左侧显示正文开头）
pub fn split_quick_note(text: &str) -> (String, String) {
    let text = text.replace("\r\n", "\n");
    let mut lines = text.lines().skip_while(|l| l.trim().is_empty());
    let Some(first) = lines.next() else {
        return (String::new(), String::new());
    };
    let first = first.trim();
    if first.chars().count() > MAX_TITLE_CHARS {
        return (String::new(), text.trim().to_string());
    }
    let body: Vec<&str> = lines.skip_while(|l| l.trim().is_empty()).collect();
    (clean_title(first), body.join("\n").trim_end().to_string())
}

fn clean_title(title: &str) -> String {
    let one_line: String = title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    one_line.trim().chars().take(MAX_TITLE_CHARS).collect()
}

// ---------------------------------------------------------------------------
// 标签
// ---------------------------------------------------------------------------

/// 规整一个标签名：去掉首尾空白和开头的 #（全角的 ＃ 也算，「#工作」就是「工作」）；不能为空、不超过 20 个字，
/// 不能有逗号（半角、全角）和换行
pub fn clean_tag(raw: &str) -> Result<String> {
    let tag = raw.trim().trim_start_matches(['#', '＃']).trim();
    if tag.is_empty() {
        return Err("标签不能为空".into());
    }
    if tag.chars().count() > MAX_TAG_CHARS {
        return Err(format!("标签不能超过 {MAX_TAG_CHARS} 个字"));
    }
    if tag.chars().any(|c| c == ',' || c == '，' || c.is_control()) {
        return Err("标签里不能有逗号和换行".into());
    }
    Ok(tag.to_string())
}

/// 两个标签算同一个：不区分大小写
fn same_tag(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// 不区分大小写地去重，保留先出现的（和它的写法），顺序不变
fn clean_tags(tags: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        if !out.iter().any(|x| same_tag(x, &t)) {
            out.push(t);
        }
    }
    out
}

/// 一条待办的标签里的 from（不区分大小写）改名成 to：已经有 to 的（不区分大小写，不是 from 自己）去掉 from，
/// 就是合并到 to；只改大小写的换成新的写法。返回改了没有
fn rename_tag_in(tags: &mut Vec<String>, from: &str, to: &str) -> bool {
    let Some(i) = tags.iter().position(|t| same_tag(t, from)) else {
        return false;
    };
    if tags.iter().enumerate().any(|(j, t)| j != i && same_tag(t, to)) {
        tags.remove(i);
        return true;
    }
    if tags[i] == to {
        return false;
    }
    tags[i] = to.to_string();
    true
}

// ---------------------------------------------------------------------------
// 名称校验（Windows 文件名规则）
// ---------------------------------------------------------------------------

pub(crate) const INVALID_CHARS: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// 访问已有条目时的宽松校验：只防路径穿越和非法字符
pub(crate) fn check_component(name: &str, what: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.chars().any(|c| INVALID_CHARS.contains(&c) || c.is_control())
    {
        return Err(format!("无效的{what}名称"));
    }
    Ok(())
}

/// 新建/重命名时的严格校验，返回去掉首尾空白后的名称
pub fn normalize_name(raw: &str, what: &str) -> Result<String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(format!("{what}名称不能为空"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("{what}名称不能超过 {MAX_NAME_CHARS} 个字符"));
    }
    if name.chars().any(|c| INVALID_CHARS.contains(&c) || c.is_control()) {
        return Err(format!("{what}名称不能包含下列字符：\\ / : * ? \" < > |"));
    }
    if name.starts_with('.') || name.ends_with('.') {
        return Err(format!("{what}名称不能以“.”开头或结尾"));
    }
    if is_reserved_name(name) {
        return Err(format!("“{name}”是 Windows 保留名称，请换一个"));
    }
    Ok(name.to_string())
}

/// Windows 的保留名称，不能用作文件名：CON、PRN、AUX、NUL，COM0～COM9、LPT0～LPT9 和带上标数字的 COM¹～COM³、LPT¹～LPT³
/// （微软的文档「Naming Files, Paths, and Namespaces」里列的），以及控制台的 CONIN$、CONOUT$。不分大小写；带扩展名的
/// （NUL.txt、NUL.tar.gz）、扩展名前面有空格的（「NUL .txt」）也算
pub(crate) fn is_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let Some(n) = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")) else { return false };
    let mut chars = n.chars();
    matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
}

// ---------------------------------------------------------------------------
// 项目路径：顶层项目是名字，下一级用 / 连起来：「父项目/子项目/孙项目」…，层数不限
// ---------------------------------------------------------------------------

/// 项目路径里父项目和子项目之间的分隔符；名字里不能有它，不会和名字混淆
pub const PROJECT_SEP: char = '/';

/// 访问已有项目时拆开路径：每级是一层文件夹，只防路径穿越和非法字符
fn project_parts(project: &str) -> Result<Vec<&str>> {
    let parts: Vec<&str> = project.split(PROJECT_SEP).collect();
    for p in &parts {
        check_component(p, "项目")?;
    }
    Ok(parts)
}

/// 拆成父项目（顶层项目没有；可以有好几级，如「A/B」）和它自己的名字；不校验
fn split_project(project: &str) -> (Option<&str>, &str) {
    match project.rsplit_once(PROJECT_SEP) {
        Some((parent, name)) => (Some(parent), name),
        None => (None, project),
    }
}

fn join_project(parent: Option<&str>, name: &str) -> String {
    match parent {
        Some(p) => format!("{p}{PROJECT_SEP}{name}"),
        None => name.to_string(),
    }
}

/// 提示里的项目路径：父项目 / 子项目 / …
fn project_label(project: &str) -> String {
    project.replace(PROJECT_SEP, " / ")
}

/// 提示里的位置：工作区 / 父项目 / 子项目
fn place_label(ws: &str, project: Option<&str>) -> String {
    match project {
        Some(p) => format!("{ws} / {}", project_label(p)),
        None => ws.to_string(),
    }
}

// ---------------------------------------------------------------------------
// 路径长度
// ---------------------------------------------------------------------------

/// 一般的 Windows 程序能用的路径最长有多少个字符：MAX_PATH 是 260，含结尾的 NUL。Rust 自己读写更长的路径没问题，
/// 但资源管理器、用默认程序打开时的编辑器、系统回收站多半打不开
pub const MAX_PATH_CHARS: usize = 259;

/// 删除后放进软件的回收站时路径最多会长多少：删除整个工作区时 `{数据目录}\{工作区}\…` 变成
/// `{数据目录}\.recycle\{id}\{工作区}\…`（`\.recycle\` 10 个字符，id 19～22 个字符）；删除项目、待办时不会比这更长
pub const RECYCLE_ROOM: usize = 32;

/// 软件里新建、移动、改名后路径不能超过的长度（227）：再给软件的回收站留出 RECYCLE_ROOM，删除以后还能整个移到系统回收站
pub const PATH_LIMIT: usize = MAX_PATH_CHARS - RECYCLE_ROOM;

/// 项目文件夹里要给待办的文件名留出来的长度：`\20260926-153012-99.md`
const TODO_FILE_ROOM: usize = 22;

/// 路径有多少个字符，和 Windows 一样按 UTF-16 算（一个汉字一个，表情符号两个）
pub(crate) fn path_len(p: &Path) -> usize {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str().encode_wide().count()
    }
    #[cfg(not(windows))]
    {
        p.to_string_lossy().encode_utf16().count()
    }
}

/// 路径太长时的提示：n 个字符，超过了 limit（PATH_LIMIT 或 MAX_PATH_CHARS）；place 是提示里写的位置（工作区 / 项目 / …）
fn too_long(n: usize, limit: usize, place: &str) -> String {
    let why = if limit == MAX_PATH_CHARS {
        format!("超过了 Windows 的上限（{MAX_PATH_CHARS} 个），资源管理器和别的程序会打不开")
    } else {
        format!(
            "超过了 {limit} 个（Windows 的资源管理器和别的程序最多只能打开 {MAX_PATH_CHARS} 个字符的路径，删除后在软件的回收站里路径还会长 {RECYCLE_ROOM} 个字符）"
        )
    };
    format!("路径太长：「{place}」里的文件路径会有 {n} 个字符，{why}。请把名字改短一些，或者少建几层子项目")
}

/// 新建项目文件夹 dir 前检查：加上待办文件名的长度不超过 PATH_LIMIT
fn check_new_folder(dir: &Path, place: &str) -> Result<()> {
    let n = path_len(dir) + TODO_FILE_ROOM;
    if n <= PATH_LIMIT {
        return Ok(());
    }
    Err(too_long(n, PATH_LIMIT, place))
}

/// 把已有的 src（项目、工作区的目录，或待办的文件）放到 dst 之前检查（移动、改名、恢复）。base 是它原来所在的地方：
/// 移动、改名时就是 src，从回收站恢复时是删除前的位置。
/// - dst 不比 base 长：里面的路径都不会变长，不检查（恢复到原来的地方、用原来的名字时一定能恢复，改短、一样长时一定能改）
/// - 变长时：里面每个文件、文件夹的路径都不能超过 PATH_LIMIT；原来还放得下新待办的项目文件夹（加上待办文件名的长度不超过
///   PATH_LIMIT）移过去后也要放得下。原来就放不下的（在资源管理器里建得很深的）不因为要留的长度而不让动。
///   . 开头的文件夹（图片的附件目录 .assets 等）和它里面的文件夹不是项目，不用留；里面的图片和别的文件一样不能超过 PATH_LIMIT
fn check_grow(src: &Path, base: &Path, dst: &Path, place: &str) -> Result<()> {
    grow_check(src, base, dst, place, true)
}

/// 同 check_grow，src 是一条待办的附件目录（`.assets\{id}`，跟着待办移动、恢复、另存时复制）：里面没有项目
fn check_assets_grow(src: &Path, base: &Path, dst: &Path, place: &str) -> Result<()> {
    grow_check(src, base, dst, place, false)
}

/// check_grow、check_assets_grow：project 是 src 是不是项目、工作区的目录（要给里面的项目文件夹留出待办文件名的长度）
fn grow_check(src: &Path, base: &Path, dst: &Path, place: &str, project: bool) -> Result<()> {
    let (from, to) = (path_len(base), path_len(dst));
    if to <= from {
        return Ok(());
    }
    // 一个文件夹（或文件）的路径从 from + rel 变成 to + rel，rel 是它在 src 下面的那一段（含开头的分隔符）
    let mut worst = 0;
    let mut judge = |rel: usize, folder: bool| {
        let (old, new) = (from + rel, to + rel);
        let room = if folder && old + TODO_FILE_ROOM <= PATH_LIMIT { TODO_FILE_ROOM } else { 0 };
        if new + room > PATH_LIMIT {
            worst = worst.max(new + room);
        }
    };
    if !src.is_dir() {
        judge(0, false);
    } else {
        judge(0, project);
        let mut stack = vec![(src.to_path_buf(), 0, project)];
        while let Some((dir, rel, in_project)) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let here = rel + 1 + path_len(Path::new(&name));
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    // . 开头的文件夹和它里面的文件夹都不是项目，不会往里面建待办
                    let sub = in_project && !name.to_string_lossy().starts_with('.');
                    judge(here, sub);
                    stack.push((entry.path(), here, sub));
                } else {
                    judge(here, false);
                }
            }
        }
    }
    if worst == 0 {
        return Ok(());
    }
    Err(too_long(worst, PATH_LIMIT, place))
}

// ---------------------------------------------------------------------------
// 文件系统辅助
// ---------------------------------------------------------------------------

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// 列出子目录（跳过 . 开头的隐藏目录，例如 .trash）
fn list_subdirs(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let entries = fs::read_dir(dir).map_err(|e| format!("读取目录失败：{e}"))?;
    let mut out = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        out.push((name, entry.path()));
    }
    Ok(out)
}

/// 工作区里的全部项目（路径和目录）：项目文件夹里的子文件夹是子项目，子项目里的子文件夹也是，层数不限。
/// 每个项目后面跟着它的各级子项目（列完一个项目的子项目再列下一个，同资源管理器的树）。
/// 给的是项目的目录时列出的是它的各级子项目，路径从它下一级算起。用栈不用递归：外部建的文件夹再深也不会栈溢出
fn project_dirs(ws_dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    // 倒着放进栈里，先拿出来的是读目录时排在前面的
    let mut stack: Vec<(String, PathBuf)> = list_subdirs(ws_dir)?.into_iter().rev().collect();
    while let Some((path, dir)) = stack.pop() {
        let subs = list_subdirs(&dir)?;
        stack.extend(subs.into_iter().rev().map(|(name, d)| (format!("{path}{PROJECT_SEP}{name}"), d)));
        out.push((path, dir));
    }
    Ok(out)
}

fn create_child_dir(parent: &Path, name: &str, what: &str) -> Result<()> {
    let dir = parent.join(name);
    if dir.exists() {
        return Err(format!("已存在同名{what}「{name}」"));
    }
    fs::create_dir(&dir).map_err(|e| format!("创建{what}失败：{e}"))?;
    note_own(&dir);
    Ok(())
}

fn rename_dir(dir: &Path, parent: &Path, old: &str, new: &str, what: &str) -> Result<()> {
    if old == new {
        return Ok(());
    }
    let target = parent.join(new);
    // Windows 不区分大小写：只改大小写时目标“已存在”的就是自己（é/É、全角的ａ/Ａ、希腊字母、西里尔字母也是）
    if target.exists() && !same_name_ignoring_case(old, new) {
        return Err(format!("已存在同名{what}「{new}」"));
    }
    fs::rename(dir, &target)
        .map_err(|e| format!("重命名失败，可能有文件正被其他程序占用：{e}"))?;
    note_own(dir);
    note_own(&target);
    Ok(())
}

/// 两个文件名在 Windows 上是不是同一个（只差大小写）：NTFS 比较文件名时逐个 UTF-16 字符查大写表，
/// 不只是 ASCII 字母，é/É、全角的ａ/Ａ、希腊字母、西里尔字母也都算同一个。这里逐个字符按 Unicode 的大写比，
/// 只认一个字对一个字的（同大写表：ß 的大写是两个字的 SS，不算；基本多文种平面以外的字大写表里没有，也不算）
fn same_name_ignoring_case(a: &str, b: &str) -> bool {
    fn upper(c: char) -> char {
        let mut u = c.to_uppercase();
        match (u.next(), u.next()) {
            (Some(x), None) if u32::from(c) <= 0xFFFF && u32::from(x) <= 0xFFFF => x,
            _ => c,
        }
    }
    a.chars().count() == b.chars().count() && a.chars().zip(b.chars()).all(|(x, y)| upper(x) == upper(y))
}

/// 先写临时文件、落盘（sync_all）后再改名替换：任何时候断电、蓝屏，path 要么是原来的、要么是新的，
/// 不会只写了一半，也不会成了空文件或全是 0（不落盘就改名的话，改名可能先于内容到盘上）。
/// 改名遇到一会儿就好的失败（杀毒软件、网盘、索引服务刚好开着它）时稍等再试几次（retrying）；只读的文件等也没用，不等。
/// 还不行时退回直接改写 path：目标被其他程序以允许写、但不允许替换（没给 FILE_SHARE_DELETE）的方式一直开着时
/// （有的编辑器、同步、备份软件会这样），只有这样才存得上，不然要等那个程序关掉。直接改写不先清空文件：写完新内容再截掉
/// 后面多出来的、落盘，中途出事时文件不会是空的（但可能新旧混在一起）。写好后记下是软件自己写的（临时文件监听时本来就不算）
pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    replace_file(path, data, |from, to| fs::rename(from, to))
}

/// atomic_write 的实现，rename 是改名用的函数（单元测试里换成会失败的，Linux 上做不出改名失败、直接写却能成的情况）
fn replace_file(path: &Path, data: &[u8], mut rename: impl FnMut(&Path, &Path) -> io::Result<()>) -> io::Result<()> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    if let Err(e) = write_synced(&tmp, data) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let read_only = fs::metadata(path).is_ok_and(|m| m.permissions().readonly());
    let replaced = if read_only { rename(&tmp, path) } else { retrying(|| rename(&tmp, path)) };
    if replaced.is_err() {
        let _ = fs::remove_file(&tmp);
        overwrite_in_place(path, data)?;
    }
    note_own(path);
    Ok(())
}

/// 新建（已有的清空）文件 path，写进 data 并落盘
fn write_synced(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(data)?;
    file.sync_all()
}

/// 直接改写文件 path（不在时新建）：不先清空，写进 data、截掉后面多出来的，再落盘
fn overwrite_in_place(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    file.write_all(data)?;
    file.set_len(data.len() as u64)?;
    file.sync_all()
}

// ---------------------------------------------------------------------------
// 图片（附件目录）
// ---------------------------------------------------------------------------

/// 项目目录 dir 里待办 id 的附件目录
fn assets_dir(dir: &Path, id: &str) -> PathBuf {
    dir.join(ASSETS_DIR).join(&*assets_name(id))
}

/// 待办 id 的附件目录叫什么：一般就是 id。id 是外部放进来的 .md 的文件名，可能以空格或「.」结尾（「会议 .md」），
/// Windows 会去掉路径最后一段末尾的空格和点、中间各段的却留着：建「.assets\会议 」建出来的是「.assets\会议」，
/// 往「.assets\会议 \图片.png」里存时又找不到这个文件夹。这样的 id 去掉末尾的空格和点、再加上「_」（「会议_」），
/// 不和去掉后正好是那个名字的待办（「会议.md」）共用一个附件目录
fn assets_name(id: &str) -> Cow<'_, str> {
    let trimmed = id.trim_end_matches([' ', '.']);
    if trimmed.len() == id.len() {
        Cow::Borrowed(id)
    } else {
        Cow::Owned(format!("{trimmed}_"))
    }
}

/// 附件目录里的图片写进正文的地址：相对于 .md 文件，用 /（Typora、VS Code 都认）
fn asset_link(id: &str, name: &str) -> String {
    format!("{ASSETS_DIR}/{}/{name}", assets_name(id))
}

fn is_image_ext(ext: &str) -> bool {
    IMAGE_EXTS.contains(&ext)
}

/// 把附件目录 from 移到 to（to 的上级 `.assets` 不在时先建）；from 不在时什么都不做，返回 false。
/// 记下是软件自己写的（`.assets` 里的变化监听时本来就不算）
fn move_assets(from: &Path, to: &Path) -> io::Result<bool> {
    if !from.is_dir() {
        return Ok(false);
    }
    if let Some(parent) = to.parent().filter(|p| !p.is_dir()) {
        fs::create_dir_all(parent)?;
        note_own(parent);
    }
    fs::rename(from, to)?;
    note_own(from);
    note_own(to);
    Ok(true)
}

/// 项目目录 dir 里的 `.assets` 空了（待办移走、删除了）时删掉，不在资源管理器里留个空文件夹；不空时什么都不做
fn remove_empty_assets(dir: &Path) {
    let assets = dir.join(ASSETS_DIR);
    if fs::remove_dir(&assets).is_ok() {
        note_own(&assets);
    }
}

/// 复制整个文件夹（另存为新待办时复制附件目录），记下复制出来的是软件自己写的
fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    note_own(to);
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
            note_own(&target);
        }
    }
    Ok(())
}

/// 两个文件的内容一样（拖进来的图片和附件目录里已有的同名文件）
fn same_content(a: &Path, b: &Path) -> bool {
    let len = |p: &Path| fs::metadata(p).map(|m| m.len()).ok();
    len(a).is_some() && len(a) == len(b) && fs::read(a).ok().is_some_and(|x| fs::read(b).ok() == Some(x))
}

/// 附件目录 assets 里的图片的文件名最多能有多少个字符：图片的完整路径不超过 PATH_LIMIT（同软件里新建的别的东西，
/// 删除连同项目、工作区进回收站后还能整个移到系统回收站）。一个字的名字加上扩展名 ext 都放不下时说明路径太长，不存
fn image_name_room(assets: &Path, ext: &str, place: &str) -> Result<usize> {
    let used = path_len(assets) + 1;
    let least = 1 + if ext.is_empty() { 0 } else { 1 + ext.encode_utf16().count() };
    if used + least > PATH_LIMIT {
        return Err(too_long(used + least, PATH_LIMIT, place));
    }
    Ok(PATH_LIMIT - used)
}

/// 附件目录里的文件名依次试：stem.ext、stem-2.ext、stem-3.ext…（ext 为空时没有扩展名），每个不超过 room 个字符
/// （按 UTF-16 算，同 path_len）；放不下时把 stem 的末尾截短（至少留一个字），返回的第二项是截短了没有。
/// 加上序号后一个字都放不下了就到头
fn fitting_names<'a>(stem: &'a str, ext: &'a str, room: usize) -> impl Iterator<Item = (String, bool)> + 'a {
    (1..).map_while(move |n| {
        let suffix = if n == 1 { String::new() } else { format!("-{n}") };
        let tail = if ext.is_empty() { suffix } else { format!("{suffix}.{ext}") };
        let mut left = room.checked_sub(tail.encode_utf16().count())?;
        let mut cut: String = stem
            .chars()
            .take_while(|c| match left.checked_sub(c.len_utf16()) {
                Some(rest) => {
                    left = rest;
                    true
                }
                None => false,
            })
            .collect();
        // 截短后正好成了 Windows 的保留名称（Auxiliary 截成 Aux）：再短一个字
        while !cut.is_empty() && is_reserved_name(&format!("{cut}{tail}")) {
            cut.pop();
        }
        (!cut.is_empty()).then(|| (format!("{cut}{tail}"), cut.len() < stem.len()))
    })
}

/// 拖进来的文件的名字（不含扩展名）用作附件目录里的文件名：Windows 文件名里不能用的字符、控制字符和 #（Markdown
/// 里会被当成网址的锚点）换成 _，去掉首尾的空白和点；是保留名称（CON 等）的后面加 _，空了的叫「图片」
fn clean_file_stem(stem: &str) -> String {
    let cleaned: String = stem
        .chars()
        .map(|c| if INVALID_CHARS.contains(&c) || c == '#' || c.is_control() { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        return "图片".into();
    }
    if is_reserved_name(cleaned) {
        return format!("{cleaned}_");
    }
    cleaned.to_string()
}

/// 去掉路径里的 . 和 ..（不碰磁盘，不解析快捷方式）；.. 到了根目录就不再往上
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// 百分号转义 id 时不转的字符（同网址里的 unreserved）
const LINK_SAFE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

/// 正文 text 里地址以 `.assets/{old}/`（或 `./.assets/{old}/`）开头的改成 `.assets/{new}/`，别处不动；没有要改的返回 None。
/// 地址的开头：前面是 `(`、`<`（`![](…)`、`![](<…>)`）、引号（HTML 的 `src="…"`）、空白（`[引用]: 地址`）或正文开头。
/// id 里有空格、中文时别的程序可能写成 %20 之类的转义，也认；写成 \ 分隔的也认
pub(crate) fn rewrite_asset_links(text: &str, old: &str, new: &str) -> Option<String> {
    // 地址里的是附件目录的名字（assets_name），不一定就是 id
    let (old, new) = (assets_name(old), assets_name(new));
    let (old, new) = (old.as_ref(), new.as_ref());
    if old == new {
        return None;
    }
    let encode = |id: &str| utf8_percent_encode(id, LINK_SAFE).to_string();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (from, to) in [
        (format!("{ASSETS_DIR}/{old}/"), format!("{ASSETS_DIR}/{new}/")),
        (format!("{ASSETS_DIR}/{}/", old.replace(' ', "%20")), format!("{ASSETS_DIR}/{}/", new.replace(' ', "%20"))),
        (format!("{ASSETS_DIR}/{}/", encode(old)), format!("{ASSETS_DIR}/{}/", encode(new))),
        (format!("{ASSETS_DIR}\\{old}\\"), format!("{ASSETS_DIR}\\{new}\\")),
    ] {
        if !pairs.iter().any(|(f, _)| *f == from) {
            pairs.push((from, to));
        }
    }
    let at_link_start = |before: &str| {
        let before = before.strip_suffix("./").or_else(|| before.strip_suffix(".\\")).unwrap_or(before);
        before.chars().next_back().is_none_or(|c| matches!(c, '(' | '<' | '"' | '\'') || c.is_whitespace())
    };
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (at, _) in text.match_indices(ASSETS_DIR) {
        if at < copied || !at_link_start(&text[..at]) {
            continue;
        }
        if let Some((from, to)) = pairs.iter().find(|(f, _)| text[at..].starts_with(f.as_str())) {
            out.push_str(&text[copied..at]);
            out.push_str(to);
            copied = at + from.len();
        }
    }
    if copied == 0 {
        return None;
    }
    out.push_str(&text[copied..]);
    Some(out)
}

/// 待办换了 id（移动、恢复时重名）后，正文 path 里指向原来附件目录的地址改成新的 id（rewrite_asset_links）。
/// 是软件自己的写入：.md 的修改时间留着原来的（移动、恢复不算修改），记进 OwnWrites。只改 UTF-8 的正文，
/// 换行和开头的 BOM 原样留着；读写失败时不改（图片显示不出来，正文不受影响）
fn relink_assets(path: &Path, old: &str, new: &str) {
    const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let Ok(bytes) = fs::read(path) else { return };
    let body = bytes.strip_prefix(BOM).unwrap_or(&bytes);
    let Ok(text) = std::str::from_utf8(body) else { return };
    let Some(relinked) = rewrite_asset_links(text, old, new) else { return };
    let modified = fs::metadata(path).and_then(|m| m.modified()).ok();
    let head: &[u8] = if body.len() < bytes.len() { BOM } else { &[] };
    if atomic_write(path, &[head, relinked.as_bytes()].concat()).is_err() {
        return;
    }
    if let Some(t) = modified {
        if let Ok(f) = File::options().write(true).open(path) {
            let _ = f.set_modified(t);
        }
    }
    note_own(path);
}

fn now_ms() -> i64 {
    to_ms(Ok(SystemTime::now())).unwrap_or(0)
}

fn to_ms(t: io::Result<SystemTime>) -> Option<i64> {
    t.ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as i64)
}

fn mtime_ms(path: &Path) -> Option<i64> {
    to_ms(fs::metadata(path).and_then(|m| m.modified()))
}

// ---------------------------------------------------------------------------
// 软件自己的写入：监听数据目录时据此认出自己写的，不引起刷新（见 watch.rs）
// ---------------------------------------------------------------------------

/// 一个路径现在的样子：文件看修改时间和大小，文件夹只看在不在（里面增删东西时它的修改时间也变）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathState {
    File { modified: Option<SystemTime>, len: u64 },
    Dir,
    Absent,
}

impl PathState {
    pub(crate) fn of(path: &Path) -> Self {
        match fs::metadata(path) {
            Ok(md) if md.is_dir() => PathState::Dir,
            Ok(md) => PathState::File { modified: md.modified().ok(), len: md.len() },
            Err(_) => PathState::Absent,
        }
    }
}

/// 软件自己刚写过（新建、改写、改名、移走、删除）的文件和文件夹，写完时是什么样子。监听到某个路径变了、
/// 它现在的样子和这里记下的一样，就是自己写的；不一样（之后外部又改了）时忘掉，之后这个路径的变化都算外部的。
/// 只认 OWN_WRITE_TTL 之内写的
#[derive(Debug, Default)]
pub(crate) struct OwnWrites {
    /// 路径（统一了大小写和分隔符）→ 写过的路径、写完时的样子、什么时候写的
    seen: BTreeMap<String, (PathBuf, PathState, Instant)>,
}

/// 记得太多时清掉过期的
const OWN_WRITES_PRUNE: usize = 256;

impl OwnWrites {
    pub(crate) const fn new() -> Self {
        Self { seen: BTreeMap::new() }
    }

    /// 记下 path 在 at 时（刚写完）的样子。新建、改名、移走、删掉的是文件夹时，之前记下的它里面的文件、文件夹也跟着
    /// 变了样子，按现在的样子重新记：比如刚移进来的待办随即连同项目改了名、删掉又恢复了，那时移进来的变化还没报，
    /// 报的时候它已经不在原处、或者又回来了
    pub(crate) fn note(&mut self, path: &Path, state: PathState, at: Instant) {
        if self.seen.len() >= OWN_WRITES_PRUNE {
            self.seen.retain(|_, (_, _, t)| at.saturating_duration_since(*t) < OWN_WRITE_TTL);
        }
        let key = own_key(path);
        let inside = format!("{key}\\");
        for (k, (p, s, t)) in self.seen.range_mut(inside.clone()..) {
            if !k.starts_with(&inside) {
                break;
            }
            *s = PathState::of(p);
            *t = at;
        }
        self.seen.insert(key, (path.to_path_buf(), state, at));
    }

    /// path 在 at 时的样子 now 是不是软件自己写成的
    pub(crate) fn is_own(&mut self, path: &Path, now: PathState, at: Instant) -> bool {
        let key = own_key(path);
        let Some((_, state, t)) = self.seen.get(&key) else { return false };
        if *state == now && at.saturating_duration_since(*t) < OWN_WRITE_TTL {
            return true;
        }
        self.seen.remove(&key);
        false
    }
}

/// Windows 的路径不分大小写，/ 和 \ 都是分隔符
fn own_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// 整个程序只有一个数据目录，所有写入（包括设置文件、界面状态）都记在这一份里，监听线程从这里查
static OWN_WRITES: Mutex<OwnWrites> = Mutex::new(OwnWrites::new());

pub(crate) fn own_writes() -> MutexGuard<'static, OwnWrites> {
    OWN_WRITES.lock().unwrap_or_else(|e| e.into_inner())
}

/// 记下软件自己刚写过 path（文件或文件夹；移走、删掉了的记成不在），同时给数据目录记一次变化（note_change）
pub(crate) fn note_own(path: &Path) {
    let state = PathState::of(path);
    own_writes().note(path, state, Instant::now());
    note_change(path);
}

/// 各数据目录里的东西变了几次（数据目录 → 次数）：软件自己写的（note_own）、监听到外部改的（watch.rs）都算。自动备份据此
/// 判断要不要重新扫一遍数据目录算指纹（data_backup.rs 的 run_auto）。单元测试里同时有好几个数据目录，各记各的
static DATA_CHANGES: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

/// 数据目录的写法（同 own_key，去掉末尾的分隔符）
fn changes_key(root: &Path) -> String {
    own_key(root).trim_end_matches('\\').to_string()
}

/// 数据目录里 path 处变了：给它所在的数据目录（change_count 问过的）记一次。数据目录里点开头的（界面状态 .state.json、
/// 回收站、设置文件、恢复用的临时文件夹等，都不在待办数据的备份里）不算；path 是数据目录本身（监听出错了）时算
pub(crate) fn note_change(path: &Path) {
    let key = own_key(path);
    let mut changes = DATA_CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    for (root, n) in changes.iter_mut() {
        let rel = if key == *root { Some("") } else { key.strip_prefix(root.as_str()).and_then(|r| r.strip_prefix('\\')) };
        if rel.is_some_and(|rel| !rel.starts_with('.')) {
            *n += 1;
        }
    }
}

/// 数据目录 root 里的东西到现在变了几次（第一次问时从 0 记起）
pub(crate) fn change_count(root: &Path) -> u64 {
    let key = changes_key(root);
    let mut changes = DATA_CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    match changes.iter().find(|(r, _)| *r == key) {
        Some((_, n)) => *n,
        None => {
            changes.push((key, 0));
            0
        }
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "todolist-test-{tag}-{}-{}",
                std::process::id(),
                now_ms()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn store(tag: &str) -> (TempRoot, Store) {
        let tmp = TempRoot::new(tag);
        let store = Store::new(tmp.0.join("数据")).unwrap();
        (tmp, store)
    }

    #[test]
    fn ui_state_roundtrip() {
        let (_tmp, s) = store("uistate");
        assert_eq!(s.read_ui_state().unwrap(), None);
        let json = r#"{"lastView":{"workspace":"工作"}}"#;
        s.write_ui_state(json).unwrap();
        assert_eq!(s.read_ui_state().unwrap().as_deref(), Some(json));
        // 带 BOM 的（被其他编辑器存过）也认
        fs::write(s.root().join(UI_STATE_FILE), [&[0xEF, 0xBB, 0xBF], json.as_bytes()].concat()).unwrap();
        assert_eq!(s.read_ui_state().unwrap().as_deref(), Some(json));
        // 不会被当成工作区
        assert!(s.list_workspaces().unwrap().is_empty());
    }

    #[test]
    fn workspace_project_todo_roundtrip() {
        let (_tmp, s) = store("roundtrip");
        assert_eq!(s.create_workspace("  工作 空间 ").unwrap(), "工作 空间");
        s.create_project("工作 空间", "项目A").unwrap();
        s.create_project("工作 空间", "项目B").unwrap();

        let t = s.create_todo("工作 空间", "项目A", "买牛奶", "").unwrap();
        assert!(is_generated_id(&t.id));
        assert_eq!(t.title, "买牛奶");

        let d = s.read_todo("工作 空间", "项目A", &t.id).unwrap();
        assert_eq!(d.content, "");
        let r = s
            .save_todo_content("工作 空间", "项目A", &t.id, "# 标题\n- 第一项\n正文", Some(d.mtime), false)
            .unwrap();
        assert!(r.saved);
        assert_eq!(r.summary.preview, "标题 第一项 正文");

        let done = s.set_todo_done("工作 空间", "项目A", &t.id, true).unwrap();
        assert!(done.done && done.done_at.is_some());

        let tree = s.load_workspace("工作 空间").unwrap();
        assert_eq!(tree.projects.len(), 2);
        let a = tree.projects.iter().find(|p| p.name == "项目A").unwrap();
        assert_eq!(a.todos.len(), 1);
        assert_eq!(a.todos[0].preview, "标题 第一项 正文");

        let infos = s.list_workspaces().unwrap();
        assert_eq!(infos.len(), 1);
        assert_eq!((infos[0].project_count, infos[0].todo_count, infos[0].done_count), (2, 1, 1));

        let moved = s.move_todo("工作 空间", "项目A", &t.id, "工作 空间", "项目B").unwrap();
        assert_eq!(moved.title, "买牛奶");
        assert!(moved.done);
        let d = s.read_todo("工作 空间", "项目B", &moved.id).unwrap();
        assert_eq!(d.content, "# 标题\n- 第一项\n正文");
        assert!(s.read_todo("工作 空间", "项目A", &t.id).is_err());
    }

    #[test]
    fn pin_keeps_updated_time_and_moves_along() {
        let (_tmp, s) = store("pin");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        s.create_project("w", "q").unwrap();
        let t = s.create_todo("w", "p", "置顶的", "").unwrap();
        assert!(!t.pinned);
        let pinned = s.set_todo_pinned("w", "p", &t.id, true).unwrap();
        assert!(pinned.pinned);
        // 置顶不算修改了这条待办
        assert_eq!(pinned.updated_at, t.updated_at);
        let text = fs::read_to_string(s.project_path("w", "p").unwrap().join(META_FILE)).unwrap();
        assert!(text.contains(r#""pinned": true"#), "{text}");
        // 移到别的项目后还是置顶的
        let moved = s.move_todo("w", "p", &t.id, "w", "q").unwrap();
        assert!(moved.pinned);
        assert!(!s.set_todo_pinned("w", "q", &moved.id, false).unwrap().pinned);
        // 没置顶的不写这一项，以前的 .todos.json 照样读
        let text = fs::read_to_string(s.project_path("w", "q").unwrap().join(META_FILE)).unwrap();
        assert!(!text.contains("pinned"), "{text}");
    }

    #[test]
    fn tag_rules() {
        assert_eq!(clean_tag("  工作 ").unwrap(), "工作");
        // 开头的 #（全角的也算）去掉
        assert_eq!(clean_tag("#等回复").unwrap(), "等回复");
        assert_eq!(clean_tag("＃ 等回复").unwrap(), "等回复");
        assert_eq!(clean_tag("C#").unwrap(), "C#");
        assert!(clean_tag("").is_err());
        assert!(clean_tag(" # ").is_err());
        assert_eq!(clean_tag(&"字".repeat(20)).unwrap().chars().count(), 20);
        assert!(clean_tag(&"字".repeat(21)).is_err());
        for bad in ["a,b", "a，b", "第一行\n第二行", "a\tb"] {
            assert!(clean_tag(bad).is_err(), "{bad}");
        }
        // 不区分大小写地去重，保留先加的写法
        let tags = clean_tags(["work", "工作", "Work", "WORK", "工作"].map(String::from));
        assert_eq!(tags, ["work", "工作"]);
    }

    #[test]
    fn tags_and_priority_keep_updated_time_and_move_along() {
        let (_tmp, s) = store("tags");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        s.create_project("w", "q").unwrap();
        let t = s.create_todo("w", "p", "周报", "").unwrap();
        assert!(t.tags.is_empty() && t.priority == 0);
        let tagged = s.set_todo_tags("w", "p", &t.id, &[" #工作".into(), "等回复".into(), "工作".into()]).unwrap();
        assert_eq!(tagged.tags, ["工作", "等回复"]);
        // 改标签、优先级不算修改了这条待办
        assert_eq!(tagged.updated_at, t.updated_at);
        let high = s.set_todo_priority("w", "p", &t.id, 3).unwrap();
        assert_eq!((high.priority, high.updated_at), (3, t.updated_at));
        let text = fs::read_to_string(s.project_path("w", "p").unwrap().join(META_FILE)).unwrap();
        assert!(text.contains(r#""priority": 3"#) && text.contains("等回复"), "{text}");
        // 有不合规则的标签时什么都不改
        assert!(s.set_todo_tags("w", "p", &t.id, &["新的".into(), "a,b".into()]).is_err());
        assert!(s.set_todo_priority("w", "p", &t.id, 4).is_err());
        let tree = s.load_workspace("w").unwrap();
        let now = &tree.projects.iter().find(|x| x.name == "p").unwrap().todos[0];
        assert_eq!((now.tags.clone(), now.priority), (vec!["工作".to_string(), "等回复".to_string()], 3));
        // 移到别的项目后还在
        let moved = s.move_todo("w", "p", &t.id, "w", "q").unwrap();
        assert_eq!((moved.tags.clone(), moved.priority), (vec!["工作".to_string(), "等回复".to_string()], 3));
        // 移到深处的子项目里也还在
        s.create_sub_project("w", "q", "子").unwrap();
        s.create_sub_project("w", "q/子", "孙").unwrap();
        let deep = s.move_todo("w", "q", &moved.id, "w", "q/子/孙").unwrap();
        assert_eq!((deep.tags.clone(), deep.priority), (vec!["工作".to_string(), "等回复".to_string()], 3));
        let moved = s.move_todo("w", "q/子/孙", &deep.id, "w", "q").unwrap();
        // 去掉后不写这两项
        s.set_todo_tags("w", "q", &moved.id, &[]).unwrap();
        s.set_todo_priority("w", "q", &moved.id, 0).unwrap();
        let text = fs::read_to_string(s.project_path("w", "q").unwrap().join(META_FILE)).unwrap();
        assert!(!text.contains("tags") && !text.contains("priority"), "{text}");
    }

    #[test]
    fn hand_edited_tags_and_priority_are_read_leniently() {
        let (_tmp, s) = store("tags-lenient");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        for id in ["a", "b", "c"] {
            fs::write(dir.join(format!("{id}.md")), "").unwrap();
        }
        let meta = r##"{"version":1,"todos":[
            {"id":"a","title":"甲","tags":["#工作"," 工作 ",3,"a,b","","等回复"],"priority":2},
            {"id":"b","title":"乙","tags":"工作","priority":"高"},
            {"id":"c","title":"丙","priority":7}
        ]}"##;
        fs::write(dir.join(META_FILE), meta).unwrap();
        let todos = s.load_workspace("w").unwrap().projects.remove(0).todos;
        let get = |id: &str| todos.iter().find(|t| t.id == id).unwrap();
        // 不是当成损坏的元数据重建：标题都还在
        assert_eq!(get("a").title, "甲");
        assert_eq!((get("a").tags.clone(), get("a").priority), (vec!["工作".to_string(), "等回复".to_string()], 2));
        assert_eq!((get("b").title.as_str(), get("b").tags.len(), get("b").priority), ("乙", 0, 0));
        assert_eq!((get("c").title.as_str(), get("c").priority), ("丙", 0));
        assert!(!fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains("broken")));
    }

    #[test]
    fn rename_and_remove_tags_in_shown_workspaces() {
        let (_tmp, s) = store("tags-rename");
        for ws in ["甲", "乙", "丙"] {
            s.create_workspace(ws).unwrap();
            s.create_project(ws, "p").unwrap();
        }
        // 各级子项目里的也改
        s.create_sub_project("甲", "p", "子").unwrap();
        s.create_sub_project("甲", "p/子", "孙").unwrap();
        let tag = |ws: &str, p: &str, tags: &[&str]| {
            let t = s.create_todo(ws, p, "", "").unwrap();
            s.set_todo_tags(ws, p, &t.id, &tags.iter().map(|x| x.to_string()).collect::<Vec<_>>()).unwrap()
        };
        let a = tag("甲", "p", &["工作", "急"]);
        let b = tag("甲", "p/子/孙", &["Work"]);
        let c = tag("乙", "p", &["work", "办公"]);
        let d = tag("丙", "p", &["工作"]);
        let tags_of = |ws: &str, p: &str, id: &str| {
            let tree = s.load_workspace(ws).unwrap();
            let t = tree.projects.iter().find(|x| x.name == p).unwrap().todos.iter().find(|x| x.id == id).unwrap().clone();
            (t.tags, t.updated_at)
        };
        let shown = ["甲".to_string(), "乙".to_string(), "不在的".to_string()];
        // 不区分大小写地找，改成新名字；已经有新名字的（乙）去掉旧的，就是合并
        assert_eq!(s.rename_tag(&shown, "WORK", "办公").unwrap(), 2);
        assert_eq!(tags_of("甲", "p/子/孙", &b.id), (vec!["办公".to_string()], b.updated_at));
        assert_eq!(tags_of("乙", "p", &c.id).0, ["办公"]);
        assert_eq!(s.rename_tag(&shown, "工作", " #事务 ").unwrap(), 1);
        assert_eq!(tags_of("甲", "p", &a.id), (vec!["事务".to_string(), "急".to_string()], a.updated_at));
        // 改成一样的什么都不改；新名字不合规则时不改
        assert_eq!(s.rename_tag(&shown, "急", "急").unwrap(), 0);
        assert!(s.rename_tag(&shown, "急", "a,b").is_err());
        // 没显示在侧栏的工作区不动
        assert_eq!(tags_of("丙", "p", &d.id).0, ["工作"]);
        assert_eq!(s.remove_tag(&shown, "办公").unwrap(), 2);
        assert!(tags_of("甲", "p/子/孙", &b.id).0.is_empty());
        assert!(tags_of("乙", "p", &c.id).0.is_empty());
        assert_eq!(tags_of("甲", "p", &a.id).0, ["事务", "急"]);
        assert_eq!(s.remove_tag(&shown, "没有的").unwrap(), 0);
    }

    #[test]
    fn renaming_a_tag_in_one_todo() {
        let mut tags = vec!["工作".to_string(), "急".to_string()];
        assert!(rename_tag_in(&mut tags, "工作", "Work"));
        assert_eq!(tags, ["Work", "急"]);
        // 只改大小写：换成新的写法
        assert!(rename_tag_in(&mut tags, "work", "WORK"));
        assert_eq!(tags, ["WORK", "急"]);
        // 改成已有的：合并，留着已有的那个（和它的位置）
        assert!(rename_tag_in(&mut tags, "work", "急"));
        assert_eq!(tags, ["急"]);
        assert!(!rename_tag_in(&mut tags, "没有的", "x"));
        assert!(!rename_tag_in(&mut tags, "急", "急"));
    }

    #[test]
    fn reorder_keeps_updated_time() {
        let (_tmp, s) = store("reorder");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        s.create_project("w", "q").unwrap();
        let a = s.create_todo("w", "p", "a", "").unwrap();
        let b = s.create_todo("w", "p", "b", "").unwrap();
        let c = s.create_todo("w", "p", "c", "").unwrap();
        s.reorder_todos("w", "p", &[c.id.clone(), a.id.clone()]).unwrap();
        let orders = |ws: &str, p: &str| {
            let tree = s.load_workspace(ws).unwrap();
            let todos = &tree.projects.iter().find(|x| x.name == p).unwrap().todos;
            todos.iter().map(|t| (t.title.clone(), t.order, t.updated_at)).collect::<Vec<_>>()
        };
        let p = orders("w", "p");
        let get = |title: &str| p.iter().find(|x| x.0 == title).unwrap().clone();
        assert_eq!(get("c").1, Some(0));
        assert_eq!(get("a").1, Some(1));
        // 没列出的没有位置
        assert_eq!(get("b").1, None);
        // 不改修改时间
        assert_eq!(get("a").2, a.updated_at);
        assert_eq!(get("b").2, b.updated_at);
        // 移到别的项目后没有位置
        let moved = s.move_todo("w", "p", &a.id, "w", "q").unwrap();
        assert_eq!(moved.order, None);
        assert!(s.reorder_todos("w", "不存在", &[]).is_err());
    }

    #[test]
    fn deleted_todo_is_restored_with_its_metadata() {
        let (_tmp, s) = store("recycle-todo");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "周报", "# 正文\n内容").unwrap();
        s.set_todo_done("w", "p", &t.id, true).unwrap();
        s.set_todo_pinned("w", "p", &t.id, true).unwrap();
        s.set_todo_tags("w", "p", &t.id, &["工作".into(), "等回复".into()]).unwrap();
        s.set_todo_priority("w", "p", &t.id, 2).unwrap();
        let before = s.load_workspace("w").unwrap().projects[0].todos[0].clone();

        let rid = s.delete_todo("w", "p", &t.id).unwrap();
        assert!(s.load_workspace("w").unwrap().projects[0].todos.is_empty());
        // 在软件的回收站里，不会被当成工作区，也不会被搜到
        assert_eq!(s.list_workspaces().unwrap().len(), 1);
        assert!(s.search(None, "内容").unwrap().is_empty());
        let list = s.list_recycle().unwrap();
        assert_eq!(list.len(), 1);
        let e = &list[0];
        assert_eq!((e.id.as_str(), e.kind, e.title.as_str(), e.done), (rid.as_str(), RecycleKind::Todo, "周报", true));
        assert_eq!((e.workspace.as_str(), e.project.as_deref()), ("w", Some("p")));
        assert_eq!(e.preview, "正文 内容");

        let r = s.restore(std::slice::from_ref(&rid));
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.restored[0].todo_id.as_deref(), Some(t.id.as_str()));
        let after = &s.load_workspace("w").unwrap().projects[0].todos[0];
        assert_eq!((after.title.as_str(), after.done, after.pinned), ("周报", true, true));
        assert_eq!((after.created_at, after.done_at), (before.created_at, before.done_at));
        // 标签、优先级也还原
        assert_eq!(after.tags, ["工作", "等回复"]);
        assert_eq!(after.priority, 2);
        assert_eq!(s.read_todo("w", "p", &t.id).unwrap().content, "# 正文\n内容");
        assert!(s.list_recycle().unwrap().is_empty());
        // 已经恢复过的再恢复：说明没有了
        assert_eq!(s.restore(&[rid]).errors.len(), 1);
    }

    #[test]
    fn restore_todo_when_place_is_gone_or_taken() {
        let (_tmp, s) = store("recycle-gone");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "旧的", "旧正文").unwrap();
        let rid = s.delete_todo("w", "p", &t.id).unwrap();
        // 同名文件又出现了（同一秒新建、外部拷进来）：换一个 id
        fs::write(s.project_path("w", "p").unwrap().join(format!("{}.md", t.id)), "新文件").unwrap();
        let r = s.restore(&[rid]);
        let new_id = r.restored[0].todo_id.clone().unwrap();
        assert_ne!(new_id, t.id);
        assert_eq!(s.read_todo("w", "p", &new_id).unwrap().content, "旧正文");
        assert_eq!(s.read_todo("w", "p", &t.id).unwrap().content, "新文件");

        // 原来的项目、工作区都删掉了：恢复时重新建
        let rid = s.delete_todo("w", "p", &new_id).unwrap();
        let pid = s.delete_project("w", "p").unwrap();
        let wid = s.delete_workspace("w").unwrap();
        let r = s.restore(&[rid]);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        let tree = s.load_workspace("w").unwrap();
        assert_eq!(tree.projects[0].name, "p");
        assert_eq!(tree.projects[0].todos[0].title, "旧的");
        // 再恢复原来的项目、工作区：名字被占用了，加「（恢复）」
        let r = s.restore(&[pid, wid]);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.restored[0].project.as_deref(), Some("p（恢复）"));
        assert!(r.restored[0].renamed);
        assert_eq!(r.restored[1].workspace, "w（恢复）");
        let mut names: Vec<String> = s.list_workspaces().unwrap().into_iter().map(|w| w.name).collect();
        names.sort();
        assert_eq!(names, ["w", "w（恢复）"]);
        // 恢复的项目回到了 w 里（里面是后来外部放进去的那条），删工作区时它已经是空的
        let tree = s.load_workspace("w").unwrap();
        let restored = tree.projects.iter().find(|p| p.name == "p（恢复）").unwrap();
        assert_eq!(restored.todos.len(), 1);
        assert!(s.load_workspace("w（恢复）").unwrap().projects.is_empty());
    }

    #[test]
    fn deleted_project_and_workspace_come_back_whole() {
        let (_tmp, s) = store("recycle-dirs");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "带着走", "").unwrap();
        s.set_todo_done("w", "p", &t.id, true).unwrap();
        s.create_todo("w", "p", "第二条", "").unwrap();

        let pid = s.delete_project("w", "p").unwrap();
        let e = &s.list_recycle().unwrap()[0];
        assert_eq!((e.kind, e.title.as_str(), e.todo_count), (RecycleKind::Project, "p", 2));
        assert!(s.load_workspace("w").unwrap().projects.is_empty());
        let r = s.restore(&[pid]);
        assert!(!r.restored[0].renamed);
        let todos = &s.load_workspace("w").unwrap().projects[0].todos;
        assert!(todos.iter().any(|x| x.title == "带着走" && x.done));

        let wid = s.delete_workspace("w").unwrap();
        assert!(s.list_workspaces().unwrap().is_empty());
        let e = &s.list_recycle().unwrap()[0];
        assert_eq!((e.kind, e.title.as_str(), e.todo_count), (RecycleKind::Workspace, "w", 2));
        s.restore(&[wid]);
        assert_eq!(s.load_workspace("w").unwrap().projects[0].todos.len(), 2);
    }

    #[test]
    fn purge_moves_to_system_trash() {
        let (_tmp, s) = store("recycle-purge");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let a = s.create_todo("w", "p", "a", "").unwrap();
        let b = s.create_todo("w", "p", "b", "").unwrap();
        let c = s.create_todo("w", "p", "c", "").unwrap();
        let ra = s.delete_todo("w", "p", &a.id).unwrap();
        let rb = s.delete_todo("w", "p", &b.id).unwrap();
        let rc = s.delete_todo("w", "p", &c.id).unwrap();
        // 列表里最近删除的在前
        let ids: Vec<String> = s.list_recycle().unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, [rc.clone(), rb.clone(), ra.clone()]);

        assert_eq!(s.purge(std::slice::from_ref(&ra)).unwrap().moved, 1);
        assert_eq!(s.list_recycle().unwrap().len(), 2);
        // 单元测试里「系统回收站」是数据目录下的 .trash。连同说明整个移过去，名字看得出是哪条
        let trashed: Vec<PathBuf> = fs::read_dir(s.root().join(TRASH_DIR)).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(trashed.len(), 1);
        let name = trashed[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.contains(&format!("a（{ra}）")), "{name}");
        assert!(trashed[0].join(ENTRY_FILE).is_file());
        assert!(trashed[0].join(format!("{}.md", a.id)).is_file());
        // 从系统回收站还原（放回 .recycle）后，又出现在软件的回收站里，还能恢复到原来的位置
        let back = s.root().join(RECYCLE_DIR).join(&name[name.find('a').unwrap()..].replace('/', "_"));
        fs::rename(&trashed[0], &back).unwrap();
        let listed = s.list_recycle().unwrap();
        let again = listed.iter().find(|e| e.title == "a").unwrap();
        let r = s.restore(std::slice::from_ref(&again.id));
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(s.read_todo("w", "p", &a.id).is_ok());

        // 放了超过 30 天的移走
        let entry = s.root().join(RECYCLE_DIR).join(&rb).join(ENTRY_FILE);
        let mut f: RecycleFile = serde_json::from_slice(&fs::read(&entry).unwrap()).unwrap();
        f.deleted_at -= (RECYCLE_KEEP_DAYS + 1) * 86_400_000;
        fs::write(&entry, serde_json::to_vec(&f).unwrap()).unwrap();
        assert_eq!(s.purge_expired(RECYCLE_KEEP_DAYS).unwrap().moved, 1);
        let left: Vec<String> = s.list_recycle().unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(left, [rc]);

        assert_eq!(s.empty_recycle().unwrap(), PurgeResult { moved: 1, too_long: 0, errors: Vec::new() });
        assert!(s.list_recycle().unwrap().is_empty());
        assert_eq!(fs::read_dir(s.root().join(TRASH_DIR)).unwrap().count(), 2);
        // 名字里带路径的不认
        assert!(s.purge(&["../w".into()]).is_err());
    }

    #[test]
    fn restored_from_system_trash_is_not_expired_again() {
        let (_tmp, s) = store("recycle-again");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "老的", "").unwrap();
        let rid = s.delete_todo("w", "p", &t.id).unwrap();
        let entry = s.root().join(RECYCLE_DIR).join(&rid).join(ENTRY_FILE);
        let mut f: RecycleFile = serde_json::from_slice(&fs::read(&entry).unwrap()).unwrap();
        f.deleted_at -= (RECYCLE_KEEP_DAYS + 1) * 86_400_000;
        fs::write(&entry, serde_json::to_vec(&f).unwrap()).unwrap();
        assert_eq!(s.purge_expired(RECYCLE_KEEP_DAYS).unwrap().moved, 1);
        // 从系统回收站（单元测试里是 .trash）还原回 .recycle：记着移走的时间，下次启动不会又被移走
        let trashed = fs::read_dir(s.root().join(TRASH_DIR)).unwrap().next().unwrap().unwrap().path();
        fs::rename(&trashed, s.root().join(RECYCLE_DIR).join("还原回来的")).unwrap();
        assert_eq!(s.purge_expired(RECYCLE_KEEP_DAYS).unwrap().moved, 0);
        assert_eq!(s.list_recycle().unwrap()[0].title, "老的");
    }

    #[test]
    fn readable_names_for_system_trash() {
        let mut f = RecycleFile::new(RecycleKind::Project, "w", Some("需求: 开发?"), "需求: 开发?", 0);
        assert_eq!(readable_entry_name(&f, "1", usize::MAX), "需求_ 开发_（1）");
        f.todo = Some(TodoMeta {
            id: "x".into(),
            title: "  ".into(),
            done: false,
            created_at: 0,
            updated_at: 0,
            done_at: None,
            pinned: false,
            order: None,
            tags: Vec::new(),
            priority: 0,
        });
        f.preview = "正文开头".repeat(20);
        assert_eq!(readable_entry_name(&f, "2", usize::MAX), format!("{}（2）", "正文开头".repeat(10)));
        // 名字有长度限制（不然里面的路径太长）：标题截短，一个字都放不下就只用 id
        assert_eq!(readable_entry_name(&f, "2", 7), "正文开头（2）");
        assert_eq!(readable_entry_name(&f, "2", 5), "正文（2）");
        assert_eq!(readable_entry_name(&f, "2", 4), "正（2）");
        assert_eq!(readable_entry_name(&f, "2", 3), "2");
        f.preview.clear();
        assert_eq!(readable_entry_name(&f, "3", usize::MAX), "空白待办（3）");
        let ws = RecycleFile::new(RecycleKind::Workspace, ".隐藏", None, "...", 0);
        assert_eq!(readable_entry_name(&ws, "4", usize::MAX), "4");
    }

    #[test]
    fn too_long_entries_stay_in_recycle_bin() {
        let (_tmp, s) = store("recycle-long");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        // 在资源管理器之外建的很深的文件夹（Linux 上没有限制）：放进软件的回收站后里面的路径超过 259
        let pdir = s.project_path("w", "p").unwrap();
        let deep = (0..5).fold(pdir.clone(), |d, i| d.join(format!("{i}{}", "深".repeat(50))));
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("a.md"), "很深").unwrap();
        let rid = s.delete_project("w", "p").unwrap();
        let entry = s.root().join(RECYCLE_DIR).join(&rid);
        assert!(path_len(&entry) + deepest_inside(&entry) > MAX_PATH_CHARS);
        // 彻底删除、清空、放满 30 天：系统回收站放不下的不交给它，留在软件的回收站里，还能恢复
        assert_eq!(s.purge(std::slice::from_ref(&rid)).unwrap(), PurgeResult { moved: 0, too_long: 1, errors: Vec::new() });
        assert_eq!(s.empty_recycle().unwrap(), PurgeResult { moved: 0, too_long: 1, errors: Vec::new() });
        assert_eq!(s.list_recycle().unwrap().len(), 1);
        assert!(!s.root().join(TRASH_DIR).exists());
        assert!(s.restore(&[rid]).errors.is_empty());
        assert!(deep.join("a.md").is_file());

        // 放得下、但改成看得懂的名字（「p（id）」）就放不下的：只用 id，里面的路径不超过 259
        fs::remove_dir_all(&pdir).unwrap();
        s.create_project("w", "p").unwrap();
        let rid = s.delete_project("w", "p").unwrap();
        let entry = s.root().join(RECYCLE_DIR).join(&rid);
        // 在这一项里补上文件，让里面最长的路径正好 258 个字符
        let mut dir = entry.join("p");
        let mut len = path_len(&dir);
        while len + 1 + 60 + 1 + 10 < MAX_PATH_CHARS - 1 {
            dir = dir.join("层".repeat(60));
            len += 61;
        }
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("x".repeat(MAX_PATH_CHARS - 1 - len - 1)), "").unwrap();
        assert_eq!(path_len(&entry) + deepest_inside(&entry), MAX_PATH_CHARS - 1);
        assert_eq!(s.purge(std::slice::from_ref(&rid)).unwrap(), PurgeResult { moved: 1, too_long: 0, errors: Vec::new() });
        // 单元测试里「系统回收站」是 .trash，名字是「时间-原来的名字」
        let trashed: Vec<String> =
            fs::read_dir(s.root().join(TRASH_DIR)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(trashed.iter().any(|n| n.ends_with(&format!("-{rid}"))), "{trashed:?}");
    }

    #[test]
    fn move_project_to_other_workspace() {
        let (_tmp, s) = store("move-project");
        s.create_workspace("甲").unwrap();
        s.create_workspace("乙").unwrap();
        s.create_project("甲", "项目").unwrap();
        s.create_project("甲", "重名").unwrap();
        s.create_project("乙", "重名").unwrap();
        let t = s.create_todo("甲", "项目", "带着走", "").unwrap();
        s.set_todo_done("甲", "项目", &t.id, true).unwrap();

        assert!(s.move_project("甲", "项目", "甲", None, None).is_err());
        assert!(s.move_project("甲", "重名", "乙", None, None).is_err());
        assert!(s.move_project("甲", "不存在", "乙", None, None).is_err());
        assert!(s.move_project("甲", "项目", "丙", None, None).is_err());
        assert_eq!(s.move_project("甲", "项目", "乙", None, None).unwrap(), "项目");

        let names = |ws: &str| s.load_workspace(ws).unwrap().projects.into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names("甲"), ["重名"]);
        let mut b = names("乙");
        b.sort();
        assert_eq!(b, ["重名", "项目"]);
        let moved = s.read_todo("乙", "项目", &t.id).unwrap();
        assert_eq!((moved.summary.title.as_str(), moved.summary.done), ("带着走", true));
    }

    fn project_names(s: &Store, ws: &str) -> Vec<String> {
        s.load_workspace(ws).unwrap().projects.into_iter().map(|p| p.name).collect()
    }

    #[test]
    fn sub_projects_are_folders_in_the_project() {
        let (_tmp, s) = store("sub-projects");
        s.create_workspace("w").unwrap();
        s.create_project("w", "需求").unwrap();
        s.create_project("w", "日常").unwrap();
        assert_eq!(s.create_sub_project("w", "需求", " 前端 ").unwrap(), "需求/前端");
        assert_eq!(s.create_sub_project("w", "需求", "后端").unwrap(), "需求/后端");
        // 同一个父项目里重名（不分大小写）、父项目不在的建不了
        assert!(s.create_sub_project("w", "需求", "前端").is_err());
        assert!(s.create_sub_project("w", "不存在", "x").is_err());
        assert!(s.create_sub_project("w", "需求", "a/b").is_err());
        assert!(s.root().join("w/需求/前端").is_dir());

        // 父项目自己也能放待办；子项目的待办和读写、标记完成、移动都按路径
        let own = s.create_todo("w", "需求", "父项目自己的", "").unwrap();
        let t = s.create_todo("w", "需求/前端", "子项目的", "正文").unwrap();
        s.set_todo_done("w", "需求/前端", &t.id, true).unwrap();
        assert_eq!(s.read_todo("w", "需求/前端", &t.id).unwrap().content, "正文");
        assert!(s.root().join("w/需求/前端").join(format!("{}.md", t.id)).is_file());

        // 子项目跟在父项目后面；父项目只列自己的待办
        let mut names = project_names(&s, "w");
        names.sort();
        assert_eq!(names, ["日常", "需求", "需求/前端", "需求/后端"]);
        let tree = s.load_workspace("w").unwrap();
        let at = |n: &str| tree.projects.iter().position(|p| p.name == n).unwrap();
        assert!(at("需求") < at("需求/前端") && at("需求") < at("需求/后端"));
        let parent = &tree.projects[at("需求")];
        assert_eq!(parent.todos.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), [own.id.as_str()]);
        assert!(tree.projects[at("需求/前端")].todos[0].done);

        // 首页的卡片：项目数只算顶层项目，待办数包括子项目里的
        let info = &s.list_workspaces().unwrap()[0];
        assert_eq!((info.project_count, info.todo_count, info.done_count), (2, 2, 1));
        let listed = &s.list_projects().unwrap()[0].projects;
        assert!(listed.contains(&"需求/前端".to_string()) && listed.len() == 4);

        // 不认的路径
        assert!(s.read_todo("w", "需求/../日常", &own.id).is_err());
        assert!(s.read_todo("w", "需求//前端", &t.id).is_err());

        // 全文搜索也查子项目
        let hits = s.search(None, "正文").unwrap();
        assert_eq!((hits[0].project.as_str(), hits.len()), ("需求/前端", 1));

        let m = s.move_todo("w", "需求/前端", &t.id, "w", "日常").unwrap();
        s.move_todo("w", "日常", &m.id, "w", "需求/后端").unwrap();
        assert_eq!(s.load_workspace("w").unwrap().projects[at("需求/后端")].todos.len(), 1);
    }

    #[test]
    fn sub_projects_nest_to_any_depth() {
        let (_tmp, s) = store("sub-deep");
        s.create_workspace("w").unwrap();
        s.create_project("w", "A").unwrap();
        s.create_project("w", "Z").unwrap();
        assert_eq!(s.create_sub_project("w", "A", "B").unwrap(), "A/B");
        assert_eq!(s.create_sub_project("w", "A/B", "C").unwrap(), "A/B/C");
        assert_eq!(s.create_sub_project("w", "A/B/C", " D ").unwrap(), "A/B/C/D");
        assert_eq!(s.create_sub_project("w", "A", "B2").unwrap(), "A/B2");
        assert!(s.root().join("w/A/B/C/D").is_dir());
        // 同一个父项目里不能重名（Windows 上不分大小写，靠的是文件系统），不同父项目里可以
        assert!(s.create_sub_project("w", "A/B", "C").is_err());
        if cfg!(windows) {
            assert!(s.create_sub_project("w", "A/B", "c").is_err());
        }
        assert_eq!(s.create_sub_project("w", "A/B2", "C").unwrap(), "A/B2/C");
        assert_eq!(s.create_sub_project("w", "Z", "B").unwrap(), "Z/B");

        // 每个项目后面跟着它的各级子项目，列完一个项目的再列下一个
        let names = project_names(&s, "w");
        assert_eq!(names.len(), 8);
        let at = |n: &str| names.iter().position(|x| x == n).unwrap();
        assert!(at("A") < at("A/B") && at("A/B") < at("A/B/C") && at("A/B/C") < at("A/B/C/D"));
        for (i, n) in names.iter().enumerate() {
            // 子项目都在它的父项目后面、它的父项目的下一个兄弟前面
            if let Some((parent, _)) = n.rsplit_once('/') {
                let p = at(parent);
                assert!(p < i, "{names:?}");
                assert!(names[p..=i].iter().all(|x| x == parent || x.starts_with(&format!("{parent}/"))), "{names:?}");
            }
        }

        // 深处的待办：读写、移动、搜索都按路径；用户直接在资源管理器里建的文件夹也是子项目
        let t = s.create_todo("w", "A/B/C/D", "最深的", "深处的正文").unwrap();
        assert!(s.root().join("w/A/B/C/D").join(format!("{}.md", t.id)).is_file());
        fs::create_dir_all(s.root().join("w/A/B/C/D/外部建的/再一层")).unwrap();
        fs::write(s.root().join("w/A/B/C/D/外部建的/再一层/笔记.md"), "外部的").unwrap();
        let tree = s.load_workspace("w").unwrap();
        let deep = tree.projects.iter().find(|p| p.name == "A/B/C/D/外部建的/再一层").unwrap();
        assert_eq!(deep.todos[0].title, "笔记");
        assert_eq!(s.search(None, "深处").unwrap()[0].project, "A/B/C/D");
        let moved = s.move_todo("w", "A/B/C/D", &t.id, "w", "Z/B").unwrap();
        assert_eq!(s.read_todo("w", "Z/B", &moved.id).unwrap().content, "深处的正文");

        // 首页卡片：项目数只算顶层，待办数包括各级子项目里的
        let info = &s.list_workspaces().unwrap()[0];
        assert_eq!((info.project_count, info.todo_count), (2, 2));
        assert_eq!(s.list_projects().unwrap()[0].projects.len(), 10);

        // 改名：中间一级改名后，下面各级跟着
        assert_eq!(s.rename_project("w", "A/B", "B改").unwrap(), "A/B改");
        assert!(s.read_todo("w", "A/B改/C/D/外部建的/再一层", "笔记").is_ok());
        // 只改大小写也行
        assert!(s.rename_project("w", "A/B改/C", "c").is_ok());
        assert!(project_names(&s, "w").contains(&"A/B改/c/D".to_string()));

        // 删除中间的一级：连同下面各级一起进回收站，待办数一起算
        let rid = s.delete_project("w", "A/B改").unwrap();
        let e = &s.list_recycle().unwrap()[0];
        assert_eq!((e.title.as_str(), e.project.as_deref(), e.todo_count), ("B改", Some("A/B改"), 1));
        assert!(!project_names(&s, "w").iter().any(|n| n.starts_with("A/B改")));
        // 父项目链不在了：逐级重新建，恢复回原来的地方
        s.delete_project("w", "A").unwrap();
        let r = s.restore(&[rid]);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.restored[0].project.as_deref(), Some("A/B改"));
        assert!(s.read_todo("w", "A/B改/c/D/外部建的/再一层", "笔记").is_ok());
        // 删除的深处的待办：项目链不在了也逐级重新建
        let t = s.create_todo("w", "A/B改/c/D", "", "").unwrap();
        let tid = s.delete_todo("w", "A/B改/c/D", &t.id).unwrap();
        s.delete_project("w", "A").unwrap();
        let r = s.restore(&[tid]);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(s.read_todo("w", "A/B改/c/D", &t.id).is_ok());
    }

    #[test]
    fn move_projects_between_levels() {
        let (_tmp, s) = store("sub-move-deep");
        s.create_workspace("甲").unwrap();
        s.create_workspace("乙").unwrap();
        s.create_project("甲", "A").unwrap();
        s.create_sub_project("甲", "A", "B").unwrap();
        s.create_sub_project("甲", "A/B", "C").unwrap();
        s.create_project("甲", "P").unwrap();
        s.create_sub_project("甲", "P", "Q").unwrap();
        s.create_project("乙", "X").unwrap();
        s.create_sub_project("乙", "X", "Y").unwrap();
        s.create_sub_project("乙", "X/Y", "Q").unwrap();
        let t = s.create_todo("甲", "P/Q", "跟着走", "").unwrap();

        // 有子项目的项目放进别的项目的子项目里，下面各级跟着
        assert_eq!(s.move_project("甲", "P", "甲", Some("A/B/C"), None).unwrap(), "A/B/C/P");
        assert!(s.read_todo("甲", "A/B/C/P/Q", &t.id).is_ok());
        // 孙项目移到别的工作区的子项目里、移到顶层
        assert_eq!(s.move_project("甲", "A/B/C/P/Q", "乙", Some("X"), None).unwrap(), "X/Q");
        assert_eq!(s.move_project("乙", "X/Q", "乙", None, None).unwrap(), "Q");
        assert!(s.read_todo("乙", "Q", &t.id).is_ok());

        // 不行的：放进它自己、它自己的子项目、孙项目里；已经在那里；那里有同名的（不分大小写）；目标不在
        assert!(s.move_project("甲", "A", "甲", Some("A"), None).is_err());
        assert!(s.move_project("甲", "A", "甲", Some("A/B"), None).is_err());
        assert!(s.move_project("甲", "A/B", "甲", Some("A/B/C/P"), None).is_err());
        assert!(s.move_project("甲", "A/B/C", "甲", Some("A/B"), None).is_err());
        assert!(s.move_project("乙", "Q", "乙", Some("X/Y"), None).is_err());
        s.create_project("甲", "Q").unwrap();
        assert!(s.move_project("甲", "Q", "乙", None, None).is_err());
        if cfg!(windows) {
            s.create_project("甲", "y").unwrap();
            assert!(s.move_project("甲", "y", "乙", Some("X"), None).is_err());
        }
        assert!(s.move_project("甲", "Q", "甲", Some("A/B/不在"), None).is_err());
        assert!(s.root().join("甲/A/B/C/P").is_dir());
    }

    /// docs/requirements.md「基础 → 路径长度」写明的数：Windows 的上限 259，软件的回收站要留 32，新建、移动、改名后的路径
    /// 不超过 227；新建的项目文件夹还要给待办文件名留 22 个字符（项目文件夹最长 205）
    const WINDOWS_LIMIT: usize = 259;
    const LIMIT: usize = 227;
    const NEW_FOLDER_LIMIT: usize = 205;

    /// 在工作区 ws 里一级一级往下建（每级最多 60 个字），最后一级的名字正好让它下面还能建 room 个字的子项目（room 为 0 时
    /// 最深的项目文件夹正好到新建的上限）。返回最深的项目路径
    fn fill(s: &Store, ws: &str, c: char, room: usize) -> String {
        let mut len = path_len(&s.workspace_path(ws).unwrap());
        let mut levels: Vec<String> = Vec::new();
        // 最深的那一级到 NEW_FOLDER_LIMIT - (1 + room) 为止
        let target = NEW_FOLDER_LIMIT - if room > 0 { 1 + room } else { 0 };
        while len < target {
            let mut n = (target - len - 1).min(60);
            // 这一级建完只剩 1 个字符时，下一级的名字就是空的：这一级少一个字，留 2 个给下一级
            if target - len - 1 - n == 1 {
                n -= 1;
            }
            assert!(n > 0, "数据目录太长：{len}");
            let name = c.to_string().repeat(n);
            let path = match levels.last() {
                None => s.create_project(ws, &name).unwrap(),
                Some(p) => s.create_sub_project(ws, p, &name).unwrap(),
            };
            levels.push(path);
            len += 1 + n;
        }
        assert_eq!(len, target);
        levels.pop().unwrap()
    }

    #[test]
    fn paths_must_fit_windows_limit() {
        assert_eq!((MAX_PATH_CHARS, PATH_LIMIT), (WINDOWS_LIMIT, LIMIT));
        let (_tmp, s) = store("long-path");
        s.create_workspace("w").unwrap();
        // 最深的项目文件夹正好 205 个字符：再加 22 个字符的待办文件名正好 227
        let deepest = fill(&s, "w", '甲', 0);
        assert_eq!(path_len(&s.project_path("w", &deepest).unwrap()), NEW_FOLDER_LIMIT);
        assert!(deepest.split('/').count() >= 2, "{deepest}");

        // 到上限的项目里照样能建待办，文件路径不超过 227
        let t = s.create_todo("w", &deepest, "最深的", "").unwrap();
        assert!(path_len(&s.todo_path("w", &deepest, &t.id).unwrap()) <= LIMIT);
        // 再建一级就超了：说明原因、写明上限，什么都不建
        let e = s.create_sub_project("w", &deepest, "x").unwrap_err();
        assert!(e.contains("路径太长") && e.contains("227") && e.contains("259"), "{e}");
        assert!(!s.project_path("w", &deepest).unwrap().join("x").exists());
        // 上面哪一级的名字改长一个字，最深的就放不下新待办了：不改
        let top = deepest.split('/').next().unwrap().to_string();
        let e = s.rename_project("w", &top, &format!("{top}长")).unwrap_err();
        assert!(e.contains("路径太长"), "{e}");
        assert!(s.project_path("w", &deepest).is_ok());
        // 改短、一样长的一定能改
        let renamed = s.rename_project("w", &top, &"乙".repeat(top.chars().count())).unwrap();
        let deepest = deepest.replacen(&top, &renamed, 1);
        let shorter = s.rename_project("w", &renamed, "短").unwrap();
        let deepest = deepest.replacen(&renamed, &shorter, 1);
        assert!(s.project_path("w", &deepest).is_ok());
        let back = s.rename_project("w", &shorter, &renamed).unwrap();
        let deepest = deepest.replacen(&shorter, &back, 1);
        // 工作区改长了也一样
        assert!(s.rename_workspace("w", "ww").unwrap_err().contains("路径太长"));

        // 整个移进另一个项目里放不下：不移；移到更短的地方（顶层）可以
        s.create_project("w", "丁").unwrap();
        let e = s.move_project("w", &back, "w", Some("丁"), None).unwrap_err();
        assert!(e.contains("路径太长"), "{e}");
        assert!(s.project_path("w", &deepest).is_ok());
        let (_, leaf) = deepest.rsplit_once('/').unwrap();
        let top_level = s.move_project("w", &deepest, "w", None, None).unwrap();
        assert_eq!(top_level, leaf);
        let deepest = s.move_project("w", &top_level, "w", Some(deepest.rsplit_once('/').unwrap().0), None).unwrap();
        // 快速记录存到放不下的地方：不建
        assert!(s.quick_capture("w", &format!("{deepest}/x"), "记一下").unwrap_err().contains("路径太长"));
        assert!(s.project_path("w", &format!("{deepest}/x")).is_err());
        // 外部拷进来的、文件名很长的待办移到最深处放不下：不移
        let dir = s.project_path("w", "丁").unwrap();
        let long = "长".repeat(30);
        fs::write(dir.join(format!("{long}.md")), "x").unwrap();
        assert!(s.move_todo("w", "丁", &long, "w", &deepest).unwrap_err().contains("路径太长"));
        assert!(dir.join(format!("{long}.md")).is_file());

        // 删除后恢复到原来的地方一定能恢复；原来的名字被占用了要加「（恢复）」，加上就放不下了：说明原因，还留在回收站里
        let rid = s.delete_project("w", &deepest).unwrap();
        let (parent, leaf) = deepest.rsplit_once('/').unwrap();
        s.create_sub_project("w", parent, leaf).unwrap();
        let r = s.restore(std::slice::from_ref(&rid));
        assert!(r.restored.is_empty() && r.errors[0].contains("路径太长"), "{:?}", r.errors);
        assert_eq!(s.list_recycle().unwrap().len(), 1);
        s.delete_project("w", &deepest).unwrap();
        let r = s.restore(std::slice::from_ref(&rid));
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(s.read_todo("w", &deepest, &t.id).is_ok());
    }

    #[test]
    fn existing_long_folders_are_never_blocked_by_reserve() {
        let (_tmp, s) = store("long-existing");
        s.create_workspace("w").unwrap();
        // 用户在资源管理器里建的很深的文件夹（资源管理器建文件夹最长 248）：超过了软件里新建的上限，也放不下新待办的
        // 文件名，但是在 Windows 上能用
        let deepest = fill(&s, "w", '甲', 0);
        let pdir = s.project_path("w", &deepest).unwrap();
        let folder = |len: usize| {
            let name = "外".repeat(len - NEW_FOLDER_LIMIT - 1);
            fs::create_dir(pdir.join(&name)).unwrap();
            assert_eq!(path_len(&pdir.join(&name)), len);
            format!("{deepest}/{name}")
        };
        let ext = folder(240);
        fs::write(s.project_path("w", &ext).unwrap().join("a.md"), "外部的").unwrap();
        // 在这样的文件夹里建待办：待办文件本身不超过 259 就行（225 的放得下，245 的放不下）
        let roomy = folder(225);
        let cramped = folder(245);
        assert!(s.create_todo("w", &roomy, "能建", "").is_ok());
        let e = s.create_todo("w", &cramped, "放不下", "").unwrap_err();
        assert!(e.contains("路径太长") && e.contains("259"), "{e}");

        // 删除再撤销（恢复到原来的地方）：一定能恢复，删除上面一级、删除它自己都一样
        let top = deepest.split('/').next().unwrap().to_string();
        let rid = s.delete_project("w", &top).unwrap();
        let r = s.restore(&[rid]);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(s.read_todo("w", &ext, "a").is_ok());
        let rid = s.delete_project("w", &ext).unwrap();
        assert!(s.restore(&[rid]).errors.is_empty());
        assert!(s.read_todo("w", &ext, "a").is_ok());

        // 不让路径变长的改名一定能改：上面一级改成一样长、改短
        let same = s.rename_project("w", &top, &"乙".repeat(top.chars().count())).unwrap();
        let short = s.rename_project("w", &same, "短").unwrap();
        // 变长了、里面的路径超过 227：不改（改回原来那么长也一样，它原来就超了）
        assert!(s.rename_project("w", &short, &same).unwrap_err().contains("路径太长"));
        // 变长了一点、还在 227 以内：可以
        let short = s.rename_project("w", &short, "短短").unwrap();
        let ext = ext.replacen(&top, &short, 1);
        assert!(s.read_todo("w", &ext, "a").is_ok());
        // 移到路径更短的地方、再移回来（还在 227 以内）都可以
        let moved = s.move_project("w", &ext, "w", None, None).unwrap();
        assert!(s.read_todo("w", &moved, "a").is_ok());
        let back = s.move_project("w", &moved, "w", Some(ext.rsplit_once('/').unwrap().0), None).unwrap();
        assert_eq!(back, ext);
    }

    #[test]
    fn path_length_counts_utf16_like_windows() {
        // 一个汉字一个字符，表情符号（不在 BMP 里）两个
        assert_eq!(path_len(Path::new("a汉😀")), 4);
        let (_tmp, s) = store("long-emoji");
        s.create_workspace("w").unwrap();
        // 下面还能建 10 个字符的子项目：10 个字母、5 个表情可以，6 个表情（按字数只有 6 个）不行
        let parent = fill(&s, "w", '甲', 10);
        assert!(s.create_sub_project("w", &parent, &"a".repeat(11)).is_err());
        assert!(s.create_sub_project("w", &parent, &"😀".repeat(6)).unwrap_err().contains("路径太长"));
        assert!(s.create_sub_project("w", &parent, &"😀".repeat(5)).is_ok());
        assert!(s.create_sub_project("w", &parent, &"a".repeat(10)).is_ok());
    }

    #[test]
    fn rename_and_delete_sub_projects() {
        let (_tmp, s) = store("sub-rename");
        s.create_workspace("w").unwrap();
        s.create_project("w", "需求").unwrap();
        s.create_sub_project("w", "需求", "前端").unwrap();
        s.create_sub_project("w", "需求", "后端").unwrap();
        let t = s.create_todo("w", "需求/前端", "子项目的", "").unwrap();
        s.create_todo("w", "需求", "父项目的", "").unwrap();

        // 子项目改名还在原来的父项目里；和同一父项目里的别的子项目重名不行
        assert_eq!(s.rename_project("w", "需求/前端", "界面").unwrap(), "需求/界面");
        assert!(s.rename_project("w", "需求/界面", "后端").is_err());
        assert!(s.read_todo("w", "需求/界面", &t.id).is_ok());
        // 父项目改名，子项目跟着
        assert_eq!(s.rename_project("w", "需求", "开发").unwrap(), "开发");
        assert!(s.read_todo("w", "开发/界面", &t.id).is_ok());

        // 删除子项目：回收站里记着在哪个父项目里，恢复回去
        let rid = s.delete_project("w", "开发/界面").unwrap();
        let e = &s.list_recycle().unwrap()[0];
        assert_eq!((e.title.as_str(), e.project.as_deref(), e.todo_count), ("界面", Some("开发/界面"), 1));
        assert!(!project_names(&s, "w").contains(&"开发/界面".to_string()));
        let r = s.restore(&[rid]);
        assert_eq!(r.restored[0].project.as_deref(), Some("开发/界面"));
        assert!(s.read_todo("w", "开发/界面", &t.id).is_ok());

        // 名字被占用了加「（恢复）」，还在父项目里
        let rid = s.delete_project("w", "开发/界面").unwrap();
        s.create_sub_project("w", "开发", "界面").unwrap();
        let r = s.restore(&[rid]);
        assert_eq!((r.restored[0].project.as_deref(), r.restored[0].renamed), (Some("开发/界面（恢复）"), true));

        // 删除父项目连同子项目，待办数一起算；父项目不在了时恢复子项目的待办会重新建
        let gone = s.create_todo("w", "开发/后端", "删掉的", "").unwrap();
        let tid = s.delete_todo("w", "开发/后端", &gone.id).unwrap();
        let pid = s.delete_project("w", "开发").unwrap();
        // 父项目自己的 1 条，子项目「界面（恢复）」里的 1 条
        assert_eq!(s.list_recycle().unwrap()[0].todo_count, 2);
        assert!(project_names(&s, "w").is_empty());
        let r = s.restore(&[tid]);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(project_names(&s, "w"), ["开发", "开发/后端"]);
        let r = s.restore(&[pid]);
        assert_eq!(r.restored[0].project.as_deref(), Some("开发（恢复）"));
        let mut names = project_names(&s, "w");
        names.sort();
        assert_eq!(names, ["开发", "开发/后端", "开发（恢复）", "开发（恢复）/后端", "开发（恢复）/界面", "开发（恢复）/界面（恢复）"]);
    }

    #[test]
    fn move_projects_in_and_out_of_projects() {
        let (_tmp, s) = store("sub-move");
        s.create_workspace("甲").unwrap();
        s.create_workspace("乙").unwrap();
        s.create_project("甲", "需求").unwrap();
        s.create_project("甲", "日常").unwrap();
        s.create_project("甲", "零散").unwrap();
        s.create_sub_project("甲", "需求", "前端").unwrap();
        s.create_project("乙", "重名").unwrap();
        s.create_sub_project("乙", "重名", "零散").unwrap();
        let t = s.create_todo("甲", "日常", "带着走", "").unwrap();

        // 放进同一工作区的项目里，成为子项目
        assert_eq!(s.move_project("甲", "日常", "甲", Some("需求"), None).unwrap(), "需求/日常");
        assert!(s.read_todo("甲", "需求/日常", &t.id).is_ok());
        // 子项目移出来到顶层
        assert_eq!(s.move_project("甲", "需求/日常", "甲", None, None).unwrap(), "日常");
        // 子项目移到别的工作区的项目里
        assert_eq!(s.move_project("甲", "需求/前端", "乙", Some("重名"), None).unwrap(), "重名/前端");
        // 有子项目的项目整个移到别的工作区顶层，子项目跟着
        s.create_sub_project("甲", "需求", "后端").unwrap();
        assert_eq!(s.move_project("甲", "需求", "乙", None, None).unwrap(), "需求");
        assert!(project_names(&s, "乙").contains(&"需求/后端".to_string()));

        // 有子项目的项目放进别的项目、项目放进子项目里也行
        assert_eq!(s.move_project("乙", "需求", "乙", Some("重名"), None).unwrap(), "重名/需求");
        assert_eq!(s.move_project("甲", "日常", "乙", Some("重名/需求/后端"), None).unwrap(), "重名/需求/后端/日常");
        assert_eq!(s.move_project("乙", "重名/需求/后端/日常", "甲", None, None).unwrap(), "日常");

        // 不行的：放进自己、已经在那里、重名
        assert!(s.move_project("甲", "日常", "甲", Some("日常"), None).is_err());
        assert!(s.move_project("乙", "重名/前端", "乙", Some("重名"), None).is_err());
        assert!(s.move_project("甲", "日常", "甲", None, None).is_err());
        assert!(s.move_project("甲", "零散", "乙", Some("重名"), None).is_err());
        assert!(s.move_project("甲", "日常", "乙", Some("不存在"), None).is_err());
        assert!(s.read_todo("甲", "日常", &t.id).is_ok());
    }

    /// 各项目在它那一层的顺序里排第几（没排过的是 None），和工作区是不是手动排序
    fn ranks(s: &Store, ws: &str) -> (bool, Vec<(String, Option<i64>)>) {
        let tree = s.load_workspace(ws).unwrap();
        let mut out: Vec<_> = tree.projects.into_iter().map(|p| (p.name, p.order)).collect();
        out.sort();
        (tree.manual_order, out)
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|n| n.to_string()).collect()
    }

    fn order_file(s: &Store, rel: &str) -> serde_json::Value {
        serde_json::from_slice(&fs::read(s.root().join(rel).join(ORDER_FILE)).unwrap()).unwrap()
    }

    // requirements.md「项目的顺序」：每层一个顺序，存在那一层的文件夹里（工作区、哪一级的父项目）；没排过的排在后面；
    // 改名后位置不变，移走、删除后去掉，移过去时按放下的位置，没指定位置的、恢复的、新建的是没排过的；
    // 项目里面各级子项目的顺序跟着它走
    #[test]
    fn project_order_follows_renames_moves_and_deletes() {
        let (_tmp, s) = store("project-order");
        s.create_workspace("w").unwrap();
        for p in ["乙", "甲", "丙"] {
            s.create_project("w", p).unwrap();
        }
        // 没调整过：按名称，都没排过
        assert_eq!(ranks(&s, "w"), (false, vec![("丙".into(), None), ("乙".into(), None), ("甲".into(), None)]));
        assert!(!s.root().join("w").join(ORDER_FILE).exists());

        // 调整顶层的顺序：工作区改成手动排序，记在工作区文件夹的 .projects.json 里
        s.reorder_projects("w", None, &names(&["丙", "甲", "乙"])).unwrap();
        assert_eq!(ranks(&s, "w"), (true, vec![("丙".into(), Some(0)), ("乙".into(), Some(2)), ("甲".into(), Some(1))]));
        assert_eq!(order_file(&s, "w"), serde_json::json!({ "version": 1, "manual": true, "order": ["丙", "甲", "乙"] }));

        // 新建的没排过；改名后位置不变（只改大小写也是）
        s.create_project("w", "丁").unwrap();
        s.rename_project("w", "甲", "甲二").unwrap();
        s.create_project("w", "abc").unwrap();
        s.reorder_projects("w", None, &names(&["丙", "abc", "甲二", "乙", "丁"])).unwrap();
        s.rename_project("w", "abc", "ABC").unwrap();
        let (_, r) = ranks(&s, "w");
        assert_eq!(r, [("ABC".into(), Some(1)), ("丁".into(), Some(4)), ("丙".into(), Some(0)), ("乙".into(), Some(3)), ("甲二".into(), Some(2))]);

        // 子项目的顺序记在父项目文件夹里
        s.create_sub_project("w", "乙", "前端").unwrap();
        s.create_sub_project("w", "乙", "后端").unwrap();
        s.reorder_projects("w", Some("乙"), &names(&["后端", "前端"])).unwrap();
        assert_eq!(order_file(&s, "w/乙"), serde_json::json!({ "version": 1, "order": ["后端", "前端"] }));
        assert!(s.reorder_projects("w", Some("乙/不在"), &names(&["x"])).is_err());

        // 顶层项目放进父项目、放在指定的位置：原来那一层去掉它，新的那一层按给的顺序
        assert_eq!(s.move_project("w", "丁", "w", Some("乙"), Some(&names(&["后端", "丁", "前端"]))).unwrap(), "乙/丁");
        assert_eq!(order_file(&s, "w/乙")["order"], serde_json::json!(["后端", "丁", "前端"]));
        assert_eq!(order_file(&s, "w")["order"], serde_json::json!(["丙", "ABC", "甲二", "乙"]));
        // 没指定位置的（右键「移动到」）：在那里没排过
        s.move_project("w", "乙/前端", "w", None, None).unwrap();
        let (_, r) = ranks(&s, "w");
        assert!(r.contains(&("前端".into(), None)) && r.contains(&("乙/丁".into(), Some(1))), "{r:?}");
        assert_eq!(order_file(&s, "w/乙")["order"], serde_json::json!(["后端", "丁"]));

        // 删除后去掉；恢复的没排过
        let rid = s.delete_project("w", "丙").unwrap();
        assert_eq!(order_file(&s, "w")["order"], serde_json::json!(["ABC", "甲二", "乙"]));
        assert!(s.restore(&[rid]).errors.is_empty());
        assert!(ranks(&s, "w").1.contains(&("丙".into(), None)));

        // 父项目连同子项目的顺序移到别的工作区；那边还没调整过，移过去的没排过
        s.create_workspace("v").unwrap();
        s.move_project("w", "乙", "v", None, None).unwrap();
        assert_eq!(ranks(&s, "v"), (false, vec![("乙".into(), None), ("乙/丁".into(), Some(1)), ("乙/后端".into(), Some(0))]));
        // 列出项目（快速记录用）也带着顺序
        let listed = s.list_projects().unwrap().into_iter().find(|w| w.name == "v").unwrap();
        assert!(!listed.manual_order);
        assert_eq!(listed.order.into_iter().collect::<Vec<_>>(), [("乙/丁".to_string(), 1), ("乙/后端".to_string(), 0)]);
        // 放进那个项目、指定了位置：那个工作区改成手动排序
        s.move_project("w", "前端", "v", Some("乙"), Some(&names(&["前端", "后端", "丁"]))).unwrap();
        let (manual, r) = ranks(&s, "v");
        assert!(manual);
        assert!(r.contains(&("乙/前端".into(), Some(0))) && r.contains(&("乙/丁".into(), Some(2))), "{r:?}");

        // 最后一个子项目移走了：那一层没有要记的了，删掉文件
        s.create_sub_project("w", "甲二", "x").unwrap();
        s.reorder_projects("w", Some("甲二"), &names(&["x"])).unwrap();
        s.move_project("w", "甲二/x", "w", None, None).unwrap();
        assert!(!s.root().join("w/甲二").join(ORDER_FILE).exists(), "没有要记的了，删掉文件");
        // 有子项目的放进别的项目、成了子项目：它里面子项目的顺序跟着它（层数不限，不再去掉）
        s.create_sub_project("w", "ABC", "m").unwrap();
        s.create_sub_project("w", "ABC", "n").unwrap();
        s.reorder_projects("w", Some("ABC"), &names(&["n", "m"])).unwrap();
        assert_eq!(s.move_project("w", "ABC", "w", Some("甲二"), None).unwrap(), "甲二/ABC");
        assert_eq!(order_file(&s, "w/甲二/ABC")["order"], serde_json::json!(["n", "m"]));
        let (_, r) = ranks(&s, "w");
        assert!(r.contains(&("甲二/ABC/n".into(), Some(0))) && r.contains(&("甲二/ABC".into(), None)), "{r:?}");
    }

    // 「项目的顺序」：子项目层数不限，每一级的父项目文件夹里各一份，哪一级都能调整、改名、移动、删除、恢复时跟着改
    #[test]
    fn project_order_at_any_depth() {
        let (_tmp, s) = store("project-order-deep");
        s.create_workspace("w").unwrap();
        s.create_workspace("v").unwrap();
        s.create_project("w", "A").unwrap();
        s.create_sub_project("w", "A", "B").unwrap();
        s.create_sub_project("w", "A/B", "C").unwrap();
        for p in ["甲", "乙", "丙"] {
            s.create_sub_project("w", "A/B/C", p).unwrap();
        }
        // 深处一层的顺序记在它的父项目文件夹里，工作区改成手动排序
        s.reorder_projects("w", Some("A/B/C"), &names(&["丙", "甲", "乙"])).unwrap();
        assert_eq!(order_file(&s, "w/A/B/C"), serde_json::json!({ "version": 1, "order": ["丙", "甲", "乙"] }));
        assert_eq!(order_file(&s, "w"), serde_json::json!({ "version": 1, "manual": true, "order": [] }));
        let (manual, r) = ranks(&s, "w");
        assert!(manual);
        assert!(r.contains(&("A/B/C/丙".into(), Some(0))) && r.contains(&("A/B/C/乙".into(), Some(2))), "{r:?}");
        assert!(r.contains(&("A/B".into(), None)) && r.contains(&("A/B/C".into(), None)), "{r:?}");
        let listed = s.list_projects().unwrap().into_iter().find(|w| w.name == "w").unwrap();
        assert!(listed.manual_order && listed.order.get("A/B/C/甲") == Some(&1), "{:?}", listed.order);

        // 改名后位置不变；删除后去掉；恢复的没排过
        s.rename_project("w", "A/B/C/甲", "甲二").unwrap();
        assert_eq!(order_file(&s, "w/A/B/C")["order"], serde_json::json!(["丙", "甲二", "乙"]));
        let rid = s.delete_project("w", "A/B/C/丙").unwrap();
        assert_eq!(order_file(&s, "w/A/B/C")["order"], serde_json::json!(["甲二", "乙"]));
        assert!(s.restore(&[rid]).errors.is_empty());
        assert!(ranks(&s, "w").1.contains(&("A/B/C/丙".into(), None)));

        // 跨层级、跨工作区放在指定的位置：原来那一层去掉它，新的那一层按给的顺序
        s.create_project("v", "X").unwrap();
        s.create_sub_project("v", "X", "Y").unwrap();
        s.create_sub_project("v", "X/Y", "p").unwrap();
        s.create_sub_project("v", "X/Y", "q").unwrap();
        let moved = s.move_project("w", "A/B/C/乙", "v", Some("X/Y"), Some(&names(&["q", "乙", "p"]))).unwrap();
        assert_eq!(moved, "X/Y/乙");
        assert_eq!(order_file(&s, "w/A/B/C")["order"], serde_json::json!(["甲二"]));
        assert_eq!(order_file(&s, "v/X/Y")["order"], serde_json::json!(["q", "乙", "p"]));
        assert!(ranks(&s, "v").0, "放下的那个工作区改成手动排序");
        // 深处的项目放到顶层的指定位置
        s.move_project("w", "A/B/C/甲二", "w", None, Some(&names(&["甲二", "A"]))).unwrap();
        assert_eq!(order_file(&s, "w")["order"], serde_json::json!(["甲二", "A"]));
        assert!(!s.root().join("w/A/B/C").join(ORDER_FILE).exists(), "那一层没有要记的了，删掉文件");

        // 按名称时调整一层：别的各层（多深都算）留着的旧顺序去掉，被调整的那一层留着
        s.reorder_projects("w", Some("A/B/C"), &names(&["丙"])).unwrap();
        s.create_sub_project("w", "A/B", "D").unwrap();
        s.reorder_projects("w", Some("A/B"), &names(&["D", "C"])).unwrap();
        s.set_projects_manual("w", false).unwrap();
        s.reorder_projects("w", Some("A"), &names(&["B"])).unwrap();
        assert!(!s.root().join("w/A/B/C").join(ORDER_FILE).exists());
        assert!(!s.root().join("w/A/B").join(ORDER_FILE).exists());
        assert_eq!(order_file(&s, "w/A")["order"], serde_json::json!(["B"]));
        assert_eq!(order_file(&s, "w"), serde_json::json!({ "version": 1, "manual": true, "order": [] }));
    }

    #[test]
    fn project_order_by_name_and_back() {
        let (_tmp, s) = store("project-order-mode");
        s.create_workspace("w").unwrap();
        for p in ["甲", "乙", "丙"] {
            s.create_project("w", p).unwrap();
        }
        s.create_sub_project("w", "甲", "a").unwrap();
        s.create_sub_project("w", "甲", "b").unwrap();
        s.create_sub_project("w", "乙", "c").unwrap();
        s.create_sub_project("w", "乙", "d").unwrap();
        s.reorder_projects("w", None, &names(&["丙", "乙", "甲"])).unwrap();
        s.reorder_projects("w", Some("甲"), &names(&["b", "a"])).unwrap();
        s.reorder_projects("w", Some("乙"), &names(&["d", "c"])).unwrap();

        // 换成按名称：顺序留着；换回手动排序时恢复
        s.set_projects_manual("w", false).unwrap();
        let (manual, r) = ranks(&s, "w");
        assert!(!manual && r.contains(&("丙".into(), Some(0))) && r.contains(&("甲/b".into(), Some(0))), "{r:?}");
        s.set_projects_manual("w", true).unwrap();
        assert!(ranks(&s, "w").0);

        // 按名称时调整一层：从按名字的顺序重新排，别的层留着的旧顺序不再用
        s.set_projects_manual("w", false).unwrap();
        s.reorder_projects("w", Some("乙"), &names(&["c", "d"])).unwrap();
        let (manual, r) = ranks(&s, "w");
        assert!(manual);
        assert_eq!(
            r,
            [
                ("丙".into(), None),
                ("乙".into(), None),
                ("乙/c".into(), Some(0)),
                ("乙/d".into(), Some(1)),
                ("甲".into(), None),
                ("甲/a".into(), None),
                ("甲/b".into(), None),
            ]
        );
        assert!(!s.root().join("w/甲").join(ORDER_FILE).exists());
        assert_eq!(order_file(&s, "w"), serde_json::json!({ "version": 1, "manual": true, "order": [] }));
    }

    // 「项目的顺序 → 跟着走」：项目移到别的工作区时它里面各级子项目的顺序跟着它；从按名称排的工作区移到手动排序的工作区时
    // 去掉（看到的是按名字的）。放下时那个工作区本来按名称排：别的各层的旧顺序去掉，从手动排序的工作区移过来的这个里面的留着
    #[test]
    fn project_order_follows_moves_between_workspaces() {
        let (_tmp, s) = store("project-order-cross");
        for w in ["手动", "名称", "另一个"] {
            s.create_workspace(w).unwrap();
        }
        let tree = |w: &str, p: &str| {
            s.create_project(w, p).unwrap();
            for c in ["a", "b", "c"] {
                s.create_sub_project(w, p, c).unwrap();
            }
            s.reorder_projects(w, Some(p), &names(&["c", "a", "b"])).unwrap();
        };
        // 「手动」手动排序；「名称」按名称排，里面留着以前手动排序时的顺序
        tree("手动", "甲");
        tree("手动", "乙");
        tree("名称", "丙");
        tree("名称", "丁");
        s.create_project("名称", "戊").unwrap();
        s.create_sub_project("名称", "戊", "x").unwrap();
        s.create_sub_project("名称", "戊", "y").unwrap();
        s.reorder_projects("名称", Some("戊"), &names(&["y", "x"])).unwrap();
        s.set_projects_manual("名称", false).unwrap();

        // 手动 → 按名称，指定了位置：「名称」改成手动排序，别的层的旧顺序去掉，移过来的「甲」里面的留着
        s.move_project("手动", "甲", "名称", None, Some(&names(&["甲", "丙", "丁", "戊"]))).unwrap();
        assert!(ranks(&s, "名称").0);
        assert_eq!(order_file(&s, "名称/甲")["order"], serde_json::json!(["c", "a", "b"]));
        assert!(!s.root().join("名称/丙").join(ORDER_FILE).exists() && !s.root().join("名称/丁").join(ORDER_FILE).exists());

        // 按名称 → 手动：留着的旧顺序（没在用的）去掉，移过去后照样按名字
        s.reorder_projects("名称", Some("戊"), &names(&["y", "x"])).unwrap();
        s.set_projects_manual("另一个", true).unwrap();
        s.set_projects_manual("名称", false).unwrap();
        assert!(s.root().join("名称/戊").join(ORDER_FILE).exists());
        s.move_project("名称", "戊", "另一个", None, None).unwrap();
        assert!(!s.root().join("另一个/戊").join(ORDER_FILE).exists());
        assert!(ranks(&s, "另一个").1.contains(&("戊/x".into(), None)));

        // 手动 → 手动、手动 → 按名称（没指定位置）：跟着走
        s.move_project("手动", "乙", "另一个", None, None).unwrap();
        assert_eq!(order_file(&s, "另一个/乙")["order"], serde_json::json!(["c", "a", "b"]));
        s.move_project("另一个", "乙", "名称", None, None).unwrap();
        assert_eq!(order_file(&s, "名称/乙")["order"], serde_json::json!(["c", "a", "b"]));
        // 同一个工作区里按名称时移动（右键「移动到」）：留着的顺序照样留着，换回手动排序时恢复
        s.move_project("名称", "乙", "名称", Some("甲"), None).unwrap();
        assert_eq!(order_file(&s, "名称/甲/乙")["order"], serde_json::json!(["c", "a", "b"]));
    }

    // 「项目的顺序」：调整顺序不算修改，首页工作区卡片的「更新于」（工作区文件夹的修改时间）不变
    #[test]
    fn reordering_projects_keeps_workspace_time() {
        let (_tmp, s) = store("project-order-time");
        s.create_workspace("w").unwrap();
        for p in ["甲", "乙"] {
            s.create_project("w", p).unwrap();
        }
        s.create_sub_project("w", "甲", "a").unwrap();
        s.create_sub_project("w", "甲", "b").unwrap();
        let ws = s.root().join("w");
        let old = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        restore_dir_time(&ws, Some(old));
        assert_eq!(dir_time(&ws), Some(old), "改得了文件夹的修改时间");
        let updated = || s.list_workspaces().unwrap()[0].updated_at;
        let before = updated();
        s.reorder_projects("w", None, &names(&["乙", "甲"])).unwrap();
        s.reorder_projects("w", Some("甲"), &names(&["b", "a"])).unwrap();
        s.set_projects_manual("w", false).unwrap();
        s.set_projects_manual("w", true).unwrap();
        assert_eq!(dir_time(&ws), Some(old));
        assert_eq!(updated(), before);
        // 什么都没变时不重写
        let file = ws.join(ORDER_FILE);
        let written = fs::metadata(&file).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        s.reorder_projects("w", None, &names(&["乙", "甲"])).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), written);
    }

    // 「项目的顺序」：记着的名字已经没有对应项目的不算；新来的同名项目（移进来没指定位置的、快速记录新建的、恢复待办时
    // 重新建的）是没排过的，改名后位置不变（不会占了同名旧名字的位置）
    #[test]
    fn stale_names_in_project_order_take_no_position() {
        let (_tmp, s) = store("project-order-stale");
        s.create_workspace("w").unwrap();
        s.create_workspace("v").unwrap();
        for p in ["甲", "乙", "丙"] {
            s.create_project("w", p).unwrap();
        }
        s.create_project("v", "丁").unwrap();
        let file = s.root().join("w").join(ORDER_FILE);
        // 外部删掉、改名后留下的名字（这里每次直接写进去）
        let stale = |order: &[&str]| fs::write(&file, serde_json::json!({ "manual": true, "order": order }).to_string()).unwrap();
        stale(&["丁", "甲", "乙", "丙"]);
        s.move_project("v", "丁", "w", None, None).unwrap();
        assert!(ranks(&s, "w").1.contains(&("丁".into(), None)), "移进来没指定位置的：{:?}", ranks(&s, "w"));
        stale(&["收件箱", "甲", "乙", "丙"]);
        s.quick_capture("w", "收件箱", "快速记的").unwrap();
        assert!(ranks(&s, "w").1.contains(&("收件箱".into(), None)), "快速记录新建的：{:?}", ranks(&s, "w"));
        // 改名成留着的旧名字：位置不变
        stale(&["甲", "戊", "乙", "丙"]);
        s.rename_project("w", "丙", "戊").unwrap();
        assert_eq!(order_file(&s, "w")["order"], serde_json::json!(["甲", "乙", "戊"]));
        // 恢复待办时（项目不在了）重新建的项目
        let t = s.create_todo("w", "甲", "带走", "").unwrap();
        let rid = s.delete_todo("w", "甲", &t.id).unwrap();
        s.delete_project("w", "甲").unwrap();
        stale(&["甲", "乙", "戊"]);
        assert!(s.restore(&[rid]).errors.is_empty());
        assert!(ranks(&s, "w").1.contains(&("甲".into(), None)), "恢复待办时重新建的：{:?}", ranks(&s, "w"));
    }

    #[test]
    fn hand_edited_project_order_is_read_leniently() {
        let (_tmp, s) = store("project-order-lenient");
        s.create_workspace("w").unwrap();
        for p in ["甲", "乙"] {
            s.create_project("w", p).unwrap();
        }
        let file = s.root().join("w").join(ORDER_FILE);
        // 不是 JSON、不是对象：当成没有，照常按名称
        for bad in ["坏了", "[1, 2]", "", r#"{"order": "甲"}"#] {
            fs::write(&file, bad).unwrap();
            assert_eq!(ranks(&s, "w"), (false, vec![("乙".into(), None), ("甲".into(), None)]), "{bad}");
        }
        // 读不懂的项去掉，别的照用；没有对应项目的名字不算，名字不分大小写
        fs::write(&file, r#"{"manual": "是", "order": ["不在的", 3, "乙", "甲"]}"#).unwrap();
        assert_eq!(ranks(&s, "w"), (false, vec![("乙".into(), Some(1)), ("甲".into(), Some(2))]));
        fs::write(&file, "\u{feff}{\"manual\": true, \"order\": [\"甲\"]}").unwrap();
        assert_eq!(ranks(&s, "w"), (true, vec![("乙".into(), None), ("甲".into(), Some(0))]));
        // 写的时候去掉没有对应项目的名字和重复的
        fs::write(&file, r#"{"manual": true, "order": ["不在的", "乙", "乙"]}"#).unwrap();
        s.create_project("w", "丙").unwrap();
        s.rename_project("w", "乙", "乙二").unwrap();
        assert_eq!(order_file(&s, "w"), serde_json::json!({ "version": 1, "manual": true, "order": ["乙二"] }));
        // 新建的项目和记着的旧名字（外部删掉的）同名时，新建的没排过
        fs::write(&file, r#"{"manual": true, "order": ["丁", "乙二"]}"#).unwrap();
        s.create_project("w", "丁").unwrap();
        assert!(ranks(&s, "w").1.contains(&("丁".into(), None)));
        // .projects.json 不是项目、不是待办
        assert_eq!(project_names(&s, "w").len(), 4);
    }

    #[test]
    fn quick_capture_into_sub_project() {
        let (_tmp, s) = store("sub-quick");
        let t = s.quick_capture("收件箱", " 灵感 / 产品 ", "想法\n细节").unwrap();
        assert_eq!(t.title, "想法");
        assert!(s.read_todo("收件箱", "灵感/产品", &t.id).is_ok());
        // 好几级的也行，不在时逐级建
        let t = s.quick_capture("收件箱", "a/b/c", "x").unwrap();
        assert!(s.read_todo("收件箱", "a/b/c", &t.id).is_ok());
        assert!(s.quick_capture("收件箱", "a//c", "x").is_err());
    }

    #[test]
    fn move_todo_to_other_workspace() {
        let (_tmp, s) = store("move-todo");
        s.create_workspace("甲").unwrap();
        s.create_workspace("乙").unwrap();
        s.create_project("甲", "p").unwrap();
        s.create_project("乙", "q").unwrap();
        let t = s.create_todo("甲", "p", "跨工作区", "").unwrap();
        s.save_todo_content("甲", "p", &t.id, "正文", None, false).unwrap();
        // 目标项目里已有同名文件：换一个新 id，标题和正文不变
        fs::write(s.project_path("乙", "q").unwrap().join(format!("{}.md", t.id)), "别的").unwrap();

        assert!(s.move_todo("甲", "p", &t.id, "甲", "p").is_err());
        let moved = s.move_todo("甲", "p", &t.id, "乙", "q").unwrap();
        assert_ne!(moved.id, t.id);
        assert_eq!(moved.title, "跨工作区");
        assert_eq!(s.read_todo("乙", "q", &moved.id).unwrap().content, "正文");
        assert_eq!(s.read_todo("乙", "q", &t.id).unwrap().content, "别的");
        assert!(s.load_workspace("甲").unwrap().projects[0].todos.is_empty());
    }

    #[test]
    fn save_detects_external_change() {
        let (_tmp, s) = store("conflict");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "", "").unwrap();
        let d = s.read_todo("w", "p", &t.id).unwrap();
        let r = s.save_todo_content("w", "p", &t.id, "x", Some(d.mtime - 1000), false).unwrap();
        assert!(!r.saved);
        let r = s.save_todo_content("w", "p", &t.id, "x", Some(d.mtime - 1000), true).unwrap();
        assert!(r.saved);
        assert_eq!(s.read_todo("w", "p", &t.id).unwrap().content, "x");
    }

    #[test]
    fn create_todo_with_content() {
        let (_tmp, s) = store("create-content");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        // 外部修改冲突时「另存为新待办」：原来那条在外部被改了，我这边的正文存成新的一条
        let orig = s.create_todo("w", "p", "周报", "").unwrap();
        let d = s.read_todo("w", "p", &orig.id).unwrap();
        let path = s.todo_path("w", "p", &orig.id).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, "外部改的").unwrap();
        let mine = "# 我改的\n- 第一项\n";
        assert!(!s.save_todo_content("w", "p", &orig.id, mine, Some(d.mtime), false).unwrap().saved);

        let copy = s.create_todo("w", "p", "周报（我的版本）", mine).unwrap();
        assert_ne!(copy.id, orig.id);
        assert_eq!(copy.title, "周报（我的版本）");
        assert_eq!(copy.preview, "我改的 第一项");
        let read = s.read_todo("w", "p", &copy.id).unwrap();
        assert_eq!(read.content, mine);
        assert_eq!(read.encoding, TextEncoding::Utf8);
        // 两份都在
        assert_eq!(s.read_todo("w", "p", &orig.id).unwrap().content, "外部改的");
        let tree = s.load_workspace("w").unwrap();
        let todos = &tree.projects[0].todos;
        assert_eq!(todos.len(), 2);
        assert!(todos.iter().any(|t| t.id == copy.id && t.title == "周报（我的版本）"));

        // 同一秒里再建一条也不会撞名
        let again = s.create_todo("w", "p", "", mine).unwrap();
        assert!(again.id != copy.id && again.id != orig.id);
        assert_eq!(s.read_todo("w", "p", &again.id).unwrap().content, mine);
    }

    #[test]
    fn create_todo_in_missing_project_writes_nothing() {
        let (_tmp, s) = store("create-missing");
        s.create_workspace("w").unwrap();
        assert!(s.create_todo("w", "不存在", "标题", "正文").is_err());
        assert!(s.list_workspaces().unwrap()[0].todo_count == 0);
    }

    #[test]
    fn create_todo_creating_missing_project() {
        let (_tmp, s) = store("create-creating");
        // 离开待办时存不上、原来的项目也不在了：另存到快速记录存到的项目，工作区、项目不在时先建；
        // 标题、正文原样存（不像快速记录那样拆第一行）
        let mine = "第一行\n\n第二段  \n";
        let t = s.create_todo_creating_project("收件箱", "快速记录", "周报（我的版本）", mine, None).unwrap();
        assert_eq!(t.title, "周报（我的版本）");
        assert_eq!(s.read_todo("收件箱", "快速记录", &t.id).unwrap().content, mine);
        // 已经在：直接加进去；子项目也行
        s.create_todo_creating_project("收件箱", "快速记录", "第二条", "", None).unwrap();
        assert_eq!(s.load_workspace("收件箱").unwrap().projects[0].todos.len(), 2);
        let sub = s.create_todo_creating_project("收件箱", "灵感/产品", "子项目里", "x", None).unwrap();
        assert_eq!(s.read_todo("收件箱", "灵感/产品", &sub.id).unwrap().content, "x");
        assert!(s.create_todo_creating_project("收件箱", "a\\b", "标题", "x", None).is_err());
    }

    #[test]
    fn scan_reconciles_external_files() {
        let (_tmp, s) = store("scan");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "会被删", "").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        fs::remove_file(dir.join(format!("{}.md", t.id))).unwrap();
        fs::write(dir.join("会议纪要.md"), "\u{feff}周会\r\n内容").unwrap();
        fs::write(dir.join("20250101-080000.md"), "旧文件").unwrap();

        let tree = s.load_workspace("w").unwrap();
        let todos = &tree.projects[0].todos;
        assert_eq!(todos.len(), 2);
        let ext = todos.iter().find(|t| t.id == "会议纪要").unwrap();
        assert_eq!(ext.title, "会议纪要");
        assert_eq!(ext.preview, "周会 内容");
        let gen = todos.iter().find(|t| t.id == "20250101-080000").unwrap();
        assert_eq!(gen.title, "");
        assert_eq!(s.read_todo("w", "p", "会议纪要").unwrap().content, "周会\n内容");
    }

    #[test]
    fn non_utf8_files_are_decoded_or_left_untouched() {
        let (_tmp, s) = store("encoding");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        fs::write(dir.join("gbk.md"), encoding_rs::GBK.encode("# 周会\r\n讨论排期").0).unwrap();
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain("待办 A".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        fs::write(dir.join("utf16.md"), utf16).unwrap();
        let broken = b"abc \xff\xfe\xff def".to_vec();
        fs::write(dir.join("broken.md"), &broken).unwrap();

        let tree = s.load_workspace("w").unwrap();
        let preview = |id: &str| tree.projects[0].todos.iter().find(|t| t.id == id).unwrap().preview.clone();
        assert_eq!(preview("gbk"), "周会 讨论排期");
        assert_eq!(preview("utf16"), "待办 A");

        // GBK：正常显示，保存后转成 UTF-8（换行照原文件的 CRLF）
        let d = s.read_todo("w", "p", "gbk").unwrap();
        assert_eq!((d.content.as_str(), d.encoding), ("# 周会\n讨论排期", TextEncoding::Gbk));
        assert!(s.save_todo_content("w", "p", "gbk", "# 周会\n改过了", Some(d.mtime), false).unwrap().saved);
        assert_eq!(fs::read(dir.join("gbk.md")).unwrap(), "# 周会\r\n改过了".as_bytes());
        assert_eq!(s.read_todo("w", "p", "gbk").unwrap().encoding, TextEncoding::Utf8);

        assert_eq!(s.read_todo("w", "p", "utf16").unwrap().encoding, TextEncoding::Utf16);

        // 认不出来的：不许覆盖，原文件保持原样
        let d = s.read_todo("w", "p", "broken").unwrap();
        assert_eq!(d.encoding, TextEncoding::Unknown);
        assert!(s.save_todo_content("w", "p", "broken", "x", Some(d.mtime), false).is_err());
        assert_eq!(fs::read(dir.join("broken.md")).unwrap(), broken);
    }

    #[test]
    fn truncated_preview_keeps_encoding() {
        // 预览只读文件开头，截断处落在字符中间时不能误判编码
        let (_tmp, s) = store("preview-cut");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        fs::write(dir.join("utf8.md"), "字".repeat(2000)).unwrap();
        fs::write(dir.join("gbk.md"), encoding_rs::GBK.encode(&format!("a{}", "字".repeat(3000))).0).unwrap();
        let tree = s.load_workspace("w").unwrap();
        let preview = |id: &str| tree.projects[0].todos.iter().find(|t| t.id == id).unwrap().preview.clone();
        assert_eq!(preview("utf8"), "字".repeat(PREVIEW_CHARS));
        assert_eq!(preview("gbk"), format!("a{}", "字".repeat(PREVIEW_CHARS - 1)));
    }

    /// docs/requirements.md「基础 → 名字」：Windows 的保留名称（微软的文档里列的，含上标数字的 COM¹～COM³、LPT¹～LPT³ 和
    /// 控制台的 CONIN$、CONOUT$）不分大小写、带扩展名的也算；只是开头一样、数字是两位的、别的上标数字不算
    #[test]
    fn reserved_names_follow_windows() {
        for name in [
            "CON", "con", "Prn", "aux", "NUL", "nul.txt", "NUL.tar.gz", "nul .txt", "AUX ", "COM0", "com1", "COM9", "LPT0",
            "lpt5.log", "COM¹", "com²", "Com³.md", "LPT¹", "lpt²", "LPT³.txt", "CONIN$", "conin$", "CONOUT$", "conout$.txt",
        ] {
            assert!(is_reserved_name(name), "{name}");
            assert!(normalize_name(name, "项目").unwrap_err().contains("保留名称"), "{name}");
        }
        for name in [
            "COM", "LPT", "COM10", "LPT12", "COM⁴", "COM¹²", "COMA", "CON1", "CONSOLE", "NULL", "CONIN", "CONOUT", "CONIN$$",
            "xCOM1", "工作", "COM1x", "con-1", "nul_",
        ] {
            assert!(!is_reserved_name(name), "{name}");
        }
        let (_tmp, s) = store("reserved");
        s.create_workspace("w").unwrap();
        for name in ["COM¹", "lpt³", "CONIN$", "conout$.md", "COM0"] {
            assert!(s.create_workspace(name).is_err(), "{name}");
            assert!(s.create_project("w", name).is_err(), "{name}");
            assert!(s.rename_workspace("w", name).is_err(), "{name}");
        }
        // 拖进来的图片的文件名碰上了也加 _
        assert_eq!(clean_file_stem("COM²"), "COM²_");
        assert_eq!(clean_file_stem("CONOUT$"), "CONOUT$_");
    }

    #[test]
    fn rename_and_name_rules() {
        let (_tmp, s) = store("rename");
        s.create_workspace("w").unwrap();
        assert!(s.create_workspace("w").is_err());
        assert!(s.create_workspace("a/b").is_err());
        assert!(s.create_workspace("CON").is_err());
        assert!(s.create_workspace("com1.txt").is_err());
        assert!(s.create_workspace(".hidden").is_err());
        assert!(s.create_workspace("   ").is_err());
        assert!(s.load_workspace("..").is_err());
        assert!(s.load_workspace("../x").is_err());
        s.create_project("w", "p").unwrap();
        s.rename_project("w", "p", "P").unwrap();
        assert_eq!(s.load_workspace("w").unwrap().projects[0].name, "P");
        s.rename_workspace("w", "新名字").unwrap();
        assert!(s.load_workspace("新名字").is_ok());
    }

    #[test]
    fn corrupt_meta_is_rebuilt() {
        let (_tmp, s) = store("corrupt");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "标题", "").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        fs::write(dir.join(META_FILE), "{ not json").unwrap();
        let tree = s.load_workspace("w").unwrap();
        assert_eq!(tree.projects[0].todos.len(), 1);
        assert_eq!(tree.projects[0].todos[0].id, t.id);
    }

    #[test]
    fn preview_cache_follows_external_changes() {
        let (_tmp, s) = store("preview-cache");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "", "").unwrap();
        s.save_todo_content("w", "p", &t.id, "第一版", None, false).unwrap();
        let dir = s.project_path("w", "p").unwrap();
        let file = dir.join(format!("{}.md", t.id));
        let preview = |id: &str| {
            let tree = s.load_workspace("w").unwrap();
            tree.projects[0].todos.iter().find(|x| x.id == id).map(|x| x.preview.clone())
        };
        assert_eq!(preview(&t.id).as_deref(), Some("第一版"));

        // 外部编辑器改了正文（长度变了）
        fs::write(&file, "外部改过的第二版").unwrap();
        assert_eq!(preview(&t.id).as_deref(), Some("外部改过的第二版"));

        // 长度没变、只有修改时间变了，也要重新读
        let old_time = fs::metadata(&file).unwrap().modified().unwrap();
        fs::write(&file, "外部改过的第三版").unwrap();
        let f = File::options().write(true).open(&file).unwrap();
        f.set_modified(old_time + std::time::Duration::from_secs(5)).unwrap();
        drop(f);
        assert_eq!(preview(&t.id).as_deref(), Some("外部改过的第三版"));

        // 修改时间和大小都没变时用缓存，不重新读文件（证明缓存确实生效）
        let same_time = fs::metadata(&file).unwrap().modified().unwrap();
        fs::write(&file, "外部改过的第四版").unwrap();
        let f = File::options().write(true).open(&file).unwrap();
        f.set_modified(same_time).unwrap();
        drop(f);
        assert_eq!(preview(&t.id).as_deref(), Some("外部改过的第三版"));

        // 在软件里保存：文件变了，预览跟着变
        s.save_todo_content("w", "p", &t.id, "# 软件里保存的", None, true).unwrap();
        assert_eq!(preview(&t.id).as_deref(), Some("软件里保存的"));

        // 往项目文件夹里放进来的 .md 有预览；删掉的文件不再出现，也不再占着缓存
        fs::write(dir.join("拷进来的.md"), "新文件的内容").unwrap();
        assert_eq!(preview("拷进来的").as_deref(), Some("新文件的内容"));
        fs::remove_file(dir.join("拷进来的.md")).unwrap();
        assert_eq!(preview("拷进来的"), None);
        assert!(!s.guard().dirs[&dir].contains_key("拷进来的"));

        // 删掉后又放进来同名、内容不同的文件
        fs::write(dir.join("拷进来的.md"), "又放进来的").unwrap();
        assert_eq!(preview("拷进来的").as_deref(), Some("又放进来的"));
    }

    #[test]
    fn many_previews_are_read_in_parallel_and_matched() {
        // 缓存是空的、要读的文件多时分给几个线程读：每条待办拿到的是自己文件的预览
        let (_tmp, s) = store("preview-many");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        for i in 0..53 {
            fs::write(dir.join(format!("笔记{i:02}.md")), format!("# 第 {i} 条\n正文 {i}")).unwrap();
        }
        let check = |s: &Store| {
            let tree = s.load_workspace("w").unwrap();
            assert_eq!(tree.projects[0].todos.len(), 53);
            for t in &tree.projects[0].todos {
                let i: u32 = t.id.trim_start_matches("笔记").parse().unwrap();
                assert_eq!(t.preview, format!("第 {i} 条 正文 {i}"));
            }
        };
        check(&s);
        // 改了其中一部分（超过一个线程的量）再读：改了的重新读，没改的用缓存
        for i in (0..53).step_by(2) {
            fs::write(dir.join(format!("笔记{i:02}.md")), format!("# 第 {i} 条\n正文 {i}（改过）")).unwrap();
        }
        let tree = s.load_workspace("w").unwrap();
        for t in &tree.projects[0].todos {
            let i: u32 = t.id.trim_start_matches("笔记").parse().unwrap();
            let suffix = if i % 2 == 0 { "（改过）" } else { "" };
            assert_eq!(t.preview, format!("第 {i} 条 正文 {i}{suffix}"));
        }
        // 新的 Store（刚启动）照样读得对
        let s2 = Store::new(s.root().to_path_buf()).unwrap();
        assert_eq!(s2.load_workspace("w").unwrap().projects[0].todos.len(), 53);
    }

    #[test]
    fn preview_cache_forgets_renamed_and_deleted() {
        let (_tmp, s) = store("preview-forget");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        s.create_project("w", "q").unwrap();
        let t = s.create_todo("w", "p", "", "").unwrap();
        s.save_todo_content("w", "p", &t.id, "正文", None, false).unwrap();
        s.load_workspace("w").unwrap();
        assert_eq!(s.guard().dirs.len(), 2);

        // 项目改名：新名字下照样有预览，旧目录不再占着缓存
        s.rename_project("w", "p", "p2").unwrap();
        let tree = s.load_workspace("w").unwrap();
        let p2 = tree.projects.iter().find(|p| p.name == "p2").unwrap();
        assert_eq!(p2.todos[0].preview, "正文");
        assert!(s.guard().dirs.keys().all(|d| !d.ends_with("p")));

        // 工作区改名：旧工作区下的都丢掉
        s.rename_workspace("w", "w2").unwrap();
        assert!(s.guard().dirs.is_empty());
        assert_eq!(s.load_workspace("w2").unwrap().projects.len(), 2);
        assert_eq!(s.guard().dirs.len(), 2);
    }

    /// 性能测量：`TODOLIST_BENCH_DIR=<测试数据目录> cargo test --profile release-fast --lib bench_scan -- --ignored --nocapture`。
    /// 只读不写（数据和元数据一致时扫描不会写盘）
    #[test]
    #[ignore]
    fn bench_scan() {
        use std::time::Instant;
        let dir = std::env::var("TODOLIST_BENCH_DIR").expect("TODOLIST_BENCH_DIR");
        let s = Store::new(PathBuf::from(dir)).unwrap();
        let time = |label: &str, f: &dyn Fn()| {
            let mut runs = Vec::new();
            for _ in 0..5 {
                let t = Instant::now();
                f();
                runs.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            let rest = &runs[1..];
            let avg = rest.iter().sum::<f64>() / rest.len() as f64;
            println!("{label}: 第一次 {:.1} ms，之后平均 {avg:.1} ms（{runs:.1?}）", runs[0]);
        };
        let names: Vec<String> = s.list_workspaces().unwrap().into_iter().map(|w| w.name).collect();
        time("list_workspaces", &|| {
            s.list_workspaces().unwrap();
        });
        time(&format!("load_workspace ×{}", names.len()), &|| {
            for n in &names {
                s.load_workspace(n).unwrap();
            }
        });
        // 预览缓存是空的（刚启动）：每次换一个新的 Store
        let root = s.root().to_path_buf();
        time(&format!("load_workspace ×{}（缓存是空的）", names.len()), &|| {
            let fresh = Store::new(root.clone()).unwrap();
            for n in &names {
                fresh.load_workspace(n).unwrap();
            }
        });
        time("list_done（全部工作区）", &|| {
            s.list_done(None, None).unwrap();
        });
        let tree = s.load_workspace(&names[0]).unwrap();
        let todos: usize = tree.projects.iter().map(|p| p.todos.len()).sum();
        let json = serde_json::to_vec(&tree).unwrap();
        println!("一个工作区：{} 个项目、{todos} 条待办，序列化后 {} KB", tree.projects.len(), json.len() / 1024);
    }

    #[test]
    fn search_finds_whole_content() {
        let (_tmp, s) = store("search");
        s.create_workspace("工作").unwrap();
        s.create_workspace("生活").unwrap();
        s.create_project("工作", "周报").unwrap();
        s.create_project("生活", "购物").unwrap();
        // 关键字在正文很靠后的地方（预览只有开头 200 字）
        let long = format!("# 本周进展\n\n{}\n\n下周要和 Alice 对一下支付接口的联调\n\n{}", "铺垫".repeat(300), "结尾".repeat(100));
        let a = s.create_todo("工作", "周报", "第 40 周", &long).unwrap();
        let b = s.create_todo("生活", "购物", "超市", "牛奶\n面包").unwrap();
        s.create_todo("工作", "周报", "标题里有支付接口", "正文没有").unwrap();

        let hits = s.search(None, "支付接口").unwrap();
        assert_eq!(hits.len(), 1, "只查正文，标题由前端匹配");
        let h = &hits[0];
        assert_eq!((h.workspace.as_str(), h.project.as_str(), h.id.as_str()), ("工作", "周报", a.id.as_str()));
        // 命中处前后各带一些字，前后截掉的地方有省略号
        assert!(h.snippet.starts_with('…') && h.snippet.ends_with('…'), "{}", h.snippet);
        assert!(h.snippet.contains("下周要和 Alice 对一下支付接口的联调"), "{}", h.snippet);

        // 不区分大小写
        assert_eq!(s.search(None, "alice").unwrap().len(), 1);
        assert_eq!(s.search(None, "ALICE").unwrap().len(), 1);
        // 只查给出的工作区，不存在的跳过
        assert!(s.search(Some(&["生活".into(), "没有".into()]), "支付").unwrap().is_empty());
        let only = s.search(Some(&["生活".into()]), "面包").unwrap();
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].id, b.id);
        // 换行合并成空格；关键字前后空白不算
        assert_eq!(only[0].snippet, "牛奶 面包");
        assert_eq!(s.search(None, "  面包 ").unwrap().len(), 1);
        assert!(s.search(None, "   ").unwrap().is_empty());
    }

    #[test]
    fn search_follows_file_changes() {
        let (_tmp, s) = store("search-cache");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "", "第一版：苹果").unwrap();
        assert_eq!(s.search(None, "苹果").unwrap().len(), 1);
        // 在软件里保存、在外部改过，都按新的正文查
        s.save_todo_content("w", "p", &t.id, "第二版：香蕉", None, true).unwrap();
        assert!(s.search(None, "苹果").unwrap().is_empty());
        assert_eq!(s.search(None, "香蕉").unwrap().len(), 1);
        let dir = s.project_path("w", "p").unwrap();
        fs::write(dir.join(format!("{}.md", t.id)), "外部改的：橘子").unwrap();
        assert_eq!(s.search(None, "橘子").unwrap().len(), 1);
        // 直接放进来的 .md（还没登记过）、GBK 编码的也能查到；删掉的查不到，也不再占着缓存
        fs::write(dir.join("拷进来的.md"), encoding_rs::GBK.encode("会议纪要：西瓜").0).unwrap();
        assert_eq!(s.search(None, "西瓜").unwrap()[0].id, "拷进来的");
        fs::remove_file(dir.join("拷进来的.md")).unwrap();
        assert!(s.search(None, "西瓜").unwrap().is_empty());
        assert!(!s.guard().texts[&dir].contains_key("拷进来的"));
        // 工作区改名后旧目录的缓存丢掉，新名字下照样能查
        s.rename_workspace("w", "w2").unwrap();
        assert!(s.guard().texts.is_empty());
        assert_eq!(s.search(None, "橘子").unwrap()[0].workspace, "w2");
    }

    #[test]
    fn search_skips_unreadable_folders() {
        let (_tmp, s) = store("search-gone");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        s.create_todo("w", "p", "", "能搜到的正文").unwrap();
        // 列出的工作区里有一个不在了（刚在外部删掉）：跳过，其余照常搜
        let hits = s.search(Some(&["w".into(), "不在了".into()]), "正文").unwrap();
        assert_eq!(hits.len(), 1);
        // 项目目录是个文件（读不了目录）：也跳过
        fs::write(s.workspace_path("w").unwrap().join("坏的"), "x").unwrap();
        assert_eq!(s.search(None, "正文").unwrap().len(), 1);
    }

    #[test]
    fn search_reads_many_files_in_parallel() {
        let (_tmp, s) = store("search-many");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        for i in 0..41 {
            fs::write(dir.join(format!("笔记{i:02}.md")), format!("开头\n第 {i} 条的关键字K{i}尾巴")).unwrap();
        }
        let hits = s.search(None, "关键字").unwrap();
        assert_eq!(hits.len(), 41);
        for h in hits {
            let i: u32 = h.id.trim_start_matches("笔记").parse().unwrap();
            assert_eq!(h.snippet, format!("开头 第 {i} 条的关键字K{i}尾巴"));
        }
    }

    #[test]
    fn snippet_cuts_around_the_match() {
        let text = |s: &str| CachedText { stamp: FileStamp { modified: None, len: 0 }, text: s.into(), folded: fold(s) };
        let t = text(&format!("{}关键字{}", "前".repeat(30), "后".repeat(100)));
        let at = t.folded.find("关键字").unwrap();
        let cut = snippet(&t, at, 3);
        assert_eq!(cut, format!("…{}关键字{}…", "前".repeat(SNIPPET_BEFORE), "后".repeat(SNIPPET_AFTER)));
        // 大小写不同的字母：位置按字数对回原文
        let t = text("ÀBC Kelvin \u{212A}elvin");
        assert_eq!(fold("KELVIN"), "kelvin");
        let at = t.folded.find("kelvin").unwrap();
        assert_eq!(snippet(&t, at, 6), "ÀBC Kelvin \u{212A}elvin");
    }

    #[test]
    fn list_done_lists_done_todos_and_where_they_are() {
        let (_tmp, s) = store("done-list");
        s.create_workspace("工作").unwrap();
        s.create_workspace("生活").unwrap();
        s.create_project("工作", "需求").unwrap();
        s.create_sub_project("工作", "需求", "接口").unwrap();
        s.create_project("生活", "杂事").unwrap();
        let a = s.create_todo("工作", "需求", "写文档", "").unwrap();
        let b = s.create_todo("工作", "需求/接口", "", "# 联调支付接口\n细节").unwrap();
        let c = s.create_todo("生活", "杂事", "买菜", "").unwrap();
        let undone = s.create_todo("工作", "需求", "还没做", "").unwrap();
        for (ws, p, id) in [("工作", "需求", &a.id), ("工作", "需求/接口", &b.id), ("生活", "杂事", &c.id)] {
            assert!(s.set_todo_done(ws, p, id, true).unwrap().done_at.is_some());
        }
        let ids = |list: &[DoneTodo]| {
            let mut v: Vec<String> = list.iter().map(|d| format!("{}/{}/{}", d.workspace, d.project, d.todo.title)).collect();
            v.sort();
            v
        };

        // 全部工作区：工作区、项目路径（子项目是「父项目/子项目」）和摘要（没有标题的带正文开头），没完成的不算
        let all = s.list_done(None, None).unwrap();
        assert_eq!(ids(&all), ["工作/需求/写文档", "工作/需求/接口/", "生活/杂事/买菜"]);
        // 没有标题的那条（各项目里的 id 可能相同，按标题找）
        let sub = all.iter().find(|d| d.todo.title.is_empty()).unwrap();
        assert_eq!(sub.todo.id, b.id);
        assert_eq!((sub.project.as_str(), sub.todo.preview.as_str()), ("需求/接口", "联调支付接口 细节"));
        assert!(!all.iter().any(|d| d.todo.id == undone.id && d.project == "需求"));

        // 指定的工作区；不存在的跳过
        let only = s.list_done(Some(&["生活".to_string(), "不存在".to_string()]), None).unwrap();
        assert_eq!(ids(&only), ["生活/杂事/买菜"]);

        // 按完成时间的下限：写文档是 10 天前完成的，买菜是以前的版本留下的、没有完成时间
        let now = now_ms();
        let edit = |ws: &str, p: &str, id: &str, done_at: Option<i64>| {
            let dir = s.project_path(ws, p).unwrap();
            let mut meta = read_meta(&dir).unwrap();
            let i = meta.find(id).unwrap();
            meta.todos[i].done_at = done_at;
            write_meta(&dir, &meta).unwrap();
        };
        let ten_days_ago = now - 10 * 86_400_000;
        edit("工作", "需求", &a.id, Some(ten_days_ago));
        edit("生活", "杂事", &c.id, None);
        assert_eq!(ids(&s.list_done(None, Some(now - 3 * 86_400_000)).unwrap()), ["工作/需求/接口/"]);
        // 正好在下限上的算
        assert_eq!(ids(&s.list_done(None, Some(ten_days_ago)).unwrap()), ["工作/需求/写文档", "工作/需求/接口/"]);
        // 不给下限时，没有完成时间的也列出来
        let c_done = s.list_done(None, None).unwrap().into_iter().find(|d| d.todo.id == c.id && d.workspace == "生活");
        assert!(c_done.is_some_and(|d| d.todo.done && d.todo.done_at.is_none()));

        // 标记为未完成的、删除进回收站的不再列出（回收站也不被当成工作区）
        s.set_todo_done("工作", "需求", &a.id, false).unwrap();
        s.delete_todo("工作", "需求/接口", &b.id).unwrap();
        assert_eq!(ids(&s.list_done(None, None).unwrap()), ["生活/杂事/买菜"]);
    }

    #[test]
    fn list_done_finds_done_todos_in_projects_at_any_depth() {
        let (_tmp, s) = store("done-deep");
        s.create_workspace("工作").unwrap();
        s.create_project("工作", "A").unwrap();
        s.create_sub_project("工作", "A", "B").unwrap();
        s.create_sub_project("工作", "A/B", "C").unwrap();
        s.create_sub_project("工作", "A/B/C", "D").unwrap();
        s.create_project("工作", "另一个").unwrap();
        for (p, title) in [("A", "顶层的"), ("A/B", "第二层的"), ("A/B/C", "第三层的"), ("A/B/C/D", "第四层的")] {
            let t = s.create_todo("工作", p, title, "").unwrap();
            s.set_todo_done("工作", p, &t.id, true).unwrap();
        }
        s.create_todo("工作", "A/B/C", "没完成的", "").unwrap();
        let places = |list: &[DoneTodo]| {
            let mut v: Vec<String> = list.iter().map(|d| format!("{}|{}|{}", d.workspace, d.project, d.todo.title)).collect();
            v.sort();
            v
        };

        // 各级项目里完成了的都列出来，项目路径是从顶层项目起的完整路径；父项目、子项目各自的待办只出现一次
        assert_eq!(
            places(&s.list_done(None, None).unwrap()),
            ["工作|A/B/C/D|第四层的", "工作|A/B/C|第三层的", "工作|A/B|第二层的", "工作|A|顶层的"]
        );

        // 点开头的文件夹不是项目：附件目录、数据目录里恢复数据时的临时文件夹、回收站里的不算
        let cdir = s.project_path("工作", "A/B/C").unwrap();
        let assets = cdir.join(ASSETS_DIR).join("x");
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("藏着的.md"), "附件目录里的").unwrap();
        fs::write(
            assets.join(META_FILE),
            r#"{"todos":[{"id":"藏着的","title":"藏着的","done":true,"createdAt":1,"updatedAt":1,"doneAt":1}]}"#,
        )
        .unwrap();
        let staging = s.root().join(".restoring-1").join("工作").join("临时");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("临时的.md"), "恢复中途的").unwrap();
        fs::write(
            staging.join(META_FILE),
            r#"{"todos":[{"id":"临时的","title":"临时的","done":true,"createdAt":1,"updatedAt":1,"doneAt":1}]}"#,
        )
        .unwrap();
        let listed = places(&s.list_done(None, None).unwrap());
        assert_eq!(listed.len(), 4, "{listed:?}");
        assert!(!listed.iter().any(|x| x.contains("藏着的") || x.contains("临时的")), "{listed:?}");

        // 中间一层改名、整个分支移进别的项目后，下面各级的路径跟着变
        s.rename_project("工作", "A/B", "B2").unwrap();
        s.move_project("工作", "A/B2/C", "工作", Some("另一个"), None).unwrap();
        assert_eq!(
            places(&s.list_done(Some(&["工作".to_string()]), None).unwrap()),
            ["工作|A/B2|第二层的", "工作|A|顶层的", "工作|另一个/C/D|第四层的", "工作|另一个/C|第三层的"]
        );

        // 连同各级子项目删除进回收站的不再列出
        s.delete_project("工作", "另一个/C").unwrap();
        assert_eq!(places(&s.list_done(None, None).unwrap()), ["工作|A/B2|第二层的", "工作|A|顶层的"]);
    }

    #[test]
    fn list_done_reads_previews_of_the_listed_only() {
        let (_tmp, s) = store("done-previews");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        fs::write(dir.join("做完的.md"), "做完的正文").unwrap();
        fs::write(dir.join("没做完的.md"), "没做完的正文").unwrap();
        s.load_workspace("w").unwrap();
        s.set_todo_done("w", "p", "做完的", true).unwrap();

        // 刚启动（缓存是空的）：只读列出的那条的开头
        let s2 = Store::new(s.root().to_path_buf()).unwrap();
        let done = s2.list_done(None, None).unwrap();
        assert_eq!(done.len(), 1);
        assert_eq!((done[0].todo.title.as_str(), done[0].todo.preview.as_str()), ("做完的", "做完的正文"));
        assert!(s2.guard().dirs[&dir].contains_key("做完的"));
        assert!(!s2.guard().dirs[&dir].contains_key("没做完的"));

        // 左侧已经读过、缓存着的开头不因为完成记录而丢掉
        let tree = s2.load_workspace("w").unwrap();
        assert!(tree.projects[0].todos.iter().all(|t| !t.preview.is_empty()));
        s2.list_done(None, None).unwrap();
        assert!(s2.guard().dirs[&dir].contains_key("没做完的"));

        // 正文在外部改了，重新读
        fs::write(dir.join("做完的.md"), "改过的正文，长度也变了").unwrap();
        assert_eq!(s2.list_done(None, None).unwrap()[0].todo.preview, "改过的正文，长度也变了");

        // 在外部删掉的项目（这个工作区没在左侧加载过）不再占着缓存
        s2.create_workspace("没打开过的").unwrap();
        s2.create_project("没打开过的", "旧项目").unwrap();
        let old = s2.project_path("没打开过的", "旧项目").unwrap();
        fs::write(old.join("完成了的.md"), "正文").unwrap();
        s2.list_done(None, None).unwrap();
        s2.set_todo_done("没打开过的", "旧项目", "完成了的", true).unwrap();
        assert_eq!(s2.list_done(None, None).unwrap().len(), 2);
        assert!(s2.guard().dirs.contains_key(&old));
        fs::remove_dir_all(&old).unwrap();
        assert_eq!(s2.list_done(None, None).unwrap().len(), 1);
        assert!(!s2.guard().dirs.contains_key(&old));
        assert!(s2.guard().dirs.contains_key(&dir));
    }

    #[test]
    fn quick_note_is_split_into_title_and_body() {
        assert_eq!(split_quick_note("买牛奶"), ("买牛奶".into(), "".into()));
        assert_eq!(
            split_quick_note("\n\n  周会  \r\n\r\n- 讨论排期\n  - 细节\n\n"),
            ("周会".into(), "- 讨论排期\n  - 细节".into())
        );
        assert_eq!(split_quick_note("  \n \n"), ("".into(), "".into()));
        let long = "字".repeat(MAX_TITLE_CHARS + 1);
        assert_eq!(split_quick_note(&format!("{long}\n第二行")), ("".into(), format!("{long}\n第二行")));
    }

    /// docs/requirements.md「快速记录」：外部（资源管理器里）建的工作区、项目，名字不合新建时的规则（超过 64 个字、
    /// 以空格开头）也照原样存进去，不按规整后的名字另建一个、也不报名字不合规；不在的那几级才按新建的规则建
    #[test]
    fn quick_capture_into_existing_projects_keeps_their_names() {
        let (_tmp, s) = store("quick-existing");
        let long = "长".repeat(70);
        fs::create_dir_all(s.root().join("收件箱").join(&long)).unwrap();
        fs::create_dir_all(s.root().join(" 外部").join(" 灵感")).unwrap();
        assert_eq!(s.resolve_place("收件箱", &long).unwrap(), ("收件箱".to_string(), long.clone()));
        let t = s.quick_capture("收件箱", &long, "记一下\n内容").unwrap();
        assert_eq!(s.read_todo("收件箱", &long, &t.id).unwrap().content, "内容");
        assert_eq!(s.resolve_place(" 外部", " 灵感").unwrap(), (" 外部".to_string(), " 灵感".to_string()));
        let t = s.quick_capture(" 外部", " 灵感", "以空格开头的").unwrap();
        assert!(s.read_todo(" 外部", " 灵感", &t.id).is_ok());
        assert!(!s.root().join("外部").exists() && !s.root().join(" 外部").join("灵感").exists());
        // 离开待办时存不上、另存到快速记录存到的项目也是
        let t = s.create_todo_creating_project(" 外部", " 灵感", "另存的", "x", None).unwrap();
        assert!(s.read_todo(" 外部", " 灵感", &t.id).is_ok());
        // 已有的工作区、项目下面新建：已有的几级照原样，新建的按新建的规则（去掉首尾空白，名字不合规的不建）
        assert_eq!(s.resolve_place(" 外部", " 新的 / 子 ").unwrap(), (" 外部".to_string(), "新的/子".to_string()));
        let t = s.quick_capture(" 外部", " 新的 / 子 ", "x").unwrap();
        assert!(s.read_todo(" 外部", "新的/子", &t.id).is_ok());
        let t = s.quick_capture("收件箱", &format!("{long}/子项目"), "x").unwrap();
        assert!(s.read_todo("收件箱", &format!("{long}/子项目"), &t.id).is_ok());
        assert!(s.quick_capture(" 外部", &"新".repeat(65), "x").unwrap_err().contains("64"));
        assert!(s.quick_capture("没有的工作区", &long, "x").unwrap_err().contains("64"));
        assert!(!s.root().join("没有的工作区").exists());
        // 名字只差首尾的空白、不是同一个的不算已有的
        assert_eq!(s.resolve_place("收件箱 ", " 灵感").unwrap(), ("收件箱".to_string(), "灵感".to_string()));
        // 点开头的文件夹不是工作区、项目
        fs::create_dir_all(s.root().join(".recycle").join("x")).unwrap();
        assert!(s.resolve_place(".recycle", "x").is_err());
    }

    #[test]
    fn quick_capture_creates_missing_project() {
        let (_tmp, s) = store("quick");
        s.create_workspace("工作").unwrap();
        // 工作区、项目都不在：先建
        let t = s.quick_capture("收件箱", "快速记录", "回电话给张三\n号码在名片上").unwrap();
        assert_eq!(t.title, "回电话给张三");
        assert_eq!(s.read_todo("收件箱", "快速记录", &t.id).unwrap().content, "号码在名片上");
        // 已经在：直接加进去
        let t2 = s.quick_capture("收件箱", "快速记录", "第二条").unwrap();
        assert_eq!(s.load_workspace("收件箱").unwrap().projects[0].todos.len(), 2);
        assert_ne!(t.id, t2.id);
        // 空的不建
        assert!(s.quick_capture("收件箱", "快速记录", " \n ").is_err());
        // 不合法的项目名（「a/b」是子项目，可以）
        assert!(s.quick_capture("收件箱", "a\\b", "内容").is_err());

        let mut list = s.list_projects().unwrap();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<(&str, Vec<String>)> = list.iter().map(|w| (w.name.as_str(), w.projects.clone())).collect();
        assert_eq!(names, [("工作", vec![]), ("收件箱", vec!["快速记录".to_string()])]);
    }

    /// 恢复待办数据用的临时文件夹（数据目录里的 .restoring-test），new 里是「备份里的内容」：一个工作区、一条待办，加上界面状态
    fn staged_backup(s: &Store) -> PathBuf {
        let staging = s.root().join(".restoring-test");
        let staged = staging.join(STAGED_NEW);
        fs::create_dir_all(staged.join("备份的工作区").join("项目")).unwrap();
        fs::write(staged.join("备份的工作区").join("项目").join("备份的待办.md"), "备份里的正文").unwrap();
        fs::write(staged.join(UI_STATE_FILE), r#"{"from":"backup"}"#).unwrap();
        staging
    }

    #[test]
    fn replace_data_swaps_workspaces_and_state_only() {
        let (tmp, s) = store("replace");
        s.create_workspace("现在的").unwrap();
        s.create_project("现在的", "p").unwrap();
        let t = s.create_todo("现在的", "p", "要删的", "x").unwrap();
        s.delete_todo("现在的", "p", &t.id).unwrap();
        s.create_todo("现在的", "p", "留着的", "现在的正文").unwrap();
        s.write_ui_state(r#"{"from":"now"}"#).unwrap();
        fs::write(s.root().join(".settings.json"), "{}").unwrap();
        // 读一遍，缓存里有现在的
        assert_eq!(s.load_workspace("现在的").unwrap().projects[0].todos.len(), 1);
        let staging = staged_backup(&s);

        let mut seen = None;
        s.replace_data(&staging, &tmp.0.join("恢复前.zip"), || {
            // 替换之前，现在的数据还在原处（这时把它备份一份），还没写记录
            seen = Some((s.root().join("现在的").is_dir(), staging.join(SWAP_JOURNAL).exists()));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, Some((true, false)));
        // 换走、换进来的工作区是软件自己改的名，监听时不当成外部改动
        let now = Instant::now();
        for ws in ["现在的", "备份的工作区"] {
            let path = s.root().join(ws);
            assert!(own_writes().is_own(&path, PathState::of(&path), now), "{ws}");
        }
        let names: Vec<String> = s.list_workspaces().unwrap().into_iter().map(|w| w.name).collect();
        assert_eq!(names, ["备份的工作区"]);
        let tree = s.load_workspace("备份的工作区").unwrap();
        assert_eq!(tree.projects[0].todos[0].preview, "备份里的正文");
        assert_eq!(s.read_ui_state().unwrap().as_deref(), Some(r#"{"from":"backup"}"#));
        // 回收站、设置文件不动；放原来数据的 old 和记录删掉了
        assert_eq!(s.list_recycle().unwrap().len(), 1);
        assert!(s.root().join(".settings.json").is_file());
        assert!(!staging.join(STAGED_OLD).exists() && !staging.join(SWAP_JOURNAL).exists());
        assert_eq!(count_data(s.root()).unwrap(), (1, 1));
    }

    #[test]
    fn replace_data_without_state_removes_current_state() {
        let (tmp, s) = store("replace-nostate");
        s.create_workspace("现在的").unwrap();
        s.write_ui_state("{}").unwrap();
        let staging = staged_backup(&s);
        fs::remove_file(staging.join(STAGED_NEW).join(UI_STATE_FILE)).unwrap();
        s.replace_data(&staging, &tmp.0.join("恢复前.zip"), || Ok(())).unwrap();
        assert_eq!(s.read_ui_state().unwrap(), None);
    }

    #[test]
    fn replace_data_keeps_everything_when_it_fails() {
        let (tmp, s) = store("replace-fail");
        s.create_workspace("现在的").unwrap();
        s.create_project("现在的", "p").unwrap();
        s.create_todo("现在的", "p", "t", "现在的正文").unwrap();
        s.write_ui_state(r#"{"from":"now"}"#).unwrap();
        let staging = staged_backup(&s);
        let (staged, old) = (staging.join(STAGED_NEW), staging.join(STAGED_OLD));
        let before = tmp.0.join("恢复前.zip");

        // 先备份现在的数据失败：什么都不动
        let err = s.replace_data(&staging, &before, || Err::<(), _>("磁盘满了".to_string())).unwrap_err();
        assert_eq!(err, "磁盘满了");
        assert!(s.root().join("现在的").is_dir() && staged.join("备份的工作区").is_dir());

        // 换到一半移不过去（数据目录里有个同名的文件挡着）：换回原来的，记录也删掉
        fs::create_dir_all(staged.join("挡着的")).unwrap();
        fs::write(s.root().join("挡着的"), "不是文件夹").unwrap();
        let err = s.replace_data(&staging, &before, || Ok(())).unwrap_err();
        assert!(err.contains("「挡着的」") && err.contains("现在的数据没有改动"), "{err}");
        let names: Vec<String> = s.list_workspaces().unwrap().into_iter().map(|w| w.name).collect();
        assert_eq!(names, ["现在的"]);
        assert_eq!(s.read_ui_state().unwrap().as_deref(), Some(r#"{"from":"now"}"#));
        assert!(staged.join("备份的工作区").join("项目").join("备份的待办.md").is_file());
        assert!(fs::read_dir(&old).map_or(true, |mut d| d.next().is_none()));
        assert!(!staging.join(SWAP_JOURNAL).exists());
        assert_eq!(fs::read_to_string(s.root().join("挡着的")).unwrap(), "不是文件夹");
    }

    /// Windows 上工作区里有文件正被别的程序独占打开时，这个工作区移不走：换回原来的，什么都不丢
    #[cfg(windows)]
    #[test]
    fn replace_data_when_a_file_is_in_use() {
        use std::os::windows::fs::OpenOptionsExt;
        let (tmp, s) = store("replace-locked");
        for ws in ["甲", "乙"] {
            s.create_workspace(ws).unwrap();
            s.create_project(ws, "p").unwrap();
            s.create_todo(ws, "p", "t", "现在的正文").unwrap();
        }
        let staging = staged_backup(&s);
        let busy = s.project_path("乙", "p").unwrap().join(META_FILE);
        let lock = OpenOptions::new().read(true).share_mode(0).open(&busy).unwrap();
        let err = s.replace_data(&staging, &tmp.0.join("恢复前.zip"), || Ok(())).unwrap_err();
        drop(lock);
        assert!(err.contains("正被其他程序占用") && err.contains("现在的数据没有改动"), "{err}");
        let mut names: Vec<String> = s.list_workspaces().unwrap().into_iter().map(|w| w.name).collect();
        names.sort();
        assert_eq!(names, ["乙", "甲"]);
        assert_eq!(s.load_workspace("甲").unwrap().projects[0].todos.len(), 1);
        assert!(!staging.join(SWAP_JOURNAL).exists());
    }

    /// 目录里的全部（多深都算）：相对路径 → 文件的内容（文件夹是 None）；数据目录第一级的恢复用的临时文件夹不算
    fn tree(dir: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![(dir.to_path_buf(), String::new())];
        while let Some((d, rel)) = stack.pop() {
            for e in fs::read_dir(&d).unwrap().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if rel.is_empty() && name.starts_with(".restoring-") {
                    continue;
                }
                let path = format!("{rel}{name}");
                if e.file_type().unwrap().is_dir() {
                    out.insert(format!("{path}/"), None);
                    stack.push((e.path(), format!("{path}/")));
                } else {
                    out.insert(path, Some(fs::read(e.path()).unwrap()));
                }
            }
        }
        out
    }

    /// 恢复时换数据的测试场景：数据目录里现在有和备份同名的「工作」、只差大小写的「Work」、只有现在才有的工作区、.state.json，
    /// 还有回收站、设置文件和别的文件（不换）；临时文件夹的 new 里是备份的同名的「工作」（内容不同）、「work」、只有备份里才有的、
    /// .state.json。返回临时文件夹
    fn swap_fixture(s: &Store) -> PathBuf {
        s.create_workspace("工作").unwrap();
        s.create_project("工作", "需求").unwrap();
        s.create_todo("工作", "需求", "现在的", "现在的正文").unwrap();
        s.create_workspace("Work").unwrap();
        s.create_workspace("只在现在的").unwrap();
        s.create_project("只在现在的", "项目").unwrap();
        let t = s.create_todo("只在现在的", "项目", "删掉的", "回收站里的").unwrap();
        s.delete_todo("只在现在的", "项目", &t.id).unwrap();
        s.write_ui_state(r#"{"from":"now"}"#).unwrap();
        fs::write(s.root().join(".settings.json"), "{}").unwrap();
        fs::write(s.root().join("说明.txt"), "别的文件").unwrap();
        let staging = s.root().join(".restoring-20261009-153012");
        let new = staging.join(STAGED_NEW);
        for (ws, body) in [("工作", "备份里的工作"), ("work", "备份里的 work"), ("备份里才有的", "备份里的")] {
            fs::create_dir_all(new.join(ws).join("项目")).unwrap();
            fs::write(new.join(ws).join("项目").join("t.md"), body).unwrap();
        }
        fs::write(new.join(UI_STATE_FILE), r#"{"from":"backup"}"#).unwrap();
        fs::create_dir_all(staging.join(STAGED_OLD)).unwrap();
        staging
    }

    /// 照 replace_data 先写下记录、再按同样的顺序做前 k 步改名，模拟换到这里时程序退出了
    fn swap_until(s: &Store, staging: &Path, k: usize) -> SwapJournal {
        let journal = SwapJournal {
            version: SWAP_JOURNAL_VERSION,
            phase: SwapPhase::Swapping,
            current: data_items(s.root()).unwrap(),
            incoming: data_items(&staging.join(STAGED_NEW)).unwrap(),
            before: "恢复前.zip".into(),
        };
        write_journal(&staging.join(SWAP_JOURNAL), &journal).unwrap();
        for (_, from, to) in swap_moves(s.root(), staging, &journal).into_iter().take(k) {
            fs::rename(from, to).unwrap();
        }
        journal
    }

    /// 数据目录在恢复前、全部换完后应该是的样子
    fn swap_expected(s: &Store, staging: &Path) -> (BTreeMap<String, Option<Vec<u8>>>, BTreeMap<String, Option<Vec<u8>>>) {
        let before = tree(s.root());
        let mut after: BTreeMap<_, _> = before
            .iter()
            .filter(|(k, _)| {
                // 不换的：数据目录里点开头的（回收站、设置文件）和直接放着的文件，.state.json 除外
                let top = k.split('/').next().unwrap();
                top != UI_STATE_FILE && (top.starts_with('.') || !k.contains('/'))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        after.extend(tree(&staging.join(STAGED_NEW)));
        (before, after)
    }

    /// docs/requirements.md「恢复数据」：替换中途程序退出（崩溃、断电、被结束）时，下次启动时凭记录换回恢复前的数据：
    /// 在每一步改名之后退出都试一遍，数据目录和恢复前一模一样（和备份同名的工作区、只差大小写的也分得清），临时文件夹删掉；
    /// 全部换完了才退出的（还没来得及记下换完了）收尾，数据目录是备份里的
    #[test]
    fn crash_at_every_step_of_the_swap_is_recovered() {
        let (_tmp, s) = store("crash-steps");
        let total = {
            let staging = swap_fixture(&s);
            let journal = swap_until(&s, &staging, 0);
            let total = journal.current.len() + journal.incoming.len();
            assert_eq!(total, 8, "{journal:?}");
            total
        };
        for k in 0..=total {
            let (_tmp, s) = store(&format!("crash-step-{k}"));
            let staging = swap_fixture(&s);
            let (before, after) = swap_expected(&s, &staging);
            let journal = swap_until(&s, &staging, k);
            let result = s.recover_restore(&staging, |p, _| p == Path::new("恢复前.zip"));
            if k < total {
                assert_eq!(result, SwapRecovery::RolledBack { before: "恢复前.zip".into(), used: None }, "第 {k} 步");
                assert_eq!(tree(s.root()), before, "第 {k} 步之后退出：换回恢复前的数据");
                // 移回 new 的记成软件自己写的（数据目录里不在了），监听时不当成外部改动。OwnWrites 同 Windows 不分大小写，
                // 和现在的只差大小写的（work 和 Work）在 Linux 上记成了同一个，不看
                let moved_in = &journal.incoming[..k.saturating_sub(journal.current.len())];
                for name in moved_in.iter().filter(|n| !journal.current.iter().any(|c| c.to_lowercase() == n.to_lowercase())) {
                    let path = s.root().join(name);
                    assert!(own_writes().is_own(&path, PathState::Absent, Instant::now()), "第 {k} 步：{name}");
                }
            } else {
                assert_eq!(result, SwapRecovery::Finished { before: "恢复前.zip".into() });
                assert_eq!(tree(s.root()), after, "全部换完了：是备份里的");
            }
            assert!(!staging.exists(), "第 {k} 步：临时文件夹删掉了");
        }
    }

    /// 替换到第 f 步失败、换回原来的数据换到第 r 步时程序退出了：下次启动接着换回，数据目录和恢复前一样
    #[test]
    fn crash_while_rolling_back_is_recovered() {
        for f in 1..8 {
            for r in 0..=f {
                let (_tmp, s) = store(&format!("crash-back-{f}-{r}"));
                let staging = swap_fixture(&s);
                let (before, _) = swap_expected(&s, &staging);
                let journal = swap_until(&s, &staging, f);
                let moves = rollback_moves(s.root(), &staging, &journal).unwrap();
                for (_, from, to) in moves.into_iter().take(r) {
                    fs::rename(from, to).unwrap();
                }
                assert_eq!(s.recover_restore(&staging, |_, _| true), SwapRecovery::RolledBack { before: "恢复前.zip".into(), used: None });
                assert_eq!(tree(s.root()), before, "第 {f} 步失败、换回到第 {r} 步时退出");
                assert!(!staging.exists());
            }
        }
    }

    /// 已经记下换完了、删 old 删到一半时退出：接着删，数据目录是备份里的
    #[test]
    fn crash_while_removing_old_is_finished() {
        let (_tmp, s) = store("crash-done");
        let staging = swap_fixture(&s);
        let (_, after) = swap_expected(&s, &staging);
        let mut journal = swap_until(&s, &staging, 8);
        journal.phase = SwapPhase::Done;
        write_journal(&staging.join(SWAP_JOURNAL), &journal).unwrap();
        fs::remove_dir_all(staging.join(STAGED_OLD).join("工作")).unwrap();
        assert_eq!(s.recover_restore(&staging, |_, _| true), SwapRecovery::Finished { before: "恢复前.zip".into() });
        assert_eq!(tree(s.root()), after);
        assert!(!staging.exists());
    }

    /// 还没开始换（没有记录）：解压、下载到一半的删掉，数据不动；old 里有东西的（以前的版本换到一半留下的）什么都不删
    #[test]
    fn leftovers_without_a_journal() {
        let (_tmp, s) = store("no-journal");
        let staging = swap_fixture(&s);
        fs::write(staging.join("download.zip"), "下载到一半").unwrap();
        fs::write(staging.join(format!(".{SWAP_JOURNAL}.tmp")), "{").unwrap();
        let before = tree(s.root());
        assert_eq!(s.recover_restore(&staging, |_, _| true), SwapRecovery::Discarded);
        assert_eq!(tree(s.root()), before);
        assert!(!staging.exists());

        let staging = swap_fixture_again(&s);
        fs::rename(s.root().join("工作"), staging.join(STAGED_OLD).join("工作")).unwrap();
        let left = tree(&staging);
        let result = s.recover_restore(&staging, |_, _| true);
        assert!(matches!(&result, SwapRecovery::Kept { reason, before: None, retry: false, .. } if reason.contains("没有记录")), "{result:?}");
        assert_eq!(tree(&staging), left, "什么都没删");
        assert!(!s.root().join("工作").exists());
    }

    /// 已经有数据时再建一份临时文件夹（同 swap_fixture 的 new 和空的 old）
    fn swap_fixture_again(s: &Store) -> PathBuf {
        let staging = s.root().join(".restoring-20261009-160000");
        fs::create_dir_all(staging.join(STAGED_NEW).join("备份里才有的")).unwrap();
        fs::create_dir_all(staging.join(STAGED_OLD)).unwrap();
        staging
    }

    /// 说不清换到了哪里、记录读不懂或不对、换完了但恢复前的数据备份不在了：什么都不动，原样留着，说明原因
    #[test]
    fn unclear_leftovers_are_kept() {
        let kept = |r: &SwapRecovery, what: &str| matches!(r, SwapRecovery::Kept { reason, .. } if reason.contains(what));
        // 一项哪里都没有了（外部删掉了）
        let (_tmp, s) = store("unclear-gone");
        let staging = swap_fixture(&s);
        swap_until(&s, &staging, 2);
        let gone = fs::read_dir(staging.join(STAGED_OLD)).unwrap().flatten().next().unwrap().path();
        if gone.is_dir() { fs::remove_dir_all(&gone) } else { fs::remove_file(&gone) }.unwrap();
        // 除了记下交还给了用户（标记文件），什么都不动
        let others = |dir: &Path| tree(dir).into_iter().filter(|(k, _)| k != EXPOSED_MARK).collect::<BTreeMap<_, _>>();
        let (root, left) = (tree(s.root()), others(&staging));
        let r = s.recover_restore(&staging, |_, _| true);
        assert!(kept(&r, "说不清"), "{r:?}");
        assert!(matches!(&r, SwapRecovery::Kept { before: Some(b), .. } if b == "恢复前.zip"));
        assert_eq!((tree(s.root()), others(&staging)), (root, left), "什么都没动");
        assert!(staging.join(EXPOSED_MARK).is_file());

        // 同名的工作区两边都有（old 和 new 里都有、数据目录里也有）
        let (_tmp, s) = store("unclear-both");
        let staging = swap_fixture(&s);
        swap_until(&s, &staging, 0);
        fs::create_dir_all(staging.join(STAGED_OLD).join("工作")).unwrap();
        assert!(kept(&s.recover_restore(&staging, |_, _| true), "说不清"));
        assert!(staging.join(STAGED_NEW).join("工作").is_dir() && s.root().join("工作").is_dir());

        // 记录读不懂、名字不对（会指到外面去）、版本不认得
        for (i, (bad, what)) in [
            ("{坏了".to_string(), "读不懂"),
            (r#"{"version":1,"phase":"swapping","current":["../外面"],"incoming":[],"before":""}"#.to_string(), "不对"),
            (r#"{"version":1,"phase":"swapping","current":["工作","工作"],"incoming":[],"before":""}"#.to_string(), "不对"),
            (r#"{"version":9,"phase":"swapping","current":[],"incoming":[],"before":""}"#.to_string(), "版本"),
        ]
        .into_iter()
        .enumerate()
        {
            let (_tmp, s) = store(&format!("unclear-journal-{i}"));
            let staging = swap_fixture(&s);
            fs::write(staging.join(SWAP_JOURNAL), bad).unwrap();
            let left = tree(&staging);
            let r = s.recover_restore(&staging, |_, _| true);
            assert!(kept(&r, what), "{what}");
            assert!(matches!(r, SwapRecovery::Kept { retry: false, .. }), "记录本身不对，再试也一样：{r:?}");
            // 除了记下交还给了用户（哪天记录读得出来了，换回时不把 new 当成副本删掉），什么都不动
            assert_eq!(others(&staging), left.into_iter().filter(|(k, _)| k != EXPOSED_MARK).collect::<BTreeMap<_, _>>());
            assert!(staging.join(EXPOSED_MARK).is_file(), "{what}");
        }

        // 全部换完了，但恢复前的数据备份找不到（备份目录在拔掉的 U 盘上）：换下来的原来的数据留着
        let (_tmp, s) = store("unclear-backup");
        let staging = swap_fixture(&s);
        let (_, after) = swap_expected(&s, &staging);
        swap_until(&s, &staging, 8);
        let old = tree(&staging.join(STAGED_OLD));
        let r = s.recover_restore(&staging, |_, _| false);
        assert!(kept(&r, "恢复前的数据备份"), "{r:?}");
        assert_eq!(tree(&staging.join(STAGED_OLD)), old, "原来的数据还在 old 里");
        assert_eq!(tree(s.root()), after);
        // 备份找回来了（插上了 U 盘）：下次启动收尾
        assert_eq!(s.recover_restore(&staging, |_, _| true), SwapRecovery::Finished { before: "恢复前.zip".into() });
        assert!(!staging.exists());
    }

    /// 换回原来的数据时有一项移不动（被别的程序占用；这里把它设成只读，Linux 上移不了别的文件夹里去）：停下、什么都不删，
    /// 记录留着、记下交还给了用户；下次启动时（不再占用）接着换回，数据目录和恢复前一样。没换回来的这段时间里用户接着用：
    /// 界面又写了 .state.json（让给原来的那份），在已经换回来的工作区里记的还在
    #[cfg(unix)]
    #[test]
    fn blocked_rollback_is_retried_on_the_next_start() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, s) = store("blocked");
        let staging = swap_fixture(&s);
        let (mut before, _) = swap_expected(&s, &staging);
        let journal = swap_until(&s, &staging, 6);
        // 原来的工作区里排在最后的那个移不动（它前面的先移回去了，.state.json 在它后面、还在 old 里）
        let blocked = staging.join(STAGED_OLD).join(&journal.current[journal.current.len() - 2]);
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o555)).unwrap();
        let r = s.recover_restore(&staging, |_, _| true);
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(&r, SwapRecovery::Kept { reason, .. } if reason.contains("移不动")), "{r:?}");
        assert!(blocked.is_dir() && staging.join(STAGED_OLD).join(UI_STATE_FILE).is_file());
        assert!(staging.join(SWAP_JOURNAL).is_file() && staging.join(EXPOSED_MARK).is_file(), "记录留着，记下交还给了用户");
        // 这段时间里用户接着用：界面写了 .state.json，在已经换回来的工作区里记了一条
        s.write_ui_state(r#"{"from":"later"}"#).unwrap();
        let back = &journal.current[0];
        fs::write(s.root().join(back).join("后来记的.md"), "交还之后记的").unwrap();
        before.insert(format!("{back}/后来记的.md"), Some("交还之后记的".as_bytes().to_vec()));
        // 交还给过用户的：new 里的分不清哪些在用户手里待过，整个留在 new-换回前用过 里
        let used = staging.join(STAGED_USED);
        assert_eq!(
            s.recover_restore(&staging, |_, _| true),
            SwapRecovery::RolledBack { before: "恢复前.zip".into(), used: Some(used.to_string_lossy().into_owned()) }
        );
        assert_eq!(tree(s.root()), before, "换回了原来的数据（.state.json 是原来的），交还之后记的还在");
        assert!(tree(&staging).keys().all(|k| k.starts_with(STAGED_USED)), "别的都收拾掉了");
    }

    /// 交还给过用户的（替换失败没能全部换回、启动时没能处理）：换回时 new 里换进来过的可能在数据目录里待过、改过，
    /// 改名成 new-换回前用过 留着不删；改不了名时什么都不删，下次再来
    #[test]
    fn exposed_rollback_keeps_used_backup_content() {
        let (_tmp, s) = store("exposed");
        let staging = swap_fixture(&s);
        let (before, _) = swap_expected(&s, &staging);
        swap_until(&s, &staging, 6);
        mark_exposed(&staging);
        // new-换回前用过 被占着（这里放一个同名、不空的文件夹，哪个系统上都改不过去）：换回了，但 new 改不了名，什么都不删
        fs::create_dir_all(staging.join(STAGED_USED).join("挡着")).unwrap();
        let r = s.recover_restore(&staging, |_, _| true);
        assert!(matches!(&r, SwapRecovery::Kept { reason, .. } if reason.contains("改名留着")), "{r:?}");
        assert_eq!(tree(s.root()), before, "已经换回来了");
        let new = tree(&staging.join(STAGED_NEW));
        assert!(new.contains_key("工作/") && new.contains_key("work/") && new.contains_key(UI_STATE_FILE), "{new:?}");
        assert!(staging.join(SWAP_JOURNAL).is_file());
        // 放开后再启动：new 改名留着，别的收拾掉
        fs::remove_dir_all(staging.join(STAGED_USED)).unwrap();
        let used = staging.join(STAGED_USED);
        assert_eq!(
            s.recover_restore(&staging, |_, _| true),
            SwapRecovery::RolledBack { before: "恢复前.zip".into(), used: Some(used.to_string_lossy().into_owned()) }
        );
        assert_eq!(tree(s.root()), before);
        assert_eq!(tree(&used), new, "换进来过的备份内容都留着");
        assert!(tree(&staging).keys().all(|k| k.starts_with(STAGED_USED)), "别的都收拾掉了");
        // 再启动：没有记录了，留着的不删、也不再提示
        assert_eq!(s.recover_restore(&staging, |_, _| true), SwapRecovery::Discarded);
        assert_eq!(tree(&used), new);
    }

    /// 收尾时退出的几个时刻，下次启动接着收尾，不会因为找不到已经删掉的东西就一直留着
    #[test]
    fn crash_while_cleaning_up_is_finished() {
        // 已经记下换完了、old 已经删完，还没删掉记录
        let (_tmp, s) = store("cleanup-done");
        let staging = swap_fixture(&s);
        let (_, after) = swap_expected(&s, &staging);
        let mut journal = swap_until(&s, &staging, 8);
        journal.phase = SwapPhase::Done;
        write_journal(&staging.join(SWAP_JOURNAL), &journal).unwrap();
        fs::remove_dir_all(staging.join(STAGED_OLD)).unwrap();
        assert_eq!(s.recover_restore(&staging, |_, _| false), SwapRecovery::Finished { before: "恢复前.zip".into() });
        assert_eq!(tree(s.root()), after);
        assert!(!staging.exists());

        // 换回之后收拾时（先删记录）退出：new 删了一半
        let (_tmp, s) = store("cleanup-back");
        let staging = swap_fixture(&s);
        let (before, _) = swap_expected(&s, &staging);
        let journal = swap_until(&s, &staging, 6);
        roll_back(s.root(), &staging, &journal).unwrap();
        fs::remove_file(staging.join(SWAP_JOURNAL)).unwrap();
        fs::remove_dir_all(staging.join(STAGED_NEW).join("工作")).unwrap();
        assert_eq!(s.recover_restore(&staging, |_, _| true), SwapRecovery::Discarded);
        assert_eq!(tree(s.root()), before);
        assert!(!staging.exists());

        // 交还给过用户的：new 已经改名成 new-换回前用过、还没删掉记录
        let (_tmp, s) = store("cleanup-used");
        let staging = swap_fixture(&s);
        let (before, _) = swap_expected(&s, &staging);
        let journal = swap_until(&s, &staging, 6);
        mark_exposed(&staging);
        roll_back(s.root(), &staging, &journal).unwrap();
        let used = staging.join(STAGED_USED);
        fs::rename(staging.join(STAGED_NEW), &used).unwrap();
        let kept = tree(&used);
        assert_eq!(
            s.recover_restore(&staging, |_, _| true),
            SwapRecovery::RolledBack { before: "恢复前.zip".into(), used: Some(used.to_string_lossy().into_owned()) }
        );
        assert_eq!(tree(s.root()), before);
        assert_eq!(tree(&used), kept);
        assert!(!staging.join(SWAP_JOURNAL).exists() && !staging.join(EXPOSED_MARK).exists());
    }

    /// 自动备份看的「数据目录变了几次」：软件里新建、保存、改名、删除都算；界面状态、设置文件、回收站里的、恢复用的临时文件夹
    /// 不在备份里，不算；别的数据目录里的变化不算
    #[test]
    fn data_changes_are_counted_per_data_dir() {
        let (_tmp, s) = store("changes");
        let (_other_tmp, other) = store("changes-other");
        let count = || change_count(s.root());
        let start = count();
        s.create_workspace("工作").unwrap();
        s.create_project("工作", "需求").unwrap();
        let t = s.create_todo("工作", "需求", "t", "正文").unwrap();
        let after_create = count();
        assert!(after_create > start);
        s.save_todo_content("工作", "需求", &t.id, "改过的", None, true).unwrap();
        let after_save = count();
        assert!(after_save > after_create);
        s.delete_todo("工作", "需求", &t.id).unwrap();
        let after_delete = count();
        assert!(after_delete > after_save);
        // 不在备份里的
        s.write_ui_state("{}").unwrap();
        note_change(&s.root().join(".settings.json"));
        note_change(&s.root().join(RECYCLE_DIR).join("x").join(ENTRY_FILE));
        note_change(&s.root().join(".restoring-1").join("new").join("工作"));
        other.create_workspace("别处").unwrap();
        assert_eq!(count(), after_delete);
        // 外部改的（监听报来的）、数据目录本身（监听出错）
        note_change(&s.root().join("工作").join("需求").join("外部.md"));
        assert_eq!(count(), after_delete + 1);
        note_change(s.root());
        assert_eq!(count(), after_delete + 2);
    }

    #[test]
    fn counts_workspaces_and_todos_like_the_home_page() {
        let (_tmp, s) = store("count");
        assert_eq!(count_data(s.root()).unwrap(), (0, 0));
        s.create_workspace("w").unwrap();
        s.create_workspace("空的").unwrap();
        s.create_project("w", "p").unwrap();
        s.create_sub_project("w", "p", "sub").unwrap();
        s.create_sub_project("w", "p/sub", "深").unwrap();
        s.create_sub_project("w", "p/sub/深", "更深").unwrap();
        s.create_todo("w", "p", "a", "").unwrap();
        s.create_todo("w", "p/sub", "b", "").unwrap();
        // 子项目层数不限，哪一级里的待办都算
        s.create_todo("w", "p/sub/深/更深", "d", "").unwrap();
        // 不算：回收站、点开头的文件夹、临时文件、叫 d.md 的文件夹（是更深一级的子项目，不是待办）
        let t = s.create_todo("w", "p", "c", "").unwrap();
        s.delete_todo("w", "p", &t.id).unwrap();
        let pdir = s.project_path("w", "p").unwrap();
        fs::create_dir_all(pdir.join(".assets")).unwrap();
        fs::write(pdir.join(".assets").join("x.md"), "").unwrap();
        fs::write(pdir.join(".x.md.tmp"), "").unwrap();
        fs::create_dir_all(pdir.join("sub").join("深").join("d.md")).unwrap();
        assert_eq!(count_data(s.root()).unwrap(), (2, 3));
    }

    #[test]
    fn preview_strips_markers() {
        assert_eq!(make_preview("## 计划\n\n1. 写代码\n- [x] 测试\n> 引用"), "计划 写代码 测试 引用");
        assert_eq!(make_preview(&"字".repeat(500)).chars().count(), PREVIEW_CHARS);
        assert!(is_generated_id("20260926-153012"));
        assert!(is_generated_id("20260926-153012-2"));
        assert!(!is_generated_id("20260926-153012-"));
        assert!(!is_generated_id("notes"));
    }

    // ----- 图片（附件目录） -----

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n fake png";

    /// 工作区 w、项目 p（和 q）、p 里一条待办，返回它的 id
    fn with_todo(s: &Store, content: &str) -> String {
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        s.create_project("w", "q").unwrap();
        s.create_todo("w", "p", "有图的", content).unwrap().id
    }

    /// 在数据目录以外放一个文件（拖进来的图片），返回路径
    fn outside(tmp: &TempRoot, name: &str, data: &[u8]) -> PathBuf {
        let dir = tmp.0.join("桌面");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(name), data).unwrap();
        dir.join(name)
    }

    #[test]
    fn pasted_images_are_saved_in_the_todos_assets_folder() {
        let (_tmp, s) = store("img-paste");
        let id = with_todo(&s, "");
        let a = s.save_image("w", "p", &id, "PNG", PNG).unwrap();
        // 相对于 .md 的地址，名字是「图片-年月日-时分秒」，扩展名按格式（小写）
        let prefix = format!(".assets/{id}/图片-");
        assert!(a.link.starts_with(&prefix) && a.link.ends_with(".png"), "{}", a.link);
        assert_eq!((a.size, a.link.rsplit('/').next().unwrap()), (PNG.len() as u64, a.name.as_str()));
        let dir = s.project_path("w", "p").unwrap();
        assert_eq!(fs::read(dir.join(&a.link)).unwrap(), PNG);
        // 同一秒里再粘贴一张：不覆盖，名字后面加序号
        let b = s.save_image("w", "p", &id, "png", b"second").unwrap();
        assert_ne!(a.name, b.name);
        assert_eq!(fs::read(dir.join(&a.link)).unwrap(), PNG);
        assert_eq!(fs::read(dir.join(&b.link)).unwrap(), b"second");
        let names = |stem: &str, ext: &str, room: usize| fitting_names(stem, ext, room).map(|(n, _)| n).take(20).collect::<Vec<_>>();
        assert_eq!(names("图片-1", "png", 100)[..3], ["图片-1.png", "图片-1-2.png", "图片-1-3.png"]);
        // 放不下时名字末尾截短（按 UTF-16 算，表情符号两个），加上序号再截；一个字都放不下就到头
        assert_eq!(fitting_names("长名字abc", "png", 8).take(2).collect::<Vec<_>>(), [
            ("长名字a.png".to_string(), true),
            ("长名-2.png".to_string(), true)
        ]);
        assert_eq!(fitting_names("ab", "png", 6).next(), Some(("ab.png".to_string(), false)));
        let emoji = names("😀😀ab", "png", 8);
        assert_eq!(emoji[..2], ["😀😀.png", "😀-2.png"]);
        assert_eq!(emoji.len(), 9, "到 -10 时一个表情符号也放不下了：{emoji:?}");
        assert_eq!(names("图片", "png", 5), ["图.png"]);
        assert!(names("图片", "png", 4).is_empty());
        // 截短后成了 Windows 的保留名称的再短一个字
        assert_eq!(names("Auxiliary", "png", 7)[0], "Au.png");
        assert_eq!(names("CONtract", "png", 7)[..2], ["CO.png", "C-2.png"]);
        // 不是图片的格式、不在的待办
        assert!(s.save_image("w", "p", &id, "exe", PNG).is_err());
        assert!(s.save_image("w", "p", "不在", "png", PNG).is_err());
        assert!(s.save_image("w", "p", "../x", "png", PNG).is_err());
    }

    #[test]
    fn dropped_images_are_copied_with_their_names() {
        let (tmp, s) = store("img-drop");
        let id = with_todo(&s, "");
        let src = outside(&tmp, "会议 截图#1.PNG", PNG);
        let a = s.import_image("w", "p", &id, &src).unwrap();
        // 保留原名，# 换成 _；原文件不动
        assert_eq!(a.link, format!(".assets/{id}/会议 截图_1.PNG"));
        assert!(src.is_file());
        let dir = s.project_path("w", "p").unwrap();
        assert_eq!(fs::read(dir.join(&a.link)).unwrap(), PNG);
        // 同一个文件再拖一次：内容一样，用已有的那个
        assert_eq!(s.import_image("w", "p", &id, &src).unwrap().link, a.link);
        // 同名、内容不一样：加序号
        let other = outside(&tmp, "会议 截图#1.PNG", b"different");
        assert_eq!(s.import_image("w", "p", &id, &other).unwrap().name, "会议 截图_1-2.PNG");
        // 不是图片、不在的
        let txt = outside(&tmp, "说明.txt", b"x");
        assert!(s.import_image("w", "p", &id, &txt).unwrap_err().contains("不是图片"));
        assert!(s.import_image("w", "p", &id, &tmp.0.join("没有.png")).unwrap_err().contains("找不到"));
        // 名字的规整
        assert_eq!(clean_file_stem("a<b>:c\"d|e?f*g"), "a_b__c_d_e_f_g");
        assert_eq!(clean_file_stem(" ..隐藏. "), "隐藏");
        assert_eq!(clean_file_stem("CON"), "CON_");
        assert_eq!(clean_file_stem("..."), "图片");
    }

    #[test]
    fn assets_folder_is_not_a_project_or_todo() {
        let (_tmp, s) = store("img-hidden");
        let id = with_todo(&s, "正文");
        s.save_image("w", "p", &id, "png", PNG).unwrap();
        s.create_sub_project("w", "p", "子").unwrap();
        s.create_sub_project("w", "p/子", "孙").unwrap();
        let sub = s.create_todo("w", "p/子", "", "").unwrap();
        s.save_image("w", "p/子", &sub.id, "png", PNG).unwrap();
        let deep = s.create_todo("w", "p/子/孙", "", "").unwrap();
        s.save_image("w", "p/子/孙", &deep.id, "png", PNG).unwrap();
        // 附件目录里放一个 .md、一个文件夹：不是待办、不是子项目，搜不到
        let dir = s.project_path("w", "p").unwrap();
        fs::write(dir.join(ASSETS_DIR).join(&id).join("笔记.md"), "独角兽").unwrap();
        fs::create_dir(dir.join(ASSETS_DIR).join(&id).join("文件夹")).unwrap();
        let mut names = project_names(&s, "w");
        names.sort();
        assert_eq!(names, ["p", "p/子", "p/子/孙", "q"]);
        let tree = s.load_workspace("w").unwrap();
        assert_eq!(tree.projects.iter().map(|p| p.todos.len()).sum::<usize>(), 3);
        assert!(s.search(None, "独角兽").unwrap().is_empty());
        // 删除项目时确认里的数目：附件目录不算子项目、里面的 .md 不算待办
        let r = s.delete_project("w", "p/子").unwrap();
        let entry = s.list_recycle().unwrap().into_iter().find(|e| e.id == r).unwrap();
        assert_eq!(entry.todo_count, 2);
        assert!(s.restore(&[r]).errors.is_empty());
        // 有附件目录的项目照样能放进别的项目（附件目录不算子项目），放进深处的子项目也行
        let in_q = s.create_todo("w", "q", "", "").unwrap();
        s.save_image("w", "q", &in_q.id, "png", PNG).unwrap();
        assert_eq!(s.move_project("w", "q", "w", Some("p/子/孙"), None).unwrap(), "p/子/孙/q");
        assert!(s.project_path("w", "p/子/孙/q").unwrap().join(ASSETS_DIR).join(&in_q.id).is_dir());
        // 已经有附件目录（外部留下的）的 id 不再用
        let meta = MetaFile::default();
        assert!(id_taken(&dir, &meta, &id));
        fs::create_dir_all(dir.join(ASSETS_DIR).join("留下的")).unwrap();
        assert!(id_taken(&dir, &meta, "留下的") && !id_taken(&dir, &meta, "没有的"));
    }

    /// 项目文件夹 dir 里放一个外部的 .md（id 就是文件名，长度好算），扫描后是一条待办
    fn external_todo(s: &Store, ws: &str, project: &str, id: &str) {
        fs::write(s.project_path(ws, project).unwrap().join(format!("{id}.md")), "").unwrap();
        s.load_workspace(ws).unwrap();
    }

    #[test]
    fn image_paths_fit_the_limit() {
        // docs/requirements.md「待办内容 → 图片」：图片的完整路径同样不超过 227，放不下原来的名字时截短，
        // 一个字的名字都放不下时不存；移动、恢复待办时图片也要放得下；另存时复制过去放不下的不复制
        let (tmp, s) = store("img-long");
        s.create_workspace("w").unwrap();
        // 最深的项目文件夹正好 205 个字符；待办 a 的附件目录 {项目}\.assets\a 有 215 个，图片的名字还能有 11 个字符
        let deepest = fill(&s, "w", '甲', 0);
        let pdir = s.project_path("w", &deepest).unwrap();
        external_todo(&s, "w", &deepest, "a");
        let a = s.save_image("w", &deepest, "a", "png", PNG).unwrap();
        // 「图片-年月日-时分秒.png」有 22 个字符：截短到正好 227
        assert!(a.shortened && a.name.starts_with("图片-") && a.name.ends_with(".png"), "{a:?}");
        assert_eq!(path_len(&pdir.join(&a.link)), LIMIT);
        assert_eq!(fs::read(pdir.join(&a.link)).unwrap(), PNG);
        // 拖进来的：放得下的名字不改，放不下的截短，同名内容不同的加上序号再截短
        let fits = s.import_image("w", &deepest, "a", &outside(&tmp, "会议截图.png", PNG)).unwrap();
        assert_eq!((fits.name.as_str(), fits.shortened), ("会议截图.png", false));
        let long = s.import_image("w", &deepest, "a", &outside(&tmp, "很长的名字很长的名字.png", PNG)).unwrap();
        assert_eq!((long.name.as_str(), long.shortened), ("很长的名字很长.png", true));
        let other = s.import_image("w", &deepest, "a", &outside(&tmp, "很长的名字很长的名字.png", b"other")).unwrap();
        assert_eq!(other.name, "很长的名字-2.png");
        for img in [&a, &fits, &long, &other] {
            assert!(path_len(&pdir.join(&img.link)) <= LIMIT, "{img:?}");
        }
        // 附件目录本身就太长（id 有 8 个字符，附件目录 222 个），一个字的名字加上 .png 也放不下：不存，说明原因，什么都不建
        external_todo(&s, "w", &deepest, "bbbbbbbb");
        let e = s.save_image("w", &deepest, "bbbbbbbb", "png", PNG).unwrap_err();
        assert!(e.contains("路径太长") && e.contains("227"), "{e}");
        assert!(s.import_image("w", &deepest, "bbbbbbbb", &outside(&tmp, "x.png", PNG)).unwrap_err().contains("路径太长"));
        assert!(!pdir.join(ASSETS_DIR).join("bbbbbbbb").exists());

        // 另存为新待办：新的 id 比 a 长，复制过去图片的路径超过 227，不复制，正文里的链接还指向 a 的图片
        let from = TodoRef { workspace: "w".into(), project: deepest.clone(), id: "a".into() };
        let mine = format!("![]({})", a.link);
        let copy = s.create_todo_from("w", &deepest, "（我的版本）", &mine, Some(&from)).unwrap();
        assert!(!pdir.join(ASSETS_DIR).join(&copy.id).exists());
        assert_eq!(s.read_todo("w", &deepest, &copy.id).unwrap().content, mine);

        // 移动待办：图片移过去放不下时不移（.md 自己放得下也不移）；放得下的照常移
        s.create_project("w", "浅").unwrap();
        external_todo(&s, "w", "浅", "c");
        s.import_image("w", "浅", "c", &outside(&tmp, "名字有十二个字的图片名字.png", PNG)).unwrap();
        let e = s.move_todo("w", "浅", "c", "w", &deepest).unwrap_err();
        assert!(e.contains("路径太长"), "{e}");
        assert!(s.project_path("w", "浅").unwrap().join("c.md").is_file());
        assert!(s.project_path("w", "浅").unwrap().join(ASSETS_DIR).join("c").is_dir());
        external_todo(&s, "w", "浅", "d");
        s.import_image("w", "浅", "d", &outside(&tmp, "x.png", PNG)).unwrap();
        let moved = s.move_todo("w", "浅", "d", "w", &deepest).unwrap();
        assert_eq!(moved.id, "d");
        assert!(pdir.join(ASSETS_DIR).join("d").join("x.png").is_file());

        // 恢复：回到原来的地方、原来的 id 一定能恢复；id 被占了、换成更长的放不下时说明原因，还留在回收站里
        let rid = s.delete_todo("w", &deepest, "a").unwrap();
        assert!(s.restore(std::slice::from_ref(&rid)).errors.is_empty());
        assert!(pdir.join(&a.link).is_file());
        let rid = s.delete_todo("w", &deepest, "a").unwrap();
        fs::write(pdir.join("a.md"), "占着").unwrap();
        let r = s.restore(std::slice::from_ref(&rid));
        assert!(r.restored.is_empty() && r.errors[0].contains("路径太长"), "{:?}", r.errors);
        assert_eq!(s.list_recycle().unwrap().len(), 1);
        fs::remove_file(pdir.join("a.md")).unwrap();
        assert!(s.restore(&[rid]).errors.is_empty());

        // 图片最长 227 的工作区删除后彻底删除：路径长出来的不超过 32，照样移到系统回收站（单元测试里是 .trash）
        let rid = s.delete_workspace("w").unwrap();
        assert_eq!(s.purge(&[rid]).unwrap(), PurgeResult { moved: 1, too_long: 0, errors: Vec::new() });
    }

    #[test]
    fn assets_folders_need_no_room_for_todos() {
        // 移动、改名项目时附件目录（.assets\{id}）不是项目文件夹，不用给待办的文件名留地方，里面的图片不超过 227 就行
        let (_tmp, s) = store("img-grow");
        s.create_workspace("w").unwrap();
        s.create_workspace("v").unwrap();
        // v 里最深的项目 200 个字符，下面还能放 4 个字的子项目
        let target = fill(&s, "v", '乙', 4);
        assert_eq!(path_len(&s.project_path("v", &target).unwrap()), 200);
        // w 里的项目 r，待办 d 有一张图片：移过去后 r 是 202（还放得下待办），r\.assets\d 是 212（加上 22 就超了，
        // 但它不是项目），图片 r\.assets\d\abcdefghi.png 是 226
        s.create_project("w", "r").unwrap();
        external_todo(&s, "w", "r", "d");
        let picture = _tmp.0.join("abcdefghi.png");
        fs::write(&picture, PNG).unwrap();
        s.import_image("w", "r", "d", &picture).unwrap();
        let moved = s.move_project("w", "r", "v", Some(&target), None).unwrap();
        let img = s.project_path("v", &moved).unwrap().join(ASSETS_DIR).join("d").join("abcdefghi.png");
        assert_eq!(path_len(&img), 226);
        // 图片超过 227 的地方不能去：r 改长 2 个字，图片 228（r 自己 204，还放得下待办）；改长 1 个字可以
        let e = s.rename_project("v", &moved, "r长长").unwrap_err();
        assert!(e.contains("路径太长") && e.contains("228"), "{e}");
        let renamed = s.rename_project("v", &moved, "r长").unwrap();
        assert!(s.project_path("v", &renamed).unwrap().join(ASSETS_DIR).join("d").join("abcdefghi.png").is_file());
    }

    #[test]
    fn image_file_resolves_relative_and_absolute_paths() {
        let (tmp, s) = store("img-file");
        let id = with_todo(&s, "");
        let a = s.save_image("w", "p", &id, "png", PNG).unwrap();
        let dir = s.project_path("w", "p").unwrap();
        // 相对于项目文件夹（.md 所在的文件夹），去掉 . 和 ..
        let f = s.image_file("w", "p", &a.link).unwrap();
        assert_eq!(PathBuf::from(&f.path), dir.join(ASSETS_DIR).join(&id).join(&a.name));
        assert!(f.modified > 0);
        let messy = format!("./x/../{}", a.link);
        assert_eq!(s.image_file("w", "p", &messy).unwrap().path, f.path);
        // .assets 以外的：别的项目里的、数据目录以外的（绝对路径）
        fs::write(s.project_path("w", "q").unwrap().join("图.gif"), "gif").unwrap();
        let q = s.image_file("w", "p", "../q/图.gif").unwrap();
        assert_eq!(PathBuf::from(&q.path), s.project_path("w", "q").unwrap().join("图.gif"));
        let abs = outside(&tmp, "外面.JPG", b"jpg");
        assert_eq!(PathBuf::from(s.image_file("w", "p", &abs.to_string_lossy()).unwrap().path), abs);
        // 不在的、不是图片的
        assert_eq!(s.image_file("w", "p", ".assets/x/没有.png").unwrap_err(), "找不到图片");
        let txt = outside(&tmp, "说明.txt", b"x");
        assert_eq!(s.image_file("w", "p", &txt.to_string_lossy()).unwrap_err(), "不是图片文件");
        assert!(s.image_file("w", "没有的项目", &a.link).is_err());
        // .. 到了根目录不再往上
        let root = normalize_path(&tmp.0.join(format!("a/{}b.png", "../".repeat(40))));
        assert!(root.ends_with("b.png") && !root.components().any(|c| c == Component::ParentDir));
    }

    #[test]
    fn asset_links_are_rewritten_only_at_link_starts() {
        let text = [
            "![图](.assets/OLD/a.png) 和 ![有空格](<.assets/OLD/b c.png>)",
            "<img src=\"./.assets/OLD/c.png\" style=\"zoom:50%\">",
            "[ref]: .assets/OLD/d.png",
            ".assets/OLD/开头.png",
            "Windows 写法 ![](.assets\\OLD\\e.png)",
            "不动的：x.assets/OLD/1 other/.assets/OLD/2 ![](.assets/OLDER/3.png) ![](assets/OLD/4.png)",
        ]
        .join("\n");
        let out = rewrite_asset_links(&text, "OLD", "NEW").unwrap();
        let expected = [
            "![图](.assets/NEW/a.png) 和 ![有空格](<.assets/NEW/b c.png>)",
            "<img src=\"./.assets/NEW/c.png\" style=\"zoom:50%\">",
            "[ref]: .assets/NEW/d.png",
            ".assets/NEW/开头.png",
            "Windows 写法 ![](.assets\\NEW\\e.png)",
            "不动的：x.assets/OLD/1 other/.assets/OLD/2 ![](.assets/OLDER/3.png) ![](assets/OLD/4.png)",
        ]
        .join("\n");
        assert_eq!(out, expected);
        // 没有要改的
        assert_eq!(rewrite_asset_links("![](.assets/别的/a.png)", "OLD", "NEW"), None);
        assert_eq!(rewrite_asset_links("![](.assets/OLD/a.png)", "OLD", "OLD"), None);
        // id 里有空格、中文：别的程序写成转义的也认，换成同样写法的新 id
        let encoded = "![](.assets/会议%20纪要/a.png) ![](.assets/%E4%BC%9A%E8%AE%AE%20%E7%BA%AA%E8%A6%81/b.png)";
        assert_eq!(
            rewrite_asset_links(encoded, "会议 纪要", "会议 纪要-2").unwrap(),
            "![](.assets/会议%20纪要-2/a.png) ![](.assets/%E4%BC%9A%E8%AE%AE%20%E7%BA%AA%E8%A6%81-2/b.png)"
        );
    }

    #[test]
    fn assets_follow_moved_todos() {
        let (_tmp, s) = store("img-move");
        let id = with_todo(&s, "");
        let a = s.save_image("w", "p", &id, "png", PNG).unwrap();
        let content = format!("看图 ![]({})\n\r\n代码里的 `.assets/{id}/` 不是地址", a.link);
        s.save_todo_content("w", "p", &id, &content, None, false).unwrap();
        let p_dir = s.project_path("w", "p").unwrap();
        let q_dir = s.project_path("w", "q").unwrap();

        // 移到别的项目：附件目录一起过去，原来的 .assets 空了就删掉，正文不动
        let moved = s.move_todo("w", "p", &id, "w", "q").unwrap();
        assert_eq!(moved.id, id);
        assert!(!p_dir.join(ASSETS_DIR).exists());
        assert_eq!(fs::read(q_dir.join(&a.link)).unwrap(), PNG);
        assert_eq!(s.read_todo("w", "q", &id).unwrap().content, content.replace("\r\n", "\n"));

        // 那里重名、换了 id：附件目录改成新 id，正文里的地址跟着改（只改地址），修改时间不变
        fs::write(p_dir.join(format!("{id}.md")), "占着这个 id").unwrap();
        let before = fs::metadata(q_dir.join(format!("{id}.md"))).unwrap().modified().unwrap();
        let back = s.move_todo("w", "q", &id, "w", "p").unwrap();
        assert_ne!(back.id, id);
        let new_link = asset_link(&back.id, &a.name);
        assert_eq!(fs::read(p_dir.join(&new_link)).unwrap(), PNG);
        assert!(!q_dir.join(ASSETS_DIR).exists());
        let path = p_dir.join(format!("{}.md", back.id));
        // 换行原样留着（不把 \r\n 换成 \n）
        let raw = fs::read_to_string(&path).unwrap();
        assert_eq!(raw, format!("看图 ![]({new_link})\n\r\n代码里的 `.assets/{id}/` 不是地址"));
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
        assert_eq!(s.read_todo("w", "p", &back.id).unwrap().summary.updated_at, moved.updated_at);
        // 占着 id 的那个文件不受影响
        assert_eq!(fs::read_to_string(p_dir.join(format!("{id}.md"))).unwrap(), "占着这个 id");

        // 没有图片的待办照常移动
        let plain = s.create_todo("w", "p", "没图的", "").unwrap();
        s.move_todo("w", "p", &plain.id, "w", "q").unwrap();
        assert!(!q_dir.join(ASSETS_DIR).exists());
    }

    #[test]
    fn assets_go_to_the_recycle_bin_with_the_todo() {
        let (_tmp, s) = store("img-recycle");
        let id = with_todo(&s, "");
        let a = s.save_image("w", "p", &id, "png", PNG).unwrap();
        s.save_todo_content("w", "p", &id, &format!("![]({})", a.link), None, false).unwrap();
        let p_dir = s.project_path("w", "p").unwrap();

        // 删除：附件目录放进回收站的同一项里，和在项目文件夹里时的相对位置一样
        let rid = s.delete_todo("w", "p", &id).unwrap();
        assert!(!p_dir.join(ASSETS_DIR).exists());
        let entry = s.root().join(RECYCLE_DIR).join(&rid);
        assert!(entry.join(format!("{id}.md")).is_file());
        assert_eq!(fs::read(entry.join(&a.link)).unwrap(), PNG);
        // 恢复：一起回来
        let r = s.restore(std::slice::from_ref(&rid));
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(fs::read(p_dir.join(&a.link)).unwrap(), PNG);

        // 恢复时 id 被占了：附件目录改成新 id，正文里的地址跟着改
        let rid = s.delete_todo("w", "p", &id).unwrap();
        fs::write(p_dir.join(format!("{id}.md")), "新来的").unwrap();
        let r = s.restore(&[rid]);
        let new_id = r.restored[0].todo_id.clone().unwrap();
        assert_ne!(new_id, id);
        let new_link = asset_link(&new_id, &a.name);
        assert_eq!(fs::read(p_dir.join(&new_link)).unwrap(), PNG);
        assert_eq!(s.read_todo("w", "p", &new_id).unwrap().content, format!("![]({new_link})"));

        // 彻底删除：连同图片一起进系统回收站（单元测试里是 .trash）
        let rid = s.delete_todo("w", "p", &new_id).unwrap();
        s.purge(&[rid]).unwrap();
        let trashed = fs::read_dir(s.root().join(TRASH_DIR)).unwrap().next().unwrap().unwrap().path();
        assert_eq!(fs::read(trashed.join(&new_link)).unwrap(), PNG);
        assert!(trashed.join(format!("{new_id}.md")).is_file());
    }

    #[test]
    fn save_as_new_copies_the_original_assets() {
        let (_tmp, s) = store("img-copy");
        let id = with_todo(&s, "");
        let a = s.save_image("w", "p", &id, "png", PNG).unwrap();
        let mine = format!("我的版本 ![]({})", a.link);
        let from = TodoRef { workspace: "w".into(), project: "p".into(), id: id.clone() };
        s.set_todo_tags("w", "p", &id, &["等回复".into()]).unwrap();
        s.set_todo_priority("w", "p", &id, 3).unwrap();
        // 同一项目里另存：复制一份附件目录，正文里的地址改成新的 id；带上原来那条的标签、优先级
        let copy = s.create_todo_from("w", "p", "有图的（我的版本）", &mine, Some(&from)).unwrap();
        assert_eq!((copy.tags.clone(), copy.priority), (vec!["等回复".to_string()], 3));
        let p_dir = s.project_path("w", "p").unwrap();
        let copied = asset_link(&copy.id, &a.name);
        assert_eq!(fs::read(p_dir.join(&copied)).unwrap(), PNG);
        assert_eq!(s.read_todo("w", "p", &copy.id).unwrap().content, format!("我的版本 ![]({copied})"));
        // 原来那条的图片还在；删掉原来那条，新的那条的图片也还在
        s.delete_todo("w", "p", &id).unwrap();
        assert!(p_dir.join(&copied).is_file());
        // 原来的项目不在了时存到别的项目（快速记录存到的）：复制到那里
        let rescued = s.create_todo_creating_project("收件箱", "快速记录", "x", &mine, Some(&from)).unwrap();
        let there = s.project_path("收件箱", "快速记录").unwrap();
        assert!(!there.join(asset_link(&rescued.id, &a.name)).exists(), "原来那条已经删了，没有可复制的");
        assert_eq!(s.read_todo("收件箱", "快速记录", &rescued.id).unwrap().content, mine);
        assert!(rescued.tags.is_empty() && rescued.priority == 0, "原来那条已经删了，没有可带上的标签");
        let from_copy = TodoRef { id: copy.id.clone(), ..from };
        let again = s.create_todo_creating_project("收件箱", "快速记录", "y", &format!("![]({copied})"), Some(&from_copy)).unwrap();
        assert_eq!(fs::read(there.join(asset_link(&again.id, &a.name))).unwrap(), PNG);
    }

    #[test]
    fn atomic_write_replaces_the_whole_file_and_leaves_no_temp_file() {
        let tmp = TempRoot::new("atomic");
        let path = tmp.0.join("a.json");
        atomic_write(&path, "原来的内容，比新的长".as_bytes()).unwrap();
        atomic_write(&path, "新的".as_bytes()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "新的");
        assert!(!tmp.0.join(".a.json.tmp").exists());
        // 临时文件写不了（那里是个文件夹）：报错，原来的文件不动，不退回直接改写
        fs::create_dir(tmp.0.join(".a.json.tmp")).unwrap();
        assert!(atomic_write(&path, "第三版".as_bytes()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "新的");
    }

    #[test]
    fn atomic_write_retries_the_rename_before_overwriting_in_place() {
        let tmp = TempRoot::new("atomic-retry");
        let path = tmp.0.join("a.md");
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        // 改名一会儿就好的失败（被杀毒软件、网盘短暂地开着）：稍等再试，换上新的，不直接改写
        fs::write(&path, "原来的内容比新的长很多很多").unwrap();
        let mut tries = 0;
        replace_file(&path, "新的".as_bytes(), |from, to| {
            tries += 1;
            if tries < 3 { Err(denied()) } else { fs::rename(from, to) }
        })
        .unwrap();
        assert_eq!(tries, 3);
        assert_eq!(fs::read_to_string(&path).unwrap(), "新的");
        assert!(!tmp.0.join(".a.md.tmp").exists());

        // 一直换不上（别的程序开着它、不让替换，但让写）：试几次后直接改写，原来多出来的截掉，临时文件删掉
        fs::write(&path, "原来的内容比新的长很多很多").unwrap();
        let mut tries = 0;
        replace_file(&path, "又新的".as_bytes(), |_, _| {
            tries += 1;
            Err(denied())
        })
        .unwrap();
        assert!(tries > 1, "{tries}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "又新的");
        assert!(!tmp.0.join(".a.md.tmp").exists());

        // 不是一会儿就好的失败：不等
        let mut tries = 0;
        replace_file(&path, "再新的".as_bytes(), |_, _| {
            tries += 1;
            Err(io::Error::other("坏了"))
        })
        .unwrap();
        assert_eq!((tries, fs::read_to_string(&path).unwrap().as_str()), (1, "再新的"));

        // 只读的文件：等也没用，不等；直接改写也写不进去，报错，文件不动
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms.clone()).unwrap();
        let mut tries = 0;
        let r = replace_file(&path, "只读".as_bytes(), |_, _| {
            tries += 1;
            Err(denied())
        });
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&path, perms).unwrap();
        assert_eq!(tries, 1);
        assert!(r.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "再新的");
        assert!(!tmp.0.join(".a.md.tmp").exists());
    }

    /// 让项目目录 dir 里的元数据写不进去（同 .todos.json 只读、正被别的程序占着）：把保存时临时文件的位置占成文件夹。
    /// 返回占位的文件夹，删掉它就又能写了
    fn block_meta(dir: &Path) -> PathBuf {
        let block = dir.join(format!(".{META_FILE}.tmp"));
        fs::create_dir(&block).unwrap();
        block
    }

    #[test]
    fn unwritable_meta_does_not_break_loading() {
        let (_tmp, s) = store("scan-unwritable");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let t = s.create_todo("w", "p", "已有的", "正文").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        let block = block_meta(&dir);
        let meta_before = fs::read(dir.join(META_FILE)).unwrap();
        // 外部放进来一个 .md：要补登记，写不进去，工作区、首页照样加载出来，列出的是补登记后的
        fs::write(dir.join("外部的.md"), "外部放进来的").unwrap();
        let titles = |s: &Store| {
            let mut t: Vec<String> = s.load_workspace("w").unwrap().projects[0].todos.iter().map(|t| t.title.clone()).collect();
            t.sort();
            t
        };
        assert_eq!(titles(&s), ["外部的", "已有的"]);
        assert_eq!(s.list_workspaces().unwrap()[0].todo_count, 2);
        assert_eq!(s.read_todo("w", "p", "外部的").unwrap().summary.title, "外部的");
        assert_eq!(fs::read(dir.join(META_FILE)).unwrap(), meta_before);
        // 外部删掉了一条：同样照样加载
        fs::remove_file(dir.join(format!("{}.md", t.id))).unwrap();
        assert_eq!(titles(&s), ["外部的"]);
        // 能写了以后，下次扫描时补上
        fs::remove_dir(&block).unwrap();
        s.load_workspace("w").unwrap();
        let ids: Vec<String> = read_meta(&dir).unwrap().todos.into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["外部的"]);
    }

    /// 一条有标题、完成状态、置顶、标签、优先级和图片的待办（在工作区 w 的项目 p 里，另有空的项目 q），返回它现在的样子
    fn rich_todo(s: &Store) -> TodoSummary {
        let id = with_todo(s, "正文");
        s.set_todo_done("w", "p", &id, true).unwrap();
        s.set_todo_pinned("w", "p", &id, true).unwrap();
        s.set_todo_tags("w", "p", &id, &["工作".into()]).unwrap();
        s.set_todo_priority("w", "p", &id, 3).unwrap();
        s.save_image("w", "p", &id, "png", PNG).unwrap();
        s.load_workspace("w").unwrap().projects.iter().find(|p| p.name == "p").unwrap().todos[0].clone()
    }

    /// 待办的元数据（不含修改时间：移动、恢复不算修改，但文件的修改时间可能变）
    fn meta_of(t: &TodoSummary) -> (String, bool, Option<i64>, bool, Vec<String>, u8, i64) {
        (t.title.clone(), t.done, t.done_at, t.pinned, t.tags.clone(), t.priority, t.created_at)
    }

    fn todos_in(s: &Store, project: &str) -> Vec<TodoSummary> {
        s.load_workspace("w").unwrap().projects.into_iter().find(|p| p.name == project).unwrap().todos
    }

    #[test]
    fn move_todo_keeps_its_metadata_when_a_meta_file_is_unwritable() {
        let (_tmp, s) = store("move-unwritable");
        let t = rich_todo(&s);
        let (p_dir, q_dir) = (s.project_path("w", "p").unwrap(), s.project_path("w", "q").unwrap());

        // 目标的元数据写不进去：不移，提示失败，原样不动
        let block = block_meta(&q_dir);
        let e = s.move_todo("w", "p", &t.id, "w", "q").unwrap_err();
        assert!(e.contains("写入元数据失败"), "{e}");
        assert!(p_dir.join(format!("{}.md", t.id)).is_file() && assets_dir(&p_dir, &t.id).is_dir());
        assert!(!q_dir.join(format!("{}.md", t.id)).exists() && !q_dir.join(ASSETS_DIR).exists());
        assert_eq!(meta_of(&todos_in(&s, "p")[0]), meta_of(&t));
        assert!(todos_in(&s, "q").is_empty());
        fs::remove_dir(&block).unwrap();

        // 源的元数据写不进去：已经移好了，算成功；到了那里标题、完成状态等都在，源里也不再列出它
        let block = block_meta(&p_dir);
        let moved = s.move_todo("w", "p", &t.id, "w", "q").unwrap();
        assert_eq!(meta_of(&moved), meta_of(&t));
        assert!(q_dir.join(format!("{}.md", t.id)).is_file() && assets_dir(&q_dir, &t.id).is_dir());
        assert!(todos_in(&s, "p").is_empty());
        assert_eq!(meta_of(&todos_in(&s, "q")[0]), meta_of(&t));
        // 源里留下的那条没有文件，能写了以后下次扫描时去掉
        fs::remove_dir(&block).unwrap();
        assert!(todos_in(&s, "p").is_empty());
        assert!(read_meta(&p_dir).unwrap().todos.is_empty());

        // 图片移不过去（那里的 .assets 是个文件）：不移，目标里的登记去掉
        fs::write(p_dir.join(ASSETS_DIR), "占着").unwrap();
        let e = s.move_todo("w", "q", &t.id, "w", "p").unwrap_err();
        assert!(e.contains("移动失败"), "{e}");
        assert!(read_meta(&p_dir).unwrap().todos.is_empty());
        assert!(q_dir.join(format!("{}.md", t.id)).is_file() && assets_dir(&q_dir, &t.id).is_dir());
        assert_eq!(meta_of(&todos_in(&s, "q")[0]), meta_of(&t));
    }

    #[test]
    fn delete_todo_is_undone_when_its_meta_is_unwritable() {
        let (_tmp, s) = store("delete-unwritable");
        let t = rich_todo(&s);
        let dir = s.project_path("w", "p").unwrap();
        let block = block_meta(&dir);
        let e = s.delete_todo("w", "p", &t.id).unwrap_err();
        assert!(e.contains("删除失败") && e.contains("写入元数据失败"), "{e}");
        // 正文、图片放回原处，回收站里什么都没留下，元数据都还在
        assert!(dir.join(format!("{}.md", t.id)).is_file());
        assert_eq!(fs::read_dir(assets_dir(&dir, &t.id)).unwrap().count(), 1);
        assert!(s.list_recycle().unwrap().is_empty());
        assert_eq!(fs::read_dir(s.root().join(RECYCLE_DIR)).unwrap().count(), 0);
        assert_eq!(meta_of(&todos_in(&s, "p")[0]), meta_of(&t));
        // 能写了以后照常删除、撤销
        fs::remove_dir(&block).unwrap();
        let rid = s.delete_todo("w", "p", &t.id).unwrap();
        assert!(todos_in(&s, "p").is_empty());
        assert!(s.restore(&[rid]).errors.is_empty());
        assert_eq!(meta_of(&todos_in(&s, "p")[0]), meta_of(&t));
    }

    #[test]
    fn restore_todo_keeps_it_in_the_recycle_bin_when_meta_is_unwritable() {
        let (_tmp, s) = store("restore-unwritable");
        let t = rich_todo(&s);
        let dir = s.project_path("w", "p").unwrap();
        let rid = s.delete_todo("w", "p", &t.id).unwrap();
        let block = block_meta(&dir);
        let r = s.restore(std::slice::from_ref(&rid));
        assert!(r.restored.is_empty() && r.errors[0].contains("写入元数据失败"), "{:?}", r.errors);
        // 还在回收站里（列得出来，标题等都在），没有移回去
        let listed = s.list_recycle().unwrap();
        assert_eq!((listed.len(), listed[0].title.as_str(), listed[0].done), (1, t.title.as_str(), true));
        assert!(!dir.join(format!("{}.md", t.id)).exists() && !dir.join(ASSETS_DIR).exists());
        fs::remove_dir(&block).unwrap();

        // 图片移不回去（.assets 是个文件）：同样留在回收站里，登记去掉
        fs::write(dir.join(ASSETS_DIR), "占着").unwrap();
        let r = s.restore(std::slice::from_ref(&rid));
        assert!(r.restored.is_empty() && r.errors[0].contains("恢复失败"), "{:?}", r.errors);
        assert_eq!(s.list_recycle().unwrap().len(), 1);
        assert!(read_meta(&dir).unwrap().todos.is_empty());
        fs::remove_file(dir.join(ASSETS_DIR)).unwrap();

        // 都好了以后照常恢复，元数据、图片都回来
        assert!(s.restore(&[rid]).errors.is_empty());
        assert_eq!(meta_of(&todos_in(&s, "p")[0]), meta_of(&t));
        assert_eq!(fs::read_dir(assets_dir(&dir, &t.id)).unwrap().count(), 1);
        assert!(s.list_recycle().unwrap().is_empty());
    }

    #[test]
    fn create_todo_leaves_nothing_when_its_meta_is_unwritable() {
        let (_tmp, s) = store("create-unwritable");
        let t = rich_todo(&s);
        let dir = s.project_path("w", "p").unwrap();
        let files = || {
            let mut names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };
        let before = files();
        let block = block_meta(&dir);
        // 新建、快速记录、另存为新待办（复制图片）都报错，不留下没有标题的待办和复制的图片
        assert!(s.create_todo("w", "p", "新的", "正文").unwrap_err().contains("写入元数据失败"));
        assert!(s.quick_capture("w", "p", "记一下\n内容").is_err());
        let from = TodoRef { workspace: "w".into(), project: "p".into(), id: t.id.clone() };
        assert!(s.create_todo_from("w", "p", "另存", "![](x)", Some(&from)).is_err());
        assert_eq!(files().into_iter().filter(|n| !n.starts_with(&format!(".{META_FILE}"))).collect::<Vec<_>>(), before);
        assert_eq!(fs::read_dir(dir.join(ASSETS_DIR)).unwrap().count(), 1);
        fs::remove_dir(&block).unwrap();
        // 能写了以后再试：只建出一条
        s.quick_capture("w", "p", "记一下\n内容").unwrap();
        assert_eq!(todos_in(&s, "p").len(), 2);
    }

    /// 让回收站里的一项（文件夹 dir）移不走，直到丢掉返回的 Hold：Unix 上去掉文件夹的写权限（移到别的文件夹要改它
    /// 里面的 ..），Windows 上开着它里面的文件 name、不许别人删（文件夹里有这样开着的文件时改不了名、移不走）
    struct Hold {
        #[cfg(windows)]
        _file: File,
        #[cfg(unix)]
        dir: PathBuf,
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o755));
            }
        }
    }

    fn hold_entry(dir: &Path, name: &str) -> Hold {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = name;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
            Hold { dir: dir.to_path_buf() }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let file = OpenOptions::new().read(true).share_mode(0).open(dir.join(name)).unwrap();
            Hold { _file: file }
        }
    }

    #[test]
    fn purge_goes_on_when_an_entry_cannot_be_moved() {
        let (_tmp, s) = store("purge-stuck");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let a = s.create_todo("w", "p", "被占着的", "").unwrap();
        let b = s.create_todo("w", "p", "能移走的", "").unwrap();
        let c = s.create_todo("w", "p", "也能移走的", "").unwrap();
        let ra = s.delete_todo("w", "p", &a.id).unwrap();
        let rb = s.delete_todo("w", "p", &b.id).unwrap();
        let rc = s.delete_todo("w", "p", &c.id).unwrap();
        let recycle = s.root().join(RECYCLE_DIR);
        // a 放了超过 30 天
        let entry = recycle.join(&ra).join(ENTRY_FILE);
        let mut f: RecycleFile = serde_json::from_slice(&fs::read(&entry).unwrap()).unwrap();
        f.deleted_at -= (RECYCLE_KEEP_DAYS + 1) * 86_400_000;
        fs::write(&entry, serde_json::to_vec(&f).unwrap()).unwrap();
        let entry_before = fs::read(&entry).unwrap();
        let hold = hold_entry(&recycle.join(&ra), &format!("{}.md", a.id));

        // 彻底删除几项：a 移不走，接着处理后面的；结果里写明哪一项没移走、为什么
        let r = s.purge(&[ra.clone(), rb]).unwrap();
        assert_eq!((r.moved, r.too_long, r.errors.len()), (1, 0, 1), "{r:?}");
        assert!(r.errors[0].starts_with("「被占着的」") && r.errors[0].contains("删除失败"), "{:?}", r.errors);
        // a 原样留着：名字还是原来的 id，说明没改（没记下移走的时间，30 天的计时不重新算）
        let left: Vec<String> = s.list_recycle().unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(left, [rc.clone(), ra.clone()]);
        assert_eq!(fs::read(&entry).unwrap(), entry_before);

        // 清空：同样接着处理别的
        let r = s.empty_recycle().unwrap();
        assert_eq!((r.moved, r.errors.len()), (1, 1), "{r:?}");
        assert_eq!(fs::read(&entry).unwrap(), entry_before);

        // 启动时放满 30 天的移不走：留着，下次启动再试
        assert_eq!(s.purge_expired(RECYCLE_KEEP_DAYS).unwrap().errors.len(), 1);
        assert_eq!(fs::read(&entry).unwrap(), entry_before);
        drop(hold);
        let r = s.purge_expired(RECYCLE_KEEP_DAYS).unwrap();
        assert_eq!((r.moved, r.errors.len()), (1, 0), "{r:?}");
        assert!(s.list_recycle().unwrap().is_empty());
    }

    #[test]
    fn renaming_only_the_case_works_for_any_letters() {
        for (a, b) in [("été", "Été"), ("ａｂｃ", "ＡＢＣ"), ("αβγ", "ΑΒΓ"), ("привет", "ПРИВЕТ"), ("Notes", "NOTES")] {
            assert!(same_name_ignoring_case(a, b), "{a} {b}");
        }
        for (a, b) in [("Straße", "STRASSE"), ("a", "b"), ("ab", "a"), ("é", "e")] {
            assert!(!same_name_ignoring_case(a, b), "{a} {b}");
        }
        // Windows 上（NTFS 不分大小写）只改大小写时目标「已存在」的就是自己，照样能改
        let (_tmp, s) = store("rename-case");
        s.create_workspace("été").unwrap();
        s.create_project("été", "ａｂｃ").unwrap();
        s.create_sub_project("été", "ａｂｃ", "привет").unwrap();
        assert_eq!(s.rename_workspace("été", "Été").unwrap(), "Été");
        assert_eq!(s.rename_project("Été", "ａｂｃ", "ＡＢＣ").unwrap(), "ＡＢＣ");
        assert_eq!(s.rename_project("Été", "ＡＢＣ/привет", "ПРИВЕТ").unwrap(), "ＡＢＣ/ПРИВЕТ");
        let names = |dir: &Path| -> Vec<String> {
            fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|n| !n.starts_with('.'))
                .collect()
        };
        assert_eq!(names(s.root()), ["Été"]);
        assert_eq!(names(&s.root().join("Été")), ["ＡＢＣ"]);
        assert_eq!(names(&s.root().join("Été").join("ＡＢＣ")), ["ПРИВЕТ"]);
        // 真有同名的仍然不行
        s.create_project("Été", "其他").unwrap();
        assert!(s.rename_project("Été", "其他", "ＡＢＣ").unwrap_err().contains("已存在同名"));
    }

    #[test]
    fn todos_whose_id_ends_with_a_space_or_dot_get_usable_assets_folders() {
        assert_eq!(assets_name("20261010-101010"), "20261010-101010");
        assert_eq!(assets_name("会议 "), "会议_");
        assert_eq!(assets_name("v1."), "v1_");
        assert_eq!(assets_name("a . "), "a_");
        let tmp = TempRoot::new("img-trailing-src");
        let (_root, s) = store("img-trailing");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        s.create_project("w", "q").unwrap();
        let (p_dir, q_dir) = (s.project_path("w", "p").unwrap(), s.project_path("w", "q").unwrap());
        // 外部放进来的「会议 .md」「v1..md」：Windows 建不出末尾是空格、点的文件夹（会被去掉），附件目录用「会议_」「v1_」
        for (id, folder) in [("会议 ", "会议_"), ("v1.", "v1_")] {
            fs::write(p_dir.join(format!("{id}.md")), "外部放进来的").unwrap();
            let a = s.save_image("w", "p", id, "png", PNG).unwrap();
            assert_eq!(a.link, format!(".assets/{folder}/{}", a.name));
            assert_eq!(fs::read(p_dir.join(ASSETS_DIR).join(folder).join(&a.name)).unwrap(), PNG);
            assert!(s.image_file("w", "p", &a.link).is_ok());
            let b = s.import_image("w", "p", id, &outside(&tmp, "拖进来的.png", PNG)).unwrap();
            assert_eq!(b.link, format!(".assets/{folder}/拖进来的.png"));
            assert!(p_dir.join(&b.link).is_file());
        }
        let a_name = fs::read_dir(p_dir.join(ASSETS_DIR).join("会议_")).unwrap().count();
        assert_eq!(a_name, 2);
        let link = s.import_image("w", "p", "会议 ", &outside(&tmp, "拖进来的.png", PNG)).unwrap().link;
        s.save_todo_content("w", "p", "会议 ", &format!("![]({link})"), None, false).unwrap();

        // 移动：附件目录跟着走
        s.move_todo("w", "p", "会议 ", "w", "q").unwrap();
        assert!(q_dir.join(&link).is_file() && !p_dir.join(ASSETS_DIR).join("会议_").exists());
        // 移回来时原来的地方被占了、换了 id：附件目录改成新 id 的，正文里的地址跟着改
        fs::write(p_dir.join("会议 .md"), "占着").unwrap();
        let back = s.move_todo("w", "q", "会议 ", "w", "p").unwrap();
        assert_ne!(back.id, "会议 ");
        let new_link = asset_link(&back.id, "拖进来的.png");
        assert!(p_dir.join(&new_link).is_file());
        assert_eq!(s.read_todo("w", "p", &back.id).unwrap().content, format!("![]({new_link})"));
        // 删除、恢复时一起进出回收站
        let rid = s.delete_todo("w", "p", "v1.").unwrap();
        assert!(s.root().join(RECYCLE_DIR).join(&rid).join(ASSETS_DIR).join("v1_").is_dir());
        assert!(!p_dir.join(ASSETS_DIR).join("v1_").exists());
        assert!(s.restore(&[rid]).errors.is_empty());
        assert_eq!(fs::read_dir(p_dir.join(ASSETS_DIR).join("v1_")).unwrap().count(), 2);
        // 新建、移动时附件目录名已经有人用了（「会议 」的就是「会议_」）的 id 不用
        let meta = read_meta(&p_dir).unwrap();
        fs::create_dir_all(p_dir.join(ASSETS_DIR).join("x_")).unwrap();
        assert!(id_taken(&p_dir, &meta, "x "));
    }

    #[test]
    fn crlf_files_keep_their_line_endings_when_saved() {
        let (_tmp, s) = store("crlf");
        s.create_workspace("w").unwrap();
        s.create_project("w", "p").unwrap();
        let dir = s.project_path("w", "p").unwrap();
        let raw = |name: &str| fs::read_to_string(dir.join(format!("{name}.md"))).unwrap();
        // 记事本、VS Code 写的 CRLF 文件：编辑器里统一成 \n
        fs::write(dir.join("记事本.md"), "# 标题\r\n\r\n第一行\r\n第二行\r\n").unwrap();
        let d = s.read_todo("w", "p", "记事本").unwrap();
        assert_eq!(d.content, "# 标题\n\n第一行\n第二行\n");
        // 改一个字保存：照样用 CRLF 写回，只有改的那个字不一样
        let r = s.save_todo_content("w", "p", "记事本", &d.content.replace("第一行", "第1行"), Some(d.mtime), false).unwrap();
        assert!(r.saved);
        assert_eq!(raw("记事本"), "# 标题\r\n\r\n第1行\r\n第二行\r\n");
        // 读回来还是 \n；下次保存核对修改时间照常对得上，接着用 CRLF
        let d = s.read_todo("w", "p", "记事本").unwrap();
        assert_eq!((d.content.as_str(), d.mtime), ("# 标题\n\n第1行\n第二行\n", r.mtime));
        assert!(s.save_todo_content("w", "p", "记事本", "新的\n两行", Some(d.mtime), false).unwrap().saved);
        assert_eq!(raw("记事本"), "新的\r\n两行");
        // 搜索、预览不受换行影响
        assert_eq!(s.search(None, "新的").unwrap()[0].snippet, "新的 两行");
        assert_eq!(s.read_todo("w", "p", "记事本").unwrap().summary.preview, "新的 两行");

        // GBK 的 CRLF 文件：照需求转存成 UTF-8，换行照旧是 CRLF
        fs::write(dir.join("gbk.md"), encoding_rs::GBK.encode("# 周会\r\n讨论排期\r\n").0).unwrap();
        let g = s.read_todo("w", "p", "gbk").unwrap();
        s.save_todo_content("w", "p", "gbk", &format!("{}补充\n", g.content), Some(g.mtime), false).unwrap();
        assert_eq!(raw("gbk"), "# 周会\r\n讨论排期\r\n补充\r\n");

        // 以 \n 为主的（夹着一处 \r\n）、没有换行的、新建的：用 \n
        fs::write(dir.join("混合.md"), "甲\n乙\n丙\r\n").unwrap();
        let m = s.read_todo("w", "p", "混合").unwrap();
        s.save_todo_content("w", "p", "混合", "甲\n乙\n丙\n丁", Some(m.mtime), false).unwrap();
        assert_eq!(raw("混合"), "甲\n乙\n丙\n丁");
        fs::write(dir.join("一行.md"), "一行").unwrap();
        s.save_todo_content("w", "p", "一行", "一行\n两行", None, false).unwrap();
        assert_eq!(raw("一行"), "一行\n两行");
        let t = s.create_todo("w", "p", "新的", "一\n二").unwrap();
        s.save_todo_content("w", "p", &t.id, "一\n二\n三", None, false).unwrap();
        assert_eq!(raw(&t.id), "一\n二\n三");
    }
}
