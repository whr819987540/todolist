// 先后发出的几次加载只用最后的结果（WorkspaceView 的 reload）。加载是异步的：窗口获得焦点、数据目录在外部变了、F5、
// 新建项目和移动后都会重新加载，几次碰在一起时先发出的可能后回来，用了它就把后发出的（读到的更新）盖掉，刚新建、
// 刚移动的待办在列表里消失，右侧正显示着的被当成已经不在了、退回上一级。发出之后在本地改了已加载的数据（新建待办、
// 删除、保存后的摘要等，都是后端已经改好之后）也一样：那次加载读到的可能是改之前的。

export interface LoadGate {
  /** 本地改了已加载的数据（后端已经改好了）：在这之前发出、还没回来的加载读到的可能是改之前的，不再用 */
  touch(): void;
  /**
   * 发出一次加载：read 读数据，读回来时这之后既没有再发出加载、也没有本地修改，才交给 apply；不然不用这次的，等最后发出
   * 的那次用上（这之后只有本地修改、没有再发出加载时，调用 again 重新加载一次）。返回的 promise 在数据用上之后才结束：
   * await 之后看到的总是最新的数据，不会是被丢掉的那次的
   */
  run<T>(read: () => Promise<T>, apply: (data: T) => void, again: () => Promise<void>): Promise<void>;
}

export function createLoadGate(): LoadGate {
  // 每次发出加载、每次本地修改都加一
  let seq = 0;
  // 最后发出的那次加载
  let last: { seq: number; done: Promise<void> } | null = null;
  return {
    touch() {
      seq++;
    },
    run(read, apply, again) {
      const mine = ++seq;
      const done = read().then((data) => {
        if (seq === mine) return apply(data);
        if (last && last.seq > mine) return last.done;
        return again();
      });
      last = { seq: mine, done };
      return done;
    },
  };
}
