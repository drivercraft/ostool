import { expect, type Page } from "playwright/test";
import { test } from "./fixtures";

async function createBoard(page: Page) {
  await page.goto("/qcl/boards");
  await page.getByRole("link", { name: "新建开发板" }).click();
  await page
    .getByRole("textbox", { name: "板型", exact: true })
    .fill("smoke-test");
  await page.getByLabel("ID", { exact: true }).fill("board-a");
  await page.getByRole("switch", { name: "禁用开发板" }).check();
  await page.getByLabel("上电命令", { exact: true }).fill("true");
  await page.getByLabel("下电命令", { exact: true }).fill("true");
  await page.getByRole("button", { name: "保存开发板" }).click();
  await expect(page).toHaveURL("/qcl/boards/board-a");
}

test("保存开发板后可以复制配置并继续新建", async ({ adminPage: page }) => {
  await createBoard(page);
  await page.getByRole("button", { name: "复制已有数据" }).click();
  await page.getByRole("button", { name: "复制并新建" }).click();
  await expect(page).toHaveURL(/\/boards\/new\?copy=board-a$/);
  await expect(page.getByLabel("板型", { exact: true })).toHaveValue(
    "smoke-test",
  );
  const id = page.getByLabel("ID", { exact: true });
  await expect(id).toHaveValue("");
  await id.fill("board-b");
  await page.getByRole("button", { name: "保存开发板" }).click();
  await expect(page).toHaveURL("/qcl/boards/board-b");
});

test("另一标签页保存时保留草稿和焦点，禁止覆盖新版本", async ({
  adminPage: page,
  context,
}) => {
  await createBoard(page);
  const peer = await context.newPage();
  await peer.goto(page.url());
  const notes = page.getByLabel("备注", { exact: true });
  await notes.fill("本地草稿");
  await peer.getByLabel("备注", { exact: true }).fill("另一页的修改");
  await peer.getByRole("button", { name: "保存开发板" }).click();

  const reload = page.getByRole("button", { name: "载入最新配置" });
  await expect(reload).toBeVisible();
  await expect(notes).toHaveValue("本地草稿");
  await expect(notes).toBeFocused();
  await expect(page.getByRole("button", { name: "保存开发板" })).toBeDisabled();
  await reload.click();
  await expect(notes).toHaveValue("另一页的修改");
});
