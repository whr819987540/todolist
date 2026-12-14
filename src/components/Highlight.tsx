import { matchRanges } from "../search";

/** 把文字中出现的关键字（不区分大小写）标黄；按原文的位置截（有的字转成小写后变长，见 matchRanges） */
export default function Highlight({ text, kw }: { text: string; kw: string }) {
  const ranges = kw ? matchRanges(text, kw) : [];
  if (!ranges.length) return <>{text}</>;
  const parts: React.ReactNode[] = [];
  let i = 0;
  for (const [start, end] of ranges) {
    parts.push(text.slice(i, start), <mark key={start}>{text.slice(start, end)}</mark>);
    i = end;
  }
  parts.push(text.slice(i));
  return <>{parts}</>;
}
