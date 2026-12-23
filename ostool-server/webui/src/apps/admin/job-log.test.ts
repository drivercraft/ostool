import { expect, it } from "vitest";
import { JobLog } from "./job-log";

const encoder = new TextEncoder();

function parseJobLog(text: string) {
  return new JobLog().append({ start: 0, bytes: encoder.encode(text) })[0];
}

it("renders the boot log prefix and message in color and exports plain text", () => {
  const { parts, text } = parseJobLog(
    "\x1b[37m[ 43.830194 0 \x1b[37max_runtime::bootstrap:99] " +
      "\x1b[32mLogging is enabled.\x1b[m\x1b[m\r\n" +
      "\x1b[1;33m启动完成\x1b[0m\tC:\\boot\\\r\n",
  );
  expect(parts.map(({ style }) => style.color)).toEqual([
    "#eeeeee",
    "#eeeeee",
    "#4ade80",
    undefined,
    "#facc15",
    undefined,
  ]);
  expect(parts[4].style.fontWeight).toBe("bold");
  expect(parts[5].style.fontWeight).toBeUndefined();
  expect(text).toBe(
    "[ 43.830194 0 ax_runtime::bootstrap:99] Logging is enabled.\r\n" +
      "启动完成\tC:\\boot\\\r\n",
  );
});

it("hides partial codes and renders indexed and RGB colors on the next snapshot", () => {
  expect(parseJobLog("OK\x1b[38;5;").text).toBe("OK");
  const { parts } = parseJobLog("OK\x1b[38;5;196;48;2;1;2;3m!\x1b[m");
  expect(parts[1].style).toMatchObject({
    color: "#ff0000",
    backgroundColor: "#010203",
  });
});

it("drops terminal commands and preserves literal text", () => {
  const { text } = parseJobLog("\x1b]0;title\x07\x1b[2K<img> & memory\n");
  expect(text).toBe("<img> & memory\n");
});

it("preserves UTF-8, split controls and colors across byte reads", () => {
  const log = new JobLog();
  const input = encoder.encode("\x1b[32m启动\x1b]0;title\x1b\\完成\x1b[m!\n");
  let blocks = log.append({ start: 0, bytes: input.slice(0, 1) });
  for (let i = 1; i < input.length; i++) {
    blocks = log.append({ start: log.offset, bytes: input.slice(i, i + 1) });
  }
  expect(log.offset).toBe(input.length);
  expect(blocks[0].text).toBe("启动完成!\n");
  expect(blocks[0].parts[3].style.color).toBe("#4ade80");
  expect(blocks[0].parts[4].style.color).toBeUndefined();
});

it("resets stale colors and partial sequences after a gap", () => {
  const log = new JobLog();
  log.append({ start: 0, bytes: encoder.encode("\x1b[31mold\x1b[3") });
  const [block] = log.append({
    start: 100,
    bytes: encoder.encode(";5mnew 12ms"),
  });
  expect(block.text).toBe("new 12ms");
  expect(block.parts[0].style.color).toBeUndefined();
  expect(log.offset).toBe(111);
  const [utf8] = log.append({
    start: 200,
    bytes: encoder.encode("中memory").slice(1),
  });
  expect(utf8.text).toBe("memory");
});

it.each(["32m wait", "m is unknown", "512mib", "12ms", "256MB"])(
  "preserves real text after a gap or a local clip: %s",
  (text) => {
    const log = new JobLog();
    const [block] = log.append({ start: 17, bytes: encoder.encode(text) });
    expect(block.text).toBe(text);
    expect(block.parts.map((part) => part.value).join("")).toBe(text);
    const local = new JobLog();
    local.append({
      start: 0,
      bytes: encoder.encode(("!" + text).padEnd(256 * 1024)),
    });
    const [head] = local.append({
      start: local.offset,
      bytes: encoder.encode("x"),
    });
    expect(head.text.startsWith(text)).toBe(true);
  },
);

it("keeps unchanged blocks and clips only the expired byte range", () => {
  const log = new JobLog();
  const input = encoder.encode("\x1b[32m" + "x".repeat(256 * 1024 - 5));
  const before = log.append({ start: 0, bytes: input });
  const after = log.append({ start: log.offset, bytes: encoder.encode("ab") });
  expect(after[0].start).toBe(2);
  expect(after[1]).toBe(before[1]);
  expect(before[0].start).toBe(0);
  expect(after[after.length - 1].parts[0].style.color).toBe("#4ade80");
  expect(after.map((b) => b.text).join("")).toBe(
    "x".repeat(256 * 1024 - 5) + "ab",
  );
  for (let i = 0; i < 3; i++) {
    const [head] = log.append({
      start: log.offset,
      bytes: encoder.encode("y"),
    });
    expect(head.text.startsWith("x")).toBe(true);
  }
});
