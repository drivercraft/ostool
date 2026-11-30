import { expect, it } from "vitest";
import { durationWarning, requestTimeError } from "./auto-approval";

const policy = {
  min_available_minutes: 30,
  max_duration_minutes: 480,
  max_concurrent_sessions: 2,
  board_types: [],
};
it("warns outside the inclusive automatic approval duration, including fractional minutes", () => {
  for (const minutes of [30, 60, 480]) {
    expect(durationWarning(0, minutes * 60000, policy)).toBeNull();
  }
  for (const minutes of [29.999, 480.001]) {
    expect(durationWarning(0, minutes * 60000, policy)).toContain("转人工审核");
  }
});
it("respects customized roles and leaves invalid times to form validation", () => {
  expect(
    durationWarning(0, 20 * 60000, { ...policy, min_available_minutes: 10 }),
  ).toBeNull();
  for (const [start, end] of [
    [NaN, 1],
    [0, Infinity],
    [1, 0],
    [1, 1],
  ]) {
    expect(durationWarning(start, end, policy)).toBeNull();
  }
});

it("rejects backdated application windows even when their total duration reaches the approval minimum", () => {
  const now = 1_800_000_000_000;
  expect(requestTimeError(now - 29 * 60000, now + 60000, now)).toContain(
    "开始时间已过",
  );
  expect(requestTimeError(now, now + 30 * 60000, now)).toBeNull();
  expect(requestTimeError(now, now + 30 * 60000, now + 1)).toContain(
    "开始时间已过",
  );
  expect(requestTimeError(now + 60000, now + 31 * 60000, now)).toBeNull();
});
it("rejects invalid and reversed application times before duration confirmation", () => {
  for (const [start, end] of [
    [NaN, 1],
    [0, Infinity],
    [1, 0],
    [1, 1],
  ]) {
    expect(requestTimeError(start, end, 0)).toBe("请选择有效的起止时间");
  }
});
