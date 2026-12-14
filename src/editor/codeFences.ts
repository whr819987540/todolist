import { ensureSyntaxTree, syntaxTree } from "@codemirror/language";
import { EditorSelection, type EditorState, type Line, type TransactionSpec } from "@codemirror/state";
import { type Command, type EditorView, keymap } from "@codemirror/view";
import type { SyntaxNode } from "@lezer/common";

// 围栏代码块（``` 或 ~~~）里回车只会换行，没有结尾的 ``` 时后面整篇都算代码。
// 这里提供跳出代码块的办法（同 Typora）：
// - 输入 ```语言 后回车，自动补上结尾的 ```
// - 代码块里按 Ctrl+Enter，或在文末代码块的最后一行按 ↓，跳到代码块下面新的一行；缺结尾的 ``` 时顺便补上
// 引用、列表项里的代码块同样：补上的 ``` 和新的一行带上引用的 >、列表的缩进，仍在引用、列表项里

/** 开头的 ``` 或 ~~~ */
const FENCE = /^(`{3,}|~{3,})/;

function tree(state: EditorState) {
  // 代码块有没有结尾要看到它后面的内容，文档不长，直接解析完
  return ensureSyntaxTree(state, state.doc.length, 100) ?? syntaxTree(state);
}

/** pos 所在的围栏代码块（含开头、结尾的 ``` 行） */
function fencedCodeAt(state: EditorState, pos: number): SyntaxNode | null {
  for (const side of [-1, 1] as const) {
    for (let n: SyntaxNode | null = tree(state).resolveInner(pos, side); n; n = n.parent) {
      if (n.name === "FencedCode") return n;
    }
  }
  return null;
}

/**
 * node（代码块、引用、列表项）开头那一行上 end 前面的原文（lead：引用的 >、列表符号、缩进），和 node 里别的行用的前缀
 * （cont：这一行上 node 自己和外层列表项的列表符号换成同样宽的空格，引用的 > 照抄），这样别的行才仍在引用、列表项里
 */
export function containerPrefix(state: EditorState, node: SyntaxNode, end: number): { lead: string; cont: string } {
  const line = state.doc.lineAt(node.from);
  const lead = state.doc.sliceString(line.from, end);
  let cont = lead;
  for (let p: SyntaxNode | null = node; p; p = p.parent) {
    const mark = p.name === "ListItem" ? p.getChild("ListMark") : null;
    if (mark && mark.from >= line.from && mark.to <= end) {
      cont = cont.slice(0, mark.from - line.from) + " ".repeat(mark.to - mark.from) + cont.slice(mark.to - line.from);
    }
  }
  return { lead, cont };
}

/** 代码块开头那一行 ``` 前面的原文（lead），和代码块里的行、结尾的 ```、代码块下面新的一行用的前缀（cont） */
export const fencePrefix = (state: EditorState, block: SyntaxNode) => containerPrefix(state, block, block.from);

/** CommonMark 的列：制表符跳到下一个 4 的倍数 */
function columnAt(text: string, index: number): number {
  let col = 0;
  for (let i = 0; i < index; i++) col = text[i] === "\t" ? col + 4 - (col % 4) : col + 1;
  return col;
}

const isSpace = (ch: string | undefined) => ch === " " || ch === "\t";

/**
 * text 开头和续行前缀 cont（containerPrefix 的，只有引用的 > 和空白）对上的那一段有多长：> 一个个对上（前面的空白不论
 * 多少，后面可以有一个空格），最后的空白（列表的缩进）按列数对上。complete 为 false 时没对上：懒续行（少了 >、缩进
 * 不够，这一行在 Markdown 里仍算在里面，但写进代码块就不算了），length 是对上的那一段；空行算对上
 */
export function matchPrefix(text: string, cont: string): { length: number; complete: boolean } {
  const parts = cont.split(">");
  let i = 0;
  for (let k = 0; k < parts.length - 1; k++) {
    let j = i;
    while (isSpace(text[j])) j++;
    if (text[j] !== ">") return { length: j, complete: j === text.length };
    i = j + 1;
  }
  let rest = parts[parts.length - 1];
  // > 后面的那一个空格可有可无
  if (parts.length > 1 && isSpace(rest[0])) {
    if (isSpace(text[i])) i++;
    rest = rest.slice(1);
  }
  const need = columnAt(cont, cont.length) - columnAt(cont, cont.length - rest.length);
  const start = columnAt(text, i);
  let j = i;
  while (isSpace(text[j]) && columnAt(text, j) - start < need) j++;
  return { length: j, complete: columnAt(text, j) - start >= need || j === text.length };
}

/** 代码块开头的 ``` 或 ~~~ */
function fenceOf(state: EditorState, block: SyntaxNode): string {
  return FENCE.exec(state.doc.sliceString(block.from, state.doc.lineAt(block.from).to))?.[1] ?? "```";
}

function isClosed(state: EditorState, block: SyntaxNode): boolean {
  const marks = block.getChildren("CodeMark");
  return marks.length > 1 && state.doc.lineAt(marks[marks.length - 1].from).number > state.doc.lineAt(block.from).number;
}

/** 光标移到代码块下面新的一行（在引用、列表项里时仍在里面），缺结尾的 ``` 时补上 */
function exitSpec(state: EditorState, block: SyntaxNode): TransactionSpec {
  const doc = state.doc;
  const openLine = doc.lineAt(block.from);
  const { cont } = fencePrefix(state, block);
  const fence = fenceOf(state, block);
  // 代码块所在的引用、列表项里的空行（除了引用的 > 只有空白）
  const blank = (l: Line) => l.text.trim() === cont.trim();
  const last = doc.lineAt(block.to);
  let from = last.to;
  let insert = `\n${cont}`;
  if (!isClosed(state, block)) {
    // 最后一行是空行就把 ``` 写在那行，免得代码块末尾多一行空白
    if (last.number > openLine.number && blank(last)) from = last.from;
    insert = from === last.from ? `${cont}${fence}\n${cont}` : `\n${cont}${fence}\n${cont}`;
  } else if (last.number < doc.lines && blank(doc.line(last.number + 1))) {
    // 下面已经有空行：直接移过去；空行缺了引用的 >、列表的缩进时补上
    const next = doc.line(last.number + 1);
    if (next.text.startsWith(cont)) {
      return { selection: EditorSelection.cursor(next.from + cont.length), scrollIntoView: true };
    }
    return {
      changes: { from: next.from, to: next.to, insert: cont },
      selection: EditorSelection.cursor(next.from + cont.length),
      scrollIntoView: true,
      userEvent: "input",
    };
  }
  return {
    changes: { from, to: from === last.from ? last.to : from, insert },
    selection: EditorSelection.cursor(from + insert.length),
    scrollIntoView: true,
    userEvent: "input",
  };
}

/** Ctrl+Enter：光标在代码块里时跳出 */
export const exitCodeBlock: Command = (view) => {
  const { state } = view;
  if (state.readOnly || state.selection.ranges.length > 1) return false;
  const block = fencedCodeAt(state, state.selection.main.head);
  if (!block) return false;
  view.dispatch(exitSpec(state, block));
  return true;
};

/** 光标在文档最后一个视觉行上 */
function onLastRow(view: EditorView, pos: number): boolean {
  const here = view.coordsAtPos(pos);
  const end = view.coordsAtPos(view.state.doc.length);
  return !!here && !!end && Math.abs(here.bottom - end.bottom) < 2;
}

/** ↓：文末代码块的最后一行再往下，就跳出代码块 */
export const downOutOfCodeBlock: Command = (view) => {
  const { state } = view;
  const sel = state.selection.main;
  if (state.readOnly || state.selection.ranges.length > 1 || !sel.empty) return false;
  if (state.doc.lineAt(sel.head).number !== state.doc.lines || !onLastRow(view, sel.head)) return false;
  const block = fencedCodeAt(state, sel.head);
  if (!block) return false;
  view.dispatch(exitSpec(state, block));
  return true;
};

/** 回车：刚输入的 ```语言 没有结尾时，补上结尾并把光标放在中间（引用、列表项里的带上引用的 >、列表的缩进） */
export const closeFenceOnEnter: Command = (view) => {
  const { state } = view;
  const sel = state.selection.main;
  if (state.readOnly || state.selection.ranges.length > 1 || !sel.empty) return false;
  const line = state.doc.lineAt(sel.head);
  if (sel.head !== line.to) return false;
  // 按语法树认：反引号代码块的语言说明里有反引号的不算代码块（是行内代码）
  const block = fencedCodeAt(state, sel.head);
  if (!block || state.doc.lineAt(block.from).number !== line.number || isClosed(state, block)) return false;
  const { cont } = fencePrefix(state, block);
  view.dispatch({
    changes: { from: sel.head, insert: `\n${cont}\n${cont}${fenceOf(state, block)}` },
    selection: EditorSelection.cursor(sel.head + 1 + cont.length),
    scrollIntoView: true,
    userEvent: "input",
  });
  return true;
};

export const codeFenceKeymap = keymap.of([
  { key: "Enter", run: closeFenceOnEnter },
  { key: "Mod-Enter", run: exitCodeBlock },
  { key: "ArrowDown", run: downOutOfCodeBlock },
]);
