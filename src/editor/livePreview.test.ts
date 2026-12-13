// @vitest-environment happy-dom
import type { Extension } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { afterEach, describe, expect, it } from "vitest";
import { appearance } from "./appearance";
import { toggleLink } from "./formatting";
import { livePreview } from "./livePreview";
import { markdownSupport } from "./setup";
import { tablePreview } from "./tables";
import { parsedState } from "./testState";

// 按 docs/requirements.md「待办内容」里实时渲染的描述写的用例：真的建一个 EditorView（happy-dom），
// 看各种合法的 Markdown 在实时渲染里显示成什么、光标移来移去时编辑器会不会出错

const opened: { view: EditorView; parent: HTMLElement }[] = [];

afterEach(() => {
  for (const { view, parent } of opened.splice(0)) {
    view.destroy();
    parent.remove();
  }
});

/**
 * 开一个实时渲染的编辑器。errors 收集 CodeMirror 捕获下来的异常（插件出错时它记下、把插件停掉，不往外抛）；
 * 建编辑器、dispatch 时直接抛出来的异常照常让测试失败。happy-dom 里没有真的焦点，用 focus / blur 模拟
 */
function open(doc: string, extensions: Extension = []) {
  const errors: unknown[] = [];
  const parent = document.body.appendChild(document.createElement("div"));
  const state = parsedState({
    doc,
    extensions: [markdownSupport(), livePreview, extensions, EditorView.exceptionSink.of((e) => errors.push(e))],
  });
  const view = new EditorView({ state, parent });
  opened.push({ view, parent });
  let focused = false;
  Object.defineProperty(view, "hasFocus", { get: () => focused });
  return {
    view,
    errors,
    /** 用完关掉（不关的在每个用例结束后关） */
    close() {
      opened.splice(opened.findIndex((o) => o.view === view), 1);
      view.destroy();
      parent.remove();
    },
    /** 编辑器得到焦点，光标放在 pos（选区 anchor..head） */
    cursor(anchor: number, head = anchor) {
      focused = true;
      view.dispatch({ selection: { anchor, head } });
    },
    /** 编辑器失去焦点（全部渲染） */
    blur() {
      focused = false;
      view.dispatch({});
    },
    /** 每一行看上去的文字（藏起来的标记不算） */
    lines: () => Array.from(view.contentDOM.querySelectorAll(".cm-line"), (l) => l.textContent ?? ""),
  };
}

describe("链接文字是空的", () => {
  it("[](地址)、[][引用] 显示原文，别的元素照常渲染", () => {
    const doc = ["# 标题", "", "a [](http://a.com) b", "", "c [][r] d", "", "**粗** 和 [文字](http://b.com)", "", "[r]: http://r.com"].join(
      "\n",
    );
    const e = open(doc);
    expect(e.errors).toEqual([]);
    expect(e.lines()).toEqual(["标题", "", "a [](http://a.com) b", "", "c [][r] d", "", "粗 和 文字", "", "[r]: http://r.com"]);
  });

  it("Ctrl+K 插入 []() 后光标离开：实时渲染照常，不停掉", () => {
    const e = open("前面 \n\n**粗**");
    e.cursor(3);
    toggleLink(e.view);
    expect(e.view.state.doc.toString()).toBe("前面 []()\n\n**粗**");
    e.cursor(e.view.state.doc.length);
    e.blur();
    expect(e.errors).toEqual([]);
    expect(e.lines()).toEqual(["前面 []()", "", "粗"]);
    // 后面再改也照常渲染
    e.view.dispatch({ changes: { from: e.view.state.doc.length, insert: " *斜*" } });
    expect(e.lines()).toEqual(["前面 []()", "", "粗 斜"]);
    expect(e.errors).toEqual([]);
  });
});

describe("写成几行的链接、图片（合法的 Markdown）", () => {
  const images = (e: ReturnType<typeof open>) => e.view.contentDOM.querySelectorAll(".cm-md-image, .cm-md-image-error").length;

  it("图片的说明里有换行时显示原文，不显示成图片；别的图片照常显示", () => {
    const e = open("前面\n\n![说明\n第二行](a.png)\n\n![一行](b.png)\n\n**粗**");
    expect(e.errors).toEqual([]);
    expect(e.lines().slice(0, 4)).toEqual(["前面", "", "![说明", "第二行](a.png)"]);
    expect(e.lines()[7]).toBe("粗");
    expect(images(e)).toBe(1);
  });

  it("链接的地址、标题、引用写到下一行时这个链接显示原文", () => {
    const doc = ['[文字](http://x\n"标题") 甲', "", "[文字](\nhttp://x) 乙", "", "[a][b\nc] 丙", "", "[b c]: http://bc.com", "", "*斜*"].join("\n");
    const e = open(doc);
    expect(e.errors).toEqual([]);
    expect(e.lines()).toEqual([
      "[文字](http://x",
      '"标题") 甲',
      "",
      "[文字](",
      "http://x) 乙",
      "",
      "[a][b",
      "c] 丙",
      "",
      "[b c]: http://bc.com",
      "",
      "斜",
    ]);
  });

  it("链接文字写成几行、地址在同一行的照常只显示文字", () => {
    const e = open("[文\n字](http://x) 后面");
    expect(e.errors).toEqual([]);
    expect(e.lines()).toEqual(["文", "字 后面"]);
    expect(e.view.contentDOM.querySelectorAll(".cm-md-link").length).toBeGreaterThan(0);
  });

  it("光标进出这几行、在别处打字时编辑器不出错", () => {
    const doc = "![说明\n第二行](a.png)\n\n[文字](http://x\n\"标题\")\n\n末尾";
    const e = open(doc);
    for (let pos = 0; pos <= doc.length; pos++) e.cursor(pos);
    e.cursor(0, doc.length);
    e.blur();
    e.cursor(doc.length);
    e.view.dispatch({ changes: { from: doc.length, insert: "\n![新\n图](c.png)" } });
    e.cursor(0);
    e.blur();
    expect(e.errors).toEqual([]);
    expect(e.lines().slice(-2)).toEqual(["![新", "图](c.png)"]);
  });
});

describe("随机拼出的正文（模糊测试）", () => {
  // 伪随机数（mulberry32）：固定的种子，每次跑的都一样，失败了能重现。0 到 n - 1
  let seed = 20261213;
  const rnd = (n: number) => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return Math.floor((((t ^ (t >>> 14)) >>> 0) / 4294967296) * n);
  };
  const pick = <T,>(xs: readonly T[]) => xs[rnd(xs.length)];

  const TEXT = ["", "", "甲", "a b", " ", "**粗**", "`码`", "\\*"];
  const ADDR = ["http://x.com", "a.png", "<a b.png>", "", ".assets/1/图.png"];
  const TITLE = ["", ' "标题"', " '标题'", " (标题)"];
  /** 行内的写法：由几段拼成，其中随便哪两段之间可能插进换行 */
  const INLINE: (() => string[])[] = [
    () => ["[", pick(TEXT), "](", pick(ADDR), pick(TITLE), ")"],
    () => ["![", pick(TEXT), "](", pick(ADDR), pick(TITLE), ")"],
    () => ["[", pick(TEXT), "][", pick(["r", "b c", ""]), "]"],
    () => ["![", pick(TEXT), "][r]"],
    () => ["[", pick(TEXT), "]"],
    () => ["[![", pick(TEXT), "](a.png)](", pick(ADDR), ")"],
    () => [pick(["**", "*", "_", "~~", "==", "`"]), pick(TEXT), pick(["**", "*", "_", "~~", "==", "`"])],
    () => ["<u>", pick(TEXT), "</u>"],
    () => ["<span", ' class="a"', ">", pick(TEXT), "</span>"],
    () => ["<http://x.com>"],
    () => ["http://x.com"],
    () => [pick(TEXT)],
    () => ["\\"],
  ];
  const LINE_START = ["", "", "", "- ", "1. ", "- [ ] ", "- [x] ", "> ", "> - ", "# ", "  ", "    ", "- - ", "---", "```", "| a | b |\n| - | - |\n| "];

  function randomDoc() {
    let doc = "";
    const blocks = 1 + rnd(4);
    for (let b = 0; b < blocks; b++) {
      doc += pick(LINE_START);
      const n = 1 + rnd(4);
      for (let i = 0; i < n; i++) {
        const parts = pick(INLINE)();
        // 一半的写法在中间断行（可能断在标记里、地址里、标题前面）
        if (parts.length > 1 && rnd(2)) {
          const at = 1 + rnd(parts.length - 1);
          parts.splice(at, 0, pick(["\n", "\n  ", "\n> "]));
        }
        doc += parts.join("");
      }
      doc += pick(["\n", "\n\n", " "]);
    }
    if (rnd(3) === 0) doc += "\n[r]: http://r.com\n[b c]: http://bc.com\n";
    return doc;
  }

  it("建编辑器、移动光标、选中、打字、失去焦点都不出错", () => {
    /** 出错的正文和异常（直接抛出来的、CodeMirror 捕获下来的都算） */
    const failures: string[] = [];
    for (let i = 0; i < 400; i++) {
      const doc = randomDoc();
      try {
        // 连同实时渲染时一起用的表格、外观（setup.ts）
        const e = open(doc, [tablePreview, appearance]);
        for (let k = 0; k < 5; k++) {
          const a = rnd(doc.length + 1);
          e.cursor(a, rnd(3) ? a : rnd(doc.length + 1));
        }
        const at = rnd(e.view.state.doc.length + 1);
        e.view.dispatch({ changes: { from: at, insert: pick(["\n", "a", "]", ")", "[", "\n\n"]) } });
        e.cursor(rnd(e.view.state.doc.length + 1));
        e.blur();
        for (const err of e.errors) failures.push(`${JSON.stringify(doc)}：${err}`);
        e.close();
      } catch (err) {
        failures.push(`${JSON.stringify(doc)}：${err}`);
      }
    }
    expect(failures).toEqual([]);
  });
});
