import { join } from "node:path";
import { expect } from "playwright/test";
import { test } from "./fixtures";

test("保存 TFTP 根目录后保留运行配置并提示待重启", async ({
  adminPage: page,
  lab,
}) => {
  await page.goto("/qcl/settings?tab=tftp");
  const root = page.getByLabel("根目录", { exact: true });
  const active = await root.inputValue();
  const next = join(lab.root, "next");
  await root.fill(next);
  const response = page.waitForResponse(
    (res) =>
      res.url().endsWith("/api/v1/admin/tftp") &&
      res.request().method() === "PUT",
  );
  await page.getByRole("button", { name: "保存配置" }).click();
  const result = await response;
  expect(result.status()).toBe(200);
  expect(await result.json()).toMatchObject({
    restart_required: true,
    active_tftp: { root_dir: active },
    tftp: { root_dir: next },
  });
  const pending = page.getByText(/重启前不能执行 Reconcile/);
  await expect(pending).toBeVisible();
  await page.reload();
  await expect(root).toHaveValue(next);
  await expect(pending).toBeVisible();
});
