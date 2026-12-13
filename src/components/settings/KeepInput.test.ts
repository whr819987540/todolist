// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import KeepInput from "./KeepInput";

// docs/requirements.md「数据备份 → 自动备份 → 保留最近 N 份」：设置里改份数时打字的过程中不存（存了就马上检查一次，
// 到了该备份的时候按它删旧备份：把 10 改成 20 时先打出的「2」会删得只剩 2 份）；按回车、点上下箭头、离开输入框时才存，
// 没离开输入框就关掉设置也存上；超出 1–100 的取边界值，清空了的不存、换回原来的

let root: Root;
let host: HTMLElement;
/** 存下的份数（onCommit 收到的），存好前一直等着（pending 里），模拟去 Rust 端存一趟 */
let commits: number[];
let pending: (() => void)[];
let saved: number;

function view() {
  return createElement(KeepInput, {
    value: saved,
    onCommit: (keep: number) => {
      commits.push(keep);
      return new Promise<void>((resolve) =>
        pending.push(() => {
          saved = keep;
          resolve();
        }),
      );
    },
  });
}

beforeEach(async () => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  commits = [];
  pending = [];
  saved = 10;
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => root.render(view()));
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

const input = () => host.querySelector("input")!;
/** 框里换成 text（选中原来的数后打字，同真的输入：React 管着的输入框要经原生的 setter 改值再发 input） */
const typeIn = (text: string) =>
  act(async () => {
    input().focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input(), text);
    input().dispatchEvent(new Event("input", { bubbles: true }));
  });
const press = (key: string) =>
  act(async () => {
    input().dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    input().dispatchEvent(new KeyboardEvent("keyup", { key, bubbles: true }));
  });
const blur = () => act(async () => input().blur());
/** 存好了：Rust 端返回、设置里换成新的数后重新渲染 */
const finishSave = () =>
  act(async () => {
    pending.shift()?.();
    root.render(view());
  });

describe("保留最近 N 份：只在按回车、离开输入框、点上下箭头时存", () => {
  it("把 10 改成 20：打字时不存，按回车才存，存好前框里一直是 20", async () => {
    await typeIn("2");
    expect(commits).toEqual([]);
    await typeIn("20");
    expect(commits).toEqual([]);
    await press("Enter");
    expect(commits).toEqual([20]);
    expect(input().value).toBe("20");
    await finishSave();
    expect(input().value).toBe("20");
    // 回车存过、接着离开输入框：不再存一次
    await blur();
    expect(commits).toEqual([20]);
  });

  it("离开输入框时存；超出范围的取边界值", async () => {
    await typeIn("5");
    await blur();
    expect(commits).toEqual([5]);
    await finishSave();
    await typeIn("1000");
    expect(commits).toEqual([5]);
    await blur();
    expect(commits).toEqual([5, 100]);
    await finishSave();
    expect(input().value).toBe("100");
  });

  it("清空了、改回原来的数：不存，框里是原来的数", async () => {
    await typeIn("");
    await blur();
    expect(commits).toEqual([]);
    expect(input().value).toBe("10");
    await typeIn("1");
    await typeIn("10");
    await press("Enter");
    expect(commits).toEqual([]);
  });

  it("点上下箭头、按 ↑ ↓：每一步都存", async () => {
    await act(async () => {
      const up = host.querySelector(".ant-input-number-action-up")!;
      up.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      up.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }));
    });
    expect(commits).toEqual([11]);
    await finishSave();
    await press("ArrowDown");
    expect(commits).toEqual([11, 10]);
  });

  it("没离开输入框就关掉设置（输入框没了）：也存上", async () => {
    await typeIn("20");
    await act(async () => root.unmount());
    expect(commits).toEqual([20]);
    // afterEach 里再 unmount 一次不报错
    root = createRoot(document.createElement("div"));
  });
});
