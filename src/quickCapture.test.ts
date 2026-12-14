// @vitest-environment happy-dom
import { describe, expect, it } from "vitest";
import {
  matchTarget,
  parseTargetKey,
  QuickTargetChoice,
  readDraft,
  submitKey,
  targetExists,
  targetKey,
  targetOptions,
  writeDraft,
} from "./quickCapture";
import type { WorkspaceProjects } from "./types";

// docs/requirements.md「快速记录」：选择存到哪个项目（默认收件箱 / 快速记录，不在时保存时新建），
// Enter 保存，Shift+Enter 换行，Ctrl+Enter 保存并打开；没存的草稿留着。「项目的顺序」：列表里的项目按项目的顺序

const ws = (name: string, projects: string[], order: Record<string, number> = {}, manualOrder = false): WorkspaceProjects => ({
  name,
  projects,
  manualOrder,
  order,
});

const list = [ws("生活", ["购物", "旅行"]), ws("工作", ["需求开发", "日常事务"]), ws("空的", [])];

describe("存到哪个项目", () => {
  it("按工作区分组，名称排序，没有项目的工作区不列", () => {
    const groups = targetOptions(list, { workspace: "工作", project: "日常事务" });
    expect(groups.map((g) => g.label)).toEqual(["工作", "生活"]);
    expect(groups[0].options.map((o) => o.label)).toEqual(["日常事务", "需求开发"]);
    expect(parseTargetKey(groups[1].options[0].value)).toEqual({ workspace: "生活", project: "购物" });
  });

  it("还不在的项目放在最前面，注明保存时新建", () => {
    const inbox = { workspace: "收件箱", project: "快速记录" };
    expect(targetExists(list, inbox)).toBe(false);
    const groups = targetOptions(list, inbox);
    expect(groups[0].label).toBe("保存时新建");
    expect(groups[0].options).toEqual([{ value: targetKey(inbox), label: "收件箱 / 快速记录", title: "收件箱 / 快速记录" }]);
    expect(groups).toHaveLength(3);
  });

  it("搜索工作区名、项目名都行", () => {
    const opt = targetOptions(list, null)[0].options[1];
    expect(matchTarget("需求", opt)).toBe(true);
    expect(matchTarget(" 工作 ", opt)).toBe(true);
    expect(matchTarget("购物", opt)).toBe(false);
  });

  it("子项目跟在父项目后面，写成「父项目 / 子项目」；可以存到子项目里", () => {
    const withSubs = [ws("工作", ["需求开发/后端", "日常事务", "需求开发", "需求开发/前端"])];
    const sub = { workspace: "工作", project: "需求开发/前端" };
    const [group] = targetOptions(withSubs, sub);
    expect(group.options.map((o) => o.label)).toEqual(["日常事务", "需求开发", "需求开发 / 后端", "需求开发 / 前端"]);
    expect(group.options[3].title).toBe("工作 / 需求开发 / 前端");
    expect(parseTargetKey(group.options[3].value)).toEqual(sub);
    expect(targetExists(withSubs, sub)).toBe(true);
  });

  it("多级的子项目：各级跟在父项目后面，列完一个项目的再列下一个；可以存到深处的子项目里", () => {
    const deep = [ws("工作", ["需求开发/前端/组件", "日常事务", "需求开发", "需求开发/前端", "需求开发/后端"])];
    const target = { workspace: "工作", project: "需求开发/前端/组件" };
    const [group] = targetOptions(deep, target);
    expect(group.options.map((o) => o.title)).toEqual([
      "工作 / 日常事务",
      "工作 / 需求开发",
      "工作 / 需求开发 / 后端",
      "工作 / 需求开发 / 前端",
      "工作 / 需求开发 / 前端 / 组件",
    ]);
    expect(parseTargetKey(group.options[4].value)).toEqual(target);
    expect(targetExists(deep, target)).toBe(true);
  });

  it("项目手动排序时按记下的顺序，没排过的排在后面（同侧栏，哪一级都是）", () => {
    const manual = [
      ws(
        "工作",
        ["需求开发", "日常事务", "需求开发/后端", "需求开发/前端", "杂项", "需求开发/前端/组件", "需求开发/前端/页面"],
        { 需求开发: 0, 日常事务: 1, "需求开发/前端": 0, "需求开发/前端/页面": 0 },
        true,
      ),
    ];
    expect(targetOptions(manual, null)[0].options.map((o) => o.label)).toEqual([
      "需求开发",
      "需求开发 / 前端",
      "需求开发 / 前端 / 页面",
      "需求开发 / 前端 / 组件",
      "需求开发 / 后端",
      "日常事务",
      "杂项",
    ]);
    // 换成按名称时记下的顺序不管
    const byName = [{ ...manual[0], manualOrder: false }];
    expect(targetOptions(byName, null)[0].options.map((o) => o.label)).toEqual([
      "日常事务",
      "需求开发",
      "需求开发 / 后端",
      "需求开发 / 前端",
      "需求开发 / 前端 / 页面",
      "需求开发 / 前端 / 组件",
      "杂项",
    ]);
  });

  it("名字里有斜杠、引号也能对回去", () => {
    const t = { workspace: 'A "B"', project: "C / D" };
    expect(parseTargetKey(targetKey(t))).toEqual(t);
  });
});

// 「快速记录」：改了存到哪个项目就记住，工作区 / 项目改名、移动后跟着改。弹出时重新读的设置还没回来就按了 Enter，
// 也要存到改名、移动后的项目里，不能按旧名字新建一个
describe("保存时存到哪里（QuickTargetChoice）", () => {
  const inbox = { workspace: "收件箱", project: "快速记录" };
  const renamed = { workspace: "工作", project: "灵感2" };
  const chosen = { workspace: "生活", project: "杂事" };
  /** 设置里现在存到的项目 */
  const settings = (t: typeof inbox) => () => Promise.resolve(t);
  const deferred = () => {
    let resolve!: () => void;
    let reject!: (e: unknown) => void;
    const promise = new Promise<void>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  };
  const tick = () => new Promise((r) => setTimeout(r, 0));

  it("没在小窗里换过：用设置里现在的（弹出时读的还没回来、已经旧了也一样）", async () => {
    const c = new QuickTargetChoice();
    c.startLoad();
    // 读设置的请求还没回来，项目在主窗口里改了名、设置跟着改了
    expect(await c.forSave(settings(renamed))).toEqual(renamed);
  });

  it("在小窗里刚换了、还没存进设置：用换的；存好以后照常读设置", async () => {
    const c = new QuickTargetChoice();
    const save = deferred();
    c.pick(chosen, save.promise);
    expect(await c.forSave(settings(inbox))).toEqual(chosen);
    save.resolve();
    await tick();
    expect(await c.forSave(settings(chosen))).toEqual(chosen);
  });

  it("换了没存上：仍用换的（小窗里显示的是它），重新弹出后按设置里的", async () => {
    const c = new QuickTargetChoice();
    const save = deferred();
    c.pick(chosen, save.promise);
    save.reject(new Error("写不了设置文件"));
    await tick();
    expect(await c.forSave(settings(inbox))).toEqual(chosen);
    c.startLoad();
    expect(await c.forSave(settings(inbox))).toEqual(inbox);
  });

  it("换了一个又换一个：前一个存好了也用后一个", async () => {
    const c = new QuickTargetChoice();
    const first = deferred();
    c.pick(renamed, first.promise);
    c.pick(chosen, new Promise(() => {}));
    first.resolve();
    await tick();
    expect(await c.forSave(settings(renamed))).toEqual(chosen);
  });

  it("读设置的期间在小窗里换了、又开始读了：先前读回来的不显示", () => {
    const c = new QuickTargetChoice();
    const loaded = c.startLoad();
    expect(loaded()).toBe(true);
    const beforePick = c.startLoad();
    c.pick(chosen, Promise.resolve());
    expect(beforePick()).toBe(false);
    const older = c.startLoad();
    const newer = c.startLoad();
    expect(older()).toBe(false);
    expect(newer()).toBe(true);
  });
});

describe("按键", () => {
  const key = (k: Partial<KeyboardEvent>) =>
    submitKey({ key: "Enter", shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, isComposing: false, ...k });

  it("Enter 保存，Ctrl+Enter 保存并打开", () => {
    expect(key({})).toBe("save");
    expect(key({ ctrlKey: true })).toBe("open");
  });

  it("Shift+Enter 换行、输入法组合中的 Enter 上屏，都不保存", () => {
    expect(key({ shiftKey: true })).toBeNull();
    expect(key({ isComposing: true })).toBeNull();
    expect(key({ key: "a" })).toBeNull();
  });
});

describe("草稿", () => {
  it("没存的留着，存好（清空）后去掉", () => {
    writeDraft("买牛奶");
    expect(readDraft()).toBe("买牛奶");
    writeDraft("");
    expect(readDraft()).toBe("");
  });
});
