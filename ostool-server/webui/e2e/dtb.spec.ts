import { expect } from "playwright/test";
import { test } from "./fixtures";

test("多标签页下上传、重命名和删除 DTB", async ({
  adminPage: page,
  context,
}) => {
  const peer = await context.newPage();
  await peer.goto("/qcl/dtbs");
  await expect(peer.getByRole("button", { name: "上传 DTB" })).toBeVisible();
  await page.goto("/qcl/dtbs");
  await page.getByRole("button", { name: "上传 DTB" }).click();
  await page.getByLabel("文件", { exact: true }).setInputFiles({
    name: "board.dtb",
    mimeType: "application/octet-stream",
    buffer: Buffer.from("test-dtb"),
  });
  await page.getByRole("button", { name: "上传", exact: true }).click();
  await expect(peer.getByText("board.dtb", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "修改", exact: true }).click();
  await page.getByLabel("文件名", { exact: true }).fill("updated.dtb");
  await page.getByRole("button", { name: "保存修改" }).click();
  const updated = peer.getByText("updated.dtb", { exact: true });
  await expect(updated).toBeVisible();
  await page.getByRole("button", { name: "更多", exact: true }).click();
  await page.getByRole("menuitem", { name: "删除" }).click();
  await page.getByRole("button", { name: "确认", exact: true }).click();
  await expect(updated).toHaveCount(0);
});
