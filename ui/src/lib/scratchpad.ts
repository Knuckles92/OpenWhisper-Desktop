import type { ScratchpadInput } from "./ipc";

// Textarea selections, like Qt text cursors, are indexed by UTF-16 code unit.
export function addInput(text: string, start: number, end: number, inputs: ScratchpadInput[]) {
  for (const input of inputs) {
    let words = input.text.trim();
    if (!words) continue;
    if (!input.insert) {
      const gap = !text.trim() ? "" : text.endsWith("\n") ? "\n" : "\n\n";
      text += gap + words;
      continue;
    }
    const before = text.slice(0, start);
    const after = text.slice(end);
    if (before && !/[\s([{"'“‘/—-]$/u.test(before) && !/^[.,;:!?)\]}%…'"’”]/u.test(words)) {
      words = " " + words;
    }
    if (/^[\p{L}\p{N}]/u.test(after)) words += " ";
    text = before + words + after;
    start = end = before.length + words.length;
  }
  return { text, start, end };
}

export function transformRange(text: string, start: number, end: number) {
  if (start === end) return { start: 0, end: text.length, input: text };
  return { start, end, input: text.slice(start, end) };
}
