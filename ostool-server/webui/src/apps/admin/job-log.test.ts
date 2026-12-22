import { expect, it } from "vitest";
import { parseJobLog } from "./job-log";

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
