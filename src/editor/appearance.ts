import { HighlightStyle, syntaxHighlighting, syntaxTree } from "@codemirror/language";
import { type Extension, Prec, type Range } from "@codemirror/state";
import { Decoration, type DecorationSet, EditorView, ViewPlugin, type ViewUpdate } from "@codemirror/view";
import type { SyntaxNode } from "@lezer/common";
import { tags as t } from "@lezer/highlight";
import { INDENT, TASK } from "./listLayout";

// 两种模式共用的外观：行内语法高亮 + 标题 / 代码块 / 引用的整行样式。
// 颜色都取 theme.tsx 注入的 CSS 变量，深浅色自动跟随

/** 同一个节点带多个标签时（如链接里的 [ ]），后定义的规则优先，所以标记符号的灰色放在最后 */
const highlight = HighlightStyle.define([
  { tag: t.heading, fontWeight: "600" },
  { tag: t.strong, fontWeight: "bold" },
  { tag: t.emphasis, fontStyle: "italic" },
  { tag: t.strikethrough, textDecoration: "line-through" },
  { tag: [t.link, t.url], color: "var(--c-primary)" },
  { tag: t.monospace, fontFamily: "var(--font-mono)" },
  { tag: t.quote, color: "var(--c-text-2)" },
  {
    tag: [t.processingInstruction, t.contentSeparator, t.labelName, t.string, t.escape, t.comment],
    color: "var(--c-text-3)",
  },
  { tag: [t.tagName, t.attributeName, t.attributeValue, t.angleBracket], color: "var(--c-text-3)" },
]);

const theme = EditorView.theme({
  "&": { height: "100%", color: "var(--c-text)", backgroundColor: "transparent" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": {
    fontFamily: "var(--font)",
    fontSize: "var(--fs-editor)",
    lineHeight: "1.8",
    overflow: "auto",
  },
  ".cm-content": {
    padding: "16px 0 24px",
    caretColor: "var(--c-text)",
    // 列表每一级缩进的宽度（同 Typora，约两个字）和任务框占的宽度（listLayout.ts）；按正文字号算，标题等放大的行也和同级对齐
    "--md-indent": `calc(var(--fs-editor) * ${INDENT})`,
    "--md-task": `calc(var(--fs-editor) * ${TASK})`,
    // 引用的竖线和它右边的空当（约一个字，同 Typora；显示原文时 > 放在这里，要放得下 Segoe UI 的 "> "）
    "--md-quote-bar": "3px",
    "--md-quote-gap": "var(--fs-editor)",
  },
  ".cm-line": { padding: "0" },
  // 列表的行（listLayout.ts 按行设这几个变量）：折行后和正文对齐（悬挂缩进）。引用的竖线在引用里面的那几级缩进左边
  ".cm-md-li": {
    marginLeft: "var(--md-li-margin, 0px)",
    paddingLeft: "var(--md-li-pad, 0px)",
    textIndent: "calc(-1 * var(--md-li-hang, 0px))",
  },
  ".cm-placeholder": { color: "var(--c-text-4)" },

  ".cm-md-h": { fontWeight: "600", lineHeight: "1.5" },
  ".cm-md-h1": { fontSize: "1.6em", paddingTop: "0.4em" },
  ".cm-md-h2": { fontSize: "1.4em", paddingTop: "0.35em" },
  ".cm-md-h3": { fontSize: "1.25em", paddingTop: "0.3em" },
  ".cm-md-h4": { fontSize: "1.1em", paddingTop: "0.25em" },
  ".cm-md-quote": {
    borderLeft: "var(--md-quote-bar) solid var(--c-border-strong)",
    // 套着的引用（>> 或 > >）空当按层数加宽，显示出几个 > 都放得下
    paddingLeft: "calc(var(--md-quote-gap) * var(--md-quote-levels, 1) + var(--md-li-pad, 0px))",
    color: "var(--c-text-2)",
  },
  // 内容从引用开始的列表项（"- > 引用"）第一行：引用竖线不画在行首，画在列表符号那一格后面（--md-li-qbar），
  // 和下面几行的竖线接上
  ".cm-md-li-qfirst": {
    borderLeft: "none",
    backgroundImage: "linear-gradient(var(--c-border-strong), var(--c-border-strong))",
    backgroundSize: "var(--md-quote-bar) 100%",
    backgroundRepeat: "no-repeat",
    backgroundPosition: "var(--md-li-qbar, 0px) 0",
  },
  ".cm-md-codeblock": {
    fontFamily: "var(--font-mono)",
    fontSize: "0.92em",
    backgroundColor: "var(--c-hover)",
    padding: "0 12px 0 calc(12px + var(--md-li-pad, 0px))",
  },
  ".cm-md-codeblock-begin": { borderTopLeftRadius: "6px", borderTopRightRadius: "6px" },
  ".cm-md-codeblock-end": { borderBottomLeftRadius: "6px", borderBottomRightRadius: "6px" },
  ".cm-md-code": {
    fontFamily: "var(--font-mono)",
    fontSize: "0.92em",
    backgroundColor: "var(--c-hover)",
    borderRadius: "4px",
    padding: "1px 4px",
  },
  // ==高亮==（highlightMark.ts）：底色只铺在两头的 == 之间，颜色和正文里查找结果的底色（find.ts）分得开；
  // 表格里渲染成 <mark>（tables.ts），文字颜色不用浏览器默认的黑色
  ".cm-md-mark": { backgroundColor: "var(--c-mark)", color: "inherit", borderRadius: "2px" },
  // 落在高亮里的查找结果：都是黄色，加深一点才分得出来（选中的那个照样是橙色，find.ts）
  ".cm-md-mark .cm-searchMatch:not(.cm-searchMatch-selected)": { backgroundColor: "var(--c-mark-match)" },

  // 以下只在实时渲染模式出现（livePreview.ts）
  ".cm-md-link": { textDecoration: "underline", textUnderlineOffset: "3px" },
  ".cm-md-u": { textDecoration: "underline", textUnderlineOffset: "3px" },
  // 行首的列表符号、序号、任务框都在正文左边的那一格里（宽度由 livePreview.ts 按 listLayout.ts 设），靠右放（同 Typora），
  // 显示原文时也一样，正文不左右跳。格子里不用行上的悬挂缩进；字号总是正文字号（列表项是标题时也不跟着放大）
  ".cm-md-li-bullet": {
    display: "inline-block",
    textAlign: "right",
    textIndent: "0",
    fontSize: "var(--fs-editor)",
  },
  // 符号后面到正文的空当是字间距（不是内边距），整段划掉时删除线从符号一直画到正文
  ".cm-md-li-glyph": { letterSpacing: "calc(var(--fs-editor) * 0.45)", color: "var(--c-text-2)" },
  ".cm-md-li-num": {
    display: "inline-block",
    textAlign: "right",
    textIndent: "0",
    whiteSpace: "pre",
    fontSize: "var(--fs-editor)",
  },
  ".cm-md-li-numtext": { color: "var(--c-text-3)" },
  ".cm-md-li-mark": {
    display: "inline-block",
    textAlign: "right",
    textIndent: "0",
    whiteSpace: "pre",
    fontSize: "var(--fs-editor)",
  },
  // 原文里有任务框的（"- [X] "、有序任务的 "[X] "）比一格略宽，字距收紧一点放进去
  ".cm-md-li-mark-task": { letterSpacing: "-0.05em" },
  // 整段划掉的项：列表符号、序号连同后面的空当也划掉（删除线用这一行文字的颜色）
  ".cm-md-li-struck": { textDecoration: "line-through" },
  // 落在已完成任务范围内的列表符号 / 序号：删除线和颜色同已完成任务的正文
  ".cm-md-li-done": { color: "var(--c-text-3)", textDecoration: "line-through" },
  ".cm-md-li-done .cm-md-li-glyph": { color: "var(--c-text-3)" },
  ".cm-md-li-taskmark": {
    display: "inline-block",
    minWidth: "var(--md-task)",
    textIndent: "0",
    whiteSpace: "pre",
    fontSize: "var(--fs-editor)",
    letterSpacing: "-0.05em",
  },
  // 显示原文的 >（宽度、挪到哪里由 livePreview.ts 按这一行设）
  ".cm-md-quote-mark": {
    display: "inline-block",
    textAlign: "right",
    textIndent: "0",
    whiteSpace: "pre",
    fontSize: "var(--fs-editor)",
  },
  // "- > 引用" 第一行的 >：占引用竖线和空当那么宽，显示出来时靠右（紧挨着文字）
  ".cm-md-li-qgap": {
    display: "inline-block",
    minWidth: "calc(var(--md-quote-bar) + var(--md-quote-gap))",
    textAlign: "right",
    textIndent: "0",
    whiteSpace: "pre",
    fontSize: "var(--fs-editor)",
  },
  // 同一行里第二个列表符号（如 "- - 甲"）
  ".cm-md-bullet": { display: "inline-block", width: "1.5em", textIndent: "0", color: "var(--c-text-2)" },
  // 任务框连同右边的空当（内边距，见 livePreview.ts 的 TaskWidget）一共 --md-task 宽；无序列表的任务框占列表符号那一格，左边补上
  ".cm-md-task": {
    display: "inline-block",
    paddingRight: "calc(var(--fs-editor) * 0.6)",
    textIndent: "0",
  },
  ".cm-md-task-box": {
    width: "calc(var(--fs-editor) * 0.9)",
    height: "calc(var(--fs-editor) * 0.9)",
    margin: "0",
    verticalAlign: "calc(var(--fs-editor) * -0.12)",
    cursor: "pointer",
    accentColor: "var(--c-primary)",
  },
  ".cm-md-task-slot": { marginLeft: "calc(var(--md-indent) - var(--md-task))" },
  ".cm-md-task-done": { color: "var(--c-text-3)", textDecoration: "line-through" },
  ".cm-md-task-done.cm-md-link, .cm-md-task-done.cm-md-u": { textDecoration: "underline line-through" },
  ".cm-md-hr": {
    display: "inline-block",
    width: "100%",
    verticalAlign: "middle",
    borderTop: "1px solid var(--c-border-strong)",
  },
  // 图片（images.ts 的 ImageWidget）：宽度不超过编辑区，按比例缩小
  ".cm-md-image": { display: "inline-block", maxWidth: "100%", verticalAlign: "bottom", cursor: "text" },
  ".cm-md-image img": {
    display: "block",
    maxWidth: "100%",
    height: "auto",
    margin: "4px 0",
    borderRadius: "4px",
  },
  // 还在找图片（第一次显示）：先占一小块，不让这一行忽高忽低太多
  ".cm-md-image-loading": {
    width: "6em",
    height: "3em",
    borderRadius: "4px",
    backgroundColor: "var(--c-hover)",
  },
  ".cm-md-image-error": {
    display: "inline-block",
    maxWidth: "100%",
    padding: "0 10px",
    border: "1px dashed var(--c-border-strong)",
    borderRadius: "4px",
    color: "var(--c-text-3)",
    backgroundColor: "var(--c-fill)",
    fontSize: "0.9em",
    lineHeight: "1.9",
    cursor: "text",
  },
  ".cm-md-image-done img": { opacity: "0.55" },
  ".cm-md-image-error.cm-md-image-done": { textDecoration: "line-through" },
  // 从资源管理器拖进图片时，放下的位置
  ".cm-drop-caret": { borderLeft: "2px solid var(--c-primary)", marginLeft: "-1px" },
  // 表格（tables.ts）：很宽时在编辑区里横着滚动，不撑破编辑区
  // contain: inline-size：宽度只跟着编辑区，不随表格变宽——编辑区的内容是 flex 子元素，最小宽度取内容里最宽的，
  // 不这样的话很宽的表格会把整个编辑区撑宽，外层的横向滚动不起作用
  ".cm-md-table-wrap": { overflowX: "auto", maxWidth: "100%", padding: "6px 0 8px", contain: "inline-size" },
  ".cm-md-table": { borderCollapse: "collapse", lineHeight: "1.6" },
  ".cm-md-table th, .cm-md-table td": {
    border: "1px solid var(--c-border-strong)",
    padding: "4px 12px",
    minWidth: "3em",
    verticalAlign: "top",
    cursor: "text",
    // 编辑器折行（lineWrapping）的 overflow-wrap: anywhere 会继承进格子，把长串在哪都折断、表格被挤进编辑区，
    // 列窄得没法看；格子里按正常的规则断行，放不下时表格变宽、在外层横着滚动
    whiteSpace: "normal",
    wordBreak: "normal",
    overflowWrap: "normal",
  },
  ".cm-md-table th": { fontWeight: "600", backgroundColor: "var(--c-hover)" },
  ".cm-md-table tbody tr:nth-child(even)": { backgroundColor: "var(--c-fill)" },
  ".cm-md-table a": { color: "var(--c-primary)" },
  // 落在已完成任务范围内的表格：文字变灰、加删除线，图片变淡
  ".cm-md-table-done": { color: "var(--c-text-3)" },
  ".cm-md-table-done th, .cm-md-table-done td": { textDecoration: "line-through" },
  ".cm-md-table-done img": { opacity: "0.55" },
});

const lineDecos = new Map<string, Decoration>();
const lineDeco = (cls: string) => {
  let d = lineDecos.get(cls);
  if (!d) lineDecos.set(cls, (d = Decoration.line({ class: cls })));
  return d;
};
const inlineCode = Decoration.mark({ class: "cm-md-code" });
const highlightMark = Decoration.mark({ class: "cm-md-mark" });

/** 两头的标记（`、== 等）之间的范围 */
function between(node: SyntaxNode): [number, number] | null {
  const open = node.firstChild;
  const close = node.lastChild;
  return open && close && close !== open && close.from > open.to ? [open.to, close.from] : null;
}

interface Blocks {
  decorations: DecorationSet;
  /**
   * ==高亮== 的底色：优先级最低（Prec.lowest，查找结果是 Prec.low），在别的行内装饰外面。CodeMirror 里优先级高的
   * 装饰在里层，这层不透明的底色放在最外面，查找结果、行内代码的底色才画在它上面，看得出来
   */
  marks: DecorationSet;
}

function buildBlocks(view: EditorView): Blocks {
  const { state } = view;
  const doc = state.doc;
  const out: Range<Decoration>[] = [];
  const marks: Range<Decoration>[] = [];
  for (const { from, to } of view.visibleRanges) {
    // 给 [start, end] 覆盖的行加样式，只处理可见部分；first / last 标出块的首尾行
    const eachLine = (start: number, end: number, cls: (first: boolean, last: boolean) => string) => {
      const first = doc.lineAt(start).number;
      const last = doc.lineAt(end).number;
      const lo = Math.max(first, doc.lineAt(from).number);
      const hi = Math.min(last, doc.lineAt(to).number);
      for (let n = lo; n <= hi; n++) out.push(lineDeco(cls(n === first, n === last)).range(doc.line(n).from));
    };
    syntaxTree(state).iterate({
      from,
      to,
      enter: (node) => {
        const heading = /^(ATX|Setext)Heading(\d)$/.exec(node.name);
        if (heading) {
          // Setext 标题（下一行是 === / ---）的下划线那行不放大
          const mark = heading[1] === "Setext" ? node.node.getChild("HeaderMark") : null;
          const end = mark ? Math.max(node.from, mark.from - 1) : node.to;
          eachLine(node.from, end, () => `cm-md-h cm-md-h${heading[2]}`);
          return;
        }
        switch (node.name) {
          case "FencedCode":
          case "CodeBlock":
            eachLine(node.from, node.to, (first, last) =>
              ["cm-md-codeblock", first && "cm-md-codeblock-begin", last && "cm-md-codeblock-end"]
                .filter(Boolean)
                .join(" "),
            );
            return false;
          case "Blockquote":
            eachLine(node.from, node.to, () => "cm-md-quote");
            return;
          case "InlineCode": {
            // 背景只铺在反引号之间
            const inner = between(node.node);
            if (inner) out.push(inlineCode.range(...inner));
            return false;
          }
          case "Highlight": {
            // 里面还可能有加粗、行内代码等，接着往里看
            const inner = between(node.node);
            if (inner) marks.push(highlightMark.range(...inner));
            return;
          }
        }
      },
    });
  }
  return { decorations: Decoration.set(out, true), marks: Decoration.set(marks, true) };
}

const blockStyles = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    marks: DecorationSet;
    constructor(view: EditorView) {
      ({ decorations: this.decorations, marks: this.marks } = buildBlocks(view));
    }
    update(u: ViewUpdate) {
      if (u.docChanged || u.viewportChanged || syntaxTree(u.startState) !== syntaxTree(u.state)) {
        ({ decorations: this.decorations, marks: this.marks } = buildBlocks(u.view));
      }
    }
  },
  {
    decorations: (v) => v.decorations,
    provide: (plugin) => Prec.lowest(EditorView.decorations.of((view) => view.plugin(plugin)?.marks ?? Decoration.none)),
  },
);

export const appearance: Extension = [theme, syntaxHighlighting(highlight), blockStyles];
