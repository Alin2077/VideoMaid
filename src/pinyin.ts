import { pinyin } from "pinyin-pro";

const isCjk = (ch: string) => /[\u4e00-\u9fff]/.test(ch);
const isAlpha = (ch: string) => /[A-Za-z]/.test(ch);

/** 文件夹名在索引条上的分组字母：中文取拼音首字母，英文取自身大写，其余归 #。 */
export function initialOf(name: string): string {
  const first = name.trim().charAt(0);
  if (isAlpha(first)) return first.toUpperCase();
  if (isCjk(first)) {
    const py = pinyin(first, { pattern: "first", toneType: "none" });
    return (py.charAt(0) || "#").toUpperCase();
  }
  return "#";
}

/** 排序键：中文按全拼、英文按原串（小写）、其余排最后。 */
export function sortKey(name: string): string {
  const first = name.trim().charAt(0);
  if (isCjk(first)) return pinyin(name, { pattern: "pinyin", toneType: "none" });
  if (isAlpha(first)) return name.toLowerCase();
  return "~" + name;
}
