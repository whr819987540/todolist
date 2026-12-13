// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TodoSummary } from "../types";

// docs/requirements.md「待办内容 → 感知外部修改」「右侧分屏 → 两边开着同一条待办」：窗口获得焦点时核对磁盘，有没保存的
// 修改、外部又改过时立即弹出冲突对话框（两边开着同一条待办时只弹一个）；外部只是重写了一遍、内容没变的不算冲突。
// 离开这条待办（两边都关掉了；只关掉一边不算）、从托盘退出时存不上的自动另存为新待办，两份都保留；
// 「待办内容 → 图片」：另存的新待办复制一份原来那条的图片（附件目录）

const sum = (id: string, title = id): TodoSummary => ({
  id,
  title,
  preview: "",
  done: false,
  createdAt: 0,
  updatedAt: 0,
  doneAt: null,
  pinned: false,
  order: null,
  tags: [],
  priority: 0,
});

// 假的数据目录：只有一条待办「工作 / 需求 / A」的正文。locked：正文文件被别的程序占着，"write" 写不进去（还能读），
// "all" 独占着、读也读不出来
const disk = vi.hoisted(() => ({ content: "", mtime: 1, exists: true, locked: false as false | "write" | "all" }));
const LOCKED = "另一个程序正在使用此文件，进程无法访问。";
const mocked = vi.hoisted(() => ({
  api: {
    readTodo: vi.fn(),
    saveTodoContent: vi.fn(),
    setTodoTitle: vi.fn(),
    createTodo: vi.fn(),
    readUiState: vi.fn(async () => "{}"),
    writeUiState: vi.fn(async () => {}),
  },
}));
vi.mock("../api", () => ({ api: mocked.api, errMsg: (e: unknown) => String(e) }));

const { todoSession } = await import("./todoSession");
type TodoSession = ReturnType<typeof todoSession>;
type Member = ReturnType<typeof member>;
const { flushBeforeQuit } = await import("../hooks");
const { api } = mocked;

/** 外部程序改了正文（修改时间跟着变） */
function writeOutside(content: string) {
  disk.content = content;
  disk.mtime += 1;
}

beforeEach(() => {
  disk.content = "原来的\n";
  disk.mtime = 1;
  disk.exists = true;
  disk.locked = false;
  api.readTodo.mockImplementation(async () => {
    if (!disk.exists) throw "待办不存在，可能已被删除或移动";
    if (disk.locked === "all") throw `读取待办失败：${LOCKED}`;
    return { content: disk.content, mtime: disk.mtime, encoding: "UTF-8", path: "A.md", summary: sum("A") };
  });
  api.saveTodoContent.mockImplementation(async (_w, _p, _id, text: string, base: number | null, force: boolean) => {
    if (!disk.exists) throw "待办不存在，可能已被删除或移动";
    if (!force && base !== disk.mtime) return { saved: false, mtime: disk.mtime, summary: sum("A") };
    if (disk.locked) throw `保存失败：${LOCKED}`;
    disk.content = text;
    disk.mtime += 1;
    return { saved: true, mtime: disk.mtime, summary: sum("A") };
  });
  api.setTodoTitle.mockImplementation(async (_w, _p, id: string, title: string) => sum(id, title));
  api.createTodo.mockImplementation(async (_w, _p, title: string) => sum("新的", title));
});

/** 还开着的：每个用例做完都关掉，免得从托盘退出的用例里还有上一个用例的会话 */
const live: { s: TodoSession; m: Member }[] = [];

/** 关掉开着这条待办的一个编辑器 */
function close(s: TodoSession, m: Member) {
  const i = live.findIndex((x) => x.s === s && x.m === m);
  if (i >= 0) live.splice(i, 1);
  s.detach(m);
}

afterEach(async () => {
  for (const { s, m } of live.splice(0)) s.detach(m);
  await settle();
  vi.clearAllMocks();
});

let seq = 0;
/** 开着这条待办的一个编辑器（分屏时一边一个） */
function member() {
  const id = `m${++seq}`;
  return {
    id,
    onSummary: vi.fn(),
    summary: () => sum("A"),
    onEdit: vi.fn(),
    saveOptions: () => ({ autoSave: false, saveDelaySecs: 180 }),
    error: vi.fn(),
    notice: vi.fn(),
    quickTarget: () => ({ workspace: "收件箱", project: "快速记录" }),
    savePosition: vi.fn(),
    loaded: vi.fn(),
    titleFocused: () => false,
    contentChanged: vi.fn(),
    reset: vi.fn(),
  };
}

/** 另存为新待办时从哪条复制图片：原来那条 */
const from = (s: TodoSession) => ({ workspace: "工作", project: s.project, id: "A" });

/** 等保存、核对排着的都做完 */
const settle = () => new Promise((r) => setTimeout(r, 20));

/** 打开「工作 / 需求 / A」（每个用例一个新的项目名，免得用到上一个用例的会话） */
async function open(...members: Member[]) {
  const s = todoSession("工作", `需求${++seq}`, "A", "A");
  for (const m of members) {
    s.attach(m);
    live.push({ s, m });
  }
  await settle();
  return s;
}

describe("窗口获得焦点时核对磁盘", () => {
  it("没有未保存的修改：重新加载外部改过的正文", async () => {
    const m = member();
    const s = await open(m);
    writeOutside("外部改的\n");
    s.windowFocus(true);
    await settle();
    expect(m.reset).toHaveBeenCalledWith("外部改的\n");
    expect(s.getState().conflict).toBe(false);
  });

  it("有未保存的修改、外部改过：立即报冲突，正在编辑的内容不动", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("原来的\n我加的\n");
    writeOutside("外部改的\n");
    s.windowFocus(true);
    await settle();
    expect(s.getState().conflict).toBe(true);
    expect(m.reset).not.toHaveBeenCalled();
    expect(s.currentDoc()).toBe("原来的\n我加的\n");
  });

  it("有未保存的修改、外部只是把同样的内容重写了一遍或改成了和这里一样的：不算冲突", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("原来的\n我加的\n");
    writeOutside("原来的\n");
    s.windowFocus(true);
    await settle();
    expect(s.getState().conflict).toBe(false);
    expect(m.reset).not.toHaveBeenCalled();
    // 改成了和这里一样的：也不再算没保存
    writeOutside("原来的\n我加的\n");
    s.windowFocus(true);
    await settle();
    expect(s.getState()).toMatchObject({ conflict: false, status: "saved" });
    // 之后照常保存，不会因为修改时间变了当成冲突
    s.setContent("原来的\n我加的\n又加的\n");
    expect(await s.flush()).toBe(true);
    expect(disk.content).toBe("原来的\n我加的\n又加的\n");
  });

  it("没有未保存的修改、外部只是把同样的内容重写了一遍：不重新加载（光标、撤销记录都不动），之后照常保存", async () => {
    const m = member();
    const s = await open(m);
    writeOutside("原来的\n");
    s.windowFocus(true);
    await settle();
    expect(m.reset).not.toHaveBeenCalled();
    expect(s.getState()).toMatchObject({ conflict: false, status: "saved" });
    s.setContent("原来的\n后来加的\n");
    expect(await s.flush()).toBe(true);
    expect(disk.content).toBe("原来的\n后来加的\n");
  });
});

// 监听不可用（网络盘）或者还没等到刷新就保存了：保存时才发现修改时间对不上，同样先核对内容
describe("保存时发现文件在外部被写过", () => {
  it("外部只是把同样的内容重写了一遍（网盘同步）：不算冲突，照常存上", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("原来的\n我加的\n");
    writeOutside("原来的\n");
    expect(await s.flush()).toBe(true);
    expect(s.getState()).toMatchObject({ conflict: false, status: "saved" });
    expect(disk.content).toBe("原来的\n我加的\n");
    expect(m.reset).not.toHaveBeenCalled();
  });

  it("外部改成了和这里一样的：算存好了，不再写一遍；之后照常保存", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("原来的\n我加的\n");
    writeOutside("原来的\n我加的\n");
    const mtime = disk.mtime;
    expect(await s.flush()).toBe(true);
    expect(s.getState()).toMatchObject({ conflict: false, status: "saved" });
    expect(disk.mtime).toBe(mtime);
    s.setContent("原来的\n我加的\n又加的\n");
    expect(await s.flush()).toBe(true);
    expect(disk.content).toBe("原来的\n我加的\n又加的\n");
  });

  it("外部真的改了内容：弹出冲突对话框，不存、正在编辑的内容不动", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("原来的\n我加的\n");
    writeOutside("外部改的\n");
    expect(await s.flush()).toBe(false);
    expect(s.getState().conflict).toBe(true);
    expect(disk.content).toBe("外部改的\n");
    expect(s.currentDoc()).toBe("原来的\n我加的\n");
  });

  it("离开时才发现、外部只是重写了同样的内容：照常存上，不另存为新待办", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("原来的\n我加的\n");
    writeOutside("原来的\n");
    close(s, m);
    await settle();
    expect(disk.content).toBe("原来的\n我加的\n");
    expect(api.createTodo).not.toHaveBeenCalled();
    expect(m.notice).not.toHaveBeenCalled();
  });
});

// 「待办内容 → 保存方式」：保存失败（文件被别的程序占着等）时提示原因，之后照定时保存的间隔自动再试（至少隔 10 秒），
// 文件能写了不用再打字也能存上；自动再试又因为同样的原因失败时不再提示，手动保存失败时照样提示
describe("保存失败后自动再试", () => {
  afterEach(() => {
    vi.useRealTimers();
  });
  const fakeTimers = () => vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });

  it("auto save 开着：照设置的间隔再试，至少隔 10 秒；能写了就存上，不用再打字", async () => {
    const m = { ...member(), saveOptions: () => ({ autoSave: true, saveDelaySecs: 1 }) };
    const s = await open(m);
    fakeTimers();
    disk.locked = "write";
    s.setContent("我改的\n");
    await vi.advanceTimersByTimeAsync(1000);
    expect(api.saveTodoContent).toHaveBeenCalledTimes(1);
    expect(m.error).toHaveBeenCalledTimes(1);
    expect(s.getState().status).toBe("error");
    // 设置的是 1 秒，再试不会接连地试
    await vi.advanceTimersByTimeAsync(9000);
    expect(api.saveTodoContent).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1000);
    expect(api.saveTodoContent).toHaveBeenCalledTimes(2);
    // 自动再试又因为同样的原因失败：不再提示，状态栏照样是「保存失败」
    expect(m.error).toHaveBeenCalledTimes(1);
    expect(s.getState().status).toBe("error");
    // 手动保存（Ctrl+S）失败照样提示
    expect(await s.flush()).toBe(false);
    expect(m.error).toHaveBeenCalledTimes(2);
    disk.locked = false;
    await vi.advanceTimersByTimeAsync(10_000);
    expect(disk.content).toBe("我改的\n");
    expect(s.getState().status).toBe("saved");
    // 存好了就不再试；之后的修改照设置的间隔保存
    const n = api.saveTodoContent.mock.calls.length;
    await vi.advanceTimersByTimeAsync(60_000);
    expect(api.saveTodoContent).toHaveBeenCalledTimes(n);
    s.setContent("我改的\n又改的\n");
    await vi.advanceTimersByTimeAsync(1000);
    expect(disk.content).toBe("我改的\n又改的\n");
  });

  it("auto save 关着：Ctrl+S 或 1 小时的兜底保存失败后，隔 1 小时再试", async () => {
    const m = member();
    const s = await open(m);
    fakeTimers();
    disk.locked = "write";
    s.setContent("我改的\n");
    expect(await s.flush()).toBe(false);
    disk.locked = false;
    await vi.advanceTimersByTimeAsync(3599_000);
    expect(disk.content).toBe("原来的\n");
    await vi.advanceTimersByTimeAsync(1000);
    expect(disk.content).toBe("我改的\n");
    // 兜底保存失败也一样
    disk.locked = "write";
    s.setContent("我改的\n又改的\n");
    await vi.advanceTimersByTimeAsync(3600_000);
    expect(s.getState().status).toBe("error");
    disk.locked = false;
    await vi.advanceTimersByTimeAsync(3600_000);
    expect(disk.content).toBe("我改的\n又改的\n");
  });

  it("存不上的另存成新待办、这一条换成了磁盘上的版本（从托盘退出时没退出）：之后的修改照设置的间隔保存，存不上照样提示", async () => {
    const m = { ...member(), saveOptions: () => ({ autoSave: true, saveDelaySecs: 1 }) };
    const s = await open(m);
    s.setContent("我改的\n");
    disk.locked = "write";
    expect(await flushBeforeQuit()).toBe("saved");
    expect(s.currentDoc()).toBe("原来的\n");
    fakeTimers();
    s.setContent("原来的\n接着改的\n");
    await vi.advanceTimersByTimeAsync(1000);
    expect(api.saveTodoContent).toHaveBeenCalledTimes(2);
    expect(m.error).toHaveBeenCalledWith(expect.stringContaining("保存失败"));
    disk.locked = false;
    await vi.advanceTimersByTimeAsync(10_000);
    expect(disk.content).toBe("原来的\n接着改的\n");
  });

  it("标题存不上：同样再试", async () => {
    const m = { ...member(), saveOptions: () => ({ autoSave: true, saveDelaySecs: 1 }) };
    const s = await open(m);
    fakeTimers();
    api.setTodoTitle.mockImplementationOnce(async () => {
      throw `保存元数据失败：${LOCKED}`;
    });
    s.setTitle("新标题");
    await vi.advanceTimersByTimeAsync(1000);
    expect(m.error).toHaveBeenCalledWith(expect.stringContaining("保存标题失败"));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(api.setTodoTitle).toHaveBeenCalledTimes(2);
    expect(s.getState().status).toBe("saved");
  });
});

describe("冲突对话框里选的没做成", () => {
  /** 打开着、正文改了没保存，外部又改了，弹出了冲突对话框 */
  async function conflicted(m: Member) {
    const s = await open(m);
    s.setContent("我的\n");
    writeOutside("外部的\n");
    s.windowFocus(true);
    await settle();
    expect(s.getState().conflict).toBe(true);
    return s;
  }

  it("「用我的内容覆盖」写不进去（文件被别的程序占着）：提示原因，对话框留着，再选一次能存上", async () => {
    const m = member();
    const s = await conflicted(m);
    disk.locked = "write";
    await s.resolveConflict(true);
    expect(m.error).toHaveBeenCalledWith(expect.stringContaining("保存失败"));
    expect(s.getState().conflict).toBe(true);
    expect(disk.content).toBe("外部的\n");
    expect(s.currentDoc()).toBe("我的\n");
    disk.locked = false;
    await s.resolveConflict(true);
    expect(s.getState()).toMatchObject({ conflict: false, status: "saved" });
    expect(disk.content).toBe("我的\n");
    // 之后照常保存
    s.setContent("我的\n又改的\n");
    expect(await s.flush()).toBe(true);
    expect(disk.content).toBe("我的\n又改的\n");
  });

  it("「放弃我的修改，重新加载」读不出来：提示原因，对话框留着、正在编辑的内容不动，再选一次能换成外部的", async () => {
    const m = member();
    const s = await conflicted(m);
    disk.locked = "all";
    await s.resolveConflict(false);
    expect(m.error).toHaveBeenCalledWith(expect.stringContaining("重新加载失败"));
    expect(s.getState().conflict).toBe(true);
    expect(m.reset).not.toHaveBeenCalled();
    expect(s.currentDoc()).toBe("我的\n");
    disk.locked = false;
    await s.resolveConflict(false);
    expect(m.reset).toHaveBeenCalledWith("外部的\n");
    expect(s.getState()).toMatchObject({ conflict: false, status: "saved" });
  });
});

describe("冲突时选「另存为新待办」", () => {
  it("这里的正文存成同一项目里的「（我的版本）」，复制一份这条的图片；这一条换成外部的版本", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的 ![](.assets/A/图.png)\n");
    writeOutside("外部改的\n");
    s.windowFocus(true);
    await settle();
    const r = await s.saveAsNew(null, "live");
    expect(r?.title).toBe("A（我的版本）");
    expect(api.createTodo).toHaveBeenCalledWith("工作", s.project, "A（我的版本）", "我改的 ![](.assets/A/图.png)\n", false, from(s));
    expect(m.reset).toHaveBeenCalledWith("外部改的\n");
    expect(s.getState().conflict).toBe(false);
  });

  it("另存好了、这一条却读不出来（被别的程序独占着）：编辑区里的不动，之后存盘照常核对；没再改过就离开时不再另存一份", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的\n");
    writeOutside("外部改的\n");
    s.windowFocus(true);
    await settle();
    disk.locked = "all";
    expect((await s.saveAsNew(null, "live"))?.title).toBe("A（我的版本）");
    expect(s.currentDoc()).toBe("我改的\n");
    expect(s.getState().conflict).toBe(false);
    // 不是悄悄当成存好了：外部改过的照样认出来，弹出冲突对话框
    expect(await s.flush()).toBe(false);
    expect(s.getState().conflict).toBe(true);
    expect(disk.content).toBe("外部改的\n");
    close(s, m);
    await settle();
    expect(api.createTodo).toHaveBeenCalledTimes(1);
  });
});

describe("离开时存不上的另存为新待办", () => {
  it("都存好了：不另存", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("改过的\n");
    close(s, m);
    await settle();
    expect(disk.content).toBe("改过的\n");
    expect(api.createTodo).not.toHaveBeenCalled();
  });

  it("正显示着冲突对话框时离开：另存为同一项目里的「（我的版本）」，提示新待办的标题，原来那条不再往里存", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的\n");
    writeOutside("外部改的\n");
    s.windowFocus(true);
    await settle();
    close(s, m);
    await settle();
    expect(api.createTodo).toHaveBeenCalledWith("工作", s.project, "A（我的版本）", "我改的\n", false, from(s));
    expect(disk.content).toBe("外部改的\n");
    expect(m.notice).toHaveBeenCalledWith("warning", expect.stringContaining("「A（我的版本）」"), expect.any(Number));
  });

  it("分屏两边开着同一条待办：只关掉一边不算离开，不另存，冲突对话框留给另一边；两边都关掉了才另存", async () => {
    const left = member();
    const right = member();
    const s = await open(left, right);
    s.setContent("我改的\n");
    writeOutside("外部改的\n");
    s.windowFocus(true);
    await settle();
    expect(s.getState()).toMatchObject({ conflict: true, lead: left.id });
    close(s, left);
    await settle();
    expect(api.createTodo).not.toHaveBeenCalled();
    expect(s.getState()).toMatchObject({ conflict: true, lead: right.id });
    close(s, right);
    await settle();
    expect(api.createTodo).toHaveBeenCalledTimes(1);
    expect(api.createTodo).toHaveBeenCalledWith("工作", s.project, "A（我的版本）", "我改的\n", false, from(s));
  });

  it("待办在外部被删了：另存，提示里说明没能保存的原因，不再单独弹「保存失败」", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的\n");
    disk.exists = false;
    close(s, m);
    await settle();
    expect(api.createTodo).toHaveBeenCalledTimes(1);
    expect(m.error).not.toHaveBeenCalled();
    expect(m.notice).toHaveBeenCalledWith("warning", expect.stringContaining("没能保存"), expect.any(Number));
  });

  it("原来的项目也不在了：存到快速记录存到的项目（不在时新建）", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的\n");
    disk.exists = false;
    api.createTodo.mockImplementation(async (w: string, _p, title: string, _c, createProject: boolean) => {
      if (w === "工作" || !createProject) throw "项目不存在";
      return sum("新的", title);
    });
    close(s, m);
    await settle();
    expect(api.createTodo).toHaveBeenLastCalledWith("收件箱", "快速记录", "A（我的版本）", "我改的\n", true, from(s));
    expect(m.notice).toHaveBeenCalledWith("warning", expect.stringContaining("「收件箱 / 快速记录」"), expect.any(Number));
  });

  it("从托盘退出时正显示着冲突对话框：另存后这一条换成外部的版本，算存好了（可以退出）", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的\n");
    writeOutside("外部改的\n");
    s.windowFocus(true);
    await settle();
    expect(await flushBeforeQuit()).toBe("saved");
    expect(api.createTodo).toHaveBeenCalledTimes(1);
    expect(m.reset).toHaveBeenCalledWith("外部改的\n");
    expect(s.getState().conflict).toBe(false);
    // 没退出（问用户时选了不退出）再退一次，也不会再另存一份
    expect(await flushBeforeQuit()).toBe("saved");
    expect(api.createTodo).toHaveBeenCalledTimes(1);
    close(s, m);
    await settle();
  });

  it("从托盘退出时另存也失败：不算存好（不退出），修改还在编辑区里", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的\n");
    disk.exists = false;
    api.createTodo.mockImplementation(async () => {
      throw "拒绝访问";
    });
    expect(await flushBeforeQuit()).toBe("failed");
    expect(s.currentDoc()).toBe("我改的\n");
    expect(m.notice).toHaveBeenCalledWith("error", expect.stringContaining("还在编辑区里"), expect.any(Number));
    disk.exists = true;
    api.createTodo.mockImplementation(async (_w, _p, title: string) => sum("新的", title));
    close(s, m);
    await settle();
  });

  // 从托盘退出、自动更新前存盘时另存好了，却没有退出（别的待办另存也失败、问的时候选了不退出，或者安装程序没能运行）
  it("从托盘退出时存不上（文件被别的程序占着、写不进去）：另存后这一条换成磁盘上的版本，没退出时之后的修改照常保存", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的\n");
    disk.locked = "write";
    expect(await flushBeforeQuit()).toBe("saved");
    expect(api.createTodo).toHaveBeenCalledTimes(1);
    expect(api.createTodo).toHaveBeenCalledWith("工作", s.project, "A（我的版本）", "我改的\n", false, from(s));
    expect(m.notice).toHaveBeenCalledWith("warning", expect.stringContaining("没能保存"), expect.any(Number));
    expect(m.reset).toHaveBeenCalledWith("原来的\n");
    expect(s.getState()).toMatchObject({ status: "saved", conflict: false });
    // 接着改：还写不进去时如实说没存上（Ctrl+S 不能说「已保存」），能写了就存上
    s.setContent("原来的\n接着改的\n");
    expect(await s.flush()).toBe(false);
    expect(m.error).toHaveBeenCalledWith(expect.stringContaining("保存失败"));
    disk.locked = false;
    expect(await s.flush()).toBe(true);
    expect(disk.content).toBe("原来的\n接着改的\n");
    expect(api.createTodo).toHaveBeenCalledTimes(1);
  });

  it("从托盘退出时存不上、读也读不出来（被别的程序独占着）：另存后编辑区里的不动，没再改过的不再另存，之后改的照常保存", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的\n");
    disk.locked = "all";
    expect(await flushBeforeQuit()).toBe("saved");
    expect(api.createTodo).toHaveBeenCalledTimes(1);
    expect(s.currentDoc()).toBe("我改的\n");
    expect(m.reset).not.toHaveBeenCalled();
    // 没退出再退一次：没再改过，不再另存一份
    expect(await flushBeforeQuit()).toBe("saved");
    expect(api.createTodo).toHaveBeenCalledTimes(1);
    // 接着改：还写不进去时如实说没存上，能写了就存上
    s.setContent("我改的\n又改的\n");
    expect(await s.flush()).toBe(false);
    disk.locked = false;
    expect(await s.flush()).toBe(true);
    expect(disk.content).toBe("我改的\n又改的\n");
    expect(api.createTodo).toHaveBeenCalledTimes(1);
  });

  it("从托盘退出时另存了、没退出，之后又改了还存不上：离开时把又改的另存一份，没再改过的不再另存", async () => {
    const m = member();
    const s = await open(m);
    s.setContent("我改的\n");
    disk.locked = "all";
    expect(await flushBeforeQuit()).toBe("saved");
    s.setContent("我改的\n又改的\n");
    close(s, m);
    await settle();
    expect(api.createTodo).toHaveBeenCalledTimes(2);
    expect(api.createTodo).toHaveBeenLastCalledWith("工作", s.project, "A（我的版本）", "我改的\n又改的\n", false, from(s));

    const m2 = member();
    const s2 = await open(m2);
    s2.setContent("我改的\n");
    expect(await flushBeforeQuit()).toBe("saved");
    expect(api.createTodo).toHaveBeenCalledTimes(3);
    close(s2, m2);
    await settle();
    expect(api.createTodo).toHaveBeenCalledTimes(3);
  });
});
