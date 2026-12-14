import { history, undo } from "@codemirror/commands";
import { EditorSelection, EditorState } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import {
  clearFormat,
  deleteWord,
  headingDown,
  headingUp,
  insertTable,
  selectLine,
  selectWord,
  setHeading,
  setParagraph,
  toggleCodeBlock,
  toggleInline,
  toggleLink,
  toggleList,
  toggleQuote,
} from "./formatting";
import { markdownSupport } from "./setup";
import { tableBlocks } from "./tables";
import { apply, exec, parsedState, readOnly, TestView } from "./testState";

// 按 docs/requirements.md「编辑快捷键」和 README 的快捷键表写的用例。
// 记号：| 光标，«» 选区（« 是不动的一端，» 是光标所在的一端）

const bold = (v: Parameters<typeof toggleInline>[0]) => toggleInline(v, "bold");
const italic = (v: Parameters<typeof toggleInline>[0]) => toggleInline(v, "italic");
const strike = (v: Parameters<typeof toggleInline>[0]) => toggleInline(v, "strike");
const code = (v: Parameters<typeof toggleInline>[0]) => toggleInline(v, "code");
const underline = (v: Parameters<typeof toggleInline>[0]) => toggleInline(v, "underline");

describe("格式：选中的文字不是这种格式时加上", () => {
  it("加粗、斜体、删除线、行内代码、下划线（<u> 标签）", () => {
    expect(apply("买«牛奶»和面包", bold)).toBe("买**«牛奶»**和面包");
    expect(apply("买«牛奶»和面包", italic)).toBe("买*«牛奶»*和面包");
    expect(apply("买«牛奶»和面包", strike)).toBe("买~~«牛奶»~~和面包");
    expect(apply("买«牛奶»和面包", code)).toBe("买`«牛奶»`和面包");
    expect(apply("买«牛奶»和面包", underline)).toBe("买<u>«牛奶»</u>和面包");
  });

  it("反向选区加上后仍是反向选中原来的文字", () => {
    expect(apply("买»牛奶«和面包", bold)).toBe("买**»牛奶«**和面包");
  });

  it("只给选中的部分加，别处原有的写法不动", () => {
    expect(apply("__甲__ «乙» *丙*", bold)).toBe("__甲__ **«乙»** *丙*");
  });

  it("跨行时每行分别加，行首的列表符号、引用、标题标记留在外面", () => {
    expect(apply("«第一行\n第二行»", bold)).toBe("**«第一行**\n**第二行»**");
    expect(apply("- «甲\n- 乙»", bold)).toBe("- **«甲**\n- **乙»**");
    expect(apply("«> 引用\n## 标题»", italic)).toBe("«> *引用*\n## *标题*»");
  });

  it("跨行时只给还不是这种格式的行加", () => {
    expect(apply("«**甲**\n乙»", bold)).toBe("«**甲**\n**乙»**");
  });

  it("空行不加标记", () => {
    expect(apply("«甲\n\n乙»", bold)).toBe("**«甲**\n\n**乙»**");
  });
});

describe("格式：选中的文字都已经是这种格式时去掉", () => {
  it("选中标记里面的文字", () => {
    expect(apply("买**«牛奶»**和面包", bold)).toBe("买«牛奶»和面包");
    expect(apply("买*«牛奶»*和面包", italic)).toBe("买«牛奶»和面包");
    expect(apply("买~~«牛奶»~~和面包", strike)).toBe("买«牛奶»和面包");
    expect(apply("买`«牛奶»`和面包", code)).toBe("买«牛奶»和面包");
    expect(apply("买<u>«牛奶»</u>和面包", underline)).toBe("买«牛奶»和面包");
  });

  it("连同标记一起选中", () => {
    expect(apply("买«**牛奶**»和面包", bold)).toBe("买«牛奶»和面包");
    expect(apply("买«<u>牛奶</u>»和面包", underline)).toBe("买«牛奶»和面包");
  });

  it("跨行时每行都已是这种格式才去掉", () => {
    expect(apply("«**甲**\n**乙**»", bold)).toBe("«甲\n乙»");
  });
});

describe("格式：选中的文字里有几段已经是这种格式（中间隔着别的字）", () => {
  it("不算都已经是：加上，里面原有的标记去掉，合成一段", () => {
    expect(apply("«<u>甲</u> <u>乙</u>»", underline)).toBe("<u>«甲 乙»</u>");
    expect(apply("«**甲** **乙**»", bold)).toBe("**«甲 乙»**");
    expect(apply("«*甲* 乙»", italic)).toBe("*«甲 乙»*");
    expect(apply("«~~甲~~和~~乙~~»", strike)).toBe("~~«甲和乙»~~");
    expect(apply("«`甲` `乙`»", code)).toBe("`«甲 乙»`");
  });

  it("再按一次整个去掉", () => {
    expect(apply(apply("«<u>甲</u> <u>乙</u>»", underline), underline)).toBe("«甲 乙»");
    expect(apply(apply("«**甲** **乙**»", bold), bold)).toBe("«甲 乙»");
  });

  it("<u> 标签按配对认：前面的 <u> 和后面的 </u> 不是一对时不拿来去掉，标签不会被拆坏", () => {
    // 选中的从第一对里到第二对里：不都是下划线（中间的空格不是），加上一对，标签仍配得上
    const once = apply("<u>«甲</u> <u>乙»</u>", underline);
    expect(once).toBe("<u><u>«甲</u> <u>乙»</u></u>");
    expect(apply(once, underline)).toBe("<u>«甲</u> <u>乙»</u>");
  });

  it("光标在套着的 <u> 里：去掉包住它的最里面那一对", () => {
    expect(apply("<u>甲<u>乙</u>丙|</u>", underline)).toBe("甲<u>乙</u>丙|");
    expect(apply("<u>甲<u>乙|</u>丙</u>", underline)).toBe("<u>甲乙|丙</u>");
  });
});

describe("格式：没选中文字时", () => {
  it("光标不在这种格式里：插入一对标记，光标放在中间", () => {
    expect(apply("买|面包", bold)).toBe("买**|**面包");
    expect(apply("买|面包", italic)).toBe("买*|*面包");
    expect(apply("买|面包", strike)).toBe("买~~|~~面包");
    expect(apply("买|面包", code)).toBe("买`|`面包");
    expect(apply("买|面包", underline)).toBe("买<u>|</u>面包");
  });

  it("光标在这种格式里：去掉这个格式，光标留在原来的文字处", () => {
    expect(apply("买**牛|奶**和面包", bold)).toBe("买牛|奶和面包");
    expect(apply("买*牛|奶*和面包", italic)).toBe("买牛|奶和面包");
    expect(apply("买~~牛|奶~~和面包", strike)).toBe("买牛|奶和面包");
    expect(apply("买`牛|奶`和面包", code)).toBe("买牛|奶和面包");
    expect(apply("买<u>牛|奶</u>和面包", underline)).toBe("买牛|奶和面包");
  });

  it("光标在别的格式里时照常插入", () => {
    expect(apply("买*牛|奶*", bold)).toBe("买*牛**|**奶*");
  });
});

describe("超链接", () => {
  it("选中网址：变成 [网址](网址)，选中前面的文字以便改写", () => {
    expect(apply("见 «https://example.com/a» 说明", toggleLink)).toBe(
      "见 [«https://example.com/a»](https://example.com/a) 说明",
    );
    expect(apply("«mailto:a@b.com»", toggleLink)).toBe("[«mailto:a@b.com»](mailto:a@b.com)");
  });

  it("选中其他文字：变成 [文字]()，光标放进括号里填地址", () => {
    expect(apply("见«官网»说明", toggleLink)).toBe("见[官网](|)说明");
  });

  it("没选中文字：插入一对标记，光标放在中间", () => {
    expect(apply("见|说明", toggleLink)).toBe("见[|]()说明");
  });

  it("光标在链接里：去掉链接，只留文字", () => {
    expect(apply("见[官|网](https://a.cn)说明", toggleLink)).toBe("见官|网说明");
  });
});

describe("清除格式", () => {
  it("去掉选中部分碰到的加粗、斜体、删除线、高亮、行内代码、链接和 <u> 等标签", () => {
    expect(apply("«**甲** *乙* ~~丙~~ ==庚== `丁` [戊](https://a.cn) <u>己</u>»", clearFormat)).toBe(
      "«甲 乙 丙 庚 丁 戊 己»",
    );
  });

  it("没选中时去掉光标所在的格式", () => {
    expect(apply("前 **加|粗** 后", clearFormat)).toBe("前 加|粗 后");
    expect(apply("前 ==高|亮== 后", clearFormat)).toBe("前 高|亮 后");
  });

  it("嵌套的格式都去掉", () => {
    expect(apply("«***甲***»", clearFormat)).toBe("«甲»");
  });

  it("只动选中的部分", () => {
    expect(apply("**甲** «*乙*» ~~丙~~", clearFormat)).toBe("**甲** «乙» ~~丙~~");
  });
});

describe("代码块里不做格式、段落操作", () => {
  const block = "```js\nconst a|b = 1;\n```";
  it.each([
    ["加粗", bold],
    ["超链接", toggleLink],
    ["清除格式", clearFormat],
    ["标题", (v: Parameters<typeof setHeading>[0]) => setHeading(v, 1)],
    ["引用", toggleQuote],
    ["列表", (v: Parameters<typeof toggleList>[0]) => toggleList(v, false)],
  ])("%s", (_name, command) => {
    const r = exec(block, command);
    expect(r.text).toBe(block);
    // 按键已处理，不再落到 CodeMirror 自带的同名按键上
    expect(r.handled).toBe(true);
  });
});

describe("选中的范围跨进代码块：代码块里的行不动，只改外面的", () => {
  const h1 = (v: Parameters<typeof setHeading>[0]) => setHeading(v, 1);
  const bullet = (v: Parameters<typeof toggleList>[0]) => toggleList(v, false);
  const doc = "«前言\n```js\nlet a = 1;\n```\n结尾»";

  it("段落命令（标题、列表、引用）只改代码块外面的行，``` 行和代码原样不动", () => {
    expect(apply(doc, h1)).toBe("«# 前言\n```js\nlet a = 1;\n```\n# 结尾»");
    expect(apply(doc, bullet)).toBe("«- 前言\n```js\nlet a = 1;\n```\n- 结尾»");
    expect(apply(doc, toggleQuote)).toBe("«> 前言\n```js\nlet a = 1;\n```\n> 结尾»");
    // 再按一次去掉：代码块里的行不算在「都已经是」里
    expect(apply("«# 前言\n```js\nlet a = 1;\n```\n# 结尾»", h1)).toBe(doc);
    expect(apply("«- 前言\n```js\nlet a = 1;\n```\n- 结尾»", bullet)).toBe(doc);
  });

  it("格式命令只给代码块外面的行加", () => {
    expect(apply(doc, bold)).toBe("**«前言**\n```js\nlet a = 1;\n```\n**结尾»**");
  });

  it("从代码块里选到外面（光标在代码块里）时同样只改外面的", () => {
    expect(apply("```\n代«码\n```\n段落»", h1)).toBe("```\n代«码\n```\n# 段落»");
    expect(apply("»段落\n```\n代«码\n```", h1)).toBe("»# 段落\n```\n代«码\n```");
    expect(apply("»段落\n```\n代«码\n```", bullet)).toBe("»- 段落\n```\n代«码\n```");
    expect(apply("段«落\n```\n代»码\n```", bold)).toBe("段**«落**\n```\n代»码\n```");
  });

  it("列表项里的代码块：开头的 ``` 行连同列表符号不动", () => {
    expect(apply("«甲\n- ```\n  代码\n  ```»", h1)).toBe("«# 甲\n- ```\n  代码\n  ```»");
    expect(apply("«甲\n- ```\n  代码\n  ```»", bullet)).toBe("«- 甲\n- ```\n  代码\n  ```»");
  });

  it("选中的只有代码块里的行时什么也不改", () => {
    const code = "```\n«甲\n乙»\n```";
    for (const command of [h1, bullet, toggleQuote, bold, toggleLink]) expect(apply(code, command)).toBe(code);
  });

  it("几个光标、选区时每个分别看：在代码块里的不动，别的照常", () => {
    const multi = (text: string, ranges: [number, number][]) =>
      new TestView(
        parsedState({
          doc: text,
          selection: EditorSelection.create(ranges.map(([a, b]) => EditorSelection.range(a, b))),
          extensions: [markdownSupport(), EditorState.allowMultipleSelections.of(true)],
        }),
      );
    const text = "甲乙\n```\n<u>代码</u>\n```\n<u>丙</u>";
    const at = (s: string) => text.indexOf(s);
    // 第一个光标在正文里，第二个在代码块里
    let v = multi(text, [
      [1, 1],
      [at("代") + 1, at("代") + 1],
    ]);
    bold(v.asView);
    expect(v.state.doc.toString()).toBe("甲****乙\n```\n<u>代码</u>\n```\n<u>丙</u>");
    v = multi(text, [
      [at("代") + 1, at("代") + 1],
      [at("丙"), at("丙")],
    ]);
    clearFormat(v.asView);
    expect(v.state.doc.toString()).toBe("甲乙\n```\n<u>代码</u>\n```\n丙");
    v = multi(text, [
      [0, 0],
      [at("代"), at("代")],
    ]);
    setHeading(v.asView, 2);
    expect(v.state.doc.toString()).toBe("## 甲乙\n```\n<u>代码</u>\n```\n<u>丙</u>");
  });
});

describe("只读时不修改", () => {
  it("格式和段落命令", () => {
    for (const command of [bold, toggleLink, clearFormat, toggleQuote, toggleCodeBlock, deleteWord]) {
      expect(apply("«甲乙»", command, [readOnly])).toBe("«甲乙»");
    }
  });
});

describe("标题", () => {
  it("Ctrl+1～6 变成对应级别的标题", () => {
    expect(apply("会议|纪要", (v) => setHeading(v, 1))).toBe("# 会议|纪要");
    expect(apply("会议|纪要", (v) => setHeading(v, 3))).toBe("### 会议|纪要");
    expect(apply("会议|纪要", (v) => setHeading(v, 6))).toBe("###### 会议|纪要");
  });

  it("已经是这一级时变回正文", () => {
    expect(apply("## 会议|纪要", (v) => setHeading(v, 2))).toBe("会议|纪要");
  });

  it("是别的级别时换成这一级", () => {
    expect(apply("# 会议|纪要", (v) => setHeading(v, 4))).toBe("#### 会议|纪要");
  });

  it("Ctrl+0 变回正文", () => {
    expect(apply("### 会议|纪要", setParagraph)).toBe("会议|纪要");
    expect(apply("会议|纪要", setParagraph)).toBe("会议|纪要");
  });

  it("作用于选中的各行，空行不加", () => {
    expect(apply("«甲\n\n乙»", (v) => setHeading(v, 2))).toBe("«## 甲\n\n## 乙»");
  });

  it("引用里的标题写在 > 后面", () => {
    expect(apply("> 会议|纪要", (v) => setHeading(v, 2))).toBe("> ## 会议|纪要");
  });

  it("Ctrl+= 提升一级：正文 → 标题 6 → … → 标题 1，标题 1 不再变", () => {
    expect(apply("会议|纪要", headingUp)).toBe("###### 会议|纪要");
    expect(apply("###### 会议|纪要", headingUp)).toBe("##### 会议|纪要");
    expect(apply("## 会议|纪要", headingUp)).toBe("# 会议|纪要");
    expect(apply("# 会议|纪要", headingUp)).toBe("# 会议|纪要");
  });

  it("Ctrl+- 降低一级：标题 1 → … → 标题 6 → 正文，正文不再变", () => {
    expect(apply("# 会议|纪要", headingDown)).toBe("## 会议|纪要");
    expect(apply("##### 会议|纪要", headingDown)).toBe("###### 会议|纪要");
    expect(apply("###### 会议|纪要", headingDown)).toBe("会议|纪要");
    expect(apply("会议|纪要", headingDown)).toBe("会议|纪要");
  });
});

describe("下面画 === / --- 的标题", () => {
  const h = (level: number) => (v: Parameters<typeof setHeading>[0]) => setHeading(v, level);

  it("认得出级别：已经是这一级时变回正文，去掉下划线", () => {
    expect(apply("会议|纪要\n===\n\n正文", h(1))).toBe("会议|纪要\n\n正文");
    expect(apply("会议|纪要\n---", h(2))).toBe("会议|纪要");
    expect(apply("会议|纪要\n===", setParagraph)).toBe("会议|纪要");
  });

  it("光标在下划线那一行上也算这个标题，不在 === 前面加 #", () => {
    expect(apply("会议纪要\n==|=\n\n正文", h(1))).toBe("会议纪要|\n\n正文");
    expect(apply("会议纪要\n---|", h(1))).toBe("会议纪要\n===|");
  });

  it("1、2 级之间换下划线", () => {
    expect(apply("会议|纪要\n===", h(2))).toBe("会议|纪要\n---");
    expect(apply("会议|纪要\n----", h(1))).toBe("会议|纪要\n====");
    expect(apply("会议|纪要\n---", headingUp)).toBe("会议|纪要\n===");
    expect(apply("会议|纪要\n===", headingUp)).toBe("会议|纪要\n===");
    expect(apply("会议|纪要\n===", headingDown)).toBe("会议|纪要\n---");
  });

  it("3～6 级改成 # 标题，去掉下划线那一行；几行文字接成一行", () => {
    expect(apply("会议|纪要\n---\n正文", h(3))).toBe("### 会议|纪要\n正文");
    expect(apply("会议|纪要\n---", headingDown)).toBe("### 会议|纪要");
    expect(apply("第一|行\n第二行\n===", h(4))).toBe("#### 第一|行 第二行");
  });

  it("变回正文时下一行是正文：留一个空行隔开，不接到这段里", () => {
    expect(apply("会议|纪要\n===\n正文", setParagraph)).toBe("会议|纪要\n\n正文");
    // 下一行是列表、标题这些另起一块的：直接去掉下划线
    expect(apply("会议|纪要\n===\n- 甲", setParagraph)).toBe("会议|纪要\n- 甲");
    // 下一行也像 ===：留着空行，不然又成了标题
    expect(apply("会议|纪要\n===\n===", setParagraph)).toBe("会议|纪要\n\n===");
  });

  it("引用、列表项里的", () => {
    expect(apply("> 会议|纪要\n> ===\n> 正文", setParagraph)).toBe("> 会议|纪要\n>\n> 正文");
    expect(apply("> 会议|纪要\n> ---", h(3))).toBe("> ### 会议|纪要");
    expect(apply("- 会议|纪要\n  ---\n- 乙", setParagraph)).toBe("- 会议|纪要\n- 乙");
    expect(apply("- 会议|纪要\n  ---", h(1))).toBe("- 会议|纪要\n  ===");
    expect(apply("- 第一|行\n  第二行\n  ---", h(5))).toBe("- ##### 第一|行 第二行");
  });

  it("和别的行一起选中：算一个标题", () => {
    expect(apply("«会议纪要\n===\n正文»", h(2))).toBe("«会议纪要\n---\n## 正文»");
    expect(apply("«# 甲\n乙\n===»", h(1))).toBe("«甲\n乙»");
  });
});

describe("# 标题变回正文时，下一行像 === / --- 的", () => {
  it("隔一个空行，免得变成下面画线的标题", () => {
    expect(apply("# 会议|纪要\n---", setParagraph)).toBe("会议|纪要\n\n---");
    expect(apply("## 会议|纪要\n===\n正文", (v) => setHeading(v, 2))).toBe("会议|纪要\n\n===\n正文");
    expect(apply("> # 会议|纪要\n> ---", setParagraph)).toBe("> 会议|纪要\n>\n> ---");
    expect(apply("###### 会议|纪要\n---", headingDown)).toBe("会议|纪要\n\n---");
  });

  it("下一行不像时照旧", () => {
    expect(apply("# 会议|纪要\n- - -", setParagraph)).toBe("会议|纪要\n- - -");
  });
});

describe("引用", () => {
  it("加上，再按一次去掉", () => {
    expect(apply("一句|话", toggleQuote)).toBe("> 一句|话");
    expect(apply("> 一句|话", toggleQuote)).toBe("一句|话");
  });

  it("作用于选中的各行", () => {
    expect(apply("«甲\n乙»", toggleQuote)).toBe("«> 甲\n> 乙»");
    expect(apply("«> 甲\n> 乙»", toggleQuote)).toBe("«甲\n乙»");
  });
});

describe("有序 / 无序列表", () => {
  const ordered = (v: Parameters<typeof toggleList>[0]) => toggleList(v, true);
  const bullet = (v: Parameters<typeof toggleList>[0]) => toggleList(v, false);

  it("无序列表：加上，再按一次去掉", () => {
    expect(apply("买|菜", bullet)).toBe("- 买|菜");
    expect(apply("- 买|菜", bullet)).toBe("买|菜");
  });

  it("有序列表：选中的各行从 1 编号，再按一次去掉", () => {
    expect(apply("«甲\n乙\n丙»", ordered)).toBe("«1. 甲\n2. 乙\n3. 丙»");
    expect(apply("«1. 甲\n2. 乙\n3. 丙»", ordered)).toBe("«甲\n乙\n丙»");
  });

  it("在两种列表之间切换", () => {
    expect(apply("«- 甲\n- 乙»", ordered)).toBe("«1. 甲\n2. 乙»");
    expect(apply("«1. 甲\n2. 乙»", bullet)).toBe("«- 甲\n- 乙»");
  });

  it("任务框保留；去掉列表时连同任务框一起去掉", () => {
    expect(apply("- [ ] 买|菜", ordered)).toBe("1. [ ] 买|菜");
    expect(apply("- [x] 买|菜", bullet)).toBe("买|菜");
  });

  it("紧接在有序列表后面时接着编号", () => {
    expect(apply("1. 甲\n2. 乙\n丙|", ordered)).toBe("1. 甲\n2. 乙\n3. 丙|");
  });
});

describe("代码块", () => {
  it("用 ``` 把所在的行包起来，再按一次（光标在代码块里）去掉", () => {
    expect(apply("let a| = 1;", toggleCodeBlock)).toBe("```\nlet a| = 1;\n```");
    expect(apply("```\nlet a| = 1;\n```", toggleCodeBlock)).toBe("let a| = 1;");
  });

  it("包住选中的各行", () => {
    expect(apply("前\n«甲\n乙»\n后", toggleCodeBlock)).toBe("前\n```\n«甲\n乙»\n```\n后");
  });

  it("光标在行首、行末时仍在代码里", () => {
    expect(apply("|甲", toggleCodeBlock)).toBe("```\n|甲\n```");
    expect(apply("甲|", toggleCodeBlock)).toBe("```\n甲|\n```");
    expect(apply("»甲\n乙«", toggleCodeBlock)).toBe("```\n»甲\n乙«\n```");
  });

  it("空行上直接变成空代码块，光标放在里面", () => {
    expect(apply("前\n|\n后", toggleCodeBlock)).toBe("前\n```\n|\n```\n后");
  });

  it("带语言的代码块也能去掉", () => {
    expect(apply("```ts\nlet a| = 1;\n```\n后", toggleCodeBlock)).toBe("let a| = 1;\n后");
  });

  it("引用里：代码块放在引用里，``` 行带上 >", () => {
    expect(apply("> 一|行", toggleCodeBlock)).toBe("> ```\n> 一|行\n> ```");
    expect(apply("«> 甲\n> 乙»\n\n后", toggleCodeBlock)).toBe("> ```\n«> 甲\n> 乙»\n> ```\n\n后");
    // 懒续行（少了 >）写进代码块时补上 >，不然出了引用
    expect(apply("«> 甲\n乙»", toggleCodeBlock)).toBe("> ```\n«> 甲\n> 乙»\n> ```");
    expect(apply("> |", toggleCodeBlock)).toBe("> ```\n> |\n> ```");
  });

  it("列表项里：列表符号留在开头的 ``` 那一行，代码和结尾的 ``` 缩进到列表项的正文", () => {
    expect(apply("- 一|行\n- 乙", toggleCodeBlock)).toBe("- ```\n  一|行\n  ```\n- 乙");
    expect(apply("1. 一|行\n2. 乙", toggleCodeBlock)).toBe("1. ```\n   一|行\n   ```\n2. 乙");
    expect(apply("- 甲\n  - 乙|", toggleCodeBlock)).toBe("- 甲\n  - ```\n    乙|\n    ```");
    expect(apply("- [ ] 任|务", toggleCodeBlock)).toBe("- ```\n  [ ] 任|务\n  ```");
    // 列表项里的第二段
    expect(apply("- 甲\n\n  乙|", toggleCodeBlock)).toBe("- 甲\n\n  ```\n  乙|\n  ```");
    // 空的列表项
    expect(apply("- |", toggleCodeBlock)).toBe("- ```\n  |\n  ```");
  });

  it("引用里的列表、列表里的引用", () => {
    expect(apply("> - 一|行", toggleCodeBlock)).toBe("> - ```\n>   一|行\n>   ```");
    expect(apply("- > 一|行", toggleCodeBlock)).toBe("- > ```\n  > 一|行\n  > ```");
  });

  it("选中的几行不在同一个列表项里时整个包起来（列表也成了代码）", () => {
    expect(apply("«- 甲\n- 乙»", toggleCodeBlock)).toBe("```\n«- 甲\n- 乙»\n```");
    expect(apply("«> - 甲\n> - 乙»", toggleCodeBlock)).toBe("> ```\n«> - 甲\n> - 乙»\n> ```");
  });

  it("再按一次去掉：引用、列表项里的留下 > 和列表符号", () => {
    expect(apply("> ```\n> 一|行\n> ```", toggleCodeBlock)).toBe("> 一|行");
    expect(apply("- ```js\n  一|行\n  ```\n- 乙", toggleCodeBlock)).toBe("- 一|行\n- 乙");
    expect(apply("- ```\n  甲\n  乙|\n  ```", toggleCodeBlock)).toBe("- 甲\n  乙|");
    expect(apply("- 甲\n  - ```\n    乙|\n    ```", toggleCodeBlock)).toBe("- 甲\n  - 乙|");
    expect(apply("- ```|\n  ```", toggleCodeBlock)).toBe("- |");
    // 加上再去掉回到原样
    for (const doc of ["- 一|行\n- 乙", "> 一|行", "> - 一|行", "1. 一|行"]) {
      expect(apply(apply(doc, toggleCodeBlock), toggleCodeBlock)).toBe(doc);
    }
  });

  it("选中的各行里有完整的代码块时外面用更长的 ````，里面的 ``` 原样是代码", () => {
    expect(apply("«甲\n```\n代码\n```\n乙»", toggleCodeBlock)).toBe("````\n«甲\n```\n代码\n```\n乙»\n````");
    // 波浪线代码块里像 ``` 的行也算
    expect(apply("«前\n~~~\n```\n~~~\n后»", toggleCodeBlock)).toBe("````\n«前\n~~~\n```\n~~~\n后»\n````");
  });

  it("只选中了代码块的一部分时不做", () => {
    for (const doc of ["»甲\n```\n代«码\n```", "»甲\n- ```\n  代«码\n  ```", "```\n代«码\n```\n后»"]) {
      expect(exec(doc, toggleCodeBlock)).toEqual({ handled: true, text: doc });
    }
  });
});

describe("选择与删除", () => {
  it("Ctrl+D 选中当前词：英文按单词", () => {
    expect(apply("hello wo|rld", selectWord)).toBe("hello «world»");
  });

  it("Ctrl+D 选中当前词：中文按词（同双击）", () => {
    expect(apply("我们明|天去公园", selectWord)).toBe("我们«明天»去公园");
  });

  it("Ctrl+D 已经选中文字时不变", () => {
    expect(apply("he«llo» world", selectWord)).toBe("he«llo» world");
  });

  it("Ctrl+Shift+D 删除当前词", () => {
    expect(apply("hello wo|rld", deleteWord)).toBe("hello |");
    expect(apply("我们明|天去公园", deleteWord)).toBe("我们|去公园");
  });

  it("Ctrl+L 选中当前行，再按往下多选一行", () => {
    const once = apply("甲\n乙|乙\n丙", selectLine);
    expect(once).toBe("甲\n«乙乙»\n丙");
    expect(apply(once, selectLine)).toBe("甲\n«乙乙\n丙»");
  });
});

describe("插入表格（Ctrl+T）", () => {
  const TABLE = "|  |  |  |\n| --- | --- | --- |\n|  |  |  |";
  // 表格里有 |，不能用 testState 的记号（| 是光标），直接给出光标的位置
  const view = (doc: string, cursor: number, extra = [history()]) =>
    new TestView(parsedState({ doc, selection: EditorSelection.cursor(cursor), extensions: [markdownSupport(), extra] }));
  const insert = (doc: string, cursor: number) => {
    const v = view(doc, cursor);
    insertTable(v.asView);
    return { doc: v.state.doc.toString(), cursor: v.state.selection.main.head, v };
  };

  it("3 列、表头一行加一行内容的空表格，光标在表头的第一格", () => {
    const r = insert("", 0);
    expect(r.doc).toBe(TABLE);
    expect(r.cursor).toBe(2);
    const state = parsedState({ doc: r.doc, extensions: markdownSupport() });
    const [t] = tableBlocks(state);
    expect([t.model.header.length, t.model.rows.length]).toEqual([3, 1]);
  });

  it("空行上：放在这一行，和上面的文字空一行", () => {
    const r = insert("前面\n", 3);
    expect(r.doc).toBe(`前面\n\n${TABLE}`);
    expect(r.doc.slice(r.cursor - 2, r.cursor + 2)).toBe("|  |");
    expect(r.doc.lastIndexOf("\n", r.cursor)).toBe(3);
    // 空行上下都有字
    expect(insert("前面\n\n后面", 3).doc).toBe(`前面\n\n${TABLE}\n\n后面`);
  });

  it("有字的行：放在这一行下面，和上下的文字都空一行", () => {
    const r = insert("第一段\n第二段", 1);
    expect(r.doc).toBe(`第一段\n\n${TABLE}\n\n第二段`);
    expect(r.cursor).toBe("第一段\n\n".length + 2);
    expect(insert("最后一行", 2).doc).toBe(`最后一行\n\n${TABLE}`);
  });

  it("光标在表格里：放在这个表格下面", () => {
    const doc = "| a | b |\n|---|---|\n| 1 | 2 |\n\n后面";
    expect(insert(doc, 2).doc).toBe(`| a | b |\n|---|---|\n| 1 | 2 |\n\n${TABLE}\n\n后面`);
  });

  it("代码块里、只读的不插入；插入的可以撤销", () => {
    const code = "```\n代码\n```";
    expect(insert(code, 5).doc).toBe(code);
    // 列表项里代码块开头的那一行：光标在列表符号前面也不插（插在这一行下面就进了代码块）
    const inList = "- ```\n  代码\n  ```";
    expect(insert(inList, 0).doc).toBe(inList);
    const ro = view("正文", 1, [readOnly]);
    expect(insertTable(ro.asView)).toBe(true);
    expect(ro.state.doc.toString()).toBe("正文");
    const r = insert("正文", 2);
    undo(r.v.asView);
    expect(r.v.state.doc.toString()).toBe("正文");
  });
});
