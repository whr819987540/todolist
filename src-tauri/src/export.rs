//! 把待办导出成 HTML：一个文件，本地图片嵌在里面，拿到别的电脑上也能看。导出 PDF 时 lib.rs 用 WebView2
//! 把同样的 HTML 打印出来（print_pdf）。
//!
//! - 导出哪些待办、什么顺序由前端给（侧栏的 sortTodos、sortProjects 排好的，连成一棵项目树），这里按给的顺序重新读出来，
//!   不再排一遍，免得两边的排序规则不一致；读的是磁盘上的（前端先存了盘）
//! - 项目、工作区按项目的层级递归分章：项目自己的待办在前，各级子项目依次作为下一级的章，层数不限
//! - 正文按 GFM 渲染（pulldown-cmark）；渲染结果连同正文里写的 HTML 一起交给 ammonia 做安全处理
//! - 本地图片（相对于 .md 所在的文件夹、绝对路径、file:///）读进来嵌成 data URI，找不到的显示占位；网上的图片原样留着
//! - 正文里的网址、邮箱按编辑器（lezer 的 GFM Autolink）同样的规则变成链接

use crate::store::{self, Store};
use base64::Engine as _;
use chrono::{Local, TimeZone};
use pulldown_cmark::{CowStr, Event, LinkType, Options, Parser, RefDefs, Tag, TagEnd, TextMergeStream};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

type Result<T> = std::result::Result<T, String>;

/// 默认文件名最多这么多个字（不算扩展名）
const MAX_FILE_NAME_CHARS: usize = 80;
/// 没有标题时拿正文开头当标题，最多这么多个字
const UNTITLED_CHARS: usize = 60;
/// 文件名里什么都不剩时用的
const FALLBACK_NAME: &str = "待办";
/// 正文和标题都是空的待办（同侧栏）
const BLANK_TITLE: &str = "空白待办";
/// 正文里的 id（脚注）都加上这个前缀，不会和外面的目录锚点（todo-…、chapter-…）撞上
const ID_PREFIX: &str = "md-";
/// 章的标题最深用到 h6：更深的章也是 h6（样式见 STYLE 的 depth-…）
const MAX_HEADING: usize = 6;
/// GitHub 的提示块（`> [!NOTE]`），pulldown-cmark 渲染成 blockquote 的这些 class
const ALERT_CLASSES: [&str; 5] = [
    "markdown-alert-note",
    "markdown-alert-tip",
    "markdown-alert-important",
    "markdown-alert-warning",
    "markdown-alert-caution",
];

/// 导出成什么
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Html,
    Pdf,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Html => "html",
            Format::Pdf => "pdf",
        }
    }

    /// 「另存为」对话框里文件类型的名字
    pub fn filter_name(self) -> &'static str {
        match self {
            Format::Html => "HTML 文件",
            Format::Pdf => "PDF 文件",
        }
    }
}

/// 导出的范围：一条待办、一个项目（连同各级子项目）、整个工作区
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    Todo,
    Project,
    Workspace,
}

/// 前端交来的导出请求
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub format: Format,
    /// 存到哪里（pick_export_target 选的）
    pub path: String,
    pub scope: Scope,
    pub workspace: String,
    /// 包含已完成的待办；不含时封面上写明去掉了几条
    pub include_done: bool,
    /// 按侧栏的顺序排好的项目树：导出一条待办时是它所在的项目（只带这一条），导出项目时是这个项目，
    /// 导出工作区时是各个顶层项目
    pub groups: Vec<Group>,
}

/// 项目树上的一个项目：它自己排好序的待办和排好序的下一级子项目（各自也一样），层数不限
#[derive(Debug, Clone, Deserialize)]
pub struct Group {
    /// 项目路径：子项目是「父项目/子项目」，再往下一样用 / 连起来
    pub project: String,
    /// 项目自己的待办（不含子项目的），按侧栏的顺序
    pub ids: Vec<String>,
    /// 下一级子项目，按侧栏的顺序
    #[serde(default)]
    pub children: Vec<Group>,
}

/// 导出完的结果
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exported {
    pub path: String,
    /// 导出了几条待办
    pub count: usize,
    /// 导出 PDF 时 WebView2 没能直接存成 PDF、退回了系统的打印对话框时是没做成的原因（path 处没有文件，
    /// 用户在打印对话框里自己存）；别的时候是 null
    pub print_dialog: Option<String>,
}

/// 要导出的一条待办
#[derive(Debug, Clone)]
pub struct Item {
    pub workspace: String,
    pub project: String,
    pub title: String,
    /// 正文开头（同侧栏），没有标题时当标题
    pub preview: String,
    pub done: bool,
    pub pinned: bool,
    /// 优先级：3 高、2 中、1 低、0 无
    pub priority: u8,
    /// 标签，按加上的先后
    pub tags: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub done_at: Option<i64>,
    pub content: String,
    /// .md 文件所在的文件夹（哪一级的项目都是它自己的文件夹）：正文里的相对路径（如图片的 .assets/{id}/…）相对于它
    pub dir: PathBuf,
}

impl Item {
    fn read(store: &Store, ws: &str, project: &str, id: &str) -> Result<Item> {
        let d = store.read_todo(ws, project, id)?;
        let dir = Path::new(&d.path).parent().map(Path::to_path_buf).unwrap_or_default();
        let s = d.summary;
        Ok(Item {
            workspace: ws.to_string(),
            project: project.to_string(),
            title: s.title,
            preview: s.preview,
            done: s.done,
            pinned: s.pinned,
            priority: s.priority,
            tags: s.tags,
            created_at: s.created_at,
            updated_at: s.updated_at,
            done_at: s.done_at,
            content: d.content,
            dir,
        })
    }

    /// 显示的标题和它是不是取自正文开头
    fn heading(&self) -> (String, bool) {
        heading_of(&self.title, &self.preview)
    }
}

/// 标题：没有标题时是正文开头（太长的截短），正文也是空的时是「空白待办」；第二个值是不是取自正文
fn heading_of(title: &str, preview: &str) -> (String, bool) {
    let title = title.trim();
    if !title.is_empty() {
        return (title.to_string(), false);
    }
    let preview = preview.trim();
    if preview.is_empty() {
        return (BLANK_TITLE.to_string(), true);
    }
    let mut text: String = preview.chars().take(UNTITLED_CHARS).collect();
    if preview.chars().nth(UNTITLED_CHARS).is_some() {
        text.push('…');
    }
    (text, true)
}

/// 一个项目里要导出的待办，和它的各级子项目（每个是下一级的一章）
#[derive(Debug, Clone)]
pub struct Section {
    pub project: String,
    pub items: Vec<Item>,
    /// 不含已完成时从这个项目自己的待办里去掉了几条
    pub dropped: usize,
    /// 下一级子项目，按侧栏的顺序
    pub children: Vec<Section>,
}

impl Section {
    /// 导出了几条（连同各级子项目）
    fn count(&self) -> usize {
        self.items.len() + self.children.iter().map(Section::count).sum::<usize>()
    }

    /// 去掉了几条（连同各级子项目）
    fn dropped_all(&self) -> usize {
        self.dropped + self.children.iter().map(Section::dropped_all).sum::<usize>()
    }

    /// 导出的里面已完成几条（连同各级子项目）
    fn done(&self) -> usize {
        self.items.iter().filter(|i| i.done).count() + self.children.iter().map(Section::done).sum::<usize>()
    }

    /// 各级子项目一共几个
    fn descendants(&self) -> usize {
        self.children.iter().map(|c| 1 + c.descendants()).sum()
    }
}

/// 要导出的全部内容
#[derive(Debug, Clone)]
pub struct Document {
    pub scope: Scope,
    pub workspace: String,
    pub include_done: bool,
    /// 导出一条待办时是它所在的项目（只有这一条、没有子项目），导出项目时是这个项目；导出工作区时是工作区本身：
    /// project 是空的、没有自己的待办，各顶层项目是它的 children
    pub root: Section,
}

impl Document {
    /// 导出了几条
    pub fn count(&self) -> usize {
        self.root.count()
    }

    /// 范围里一共几条、其中已完成几条（连同各级子项目，包括不含已完成时去掉的）
    fn stats(&self) -> (usize, usize) {
        let dropped = self.root.dropped_all();
        (self.count() + dropped, self.root.done() + dropped)
    }

    /// 文档的标题：待办的标题、项目的路径（父项目 / 子项目 / …）、工作区名
    pub fn title(&self) -> String {
        match self.scope {
            Scope::Todo => self.root.items.first().map(|i| i.heading().0).unwrap_or_default(),
            Scope::Project => project_label(&self.root.project),
            Scope::Workspace => self.workspace.clone(),
        }
    }
}

/// 按前端给的顺序把要导出的待办读出来，项目树原样留着。导出一条时它不在了要报错；导出项目、工作区时，
/// 前端排好序之后才被删掉、移走的待办跳过，项目（各级子项目也是）、工作区不在了（前端读完数据之后还要等确认框、
/// 「另存为」对话框，这期间在外部被删掉、改了名）、待办还在却读不出来时报错，不写出一份少了东西的文件
pub fn collect(store: &Store, req: &Request) -> Result<Document> {
    let root = match req.scope {
        Scope::Workspace => {
            if store.workspace_path(&req.workspace).is_err() {
                return Err("工作区不存在，可能已被删除或改名".into());
            }
            Section {
                project: String::new(),
                items: Vec::new(),
                dropped: 0,
                children: req.groups.iter().map(|g| read_group(store, req, g)).collect::<Result<_>>()?,
            }
        }
        Scope::Project | Scope::Todo => match req.groups.as_slice() {
            [g] if req.scope == Scope::Todo || store.project_path(&req.workspace, &g.project).is_ok() => read_group(store, req, g)?,
            // 前端读数据时（或之后）这个项目已经不在了（刚被删掉、改名、移走）
            _ => return Err("项目不存在，可能已被删除或移动".into()),
        },
    };
    let doc = Document { scope: req.scope, workspace: req.workspace.clone(), include_done: req.include_done, root };
    if req.scope == Scope::Todo && doc.count() == 0 {
        return Err("待办不存在，可能已被删除或移动".into());
    }
    Ok(doc)
}

/// 读出项目树上的一个项目和它的各级子项目。导出项目、工作区时：项目不在了报错；待办读不出来时看它还在不在，不在了
/// （前端读完数据之后才被删掉、移走）跳过，还在（被别的程序独占着、没有读的权限）报错，写明是哪一条
fn read_group(store: &Store, req: &Request, g: &Group) -> Result<Section> {
    let label = project_label(&g.project);
    let project_gone = || store.project_path(&req.workspace, &g.project).is_err();
    let gone = || format!("项目「{label}」不存在，可能已被删除或移动");
    if req.scope != Scope::Todo && project_gone() {
        return Err(gone());
    }
    let mut section = Section { project: g.project.clone(), items: Vec::new(), dropped: 0, children: Vec::new() };
    for id in &g.ids {
        let item = match Item::read(store, &req.workspace, &g.project, id) {
            Ok(item) => item,
            Err(e) if req.scope == Scope::Todo => return Err(e),
            Err(_) if project_gone() => return Err(gone()),
            Err(_) if store.todo_path(&req.workspace, &g.project, id).is_err() => continue,
            Err(e) => return Err(format!("「{label}」里的待办「{id}」读不出来（{e}）")),
        };
        if item.done && !req.include_done {
            section.dropped += 1;
        } else {
            section.items.push(item);
        }
    }
    section.children = g.children.iter().map(|c| read_group(store, req, c)).collect::<Result<_>>()?;
    Ok(section)
}

// ---------------------------------------------------------------------------
// 文件名
// ---------------------------------------------------------------------------

/// 默认文件名的来源（还没去掉不能用的字符）：待办的标题（没有标题时正文开头）、项目的路径（见 project_base）、工作区名
pub fn default_name(store: &Store, workspace: &str, project: Option<&str>, todo: Option<&str>) -> String {
    match (project, todo) {
        (Some(p), Some(id)) => store
            .read_todo(workspace, p, id)
            .map(|d| {
                let title = d.summary.title.trim();
                if title.is_empty() { d.summary.preview } else { title.to_string() }
            })
            .unwrap_or_default(),
        (Some(p), None) => project_base(p),
        _ => workspace.to_string(),
    }
}

/// 项目的默认文件名：各级用「 - 」连起来（「需求 - 前端 - 组件」）；超过 80 个字时留下顶层项目和后面放得下的那几级，
/// 中间换成「…」（「需求 - … - 组件 - 按钮」），项目自己的名字总在；顶层项目和它自己也放不下时由 file_name 截短
fn project_base(project: &str) -> String {
    let parts: Vec<&str> = project.split(store::PROJECT_SEP).collect();
    let full = parts.join(" - ");
    if full.chars().count() <= MAX_FILE_NAME_CHARS || parts.len() <= 2 {
        return full;
    }
    // 留下最后 k 级（至少一级，最多到只折叠掉一级）
    let collapsed = |k: usize| format!("{} - … - {}", parts[0], parts[parts.len() - k..].join(" - "));
    let k = (1..=parts.len() - 2)
        .rev()
        .find(|&k| collapsed(k).chars().count() <= MAX_FILE_NAME_CHARS)
        .unwrap_or(1);
    collapsed(k)
}

/// 默认文件名：不能用在文件名里的字符换成「_」，去掉首尾的空格和「.」，截短，Windows 的保留名称后面加「_」，加上扩展名
pub fn file_name(base: &str, format: Format) -> String {
    let trim = |s: &str| s.trim_matches(|c: char| c.is_whitespace() || c == '.').to_string();
    let cleaned: String = base
        .chars()
        .map(|c| if store::INVALID_CHARS.contains(&c) || c.is_control() { '_' } else { c })
        .collect();
    let cut: String = trim(&cleaned).chars().take(MAX_FILE_NAME_CHARS).collect();
    let mut name = trim(&cut);
    if name.is_empty() {
        name = FALLBACK_NAME.to_string();
    }
    if store::is_reserved_name(&name) {
        // CON.txt 这样带扩展名的也算保留名称：加在第一个「.」前面
        let at = name.find('.').unwrap_or(name.len());
        name.insert(at, '_');
    }
    format!("{name}.{}", format.ext())
}

/// 「另存为」里输入的文件名没带扩展名（或带的不是这一种）时补上
pub fn with_extension(path: &Path, format: Format) -> PathBuf {
    let ok = path.extension().is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(format.ext()));
    if ok {
        return path.to_path_buf();
    }
    let mut s = path.as_os_str().to_os_string();
    s.push(".");
    s.push(format.ext());
    PathBuf::from(s)
}

/// 导出 PDF 之前先看能不能写到 path：文件夹不在了、文件被别的程序占用时返回原因（这时不退回打印对话框，
/// 换个地方就行）。已有的文件不动，为了试而新建的空文件随即删掉；选的位置在数据目录里时，记成软件自己写的
/// （store.rs 的 OwnWrites），监听数据目录时不会因为它不在了（不知道原来是不是文件夹）而刷新
pub fn check_writable(path: &Path) -> Result<()> {
    let existed = path.exists();
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .map_err(|e| format!("无法保存到 {}：{e}", path.display()))?;
    if !existed {
        let _ = std::fs::remove_file(path);
        store::note_own(path);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 导出 PDF 用的窗口（lib.rs 的 print_pdf）：和 Tauri 无关的算法放在这里，测试壳里也测得到
// ---------------------------------------------------------------------------

/// 打印用的窗口的大小（逻辑像素，不含标题栏和边框）：看不见的时候就是这么大，退回打印对话框、显示出来时最大也是这么大
pub const PRINT_WINDOW_SIZE: (f64, f64) = (800.0, 1000.0);
/// 退回打印对话框、显示出来时，在屏幕的工作区里左右、上下一共留出多少（逻辑像素，含标题栏和边框）
const PRINT_WINDOW_MARGIN: (f64, f64) = (48.0, 96.0);
/// 屏幕再小也不比这个小（再小就看不清了）
const PRINT_WINDOW_MIN: (f64, f64) = (320.0, 240.0);

/// 退回打印对话框时窗口的大小（逻辑像素，不含标题栏和边框）：area 是要放在的那块屏幕的工作区（去掉任务栏，逻辑像素）。
/// 留出边距后放得下时是 PRINT_WINDOW_SIZE，放不下（屏幕放大了显示、分辨率低）时缩小到放得下
pub fn print_window_size(area: (f64, f64)) -> (f64, f64) {
    let fit = |area: f64, max: f64, margin: f64, min: f64| (area - margin).min(max).max(min).floor();
    (
        fit(area.0, PRINT_WINDOW_SIZE.0, PRINT_WINDOW_MARGIN.0, PRINT_WINDOW_MIN.0),
        fit(area.1, PRINT_WINDOW_SIZE.1, PRINT_WINDOW_MARGIN.1, PRINT_WINDOW_MIN.1),
    )
}

/// 能交给默认的浏览器 / 邮件程序打开的链接：只有网页和邮件地址（lib.rs 的 open_web_link：正文里 Ctrl+单击的链接、
/// 退回打印对话框时窗口里点的链接），免得点了链接就运行了本地程序
pub fn is_web_link(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|p| lower.starts_with(p) && lower.len() > p.len())
}

/// 打印用的窗口要去别的地址时（点了链接）怎么办
#[derive(Debug, PartialEq, Eq)]
pub enum PrintNavigation {
    /// 还是导出的这一页（一开始加载它，目录、脚注这些锚点，刷新）：照常
    Stay,
    /// 网页、邮件链接：交给默认的浏览器 / 邮件程序打开，窗口里不动
    Browser,
    /// 别的（本地的文件、相对路径、data: 等）：不理
    Block,
}

/// 打印用的窗口要去 url 时怎么办：窗口里一直是导出的这一页，点了链接也不跳走（跳走了回不来）。doc 是这一页（临时文件）的地址
pub fn print_navigation(url: &str, doc: &str) -> PrintNavigation {
    if same_document(url, doc) {
        PrintNavigation::Stay
    } else if is_web_link(url) {
        PrintNavigation::Browser
    } else {
        PrintNavigation::Block
    }
}

/// 去掉 # 后面的锚点、还原 %xx 的转义之后是不是同一个地址；不分大小写（Windows 的路径不分，WebView2 报来的地址和
/// 交给它的写法可能不一样）
fn same_document(a: &str, b: &str) -> bool {
    let key = |url: &str| {
        let base = url.split_once('#').map_or(url, |(base, _)| base);
        percent_encoding::percent_decode_str(base).decode_utf8_lossy().to_lowercase()
    };
    key(a) == key(b)
}

/// 导出 PDF 时写在系统的临时文件夹里的 HTML：todolist-export-{进程号}-{序号}.html
const TEMP_HTML_PREFIX: &str = "todolist-export-";
/// 启动时清理临时文件夹：最后修改超过这么久的，不管是谁写的都算丢下的
const TEMP_HTML_KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// 导出 PDF 的临时文件名：进程号为 pid 的进程写的第 n 个
pub fn temp_html_name(pid: u32, n: u64) -> String {
    format!("{TEMP_HTML_PREFIX}{pid}-{n}.html")
}

/// 文件名是导出 PDF 的临时文件（temp_html_name 的样子）时返回写它的进程号
pub fn temp_html_pid(name: &str) -> Option<u32> {
    let (pid, n) = name.strip_prefix(TEMP_HTML_PREFIX)?.strip_suffix(".html")?.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(n) {
        return None;
    }
    pid.parse().ok()
}

/// 启动时清理系统的临时文件夹：进程号为 pid 的进程写的临时文件是不是丢下的（退出时没删成：程序崩溃了、被结束了、
/// 关机了）。me 是这个进程，live 表示这次运行中还在用（lib.rs 记着的），age 是最后修改到现在多久（读不出来时 None），
/// running(pid) 是那个进程还在不在运行：
/// - 这次运行中还在用的不删
/// - 进程号和这个进程一样、又不是这次运行在用的：以前用过同一个进程号的进程留下的，删
/// - 写它的进程不在了的删；超过一天的也删（那个进程号可能又被别的程序用上了）
///
/// 软件只开得了一个（单实例插件），但换了 identifier 的测试版、端到端测试版能和安装版同时开着、用同一个临时文件夹：
/// 别的实例开着的退回打印对话框的窗口可能还要用它的临时文件，进程还在、又不到一天的不删
pub fn abandoned_temp_html(pid: u32, me: u32, live: bool, age: Option<Duration>, running: impl FnOnce(u32) -> bool) -> bool {
    if live {
        return false;
    }
    pid == me || age.is_some_and(|a| a >= TEMP_HTML_KEEP) || !running(pid)
}

// ---------------------------------------------------------------------------
// 整个文档
// ---------------------------------------------------------------------------

/// HTML 里的文字、属性值转义
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// 年-月-日 时:分（本地时间）
fn time(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .earliest()
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// 显示用的项目路径：父项目 / 子项目 / …（导出的文件里地方够，不折叠）
fn project_label(project: &str) -> String {
    project.split(store::PROJECT_SEP).collect::<Vec<_>>().join(" / ")
}

fn leaf_name(project: &str) -> &str {
    project.rsplit(store::PROJECT_SEP).next().unwrap_or(project)
}

fn is_sub_project(project: &str) -> bool {
    project.contains(store::PROJECT_SEP)
}

fn percent(done: usize, total: usize) -> usize {
    if total == 0 { 0 } else { (done * 100 + total / 2) / total }
}

/// 目录、正文里的锚点：按在文档里出现的先后编号
fn item_anchor(n: usize) -> String {
    format!("todo-{n}")
}

fn chapter_anchor(n: usize) -> String {
    format!("chapter-{n}")
}

/// 文档里依次出现的东西：正文和目录按同一个顺序走，锚点的编号对得上
enum Block<'a> {
    /// 一章开始：第几章（锚点）、第几级（1 是导出的项目的子项目、导出工作区时的顶层项目，往下一级加一）、
    /// 它外面那几章的名字（从一级的章往下）
    Open { n: usize, depth: usize, section: &'a Section, trail: Vec<&'a str> },
    /// 一条待办：第几条（锚点）、所在的章是第几级（导出的项目自己的待办是 0）
    Todo { n: usize, depth: usize, item: &'a Item },
    /// 没有待办（也没有子项目）的一章写什么
    Empty(&'static str),
    /// 一章结束
    Close,
}

/// 按顺序列出文档里的东西：每个项目自己的待办在前，各级子项目依次作为下一级的章（递归，层数不限）
fn blocks(doc: &Document) -> Vec<Block<'_>> {
    fn walk<'a>(s: &'a Section, trail: &mut Vec<&'a str>, out: &mut Vec<Block<'a>>, counter: &mut (usize, usize)) {
        let depth = trail.len();
        for item in &s.items {
            out.push(Block::Todo { n: counter.1, depth, item });
            counter.1 += 1;
        }
        if s.items.is_empty() && s.children.is_empty() {
            out.push(Block::Empty(if s.dropped > 0 { "没有未完成的待办" } else { "没有待办" }));
        }
        for c in &s.children {
            out.push(Block::Open { n: counter.0, depth: depth + 1, section: c, trail: trail.clone() });
            counter.0 += 1;
            trail.push(leaf_name(&c.project));
            walk(c, trail, out, counter);
            trail.pop();
            out.push(Block::Close);
        }
    }
    let mut out = Vec::new();
    walk(&doc.root, &mut Vec::new(), &mut out, &mut (0, 0));
    out
}

/// 第 depth 级的章的标题用 h几：一级是 h1，越深越小，最深到 h6
fn chapter_heading(depth: usize) -> usize {
    depth.clamp(1, MAX_HEADING)
}

/// 第 depth 级的章里待办的标题用 h几：比章的标题低一级（导出的项目自己的和一级的章里的都是 h2），最深到 h6
fn todo_heading(depth: usize) -> usize {
    (depth + 1).clamp(2, MAX_HEADING)
}

/// 样式上分几档：一级、二级的章各一档，三级和更深的一档
fn depth_class(depth: usize) -> usize {
    depth.min(3)
}

/// 整个文档的 HTML；now 是导出时间
pub fn render(doc: &Document, now: chrono::DateTime<Local>) -> String {
    let single = doc.scope == Scope::Todo;
    let blocks = blocks(doc);
    let mut body = String::new();
    if !single {
        body.push_str("<div class=\"cover-page\">");
        body.push_str(&cover(doc, now));
        body.push_str(&toc(doc, &blocks));
        body.push_str("</div>");
    }
    // 导出的项目自己的待办（导出工作区时没有）在前，不另起一章
    let own = blocks.iter().take_while(|b| !matches!(b, Block::Open { .. })).count();
    let (head, rest) = blocks.split_at(own);
    if !head.is_empty() {
        body.push_str("<section class=\"own\">");
        head.iter().for_each(|b| push_block(&mut body, b, single));
        body.push_str("</section>");
    }
    rest.iter().for_each(|b| push_block(&mut body, b, single));
    let _ = write!(body, "<footer class=\"doc-foot\">由待办清单导出于 {}</footer>", now.format("%Y-%m-%d %H:%M"));
    format!(
        "<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"color-scheme\" content=\"light\">\n<meta name=\"generator\" content=\"待办清单\">\n\
         <title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main class=\"page{}\">\n{body}\n</main>\n</body>\n</html>\n",
        esc(&doc.title()),
        if single { " single" } else { "" },
    )
}

/// 正文里的一处：一条待办、没有待办的说明、一章的开始（标题）和结束
fn push_block(body: &mut String, b: &Block, single: bool) {
    match b {
        Block::Todo { n, depth, item } => {
            let tag = if single { 1 } else { todo_heading(*depth) };
            body.push_str(&item_html(item, &item_anchor(*n), tag));
        }
        Block::Empty(note) => {
            let _ = write!(body, "<p class=\"empty\">{note}</p>");
        }
        Block::Open { n, depth, section, trail } => {
            let h = chapter_heading(*depth);
            // 二级和更深的章前面用灰色的小字写上它外面那几章，翻到哪一页都看得出在哪里
            let path = if trail.is_empty() {
                String::new()
            } else {
                format!("<span class=\"chapter-path\">{} / </span>", esc(&trail.join(" / ")))
            };
            let _ = write!(
                body,
                "<section class=\"chapter depth-{}\" id=\"{}\"><h{h} class=\"chapter-title\">{path}{}</h{h}>",
                depth_class(*depth),
                chapter_anchor(*n),
                esc(leaf_name(&section.project)),
            );
        }
        Block::Close => body.push_str("</section>"),
    }
}

/// 封面：项目 / 工作区名，路径和各级子项目数（项目）或项目数（工作区），待办数（连同各级子项目）、完成进度、导出时间，
/// 不含已完成时写明去掉了几条
fn cover(doc: &Document, now: chrono::DateTime<Local>) -> String {
    let (total, done) = doc.stats();
    let progress = percent(done, total);
    let mut info = String::new();
    let row = |info: &mut String, k: &str, v: &str| {
        let _ = write!(info, "<dt>{k}</dt><dd>{v}</dd>");
    };
    let subs = |top: usize| doc.root.descendants() - top;
    let kind = match doc.scope {
        Scope::Workspace => {
            let top = doc.root.children.len();
            let deeper = subs(top);
            let more = if deeper > 0 { format!("（另有各级子项目 {deeper} 个）") } else { String::new() };
            row(&mut info, "项目", &format!("{top} 个{more}"));
            "工作区"
        }
        _ => {
            let path = format!("{} / {}", doc.workspace, project_label(&doc.root.project));
            row(&mut info, "项目路径", &esc(&path));
            let deeper = subs(0);
            if deeper > 0 {
                row(&mut info, "子项目", &format!("{deeper} 个（含各级）"));
            }
            if is_sub_project(&doc.root.project) { "子项目" } else { "项目" }
        }
    };
    row(&mut info, "待办", &format!("{total} 条（已完成 {done} 条，未完成 {} 条）", total - done));
    row(
        &mut info,
        "完成进度",
        &format!("<span class=\"progress\"><span style=\"width: {progress}%\"></span></span>{progress}%"),
    );
    row(&mut info, "导出时间", &now.format("%Y-%m-%d %H:%M").to_string());
    let dropped = total - doc.count();
    if !doc.include_done && dropped > 0 {
        row(&mut info, "说明", &format!("不含已完成的 {dropped} 条待办"));
    }
    format!(
        "<header class=\"cover\"><div class=\"cover-kind\">{kind}</div><h1 class=\"cover-title\">{}</h1><dl class=\"cover-info\">{info}</dl></header>",
        esc(&doc.title()),
    )
}

/// 目录：每条待办一行（点了跳过去，已完成的标出来），各级子项目的章一层层缩进，章里是它自己的待办和下一级的章
fn toc(doc: &Document, blocks: &[Block]) -> String {
    let mut out = String::from("<nav class=\"toc\"><h2>目录</h2><ul>");
    for b in blocks {
        match b {
            Block::Todo { n, item, .. } => {
                let (text, untitled) = item.heading();
                let _ = write!(
                    out,
                    "<li class=\"toc-todo\"><a href=\"#{}\"{}>{}</a>{}</li>",
                    item_anchor(*n),
                    if untitled { " class=\"untitled\"" } else { "" },
                    esc(&text),
                    if item.done { "<span class=\"toc-done\">已完成</span>" } else { "" },
                );
            }
            Block::Open { n, section, .. } => {
                let _ = write!(
                    out,
                    "<li class=\"toc-chapter\"><a href=\"#{}\">{}</a><ul>",
                    chapter_anchor(*n),
                    esc(leaf_name(&section.project)),
                );
            }
            Block::Close => out.push_str("</ul></li>"),
            Block::Empty(_) => {}
        }
    }
    out.push_str("</ul>");
    if doc.count() == 0 && doc.root.children.is_empty() {
        // 同正文里那一句
        out.push_str(if doc.root.dropped > 0 { "<p class=\"empty\">没有未完成的待办</p>" } else { "<p class=\"empty\">没有待办</p>" });
    }
    out.push_str("</nav>");
    out
}

/// 标签的颜色有几种（同前端 tags.ts 的 TAG_COLORS，样式里的 .label.tag-c0 ～ .tag-c8）
const TAG_COLORS: u32 = 9;

/// 标签的颜色（0 ～ TAG_COLORS-1）：同前端 tags.ts 的 tagColor（按名字的小写算），同名的标签在软件里、导出的文件里
/// 都是同一个颜色
fn tag_color(tag: &str) -> u32 {
    tag.to_lowercase().chars().fold(0u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32)) % TAG_COLORS
}

/// 优先级的小旗子（颜色跟着外面的 .prio-N）
const FLAG_SVG: &str = "<svg class=\"flag\" viewBox=\"0 0 16 16\" aria-hidden=\"true\">\
    <path d=\"M3.5 1v14\" stroke=\"currentColor\" stroke-width=\"1.6\" stroke-linecap=\"round\"/>\
    <path d=\"M4.2 2h9.3l-2.4 3.6 2.4 3.6H4.2z\" fill=\"currentColor\"/></svg>";

/// 元信息里的优先级：「高优先级」等，前面是同色的小旗子；无优先级时什么都不写
fn priority_html(priority: u8) -> String {
    let label = match priority {
        3 => "高",
        2 => "中",
        1 => "低",
        _ => return String::new(),
    };
    format!("<span class=\"prio prio-{priority}\">{FLAG_SVG}{label}优先级</span>")
}

/// 一条待办：标题（h{tag}）、状态、置顶、优先级、标签、所在的位置、时间，然后是渲染后的正文
fn item_html(item: &Item, anchor: &str, tag: usize) -> String {
    let (text, untitled) = item.heading();
    let mut meta = String::new();
    meta.push_str(if item.done { "<span class=\"tag done\">已完成</span>" } else { "<span class=\"tag doing\">进行中</span>" });
    if item.pinned {
        meta.push_str("<span class=\"tag pinned\">已置顶</span>");
    }
    meta.push_str(&priority_html(item.priority));
    for t in &item.tags {
        let _ = write!(meta, "<span class=\"label tag-c{}\">{}</span>", tag_color(t), esc(t));
    }
    let place = format!("{} / {}", item.workspace, project_label(&item.project));
    let _ = write!(meta, "<span class=\"todo-where\">{}</span>", esc(&place));
    let mut times = format!("<span>创建于 {}</span><span>最后修改 {}</span>", time(item.created_at), time(item.updated_at));
    if let (true, Some(at)) = (item.done, item.done_at) {
        let _ = write!(times, "<span>完成于 {}</span>", time(at));
    }
    let content = if item.content.trim().is_empty() {
        "<p class=\"empty\">（没有正文）</p>".to_string()
    } else {
        markdown(&item.content, &item.dir, &format!("{anchor}-"))
    };
    format!(
        "<article class=\"todo\" id=\"{anchor}\"><header class=\"todo-head\"><h{tag} class=\"todo-title{}\">{}</h{tag}>\
         <div class=\"todo-meta\">{meta}</div><div class=\"todo-times\">{times}</div></header>\
         <div class=\"todo-body md\">{content}</div></article>",
        if untitled { " untitled" } else { "" },
        esc(&text),
    )
}

// ---------------------------------------------------------------------------
// 正文：Markdown → 安全的 HTML
// ---------------------------------------------------------------------------

/// 正文渲染成 HTML（已做安全处理）。dir 是 .md 所在的文件夹（相对路径的图片相对于它），
/// key 加在脚注的 id 前面，一份文档里几条待办的脚注不会撞上
pub fn markdown(md: &str, dir: &Path, key: &str) -> String {
    let parsed = parse_markdown(md);
    let events: Vec<Event> = TextMergeStream::new(done_tasks(md, highlights(md, parsed)).into_iter()).collect();
    let html = with_footnotes(inline_pass(events, dir), key);
    sanitizer(dir.to_path_buf()).clean(&html).to_string()
}

/// 正文解析成事件（带着在源码里的位置）。Markdown 写的图片的地址照编辑器的规则去掉了转义（见 image_dests）
fn parse_markdown(md: &str) -> Vec<(Event<'_>, Range<usize>)> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    let mut parser = Parser::new_ext(md, options).into_offset_iter();
    let mut events: Vec<(Event, Range<usize>)> = parser.by_ref().collect();
    image_dests(md, &mut events, parser.reference_definitions());
    events
}

/// `==高亮==` 换成 &lt;mark&gt;。pulldown-cmark 没有这个语法，照编辑器的规则（src/editor/highlightMark.ts，两边要一起改）
/// 在文字里认：正好两个 =（三个以上连着的不算）；开头的 == 后面、结尾的 == 前面紧挨着字（是空白或在开头、结尾的不算）；
/// 结尾的配同一层（同一段、同一个加粗、同一格……）里前面最近的、还没配上的开头。按源码里的位置看：转义了的 =（`\=`，
/// 它的文字从 \ 后面起头）、字符引用（`&#61;`，文字和源码对不上）不算；行内代码是 Code 事件、不是文字，代码块和
/// 图片的说明文字里的也不算。要在合并相邻的文字之前做，合并以后就看不出哪个 = 是转义来的
fn highlights<'a>(md: &str, events: Vec<(Event<'a>, Range<usize>)>) -> Vec<(Event<'a>, Range<usize>)> {
    let src = md.as_bytes();
    let blank = |c: Option<char>| c.is_none_or(char::is_whitespace);
    // 每个文字事件里配上了的 ==：（在这段文字里的位置，是不是开头的）
    let mut found: Vec<Vec<(usize, bool)>> = vec![Vec::new(); events.len()];
    // 每一层里还没配上的开头的 ==：（第几个事件，在它的文字里的位置）
    let mut open: Vec<Vec<(usize, usize)>> = vec![Vec::new()];
    let mut skip = 0usize;
    for (i, (e, r)) in events.iter().enumerate() {
        match e {
            Event::Start(tag) => {
                if matches!(tag, Tag::CodeBlock(_) | Tag::Image { .. }) {
                    skip += 1;
                }
                open.push(Vec::new());
            }
            Event::End(tag) => {
                if matches!(tag, TagEnd::CodeBlock | TagEnd::Image) {
                    skip = skip.saturating_sub(1);
                }
                open.pop();
            }
            Event::Text(text) if skip == 0 && md.get(r.clone()) == Some(text.as_ref()) => {
                let b = text.as_bytes();
                let mut j = 0;
                while j + 1 < b.len() {
                    let p = r.start + j;
                    let escaped = j == 0 && p > 0 && src[p - 1] == b'\\';
                    let run = (p > 0 && src[p - 1] == b'=') || src.get(p + 2) == Some(&b'=');
                    if b[j] != b'=' || b[j + 1] != b'=' || escaped || run {
                        j += 1;
                        continue;
                    }
                    let close = !blank(md[..p].chars().next_back());
                    let opening = !blank(md[p + 2..].chars().next());
                    if let Some(level) = open.last_mut() {
                        match (close, level.last()) {
                            (true, Some(&(ei, ej))) => {
                                level.pop();
                                found[ei].push((ej, true));
                                found[i].push((j, false));
                            }
                            _ if opening => level.push((i, j)),
                            _ => {}
                        }
                    }
                    j += 2;
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(events.len());
    for ((e, r), mut marks) in events.into_iter().zip(found) {
        let Event::Text(text) = e else {
            out.push((e, r));
            continue;
        };
        if marks.is_empty() {
            out.push((Event::Text(text), r));
            continue;
        }
        marks.sort_unstable();
        let mut at = 0;
        for (j, opening) in marks {
            if j > at {
                out.push((Event::Text(text[at..j].to_string().into()), 0..0));
            }
            out.push((Event::InlineHtml(if opening { "<mark>" } else { "</mark>" }.into()), 0..0));
            at = j + 2;
        }
        if at < text.len() {
            out.push((Event::Text(text[at..].to_string().into()), 0..0));
        }
    }
    out
}

/// 已完成的任务项（连同其与下一个任务项之间的连续内容）加上 `task-done` 样式，照编辑器的规则
/// （src/editor/taskDone.ts，两边要一起改）：
/// - 勾掉的任务项覆盖它自己的整个列表项（含缩进在里面的多段、子任务、子列表、代码块、引用等），以及紧接在它后面、
///   同一容器内没有被空行隔断的后续块，直到下一个同级或更外层的任务项、未缩进的空行、同级标题 / 分隔线或容器结束
/// - 列表里的项标成 `<li class="task-done">`（合法的 HTML5，不破坏 `<ul>`/`<ol>` 结构），列表外的后续块包一层
///   `<div class="task-done">…</div>`
fn done_tasks<'a>(md: &str, events: Vec<(Event<'a>, Range<usize>)>) -> Vec<Event<'a>> {
    let mut match_end = vec![0usize; events.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (i, (e, _)) in events.iter().enumerate() {
        match e {
            Event::Start(_) => stack.push(i),
            Event::End(_) => {
                if let Some(open) = stack.pop() {
                    match_end[open] = i;
                }
            }
            _ => {}
        }
    }
    let mut done_items: HashSet<usize> = HashSet::new();
    let mut done_blocks: HashSet<usize> = HashSet::new();
    walk_done_container(md, &events, &match_end, 0, events.len(), 0, &mut done_items, &mut done_blocks);

    let mut out = Vec::with_capacity(events.len() + done_blocks.len() * 2);
    let mut end_items: HashSet<usize> = HashSet::new();
    let mut end_blocks: HashSet<usize> = HashSet::new();
    for (i, (e, _)) in events.into_iter().enumerate() {
        if done_blocks.contains(&i) {
            out.push(Event::Html("<div class=\"task-done\">\n".into()));
            end_blocks.insert(match_end[i]);
        }
        if done_items.contains(&i) {
            out.push(Event::Html("<li class=\"task-done\">".into()));
            end_items.insert(match_end[i]);
            continue;
        }
        if end_items.contains(&i) {
            out.push(Event::Html("</li>\n".into()));
            continue;
        }
        out.push(e);
        if end_blocks.contains(&i) {
            out.push(Event::Html("</div>\n".into()));
        }
    }
    out
}

/// 去掉行首最多 quote_depth 层引用标记 `>` 之后，byte_idx 所在的列（制表符按 4 格算，同 taskDone.ts）
fn column_after_quotes(line: &str, byte_idx: usize, quote_depth: usize) -> usize {
    let b = line.as_bytes();
    let limit = byte_idx.min(b.len());
    let mut i = 0;
    for _ in 0..quote_depth {
        while i < limit && matches!(b[i], b' ' | b'\t') {
            i += 1;
        }
        if i < limit && b[i] == b'>' {
            i += 1;
            if i < limit && matches!(b[i], b' ' | b'\t') {
                i += 1;
            }
        }
    }
    let mut col = 0;
    for ch in line[i..limit].chars() {
        col = if ch == '\t' { col + 4 - (col % 4) } else { col + 1 };
    }
    col
}

/// 这一行第一个非空白字符在当前引用层级里的缩进列
fn line_indent_col(md: &str, pos: usize, quote_depth: usize) -> usize {
    let p = pos.min(md.len());
    let line_start = md[..p].rfind('\n').map_or(0, |i| i + 1);
    let line_end = md[p..].find('\n').map_or(md.len(), |i| p + i);
    let line = md[line_start..line_end].trim_end_matches('\r');
    let b = line.as_bytes();
    let mut i = 0;
    for _ in 0..quote_depth {
        while i < b.len() && matches!(b[i], b' ' | b'\t') {
            i += 1;
        }
        if i < b.len() && b[i] == b'>' {
            i += 1;
            if i < b.len() && matches!(b[i], b' ' | b'\t') {
                i += 1;
            }
        }
    }
    let mut col = 0;
    while i < b.len() && matches!(b[i], b' ' | b'\t') {
        col = if b[i] == b'\t' { col + 4 - (col % 4) } else { col + 1 };
        i += 1;
    }
    col
}

/// 在 quote_depth 层引用里，这一行是不是空行
fn is_blank_in_quote(line: &str, quote_depth: usize) -> bool {
    let b = line.as_bytes();
    let mut i = 0;
    for _ in 0..quote_depth {
        while i < b.len() && matches!(b[i], b' ' | b'\t') {
            i += 1;
        }
        if i < b.len() && b[i] == b'>' {
            i += 1;
        } else {
            break;
        }
    }
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r') {
        i += 1;
    }
    i == b.len()
}

/// 范围 range 里最后一个非空行的行尾字节位置（不含换行符；至少是首行）
fn last_content_line_end(md: &str, range: &Range<usize>, quote_depth: usize) -> usize {
    let start = range.start.min(md.len());
    let first_start = md[..start].rfind('\n').map_or(0, |i| i + 1);
    let mut end = range.end.min(md.len());
    while end > start && matches!(md.as_bytes()[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    let mut cur_start = md[..end].rfind('\n').map_or(0, |i| i + 1);
    let mut cur_end = md[end..].find('\n').map_or(md.len(), |i| end + i);
    while cur_start > first_start && is_blank_in_quote(&md[cur_start..cur_end], quote_depth) {
        let prev = cur_start - 1;
        cur_end = prev;
        cur_start = md[..prev].rfind('\n').map_or(0, |i| i + 1);
    }
    while cur_end > cur_start && md.as_bytes()[cur_end - 1] == b'\r' {
        cur_end -= 1;
    }
    cur_end
}

/// prev_line_end 所在行和 next_start 所在行之间是不是隔着空行
fn has_blank_between(md: &str, prev_line_end: usize, next_start: usize, quote_depth: usize) -> bool {
    let next = next_start.min(md.len());
    let next_line_start = md[..next].rfind('\n').map_or(0, |i| i + 1);
    let mut pos = prev_line_end.min(md.len());
    if md.as_bytes().get(pos) == Some(&b'\r') {
        pos += 1;
    }
    if md.as_bytes().get(pos) == Some(&b'\n') {
        pos += 1;
    }
    while pos < next_line_start {
        let nl = md[pos..].find('\n').map_or(md.len(), |i| pos + i);
        if is_blank_in_quote(&md[pos..nl], quote_depth) {
            return true;
        }
        pos = (nl + 1).min(md.len());
    }
    false
}

struct TaskItemInfo {
    checked: bool,
    /// 列表符号在当前引用层级里的缩进列
    mark_col: usize,
    /// 列表项正文（任务框）开始的列
    content_col: usize,
    /// pulldown-cmark 对 `- [x] \n` 这种首行只有任务框的项会提前结束 Item
    early_closed: bool,
}

/// Start(Tag::Item)（在 idx..=end）是不是任务项
fn task_item_info(
    md: &str,
    events: &[(Event<'_>, Range<usize>)],
    idx: usize,
    end: usize,
    quote_depth: usize,
) -> Option<TaskItemInfo> {
    let (checked, marker_start, early_closed) = if idx + 1 < end {
        match &events[idx + 1] {
            (Event::TaskListMarker(c), r) => (*c, r.start, idx + 2 == end),
            (Event::Start(Tag::Paragraph), _) if idx + 2 < end => match &events[idx + 2] {
                (Event::TaskListMarker(c), r) => (*c, r.start, false),
                _ => return None,
            },
            _ => return None,
        }
    } else {
        return None;
    };
    let line_start = md[..marker_start.min(md.len())].rfind('\n').map_or(0, |i| i + 1);
    let prefix = &md[line_start..marker_start.min(md.len())];
    let b = prefix.as_bytes();
    let mut p = b.len();
    while p > 0 && matches!(b[p - 1], b' ' | b'\t') {
        p -= 1;
    }
    if p > 0 && matches!(b[p - 1], b'-' | b'*' | b'+') {
        p -= 1;
    } else if p > 0 && matches!(b[p - 1], b'.' | b')') {
        p -= 1;
        while p > 0 && b[p - 1].is_ascii_digit() {
            p -= 1;
        }
    }
    let mark_col = column_after_quotes(prefix, p, quote_depth);
    let content_col = column_after_quotes(prefix, b.len(), quote_depth);
    Some(TaskItemInfo { checked, mark_col, content_col, early_closed })
}

struct ActiveDone {
    last_line_end: usize,
    mark_col: usize,
    content_col: usize,
    /// 首行只有 `- [x] ` 被 pulldown-cmark 提前关掉 Item 时，后面的缩进块（即便隔着空行）仍属于这一项
    in_early_item: bool,
}

#[allow(clippy::too_many_arguments)]
fn walk_done_container(
    md: &str,
    events: &[(Event<'_>, Range<usize>)],
    match_end: &[usize],
    start: usize,
    end: usize,
    quote_depth: usize,
    done_items: &mut HashSet<usize>,
    done_blocks: &mut HashSet<usize>,
) {
    // 收集容器里平级排列的块：列表展平成它的各条 Item（同 taskDone.ts 的 containerBlocks）
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut i = start;
    while i < end {
        match &events[i].0 {
            Event::Start(Tag::List(_)) => {
                let list_end = match_end[i];
                let mut j = i + 1;
                while j < list_end {
                    if matches!(events[j].0, Event::Start(Tag::Item)) {
                        let item_end = match_end[j];
                        blocks.push((j, item_end));
                        j = item_end + 1;
                    } else {
                        j += 1;
                    }
                }
                i = list_end + 1;
            }
            Event::Start(_) => {
                let block_end = match_end[i];
                blocks.push((i, block_end));
                i = block_end + 1;
            }
            Event::Rule => {
                blocks.push((i, i));
                i += 1;
            }
            _ => i += 1,
        }
    }

    let mut active: Option<ActiveDone> = None;
    for (b_start, b_end) in blocks {
        let range = &events[b_start].1;
        let blank = active.as_ref().is_some_and(|a| has_blank_between(md, a.last_line_end, range.start, quote_depth));
        if blank {
            let indented_in_early = active.as_ref().is_some_and(|a| {
                a.in_early_item
                    && !matches!(events[b_start].0, Event::Start(Tag::FootnoteDefinition(_)) | Event::Rule)
                    && line_indent_col(md, range.start, quote_depth) >= a.content_col
            });
            if !indented_in_early {
                active = None;
            }
        }

        match &events[b_start].0 {
            Event::Start(Tag::Item) => {
                if let Some(info) = task_item_info(md, events, b_start, b_end, quote_depth) {
                    if let Some(a) = &mut active {
                        if info.mark_col > a.mark_col {
                            done_items.insert(b_start);
                            a.last_line_end = a.last_line_end.max(last_content_line_end(md, range, quote_depth));
                            a.in_early_item = false;
                            continue;
                        }
                        active = None;
                    }
                    if info.checked {
                        done_items.insert(b_start);
                        active = Some(ActiveDone {
                            last_line_end: last_content_line_end(md, range, quote_depth),
                            mark_col: info.mark_col,
                            content_col: info.content_col,
                            in_early_item: info.early_closed,
                        });
                    } else {
                        walk_done_container(md, events, match_end, b_start + 1, b_end, quote_depth, done_items, done_blocks);
                    }
                } else if let Some(a) = &mut active {
                    done_items.insert(b_start);
                    a.last_line_end = a.last_line_end.max(last_content_line_end(md, range, quote_depth));
                    if line_indent_col(md, range.start, quote_depth) < a.content_col {
                        a.in_early_item = false;
                    }
                } else {
                    walk_done_container(md, events, match_end, b_start + 1, b_end, quote_depth, done_items, done_blocks);
                }
            }
            Event::Start(Tag::Heading { .. }) | Event::Rule => {
                // 缩进在首行只有 `- [x] ` 的项里的标题也算该项内容；同级未缩进的标题 / 分隔线结束上一条
                if let Some(a) = &mut active {
                    if a.in_early_item
                        && matches!(events[b_start].0, Event::Start(Tag::Heading { .. }))
                        && line_indent_col(md, range.start, quote_depth) >= a.content_col
                    {
                        done_blocks.insert(b_start);
                        a.last_line_end = a.last_line_end.max(last_content_line_end(md, range, quote_depth));
                        continue;
                    }
                }
                active = None;
            }
            Event::Start(Tag::FootnoteDefinition(_)) => {
                active = None;
            }
            Event::Start(_) => {
                if let Some(a) = &mut active {
                    done_blocks.insert(b_start);
                    a.last_line_end = a.last_line_end.max(last_content_line_end(md, range, quote_depth));
                    if !matches!(events[b_start].0, Event::Start(Tag::Paragraph))
                        && line_indent_col(md, range.start, quote_depth) < a.content_col
                    {
                        a.in_early_item = false;
                    }
                } else if matches!(events[b_start].0, Event::Start(Tag::BlockQuote(_))) {
                    walk_done_container(md, events, match_end, b_start + 1, b_end, quote_depth + 1, done_items, done_blocks);
                }
            }
            _ => {}
        }
    }
}

/// 图片换成嵌进去的 &lt;img&gt;（或占位），正文里的网址、邮箱变成链接（代码块、链接里的不算）
fn inline_pass<'a>(events: Vec<Event<'a>>, dir: &Path) -> Vec<Event<'a>> {
    let mut out = Vec::with_capacity(events.len());
    let (mut code, mut link) = (0usize, 0usize);
    let mut it = events.into_iter();
    while let Some(e) = it.next() {
        match e {
            Event::Start(Tag::Image { dest_url, title, .. }) => {
                let alt = take_alt(&mut it);
                out.push(Event::InlineHtml(image_html(&dest_url, &title, &alt, dir).into()));
            }
            Event::Text(text) if code == 0 && link == 0 => linkify(text, &mut out),
            e => {
                match &e {
                    Event::Start(Tag::CodeBlock(_)) => code += 1,
                    Event::End(TagEnd::CodeBlock) => code = code.saturating_sub(1),
                    Event::Start(Tag::Link { .. }) => link += 1,
                    Event::End(TagEnd::Link) => link = link.saturating_sub(1),
                    _ => {}
                }
                out.push(e);
            }
        }
    }
    out
}

/// 图片的说明文字：一直读到这张图片结束（里面还可能有图片）
fn take_alt<'a>(it: &mut impl Iterator<Item = Event<'a>>) -> String {
    let mut alt = String::new();
    let mut depth = 0;
    for e in it {
        match e {
            Event::Start(Tag::Image { .. }) => depth += 1,
            Event::End(TagEnd::Image) if depth == 0 => break,
            Event::End(TagEnd::Image) => depth -= 1,
            Event::Text(t) | Event::Code(t) => alt.push_str(&t),
            Event::SoftBreak | Event::HardBreak => alt.push(' '),
            _ => {}
        }
    }
    alt
}

/// 一段文字里的网址、邮箱变成链接
fn linkify<'a>(text: CowStr<'a>, out: &mut Vec<Event<'a>>) {
    let links = autolinks(&text);
    if links.is_empty() {
        out.push(Event::Text(text));
        return;
    }
    let mut at = 0;
    for (range, href) in links {
        if range.start > at {
            out.push(Event::Text(text[at..range.start].to_string().into()));
        }
        // Email 类型的链接 pulldown-cmark 会自己加 mailto:，这里给的是完整的地址
        out.push(Event::Start(Tag::Link {
            link_type: LinkType::Autolink,
            dest_url: href.into(),
            title: "".into(),
            id: "".into(),
        }));
        out.push(Event::Text(text[range.clone()].to_string().into()));
        out.push(Event::End(TagEnd::Link));
        at = range.end;
    }
    if at < text.len() {
        out.push(Event::Text(text[at..].to_string().into()));
    }
}

/// 网址末尾不算在里面的中文标点
const TRAILING_CJK_PUNCTUATION: &str = "。，、；：！？…）】」』》〉”’";

/// 和正则的 \w 一样（只算 ASCII）
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// 文字里的网址、邮箱和它们的链接地址，照编辑器用的 lezer 的 GFM Autolink：`www.`、`http://`、`https://` 开头的网址，
/// 邮箱和 `mailto:`；前面紧挨着字母、数字、下划线的不算；网址末尾的标点、多出来的右括号不算
fn autolinks(text: &str) -> Vec<(Range<usize>, String)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii() || (i > 0 && is_word(b[i - 1])) {
            i += 1;
            continue;
        }
        if let Some((end, href)) = link_at(text, i) {
            out.push((i..end, href));
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// 从 i（ASCII 字符处）开始的网址、邮箱：结束的位置和链接地址
fn link_at(text: &str, i: usize) -> Option<(usize, String)> {
    let rest = &text[i..];
    if rest.starts_with("www.") {
        let end = url_end(text, i + 4)?;
        return Some((end, format!("http://{}", &text[i..end])));
    }
    for scheme in ["http://", "https://"] {
        if rest.starts_with(scheme) {
            let end = url_end(text, i + scheme.len())?;
            return Some((end, text[i..end].to_string()));
        }
    }
    let local = rest.bytes().take(101).take_while(|&c| is_word(c) || matches!(c, b'.' | b'+' | b'-')).count();
    if (1..=100).contains(&local) && rest.as_bytes().get(local) == Some(&b'@') {
        let end = email_end(text, i)?;
        return Some((end, format!("mailto:{}", &text[i..end])));
    }
    if rest.starts_with("mailto:") {
        let end = email_end(text, i + "mailto:".len())?;
        return Some((end, text[i..end].to_string()));
    }
    None
}

/// 网址（去掉了 www. / http:// 之后）在哪里结束：域名（至少两段，最后两段里不能有下划线）、端口、路径（到空白或 < 为止），
/// 再去掉末尾的标点 ?!.,:*_~ 和多出来的右括号。编辑器（lezer）只去掉这些英文标点，这里还去掉末尾的中文标点，
/// 「见 https://a.com/doc。」的句号不算在网址里
fn url_end(text: &str, from: usize) -> Option<usize> {
    let b = text.as_bytes();
    let label = |at: usize| (at..b.len()).find(|&j| !(is_word(b[j]) || b[j] == b'-')).unwrap_or(b.len());
    let mut j = label(from);
    if j == from {
        return None;
    }
    let mut labels = vec![from..j];
    while j < b.len() && b[j] == b'.' {
        let k = label(j + 1);
        if k == j + 1 {
            break;
        }
        labels.push(j + 1..k);
        j = k;
    }
    if labels.len() < 2 || labels[labels.len() - 2..].iter().any(|r| text[r.clone()].contains('_')) {
        return None;
    }
    if j < b.len() && b[j] == b':' {
        let k = (j + 1..b.len()).find(|&k| !b[k].is_ascii_digit()).unwrap_or(b.len());
        if k > j + 1 {
            j = k;
        }
    }
    if j < b.len() && b[j] == b'/' {
        j = text[j..].find(|c: char| c.is_whitespace() || c == '<').map_or(text.len(), |k| j + k);
    }
    let mut end = j;
    loop {
        let s = &text[from..end];
        match s.chars().last() {
            Some(c) if "?!.,:*_~".contains(c) => end -= 1,
            Some(c) if TRAILING_CJK_PUNCTUATION.contains(c) => end -= c.len_utf8(),
            Some(')') if s.matches(')').count() > s.matches('(').count() => end -= 1,
            _ => break,
        }
    }
    Some(end)
}

/// 邮箱（从 from 开始）在哪里结束：本地部分 @ 域名（至少有一个点）；末尾是 _ 或 - 的不算，末尾的点不算
fn email_end(text: &str, from: usize) -> Option<usize> {
    let b = text.as_bytes();
    let run = |at: usize, ok: &dyn Fn(u8) -> bool| (at..b.len()).find(|&j| !ok(b[j])).unwrap_or(b.len());
    let at = run(from, &|c| is_word(c) || matches!(c, b'.' | b'+' | b'-'));
    if at == from || b.get(at) != Some(&b'@') {
        return None;
    }
    let domain = run(at + 1, &|c| is_word(c) || c == b'-');
    if domain == at + 1 || b.get(domain) != Some(&b'.') {
        return None;
    }
    let end = run(domain + 1, &|c| is_word(c) || matches!(c, b'.' | b'-'));
    if end == domain + 1 {
        return None;
    }
    match b[end - 1] {
        b'_' | b'-' => None,
        b'.' => Some(end - 1),
        _ => Some(end),
    }
}

/// 脚注的名字：同 GFM、pulldown-cmark（它只在有对得上的定义时才把 [^名字] 当成引用）按 CommonMark 的规则比，不分大小写
/// （Unicode 的大小写折叠，ß 和 SS 一样），连着的空白算一个空格（pulldown-cmark 给的名字里已经合成了一个）
type FootnoteKey = unicase::UniCase<String>;

fn footnote_key(label: &str) -> FootnoteKey {
    unicase::UniCase::new(label.to_string())
}

/// 脚注：引用处换成编号（按第一次引用的先后），定义挪到末尾，可以点过去、点回来；没被引用的定义不显示（同 GitHub）
fn with_footnotes(events: Vec<Event<'_>>, key: &str) -> String {
    let mut main = Vec::with_capacity(events.len());
    let mut defs: HashMap<FootnoteKey, Vec<Event>> = HashMap::new();
    let mut it = events.into_iter();
    while let Some(e) = it.next() {
        let Event::Start(Tag::FootnoteDefinition(label)) = e else {
            main.push(e);
            continue;
        };
        let mut body = Vec::new();
        let mut depth = 0;
        for e in it.by_ref() {
            match &e {
                Event::Start(Tag::FootnoteDefinition(_)) => depth += 1,
                Event::End(TagEnd::FootnoteDefinition) if depth == 0 => break,
                Event::End(TagEnd::FootnoteDefinition) => depth -= 1,
                _ => {}
            }
            body.push(e);
        }
        // 同名（只差大小写的也算）的定义以第一个为准
        defs.entry(footnote_key(&label)).or_insert(body);
    }
    let mut notes = Footnotes { key, defs: &defs, order: Vec::new() };
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, notes.number(main).into_iter());
    if notes.order.is_empty() {
        return html;
    }
    html.push_str("<div class=\"footnotes\"><hr><ol>");
    // 脚注里还可能引用别的脚注，order 会边走边变长
    let mut i = 0;
    while i < notes.order.len() {
        let n = i + 1;
        let body = defs.get(&notes.order[i]).cloned().unwrap_or_default();
        let mut body = notes.number(body);
        let back = Event::InlineHtml(format!("<a href=\"#{ID_PREFIX}{key}fnref-{n}\" class=\"fn-back\">↩</a>").into());
        // 返回的链接放在最后一段的末尾
        match body.last() {
            Some(Event::End(TagEnd::Paragraph)) => body.insert(body.len() - 1, back),
            _ => body.push(back),
        }
        let _ = write!(html, "<li id=\"{key}fn-{n}\">");
        pulldown_cmark::html::push_html(&mut html, body.into_iter());
        html.push_str("</li>");
        i += 1;
    }
    html.push_str("</ol></div>");
    html
}

struct Footnotes<'k, 'd, 'a> {
    key: &'k str,
    defs: &'d HashMap<FootnoteKey, Vec<Event<'a>>>,
    /// 按第一次引用的先后排的脚注，编号是位置 + 1
    order: Vec<FootnoteKey>,
}

impl<'a> Footnotes<'_, '_, 'a> {
    /// 引用换成编号；没有定义的原样写成 [^名字]
    fn number(&mut self, events: Vec<Event<'a>>) -> Vec<Event<'a>> {
        let key = self.key;
        let mut out = Vec::with_capacity(events.len());
        for e in events {
            let Event::FootnoteReference(label) = e else {
                out.push(e);
                continue;
            };
            let name = footnote_key(&label);
            if !self.defs.contains_key(&name) {
                out.push(Event::Text(format!("[^{label}]").into()));
                continue;
            }
            let (n, first) = match self.order.iter().position(|l| *l == name) {
                Some(i) => (i + 1, false),
                None => {
                    self.order.push(name);
                    (self.order.len(), true)
                }
            };
            // 回来的链接指向第一次引用的地方
            let id = if first { format!(" id=\"{key}fnref-{n}\"") } else { String::new() };
            out.push(Event::InlineHtml(
                format!("<sup class=\"fn-ref\"><a href=\"#{ID_PREFIX}{key}fn-{n}\"{id}>{n}</a></sup>").into(),
            ));
        }
        out
    }
}

/// 正文渲染结果的安全处理：只留普通的排版标签和属性，去掉脚本、事件属性、style、javascript: 这类链接；
/// 任务框只能是只读的勾选框；表格单元格只留对齐方式。dir 用来把 HTML 写的本地 &lt;img&gt; 嵌进去
fn sanitizer(dir: PathBuf) -> ammonia::Builder<'static> {
    let mut b = ammonia::Builder::default();
    b.add_tags(&["input"])
        .add_tag_attributes("input", &["checked"])
        .set_tag_attribute_value("input", "type", "checkbox")
        .set_tag_attribute_value("input", "disabled", "")
        .add_tag_attributes("th", &["style"])
        .add_tag_attributes("td", &["style"])
        .filter_style_properties(HashSet::from(["text-align"]))
        // 脚注的锚点
        .add_tag_attributes("a", &["id"])
        .add_tag_attributes("li", &["id"])
        .id_prefix(Some(ID_PREFIX))
        .add_allowed_classes("sup", &["fn-ref"])
        .add_allowed_classes("a", &["fn-back"])
        .add_allowed_classes("div", &["footnotes", "task-done"])
        .add_allowed_classes("li", &["task-done"])
        .add_allowed_classes("span", &["img-missing"])
        .add_allowed_classes("blockquote", &ALERT_CLASSES)
        // 嵌进去的图片；别处的 data: 由下面的 filter_attribute 去掉
        .add_url_schemes(&["data"])
        .attribute_filter(move |element, attribute, value| filter_attribute(element, attribute, value, &dir));
    b
}

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix))
}

/// data: 只能用在 &lt;img&gt; 上、只能是图片；HTML 写的 &lt;img&gt; 里相对路径的本地图片嵌进去（找不到时原样留着），网上的
/// （http、https）原样留着。别的地址不认，去掉：绝对路径（盘符、`/` 或 `\` 开头的，包括 `\\服务器\共享`、`//服务器/共享`
/// 这样的网络路径，用 %3A、%5C 这类转义写成的也算）、`file:` 和别的协议的。绝对路径不能原样留着：看导出的 HTML、
/// 打印 PDF（WebView2 从临时文件夹里的 .html 加载）时，浏览器会自己去读本机的文件、连那台电脑（Windows 上把 `\\服务器\…`、
/// `//服务器/…` 当成 file://服务器/…，可能把登录凭据发过去）
fn filter_attribute<'u>(element: &str, attribute: &str, value: &'u str, dir: &Path) -> Option<Cow<'u, str>> {
    let data = starts_with_ci(value.trim_start(), "data:");
    if element == "img" && attribute == "src" {
        let v = value.trim();
        if data {
            return starts_with_ci(v, "data:image/").then_some(Cow::Borrowed(value));
        }
        if starts_with_ci(v, "http:") || starts_with_ci(v, "https:") {
            return Some(Cow::Borrowed(value));
        }
        if !is_relative(value) {
            return None;
        }
        return Some(match load_image(value, dir) {
            Image::Embedded(uri) => Cow::Owned(uri),
            _ => Cow::Borrowed(value),
        });
    }
    (!data).then_some(Cow::Borrowed(value))
}

/// HTML 写的 &lt;img&gt; 的地址是不是相对路径（相对于 .md 所在的文件夹，`..` 往上的也算）：浏览器把它当成相对于导出的文件的
/// 地址，Windows 也把它当成相对于那个文件夹的路径，读不到别的盘、连不到别的电脑。不能有 :（盘符、`C:a.png` 这样相对于
/// 某个盘当前目录的、`file:` 这类协议、NTFS 的数据流），不能以 / 或 \ 开头（根目录，`\\服务器\共享`、`//服务器/共享`、
/// `\\?\` 这样的网络路径、设备路径）。浏览器解析地址时先去掉首尾的控制字符、空格和中间的 tab、换行，这里同样去掉再看；
/// 读图片时还会试 %3A、%5C 这类转义还原以后的路径（见 local_path），还原以后也要是相对路径
fn is_relative(src: &str) -> bool {
    fn plain(s: &str) -> bool {
        let s: String = s.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
        let s = s.trim_matches(|c: char| c <= ' ' || c.is_whitespace());
        !s.is_empty() && !s.starts_with(['/', '\\']) && !s.contains(':')
    }
    plain(src) && percent_encoding::percent_decode_str(src).decode_utf8().map_or(true, |d| plain(&d))
}

// ---------------------------------------------------------------------------
// 图片
// ---------------------------------------------------------------------------

/// 一张图片怎么放进导出的文件
#[derive(Debug, PartialEq, Eq)]
enum Image {
    /// 网上的（http / https）、本来就是 data: 的：原样留着
    Remote,
    /// 本地的：读进来的 data URI
    Embedded(String),
    Missing,
    NotImage,
}

/// Markdown 写的图片：dest 是去掉了 Markdown 转义的地址（见 image_dests），照编辑器的规则找到图片（见 image_src）。
/// 本地的（包括 `\\服务器\共享\…` 这样的网络路径）读进来嵌进去，网上的原样留着，别的显示成占位
fn image_html(dest: &str, title: &str, alt: &str, dir: &Path) -> String {
    let placeholder = |why: &str| format!("<span class=\"img-missing\">{why}：{}</span>", esc(dest));
    let src = match image_src(dest) {
        ImageSrc::Web { url } => url,
        ImageSrc::Local { path } => match read_image(&dir.join(path)) {
            Image::Embedded(uri) => uri,
            Image::NotImage => return placeholder("不是图片"),
            Image::Remote | Image::Missing => return placeholder("图片不存在"),
        },
        ImageSrc::Unsupported => return placeholder("图片不存在"),
    };
    let title = if title.is_empty() { String::new() } else { format!(" title=\"{}\"", esc(title)) };
    format!("<img src=\"{}\" alt=\"{}\"{title}>", esc(&src), esc(alt))
}

/// HTML 写的 &lt;img&gt; 的地址（只认什么见 filter_attribute）
fn load_image(src: &str, dir: &Path) -> Image {
    let src = src.trim();
    if starts_with_ci(src, "http://") || starts_with_ci(src, "https://") || starts_with_ci(src, "data:image/") {
        return Image::Remote;
    }
    let Some(path) = local_path(src, dir) else { return Image::Missing };
    read_image(&path)
}

/// 读进本地的图片，做成 data URI；不在的、不是文件的、读不出来的是 Missing
fn read_image(path: &Path) -> Image {
    if !path.is_file() {
        return Image::Missing;
    }
    let Ok(bytes) = std::fs::read(path) else { return Image::Missing };
    match image_mime(&bytes, path) {
        Some(mime) => Image::Embedded(format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        )),
        None => Image::NotImage,
    }
}

/// 图片地址对应的本地文件：相对于 .md 所在文件夹的路径、绝对路径、file:/// 地址；路径里的 %20 这类转义也认。
/// 别的协议（ftp: 等）、找不到的返回 None
fn local_path(src: &str, dir: &Path) -> Option<PathBuf> {
    if src.is_empty() {
        return None;
    }
    if starts_with_ci(src, "file:") {
        return ammonia::Url::parse(src).ok()?.to_file_path().ok().filter(|p| p.is_file());
    }
    // 两个字母以上的 xxx: 是别的协议；C: 这样的是盘符
    let scheme = src.find(':').filter(|&i| i >= 2 && src[..i].bytes().all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c)));
    if scheme.is_some() {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(src).decode_utf8().ok().map(Cow::into_owned);
    [Some(src.to_string()), decoded].into_iter().flatten().find_map(|p| {
        let p = Path::new(&p);
        let full = if p.is_absolute() { p.to_path_buf() } else { dir.join(p) };
        full.is_file().then_some(full)
    })
}

/// 图片的 MIME 类型：先看文件头，认不出时看扩展名（SVG 只看扩展名）；都不是图片时 None
fn image_mime(bytes: &[u8], path: &Path) -> Option<&'static str> {
    let at = |range: Range<usize>, sig: &[u8]| bytes.get(range) == Some(sig);
    let sniffed = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if at(0..4, b"RIFF") && at(8..12, b"WEBP") {
        Some("image/webp")
    } else if at(4..8, b"ftyp") && (at(8..12, b"avif") || at(8..12, b"avis")) {
        Some("image/avif")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if bytes.starts_with(&[0, 0, 1, 0]) {
        Some("image/x-icon")
    } else {
        None
    };
    sniffed.or_else(|| {
        let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
        Some(match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" | "jfif" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "avif" => "image/avif",
            "bmp" => "image/bmp",
            "ico" => "image/x-icon",
            "svg" => "image/svg+xml",
            _ => return None,
        })
    })
}

// ---------------------------------------------------------------------------
// Markdown 写的图片的地址：同编辑器（src/editor/images.ts 的 parseImageSrc，两边要一起改；两边的测试用同一张表
// src/editor/imageSrcCases.json）
// ---------------------------------------------------------------------------

/// Markdown 写的图片的地址指向哪里（同编辑器的 ImageSrc）：Web 原样放进 &lt;img&gt;（http / https、data:image），
/// Local 是本地路径（相对于 .md 所在的文件夹，或者绝对路径、`\\服务器\共享\…` 这样的网络路径），Unsupported 是别的
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
#[cfg_attr(test, serde(tag = "kind", rename_all = "lowercase"))]
enum ImageSrc {
    Web { url: String },
    Local { path: String },
    Unsupported,
}

/// 正文里每张 Markdown 写的图片（`![说明](地址)`、`![说明][引用]`）的地址换成照编辑器的规则去掉转义的（见 unescape_dest）。
/// pulldown-cmark 照 CommonMark 处理转义：`![](\\服务器\共享\a.png)` 开头的 `\\` 成了一个 `\`，变成当前盘根目录下的
/// `\服务器\共享\a.png`；编辑器把开头的 `\\` 当成网络路径，字符引用（`&amp;`）也不还原。所以从源码里取出地址的原文自己
/// 处理：行内的在说明后面的 `](` 后面，引用别处的在定义的 `[引用]:` 后面，照 pulldown-cmark 的规则找到地址的范围。
/// 取出来的原文照 CommonMark 解析出来要和 pulldown-cmark 给的地址对得上；对不上（没想到的写法，如表格里的 `\\|`）时
/// 用 pulldown-cmark 给的
fn image_dests<'a>(md: &'a str, events: &mut [(Event<'a>, Range<usize>)], defs: &RefDefs<'_>) {
    for i in 0..events.len() {
        let dest = {
            let Event::Start(Tag::Image { link_type, dest_url, id, .. }) = &events[i].0 else { continue };
            let raw = match link_type {
                LinkType::Inline => inline_dest(md, events, i),
                LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut => {
                    defs.get(id).and_then(|def| refdef_dest(md, def.span.start))
                }
                _ => None,
            };
            match raw.filter(|raw| commonmark_dest(raw).as_deref() == Some(&**dest_url)) {
                Some(raw) => unescape_dest(raw),
                None => js_trim(dest_url).to_string(),
            }
        };
        if let Event::Start(Tag::Image { dest_url, .. }) = &mut events[i].0 {
            *dest_url = dest.into();
        }
    }
}

/// 行内图片 `![说明](地址 "标题")` 的地址的原文（写成 `<…>` 的连同尖括号），i 是它开始的事件。说明里的东西（文字、代码、
/// 链接、里面的图片……）都有自己的事件，最后一个结束的地方后面的第一个 `]` 就是说明的结尾，后面紧跟着 `(`
fn inline_dest<'a>(md: &'a str, events: &[(Event<'a>, Range<usize>)], i: usize) -> Option<&'a str> {
    let range = events[i].1.clone();
    let mut alt_end = range.start + 2;
    let mut depth = 0;
    for (e, r) in &events[i + 1..] {
        match e {
            Event::Start(Tag::Image { .. }) => depth += 1,
            Event::End(TagEnd::Image) if depth == 0 => break,
            Event::End(TagEnd::Image) => depth -= 1,
            _ => {}
        }
        alt_end = alt_end.max(r.end);
    }
    let close = alt_end + md.get(alt_end..range.end)?.find(']')?;
    if md.as_bytes().get(close + 1) != Some(&b'(') {
        return None;
    }
    let start = skip_dest_space(md, close + 2);
    let len = link_dest_len(md.get(start..range.end)?)?;
    md.get(start..start + len)
}

/// 引用别处地址的定义 `[引用]: 地址 "标题"` 里地址的原文（写成 `<…>` 的连同尖括号），start 是定义开头的 `[`
fn refdef_dest(md: &str, start: usize) -> Option<&str> {
    let b = md.as_bytes();
    if b.get(start) != Some(&b'[') {
        return None;
    }
    let mut i = start + 1;
    loop {
        match *b.get(i)? {
            b'\\' => i += 1,
            b']' => break,
            b'[' => return None,
            _ => {}
        }
        i += 1;
    }
    if b.get(i + 1) != Some(&b':') {
        return None;
    }
    let at = skip_dest_space(md, i + 2);
    let len = link_dest_len(md.get(at..)?)?;
    md.get(at..at + len)
}

/// 地址前面的空白：空格、tab，最多换一次行；换了行时连同下一行开头的缩进、引用的 `>` 一起跳过（大致同 pulldown-cmark
/// 跳过外层的引用、列表，跳错了的由 image_dests 核对出来）
fn skip_dest_space(md: &str, mut at: usize) -> usize {
    let b = md.as_bytes();
    while matches!(b.get(at), Some(b' ' | b'\t')) {
        at += 1;
    }
    let eol = match (b.get(at), b.get(at + 1)) {
        (Some(b'\r'), Some(b'\n')) => 2,
        (Some(b'\r' | b'\n'), _) => 1,
        _ => 0,
    };
    if eol > 0 {
        at += eol;
        while matches!(b.get(at), Some(b' ' | b'\t' | b'>')) {
            at += 1;
        }
    }
    at
}

/// s 开头的链接地址有多长（同 pulldown-cmark 的 scan_link_dest）：`<…>`（不能换行，里面的 `<` `>` 要转义）连同尖括号，
/// 或者到空白、控制字符、多出来的 `)` 为止（括号要配对，`\(` `\)` 这样转义了的不算）；不是地址时 None
fn link_dest_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let escaped = |i: usize| b[i] == b'\\' && b.get(i + 1).is_some_and(u8::is_ascii_punctuation);
    let mut i = 0;
    if b.first() == Some(&b'<') {
        i = 1;
        while i < b.len() {
            match b[i] {
                b'\n' | b'\r' | b'<' => return None,
                b'>' => return Some(i + 1),
                _ if escaped(i) => i += 1,
                _ => {}
            }
            i += 1;
        }
        return None;
    }
    let mut nest = 0usize;
    while i < b.len() {
        match b[i] {
            0..=0x20 => break,
            b'(' => nest += 1,
            b')' if nest == 0 => break,
            b')' => nest -= 1,
            _ if escaped(i) => i += 1,
            _ => {}
        }
        i += 1;
    }
    (nest == 0).then_some(i)
}

/// 地址的原文照 CommonMark 解析出来的地址（pulldown-cmark 给的就是这个）
fn commonmark_dest(raw: &str) -> Option<String> {
    Parser::new(&format!("![]({raw})")).find_map(|e| match e {
        Event::Start(Tag::Image { dest_url, .. }) => Some(dest_url.into_string()),
        _ => None,
    })
}

/// 地址的原文去掉 Markdown 的转义，同编辑器的 parseImageSrc 前半：去掉首尾的空白、写成 `<…>` 的尖括号；`\` 后面的
/// ASCII 标点就是它自己（Windows 路径里的 `\U` 之类不受影响）；开头的 `\\` 是网络路径（`\\服务器\共享\…`），不当成转义。
/// 字符引用（`&amp;` 这类）不还原，同编辑器
fn unescape_dest(raw: &str) -> String {
    let mut s = js_trim(raw);
    if s.starts_with('<') && s.ends_with('>') {
        s = &s[1..s.len() - 1];
    }
    let unc = s.starts_with("\\\\") && s[2..].chars().next().is_some_and(|c| c != '\\');
    let mut out = String::with_capacity(s.len());
    if unc {
        out.push_str("\\\\");
    }
    let mut chars = s[if unc { 2 } else { 0 }..].chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(&next) if c == '\\' && next.is_ascii_punctuation() => {
                out.push(next);
                chars.next();
            }
            _ => out.push(c),
        }
    }
    js_trim(&out).to_string()
}

/// JS 正则里的 `.` 不认的换行
const JS_LINE_BREAKS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

/// JS 里算空白的字符（String.prototype.trim、正则的 `\s`）：比 Rust 的 char::is_whitespace 少了 U+0085、多了 U+FEFF
fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// 同 JS 的 String.prototype.trim
fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

fn strip_prefix_ci<'s>(s: &'s str, prefix: &str) -> Option<&'s str> {
    starts_with_ci(s, prefix).then(|| &s[prefix.len()..])
}

/// 去掉了 Markdown 转义的地址 s 指向哪里，同编辑器的 parseImageSrc 后半：http / https、data:image 原样放进 &lt;img&gt;；
/// `file:///C:/…` 是 C 盘上的，`file:///…` 没有盘符的是 .md 所在的盘上的，`file://服务器/…` 是网络路径；别的协议不认
/// （`C:\…`、`C:/…` 的盘符不算协议，`C:a.png` 也不认）；`\\服务器\…`、`//服务器/…` 统一写成 `\\服务器\…`；图片的扩展名
/// 后面的 `?…`、`#…` 去掉；最后照 decodeURIComponent 还原 `%20` 这类转义，还原不了时照原样
fn image_src(s: &str) -> ImageSrc {
    if s.is_empty() {
        return ImageSrc::Unsupported;
    }
    let web = strip_prefix_ci(s, "https://").or_else(|| strip_prefix_ci(s, "http://"));
    if web.and_then(|rest| rest.chars().next()).is_some_and(|c| !is_js_space(c)) || starts_with_ci(s, "data:image/") {
        return ImageSrc::Web { url: s.to_string() };
    }
    let mut path = s.to_string();
    if let Some(rest) = strip_prefix_ci(s, "file://").filter(|rest| !rest.contains(JS_LINE_BREAKS)) {
        path = match rest.as_bytes() {
            [b'/', letter, b':', ..] if letter.is_ascii_alphabetic() => rest[1..].to_string(),
            [b'/', c, ..] if *c != b'/' => rest.to_string(),
            _ => format!("//{}", rest.trim_start_matches('/')),
        };
    } else if is_scheme(s) && !is_drive(s) {
        return ImageSrc::Unsupported;
    }
    // 网络路径统一写成 \\服务器\…（写成 // 的也认）
    if let [b'\\' | b'/', b'\\' | b'/', c, ..] = path.as_bytes() {
        if !matches!(c, b'\\' | b'/') {
            path = format!("\\\\{}", &path[2..]);
        }
    }
    let path = strip_image_suffix(&path).to_string();
    let path = decode_uri_component(&path).unwrap_or(path);
    ImageSrc::Local { path }
}

/// s 以 `协议:` 开头（字母开头，后面是字母、数字、`+` `.` `-`）
fn is_scheme(s: &str) -> bool {
    let b = s.as_bytes();
    b.first().is_some_and(u8::is_ascii_alphabetic)
        && b.iter().position(|&c| c == b':').is_some_and(|i| b[1..i].iter().all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(c)))
}

/// s 以盘符开头：`C:`、`C:\…`、`C:/…`
fn is_drive(s: &str) -> bool {
    matches!(s.as_bytes(), [letter, b':'] | [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic())
}

/// 图片的扩展名后面的 `?…`、`#…`（网址的参数、锚点）去掉，同编辑器的 SUFFIX：看第一个前面紧挨着 `.字母数字` 的 `?` 或 `#`，
/// 那个扩展名是图片的才去掉；地址里有换行时不去
fn strip_image_suffix(path: &str) -> &str {
    if path.contains(JS_LINE_BREAKS) {
        return path;
    }
    for (q, c) in path.char_indices() {
        if c != '?' && c != '#' {
            continue;
        }
        let head = &path[..q];
        let stem = head.trim_end_matches(|c: char| c.is_ascii_alphanumeric());
        let ext = &head[stem.len()..];
        if ext.is_empty() || !stem.ends_with('.') {
            continue;
        }
        return if store::IMAGE_EXTS.contains(&ext.to_ascii_lowercase().as_str()) { head } else { path };
    }
    path
}

/// 同 JS 的 decodeURIComponent：`%` 加两位十六进制数还原成字节，按 UTF-8 解码；有别的 `%`、还原出来不是 UTF-8 时 None
fn decode_uri_component(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = b.get(i + 1..i + 3).filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

// ---------------------------------------------------------------------------
// 样式：总是浅色，适合阅读和打印
// ---------------------------------------------------------------------------

const STYLE: &str = r#"
:root { color-scheme: light; }
* { box-sizing: border-box; }
html { background: #f2f3f5; }
body {
  margin: 0;
  color: #1f2329;
  font: 15px/1.75 "Microsoft YaHei", "微软雅黑", "PingFang SC", "Hiragino Sans GB", "Noto Sans CJK SC", "Source Han Sans SC", "Segoe UI", sans-serif;
  -webkit-print-color-adjust: exact;
  print-color-adjust: exact;
}
.page { max-width: 210mm; margin: 24px auto; padding: 18mm 18mm 12mm; background: #fff; box-shadow: 0 1px 6px rgba(0, 0, 0, 0.08); }
a { color: #1664d9; text-decoration: none; }
a:hover { text-decoration: underline; }
.empty { color: #8f959e; }

.cover { padding: 24px 0 28px; margin-bottom: 28px; border-bottom: 2px solid #1664d9; }
.cover-kind { color: #1664d9; font-size: 14px; letter-spacing: 0.1em; }
.cover-title { margin: 6px 0 20px; font-size: 30px; line-height: 1.35; overflow-wrap: anywhere; }
.cover-info { display: grid; grid-template-columns: max-content 1fr; gap: 4px 24px; margin: 0; }
.cover-info dt { color: #646a73; }
.cover-info dd { margin: 0; overflow-wrap: anywhere; }
.progress { display: inline-block; width: 160px; height: 8px; margin-right: 10px; vertical-align: middle; background: #e5e6eb; border-radius: 4px; overflow: hidden; }
.progress > span { display: block; height: 100%; background: #52c41a; }

.toc h2 { margin: 0 0 8px; font-size: 20px; }
.toc ul { margin: 0; padding-left: 0; list-style: none; }
.toc ul ul { padding-left: 1.6em; }
.toc li { margin: 2px 0; }
.toc .toc-chapter { margin-top: 8px; }
.toc .toc-chapter > a { font-weight: 600; }
.toc .untitled { color: #646a73; }
.toc-done { margin-left: 8px; padding: 0 6px; font-size: 12px; color: #389e0d; background: #f6ffed; border-radius: 4px; }

.cover-page { margin-bottom: 36px; }
.chapter-title { margin: 40px 0 24px; padding-bottom: 8px; font-size: 24px; line-height: 1.4; border-bottom: 1px solid #dee0e3; overflow-wrap: anywhere; }
/* 各级子项目的章：越深字越小，下划线从实线、虚线到点线；三级和更深的一样 */
.chapter.depth-2 > .chapter-title { font-size: 21px; border-bottom-style: dashed; }
.chapter.depth-3 > .chapter-title { font-size: 19px; border-bottom-style: dotted; }
.chapter-path { font-size: 0.75em; font-weight: normal; color: #8f959e; }

.todo { margin: 0 0 36px; }
.todo + .todo { padding-top: 28px; border-top: 1px dashed #dee0e3; }
.todo-title { margin: 0 0 6px; font-size: 22px; line-height: 1.4; overflow-wrap: anywhere; }
/* 深的章里待办的标题跟着小一点，不比它的章的标题大 */
h3.todo-title { font-size: 20px; }
h4.todo-title, h5.todo-title, h6.todo-title { font-size: 18px; }
.single .todo-title { font-size: 28px; }
.todo-title.untitled { color: #646a73; }
.todo-meta { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; font-size: 13px; color: #646a73; }
.tag { display: inline-block; padding: 0 8px; font-size: 12px; line-height: 20px; border: 1px solid; border-radius: 4px; }
.tag.done { color: #389e0d; background: #f6ffed; border-color: #b7eb8f; }
.tag.doing { color: #0958d9; background: #e6f4ff; border-color: #91caff; }
.tag.pinned { color: #d46b08; background: #fff7e6; border-color: #ffd591; }
/* 优先级：小旗子和文字，颜色同软件里的（高红、中橙、低蓝） */
.prio { display: inline-flex; align-items: center; gap: 3px; font-size: 12px; line-height: 20px; }
.prio .flag { width: 12px; height: 12px; }
.prio-3 { color: #f5222d; }
.prio-2 { color: #fa8c16; }
.prio-1 { color: #1677ff; }
/* 标签：颜色同软件里浅色模式的（styles.css 的 .tag-c0 ～ .tag-c8） */
.label { display: inline-block; max-width: 100%; padding: 0 8px; font-size: 12px; line-height: 20px; color: var(--tag-fg); background: var(--tag-bg); border: 1px solid var(--tag-bd); border-radius: 4px; overflow-wrap: anywhere; }
.tag-c0 { --tag-bg: #e6f4ff; --tag-bd: #91caff; --tag-fg: #0958d9; }
.tag-c1 { --tag-bg: #f6ffed; --tag-bd: #b7eb8f; --tag-fg: #237804; }
.tag-c2 { --tag-bg: #fff7e6; --tag-bd: #ffd591; --tag-fg: #ad4e00; }
.tag-c3 { --tag-bg: #f9f0ff; --tag-bd: #d3adf7; --tag-fg: #531dab; }
.tag-c4 { --tag-bg: #e6fffb; --tag-bd: #87e8de; --tag-fg: #006d75; }
.tag-c5 { --tag-bg: #fff0f6; --tag-bd: #ffadd2; --tag-fg: #c41d7f; }
.tag-c6 { --tag-bg: #fffbe6; --tag-bd: #ffe58f; --tag-fg: #ad6800; }
.tag-c7 { --tag-bg: #f0f5ff; --tag-bd: #adc6ff; --tag-fg: #1d39c4; }
.tag-c8 { --tag-bg: #fcffe6; --tag-bd: #d3f261; --tag-fg: #5b8c00; }
.todo-times { margin-top: 2px; font-size: 13px; color: #8f959e; }
.todo-times span + span::before { content: "·"; margin: 0 8px; }
.todo-body { margin-top: 14px; }
.doc-foot { margin-top: 40px; padding-top: 10px; font-size: 12px; color: #8f959e; border-top: 1px solid #dee0e3; }

.md { overflow-wrap: anywhere; }
.md > :first-child { margin-top: 0; }
.md h1, .md h2, .md h3, .md h4, .md h5, .md h6 { margin: 1.2em 0 0.6em; line-height: 1.4; }
.md h1 { font-size: 1.6em; }
.md h2 { font-size: 1.4em; }
.md h3 { font-size: 1.2em; }
.md h4, .md h5, .md h6 { font-size: 1em; }
.md p, .md ul, .md ol, .md blockquote, .md table, .md pre, .md details { margin: 0 0 1em; }
.md ul, .md ol { padding-left: 2em; }
.md li > ul, .md li > ol { margin-bottom: 0; }
.md li:has(> input[type="checkbox"]), .md li:has(> p > input[type="checkbox"]) { list-style: none; }
.md li > input[type="checkbox"], .md li > p > input[type="checkbox"] { margin: 0 0.45em 0 -1.4em; vertical-align: -0.1em; }
.md .task-done, .md .task-done th, .md .task-done td, .md .task-done pre, .md .task-done code, .md .task-done a { color: #8f959e; text-decoration: line-through; }
.md .task-done a:hover { text-decoration: underline line-through; }
.md .task-done blockquote { color: #8f959e; }
.md .task-done img { opacity: 0.55; }
.md mark { color: inherit; background: #fff3a3; border-radius: 2px; }
.md code { padding: 0.1em 0.35em; font-family: "Cascadia Mono", Consolas, "Courier New", "Microsoft YaHei", monospace; font-size: 0.9em; background: #f2f3f5; border-radius: 3px; }
.md pre { padding: 12px 16px; background: #f6f7f9; border: 1px solid #e5e6eb; border-radius: 6px; white-space: pre-wrap; overflow-wrap: anywhere; }
.md pre code { padding: 0; font-size: 0.875em; background: none; }
.md blockquote { padding: 0 1em; color: #646a73; border-left: 4px solid #dee0e3; }
.md blockquote[class^="markdown-alert"] { padding: 6px 1em; color: inherit; }
.md blockquote[class^="markdown-alert"]::before { display: block; font-weight: 600; }
.md .markdown-alert-note { border-left-color: #1664d9; }
.md .markdown-alert-note::before { content: "注意"; color: #1664d9; }
.md .markdown-alert-tip { border-left-color: #389e0d; }
.md .markdown-alert-tip::before { content: "提示"; color: #389e0d; }
.md .markdown-alert-important { border-left-color: #722ed1; }
.md .markdown-alert-important::before { content: "重要"; color: #722ed1; }
.md .markdown-alert-warning { border-left-color: #d48806; }
.md .markdown-alert-warning::before { content: "警告"; color: #d48806; }
.md .markdown-alert-caution { border-left-color: #cf1322; }
.md .markdown-alert-caution::before { content: "小心"; color: #cf1322; }
.md table { border-collapse: collapse; max-width: 100%; }
.md th, .md td { padding: 6px 12px; border: 1px solid #d0d3d6; }
.md th { font-weight: 600; background: #f5f6f7; }
.md img { max-width: 100%; height: auto; }
.md hr { margin: 1.5em 0; border: 0; border-top: 1px solid #dee0e3; }
.md del { color: #8f959e; }
.md kbd { padding: 0 0.4em; font-family: inherit; font-size: 0.9em; border: 1px solid #d0d3d6; border-bottom-width: 2px; border-radius: 4px; }
.md mark { background: #fff1b8; }
.img-missing { display: inline-block; padding: 2px 8px; font-size: 13px; color: #cf1322; background: #fff1f0; border: 1px dashed #ffa39e; border-radius: 4px; }
.fn-ref { font-size: 0.75em; line-height: 0; }
.footnotes { margin-top: 1.5em; font-size: 13px; color: #646a73; }
.footnotes hr { margin: 0 0 0.8em; border: 0; border-top: 1px solid #dee0e3; }
.footnotes ol { padding-left: 1.6em; }
.fn-back { margin-left: 4px; }

@media print {
  html { background: #fff; }
  .page { max-width: none; margin: 0; padding: 0; box-shadow: none; }
  .cover { padding-top: 0; }
  .cover-page { margin-bottom: 0; break-after: page; }
  /* 每章（各级的子项目）从新的一页开始；一章自己没有待办、下面有子项目时，它的第一个子项目接在它的标题后面，
     标题不单独占一页（导出的项目自己没有待办时，第一章本来就接在封面后面的分页上） */
  .chapter { break-before: page; }
  .chapter > .chapter-title { margin-top: 0; }
  .chapter-title + .chapter { break-before: auto; }
  /* 导出项目、工作区时每条待办从新的一页开始；紧跟在一章标题后面的、封面后面的第一条不再分页 */
  .page:not(.single) .todo { break-before: page; }
  .page:not(.single) .chapter-title + .todo, .page:not(.single) .own > .todo:first-child { break-before: auto; }
  .todo + .todo { padding-top: 0; border-top: 0; }
  .chapter-title, .todo-head { break-after: avoid; break-inside: avoid; }
  .md img, .md tr, .img-missing { break-inside: avoid; }
  .md h1, .md h2, .md h3, .md h4, .md h5, .md h6 { break-after: avoid; }
}
"#;

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!("todolist-export-{tag}-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// 1×1 的 PNG
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49,
        0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D,
        0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn md(text: &str) -> String {
        markdown(text, Path::new("."), "t-")
    }

    // ----- Markdown（GFM） -----

    #[test]
    fn renders_gfm() {
        let html = md("# 标题\n\n**粗** *斜* ~~删掉~~ <u>下划线</u> `code`\n\n> 引用\n\n1. 一\n2. 二\n\n---\n\n```rust\nfn main() {}\n```\n");
        for want in [
            "<h1>标题</h1>",
            "<strong>粗</strong>",
            "<em>斜</em>",
            "<del>删掉</del>",
            "<u>下划线</u>",
            "<code>code</code>",
            "<blockquote>",
            "<ol>",
            "<hr>",
            "<pre><code>fn main() {}",
        ] {
            assert!(html.contains(want), "缺 {want}：{html}");
        }
    }

    /// 正文里每一处 &lt;mark&gt; 里的内容
    fn marks(text: &str) -> Vec<String> {
        let html = md(text);
        html.split("<mark>").skip(1).map(|s| s.split("</mark>").next().unwrap_or_default().to_string()).collect()
    }

    // 怎样算 ==高亮== 同编辑器（src/editor/highlightMark.test.ts 的用例）
    #[test]
    fn highlights_follow_the_editor_rules() {
        assert_eq!(md("买==牛奶==和==面包=="), "<p>买<mark>牛奶</mark>和<mark>面包</mark></p>\n");
        assert_eq!(marks("==整段高亮=="), ["整段高亮"]);
        // 挨着全角标点、英文的也算
        assert_eq!(marks("这是==（重点）==。"), ["（重点）"]);
        assert_eq!(marks("a==b==c"), ["b"]);
        // 开头的 == 后面、结尾的 == 前面是空白的不算；结尾那个不算时，前面那个接着等后面的
        assert!(marks("a == b == c").is_empty());
        assert!(marks("== 甲==").is_empty());
        assert!(marks("==甲 ==").is_empty());
        assert_eq!(marks("==甲 == 乙=="), ["甲 == 乙"]);
        // 只有一边的照原样
        assert_eq!(md("if a==b {"), "<p>if a==b {</p>\n");
        assert!(marks("==没有结尾").is_empty());
        // 正好两个 = 才算
        assert!(marks("===甲===").is_empty());
        assert!(marks("==甲===").is_empty());
        assert!(marks("a === b").is_empty());
        // 转义了的、字符引用的 = 不算；转义的是 \ 时后面的 == 照样算
        assert_eq!(md("\\==甲=="), "<p>==甲==</p>\n");
        assert!(marks("&#61;=甲==").is_empty());
        assert_eq!(marks("\\\\==甲=="), ["甲"]);
        // 结尾的配前面最近的开头
        assert_eq!(marks("==甲==乙=="), ["甲"]);
        // 行内代码、代码块、链接地址里的不算
        assert!(marks("`==甲==`").is_empty());
        assert!(marks("```\n==甲==\n```").is_empty());
        assert!(marks("[链接](https://a.cn/?q==甲==)").is_empty());
    }

    #[test]
    fn highlights_nest_and_work_in_every_block() {
        let html = md("**==甲==** ==**乙**== *==丙==* ~~==丁==~~ [==戊==](https://a.cn)");
        for want in [
            "<strong><mark>甲</mark></strong>",
            "<mark><strong>乙</strong></mark>",
            "<em><mark>丙</mark></em>",
            "<del><mark>丁</mark></del>",
            "<a href=\"https://a.cn\" rel=\"noopener noreferrer\"><mark>戊</mark></a>",
        ] {
            assert!(html.contains(want), "缺 {want}：{html}");
        }
        // 同一段里可以跨行，跨段的不算
        assert_eq!(marks("==甲\n乙=="), ["甲\n乙"]);
        assert!(marks("==甲\n\n乙==").is_empty());
        assert_eq!(
            marks("# ==标题==\n\n- ==列表==\n\n> ==引用==\n\n| ==表头== |\n| --- |\n| ==格子== |"),
            ["标题", "列表", "引用", "表头", "格子"]
        );
        // 文字下面一行的 == 是标题的下划线
        assert_eq!(md("标题\n=="), "<h1>标题</h1>\n");
        // 高亮里的网址照样变成链接
        let link = md("==见 https://a.cn==");
        assert!(link.contains("<mark>见 <a href=\"https://a.cn\""), "{link}");
    }

    #[test]
    fn tables_have_alignment() {
        let html = md("| 左 | 中 | 右 |\n| :-- | :-: | --: |\n| a | b | c |\n");
        assert!(html.contains("<table>") && html.contains("<th"), "{html}");
        let center = html.split("<td").nth(2).unwrap_or_default();
        assert!(center.contains("text-align") && center.contains("center") && center.contains(">b<"), "{html}");
        let right = html.split("<td").nth(3).unwrap_or_default();
        assert!(right.contains("right"), "{html}");
    }

    #[test]
    fn task_lists_are_read_only_checkboxes() {
        let html = md("- [x] 做完了\n- [ ] 还没做\n");
        let boxes: Vec<&str> = html.split("<input").skip(1).map(|s| s.split('>').next().unwrap()).collect();
        assert_eq!(boxes.len(), 2, "{html}");
        assert!(boxes.iter().all(|b| b.contains("type=\"checkbox\"") && b.contains("disabled")), "{html}");
        assert!(boxes[0].contains("checked") && !boxes[1].contains("checked"), "{html}");
        // 正文里写的输入框也只能是只读的勾选框
        let raw = md("<input type=\"text\" value=\"x\">");
        assert!(raw.contains("type=\"checkbox\"") && raw.contains("disabled") && !raw.contains("value"), "{raw}");
    }

    #[test]
    fn done_tasks_strike_through_until_next_task_or_break() {
        // pulldown-cmark 在 <input> 后带换行，ammonia 会重排属性顺序，只看 <input...> 和文字之间的结构
        let norm = |s: &str| {
            let mut out = String::with_capacity(s.len());
            let mut rest = s;
            while let Some(i) = rest.find("<input") {
                out.push_str(&rest[..i]);
                let end = rest[i..].find('>').unwrap() + i;
                let tag = &rest[i..=end];
                out.push_str(if tag.contains("checked") { "[x]" } else { "[ ]" });
                rest = rest[end + 1..].trim_start_matches('\n');
            }
            out.push_str(rest);
            out
        };

        // 基本：勾掉的标成 task-done，未勾掉的不标
        let basic = norm(&md("- [ ] 没做\n- [x] 做完了\n- [X] 大写也算\n- [ ] 下一条\n"));
        assert!(basic.contains("<li>[ ]没做</li>"), "{basic}");
        assert!(basic.contains("<li class=\"task-done\">[x]做完了</li>"), "{basic}");
        assert!(basic.contains("<li class=\"task-done\">[x]大写也算</li>"), "{basic}");
        assert!(basic.contains("<li>[ ]下一条</li>"), "{basic}");

        // 换行后跟多行正文和没缩进的有序列表：与下一个任务项之间的所有内容都加上 task-done
        let sample = concat!(
            "- [ ] \n第一条未完成\n",
            "- [x] \n/path/to/log.jsonl\n存在的问题：\n",
            "1. 如果云端只有一个写线程\n",
            "2. 目前的模拟也不够真实\n分析回复中的分析与解法是否正确、可行\n",
            "- [ ] \n下一条未完成\n",
        );
        let html = norm(&md(sample));
        assert!(!html.contains("task-done\">\n<p>第一条未完成"), "{html}");
        assert!(html.contains("<div class=\"task-done\">\n<p>/path/to/log.jsonl\n存在的问题：</p>\n</div>"), "{html}");
        assert!(html.contains("<li class=\"task-done\">如果云端只有一个写线程</li>"), "{html}");
        assert!(html.contains("<li class=\"task-done\">目前的模拟也不够真实\n分析回复中的分析与解法是否正确、可行</li>"), "{html}");
        assert!(html.contains("<p>下一条未完成</p>") && !html.contains("<div class=\"task-done\">\n<p>下一条未完成"), "{html}");

        // 无序列表、引用、代码块（含内部空行）、表格夹在中间也一样
        let bullets = norm(&md("- [x] 任务\n- 子点 1\n- 子点 2\n- [ ] 下一条\n"));
        assert!(bullets.contains("<li class=\"task-done\">子点 1</li>") && bullets.contains("<li class=\"task-done\">子点 2</li>"), "{bullets}");
        assert!(bullets.contains("<li>[ ]下一条</li>"), "{bullets}");

        let blocks = norm(&md("- [x] 任务\n> 引用\n```js\nfoo();\n\nbar();\n```\n| a | b |\n| --- | --- |\n| 1 | 2 |\n- [ ] 下一条\n"));
        assert!(blocks.contains("<div class=\"task-done\">\n<blockquote>"), "{blocks}");
        assert!(blocks.contains("<div class=\"task-done\">\n<pre><code"), "{blocks}");
        assert!(blocks.contains("<div class=\"task-done\">\n<table>"), "{blocks}");
        assert!(blocks.contains("<li>[ ]下一条</li>"), "{blocks}");

        // 最后一条也是已完成的：一直到文末
        let tail = norm(&md("- [ ] 一\n- [x] 二\n说明\n1. 甲\n2. 乙\n"));
        assert!(tail.contains("<li class=\"task-done\">甲</li>") && tail.contains("<li class=\"task-done\">乙</li>"), "{tail}");

        // 空行即打断；空行后缩进在项里的照常包含
        let blank_break = norm(&md("- [x] 任务\n\n普通段落\n- [ ] 下一组\n"));
        assert!(blank_break.contains("<li class=\"task-done\">") && !blank_break.contains("<div class=\"task-done\">\n<p>普通段落"), "{blank_break}");
        let loose_ordered = norm(&md("- [x] 任务\n1. 问题一\n\n2. 问题二\n- [ ] 下一条\n"));
        assert!(loose_ordered.contains("<li class=\"task-done\">\n<p>问题一</p>"), "{loose_ordered}");
        assert!(loose_ordered.contains("<li>\n<p>问题二</p>\n</li>"), "{loose_ordered}");

        let indented_para = norm(&md("- [x] 任务\n\n  缩进的第二段\n\n没缩进的段落\n- [ ] 下一条\n"));
        assert!(indented_para.contains("<li class=\"task-done\">\n<p>[x]任务</p>\n<p>缩进的第二段</p>\n</li>"), "{indented_para}");
        assert!(!indented_para.contains("<div class=\"task-done\">\n<p>没缩进的段落"), "{indented_para}");

        let early_indented = norm(&md("- [x] \n第一行\n\n  缩进的第二段\n\n没缩进的段落\n- [ ] 下一条\n"));
        assert!(early_indented.contains("<div class=\"task-done\">\n<p>第一行</p>\n</div>"), "{early_indented}");
        assert!(early_indented.contains("<div class=\"task-done\">\n<p>缩进的第二段</p>\n</div>"), "{early_indented}");
        assert!(!early_indented.contains("<div class=\"task-done\">\n<p>没缩进的段落"), "{early_indented}");

        // 同级标题和分隔线结束上一条；缩进在项里的标题照常包含
        let heading_break = norm(&md("- [x] 任务\n## 下一节\n- [ ] 下一条\n"));
        assert!(!heading_break.contains("<div class=\"task-done\">\n<h2>"), "{heading_break}");
        let hr_break = norm(&md("- [x] 任务\n---\n- [ ] 下一条\n"));
        assert!(hr_break.contains("<hr>") && !hr_break.contains("<div class=\"task-done\">\n<hr"), "{hr_break}");
        let indented_heading = norm(&md("- [x] 任务\n  ## 缩进小标题\n- [ ] 下一条\n"));
        assert!(indented_heading.contains("<li class=\"task-done\">") && indented_heading.contains("<h2>缩进小标题</h2>"), "{indented_heading}");

        // 父任务勾掉时，缩进的子任务随父任务一起划掉；未完成父任务 / 普通父项下的已完成子任务不波及下一个父项
        let nested = norm(&md("- [x] 父任务\n  - [ ] 子任务 1\n  - [x] 子任务 2\n- [ ] 下一个父任务\n"));
        let after_parent = nested.split("下一个父任务").next().unwrap();
        assert!(after_parent.starts_with("<ul>\n<li class=\"task-done\">"), "{nested}");
        assert!(nested.contains("<li>[ ]下一个父任务</li>"), "{nested}");

        let deep_sub = norm(&md("- [x] 父任务\n1. 说明\n  - [ ] 深一层子任务\n- [ ] 下一个父任务\n"));
        assert!(deep_sub.contains("<li class=\"task-done\">[ ]深一层子任务</li>"), "{deep_sub}");
        assert!(deep_sub.contains("<li>[ ]下一个父任务</li>"), "{deep_sub}");

        let child_only = norm(&md("- [ ] 父任务\n  - [x] 子任务 1\n  1. 说明\n  - [ ] 子任务 2\n- [ ] 下一个父任务\n"));
        assert!(child_only.starts_with("<ul>\n<li>[ ]父任务"), "{child_only}");
        assert!(child_only.contains("<li class=\"task-done\">[x]子任务 1</li>"), "{child_only}");
        assert!(child_only.contains("<li class=\"task-done\">说明</li>"), "{child_only}");
        assert!(child_only.contains("<li>[ ]子任务 2</li>"), "{child_only}");

        let plain_parent = norm(&md("- 普通父项\n  - [x] 子任务 1\n- 下一个父项\n"));
        assert!(plain_parent.contains("<li class=\"task-done\">[x]子任务 1</li>"), "{plain_parent}");
        assert!(plain_parent.contains("<li>下一个父项</li>"), "{plain_parent}");

        // 引用里的任务列表
        let quoted = norm(&md("> - [x] 甲\n> 1. 一\n> 2. 二\n> - [ ] 乙\n"));
        assert!(quoted.contains("<li class=\"task-done\">一</li>") && quoted.contains("<li class=\"task-done\">二</li>"), "{quoted}");
        assert!(quoted.contains("<li>[ ]乙</li>"), "{quoted}");
        let quoted_blank = norm(&md("> - [x] 甲\n>\n> 没缩进\n> - [ ] 乙\n"));
        assert!(!quoted_blank.contains("<div class=\"task-done\">\n<p>没缩进"), "{quoted_blank}");

        // Windows 的 CRLF 换行同样正常判断空行
        let crlf = norm(&md("- [x] 甲\r\n1. 一\r\n\r\n普通段落\r\n- [ ] 乙\r\n"));
        assert!(crlf.contains("<li class=\"task-done\">一</li>"), "{crlf}");
        assert!(!crlf.contains("<div class=\"task-done\">\n<p>普通段落"), "{crlf}");
    }

    #[test]
    fn links_are_kept() {
        let html = md("[文档](https://example.com/a?b=1) <https://x.cn> [邮件](mailto:a@b.com)");
        assert!(html.contains("href=\"https://example.com/a?b=1\""), "{html}");
        assert!(html.contains("href=\"https://x.cn\""), "{html}");
        assert!(html.contains("href=\"mailto:a@b.com\""), "{html}");
    }

    #[test]
    fn bare_urls_and_emails_become_links() {
        let html = md("看 https://example.com/x 和 www.rust-lang.org，邮件 someone@example.com");
        assert!(html.contains("<a href=\"https://example.com/x\""), "{html}");
        assert!(html.contains("<a href=\"http://www.rust-lang.org\"") && html.contains(">www.rust-lang.org</a>，"), "{html}");
        assert!(html.contains("<a href=\"mailto:someone@example.com\""), "{html}");
        // 代码、链接里的不再变成链接
        let code = md("`https://a.com` 和 [https://b.com](https://c.com)\n\n```\nhttps://d.com\n```");
        assert_eq!(code.matches("<a ").count(), 1, "{code}");
    }

    #[test]
    fn autolinks_follow_the_editor_rules() {
        let found = |t: &str| autolinks(t).into_iter().map(|(r, href)| (t[r].to_string(), href)).collect::<Vec<_>>();
        // 末尾的标点、多出来的右括号不算
        assert_eq!(found("见 https://a.com/x.")[0].0, "https://a.com/x");
        assert_eq!(found("(https://a.com/x)")[0].0, "https://a.com/x");
        assert_eq!(found("https://a.com/w(x)")[0].0, "https://a.com/w(x)");
        // 只有域名时到不是字母数字的地方为止（中文标点前面）
        assert_eq!(found("打开https://a.com，然后")[0].0, "https://a.com");
        // 路径后面紧跟着的中文标点也不算
        assert_eq!(found("见 https://a.com/文档。")[0].0, "https://a.com/文档");
        assert_eq!(found("（https://a.com/x）")[0].0, "https://a.com/x");
        // 带端口
        assert_eq!(found("http://localhost.dev:8080/a b")[0].0, "http://localhost.dev:8080/a");
        // 前面紧挨着字母的、只有一段域名的、最后两段里有下划线的不算
        assert!(found("xhttps://a.com").is_empty());
        assert!(found("http://localhost").is_empty());
        assert!(found("www.a_b.com").is_empty());
        // 邮箱：末尾的点不算，mailto: 开头的照样
        assert_eq!(found("写信给 a.b+c@x.co.")[0], ("a.b+c@x.co".to_string(), "mailto:a.b+c@x.co".to_string()));
        assert_eq!(found("mailto:a@b.cn")[0], ("mailto:a@b.cn".to_string(), "mailto:a@b.cn".to_string()));
        assert!(found("a@b").is_empty());
    }

    #[test]
    fn footnotes_go_to_the_end() {
        let html = md("先说[^b]，再说[^a]，又提到[^b]。\n\n[^a]: 甲的说明\n[^b]: 乙的说明\n[^c]: 没人引用\n");
        let body = html.split("<div class=\"footnotes\">").next().unwrap();
        let notes = html.split("<div class=\"footnotes\">").nth(1).expect(&html);
        // 按第一次引用的先后编号：b 是 1，a 是 2
        assert!(body.contains("href=\"#md-t-fn-1\" id=\"md-t-fnref-1\""), "{html}");
        assert!(body.contains("href=\"#md-t-fn-2\" id=\"md-t-fnref-2\""), "{html}");
        assert!(body.find("#md-t-fn-1").unwrap() < body.find("#md-t-fn-2").unwrap(), "{html}");
        assert_eq!(body.matches("#md-t-fn-1").count(), 2, "{html}");
        let first = notes.find("乙的说明").unwrap();
        let second = notes.find("甲的说明").unwrap();
        assert!(first < second, "{notes}");
        assert!(notes.contains("id=\"md-t-fn-1\"") && notes.contains("href=\"#md-t-fnref-1\""), "{notes}");
        assert!(!html.contains("没人引用"), "{html}");
        // 没有定义的引用原样留着
        assert!(md("没有[^x]").contains("[^x]"));
    }

    /// 脚注的名字同 GFM（pulldown-cmark 也一样）按 CommonMark 的规则比：不分大小写（Unicode 的大小写折叠），连着的空白
    /// 算一个空格。引用写 [^A]、定义写 [^a] 也对得上，不会显示成原样的 [^A]、丢掉脚注
    #[test]
    fn footnote_labels_ignore_case() {
        let html = md("见[^A]，又见[^a]。\n\n[^a]: 甲的说明\n");
        assert!(!html.contains("[^A]") && !html.contains("[^a]"), "{html}");
        assert!(html.contains("甲的说明"), "{html}");
        // 两处引用的是同一个脚注
        assert_eq!(html.matches("href=\"#md-t-fn-1\"").count(), 2, "{html}");
        assert!(!html.contains("fn-2"), "{html}");
        for (text, note) in [
            ("见[^Ä]\n\n[^ä]: 变音\n", "变音"),
            ("见[^ΣΟΦΊΑ]\n\n[^σοφία]: 希腊字母\n", "希腊字母"),
            ("见[^ＡＢ]\n\n[^ａｂ]: 全角\n", "全角"),
            // 完整的大小写折叠：ß 和 SS、ẞ 一样
            ("见[^STRASSE]\n\n[^straße]: 街\n", "街"),
            ("见[^ẞ]\n\n[^ss]: 两个 s\n", "两个 s"),
            // 连着的空白算一个空格
            ("见[^Foo  Bar]\n\n[^foo bar]: 空白\n", "空白"),
            ("见[^Foo\tBar]\n\n[^foo bar]: tab\n", "tab"),
        ] {
            let html = md(text);
            assert!(html.contains(note) && html.contains("href=\"#md-t-fn-1\"") && !html.contains("[^"), "{text}：{html}");
        }
        // 只差大小写的两个定义：以第一个为准（同名的定义）
        let html = md("见[^b]\n\n[^B]: 第一个\n[^b]: 第二个\n");
        assert!(html.contains("第一个") && !html.contains("第二个"), "{html}");
    }

    #[test]
    fn github_alerts_keep_their_kind() {
        let html = md("> [!NOTE]\n> 记得备份\n");
        assert!(html.contains("<blockquote class=\"markdown-alert-note\">") && html.contains("记得备份"), "{html}");
    }

    #[test]
    fn raw_html_is_sanitized() {
        let html = md(concat!(
            "<script>alert(1)</script><style>p{color:red}</style>\n\n",
            "<img src=\"https://a.com/x.png\" onerror=\"alert(2)\">\n\n",
            "<a href=\"javascript:alert(3)\">点我</a> <a href=\"data:text/html,<b>x</b>\">数据</a>\n\n",
            "<iframe src=\"https://a.com\"></iframe><form><button>提交</button><textarea>x</textarea></form>\n\n",
            "<span style=\"color:red\" onclick=\"alert(4)\">红</span> <details><summary>更多</summary>内容</details> <kbd>Ctrl</kbd>\n",
        ));
        for bad in ["<script", "alert(1)", "<style", "onerror", "javascript:", "data:text", "<iframe", "<form", "<button", "<textarea", "style=\"color", "onclick"] {
            assert!(!html.contains(bad), "还有 {bad}：{html}");
        }
        for good in ["<img src=\"https://a.com/x.png\"", ">点我</a>", "<span>红</span>", "<details><summary>更多</summary>", "<kbd>Ctrl</kbd>"] {
            assert!(html.contains(good), "缺 {good}：{html}");
        }
    }

    // ----- 图片 -----

    #[test]
    fn local_images_are_embedded() {
        let tmp = TempDir::new("img");
        let dir = tmp.0.join("项目");
        fs::create_dir_all(dir.join(".assets/T1")).unwrap();
        fs::write(dir.join(".assets/T1/截图 1.png"), PNG).unwrap();
        fs::write(dir.join(".assets/T1/图.svg"), "<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();
        fs::write(dir.join(".assets/T1/照片.dat"), [0xFF, 0xD8, 0xFF, 0xE0, 1, 2]).unwrap();
        fs::write(tmp.0.join("外面.png"), PNG).unwrap();
        let data = format!("data:image/png;base64,{}", b64(PNG));
        let abs = tmp.0.join("外面.png");
        let file_url = ammonia::Url::from_file_path(&abs).unwrap();
        let text = format!(
            "![截图](<.assets/T1/截图 1.png> \"标题\")\n\n![转义](.assets/T1/%E6%88%AA%E5%9B%BE%201.png)\n\n![绝对](<{}>)\n\n![网址]({file_url})\n\n\
             ![矢量](.assets/T1/图.svg) ![照片](.assets/T1/照片.dat)\n\n<img src=\".assets/T1/截图 1.png\" width=\"20\">\n",
            abs.display()
        );
        let html = markdown(&text, &dir, "t-");
        assert_eq!(html.matches(&format!("src=\"{data}\"")).count(), 5, "{html}");
        assert!(html.contains("alt=\"截图\"") && html.contains("title=\"标题\""), "{html}");
        assert!(html.contains("src=\"data:image/svg+xml;base64,"), "{html}");
        assert!(html.contains("src=\"data:image/jpeg;base64,"), "{html}");
        assert!(html.contains("width=\"20\""), "{html}");
    }

    /// 同前端 editor/images.ts 的 imageMarkdown：插进正文的一张图片。说明是去掉扩展名的文件名（[ ] \ 前面加 \），
    /// 地址里有空白、括号、尖括号时写成 <…>（里面的尖括号转义）
    fn image_markdown(link: &str, name: &str) -> String {
        let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
        let mut alt = String::new();
        for c in stem.chars() {
            if "[]\\".contains(c) {
                alt.push('\\');
            }
            alt.push(c);
        }
        let dest = if link.chars().any(|c| c.is_whitespace() || "()<>".contains(c)) {
            format!("<{}>", link.replace('<', "\\<").replace('>', "\\>"))
        } else {
            link.to_string()
        };
        format!("![{alt}]({dest})")
    }

    /// 编辑器里粘贴、拖进来的图片导出时嵌得进去（docs/requirements.md「待办内容 → 图片」「导出 → 图片」）：store.rs 的
    /// save_image / import_image 存进待办的附件目录 `{项目}/.assets/{待办 id}/`，前端把返回的 link 按 imageMarkdown 的写法
    /// 写进正文，导出时相对于 .md 所在的项目文件夹找到它。文件名、待办 id 有空格、括号、[ ]、%、& 这些的也行
    /// （和 src/editor/images.test.ts 里「写进去的地址按 Markdown 解析回来」同一组）；三级深的子项目里的，移到别的项目
    /// （跨层级：深的移到顶层、顶层移到另一个工作区里深的）时换了 id（附件目录改名、正文里的链接跟着改）的也一样
    #[test]
    fn pasted_and_dropped_images_are_embedded() {
        // 写法和前端的一样（images.test.ts 里有同样的两个例子）
        assert_eq!(
            image_markdown(".assets/会议 纪要/截图 (1).png", "截图 (1).png"),
            "![截图 (1)](<.assets/会议 纪要/截图 (1).png>)"
        );
        assert_eq!(image_markdown(".assets/a/[草稿]b.png", "[草稿]b.png"), r"![\[草稿\]b](.assets/a/[草稿]b.png)");

        let tmp = TempDir::new("assets");
        let root = tmp.0.join("data");
        fs::create_dir_all(&root).unwrap();
        let s = Store::new(root).unwrap();
        s.create_workspace("工作").unwrap();
        s.create_project("工作", "需求").unwrap();
        s.create_sub_project("工作", "需求", "前端").unwrap();
        s.create_sub_project("工作", "需求/前端", "组件").unwrap();
        const DEEP: &str = "需求/前端/组件";
        // 软件里新建的（id 是时间），用户放进来的 .md（id 是文件名，可能有空格、括号）
        let made = s.create_todo("工作", DEEP, "截图", "").unwrap();
        let pdir = s.project_path("工作", DEEP).unwrap();
        for id in ["会议 纪要", "周报(第2版)"] {
            fs::write(pdir.join(format!("{id}.md")), "").unwrap();
        }
        s.load_workspace("工作").unwrap();
        let picked = tmp.0.join("拖进来的");
        fs::create_dir_all(&picked).unwrap();
        let names = ["会议 截图.png", "截图 (1).PNG", "a&b'c.jpg", "[草稿] 第一版.webp", "100%.gif"];
        let data = format!("src=\"data:image/png;base64,{}\"", b64(PNG));
        let req = |ws: &str, project: &str, id: &str| Request {
            format: Format::Html,
            path: String::new(),
            scope: Scope::Todo,
            workspace: ws.into(),
            include_done: true,
            groups: vec![Group { project: project.into(), ids: vec![id.into()], children: vec![] }],
        };
        let embedded = |ws: &str, project: &str, id: &str| {
            let html = render(&collect(&s, &req(ws, project, id)).unwrap(), now());
            (html.matches(&data).count(), html.contains("class=\"img-missing\""))
        };
        for id in [made.id.as_str(), "会议 纪要", "周报(第2版)"] {
            let mut content = String::from("# 截图\n\n");
            let pasted = s.save_image("工作", DEEP, id, "png", PNG).unwrap();
            content.push_str(&image_markdown(&pasted.link, &pasted.name));
            for name in names {
                let src = picked.join(name);
                // 内容都是同一张 PNG（扩展名不对的也按文件头认）
                fs::write(&src, PNG).unwrap();
                let dropped = s.import_image("工作", DEEP, id, &src).unwrap();
                assert_eq!(dropped.link, format!(".assets/{id}/{name}"));
                content.push('\n');
                content.push_str(&image_markdown(&dropped.link, &dropped.name));
            }
            s.save_todo_content("工作", DEEP, id, &content, None, true).unwrap();
            assert_eq!(embedded("工作", DEEP, id), (names.len() + 1, false), "{id}：{content}");
        }

        // 从三级深的「组件」移到顶层的「需求」时那里有同名的文件：换了新 id，附件目录跟着改名、正文里的链接跟着改，
        // 照样嵌得进去
        fs::write(s.project_path("工作", "需求").unwrap().join(format!("{}.md", made.id)), "挡着的").unwrap();
        let moved = s.move_todo("工作", DEEP, &made.id, "工作", "需求").unwrap();
        assert_ne!(moved.id, made.id);
        assert_eq!(embedded("工作", "需求", &moved.id), (names.len() + 1, false));
        // 再移到另一个工作区里两级深的「归档 / 旧的」，那里也有同名的：又换了 id，也嵌得进去
        s.create_workspace("生活").unwrap();
        s.create_project("生活", "归档").unwrap();
        s.create_sub_project("生活", "归档", "旧的").unwrap();
        fs::write(s.project_path("生活", "归档/旧的").unwrap().join(format!("{}.md", moved.id)), "也挡着").unwrap();
        let again = s.move_todo("工作", "需求", &moved.id, "生活", "归档/旧的").unwrap();
        assert_ne!(again.id, moved.id);
        assert_eq!(embedded("生活", "归档/旧的", &again.id), (names.len() + 1, false));
        // 名字里有空格、括号的待办移到深层（没有同名的，id 不变）：附件目录跟过去，也嵌得进去
        let kept = s.move_todo("工作", DEEP, "周报(第2版)", "生活", "归档/旧的").unwrap();
        assert_eq!(kept.id, "周报(第2版)");
        assert_eq!(embedded("生活", "归档/旧的", &kept.id), (names.len() + 1, false));
    }

    #[test]
    fn html_img_only_embeds_relative_paths() {
        // 正文里用 HTML 写的 <img>：相对路径的嵌进去，绝对路径的（含网络路径）不读
        let tmp = TempDir::new("html-img");
        let dir = tmp.0.join("项目");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("图.png"), PNG).unwrap();
        let abs = dir.join("图.png");
        let text = format!("<img src=\"图.png\">\n\n<img src=\"{}\">\n\n<img src=\"\\\\host\\share\\图.png\">\n", abs.display());
        let html = markdown(&text, &dir, "t-");
        assert_eq!(html.matches("src=\"data:image/png;base64,").count(), 1, "{html}");
    }

    /// HTML 写的 &lt;img&gt; 的地址只认相对路径：用 %2F、%5C、%3A 这类转义写成的绝对路径、网络路径还原以后也不是相对路径，
    /// 不读（docs/requirements.md「导出 → 图片」）；绝对路径的地址去掉，免得看导出的 HTML、打印 PDF 时浏览器自己去读本机的
    /// 文件、连别的电脑。相对路径往上（`..`）的照样嵌进去，找不到的原样留着
    #[test]
    fn html_img_escaped_absolute_paths_are_not_read() {
        let tmp = TempDir::new("html-img-esc");
        let dir = tmp.0.join("工作区").join("项目");
        fs::create_dir_all(&dir).unwrap();
        fs::write(tmp.0.join("私密.png"), PNG).unwrap();
        fs::write(tmp.0.join("工作区").join("上一级.png"), PNG).unwrap();
        let data = "src=\"data:image/png;base64,";
        // 这台电脑上真的在的绝对路径（Linux 上是 /tmp/…）：/ 全写成 %2F、只把开头的写成 %2F、写成 %2f、前面加个转义的空格
        let abs = tmp.0.join("私密.png").to_string_lossy().into_owned();
        let all = abs.replace('/', "%2F");
        let lead = format!("%2F{}", &abs[1..]);
        for src in [all.clone(), lead, all.replace("%2F", "%2f"), format!("%20{all}"), format!("%09{all}")] {
            let html = markdown(&format!("<img src=\"{src}\" alt=\"x\">\n"), &dir, "t-");
            assert!(!html.contains(data), "{src}：{html}");
            assert!(!html.contains("src="), "绝对路径的地址去掉：{src}：{html}");
        }
        // Windows 的盘符、网络路径、根目录（在 Linux 上读不到，看的是地址有没有被去掉）
        for src in [
            "C%3A%5CUsers%5Cme%5C私密.png",
            "C%3a/Users/me/私密.png",
            "C%3A私密.png",
            "%5C%5Chost%5Cshare%5Cx.png",
            "%5C%5C%3F%5CC%3A%5Cx.png",
            "%2F%2Fhost%2Fshare%2Fx.png",
            "%2F%5Chost%5Cx.png",
            "%5Cfoo.png",
            "%2Ffoo.png",
            "%20%5C%5Chost%5Cx.png",
            "\\\\host\\share\\x.png",
            "//host/share/x.png",
            "/\\host/x.png",
            "\\/host/x.png",
            "/foo.png",
            "\\foo.png",
            " //host/x.png",
            "&#9;//host/x.png",
            "/&#9;/host/x.png",
            "&#1;//host/x.png",
            "file:///C:/Users/me/私密.png",
            "file://host/share/x.png",
            "FILE:%2F%2Fhost/x.png",
            "a.png:secret",
        ] {
            let html = markdown(&format!("<img src=\"{src}\" alt=\"x\">\n"), &dir, "t-");
            assert!(!html.contains("src="), "{src}：{html}");
            assert!(html.contains("alt=\"x\""), "图片还在，只是没有地址：{src}：{html}");
        }
        // 相对路径：往上的（.. 写成转义的也一样）照样嵌进去，找不到的、没有转义的原样留着
        for src in ["../上一级.png", "..%2F上一级.png", "%2E%2E/上一级.png", "./../上一级.png"] {
            let html = markdown(&format!("<img src=\"{src}\">\n"), &dir, "t-");
            assert_eq!(html.matches(data).count(), 1, "{src}：{html}");
        }
        let html = markdown("<img src=\"没有.png\"> <img src=\"a%20b/没有.png\">\n", &dir, "t-");
        assert!(html.contains("src=\"没有.png\"") && html.contains("src=\"a%20b/没有.png\""), "{html}");
        // 网上的图片原样留着
        let html = markdown("<img src=\"https://example.com/a.png\"> <img src=\"HTTP://example.com/b.png\">\n", &dir, "t-");
        assert!(html.contains("src=\"https://example.com/a.png\"") && html.contains("src=\"HTTP://example.com/b.png\""), "{html}");
    }

    /// 地址是不是相对路径：浏览器（看导出的 HTML、打印 PDF 的 WebView2）和 Windows 都把它当成相对于 .md 所在文件夹的地址
    #[test]
    fn relative_paths_are_told_apart() {
        for p in ["图.png", ".assets/T1/a b.png", "../图片/a.png", "..\\图片\\a.png", "a%20b.png", "%E5%9B%BE.png", "..%2F..%2Fa.png", "100%.png"] {
            assert!(is_relative(p), "{p}");
        }
        for p in [
            "",
            "  ",
            "/a.png",
            "\\a.png",
            "//host/a.png",
            "\\\\host\\a.png",
            "/\\host/a.png",
            "\\/host/a.png",
            "C:\\a.png",
            "C:/a.png",
            "C:a.png",
            "c:",
            "file:///C:/a.png",
            "https://example.com/a.png",
            "a.png:stream",
            // 浏览器解析地址时去掉首尾的控制字符、空格和中间的 tab、换行
            " /a.png",
            "\t//host/a.png",
            "\u{1}//host/a.png",
            "/\t/host/a.png",
            "/\n/host/a.png",
            // %3A、%5C、%2F 这类转义还原以后
            "%2Fetc%2Fa.png",
            "%2fa.png",
            "%5Ca.png",
            "%5C%5Chost%5Ca.png",
            "%2F%2Fhost%2Fa.png",
            "C%3A%5Ca.png",
            "C%3Aa.png",
            "%20%2Fa.png",
            "%09%5C%5Chost%5Ca.png",
            "%01%2F%2Fhost%2Fa.png",
        ] {
            assert!(!is_relative(p), "{p:?}");
        }
    }

    #[test]
    fn missing_and_non_images_show_placeholders() {
        let tmp = TempDir::new("missing");
        fs::write(tmp.0.join("说明.txt"), "不是图片").unwrap();
        let html = markdown("![](.assets/没有.png) ![](说明.txt) ![](ftp://a.com/x.png)", &tmp.0, "t-");
        assert!(html.contains("<span class=\"img-missing\">图片不存在：.assets/没有.png</span>"), "{html}");
        assert!(html.contains("<span class=\"img-missing\">不是图片：说明.txt</span>"), "{html}");
        assert!(html.contains("图片不存在：ftp://a.com/x.png"), "{html}");
        assert!(!html.contains("<img"), "{html}");
    }

    #[test]
    fn remote_images_stay_as_they_are() {
        let html = md("![远程](https://example.com/a.png) ![远程2](http://example.com/b.gif)");
        assert!(html.contains("src=\"https://example.com/a.png\"") && html.contains("src=\"http://example.com/b.gif\""), "{html}");
    }

    /// 正文里第一张 Markdown 写的图片的地址指向哪里（导出时就按它去读）
    fn first_image(text: &str) -> ImageSrc {
        parse_markdown(text)
            .into_iter()
            .find_map(|(e, _)| match e {
                Event::Start(Tag::Image { dest_url, .. }) => Some(image_src(&dest_url)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("没有图片：{text}"))
    }

    /// Markdown 写的图片的地址，导出和编辑器认的一样（docs/requirements.md「导出 → 图片」）：和编辑器的
    /// src/editor/images.test.ts 用同一张表（网络路径的几种写法、`%20` 这类转义、Markdown 的转义、引用别处的地址……），
    /// 在 Linux 上也解析成 `\\服务器\共享\a.png` 这样的网络路径
    #[test]
    fn image_srcs_match_the_editor() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../src/editor/imageSrcCases.json")).unwrap();
        assert!(cases.len() > 40);
        for case in &cases {
            let text = case["md"].as_str().unwrap();
            assert_eq!(serde_json::to_value(first_image(text)).unwrap(), case["src"], "{text}");
        }
    }

    /// 读的是编辑器里显示的那个文件：`%20` 这类转义还原以后的、字符引用（`&amp;`）照原样的、去掉图片后面 `?…` 的
    #[test]
    fn markdown_images_are_read_where_the_editor_finds_them() {
        let tmp = TempDir::new("img-like-editor");
        const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;";
        for (name, bytes) in [("a b.png", PNG), ("a%20b.png", GIF), ("c&amp;d.png", PNG), ("c&d.png", GIF), ("e.png", PNG), ("100%.png", PNG)] {
            fs::write(tmp.0.join(name), bytes).unwrap();
        }
        for text in ["![](a%20b.png)", "![](c&amp;d.png)", "![](e.png?raw=true)", "![](100%.png)", "![图][e]\n\n> [e]: <e.png#w=100>"] {
            let html = markdown(text, &tmp.0, "t-");
            assert!(html.contains("src=\"data:image/png;base64,") && !html.contains("image/gif"), "{text}：{html}");
        }
    }

    /// 网络路径的图片读不到（这台电脑连不上那个共享）时同别的找不到的图片，写出完整的网络路径。Windows 上会真的去连
    /// 「服务器」，名字解析不出来要等一会儿，只在别的系统上跑；Windows 上读的是不是网络路径见下一个测试
    #[cfg(not(windows))]
    #[test]
    fn unreadable_network_images_show_placeholders() {
        let html = md("![图](\\\\服务器\\共享\\a.png) ![图][b]\n\n[b]: <//服务器/共享/b c.png>");
        assert!(html.contains("<span class=\"img-missing\">图片不存在：\\\\服务器\\共享\\a.png</span>"), "{html}");
        assert!(html.contains("<span class=\"img-missing\">图片不存在：//服务器/共享/b c.png</span>"), "{html}");
    }

    /// 在 Windows 上，网络路径的几种写法读的都是 `\\服务器\共享\` 这个共享里的文件（不是当前盘根目录下的 `\服务器\…`）
    #[cfg(windows)]
    #[test]
    fn network_images_are_read_from_the_share() {
        use std::path::{Component, Prefix};
        let dir = Path::new(r"C:\Users\me\TodoList\工作\项目");
        for text in [
            r"![](\\服务器\共享\a.png)",
            r"![](<\\服务器\共享\a b.png>)",
            r"![](\\服务器\共享\a%20b.png)",
            "![](//服务器/共享/a.png)",
            "![](file://服务器/共享/a.png)",
            "![图][a]\n\n[a]: \\\\服务器\\共享\\a.png",
        ] {
            let ImageSrc::Local { path } = first_image(text) else { panic!("{text}") };
            let full = dir.join(&path);
            let prefix = match full.components().next() {
                Some(Component::Prefix(p)) => p.kind(),
                other => panic!("{text}：{full:?} 开头是 {other:?}"),
            };
            assert!(matches!(prefix, Prefix::UNC(server, share) if server == "服务器" && share == "共享"), "{text}：{full:?}");
        }
    }

    // ----- 文件名 -----

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_name("周报: 第 3 周 / 草稿?", Format::Html), "周报_ 第 3 周 _ 草稿_.html");
        // 全角的标点可以用在文件名里
        assert_eq!(file_name("周报：第 3 周", Format::Html), "周报：第 3 周.html");
        assert_eq!(file_name("a<b>c\"d|e*f\\g\tz", Format::Html), "a_b_c_d_e_f_g_z.html");
        assert_eq!(file_name("  ..要点.. ", Format::Html), "要点.html");
        assert_eq!(file_name("", Format::Html), "待办.html");
        assert_eq!(file_name("???", Format::Html), "___.html");
        assert_eq!(file_name(" . ", Format::Html), "待办.html");
        assert_eq!(file_name("CON", Format::Html), "CON_.html");
        assert_eq!(file_name("nul.备份", Format::Html), "nul_.备份.html");
        assert_eq!(file_name("COM1", Format::Html), "COM1_.html");
        assert_eq!(file_name("CONSOLE", Format::Html), "CONSOLE.html");
        assert_eq!(file_name("周报 / 第 3 周", Format::Pdf), "周报 _ 第 3 周.pdf");
        let long = "长".repeat(100);
        assert_eq!(file_name(&long, Format::Html), format!("{}.html", "长".repeat(80)));
        // 截短后末尾的空格、点也去掉
        let cut = format!("{}  .后面", "字".repeat(79));
        assert_eq!(file_name(&cut, Format::Html), format!("{}.html", "字".repeat(79)));
    }

    #[test]
    fn extension_is_added_when_missing() {
        assert_eq!(with_extension(Path::new("C:/导出/周报"), Format::Html), PathBuf::from("C:/导出/周报.html"));
        assert_eq!(with_extension(Path::new("C:/导出/周报.HTML"), Format::Html), PathBuf::from("C:/导出/周报.HTML"));
        assert_eq!(with_extension(Path::new("C:/导出/周报.v2"), Format::Html), PathBuf::from("C:/导出/周报.v2.html"));
        assert_eq!(with_extension(Path::new("C:/导出/周报"), Format::Pdf), PathBuf::from("C:/导出/周报.pdf"));
        assert_eq!(with_extension(Path::new("C:/导出/周报.html"), Format::Pdf), PathBuf::from("C:/导出/周报.html.pdf"));
    }

    #[test]
    fn writable_check_leaves_nothing_behind() {
        let tmp = TempDir::new("writable");
        // 能写：试的时候建的空文件删掉，已有的文件内容不动
        let new = tmp.0.join("新的.pdf");
        assert!(check_writable(&new).is_ok());
        assert!(!new.exists());
        // 试着写又删掉的记成软件自己写的（导出到数据目录里时监听不刷新）
        assert!(store::own_writes().is_own(&new, store::PathState::Absent, std::time::Instant::now()));
        let old = tmp.0.join("已有.pdf");
        fs::write(&old, "%PDF-旧的").unwrap();
        assert!(check_writable(&old).is_ok());
        assert_eq!(fs::read_to_string(&old).unwrap(), "%PDF-旧的");
        // 文件夹不在了、是个文件夹：写明原因
        let gone = tmp.0.join("没有这个目录").join("x.pdf");
        assert!(check_writable(&gone).is_err_and(|e| e.contains("无法保存到") && e.contains("x.pdf")));
        assert!(!tmp.0.join("没有这个目录").exists());
        assert!(check_writable(&tmp.0).is_err());
    }

    #[test]
    fn print_window_fits_the_screen() {
        // 放得下：800×1000
        assert_eq!(print_window_size((2048.0, 1112.0)), (800.0, 1000.0));
        assert_eq!(print_window_size((1920.0, 1040.0)), (800.0, 944.0));
        // 1920×1080 放大到 150%：工作区约 1280×688（任务栏 32），比 1000 矮
        assert_eq!(print_window_size((1280.0, 688.0)), (800.0, 592.0));
        // 1366×768（任务栏 40）
        assert_eq!(print_window_size((1366.0, 728.0)), (800.0, 632.0));
        // 窄的屏幕（竖着放）宽度也缩小；不足一个像素的去掉
        assert_eq!(print_window_size((700.5, 1200.0)), (652.0, 1000.0));
        // 很小的屏幕：不比最小的还小
        assert_eq!(print_window_size((300.0, 200.0)), (320.0, 240.0));
    }

    #[test]
    fn only_web_links_can_be_opened() {
        for ok in ["https://example.com", "HTTP://a.cn/x?y=1", "mailto:a@b.com"] {
            assert!(is_web_link(ok), "{ok}");
        }
        for bad in ["https://", "file:///C:/Windows/notepad.exe", "C:\\a.exe", "./a.md", "javascript:alert(1)", ""] {
            assert!(!is_web_link(bad), "{bad}");
        }
    }

    #[test]
    fn temp_html_names() {
        assert_eq!(temp_html_name(1234, 5), "todolist-export-1234-5.html");
        assert_eq!(temp_html_pid("todolist-export-1234-5.html"), Some(1234));
        assert_eq!(temp_html_pid(&temp_html_name(u32::MAX, u64::MAX)), Some(u32::MAX));
        // 别的文件不认：扩展名、少了序号、不是数字、多出来的一段、单元测试的临时文件夹、别的临时文件、大小写不对、进程号太大
        for other in [
            "todolist-export-1234-5.htm",
            "todolist-export-1234.html",
            "todolist-export--5.html",
            "todolist-export-1234-.html",
            "todolist-export-12a-5.html",
            "todolist-export-+12-5.html",
            "todolist-export-1-2-3.html",
            "todolist-export-writable-1234-5",
            "todolist-upload-1234-备份.zip",
            "TODOLIST-EXPORT-1-1.HTML",
            "todolist-export-99999999999-1.html",
            "todolist-export-说明.html",
        ] {
            assert_eq!(temp_html_pid(other), None, "{other}");
        }
    }

    #[test]
    fn abandoned_temp_html_files() {
        let me = 100;
        let (hour, day, days) = (Some(Duration::from_secs(3600)), Some(TEMP_HTML_KEEP), Some(Duration::from_secs(3 * 24 * 3600)));
        // 100（这个进程）和 200（别的实例）在运行
        let running = |pid: u32| pid == me || pid == 200;
        // 这次运行中还在用的：不删，多久了都不删
        assert!(!abandoned_temp_html(me, me, true, days, running));
        // 进程号和这个进程一样、不是这次在用的：以前的进程留下的
        assert!(abandoned_temp_html(me, me, false, hour, running));
        // 别的实例（进程还在）不到一天的留着，满一天的删
        assert!(!abandoned_temp_html(200, me, false, hour, running));
        assert!(!abandoned_temp_html(200, me, false, None, running));
        assert!(abandoned_temp_html(200, me, false, day, running));
        assert!(abandoned_temp_html(200, me, false, days, running));
        // 写它的进程不在了：删
        assert!(abandoned_temp_html(300, me, false, hour, running));
        assert!(abandoned_temp_html(300, me, false, None, running));
    }

    #[test]
    fn print_window_stays_on_the_document() {
        use PrintNavigation::*;
        let doc = "file:///C:/Users/RUNNER~1/AppData/Local/Temp/todolist-export-1234-1.html";
        // 导出的这一页：一开始加载它，目录、脚注的锚点，刷新；大小写、转义不一样的也算
        let same = [
            doc.to_string(),
            format!("{doc}#todo-3"),
            format!("{doc}#md-t-fn-1"),
            "FILE:///c:/users/runner~1/appdata/local/temp/todolist-export-1234-1.html#chapter-2".into(),
            "file:///C:/Users/RUNNER%7E1/AppData/Local/Temp/todolist-export-1234-1.html".into(),
        ];
        for url in &same {
            assert_eq!(print_navigation(url, doc), Stay, "{url}");
        }
        let zh = "file:///C:/Users/%E5%BC%A0%E4%B8%89/AppData/Local/Temp/todolist-export-1-2.html";
        assert_eq!(print_navigation("file:///C:/Users/张三/AppData/Local/Temp/todolist-export-1-2.html#todo-1", zh), Stay);
        // 网页、邮件链接交出去
        for url in ["https://example.com/a?b=1#c", "http://www.example.com", "MAILTO:a@b.com"] {
            assert_eq!(print_navigation(url, doc), Browser, "{url}");
        }
        // 别的不理：本地的别的文件（同一个文件夹里的、带查询参数的同一个文件也是）、data:、javascript:、about:blank、只有开头的
        let other = [
            "file:///C:/Windows/notepad.exe".to_string(),
            "file:///C:/Users/RUNNER~1/AppData/Local/Temp/todolist-export-1234-2.html".into(),
            "file:///C:/Users/RUNNER~1/AppData/Local/Temp/a.md".into(),
            format!("{doc}?x=1"),
            "data:text/html,<p>hi</p>".into(),
            "javascript:alert(1)".into(),
            "about:blank".into(),
            "https://".into(),
        ];
        for url in &other {
            assert_eq!(print_navigation(url, doc), Block, "{url}");
        }
    }

    #[test]
    fn default_names_come_from_title_preview_or_project() {
        let tmp = TempDir::new("names");
        let s = Store::new(tmp.0.clone()).unwrap();
        s.create_workspace("工作").unwrap();
        s.create_project("工作", "需求").unwrap();
        s.create_sub_project("工作", "需求", "前端").unwrap();
        s.create_sub_project("工作", "需求/前端", "组件").unwrap();
        let titled = s.create_todo("工作", "需求", "写周报", "正文").unwrap();
        let untitled = s.create_todo("工作", "需求", "", "# 没有标题的待办\n第二行").unwrap();
        let deep = s.create_todo("工作", "需求/前端/组件", "按钮", "").unwrap();
        assert_eq!(default_name(&s, "工作", Some("需求"), Some(&titled.id)), "写周报");
        assert_eq!(default_name(&s, "工作", Some("需求"), Some(&untitled.id)), "没有标题的待办 第二行");
        assert_eq!(default_name(&s, "工作", Some("需求/前端/组件"), Some(&deep.id)), "按钮");
        // 项目：各级用「 - 」连起来，层数不限
        assert_eq!(default_name(&s, "工作", Some("需求"), None), "需求");
        assert_eq!(default_name(&s, "工作", Some("需求/前端"), None), "需求 - 前端");
        assert_eq!(default_name(&s, "工作", Some("需求/前端/组件"), None), "需求 - 前端 - 组件");
        assert_eq!(default_name(&s, "工作", None, None), "工作");
        assert_eq!(file_name(&default_name(&s, "工作", Some("需求"), Some("不在")), Format::Html), "待办.html");
    }

    #[test]
    fn long_project_paths_keep_the_top_and_the_project_itself() {
        // 连起来超过 80 个字：留下顶层项目和后面放得下的那几级，中间换成「…」
        let level = |c: &str| c.repeat(15);
        let path = ["甲", "乙", "丙", "丁", "戊", "己"].map(level).join("/");
        let name = project_base(&path);
        assert!(name.chars().count() <= 80, "{name}");
        assert_eq!(name, format!("{} - … - {} - {} - {}", level("甲"), level("丁"), level("戊"), level("己")));
        // 只折叠掉一级就放得下时也折叠
        let path = ["甲", "乙", "丙", "丁", "戊"].map(level).join("/");
        assert_eq!(project_base(&path), format!("{} - … - {} - {} - {}", level("甲"), level("丙"), level("丁"), level("戊")));
        // 顶层和它自己也放不下：留下这两级，由 file_name 截到 80 个字
        let path = format!("{}/中间/{}", "长".repeat(60), "尾".repeat(60));
        assert_eq!(project_base(&path), format!("{} - … - {}", "长".repeat(60), "尾".repeat(60)));
        assert_eq!(file_name(&project_base(&path), Format::Html).chars().count(), 80 + ".html".len());
        // 只有两级的不折叠，太长的照样由 file_name 截短
        let two = format!("{}/{}", "长".repeat(60), "尾".repeat(60));
        assert_eq!(project_base(&two), format!("{} - {}", "长".repeat(60), "尾".repeat(60)));
    }

    // ----- 整个文档 -----

    fn ms(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap().timestamp_millis()
    }

    fn item(project: &str, title: &str, content: &str, done: bool) -> Item {
        Item {
            workspace: "工作".into(),
            project: project.into(),
            title: title.into(),
            preview: store::make_preview(content),
            done,
            pinned: false,
            priority: 0,
            tags: Vec::new(),
            created_at: ms(2026, 10, 1, 9, 5),
            updated_at: ms(2026, 10, 2, 18, 30),
            done_at: done.then(|| ms(2026, 10, 3, 8, 0)),
            content: content.into(),
            dir: PathBuf::from("."),
        }
    }

    fn section(project: &str, items: Vec<Item>, children: Vec<Section>) -> Section {
        Section { project: project.into(), items, dropped: 0, children }
    }

    fn doc(scope: Scope, root: Section) -> Document {
        Document { scope, workspace: "工作".into(), include_done: true, root }
    }

    fn now() -> chrono::DateTime<Local> {
        Local.with_ymd_and_hms(2026, 10, 10, 15, 30, 0).unwrap()
    }

    /// 目录那一段
    fn toc_of(html: &str) -> &str {
        html.split("<nav class=\"toc\">").nth(1).unwrap().split("</nav>").next().unwrap()
    }

    /// 文档里各个标题（章的、待办的）按出现的先后：「h几:文字」（章前面灰色的上级路径不算）
    fn headings(html: &str) -> Vec<String> {
        let body = html.split("</nav>").nth(1).unwrap_or(html);
        body.split("<h")
            .skip(1)
            .filter_map(|s| {
                let level = s.chars().next().filter(char::is_ascii_digit)?;
                let inner = s.split_once('>')?.1;
                let inner = match inner.split_once("</span>") {
                    Some((path, rest)) if path.starts_with("<span class=\"chapter-path\">") => rest,
                    _ => inner,
                };
                Some(format!("h{level}:{}", inner.split('<').next()?))
            })
            .collect()
    }

    #[test]
    fn single_todo_has_its_details() {
        let mut t = item("需求/前端", "改登录页", "| a |\n| - |\n| 1 |\n", true);
        t.pinned = true;
        let html = render(&doc(Scope::Todo, section("需求/前端", vec![t], vec![])), now());
        assert!(html.contains("<title>改登录页</title>"), "{html}");
        assert!(html.contains("<h1 class=\"todo-title\">改登录页</h1>"), "{html}");
        assert!(!html.contains("class=\"cover") && !html.contains("class=\"toc"), "导出一条待办没有封面和目录");
        for want in [
            "<span class=\"tag done\">已完成</span>",
            "<span class=\"tag pinned\">已置顶</span>",
            "<span class=\"todo-where\">工作 / 需求 / 前端</span>",
            "创建于 2026-10-01 09:05",
            "最后修改 2026-10-02 18:30",
            "完成于 2026-10-03 08:00",
            "<table>",
            "由待办清单导出于 2026-10-10 15:30",
            "color-scheme: light",
        ] {
            assert!(html.contains(want), "缺 {want}：{html}");
        }
        let body = html.split("<body>").nth(1).unwrap_or_default();
        assert!(!body.contains("优先级") && !body.contains("class=\"label"), "没有优先级、标签的不写：{body}");
    }

    // docs/requirements.md「导出 → 导出的内容」：元信息里写上优先级（同色的小旗子）和标签（颜色同软件里的）
    #[test]
    fn meta_has_priority_and_tags() {
        let mut t = item("需求", "回复客户", "", false);
        t.priority = 3;
        t.tags = vec!["工作".into(), "等回复".into(), "<b>粗</b>".into()];
        let html = render(&doc(Scope::Todo, section("需求", vec![t], vec![])), now());
        let meta = html.split("<div class=\"todo-meta\">").nth(1).and_then(|m| m.split("</div>").next()).unwrap_or_default();
        let at = |s: &str| meta.find(s).unwrap_or_else(|| panic!("元信息里缺 {s}：{meta}"));
        // 状态、优先级、标签（按加上的先后）、位置
        let order = [
            at("<span class=\"tag doing\">进行中</span>"),
            at("<span class=\"prio prio-3\"><svg class=\"flag\""),
            at("高优先级</span>"),
            at(&format!("<span class=\"label tag-c{}\">工作</span>", tag_color("工作"))),
            at(&format!("<span class=\"label tag-c{}\">等回复</span>", tag_color("等回复"))),
            at("&lt;b&gt;粗&lt;/b&gt;</span>"),
            at("<span class=\"todo-where\">"),
        ];
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{meta}");
        assert!(!meta.contains("<b>"), "标签名要转义：{meta}");
        for (p, label) in [(2, "中优先级"), (1, "低优先级")] {
            assert!(priority_html(p).contains(&format!("prio-{p}\"")) && priority_html(p).ends_with(&format!("{label}</span>")));
        }
        assert_eq!(priority_html(0), "");
        // 导出项目时深层子项目里的待办也写上（各章里的每一条都一样）
        let mut deep = item("需求/前端/组件", "按钮", "", true);
        deep.priority = 1;
        deep.tags = vec!["界面".into()];
        let root = section(
            "需求",
            vec![item("需求", "甲", "", false)],
            vec![section("需求/前端", vec![], vec![section("需求/前端/组件", vec![deep], vec![])])],
        );
        let html = render(&doc(Scope::Project, root), now());
        let metas: Vec<&str> = html.split("<div class=\"todo-meta\">").skip(1).filter_map(|m| m.split("</div>").next()).collect();
        assert_eq!(metas.len(), 2, "{html}");
        assert!(!metas[0].contains("优先级") && !metas[0].contains("class=\"label"), "{}", metas[0]);
        assert!(
            metas[1].contains("<span class=\"tag done\">已完成</span><span class=\"prio prio-1\">")
                && metas[1].contains(&format!("低优先级</span><span class=\"label tag-c{}\">界面</span><span class=\"todo-where\">工作 / 需求 / 前端 / 组件</span>", tag_color("界面"))),
            "{}",
            metas[1]
        );
    }

    /// 标签的颜色和前端 tags.ts 的 tagColor 一样：src/tags.test.ts 里有同一组例子
    #[test]
    fn tag_colors_match_the_frontend() {
        for (tag, color) in [("工作", 4), ("等回复", 0), ("Urgent", 4), ("URGENT", 4), ("阅读📚", 6), ("客户A", 5)] {
            assert_eq!(tag_color(tag), color, "{tag}");
        }
    }

    #[test]
    fn untitled_and_empty_todos() {
        let one = |t: Item| render(&doc(Scope::Todo, section("需求", vec![t], vec![])), now());
        let html = one(item("需求", "", "## 只有正文\n很多字", false));
        assert!(html.contains("<h1 class=\"todo-title untitled\">只有正文 很多字</h1>"), "{html}");
        assert!(html.contains("<span class=\"tag doing\">进行中</span>") && !html.contains("完成于"), "{html}");
        let html = one(item("需求", "", "", false));
        assert!(html.contains(">空白待办</h1>") && html.contains("（没有正文）"), "{html}");
        let long = "字".repeat(80);
        let html = one(item("需求", "", &long, false));
        assert!(html.contains(&format!(">{}…</h1>", "字".repeat(60))), "{html}");
    }

    #[test]
    fn project_chapters_nest_at_any_depth() {
        // 需求（自己两条）> 前端（一条）> 组件（一条）> 按钮（一条）；需求 > 后端（空的）
        let root = section(
            "需求",
            vec![item("需求", "父二", "", false), item("需求", "父一", "", true)],
            vec![
                section(
                    "需求/前端",
                    vec![item("需求/前端", "前端的", "", false)],
                    vec![section(
                        "需求/前端/组件",
                        vec![item("需求/前端/组件", "组件的", "", false)],
                        vec![section("需求/前端/组件/按钮", vec![item("需求/前端/组件/按钮", "按钮的", "", true)], vec![])],
                    )],
                ),
                section("需求/后端", vec![], vec![]),
            ],
        );
        let html = render(&doc(Scope::Project, root), now());
        // 封面：数目连同各级子项目
        for want in [
            "<div class=\"cover-kind\">项目</div><h1 class=\"cover-title\">需求</h1>",
            "<dt>项目路径</dt><dd>工作 / 需求</dd>",
            "<dt>子项目</dt><dd>4 个（含各级）</dd>",
            "<dt>待办</dt><dd>5 条（已完成 2 条，未完成 3 条）</dd>",
            "width: 40%",
            "<dt>导出时间</dt><dd>2026-10-10 15:30</dd>",
        ] {
            assert!(html.contains(want), "缺 {want}：{html}");
        }
        assert!(!html.contains("<dt>说明</dt>"), "{html}");
        // 顺序照给的：项目自己的待办在前，各级子项目依次作为下一级的章，标题一级级加深，章里待办的标题比章低一级
        assert_eq!(
            headings(&html),
            [
                "h2:父二",
                "h2:父一",
                "h1:前端",
                "h2:前端的",
                "h2:组件",
                "h3:组件的",
                "h3:按钮",
                "h4:按钮的",
                "h1:后端",
            ]
        );
        // 下一级的章在上一级的章里面
        let front = html.split("<h1 class=\"chapter-title\">前端</h1>").nth(1).unwrap();
        let front = front.split("<h1 class=\"chapter-title\">后端</h1>").next().unwrap();
        assert!(front.contains("<section class=\"chapter depth-2\"") && front.contains("<section class=\"chapter depth-3\""), "{front}");
        // 目录：章一层层缩进（下一级的章在上一级那一行下面），每个链接都有对应的锚点
        let toc = toc_of(&html);
        assert!(
            toc.contains(">前端</a><ul><li class=\"toc-todo\"><a href=\"#todo-2\">前端的</a></li><li class=\"toc-chapter\"><a href=\"#chapter-1\">组件</a><ul>"),
            "{toc}"
        );
        assert!(toc.contains(">按钮</a><ul><li class=\"toc-todo\"><a href=\"#todo-4\">按钮的</a><span class=\"toc-done\">已完成</span></li></ul></li></ul></li></ul></li><li class=\"toc-chapter\"><a href=\"#chapter-3\">后端</a>"), "{toc}");
        let t = |s: &str| toc.find(s).unwrap_or_else(|| panic!("目录里没有 {s}：{toc}"));
        assert!(t(">父二</a>") < t(">父一</a>") && t(">父一</a>") < t(">前端</a>") && t(">组件</a>") < t(">后端</a>"));
        for href in toc.split("href=\"#").skip(1).map(|s| s.split('"').next().unwrap()) {
            assert!(html.contains(&format!("id=\"{href}\"")), "没有锚点 {href}");
        }
        assert_eq!(toc.matches("<ul>").count(), toc.matches("</ul>").count(), "{toc}");
        // 没有待办的子项目也列出来
        let back = html.split("<h1 class=\"chapter-title\">后端</h1>").nth(1).unwrap();
        assert!(back.starts_with("<p class=\"empty\">没有待办</p>"), "{back}");
    }

    #[test]
    fn chapter_without_own_todos_goes_straight_to_its_sub_projects() {
        // 「需求」自己没有待办、下面有子项目：不写「没有待办」，标题后面直接是第一个子项目的章（打印时接在标题后面）
        let root = section(
            "",
            vec![],
            vec![section("需求", vec![], vec![section("需求/前端", vec![item("需求/前端", "页面", "", false)], vec![])])],
        );
        let html = render(&doc(Scope::Workspace, root), now());
        assert!(html.contains("<h1 class=\"chapter-title\">需求</h1><section class=\"chapter depth-2\""), "{html}");
        assert!(!html.contains("没有待办</p>"), "{html}");
        // 导出的项目自己没有待办：封面后面直接是第一章，不写「没有待办」
        let root = section("需求", vec![], vec![section("需求/前端", vec![item("需求/前端", "页面", "", false)], vec![])]);
        let html = render(&doc(Scope::Project, root), now());
        assert!(html.contains("</div><section class=\"chapter depth-1\""), "{html}");
        assert!(!html.contains("class=\"own\"") && !html.contains("没有待办</p>"), "{html}");
        // 什么都没有的项目写「没有待办」
        let html = render(&doc(Scope::Project, section("需求", vec![], vec![])), now());
        assert!(html.contains("<section class=\"own\"><p class=\"empty\">没有待办</p></section>"), "{html}");
        assert!(toc_of(&html).contains("<p class=\"empty\">没有待办</p>"), "{html}");
    }

    #[test]
    fn workspace_chapters_follow_the_project_tree() {
        let root = section(
            "",
            vec![],
            vec![
                section("日常", vec![item("日常", "打卡", "", true)], vec![]),
                section(
                    "需求",
                    vec![],
                    vec![section(
                        "需求/前端",
                        vec![item("需求/前端", "页面", "", false)],
                        vec![section("需求/前端/组件", vec![item("需求/前端/组件", "按钮", "", false)], vec![])],
                    )],
                ),
            ],
        );
        let html = render(&doc(Scope::Workspace, root), now());
        assert!(html.contains("<div class=\"cover-kind\">工作区</div><h1 class=\"cover-title\">工作</h1>"), "{html}");
        // 项目数是顶层项目，另写各级子项目；待办连同各级子项目
        assert!(html.contains("<dt>项目</dt><dd>2 个（另有各级子项目 2 个）</dd>"), "{html}");
        assert!(html.contains("3 条（已完成 1 条，未完成 2 条）"), "{html}");
        assert!(html.contains("<section class=\"chapter depth-1\" id=\"chapter-0\"><h1 class=\"chapter-title\">日常</h1>"), "{html}");
        // 二级和更深的章前面写上它外面那几章
        assert!(
            html.contains("<section class=\"chapter depth-2\" id=\"chapter-2\"><h2 class=\"chapter-title\"><span class=\"chapter-path\">需求 / </span>前端</h2>"),
            "{html}"
        );
        assert!(
            html.contains("<section class=\"chapter depth-3\" id=\"chapter-3\"><h3 class=\"chapter-title\"><span class=\"chapter-path\">需求 / 前端 / </span>组件</h3>"),
            "{html}"
        );
        assert_eq!(headings(&html), ["h1:日常", "h2:打卡", "h1:需求", "h2:前端", "h3:页面", "h3:组件", "h4:按钮"]);
        // 目录：子项目在它的父项目下面，一级级缩进
        let toc = toc_of(&html);
        assert!(
            toc.contains(">需求</a><ul><li class=\"toc-chapter\"><a href=\"#chapter-2\">前端</a><ul><li class=\"toc-todo\"><a href=\"#todo-1\">页面</a></li><li class=\"toc-chapter\"><a href=\"#chapter-3\">组件</a>"),
            "{toc}"
        );
        // 没有子项目的工作区：项目数只有一个数
        let html = render(&doc(Scope::Workspace, section("", vec![], vec![section("日常", vec![], vec![])])), now());
        assert!(html.contains("<dt>项目</dt><dd>1 个</dd>"), "{html}");
        // 没有项目的工作区
        let html = render(&doc(Scope::Workspace, section("", vec![], vec![])), now());
        assert!(html.contains("<p class=\"empty\">没有待办</p>"), "{html}");
    }

    #[test]
    fn headings_stop_deepening_at_h6() {
        // 七级子项目：章的标题最深到 h6，里面待办的标题也是 h6；样式上三级和更深的一样
        let names = ["一", "二", "三", "四", "五", "六", "七"];
        let mut deepest: Option<Section> = None;
        for i in (0..names.len()).rev() {
            let path = names[..=i].join("/");
            let children = deepest.take().into_iter().collect();
            deepest = Some(section(&path, vec![item(&path, &format!("待办{}", names[i]), "", false)], children));
        }
        let html = render(&doc(Scope::Workspace, section("", vec![], vec![deepest.unwrap()])), now());
        let h = headings(&html);
        assert_eq!(h[0], "h1:一");
        assert_eq!(h[1], "h2:待办一");
        assert_eq!(h[10], "h6:六");
        assert_eq!(h[11], "h6:待办六");
        assert_eq!(h[12], "h6:七");
        assert_eq!(h[13], "h6:待办七");
        assert!(
            html.contains("<section class=\"chapter depth-3\" id=\"chapter-6\"><h6 class=\"chapter-title\"><span class=\"chapter-path\">一 / 二 / 三 / 四 / 五 / 六 / </span>七</h6>"),
            "{html}"
        );
        assert!(!html.contains("<h7"), "{html}");
    }

    #[test]
    fn sub_project_cover_shows_the_whole_path() {
        let root = section("需求/前端/组件", vec![item("需求/前端/组件", "按钮", "", false)], vec![]);
        let html = render(&doc(Scope::Project, root), now());
        assert!(html.contains("<title>需求 / 前端 / 组件</title>"), "{html}");
        assert!(html.contains("<div class=\"cover-kind\">子项目</div><h1 class=\"cover-title\">需求 / 前端 / 组件</h1>"), "{html}");
        assert!(html.contains("<dd>工作 / 需求 / 前端 / 组件</dd>") && !html.contains("<dt>子项目</dt>"), "{html}");
        assert!(html.contains("<span class=\"todo-where\">工作 / 需求 / 前端 / 组件</span>"), "{html}");
    }

    #[test]
    fn collect_reads_latest_and_keeps_the_tree() {
        let tmp = TempDir::new("collect");
        let s = Store::new(tmp.0.clone()).unwrap();
        s.create_workspace("工作").unwrap();
        s.create_project("工作", "需求").unwrap();
        s.create_sub_project("工作", "需求", "前端").unwrap();
        s.create_sub_project("工作", "需求/前端", "组件").unwrap();
        let a = s.create_todo("工作", "需求", "甲", "旧的").unwrap();
        let b = s.create_todo("工作", "需求", "乙", "").unwrap();
        let c = s.create_todo("工作", "需求/前端", "丙", "").unwrap();
        let d = s.create_todo("工作", "需求/前端/组件", "丁", "").unwrap();
        s.set_todo_done("工作", "需求", &b.id, true).unwrap();
        s.set_todo_done("工作", "需求/前端/组件", &d.id, true).unwrap();
        s.save_todo_content("工作", "需求", &a.id, "新的正文", None, true).unwrap();
        let group = |project: &str, ids: Vec<String>, children: Vec<Group>| Group { project: project.into(), ids, children };
        let tree = |own: Vec<String>| {
            group(
                "需求",
                own,
                vec![group("需求/前端", vec![c.id.clone()], vec![group("需求/前端/组件", vec![d.id.clone()], vec![])])],
            )
        };
        let req = |scope: Scope, include_done: bool, groups: Vec<Group>| Request {
            format: Format::Html,
            path: String::new(),
            scope,
            workspace: "工作".into(),
            include_done,
            groups,
        };
        // 顺序照给的（不再排），排好序之后被删掉的跳过；读的是磁盘上最新的；各级子项目原样留着
        let doc = collect(&s, &req(Scope::Project, true, vec![tree(vec![b.id.clone(), "已删除".into(), a.id.clone()])])).unwrap();
        let titles: Vec<&str> = doc.root.items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["乙", "甲"]);
        assert_eq!(doc.root.items[1].content, "新的正文");
        assert_eq!(doc.root.items[0].dir, s.project_path("工作", "需求").unwrap());
        let front = &doc.root.children[0];
        assert_eq!((front.project.as_str(), front.items[0].title.as_str()), ("需求/前端", "丙"));
        let comp = &front.children[0];
        assert_eq!((comp.project.as_str(), comp.items[0].title.as_str()), ("需求/前端/组件", "丁"));
        // 正文里的相对路径相对于它自己那一级的项目文件夹
        assert_eq!(comp.items[0].dir, s.project_path("工作", "需求/前端/组件").unwrap());
        assert_eq!(doc.count(), 4);
        assert_eq!(doc.title(), "需求");
        // 标签、优先级从 .todos.json 读出来，哪一级的项目里的都是
        s.set_todo_tags("工作", "需求", &a.id, &["工作".into(), "等回复".into()]).unwrap();
        s.set_todo_priority("工作", "需求", &a.id, 2).unwrap();
        s.set_todo_tags("工作", "需求/前端/组件", &d.id, &["界面".into()]).unwrap();
        s.set_todo_priority("工作", "需求/前端/组件", &d.id, 3).unwrap();
        let tagged = collect(&s, &req(Scope::Project, true, vec![tree(vec![a.id.clone()])])).unwrap();
        let first = &tagged.root.items[0];
        assert_eq!((first.tags.clone(), first.priority), (vec!["工作".to_string(), "等回复".to_string()], 2));
        let deep = &tagged.root.children[0].children[0].items[0];
        assert_eq!((deep.tags.clone(), deep.priority), (vec!["界面".to_string()], 3));
        let plain = &tagged.root.children[0].items[0];
        assert_eq!((plain.tags.len(), plain.priority), (0, 0));
        // 不含已完成的：每一级都去掉，封面上写明一共去掉了几条
        let doc = collect(&s, &req(Scope::Project, false, vec![tree(vec![b.id.clone(), a.id.clone()])])).unwrap();
        assert_eq!(doc.count(), 2);
        let html = render(&doc, now());
        assert!(html.contains("<dd>4 条（已完成 2 条，未完成 2 条）</dd>") && html.contains("<dd>不含已完成的 2 条待办</dd>"), "{html}");
        assert!(!html.contains(">乙</") && !html.contains(">丁</"), "{html}");
        // 导出的项目里的都完成了、不含已完成时：正文和目录都写「没有未完成的待办」
        let all_done = collect(&s, &req(Scope::Project, false, vec![group("需求", vec![b.id.clone()], vec![])])).unwrap();
        let done_html = render(&all_done, now());
        assert_eq!(done_html.matches("<p class=\"empty\">没有未完成的待办</p>").count(), 2, "{done_html}");
        // 子项目里的都完成了、不含已完成时写「没有未完成的待办」
        assert!(html.contains("<span class=\"chapter-path\">前端 / </span>组件</h2><p class=\"empty\">没有未完成的待办</p>"), "{html}");
        // 导出工作区：给的是各个顶层项目
        let ws = collect(&s, &req(Scope::Workspace, true, vec![tree(vec![a.id.clone()])])).unwrap();
        assert_eq!((ws.root.project.as_str(), ws.root.children.len(), ws.count()), ("", 1, 3));
        // 导出一条待办时它不在了要说；导出项目时只能给一个项目
        assert!(collect(&s, &req(Scope::Todo, true, vec![group("需求", vec!["不在".into()], vec![])])).is_err());
        assert!(collect(&s, &req(Scope::Project, true, vec![])).is_err());
    }

    /// 放掉之前 path 一直读不出来：Windows 上独占打开着，别处去掉读权限（放掉时还原）
    struct Unreadable {
        #[cfg(windows)]
        _file: fs::File,
        #[cfg(unix)]
        path: PathBuf,
    }

    impl Unreadable {
        fn new(path: &Path) -> Self {
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                Self { _file: fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap() }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
                Self { path: path.to_path_buf() }
            }
        }
    }

    #[cfg(unix)]
    impl Drop for Unreadable {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o644));
        }
    }

    fn gone_store(tag: &str) -> (TempDir, Store, Vec<Group>) {
        let tmp = TempDir::new(tag);
        let s = Store::new(tmp.0.join("data")).unwrap();
        s.create_workspace("工作").unwrap();
        s.create_project("工作", "需求").unwrap();
        s.create_sub_project("工作", "需求", "前端").unwrap();
        s.create_sub_project("工作", "需求/前端", "组件").unwrap();
        let a = s.create_todo("工作", "需求", "甲", "").unwrap();
        let b = s.create_todo("工作", "需求/前端", "乙", "").unwrap();
        let c = s.create_todo("工作", "需求/前端/组件", "丙", "").unwrap();
        let group = |project: &str, ids: Vec<String>, children: Vec<Group>| Group { project: project.into(), ids, children };
        let tree = vec![group(
            "需求",
            vec![a.id],
            vec![group("需求/前端", vec![b.id], vec![group("需求/前端/组件", vec![c.id], vec![])])],
        )];
        (tmp, s, tree)
    }

    fn gone_req(scope: Scope, groups: Vec<Group>) -> Request {
        Request { format: Format::Html, path: String::new(), scope, workspace: "工作".into(), include_done: true, groups }
    }

    /// 导出项目、工作区时，前端读完数据（之后还要等确认框、「另存为」对话框）到真的导出之间，项目、工作区在外部被删掉、
    /// 改了名：报错，不写出一份「待办 0 条」、少了一章的文件（docs/requirements.md「导出」）
    #[test]
    fn collect_fails_when_the_project_or_workspace_is_gone() {
        let (tmp, s, tree) = gone_store("gone");
        let ws = s.workspace_path("工作").unwrap();
        for scope in [Scope::Project, Scope::Workspace] {
            assert_eq!(collect(&s, &gone_req(scope, tree.clone())).unwrap().count(), 3);
        }
        // 导出的项目自己、导出工作区时其中的顶层项目改了名
        fs::rename(ws.join("需求"), ws.join("需求（改名）")).unwrap();
        assert_eq!(collect(&s, &gone_req(Scope::Project, tree.clone())).unwrap_err(), "项目不存在，可能已被删除或移动");
        assert_eq!(collect(&s, &gone_req(Scope::Workspace, tree.clone())).unwrap_err(), "项目「需求」不存在，可能已被删除或移动");
        fs::rename(ws.join("需求（改名）"), ws.join("需求")).unwrap();
        // 各级子项目改了名、被删掉：写明是哪个
        fs::rename(ws.join("需求/前端/组件"), ws.join("需求/前端/组件2")).unwrap();
        for scope in [Scope::Project, Scope::Workspace] {
            let err = collect(&s, &gone_req(scope, tree.clone())).unwrap_err();
            assert_eq!(err, "项目「需求 / 前端 / 组件」不存在，可能已被删除或移动");
        }
        fs::remove_dir_all(ws.join("需求/前端/组件2")).unwrap();
        let err = collect(&s, &gone_req(Scope::Project, tree.clone())).unwrap_err();
        assert_eq!(err, "项目「需求 / 前端 / 组件」不存在，可能已被删除或移动");
        // 工作区改了名
        let moved = tmp.0.join("data").join("工作（改名）");
        fs::rename(&ws, &moved).unwrap();
        assert_eq!(collect(&s, &gone_req(Scope::Workspace, tree.clone())).unwrap_err(), "工作区不存在，可能已被删除或改名");
        assert_eq!(collect(&s, &gone_req(Scope::Project, tree.clone())).unwrap_err(), "项目不存在，可能已被删除或移动");
        fs::rename(&moved, &ws).unwrap();
        // 前端读完数据之后才被删掉、移走的待办照旧跳过（导出了几条照实写）
        let mut tree = tree;
        tree[0].children[0].children.clear();
        let a = &tree[0].ids[0];
        fs::remove_file(s.todo_path("工作", "需求", a).unwrap()).unwrap();
        for scope in [Scope::Project, Scope::Workspace] {
            assert_eq!(collect(&s, &gone_req(scope, tree.clone())).unwrap().count(), 1);
        }
    }

    /// 待办还在、却读不出来（被别的程序独占着、没有读的权限）：报错，写明是哪一条，不悄悄少导出
    #[test]
    fn collect_fails_when_a_todo_cannot_be_read() {
        let (_tmp, s, tree) = gone_store("unreadable");
        let id = tree[0].children[0].ids[0].clone();
        let path = s.todo_path("工作", "需求/前端", &id).unwrap();
        let hold = Unreadable::new(&path);
        // 以 root 跑时去掉了读权限也读得出来，这里看不出什么
        if fs::read(&path).is_ok() {
            return;
        }
        for scope in [Scope::Project, Scope::Workspace] {
            let err = collect(&s, &gone_req(scope, tree.clone())).unwrap_err();
            assert!(err.starts_with(&format!("「需求 / 前端」里的待办「{id}」读不出来（读取待办失败：")), "{err}");
        }
        drop(hold);
        assert_eq!(collect(&s, &gone_req(Scope::Project, tree)).unwrap().count(), 3);
    }

    #[test]
    fn images_in_deep_projects_are_embedded() {
        // 正文里粘贴的图片存在它那一级项目的 .assets\{id}\ 里，正文写相对路径：导出时嵌进去
        let tmp = TempDir::new("deep-img");
        let s = Store::new(tmp.0.clone()).unwrap();
        s.create_workspace("工作").unwrap();
        s.create_project("工作", "需求").unwrap();
        s.create_sub_project("工作", "需求", "前端").unwrap();
        s.create_sub_project("工作", "需求/前端", "组件").unwrap();
        let t = s.create_todo("工作", "需求/前端/组件", "截图", "").unwrap();
        let saved = s.save_image("工作", "需求/前端/组件", &t.id, "png", PNG).unwrap();
        s.save_todo_content("工作", "需求/前端/组件", &t.id, &format!("![截图](<{}>)\n", saved.link), None, true).unwrap();
        let req = Request {
            format: Format::Html,
            path: String::new(),
            scope: Scope::Workspace,
            workspace: "工作".into(),
            include_done: true,
            groups: vec![Group {
                project: "需求".into(),
                ids: vec![],
                children: vec![Group {
                    project: "需求/前端".into(),
                    ids: vec![],
                    children: vec![Group { project: "需求/前端/组件".into(), ids: vec![t.id.clone()], children: vec![] }],
                }],
            }],
        };
        let html = render(&collect(&s, &req).unwrap(), now());
        assert!(html.contains(&format!("src=\"data:image/png;base64,{}\"", b64(PNG))), "{html}");
        assert!(!html.contains("图片不存在"), "{html}");
    }

    #[test]
    fn footnotes_of_different_todos_do_not_clash() {
        let root = section("需求", vec![item("需求", "一", "甲[^1]\n\n[^1]: 一的", false)], vec![section(
            "需求/前端",
            vec![item("需求/前端", "二", "乙[^1]\n\n[^1]: 二的", false)],
            vec![],
        )]);
        let html = render(&doc(Scope::Project, root), now());
        assert!(html.contains("id=\"md-todo-0-fn-1\"") && html.contains("id=\"md-todo-1-fn-1\""), "{html}");
    }
}
