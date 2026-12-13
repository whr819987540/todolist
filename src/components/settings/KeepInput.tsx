import { InputNumber } from "antd";
import { useEffect, useRef, useState } from "react";
import { AUTO_BACKUP_KEEP_LIMITS } from "../../settings";

/**
 * 「保留最近 N 份」的输入框。打字时只改框里的数，按回车、点上下箭头（或按 ↑ ↓）、离开输入框时才存：存了马上检查一次自动备份，
 * 到了该备份的时候按它删掉多出来的旧备份（本地的和 WebDAV 上的），输入到一半的数（把 10 改成 20 时先打出的 2）不能存。
 * 框里还没存的数在关掉设置、切走时（输入框没了，可能收不到失焦）也存上；清空了的不存，换回原来的
 */
export default function KeepInput({ value, onCommit }: { value: number; onCommit: (keep: number) => Promise<void> }) {
  // 框里正在改的数：undefined 是没在改（显示存着的 value），null 是清空了
  const [draft, setDraft] = useState<number | null | undefined>(undefined);
  // 同 draft，但在 onChange 里马上更新：失焦、回车时 InputNumber 先把框里的数校正到范围内、调一次 onChange，再轮到这里提交
  const typed = useRef<number | null | undefined>(undefined);
  const change = (v: number | null) => {
    typed.current = v;
    setDraft(v);
  };
  const commit = (v: number | null | undefined = typed.current) => {
    // 上次提交以后没再改过（回车提交了、接着又失焦）
    if (v === undefined) return;
    typed.current = undefined;
    if (v === null || v === value) {
      setDraft(undefined);
      return;
    }
    // 存好之前框里还显示新的数，不闪回原来的；存的时候又改了的留着（失败时 onCommit 自己提示，框里换回存着的）
    void onCommit(v).finally(() => setDraft((d) => (d === v ? undefined : d)));
  };
  const latestCommit = useRef(commit);
  useEffect(() => {
    latestCommit.current = commit;
  });
  useEffect(() => () => latestCommit.current(), []);
  return (
    <InputNumber
      className="auto-backup-keep"
      size="small"
      min={AUTO_BACKUP_KEEP_LIMITS.min}
      max={AUTO_BACKUP_KEEP_LIMITS.max}
      precision={0}
      value={draft === undefined ? value : draft}
      onChange={change}
      onPressEnter={() => commit()}
      onStep={(v) => commit(v)}
      // 自己的 onBlur 在输入框上，比 InputNumber 校正框里的数（超出范围的取边界值）的早一步：等它校正完再提交
      onBlur={() => queueMicrotask(() => commit())}
    />
  );
}
