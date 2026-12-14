import { describe, expect, it } from "vitest";
import { createLoadGate } from "./loadGate";

/** 手动决定什么时候回来的一次读取 */
function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

const flush = () => new Promise((r) => setTimeout(r, 0));

describe("createLoadGate：几次加载碰在一起时只用最后的结果", () => {
  it("只发出一次：读回来就用上", async () => {
    const gate = createLoadGate();
    const applied: string[] = [];
    await gate.run(async () => "新", (d) => applied.push(d), async () => {});
    expect(applied).toEqual(["新"]);
  });

  it("先发出的后回来：不盖掉后发出的，等它的 promise 在后发出的用上之后才结束", async () => {
    const gate = createLoadGate();
    const applied: string[] = [];
    const first = deferred<string>();
    const second = deferred<string>();
    const order: string[] = [];
    const a = gate.run(() => first.promise, (d) => applied.push(d), async () => {}).then(() => order.push("先发的结束"));
    const b = gate.run(() => second.promise, (d) => applied.push(d), async () => {}).then(() => order.push("后发的结束"));
    first.resolve("移动之前的");
    await flush();
    // 先发出的回来了，后发出的还没回来：不用它，也不算结束（await 之后的代码要看到最新的数据）
    expect(applied).toEqual([]);
    expect(order).toEqual([]);
    second.resolve("移动之后的");
    await Promise.all([a, b]);
    expect(applied).toEqual(["移动之后的"]);
    expect(order).toContain("先发的结束");
  });

  it("按发出的顺序回来：只用最后发出的那次（前面的读到的已经旧了）", async () => {
    const gate = createLoadGate();
    const applied: string[] = [];
    const first = deferred<string>();
    const second = deferred<string>();
    const a = gate.run(() => first.promise, (d) => applied.push(d), async () => {});
    const b = gate.run(() => second.promise, (d) => applied.push(d), async () => {});
    first.resolve("旧");
    second.resolve("新");
    await Promise.all([a, b]);
    expect(applied).toEqual(["新"]);
  });

  it("三次乱序回来：只用最后发出的那次", async () => {
    const gate = createLoadGate();
    const applied: number[] = [];
    const ds = [deferred<number>(), deferred<number>(), deferred<number>()];
    const runs = ds.map((d) => gate.run(() => d.promise, (v) => applied.push(v), async () => {}));
    ds[2].resolve(3);
    await flush();
    ds[0].resolve(1);
    ds[1].resolve(2);
    await Promise.all(runs);
    expect(applied).toEqual([3]);
  });

  it("发出之后在本地改了数据（新建了一条）：不用这次读到的，重新加载一次，用重新加载的", async () => {
    const gate = createLoadGate();
    const applied: string[] = [];
    const stale = deferred<string>();
    let again = 0;
    const reload = (): Promise<void> => {
      again++;
      return gate.run(async () => "有新建的那条", (d) => applied.push(d), reload);
    };
    const run = gate.run(() => stale.promise, (d) => applied.push(d), reload);
    gate.touch();
    stale.resolve("没有新建的那条");
    await run;
    expect(again).toBe(1);
    expect(applied).toEqual(["有新建的那条"]);
  });

  it("本地修改在发出加载之前：照常用这次读到的", async () => {
    const gate = createLoadGate();
    const applied: string[] = [];
    gate.touch();
    let again = 0;
    await gate.run(async () => "新", (d) => applied.push(d), async () => void again++);
    expect(applied).toEqual(["新"]);
    expect(again).toBe(0);
  });

  it("本地修改之后又发出了加载：等那次，不另外重新加载", async () => {
    const gate = createLoadGate();
    const applied: string[] = [];
    const first = deferred<string>();
    const second = deferred<string>();
    let again = 0;
    const a = gate.run(() => first.promise, (d) => applied.push(d), async () => void again++);
    gate.touch();
    const b = gate.run(() => second.promise, (d) => applied.push(d), async () => void again++);
    first.resolve("旧");
    second.resolve("新");
    await Promise.all([a, b]);
    expect(applied).toEqual(["新"]);
    expect(again).toBe(0);
  });
});
