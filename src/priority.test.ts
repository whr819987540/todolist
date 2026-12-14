import { describe, expect, it } from "vitest";
import { priorityLine, priorityText } from "./priority";

// docs/requirements.md「优先级」：编辑区上方的下拉、右键菜单写「高优先级」…「无优先级」；侧栏行的悬停提示、
// 右侧标签页的悬停说明里写明「优先级：高」
describe("优先级的写法", () => {
  it("下拉、菜单里：高优先级 / 中优先级 / 低优先级 / 无优先级", () => {
    expect(([3, 2, 1, 0] as const).map(priorityText)).toEqual(["高优先级", "中优先级", "低优先级", "无优先级"]);
  });

  it("悬停提示、悬停说明里：优先级：高", () => {
    expect(([3, 2, 1] as const).map(priorityLine)).toEqual(["优先级：高", "优先级：中", "优先级：低"]);
  });
});
