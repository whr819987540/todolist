import { describe, expect, it } from "vitest";
import { markdownSupport } from "./setup";
import { doneRangeOverlapping, doneTaskRanges, inDoneRanges } from "./taskDone";
import { parsedState } from "./testState";

// 按 docs/requirements.md「待办内容 → 实时渲染里已完成的任务项」写的用例：
// 连续的待办任务列表里，勾掉的项（[x] / [X]）及其与下一个同级 / 更外层任务项之间的所有内容加删除线；
// 遇到未缩进的空行、同级标题或分隔线、容器结束即停止；缩进在该项里的空行、多段、子任务、子列表、代码块都算在内

function rangesOf(doc: string) {
  const state = parsedState({ doc, extensions: markdownSupport() });
  const ranges = doneTaskRanges(state);
  return ranges.map((r) => state.sliceDoc(r.from, r.to));
}

describe("已完成任务覆盖的范围", () => {
  it("基本的勾掉与未勾掉：只覆盖 [x] / [X] 后面的文字，不覆盖任务框", () => {
    expect(rangesOf("- [ ] 没做\n- [x] 做完了\n- [X] 大写也算\n- [ ] 下一条")).toEqual(["做完了", "大写也算"]);
    expect(rangesOf("1. [x] 有序任务\n2. [ ] 未完成")).toEqual(["有序任务"]);
    expect(rangesOf("* [x] 星号\n+ [x] 加号")).toEqual(["星号", "加号"]);
  });

  it("换行后跟多行内容和没缩进的有序 / 无序列表：直到下一个任务项之间的全部内容都算", () => {
    const doc = [
      "- [ ] ",
      "第一条未完成的内容",
      "- [ ] ",
      "第二条未完成的内容",
      "- [x] ",
      "/path/to/log.jsonl",
      "存在的问题：",
      "1. 如果云端只有一个写线程，传输时延会增加。",
      "2. 目前的模拟也不够真实",
      "分析回复中的分析与解法是否正确、可行",
      "- [ ] ",
      "下一条未完成",
    ].join("\n");
    expect(rangesOf(doc)).toEqual([
      [
        "",
        "/path/to/log.jsonl",
        "存在的问题：",
        "1. 如果云端只有一个写线程，传输时延会增加。",
        "2. 目前的模拟也不够真实",
        "分析回复中的分析与解法是否正确、可行",
      ].join("\n"),
    ]);
  });

  it("夹在两个任务项之间的没缩进无序列表、引用、代码块（含内部空行）、表格都算", () => {
    const withBullets = "- [x] 任务\n- 子点 1\n- 子点 2\n- [ ] 下一条";
    expect(rangesOf(withBullets)).toEqual(["任务\n- 子点 1\n- 子点 2"]);

    const withQuote = "- [x] 任务\n> 引用 1\n> 引用 2\n- [ ] 下一条";
    expect(rangesOf(withQuote)).toEqual(["任务\n> 引用 1\n> 引用 2"]);

    const withCode = "- [x] 任务\n```js\nfoo();\n\nbar();\n```\n- [ ] 下一条";
    expect(rangesOf(withCode)).toEqual(["任务\n```js\nfoo();\n\nbar();\n```"]);

    const withTable = "- [x] 任务\n| a | b |\n| --- | --- |\n| 1 | 2 |\n- [ ] 下一条";
    expect(rangesOf(withTable)).toEqual(["任务\n| a | b |\n| --- | --- |\n| 1 | 2 |"]);
  });

  it("最后一条也是已完成的任务项：同样覆盖到文末、空行、标题或分隔线", () => {
    expect(rangesOf("- [ ] 一\n- [x] 二\n说明\n1. 甲\n2. 乙")).toEqual(["二\n说明\n1. 甲\n2. 乙"]);
    expect(rangesOf("- [x] \n1. 甲\n2. 乙")).toEqual(["\n1. 甲\n2. 乙"]);
  });

  it("空行即打断：未缩进的空行结束当前已完成项；空行后缩进在该项里的照常包含", () => {
    // 没缩进的空行隔断
    expect(rangesOf("- [x] 任务\n\n后面的普通段落\n- [ ] 下一组")).toEqual(["任务"]);
    expect(rangesOf("- [x] \n\n后面的普通段落\n- [ ] 下一组")).toEqual([]);
    expect(rangesOf("- [x] 任务\n1. 问题一\n\n2. 问题二\n- [ ] 下一条")).toEqual(["任务\n1. 问题一"]);
    expect(rangesOf("- [x] 任务\n```js\nfoo();\n```\n\n普通文字\n- [ ] 下一条")).toEqual(["任务\n```js\nfoo();\n```"]);

    // 空行后仍缩进在该项内：算这一项的第二段 / 代码块
    expect(rangesOf("- [x] 任务\n\n  第二段\n\n没缩进的段落\n- [ ] 下一条")).toEqual(["任务\n\n  第二段"]);
    expect(rangesOf("- [x] \n\n  缩进的第二段\n- [ ] 下一条")).toEqual(["\n\n  缩进的第二段"]);
    expect(rangesOf("- [x] 任务\n  ```\n  a\n\n  b\n  ```\n- [ ] 下一条")).toEqual(["任务\n  ```\n  a\n\n  b\n  ```"]);
    expect(rangesOf("- [x] 任务\n1. 问题一\n\n   问题一的第二段\n2. 问题二\n- [ ] 下一条")).toEqual([
      "任务\n1. 问题一\n\n   问题一的第二段\n2. 问题二",
    ]);
  });

  it("同级的标题和分隔线结束当前已完成项；缩进在项里的标题照常包含", () => {
    expect(rangesOf("- [x] 任务\n## 下一节\n- [ ] 下一条")).toEqual(["任务"]);
    expect(rangesOf("- [x] 任务\n---\n- [ ] 下一条")).toEqual(["任务"]);
    expect(rangesOf("- [x] 任务\n  ## 缩进小标题\n- [ ] 下一条")).toEqual(["任务\n  ## 缩进小标题"]);
  });

  it("父任务勾掉时，下面缩进的子任务和子内容随父任务一起划掉，直到下一个同级或更外层的任务项", () => {
    expect(rangesOf("- [x] 父任务\n  - [ ] 子任务 1\n  - [x] 子任务 2\n- [ ] 下一个父任务")).toEqual([
      "父任务\n  - [ ] 子任务 1\n  - [x] 子任务 2",
    ]);
    // 没缩进的有序列表后面出现缩进更深的子任务，仍归父任务，到同级才停
    expect(rangesOf("- [x] 父任务\n1. 说明\n  - [ ] 深一层子任务\n- [ ] 下一个父任务")).toEqual([
      "父任务\n1. 说明\n  - [ ] 深一层子任务",
    ]);
    // 缩进 2 格的顶层任务遇到顶格的更外层任务就停
    expect(rangesOf("  - [x] 缩进的任务\n- [ ] 顶格的任务")).toEqual(["缩进的任务"]);
  });

  it("未完成的父任务或普通父项下面有已完成的子任务：只在父项容器里生效，不波及下一个父项", () => {
    expect(rangesOf("- [ ] 父任务\n  - [x] 子任务 1\n  1. 说明\n  - [ ] 子任务 2\n- [ ] 下一个父任务")).toEqual([
      "子任务 1\n  1. 说明",
    ]);
    expect(rangesOf("- 普通父项\n  - [x] 子任务 1\n- 下一个父项")).toEqual(["子任务 1"]);
    expect(rangesOf("- - [x] 同行嵌套\n    续行\n- 下一项")).toEqual(["同行嵌套\n    续行"]);
  });

  it("引用里的任务列表：按引用里的空行和边界判定，离开引用即结束", () => {
    expect(rangesOf("> - [x] 甲\n> 1. 一\n> 2. 二\n> - [ ] 乙")).toEqual(["甲\n> 1. 一\n> 2. 二"]);
    expect(rangesOf("> - [x] 甲\n>\n> 没缩进\n> - [ ] 乙")).toEqual(["甲"]);
    expect(rangesOf("> - [x] 甲\n>\n>   缩进的第二段\n> - [ ] 乙")).toEqual(["甲\n>\n>   缩进的第二段"]);
    expect(rangesOf("> - [x] 引用里的任务\n1. 引用外的有序列表\n- 引用外的项")).toEqual(["引用里的任务"]);
    expect(rangesOf("> - [x] 引用里的任务\n\n引用外的正文")).toEqual(["引用里的任务"]);
  });

  it("代码块里的 - [x] 不算任务项", () => {
    expect(rangesOf("```markdown\n- [x] 示例\n1. 不是真的待办\n```")).toEqual([]);
  });

  it("位置查询工具（doneRangeOverlapping、inDoneRanges）按区间准确命中", () => {
    const doc = "- [x] 甲\n1. 乙\n- [ ] 丙";
    const state = parsedState({ doc, extensions: markdownSupport() });
    const ranges = doneTaskRanges(state);
    expect(ranges).toHaveLength(1);
    const [r] = ranges;
    expect(inDoneRanges(ranges, 0)).toBe(false); // "-"
    expect(inDoneRanges(ranges, r.from - 1)).toBe(false); // 空格
    expect(inDoneRanges(ranges, r.from)).toBe(true); // "甲"
    expect(inDoneRanges(ranges, doc.indexOf("1."))).toBe(true);
    expect(inDoneRanges(ranges, r.to)).toBe(false);
    expect(doneRangeOverlapping(ranges, doc.indexOf("1."), doc.indexOf("乙") + 1)).toEqual(r);
    expect(doneRangeOverlapping(ranges, doc.indexOf("- [ ]"), doc.length)).toBe(null);
  });
});
