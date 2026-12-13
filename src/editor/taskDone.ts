import { syntaxTree } from "@codemirror/language";
import type { EditorState, Text } from "@codemirror/state";
import type { SyntaxNode, Tree } from "@lezer/common";
import { afterMark } from "./listLayout";

// 连续的待办任务列表（task list）里，已完成的项（[x] / [X]）在实时渲染里要加上删除线的范围
// （导出 HTML / PDF 时 src-tauri/src/export.rs 用同样的规则，两边要一起改）：
// - 一个勾掉的任务项覆盖它自己的整个 ListItem（含缩进在里面的多段、子列表、子任务、代码块、引用等），
//   以及紧接在它后面、同一容器内没有被空行隔断的后续块（如没缩进的段落、有序 / 无序列表、代码块、表格、引用），
//   直到遇到：下一个同级或更外层的任务项、未缩进的空行、同级标题（# / === / ---）或分隔线（---），或容器结束。
// - 父任务勾掉时，下面缩进更深的子任务也一并划掉；最后一条也是勾掉的任务项时，同样划到空行、标题、分隔线或容器结束。
// - 只改变显示，不改原文件。

export interface DoneTaskRange {
  /** 正文开头（[x] 和后面的空格之后）：任务框本身不划掉 */
  from: number;
  /** 这条已完成任务覆盖到的末尾位置（最后一个非空内容行的行尾） */
  to: number;
}

/** 同一棵语法树只算一次（移动光标、滚动时直接用缓存） */
const rangeCache = new WeakMap<Tree, DoneTaskRange[]>();

/** 去掉行首最多 quoteDepth 层引用标记 > 之后，index 所在的列（制表符按 4 格算） */
function columnAfterQuotes(text: string, index: number, quoteDepth: number): number {
  let i = 0;
  for (let q = 0; q < quoteDepth; q++) {
    while (i < index && (text[i] === " " || text[i] === "\t")) i++;
    if (i < index && text[i] === ">") {
      i++;
      if (i < index && (text[i] === " " || text[i] === "\t")) i++;
    }
  }
  let col = 0;
  for (; i < index; i++) col = text[i] === "\t" ? col + 4 - (col % 4) : col + 1;
  return col;
}

/** 在 quoteDepth 层引用里，这一行是不是空行（去掉最多 quoteDepth 个 > 后全是空白） */
function isBlankInQuote(text: string, quoteDepth: number): boolean {
  let i = 0;
  for (let q = 0; q < quoteDepth; q++) {
    while (i < text.length && (text[i] === " " || text[i] === "\t")) i++;
    if (i < text.length && text[i] === ">") i++;
    else break;
  }
  while (i < text.length && (text[i] === " " || text[i] === "\t")) i++;
  return i === text.length;
}

/** 节点 [from, to] 里最后一个非空行的行号（至少是首行），去掉 Lezer 可能吞进 ListItem 末尾的空引用行 */
function lastContentLineNum(doc: Text, from: number, to: number, quoteDepth: number): number {
  const first = doc.lineAt(from).number;
  let n = doc.lineAt(to).number;
  while (n > first && isBlankInQuote(doc.line(n).text, quoteDepth)) n--;
  return n;
}

/** prevLastLine 和 nextFrom 之间是不是隔着空行 */
function hasBlankBetween(doc: Text, prevLastLine: number, nextFrom: number, quoteDepth: number): boolean {
  const nextLine = doc.lineAt(nextFrom).number;
  for (let n = prevLastLine + 1; n < nextLine; n++) {
    if (isBlankInQuote(doc.line(n).text, quoteDepth)) return true;
  }
  return false;
}

interface TaskInfo {
  checked: boolean;
  /** 正文开头（[x] 和后面的空格之后） */
  contentFrom: number;
  /** 列表符号在当前引用层级里的缩进列 */
  markCol: number;
}

/** item 是不是任务项（和 listLayout.ts 的 markerOf 用同样的判断） */
function taskInfo(state: EditorState, item: SyntaxNode, quoteDepth: number): TaskInfo | null {
  const mark = item.getChild("ListMark");
  if (!mark) return null;
  const taskNode = mark.nextSibling?.name === "Task" ? mark.nextSibling : null;
  const box = taskNode?.firstChild?.name === "TaskMarker" ? taskNode.firstChild : null;
  if (!taskNode || !box || box.from !== afterMark(state, mark)) return null;
  const line = state.doc.lineAt(mark.from);
  const checked = /x/i.test(state.sliceDoc(box.from, box.to));
  const contentFrom = box.to + (state.sliceDoc(box.to, box.to + 1) === " " ? 1 : 0);
  const markCol = columnAfterQuotes(line.text, mark.from - line.from, quoteDepth);
  return { checked, contentFrom, markCol };
}

/** 同级的标题和分隔线总是结束上一条已完成任务 */
const isSectionBreak = (name: string) =>
  name.startsWith("ATXHeading") || name.startsWith("SetextHeading") || name === "HorizontalRule";

/** 收集容器（Document / Blockquote / 外层 ListItem）里平级排列的块：列表展平成它的各条 ListItem */
function containerBlocks(container: SyntaxNode): SyntaxNode[] {
  const blocks: SyntaxNode[] = [];
  for (let c = container.firstChild; c; c = c.nextSibling) {
    if (c.name === "QuoteMark" || c.name === "ListMark") continue;
    if (c.name === "BulletList" || c.name === "OrderedList") {
      for (let li = c.firstChild; li; li = li.nextSibling) {
        if (li.name === "ListItem") blocks.push(li);
      }
    } else {
      blocks.push(c);
    }
  }
  return blocks;
}

function walkContainer(state: EditorState, container: SyntaxNode, quoteDepth: number, out: DoneTaskRange[]) {
  const { doc } = state;
  let active: { from: number; to: number; lastLine: number; markCol: number } | null = null;
  const flush = () => {
    if (active && active.to > active.from) out.push({ from: active.from, to: active.to });
    active = null;
  };
  const extend = (node: SyntaxNode) => {
    if (!active) return;
    const lastLine = lastContentLineNum(doc, node.from, node.to, quoteDepth);
    active.to = Math.max(active.to, Math.min(node.to, doc.line(lastLine).to));
    active.lastLine = Math.max(active.lastLine, lastLine);
  };

  for (const node of containerBlocks(container)) {
    if (active && hasBlankBetween(doc, active.lastLine, node.from, quoteDepth)) flush();

    if (node.name === "ListItem") {
      const info = taskInfo(state, node, quoteDepth);
      if (info) {
        if (active) {
          // 缩进更深的子任务随父任务一起划掉；同级或更外层的任务项结束上一条
          if (info.markCol > active.markCol) {
            extend(node);
            continue;
          }
          flush();
        }
        if (info.checked) {
          const lastLine = lastContentLineNum(doc, node.from, node.to, quoteDepth);
          const end = Math.min(node.to, doc.line(lastLine).to);
          active = { from: info.contentFrom, to: Math.max(info.contentFrom, end), lastLine, markCol: info.markCol };
        } else {
          walkContainer(state, node, quoteDepth, out);
        }
      } else if (active) {
        extend(node);
      } else {
        walkContainer(state, node, quoteDepth, out);
      }
      continue;
    }

    if (isSectionBreak(node.name)) {
      flush();
      continue;
    }

    if (active) {
      extend(node);
    } else if (node.name === "Blockquote") {
      walkContainer(state, node, quoteDepth + 1, out);
    }
  }
  flush();
}

/** 整篇正文里所有已完成任务覆盖的范围（按位置有序、互不重叠） */
export function doneTaskRanges(state: EditorState, tree: Tree = syntaxTree(state)): readonly DoneTaskRange[] {
  let cached = rangeCache.get(tree);
  if (!cached) {
    cached = [];
    walkContainer(state, tree.topNode, 0, cached);
    rangeCache.set(tree, cached);
  }
  return cached;
}

/** 找出和 [from, to] 有重叠的已完成任务范围（没有时 null） */
export function doneRangeOverlapping(ranges: readonly DoneTaskRange[], from: number, to: number): DoneTaskRange | null {
  let lo = 0;
  let hi = ranges.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const r = ranges[mid];
    if (r.to <= from) lo = mid + 1;
    else if (r.from >= to) hi = mid - 1;
    else return r;
  }
  return null;
}

/** 位置 pos 是不是落在某个已完成任务范围内（含起点、不含终点） */
export function inDoneRanges(ranges: readonly DoneTaskRange[], pos: number): boolean {
  return doneRangeOverlapping(ranges, pos, pos + 1) !== null;
}
