import { expect, it } from "vitest";
import { queryFilter, updateListQuery } from "./list-query";

it("reads recognized statuses and ignores unsupported query values", () => {
  const allowed = ["pending", "approved", "rejected"];
  expect(
    queryFilter(new URLSearchParams("status=pending"), "status", allowed),
  ).toBe("pending");
  expect(
    queryFilter(new URLSearchParams("status=unknown"), "status", allowed),
  ).toBe("");
  expect(queryFilter(new URLSearchParams(), "status", allowed)).toBe("");
});

it("updates a status while preserving other filters and encoding", () => {
  const query = new URLSearchParams({
    board: "板卡 A/1",
    user: "user+test@example.org",
    status: "active",
  });
  const next = updateListQuery(query, { status: "cancelled" });
  expect(next.get("status")).toBe("cancelled");
  expect(next.get("board")).toBe("板卡 A/1");
  expect(next.get("user")).toBe("user+test@example.org");
  expect(query.get("status")).toBe("active");
});

it("resets related filters atomically and retains unrelated parameters", () => {
  const next = updateListQuery(
    new URLSearchParams("user=one&board=two&status=active&other=keep"),
    { user: "", board: "", status: "" },
  );
  expect(next.toString()).toBe("other=keep");
});
