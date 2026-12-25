import { describe, expect, it } from "vitest";

import { formatDateTime, formatLeaseRemaining } from "./time";

it("formats list timestamps in local time and leaves unknown dates blank", () => {
  expect(formatDateTime("2026-04-02T13:05:06")).toBe("2026/04/02 13:05:06");
  expect(formatDateTime(null)).toBe("—");
  expect(formatDateTime("invalid")).toBe("—");
});

describe("formatLeaseRemaining", () => {
  it("formats future lease in minutes", () => {
    const result = formatLeaseRemaining(
      "2026-01-01T00:05:30Z",
      new Date("2026-01-01T00:00:00Z"),
    );
    expect(result).toBe("5分 30秒");
  });

  it("returns expired for past timestamps", () => {
    expect(
      formatLeaseRemaining(
        "2026-01-01T00:00:00Z",
        new Date("2026-01-01T00:01:00Z"),
      ),
    ).toBe("已过期");
  });
});
