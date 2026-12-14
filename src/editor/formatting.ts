import { ensureSyntaxTree, syntaxTree } from "@codemirror/language";
import {
  type ChangeSet,
  type ChangeSpec,
  EditorSelection,
  type EditorState,
  type Line,
  type SelectionRange,
} from "@codemirror/state";
import type { EditorView } from "@codemirror/view";
import type { SyntaxNode, Tree } from "@lezer/common";
import { containerPrefix, fencePrefix, matchPrefix } from "./codeFences";
import { afterMark } from "./listLayout";

// 编辑快捷键的命令（按键见 editShortcuts.ts）。和 Typora 一样按原文加减 Markdown 标记，
// 只动选中的部分，别处的写法原样不动；实时渲染和源码模式下都能用。
// 返回 true 表示按键已处理（只读、在代码块里等做不了的情况也算，免得落到 CodeMirror 自带的同名按键上）

function tree(state: EditorState, upto: number): Tree {
  return ensureSyntaxTree(state, upto, 50) ?? syntaxTree(state);
}

/** pos 处由内向外的语法节点，两侧都看；同一个节点只给一次 */
function* around(state: EditorState, pos: number): Generator<SyntaxNode> {
  const seen = new Set<string>();
  for (const side of [1, -1] as const) {
    for (let n: SyntaxNode | null = tree(state, pos).resolveInner(pos, side); n; n = n.parent) {
      const id = `${n.name}:${n.from}:${n.to}`;
      if (seen.has(id)) continue;
      seen.add(id);
      yield n;
    }
  }
}

/** 包住 [from, to] 的 name 节点；光标（from == to）要在节点里面，碰到两端不算 */
function enclosing(state: EditorState, from: number, to: number, name: string): SyntaxNode | null {
  for (const n of around(state, from)) {
    if (n.name !== name) continue;
    if (from === to ? n.from < from && to < n.to : n.from <= from && to <= n.to) return n;
  }
  return null;
}

/**
 * [from, to] 碰到代码块（围栏的连同开头、结尾的 ``` 行，缩进的）时为 true。格式、段落命令不改代码块里的东西：
 * 光标在代码块里时不做，选中的范围跨进代码块时只改代码块外面的
 */
function touchesCode(state: EditorState, from: number, to: number): boolean {
  let found = false;
  tree(state, to).iterate({
    from,
    to,
    enter: (n) => {
      if (found) return false;
      if (n.name === "FencedCode" || n.name === "CodeBlock") {
        found = true;
        return false;
      }
    },
  });
  return found;
}

/** 选区覆盖的各行里代码块外面的（段落命令改的行）；all 是全部选中的行，用来看选中的是不是只有一行 */
function editableLines(state: EditorState): { lines: Line[]; all: Line[] } {
  const all = selectedLines(state);
  return { lines: all.filter((l) => !touchesCode(state, l.from, l.to)), all };
}

/** 要删掉的一段原文 */
type Span = { from: number; to: number };

/** 把选区映射到改动之后，两端尽量留在插入的标记里面（光标不会跑到新加的 ** 外面） */
function mapInside(r: SelectionRange, set: ChangeSet): SelectionRange {
  const from = set.mapPos(r.from, 1);
  const to = Math.max(from, set.mapPos(r.to, -1));
  return r.anchor <= r.head ? EditorSelection.range(from, to) : EditorSelection.range(to, from);
}

/** 把选区映射到改动之后：贴着选区两端插入的标记算进选区（从行首选起时连同新加的 > 一起选中），光标放在插入的标记后面 */
function mapAround(r: SelectionRange, set: ChangeSet): SelectionRange {
  if (r.empty) return EditorSelection.cursor(set.mapPos(r.head, 1));
  const from = set.mapPos(r.from, -1);
  const to = set.mapPos(r.to, 1);
  return r.anchor <= r.head ? EditorSelection.range(from, to) : EditorSelection.range(to, from);
}

/** 按位置排序，去掉重复、重叠的 */
function uniqueSpans(spans: Span[]): Span[] {
  const out: Span[] = [];
  for (const c of [...spans].sort((x, y) => x.from - y.from)) {
    if (!out.length || c.from >= out[out.length - 1].to) out.push(c);
  }
  return out;
}

/** 段落命令：改的是行首的块标记 */
function dispatchChanges(view: EditorView, changes: ChangeSpec[]) {
  const { state } = view;
  const set = state.changes(changes);
  view.dispatch({
    changes: set,
    selection: EditorSelection.create(
      state.selection.ranges.map((r) => mapAround(r, set)),
      state.selection.mainIndex,
    ),
    scrollIntoView: true,
    userEvent: "input",
  });
}

/** 选区覆盖的各行，按顺序、不重复；选区结束在某行行首时不算那一行 */
export function selectedLines(state: EditorState): Line[] {
  const { doc } = state;
  const lines: Line[] = [];
  let last = 0;
  for (const r of state.selection.ranges) {
    const end = r.to > r.from && doc.lineAt(r.to).from === r.to ? r.to - 1 : r.to;
    for (let n = Math.max(doc.lineAt(r.from).number, last + 1); n <= doc.lineAt(end).number; n++) {
      lines.push(doc.line(n));
      last = n;
    }
  }
  return lines;
}

/** 行首的块标记：引用 >、缩进、列表符号（及任务框）、标题 #，各部分都可以没有 */
const PREFIX = /^((?:[ \t]*>[ \t]?)*)([ \t]*)(?:([-+*]|\d{1,9}[.)])([ \t]+|$)(\[[ xX]\](?:[ \t]+|$))?)?(#{1,6}(?:[ \t]+|$))?/;

interface Prefix {
  quote: string;
  indent: string;
  /** 列表符号连同后面的空格，如 "- "、"1. " */
  marker: string;
  ordered: boolean;
  task: string;
  heading: string;
  /** 块标记到哪里为止 */
  length: number;
}

function prefix(text: string): Prefix {
  const m = PREFIX.exec(text)!;
  return {
    quote: m[1],
    indent: m[2],
    marker: m[3] ? m[3] + m[4] : "",
    ordered: !!m[3] && /\d/.test(m[3]),
    task: m[5] ?? "",
    heading: m[6] ?? "",
    length: m[0].length,
  };
}

// ---- 行内格式 ----

type InlineStyle = "bold" | "italic" | "strike" | "code" | "underline";

const STYLES: Record<InlineStyle, { node: string | null; open: string; close: string }> = {
  bold: { node: "StrongEmphasis", open: "**", close: "**" },
  italic: { node: "Emphasis", open: "*", close: "*" },
  strike: { node: "Strikethrough", open: "~~", close: "~~" },
  code: { node: "InlineCode", open: "`", close: "`" },
  // Markdown 没有下划线，Typora 用 HTML 标签
  underline: { node: null, open: "<u>", close: "</u>" },
};

/** 节点首尾的标记（**、~~、==、` 等），删掉它们就去掉了这个格式 */
function edgeMarks(node: SyntaxNode): Span[] {
  const out: Span[] = [];
  const first = node.firstChild;
  const last = node.lastChild;
  if (first && first.from === node.from && first.name.endsWith("Mark")) out.push({ from: first.from, to: first.to });
  if (last && last !== first && last.to === node.to && last.name.endsWith("Mark")) {
    out.push({ from: last.from, to: last.to });
  }
  return out;
}

/** 一行里配成对的 <u>…</u>（不分大小写）：开标签、闭标签在这一行里的位置 */
function underlinePairs(text: string): { open: number; close: number }[] {
  const pairs: { open: number; close: number }[] = [];
  const opened: number[] = [];
  const tag = /<(\/?)u>/gi;
  for (let m = tag.exec(text); m; m = tag.exec(text)) {
    if (!m[1]) opened.push(m.index);
    else if (opened.length) pairs.push({ open: opened.pop()!, close: m.index });
  }
  return pairs;
}

/** <u>…</u> 的两个标签 */
const underlineTags = (lineFrom: number, p: { open: number; close: number }): Span[] => [
  { from: lineFrom + p.open, to: lineFrom + p.open + 3 },
  { from: lineFrom + p.close, to: lineFrom + p.close + 4 },
];

/**
 * 同一行里包住 [from, to] 的 <u>…</u> 的两个标签：选中的正好是配成对的 <u>…</u>，或者在最里面那一对的两个标签之间。
 * 按配对算：`<u>甲</u> <u>乙</u>` 整个选中时开头的 <u> 和结尾的 </u> 不是一对，不算
 */
function underlineAround(state: EditorState, from: number, to: number): Span[] | null {
  const line = state.doc.lineAt(from);
  if (to > line.to) return null;
  const a = from - line.from;
  const b = to - line.from;
  const pairs = underlinePairs(line.text);
  // pairs 按闭标签的先后排，包住选区的几对里先找到的是最里面的
  const hit = pairs.find((p) => p.open === a && p.close + 4 === b) ?? pairs.find((p) => p.open + 3 <= a && b <= p.close);
  return hit ? underlineTags(line.from, hit) : null;
}

/** 整个在 [from, to] 里面的这种格式（加的时候去掉它们的标记，合成一段，不套在一起） */
function marksInside(state: EditorState, from: number, to: number, node: string | null): Span[] {
  if (!node) {
    const line = state.doc.lineAt(from);
    return underlinePairs(line.text)
      .filter((p) => line.from + p.open >= from && line.from + p.close + 4 <= to)
      .flatMap((p) => underlineTags(line.from, p));
  }
  const out: Span[] = [];
  tree(state, to).iterate({
    from,
    to,
    enter: (n) => {
      if (n.name === node && n.from >= from && n.to <= to) out.push(...edgeMarks(n.node));
      // 行内代码里的 ** 等不是格式
      if (n.name === "InlineCode") return false;
    },
  });
  return out;
}

/** [from, to] 在各行上的部分，去掉两头的空白；从行首选起时跳过引用、列表、标题这些块标记 */
function segments(state: EditorState, from: number, to: number): [number, number][] {
  const { doc } = state;
  const out: [number, number][] = [];
  for (let n = doc.lineAt(from).number; n <= doc.lineAt(to).number; n++) {
    const line = doc.line(n);
    let a = Math.max(from, line.from + prefix(line.text).length);
    let b = Math.min(to, line.to);
    const text = doc.sliceString(a, b);
    a += text.length - text.trimStart().length;
    b -= text.length - text.trimEnd().length;
    if (b > a) out.push([a, b]);
  }
  return out;
}

/**
 * 加上 / 去掉行内格式（同 Typora 的 Ctrl+B 等）：选中的文字（跨行时每行分别看）都已经是这种格式时去掉它，
 * 否则给还不是的加上；光标在这种格式里时去掉它，不在时插入一对标记，光标放在中间
 */
export function toggleInline(view: EditorView, name: InlineStyle): boolean {
  const { state } = view;
  if (state.readOnly) return true;
  const style = STYLES[name];
  /** 包住 [a, b] 的这种格式的标记 */
  const marksAround = (a: number, b: number): Span[] | null => {
    if (!style.node) return underlineAround(state, a, b);
    const node = enclosing(state, a, b, style.node);
    return node ? edgeMarks(node) : null;
  };
  const spec = state.changeByRange((range) => {
    if (range.empty) {
      if (touchesCode(state, range.from, range.to)) return { range };
      const marks = marksAround(range.from, range.to);
      if (marks?.length) {
        const set = state.changes(marks);
        return { changes: set, range: mapInside(range, set) };
      }
      return {
        changes: { from: range.from, insert: style.open + style.close },
        range: EditorSelection.cursor(range.from + style.open.length),
      };
    }
    // 跨进代码块时代码块里的行不加、不去
    const segs = segments(state, range.from, range.to).filter(([a, b]) => !touchesCode(state, a, b));
    const found = segs.map(([a, b]) => marksAround(a, b));
    // 加的时候选中的文字里已有的这种格式去掉标记，和别的文字合成一段（`**甲** **乙**` → `**甲 乙**`）
    const changes: ChangeSpec[] =
      segs.length && found.every((m) => m?.length)
        ? uniqueSpans(found.flatMap((m) => m ?? []))
        : segs.flatMap(([a, b], i) =>
            found[i]?.length
              ? []
              : [
                  { from: a, insert: style.open },
                  ...uniqueSpans(marksInside(state, a, b, style.node)),
                  { from: b, insert: style.close },
                ],
          );
    const set = state.changes(changes);
    // 从行首（块标记之前）选起的，两端都放在标记外面，整段选中
    const outside = segs.length > 0 && range.from < segs[0][0];
    return { changes: set, range: outside ? mapAround(range, set) : mapInside(range, set) };
  });
  view.dispatch(state.update(spec, { scrollIntoView: true, userEvent: "input" }));
  return true;
}

const URL_TEXT = /^(?:https?:\/\/|mailto:)\S+$/i;

/**
 * 超链接：光标在链接里时去掉链接、只留文字；选中网址时变成 [网址](网址) 并选中前面的文字以便改写；
 * 选中其他文字时变成 [文字]()，光标放在括号里填地址；没有选中时插入 []()
 */
export const toggleLink = (view: EditorView): boolean => {
  const { state } = view;
  if (state.readOnly) return true;
  const spec = state.changeByRange((range) => {
    if (touchesCode(state, range.from, range.to)) return { range };
    const link = enclosing(state, range.from, range.to, "Link");
    const [open, close] = link?.getChildren("LinkMark") ?? [];
    if (link && open && close) {
      const set = state.changes([
        { from: open.from, to: open.to },
        { from: close.from, to: link.to },
      ]);
      return { changes: set, range: mapInside(range, set) };
    }
    if (range.empty) {
      return { changes: { from: range.from, insert: "[]()" }, range: EditorSelection.cursor(range.from + 1) };
    }
    const text = state.sliceDoc(range.from, range.to);
    if (URL_TEXT.test(text)) {
      return {
        changes: [
          { from: range.from, insert: "[" },
          { from: range.to, insert: `](${text})` },
        ],
        range: EditorSelection.range(range.from + 1, range.to + 1),
      };
    }
    return {
      changes: [
        { from: range.from, insert: "[" },
        { from: range.to, insert: "]()" },
      ],
      range: EditorSelection.cursor(range.to + 3),
    };
  });
  view.dispatch(state.update(spec, { scrollIntoView: true, userEvent: "input" }));
  return true;
};

/** 清除格式时去掉的 HTML 标签 */
const FORMAT_TAG = /^<\/?(?:u|b|i|em|strong|s|del|strike|ins|mark|sub|sup|small|big|font|span)\b[^>]*>$/i;

/** 去掉 node 这层格式要删的标记；不是格式的返回空 */
function formatMarks(state: EditorState, node: SyntaxNode): Span[] {
  switch (node.name) {
    case "Emphasis":
    case "StrongEmphasis":
    case "Strikethrough":
    case "Highlight":
    case "InlineCode":
    case "Autolink":
      return edgeMarks(node);
    case "Link": {
      // 留下 [ ] 里的文字
      const [open, close] = node.getChildren("LinkMark");
      return open && close
        ? [
            { from: open.from, to: open.to },
            { from: close.from, to: node.to },
          ]
        : [];
    }
    case "HTMLTag":
      return FORMAT_TAG.test(state.sliceDoc(node.from, node.to)) ? [{ from: node.from, to: node.to }] : [];
    default:
      return [];
  }
}

/** 清除格式：去掉选中部分碰到的加粗、斜体、删除线、高亮、行内代码、链接和 <u> 等标签；没有选中时去掉光标所在的格式 */
export const clearFormat = (view: EditorView): boolean => {
  const { state } = view;
  if (state.readOnly) return true;
  const spec = state.changeByRange((range) => {
    const found: Span[] = [];
    const inCode = touchesCode(state, range.from, range.to);
    if (range.empty) {
      if (inCode) return { range };
      for (const n of around(state, range.head)) {
        if (n.from < range.head && range.head < n.to) found.push(...formatMarks(state, n));
      }
    } else {
      tree(state, range.to).iterate({
        from: range.from,
        to: range.to,
        enter: (ref) => {
          if (ref.name === "FencedCode" || ref.name === "CodeBlock") return false;
          if (ref.to > range.from && ref.from < range.to) found.push(...formatMarks(state, ref.node));
          if (ref.name === "InlineCode" || ref.name === "HTMLTag") return false;
        },
      });
    }
    // <u> 标签按原文找，代码块里的不算
    if (!inCode) found.push(...(underlineAround(state, range.from, range.to) ?? []));
    // 同一处可能找到两次（<u> 标签）
    const set = state.changes(uniqueSpans(found));
    return { changes: set, range: mapInside(range, set) };
  });
  view.dispatch(state.update(spec, { scrollIntoView: true, userEvent: "delete" }));
  return true;
};

// ---- 段落 ----

/** 行首的引用标记和缩进 */
const QUOTE_LEAD = /^(?:[ \t]*>[ \t]?)*[ \t]*/;

/** 能当下面画线的标题（=== / ---）的下划线的行：上面一行是正文时，这一行会把它变成标题 */
const UNDERLINE = /^(?:=+|-+)[ \t]*$/;

/** 紧接在正文后面也另起一块、不会接到正文里的行：列表项、# 标题、引用、代码块 */
const INTERRUPTS = /^(?:[-+*][ \t]+\S|1[.)][ \t]+\S|#{1,6}(?:[ \t]|$)|>|`{3}|~{3})/;

/** line 所在的下面画 === / --- 的标题（这一行是它的文字或下划线） */
function setextAt(state: EditorState, line: Line): SyntaxNode | null {
  for (let n: SyntaxNode | null = tree(state, line.to).resolveInner(line.to, -1); n; n = n.parent) {
    if (n.name === "SetextHeading1" || n.name === "SetextHeading2") return n;
    if (n.name === "Document") break;
  }
  return null;
}

/**
 * 下面画 === / --- 的标题（Setext）改成 next 级：1、2 级换下划线的 = / -；3～6 级改成 # 标题（几行文字接成一行，
 * 去掉下划线那一行）；0 变回正文，去掉下划线（下一行会接到这段正文里时留下一个空行隔开）
 */
function setextChanges(state: EditorState, heading: SyntaxNode, next: number): ChangeSpec[] {
  const { doc } = state;
  const mark = heading.getChild("HeaderMark");
  if (!mark) return [];
  const underline = doc.lineAt(mark.from);
  if (next === 1 || next === 2) {
    return [{ from: mark.from, to: mark.to, insert: (next === 1 ? "=" : "-").repeat(mark.to - mark.from) }];
  }
  const first = doc.lineAt(heading.from);
  /** 删掉下划线那一整行 */
  const dropUnderline = { from: underline.from - 1, to: underline.to };
  if (next === 0) {
    const after = underline.number < doc.lines ? doc.line(underline.number + 1).text : "";
    const rest = after.slice(QUOTE_LEAD.exec(after)![0].length);
    if (!rest || INTERRUPTS.test(rest)) return [dropUnderline];
    // 下一行是正文：留下一个空行（引用里留着 >），不然它接到这段里
    const quote = /^(?:[ \t]*>[ \t]?)*/.exec(underline.text)![0].trimEnd();
    return [{ from: underline.from, to: underline.to, insert: quote }];
  }
  const changes: ChangeSpec[] = [{ from: heading.from, insert: `${"#".repeat(next)} ` }];
  // # 标题只有一行：几行文字用空格接起来
  for (let n = first.number + 1; n < underline.number; n++) {
    const prev = doc.line(n - 1);
    const line = doc.line(n);
    changes.push({
      from: prev.from + prev.text.trimEnd().length,
      to: line.from + QUOTE_LEAD.exec(line.text)![0].length,
      insert: " ",
    });
  }
  changes.push(dropUnderline);
  return changes;
}

/**
 * 把选中各行的标题级别换成 pick 给的（0 是正文），标题标记写在引用、列表符号之后。下面画 === / --- 的标题
 * 连同下划线算一个（setextChanges）；# 标题变回正文、下一行像 === / --- 时隔一个空行，免得变成下面画线的标题
 */
function changeHeadings(view: EditorView, pick: (level: number, levels: number[]) => number): boolean {
  const { state } = view;
  if (state.readOnly) return true;
  const { doc } = state;
  const { lines: editable, all } = editableLines(state);
  const lines = all.length > 1 ? editable.filter((l) => l.text.trim()) : editable;
  const units: { line: Line; setext: SyntaxNode | null; level: number }[] = [];
  for (const line of lines) {
    const setext = setextAt(state, line);
    if (setext) {
      if (!units.some((u) => u.setext?.from === setext.from)) {
        units.push({ line, setext, level: setext.name === "SetextHeading1" ? 1 : 2 });
      }
    } else {
      units.push({ line, setext: null, level: prefix(line.text).heading.trim().length });
    }
  }
  const levels = units.map((u) => u.level);
  const changes: ChangeSpec[] = [];
  units.forEach(({ line, setext, level }) => {
    const next = pick(level, levels);
    if (next === level) return;
    if (setext) {
      changes.push(...setextChanges(state, setext, next));
      return;
    }
    const p = prefix(line.text);
    const from = line.from + p.quote.length + p.indent.length + p.marker.length + p.task.length;
    changes.push({ from, to: from + p.heading.length, insert: next ? `${"#".repeat(next)} ` : "" });
    if (next === 0 && line.number < doc.lines) {
      const below = doc.line(line.number + 1).text;
      if (UNDERLINE.test(below.slice(QUOTE_LEAD.exec(below)![0].length))) {
        changes.push({ from: line.to, insert: state.lineBreak + /^(?:[ \t]*>[ \t]?)*/.exec(below)![0].trimEnd() });
      }
    }
  });
  dispatchChanges(view, changes);
  return true;
}

/** Ctrl+1~6：变成对应级别的标题；已经都是这一级时变回正文 */
export const setHeading = (view: EditorView, level: number) =>
  changeHeadings(view, (_cur, levels) => (levels.every((l) => l === level) ? 0 : level));

/** Ctrl+0：变回正文 */
export const setParagraph = (view: EditorView) => changeHeadings(view, () => 0);

/** Ctrl+=：提升一级（正文 → 标题 6 → … → 标题 1） */
export const headingUp = (view: EditorView) => changeHeadings(view, (l) => (l === 0 ? 6 : Math.max(1, l - 1)));

/** Ctrl+-：降低一级（标题 1 → … → 标题 6 → 正文） */
export const headingDown = (view: EditorView) => changeHeadings(view, (l) => (l === 0 || l === 6 ? 0 : l + 1));

const QUOTED = /^([ \t]{0,3})>[ \t]?/;

/** 引用：选中的各行都已是引用时去掉一层 >，否则每行加一层 */
export const toggleQuote = (view: EditorView): boolean => {
  const { state } = view;
  if (state.readOnly) return true;
  const { lines, all } = editableLines(state);
  const filled = lines.filter((l) => l.text.trim());
  const changes: ChangeSpec[] = [];
  if (filled.length && filled.every((l) => QUOTED.test(l.text))) {
    for (const l of lines) {
      const m = QUOTED.exec(l.text);
      if (m) changes.push({ from: l.from + m[1].length, to: l.from + m[0].length });
    }
  } else {
    for (const l of lines) changes.push({ from: l.from, insert: l.text.trim() || all.length === 1 ? "> " : ">" });
  }
  dispatchChanges(view, changes);
  return true;
};

/**
 * 有序 / 无序列表：选中的各行都已是这种列表时去掉列表符号（连同任务框），变回正文；
 * 否则换成这种列表（任务框保留），有序列表从 1 编号，紧接在同级有序列表后面时接着它编号
 */
export function toggleList(view: EditorView, ordered: boolean): boolean {
  const { state } = view;
  if (state.readOnly) return true;
  const { lines: editable, all } = editableLines(state);
  const lines = all.length > 1 ? editable.filter((l) => l.text.trim()) : editable;
  const parsed = lines.map((line) => ({ line, p: prefix(line.text) }));
  const changes: ChangeSpec[] = [];
  const markerFrom = (line: Line, p: Prefix) => line.from + p.quote.length + p.indent.length;
  if (parsed.length && parsed.every(({ p }) => p.marker && p.ordered === ordered)) {
    for (const { line, p } of parsed) {
      const from = markerFrom(line, p);
      changes.push({ from, to: from + p.marker.length + p.task.length });
    }
  } else {
    let n = 1;
    const first = parsed[0];
    if (ordered && first && first.line.number > 1) {
      const above = prefix(state.doc.line(first.line.number - 1).text);
      const num = parseInt(above.marker, 10);
      if (above.ordered && above.quote === first.p.quote && above.indent === first.p.indent) n = num + 1;
    }
    for (const { line, p } of parsed) {
      const from = markerFrom(line, p);
      changes.push({ from, to: from + p.marker.length, insert: ordered ? `${n++}. ` : "- " });
    }
  }
  dispatchChanges(view, changes);
  return true;
}

/** 光标所在的围栏代码块 */
function fencedCodeAt(state: EditorState, pos: number): SyntaxNode | null {
  for (const n of around(state, pos)) if (n.name === "FencedCode") return n;
  return null;
}

/** 行首的引用标记、缩进、列表符号（一行里可以套着几个）：看这后面有没有 ``` */
const LINE_LEAD = /^(?:[ \t]*>[ \t]?)*[ \t]*(?:(?:[-+*]|\d{1,9}[.)])[ \t]+)*/;

/**
 * 包住 first～last 各行的引用、列表项里最里面的那个（代码块放在它里面），没有时为 null。
 * 选中的各行不都在同一个里面（如两个列表项）时往外找，都在正文顶层时整个包起来（列表、引用也成了代码）
 */
function innerContainer(state: EditorState, first: Line, last: Line): SyntaxNode | null {
  const end = last.from + last.text.trimEnd().length;
  for (let n: SyntaxNode | null = tree(state, last.to).resolveInner(first.to, -1); n; n = n.parent) {
    if ((n.name === "ListItem" || n.name === "Blockquote") && n.to >= end) return n;
  }
  return null;
}

/** 容器（引用、列表项）开头那一行上正文开始的地方：列表符号后面的空白之后，引用的 > 和后面一个空格之后 */
function containerContent(state: EditorState, node: SyntaxNode): number {
  if (node.name === "ListItem") {
    const mark = node.getChild("ListMark");
    return mark ? afterMark(state, mark) : node.from;
  }
  const after = node.from + 1;
  return /[ \t]/.test(state.sliceDoc(after, after + 1)) ? after + 1 : after;
}

/**
 * 代码块（Ctrl+Shift+K）：光标在代码块里时去掉上下的 ``` 两行、留下代码；否则用 ``` 把选中的各行包起来，
 * 空行上直接变成一个空代码块，光标放在里面。在引用、列表项里时代码块放在里面：``` 行和代码行带上引用的 >、
 * 列表的缩进，列表项的第一行变成代码时列表符号留在开头的 ``` 那一行（去掉时代码的第一行接回列表符号后面）。
 * 选中的各行里有完整的代码块时外面用更长的 ````；只选中了代码块的一部分时不做，包起来会把它拆坏
 */
export const toggleCodeBlock = (view: EditorView): boolean => {
  const { state } = view;
  if (state.readOnly) return true;
  const { doc } = state;
  const block = fencedCodeAt(state, state.selection.main.head);
  if (block) {
    const open = doc.lineAt(block.from);
    const marks = block.getChildren("CodeMark");
    const closeLine = marks.length > 1 ? doc.lineAt(marks[marks.length - 1].from) : null;
    const close = closeLine && closeLine.number > open.number ? closeLine : null;
    const { lead, cont } = fencePrefix(state, block);
    // 代码的第一行（没有代码时为 null）
    const codeEnd = close ? close.number - 1 : doc.lineAt(block.to).number;
    const firstCode = codeEnd > open.number ? doc.line(open.number + 1) : null;
    let changes: ChangeSpec[];
    if (lead !== cont) {
      // 列表符号在开头的 ``` 那一行：列表符号留下，代码的第一行接到它后面
      changes = firstCode
        ? [
            { from: block.from, to: firstCode.from + matchPrefix(firstCode.text, cont).length },
            ...(close ? [{ from: close.from - 1, to: close.to }] : []),
          ]
        : [{ from: block.from, to: close ? close.to : open.to }];
    } else {
      changes =
        close && !firstCode
          ? [{ from: open.from, to: close.to }]
          : [
              { from: open.from, to: Math.min(open.to + 1, doc.length) },
              ...(close ? [{ from: close.from - 1, to: close.to }] : []),
            ];
    }
    dispatchChanges(view, changes);
    return true;
  }
  const main = state.selection.main;
  const first = doc.lineAt(main.from);
  const last = doc.lineAt(main.to > main.from && doc.lineAt(main.to).from === main.to ? main.to - 1 : main.to);

  // 只选中了代码块的一部分时不做；完整的代码块（或像 ``` 行的代码）在里面时外面的 ``` 要比里面的长，才不会被它关掉
  let partial = false;
  tree(state, last.to).iterate({
    from: first.from,
    to: last.to,
    enter: (n) => {
      if (n.name !== "FencedCode" && n.name !== "CodeBlock") return;
      if (n.from < first.from || n.to > last.to) partial = true;
      return false;
    },
  });
  if (partial) return true;
  let longest = 0;
  for (let n = first.number; n <= last.number; n++) {
    const text = doc.line(n).text;
    const run = /^`*/.exec(text.slice(LINE_LEAD.exec(text)![0].length))![0].length;
    longest = Math.max(longest, run);
  }
  const fence = "`".repeat(Math.max(3, longest + 1));
  /** 选区跟着原来的文字走：开头的 ``` 插在它前面，结尾的插在它后面（光标在最后一行末尾时也留在代码里） */
  const keepSelection = (set: ChangeSet) => {
    const map = (pos: number) => set.mapPos(pos, pos === last.to ? -1 : 1);
    return EditorSelection.create([EditorSelection.range(map(main.anchor), map(main.head))]);
  };

  const container = innerContainer(state, first, last);
  if (!container) {
    const indent = /^[ \t]*/.exec(first.text)![0];
    if (first.number === last.number && !first.text.trim()) {
      const insert = `${indent}${fence}\n${indent}\n${indent}${fence}`;
      view.dispatch({
        changes: { from: first.from, to: first.to, insert },
        selection: EditorSelection.cursor(first.from + indent.length * 2 + fence.length + 1),
        scrollIntoView: true,
        userEvent: "input",
      });
      return true;
    }
    const set = state.changes([
      { from: first.from, insert: `${indent}${fence}\n` },
      { from: last.to, insert: `\n${indent}${fence}` },
    ]);
    view.dispatch({ changes: set, selection: keepSelection(set), scrollIntoView: true, userEvent: "input" });
    return true;
  }

  // 放在引用、列表项里：lead 是它开头那一行正文之前的原文，cont 是代码块里的行用的前缀
  const content = containerContent(state, container);
  const startLine = doc.lineAt(container.from);
  let { lead, cont } = containerPrefix(state, container, content);
  const leadLength = lead.length;
  if (container.name === "ListItem" && !/[ \t]$/.test(lead)) {
    // 只有列表符号（"-"）：``` 和符号之间要有空格
    lead += " ";
    cont += " ";
  }
  /** 这一行里容器前缀的长度；startLine 上是 lead */
  const prefixOf = (l: Line) => (l.number === startLine.number ? Math.min(leadLength, l.length) : matchPrefix(l.text, cont).length);
  if (first.number === last.number && !first.text.slice(prefixOf(first)).trim()) {
    const head = first.number === startLine.number ? lead : cont;
    const insert = `${head}${fence}\n${cont}\n${cont}${fence}`;
    view.dispatch({
      changes: { from: first.from, to: first.to, insert },
      selection: EditorSelection.cursor(first.from + head.length + fence.length + 1 + cont.length),
      scrollIntoView: true,
      userEvent: "input",
    });
    return true;
  }
  const changes: ChangeSpec[] = [];
  for (let n = first.number; n <= last.number; n++) {
    const l = doc.line(n);
    if (n === startLine.number) {
      // 列表项的第一行：列表符号挪到开头的 ``` 那一行，这一行换成同样宽的空格
      if (lead !== cont) changes.push({ from: l.from, to: l.from + leadLength, insert: `${lead}${fence}\n${cont}` });
      else changes.push({ from: l.from, insert: `${cont}${fence}\n` });
      continue;
    }
    if (n === first.number) changes.push({ from: l.from, insert: `${cont}${fence}\n` });
    // 懒续行（少了 >、缩进不够）写进代码块就不算在引用、列表项里了：补上
    const m = matchPrefix(l.text, cont);
    if (!m.complete) changes.push({ from: l.from, to: l.from + m.length, insert: cont });
  }
  changes.push({ from: last.to, insert: `\n${cont}${fence}` });
  const set = state.changes(changes);
  view.dispatch({ changes: set, selection: keepSelection(set), scrollIntoView: true, userEvent: "input" });
  return true;
};

/** Ctrl+T 插入的空表格：3 列，表头一行加一行内容 */
const EMPTY_TABLE = ["|  |  |  |", "| --- | --- | --- |", "|  |  |  |"].join("\n");

/**
 * 插入表格（同 Typora 的 Ctrl+T，不弹对话框）：EMPTY_TABLE，光标放在表头的第一格。光标所在的行是空行时表格放在这一行，
 * 否则放在这一行（光标在表格里时是这个表格、选中了几行时是最后一行）的下面；和上下的文字之间空一行，
 * 免得紧挨着的文字被当成表格的一行
 */
export const insertTable = (view: EditorView): boolean => {
  const { state } = view;
  if (state.readOnly) return true;
  const { doc } = state;
  const at = state.selection.main.to;
  let line = doc.lineAt(at);
  for (const n of around(state, at)) {
    if (n.name === "Table") {
      line = doc.lineAt(n.to);
      break;
    }
  }
  // 这一行在代码块里（或者是代码块开头的 ``` 行）时插进去就成了代码
  if (touchesCode(state, line.from, line.to)) return true;
  const filled = (n: number) => n >= 1 && n <= doc.lines && !!doc.line(n).text.trim();
  const blank = !line.text.trim();
  const before = blank ? (filled(line.number - 1) ? "\n" : "") : "\n\n";
  const after = filled(line.number + 1) ? "\n" : "";
  const from = blank ? line.from : line.to;
  view.dispatch({
    changes: { from, to: line.to, insert: before + EMPTY_TABLE + after },
    selection: EditorSelection.cursor(from + before.length + 2),
    scrollIntoView: true,
    userEvent: "input",
  });
  return true;
};

// ---- 选择与删除 ----

let segmenter: Intl.Segmenter | null = null;

/** pos 处的词：中文按词典分词（同双击选词），光标在两个词中间时取前面那个 */
function wordAt(state: EditorState, pos: number): { from: number; to: number } | null {
  const line = state.doc.lineAt(pos);
  const col = pos - line.from;
  segmenter ??= new Intl.Segmenter("zh-CN", { granularity: "word" });
  let at: Intl.SegmentData | null = null;
  let before: Intl.SegmentData | null = null;
  for (const s of segmenter.segment(line.text)) {
    if (s.index > col) break;
    const end = s.index + s.segment.length;
    if (col < end) at = s;
    else if (end === col) before = s;
  }
  const pick = at?.isWordLike ? at : before?.isWordLike ? before : (at ?? before);
  return pick ? { from: line.from + pick.index, to: line.from + pick.index + pick.segment.length } : null;
}

/** 选中光标所在的词；已经选中了文字时不变 */
export const selectWord = (view: EditorView): boolean => {
  const { state } = view;
  const ranges = state.selection.ranges.map((r) => {
    const w = r.empty ? wordAt(state, r.head) : null;
    return w ? EditorSelection.range(w.from, w.to) : r;
  });
  view.dispatch({
    selection: EditorSelection.create(ranges, state.selection.mainIndex),
    scrollIntoView: true,
    userEvent: "select",
  });
  return true;
};

/** 删除光标所在的词；选中了文字时删除选中的 */
export const deleteWord = (view: EditorView): boolean => {
  const { state } = view;
  if (state.readOnly) return true;
  const spec = state.changeByRange((r) => {
    const w = r.empty ? wordAt(state, r.head) : r;
    if (!w || w.from === w.to) return { range: r };
    return { changes: { from: w.from, to: w.to }, range: EditorSelection.cursor(w.from) };
  });
  view.dispatch(state.update(spec, { scrollIntoView: true, userEvent: "delete" }));
  return true;
};

/** 选中光标所在的行（不含换行）；已经选中整行时再往下多选一行 */
export const selectLine = (view: EditorView): boolean => {
  const { state } = view;
  const { doc } = state;
  const ranges = state.selection.ranges.map((r) => {
    const first = doc.lineAt(r.from);
    const last = doc.lineAt(r.to);
    const whole = r.from === first.from && r.to === last.to && (!r.empty || !first.length);
    const end = whole && last.number < doc.lines ? doc.line(last.number + 1) : last;
    return EditorSelection.range(first.from, end.to);
  });
  view.dispatch({
    selection: EditorSelection.create(ranges, state.selection.mainIndex),
    scrollIntoView: true,
    userEvent: "select",
  });
  return true;
};
