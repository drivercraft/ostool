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

test("设备身份冲突后清除凭据，显式打开新设备才能重新配置", async ({
  adminPage: page,
  lab,
}) => {
  const response = await page.request.post("/api/v1/admin/boards", {
    headers: { origin: lab.url, "x-ostool-surface": "admin" },
    data: {
      id: "device",
      board_type: "smoke-test",
      disabled: true,
      boot: { kind: "httpboot" },
      network_identity: { mac_address: "02:00:00:00:11:42" },
      power_management: {
        kind: "custom",
        power_on_cmd: "true",
        power_off_cmd: "true",
      },
    },
  });
  expect(response.status()).toBe(201);
  const board = await response.json();
  // Simulate a stale pair of reads. Writes and the conflict refresh hit the real server.
  const reads = /\/api\/v1\/admin\/boards\/device(?:\/device-connection)?$/;
  await page.route(reads, async (route) => {
    const response = await route.fetch();
    await route.fulfill({
      response,
      json: { ...(await response.json()), incarnation: "old" },
    });
  });
  await page.goto("/qcl/boards/device");
  const endpoint = page.getByLabel("设备 HTTP / HTTPS 地址", { exact: true });
  const token = page.getByLabel("设备独立凭据", { exact: true });
  const save = page.getByRole("button", { name: "保存设备认证" });
  await endpoint.fill("https://old.test");
  await token.fill("x".repeat(32));
  await page.unroute(reads);
  async function saveConnection() {
    const response = page.waitForResponse(
      (res) =>
        res.url().endsWith("/device-connection") &&
        res.request().method() === "PUT",
    );
    await save.click();
    return response;
  }
  const conflict = await saveConnection();
  expect(conflict.status()).toBe(409);
  expect((await conflict.json()).code).toBe("board_incarnation_conflict");
  await expect(token).toHaveValue("");
  await expect(endpoint).toHaveValue("https://old.test");
  await expect(save).toBeDisabled();
  await expect(
    page.getByText("原设备已被替换。打开新设备将放弃旧草稿。"),
  ).toBeVisible();
  await page
    .getByRole("alert")
    .filter({ hasText: "凭据已清除" })
    .getByRole("button", { name: "打开新设备" })
    .click();
  await expect(endpoint).toHaveValue("");
  await endpoint.fill("https://new.test");
  const result = await saveConnection();
  expect(result.status()).toBe(200);
  expect(result.request().postDataJSON()).toEqual({
    endpoint: "https://new.test",
    ca_pem: null,
    expected_incarnation: board.incarnation,
  });
});
