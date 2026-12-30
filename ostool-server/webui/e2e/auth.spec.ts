import { expect, type Page } from "playwright/test";
import { login, test } from "./fixtures";

async function logout(page: Page, menu: string) {
  await page.getByRole("button", { name: menu }).click();
  await page.getByRole("menuitem", { name: "退出登录" }).click();
}

test("会员登录后刷新仍有效，退出后个人中心需要重新登录", async ({
  page,
  lab,
  member,
}) => {
  await page.goto("/login");
  await login(page, lab, "login", member);
  await expect(page).toHaveURL(/\/account/);
  await page.reload();
  await logout(page, "用户菜单");
  await expect(page).toHaveURL("/");
  await page.goto("/account");
  await expect(page).toHaveURL(/\/login/);
});

test("后台拒绝普通会员，管理员登录后可返回原页面", async ({
  page,
  lab,
  member,
}) => {
  await page.goto("/qcl/boards");
  await expect(page).toHaveURL(/\/qcl\/login/);
  await login(page, lab, "admin_login", member);
  await expect(page.getByText("用户名、邮箱或密码不正确")).toBeVisible();
  await login(page, lab, "admin_login");
  await expect(page).toHaveURL(/\/qcl\/boards$/);
  await expect(page.getByText("新建开发板", { exact: true })).toBeVisible();
});

test("同一浏览器退出后台后，会员页面仍可刷新", async ({
  adminPage,
  context,
  lab,
  member,
}) => {
  const site = await context.newPage();
  await site.goto("/login");
  await login(site, lab, "login", member);
  await expect(site.getByRole("button", { name: "用户菜单" })).toBeVisible();
  await adminPage.reload();
  await logout(adminPage, "账号菜单");
  await expect(adminPage).toHaveURL("/qcl/login");
  await adminPage.goto("/qcl/boards");
  await expect(adminPage).toHaveURL(/\/qcl\/login/);
  await site.reload();
  await expect(site.getByRole("button", { name: "用户菜单" })).toBeVisible();
});
