// 侧栏树共用的定义：右侧显示的内容（选中项）和它在行上的键、折叠状态、待办计数、隐藏全部完成的项目时藏起哪些，
// 筛选时筛掉哪些项目，「全部折叠 / 全部展开」看哪些项目
import { isFiltering, matchFilter, type TodoFilter } from "../../filter";
import { ancestorsOf, deepCounts, deepTodos, depthOf, inProject } from "../../projects";
import type { ProjectNode, WorkspaceTree } from "../../types";

/** 折叠状态里工作区本身用的键（项目用项目路径，子项目是「父项目/子项目」，再往下一样） */
export const WS_KEY = "\u0000workspace";

/** 右侧显示的内容：只有 workspace 时是工作区概览，有 project（项目路径）时是项目概览，再有 todoId 时是这条待办 */
export interface Selection {
  workspace: string;
  project?: string;
  todoId?: string;
}

export type Collapsed = Record<string, boolean>;

/** 列表里每一行对应的选中项，存在行的 data-sel 上，键盘上下移动时按显示顺序取 */
export const selKey = (s: Selection) => JSON.stringify([s.workspace, s.project ?? "", s.todoId ?? ""]);

export function parseSelKey(key: string): Selection {
  const [workspace, project, todoId] = JSON.parse(key) as string[];
  return { workspace, project: project || undefined, todoId: todoId || undefined };
}

/**
 * 全部完成的项目：里面有待办，而且全都完成了；有子项目的连同各级子项目里的待办一起看。没有待办的（刚建的）不算。
 * projects 是这个工作区的全部项目
 */
export function isProjectDone(projects: readonly ProjectNode[], project: string): boolean {
  const todos = deepTodos(projects, project);
  return todos.length > 0 && todos.every((t) => t.done);
}

/**
 * 第 depth 级的项目（顶层是 0）在侧栏里缩进多少（px）：前 3 级每级 16，再往下每级 8，层级多时名字不会很快被挤没
 */
export function indentOf(depth: number): number {
  return Math.min(depth, 3) * 16 + Math.max(0, depth - 3) * 8;
}

/** 缩进最多到第几级（侧栏再宽也不再往下缩进） */
const MAX_INDENT_LEVELS = 10;
/** 项目行上除了缩进和名字的宽度（px，默认字号时）：左右边距、折叠箭头、文件夹图标、未完成数和间距 */
const ROW_CHROME = 110;
/** 缩进再多也要给名字留下的宽度（px）：六七个字 */
const MIN_LABEL = 80;

/**
 * 侧栏宽 width（px）时最多缩进到第几级：更深的项目和这一级缩进得一样多，不再往右挪，名字不会被挤没
 * （侧栏最窄 240 时 3 级，默认宽 300 时 10 级）
 */
export function indentLevelsFor(width: number): number {
  let levels = 0;
  while (levels < MAX_INDENT_LEVELS && indentOf(levels + 1) <= width - ROW_CHROME - MIN_LABEL) levels++;
  return levels;
}

/** 没有藏起来的项目时都用这一个，侧栏的行不必重新渲染 */
const NONE_HIDDEN: ReadonlySet<string> = new Set();

/**
 * 「隐藏全部完成的项目」开着时，侧栏里藏起来的项目（路径）：全部完成的，除了右侧正在显示的那个（项目概览，或打开着其中的
 * 待办），免得正看着的东西从左边消失，和刚切走、还要再显示一会儿的（lingering，见 lingeringAfter）；显示的、刚切走的是
 * 子项目时，它的各级父项目也不藏。藏起来的项目连同各级子项目一起不显示，这时它下面的不再单独列进来；父项目没藏时，
 * 全部完成的子项目单独藏（每一级都这样看）。侧栏搜索时什么都不藏，名字或待办命中的照常列出
 */
export function hiddenDoneProjects(
  projects: readonly ProjectNode[],
  o: {
    hide: boolean;
    /** 侧栏搜索的关键字，调用方传 trim 过的（Sidebar 的 kw），空的是没在搜索 */
    keyword: string;
    selProject?: string;
    lingering?: ReadonlySet<string>;
  },
): ReadonlySet<string> {
  if (!o.hide || o.keyword) return NONE_HIDDEN;
  const showing = [o.selProject, ...(o.lingering ?? [])].filter((x) => x !== undefined);
  const counts = deepCounts(projects);
  const hidden = new Set<string>();
  // 从上往下一级一级看：父项目藏起来了，下面的跟着藏，不再单独算
  const byDepth = [...projects].sort((a, b) => depthOf(a.name) - depthOf(b.name));
  for (const { name } of byDepth) {
    if (ancestorsOf(name).some((a) => hidden.has(a))) continue;
    const c = counts.get(name);
    if (c && c.total > 0 && c.undone === 0 && !showing.some((x) => inProject(x, name))) hidden.add(name);
  }
  return hidden.size ? hidden : NONE_HIDDEN;
}

/**
 * 开着筛选时侧栏里筛掉的项目（路径）：项目自己和各级子项目里都没有符合筛选的待办的（隐藏已完成的待办时已完成的不算）。
 * 自己或哪一级子项目里有符合的，它就照常显示，它的各级父项目也有符合的（就是这一条），一样照常显示。
 * 除了右侧正在显示的、刚切走还要再显示一会儿的（同 hiddenDoneProjects，显示的是子项目时它的各级父项目也不筛）。
 * 筛掉的项目连同各级子项目一起不显示，这时它下面的不再单独列进来；父项目没筛掉时，没有符合的子项目单独筛掉
 * （每一级都这样看）。没开筛选时什么都不筛
 */
export function hiddenByFilter(
  projects: readonly ProjectNode[],
  o: {
    filter: TodoFilter;
    /** 隐藏已完成的待办 */
    hideDone: boolean;
    selProject?: string;
    lingering?: ReadonlySet<string>;
  },
): ReadonlySet<string> {
  if (!isFiltering(o.filter)) return NONE_HIDDEN;
  const showing = [o.selProject, ...(o.lingering ?? [])].filter((x) => x !== undefined);
  const hidden = new Set<string>();
  // 从上往下一级一级看：父项目筛掉了，下面的跟着筛掉，不再单独算
  const byDepth = [...projects].sort((a, b) => depthOf(a.name) - depthOf(b.name));
  for (const { name } of byDepth) {
    if (ancestorsOf(name).some((a) => hidden.has(a))) continue;
    if (showing.some((x) => inProject(x, name))) continue;
    const todos = deepTodos(projects, name);
    if (!todos.some((t) => (!o.hideDone || !t.done) && matchFilter(t, o.filter))) hidden.add(name);
  }
  return hidden.size ? hidden : NONE_HIDDEN;
}

/** 两种藏起来的项目合起来（有一边是空的时直接用另一边，侧栏的行不必重新渲染） */
export function unionHidden(a: ReadonlySet<string>, b: ReadonlySet<string>): ReadonlySet<string> {
  if (!a.size) return b;
  if (!b.size) return a;
  return new Set([...a, ...b]);
}

/** 藏起来的项目（hiddenDoneProjects、hiddenByFilter）里有它或它的哪一级父项目：侧栏里看不见 */
export const isHidden = (hidden: ReadonlySet<string>, project: string) =>
  hidden.size > 0 && (hidden.has(project) || ancestorsOf(project).some((a) => hidden.has(a)));

/**
 * 侧栏顶部「全部折叠 / 全部展开」显示哪个：看得见的项目有展开着的时是「全部折叠」，都折叠着时是「全部展开」。
 * 看不见的不算：折叠着的工作区里的项目、折叠着的（哪一级）父项目里的子项目；hiddenOf(tree) 是这个工作区里藏起来的项目
 * （hiddenDoneProjects 和筛选时筛掉的 hiddenByFilter 合起来，和侧栏的树用同样的参数算），它们默认展开着，看不见也折叠不了。算进去的话折叠完看得见的项目后
 * 按钮还是「全部折叠」，点了界面没有变化。只对展开着、有展开着的项目的工作区才调用 hiddenOf
 */
export function anyVisibleProjectOpen(
  trees: readonly WorkspaceTree[],
  collapsedOf: (workspace: string) => Collapsed,
  hiddenOf: (tree: WorkspaceTree) => ReadonlySet<string>,
): boolean {
  return trees.some((t) => {
    const c = collapsedOf(t.name);
    if (c[WS_KEY]) return false;
    const isOpen = (name: string) => !c[name] && !ancestorsOf(name).some((a) => c[a]);
    const open = t.projects.filter((p) => isOpen(p.name));
    if (!open.length) return false;
    const hidden = hiddenOf(t);
    return open.some((p) => !isHidden(hidden, p.name));
  });
}

/**
 * 侧栏顶部「全部折叠 / 全部展开」按钮现在做什么：看得见的项目有展开着的时全部折叠（collapse），否则全部展开（expand）。
 * 搜索时（keyword 不是空的）侧栏不管折叠状态、全部展开着，点了界面也没有变化，返回 null：按钮不能点
 * （同侧栏里的折叠箭头、双击、键盘，搜索时都不折叠）。参数同 anyVisibleProjectOpen
 */
export function collapseAllAction(
  trees: readonly WorkspaceTree[],
  collapsedOf: (workspace: string) => Collapsed,
  hiddenOf: (tree: WorkspaceTree) => ReadonlySet<string>,
  keyword: string,
): "collapse" | "expand" | null {
  if (keyword.trim()) return null;
  return anyVisibleProjectOpen(trees, collapsedOf, hiddenOf) ? "collapse" : "expand";
}

/**
 * 右侧显示的内容离开一个要藏起来的项目后，它在侧栏里再显示多久（毫秒）。比 Windows 的双击间隔（默认 500，最长约 900）长：
 * 在它下面的项目里双击时，第一下点击切走后它不会马上消失、让下面的行移到鼠标底下，第二下还落在同一行上
 */
export const LINGER_MS = 1000;

/** 刚切走、还要在侧栏里再显示一会儿的项目：工作区 → 项目路径 */
export type Lingering = ReadonlyMap<string, ReadonlySet<string>>;
export const NO_LINGERING: Lingering = new Map();

/**
 * 右侧显示的内容从 from 换到 to 之后，还要再显示一会儿的项目：离开的项目（在同一项目里换待办、换到它的概览不算离开）
 * 在 keep 说要留时（会被藏起来的：开着隐藏全部完成的项目、全部完成了、不在搜索）加进来；回到的项目去掉，它正显示着，
 * 照常显示。没有变化时返回 prev 本身，没变的工作区沿用原来的集合（侧栏里这些工作区不必重新渲染）
 */
export function lingeringAfter(
  prev: Lingering,
  from: Selection,
  to: Selection,
  keep: (workspace: string, project: string) => boolean,
): Lingering {
  let next = prev;
  const edit = (ws: string, project: string, add: boolean) => {
    const names = new Set(next.get(ws));
    if (add) names.add(project);
    else names.delete(project);
    const m = new Map(next);
    if (names.size) m.set(ws, names);
    else m.delete(ws);
    next = m;
  };
  const left = from.project;
  if (
    left &&
    (from.workspace !== to.workspace || left !== to.project) &&
    !next.get(from.workspace)?.has(left) &&
    keep(from.workspace, left)
  )
    edit(from.workspace, left, true);
  if (to.project && next.get(to.workspace)?.has(to.project)) edit(to.workspace, to.project, false);
  return next;
}

export const countDone = (t: WorkspaceTree) => t.projects.reduce((n, p) => n + p.todos.filter((x) => x.done).length, 0);
export const countAll = (t: WorkspaceTree) => t.projects.reduce((n, p) => n + p.todos.length, 0);
