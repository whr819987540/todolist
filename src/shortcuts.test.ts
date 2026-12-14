// @vitest-environment happy-dom
import { afterEach, describe, expect, it } from "vitest";
import {
  checkShortcut,
  eventShortcut,
  inDialog,
  isRefreshShortcut,
  keyName,
  normalizeShortcut,
  reservedShortcut,
  sameShortcut,
  shortcutLabel,
  unregisteredShortcuts,
} from "./shortcuts";

const ev = (code: string, mods: { ctrl?: boolean; alt?: boolean; shift?: boolean } = {}) => ({
  code,
  ctrlKey: !!mods.ctrl,
  altKey: !!mods.alt,
  shiftKey: !!mods.shift,
});

describe("按键事件 → 快捷键", () => {
  it("修饰键按 Ctrl、Alt、Shift 的顺序，字母和数字去掉 Key / Digit 前缀", () => {
    expect(eventShortcut(ev("KeyT", { ctrl: true, alt: true }))).toBe("Ctrl+Alt+T");
    expect(eventShortcut(ev("Digit5", { alt: true, shift: true }))).toBe("Alt+Shift+5");
    expect(eventShortcut(ev("BracketLeft", { ctrl: true, shift: true }))).toBe("Ctrl+Shift+BracketLeft");
    expect(eventShortcut(ev("F5"))).toBe("F5");
  });

  it("只按了修饰键时不算", () => {
    expect(eventShortcut(ev("ControlLeft", { ctrl: true }))).toBeNull();
    expect(keyName("ShiftRight")).toBeNull();
  });

  it("按物理位置认键，不受输入法、Shift 后的字符影响", () => {
    // 中文输入法下按 Ctrl+Shift+[ 时 key 可能是「【」，code 仍是 BracketLeft
    expect(eventShortcut({ ...ev("BracketLeft", { ctrl: true, shift: true }), key: "【" } as never)).toBe(
      "Ctrl+Shift+BracketLeft",
    );
  });
});

describe("刷新的按键", () => {
  it("F5、Ctrl+R 刷新", () => {
    expect(isRefreshShortcut(ev("F5"))).toBe(true);
    expect(isRefreshShortcut(ev("KeyR", { ctrl: true }))).toBe(true);
  });

  it("带了别的修饰键的不算（这些组合可以设成自定义快捷键，不能一按就同时刷新）", () => {
    expect(isRefreshShortcut(ev("F5", { ctrl: true }))).toBe(false);
    expect(isRefreshShortcut(ev("F5", { alt: true }))).toBe(false);
    expect(isRefreshShortcut(ev("KeyR", { ctrl: true, shift: true }))).toBe(false);
    expect(isRefreshShortcut(ev("KeyR", { ctrl: true, alt: true }))).toBe(false);
    expect(isRefreshShortcut(ev("KeyR"))).toBe(false);
  });

  it("带修饰键的 F5、Ctrl+R 可以录成自定义快捷键", () => {
    expect(checkShortcut("Ctrl+F5")).toBeNull();
    expect(checkShortcut("Ctrl+Alt+R")).toBeNull();
  });
});

describe("比较快捷键", () => {
  it("设置文件里手改的大小写、写法不同也算同一个", () => {
    expect(normalizeShortcut("ctrl+alt+KeyD")).toBe("CTRL+ALT+D");
    expect(sameShortcut("Alt+Ctrl+d", "Ctrl+Alt+D")).toBe(true);
    expect(sameShortcut("Control+Digit1", "Ctrl+1")).toBe(true);
    expect(sameShortcut("Ctrl+D", "Ctrl+Shift+D")).toBe(false);
  });

  it("没设置（不使用）的不和任何快捷键相同", () => {
    expect(sameShortcut(null, "Ctrl+D")).toBe(false);
    expect(sameShortcut(undefined, undefined)).toBe(false);
  });

  it("显示成 Ctrl + Shift + [ 这样", () => {
    expect(shortcutLabel("Ctrl+Shift+BracketLeft")).toBe("Ctrl + Shift + [");
    expect(shortcutLabel("Ctrl+Alt+T")).toBe("Ctrl + Alt + T");
  });
});

describe("录制快捷键时的检查", () => {
  it("要包含 Ctrl 或 Alt", () => {
    expect(checkShortcut("Shift+T")).toMatch(/Ctrl 或 Alt/);
    expect(checkShortcut("Ctrl+Alt+Y")).toBeNull();
    expect(checkShortcut("Alt+Shift+5")).toBeNull();
  });

  it("软件内置的、文本编辑常用的组合不能用", () => {
    for (const s of ["Ctrl+S", "Ctrl+F", "Ctrl+N", "Ctrl+Z", "Ctrl+Y", "Ctrl+C", "Ctrl+V", "Ctrl+Slash", "Alt+ArrowUp"]) {
      expect(checkShortcut(s), s).toMatch(/请换一个/);
    }
  });

  it("Ctrl+Shift+1（显示 / 隐藏大纲）算已占用", () => {
    expect(checkShortcut("Ctrl+Shift+1")).toBe("Ctrl + Shift + 1 是常用的「显示 / 隐藏大纲」快捷键，请换一个");
  });

  it("Ctrl+F、Ctrl+H（正文里的查找、替换）算已占用", () => {
    expect(checkShortcut("Ctrl+F")).toBe("Ctrl + F 是常用的「查找」快捷键，请换一个");
    expect(checkShortcut("Ctrl+H")).toBe("Ctrl + H 是常用的「替换」快捷键，请换一个");
  });

  it("Ctrl+Shift+F（侧栏 / 首页的搜索）算已占用", () => {
    expect(checkShortcut("Ctrl+Shift+F")).toBe("Ctrl + Shift + F 是常用的「搜索」快捷键，请换一个");
    expect(reservedShortcut("shift+ctrl+KeyF")).toBe("搜索");
  });

  it("F5 和 Ctrl+R（刷新）算已占用", () => {
    expect(checkShortcut("F5")).toBe("F5 是常用的「刷新」快捷键，请换一个");
    expect(checkShortcut("Ctrl+R")).toBe("Ctrl + R 是常用的「刷新」快捷键，请换一个");
    expect(reservedShortcut("ctrl+KeyR")).toBe("刷新");
    expect(reservedShortcut("Ctrl+Alt+R")).toBeNull();
  });

  it("Ctrl+W、Ctrl+Tab、Ctrl+Shift+Tab（关闭 / 切换标签）算已占用", () => {
    expect(checkShortcut("Ctrl+W")).toBe("Ctrl + W 是常用的「关闭标签」快捷键，请换一个");
    expect(reservedShortcut("ctrl+Tab")).toBe("下一个标签");
    expect(reservedShortcut("Shift+Ctrl+Tab")).toBe("上一个标签");
    expect(reservedShortcut("Ctrl+Alt+W")).toBeNull();
  });

  it("和其他已经用着的快捷键重复时说明是哪个", () => {
    const taken = [{ key: "Ctrl+Alt+D", label: "「标记完成 / 未完成」" }];
    expect(checkShortcut("Ctrl+Alt+D", taken)).toBe("Ctrl + Alt + D 已用于「标记完成 / 未完成」，请换一个");
    expect(checkShortcut("Ctrl+Alt+E", taken)).toBeNull();
  });
});

// docs/requirements.md「快捷键」：对话框（回收站、完成记录、设置、确认框等）开着时，不论焦点在对话框里还是落在了外面，
// Ctrl+N 等应用内快捷键不响应
describe("有对话框开着（inDialog）", () => {
  afterEach(() => document.body.replaceChildren());
  /** antd 的对话框：.ant-modal-root > .ant-modal-wrap > .ant-modal，关上（没销毁）时 wrap 是 display: none */
  const dialog = (display?: string) => {
    const root = document.createElement("div");
    root.className = "ant-modal-root";
    const wrap = document.createElement("div");
    wrap.className = "ant-modal-wrap";
    if (display) wrap.style.display = display;
    const box = document.createElement("div");
    box.className = "ant-modal";
    const input = document.createElement("input");
    box.append(input);
    wrap.append(box);
    root.append(wrap);
    document.body.append(root);
    return input;
  };

  it("焦点在对话框里", () => {
    expect(inDialog({ target: dialog() })).toBe(true);
  });

  it("对话框开着，焦点落在了外面（页面上、编辑区里）", () => {
    dialog();
    const editor = document.createElement("div");
    document.body.append(editor);
    expect(inDialog({ target: document.body })).toBe(true);
    expect(inDialog({ target: editor })).toBe(true);
  });

  it("对话框关上了（没销毁）、没有对话框时不算", () => {
    dialog("none");
    const editor = document.createElement("div");
    document.body.append(editor);
    expect(inDialog({ target: editor })).toBe(false);
    document.body.replaceChildren(editor);
    expect(inDialog({ target: editor })).toBe(false);
    expect(inDialog({ target: null })).toBe(false);
  });
});

// docs/requirements.md「设置备份」：恢复设置后快捷键立即生效，快捷键被其他程序占用时要提示（两个全局快捷键都算）
describe("没注册上的全局快捷键（恢复设置后提示）", () => {
  const info = (toggle: [string | null, boolean], quick: [string | null, boolean]) => ({
    settings: { toggleShortcut: toggle[0], quickCaptureShortcut: quick[0] },
    toggleShortcutRegistered: toggle[1],
    quickCaptureShortcutRegistered: quick[1],
  });

  it("都注册上了：没有", () => {
    expect(unregisteredShortcuts(info(["Ctrl+Alt+T", true], ["Ctrl+Alt+N", true]))).toEqual([]);
  });

  it("快速记录的注册不上也列出来，写明是哪个", () => {
    expect(unregisteredShortcuts(info(["Ctrl+Alt+T", true], ["Ctrl+Alt+N", false]))).toEqual(["Ctrl + Alt + N（快速记录）"]);
    expect(unregisteredShortcuts(info(["Ctrl+Alt+T", false], ["Ctrl+Alt+N", false]))).toEqual([
      "Ctrl + Alt + T（显示 / 隐藏主窗口）",
      "Ctrl + Alt + N（快速记录）",
    ]);
  });

  it("设成不使用的不算", () => {
    expect(unregisteredShortcuts(info([null, false], [null, false]))).toEqual([]);
  });
});
