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

async function createDevice(page: Page, origin: string) {
  const response = await page.request.post("/api/v1/admin/boards", {
    headers: { origin, "x-ostool-surface": "admin" },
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
  return response.json();
}

test("设备身份冲突后清除凭据，显式打开新设备才能重新配置", async ({
  adminPage: page,
  lab,
}) => {
  const board = await createDevice(page, lab.url);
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

test("删除认证后复查失败只能重读，确认删除后可重新创建", async ({
  adminPage: page,
  lab,
}) => {
  const board = await createDevice(page, lab.url);
  const path = "/api/v1/admin/boards/device/device-connection";
  let failReads = false;
  let deletes = 0;
  await page.route(
    /\/api\/v1\/admin\/boards\/device\/device-connection(?:\?.*)?$/,
    async (route) => {
      const method = route.request().method();
      if (method === "DELETE") {
        deletes++;
        failReads = true;
      }
      if (method === "GET" && failReads) {
        await route.fulfill({ status: 503, json: { message: "暂不可用" } });
      } else await route.continue();
    },
  );
  await page.goto("/qcl/boards/device");
  const endpoint = page.getByLabel("设备 HTTP / HTTPS 地址", { exact: true });
  const token = page.getByLabel("设备独立凭据", { exact: true });
  const save = page.getByRole("button", { name: "保存设备认证" });
  async function put(value: string) {
    await endpoint.fill(value);
    const response = page.waitForResponse(
      (res) => res.url().endsWith(path) && res.request().method() === "PUT",
    );
    await save.click();
    const result = await response;
    expect(result.status()).toBe(200);
    return result.request().postDataJSON();
  }
  await put("https://first.test");
  const remove = page.getByRole("button", { name: "移除设备认证" });
  await expect(remove).toBeEnabled();
  await token.fill("x".repeat(32));
  await remove.click();
  await page.getByRole("button", { name: "确认", exact: true }).click();
  const warning = page
    .getByRole("alert")
    .filter({ hasText: "已删除，状态待确认" });
  await expect(warning).toBeVisible();
  await expect(token).toHaveValue("");
  await expect(save).toBeDisabled();
  failReads = false;
  await warning.getByRole("button", { name: "重试读取" }).click();
  await expect(warning).toHaveCount(0);
  expect(await put("https://second.test")).toEqual({
    endpoint: "https://second.test",
    ca_pem: null,
    expected_incarnation: board.incarnation,
  });
  expect(deletes).toBe(1);
});

test("设备文档发布后跨标签更新保留草稿、焦点与滚动位置", async ({
  adminPage: page,
  context,
}) => {
  await createBoard(page);
  const requests: string[] = [];
  let summaries = 0;
  page.on("request", (request) => {
    if (request.url().endsWith("/api/v1/admin/device-documents/board-a"))
      requests.push(request.method());
    if (request.url().endsWith("/api/v1/site/device-documents")) summaries++;
  });
  await page.setViewportSize({ width: 1280, height: 550 });
  // The detail editor is lazy-loaded. Make its first GET precede the snapshot.
  const firstDetail = page.waitForResponse(
    "**/api/v1/admin/device-documents/board-a",
  );
  await page.route(
    /\/api\/v1\/admin\/events\?.*device_documents/,
    async (route) => {
      await firstDetail;
      await route.continue();
    },
    { times: 1 },
  );
  await page.goto("/qcl/device-documents/board-a");
  const title = page.getByLabel("公开标题", { exact: true });
  await title.fill("开发板说明");
  await expect.poll(() => requests).toEqual(["GET", "GET"]);
  await expect.poll(() => summaries).toBe(2);
  requests.length = 0;
  summaries = 0;
  const publish = page.getByRole("button", { name: "保存并发布" });
  await publish.click();
  await expect.poll(() => requests).toEqual(["PUT", "GET"]);
  const peer = await context.newPage();
  await peer.goto(page.url());
  const other = peer.getByLabel("公开标题", { exact: true });
  await expect(other).toHaveValue("开发板说明");
  expect(summaries).toBe(1);
  const details = page.getByLabel("详细介绍", { exact: true });
  await details.fill("本地未发布的介绍");
  await details.evaluate((input) => input.scrollIntoView({ block: "center" }));
  const scrollTop = () =>
    details.evaluate((input) => {
      for (let el = input.parentElement; el; el = el.parentElement)
        if (el.scrollTop > 0) return el.scrollTop;
      return 0;
    });
  await expect.poll(scrollTop).toBeGreaterThan(0);
  // Scroll anchoring compensates for the new conflict banner above the draft.
  const top = await details.evaluate((el) => el.getBoundingClientRect().top);
  await other.fill("另一个标签页发布的标题");
  await peer.getByRole("button", { name: "保存并发布" }).click();
  const reload = page.getByRole("button", { name: "载入最新文档" });
  await expect(reload).toBeVisible();
  expect(requests).toEqual(["PUT", "GET", "GET"]);
  expect(summaries).toBe(2);
  await expect(details).toHaveValue("本地未发布的介绍");
  await expect(details).toBeFocused();
  expect(await scrollTop()).toBeGreaterThan(0);
  expect(
    await details.evaluate((el) => el.getBoundingClientRect().top),
  ).toBeCloseTo(top, 0);
  await expect(publish).toBeDisabled();
  await reload.click();
  await expect(title).toHaveValue("另一个标签页发布的标题");
});
