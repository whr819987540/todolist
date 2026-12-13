// @vitest-environment happy-dom
import { EditorView } from "@codemirror/view";
import { afterEach, describe, expect, it } from "vitest";
import { toggleLink } from "./formatting";
import { livePreview } from "./livePreview";
import { markdownSupport } from "./setup";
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
function open(doc: string) {
  const errors: unknown[] = [];
  const parent = document.body.appendChild(document.createElement("div"));
  const state = parsedState({
    doc,
    extensions: [markdownSupport(), livePreview, EditorView.exceptionSink.of((e) => errors.push(e))],
  });
  const view = new EditorView({ state, parent });
  opened.push({ view, parent });
  let focused = false;
  Object.defineProperty(view, "hasFocus", { get: () => focused });
  return {
    view,
    errors,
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
