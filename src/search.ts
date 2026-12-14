import { useEffect, useMemo, useState } from "react";
import { api } from "./api";
import { hasTag, sameTag } from "./tags";
import type { TodoSummary } from "./types";
import { displayTitle } from "./utils";

// 全文搜索：侧栏和首页的搜索除了在前端匹配项目名、待办标题、正文开头和标签，还让 Rust 端在正文全文里查关键字
// （正文缓存在内存里，文件没变就不重新读），把正文里有关键字的待办也列出来，并显示命中处附近的一段。
// 关键字以 # 开头时只按标签找（tagQuery），不查正文

/**
 * 全文搜索的结果：工作区 → 待办（hitKey）→ 正文里命中处附近的一段。指定了在哪些工作区里查时，查过的工作区都在里面
 * （没有命中的是 NO_HITS），不在里面的是还没查的（例如搜索时刚选中的）；查全部工作区时只有有命中的
 */
export type ContentHits = ReadonlyMap<string, ReadonlyMap<string, string>>;

/** 一个查过的工作区里没有命中的（侧栏的行据此判断要不要重新渲染，要是同一个对象） */
export const NO_HITS: ReadonlyMap<string, string> = new Map();

/**
 * 关键字以 #（全角的 ＃ 也算）开头时只按标签找：返回 # 后面的标签名（去掉首尾空白；只输入了 # 时是空的，
 * 列出有标签的待办）；不是这样的关键字返回 null
 */
export function tagQuery(keyword: string): string | null {
  const k = keyword.trim();
  return /^[#＃]/.test(k) ? k.replace(/^[#＃]+/, "").trim() : null;
}

/** 高亮标题、正文片段、项目名用的关键字：只按标签找时没有 */
export const textKeyword = (keyword: string) => (tagQuery(keyword) === null ? keyword.trim() : "");

/**
 * 待办符不符合搜索：标题、正文开头里有关键字，或者有标签的名字里有关键字（都不区分大小写）；
 * 只按标签找（#标签名）时要有这个标签（名字一样，不区分大小写），只输入 # 时有标签就算。正文全文由 Rust 端另外查
 */
export function matchTodo(t: TodoSummary, keyword: string): boolean {
  const k = keyword.trim().toLowerCase();
  if (!k) return true;
  const tag = tagQuery(k);
  if (tag !== null) return tag ? hasTag(t.tags, tag) : t.tags.length > 0;
  return t.title.toLowerCase().includes(k) || t.preview.toLowerCase().includes(k) || t.tags.some((x) => x.toLowerCase().includes(k));
}

/**
 * 文字里关键字出现的地方（不区分大小写，同 matchTodo 用 toLowerCase），按原文的下标 [开始, 结束)，从前往后、不重叠。
 * 有的字转成小写后变长（如 İ 变成 i 加一个附加点），不能拿小写后的下标直接截原文：这时逐字转小写，记下小写后的每个位置
 * 来自原文的哪个字；命中处的头、尾落在这样的字中间时，整个字都算进去
 */
export function matchRanges(text: string, keyword: string): [number, number][] {
  const k = keyword.toLowerCase();
  if (!k) return [];
  let lower = text.toLowerCase();
  // 小写后第 i 个位置来自原文的哪个下标（那个字的开头）；长度没变时一一对应，不用记
  let from: number[] | null = null;
  if (lower.length !== text.length) {
    lower = "";
    from = [];
    for (let i = 0; i < text.length; ) {
      const ch = String.fromCodePoint(text.codePointAt(i)!);
      const l = ch.toLowerCase();
      lower += l;
      for (let n = 0; n < l.length; n++) from.push(i);
      i += ch.length;
    }
  }
  const map = from;
  /** 小写后的 [j, end) 在原文里是哪一段 */
  const original = (j: number, end: number): [number, number] => {
    if (!map) return [j, end];
    const last = map[end - 1];
    return [map[j], last + String.fromCodePoint(text.codePointAt(last)!).length];
  };
  const out: [number, number][] = [];
  for (let j = lower.indexOf(k); j >= 0; j = lower.indexOf(k, j + k.length)) {
    const [start, end] = original(j, j + k.length);
    const prev = out[out.length - 1];
    // 前一处的尾和这一处的头落在同一个字里：合成一段
    if (prev && start < prev[1]) prev[1] = Math.max(prev[1], end);
    else out.push([start, end]);
  }
  return out;
}

/** 搜索时这个标签要不要高亮：名字里有关键字；只按标签找时是要找的那个 */
export function tagHit(tag: string, keyword: string): boolean {
  const k = keyword.trim();
  if (!k) return false;
  const q = tagQuery(k);
  if (q !== null) return !!q && sameTag(tag, q);
  return tag.toLowerCase().includes(k.toLowerCase());
}

export const hitKey = (project: string, id: string) => `${project}\u0000${id}`;

/** 输入停下来多久再查（ms）；数据变了（保存、刷新）后重新查也等这么久 */
const SEARCH_DELAY = 200;

const sameMap = (a: ReadonlyMap<string, string>, b: ReadonlyMap<string, string>) =>
  a.size === b.size && [...a].every(([k, v]) => b.get(k) === v);

/** 按工作区分组，查过的工作区（searched）都列上；和上一次查的结果一样的工作区沿用原来的对象 */
function group(
  list: { workspace: string; project: string; id: string; snippet: string }[],
  searched: readonly string[] | null,
  before: ContentHits | null,
) {
  const hits = new Map<string, Map<string, string>>();
  for (const h of list) {
    let m = hits.get(h.workspace);
    if (!m) hits.set(h.workspace, (m = new Map()));
    m.set(hitKey(h.project, h.id), h.snippet);
  }
  const out = new Map<string, ReadonlyMap<string, string>>();
  for (const ws of searched ?? []) out.set(ws, NO_HITS);
  for (const [ws, m] of hits) {
    const old = before?.get(ws);
    out.set(ws, old && sameMap(old, m) ? old : m);
  }
  return out;
}

/**
 * 在正文全文里查关键字。workspaces 为 null 时查全部工作区；version 变了（数据刷新、保存之后）重新查。
 * 还没查完时返回 null（这时先只按标题和正文开头匹配）；关键字变了，旧的结果立刻作废。
 * 只按标签找（#标签名）时不查正文，直接是查完了、哪个工作区都没有命中的结果
 */
export function useContentSearch(
  workspaces: readonly string[] | null,
  keyword: string,
  version: unknown,
): ContentHits | null {
  const kw = keyword.trim();
  const tagOnly = tagQuery(kw) !== null;
  const [result, setResult] = useState<{ kw: string; hits: ContentHits } | null>(null);
  // 清空搜索后再输入原来的关键字也算变了：上次的结果要是留着，查完之前会先显示上次查到的（那之后保存、刷新过的话是旧的）
  const [lastKw, setLastKw] = useState(kw);
  if (lastKw !== kw) {
    setLastKw(kw);
    setResult(null);
  }
  // 工作区列表按内容比较，每次渲染新建的数组不会让它重新查
  const wsKey = workspaces && JSON.stringify(workspaces);
  // 只按标签找时每个工作区都列上（查完了、没有命中）：没列上的侧栏当成还没查，会一直显示「正在搜索正文…」
  const tagHits = useMemo(
    () => (tagOnly ? group([], wsKey ? (JSON.parse(wsKey) as string[]) : null, null) : null),
    [tagOnly, wsKey],
  );
  useEffect(() => {
    if (!kw || tagOnly) return;
    let stale = false;
    const timer = window.setTimeout(() => {
      const list = wsKey ? (JSON.parse(wsKey) as string[]) : null;
      api.searchTodos(list, kw).then(
        (found) => {
          if (stale) return;
          setResult((before) => ({ kw, hits: group(found, list, before?.kw === kw ? before.hits : null) }));
        },
        // 查不了正文时只按标题和正文开头匹配，不能一直显示「正在搜索」
        () => stale || setResult({ kw, hits: group([], list, null) }),
      );
    }, SEARCH_DELAY);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [kw, tagOnly, wsKey, version]);
  if (tagHits) return tagHits;
  return result && result.kw === kw ? result.hits : null;
}

/**
 * 搜索时待办下面显示的一段正文：显示出来的标题（或没有标题时的正文开头）里已经有关键字时不用；
 * 否则用全文搜索找到的那一段，全文搜索还没查完时先在正文开头里找。只按标签找时不显示
 */
export function searchSnippet(t: TodoSummary, keyword: string, hit: string | undefined): string | null {
  const k = textKeyword(keyword).toLowerCase();
  if (!k || displayTitle(t).text.toLowerCase().includes(k)) return null;
  if (hit) return hit;
  // 按原文的下标截（转小写后长度可能变了）
  const at = matchRanges(t.preview, k)[0];
  if (!at) return null;
  const [i, end] = at;
  const start = Math.max(0, i - 12);
  return (start > 0 ? "…" : "") + t.preview.slice(start, end + 60);
}
