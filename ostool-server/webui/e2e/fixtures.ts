import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { expect, test as base, type Page } from "playwright/test";

const admin = "admin@example.test";
const member = "member@example.test";
type Lab = { root: string; url: string; password: string; db: DatabaseSync };

async function loopbackAddress() {
  const server = createServer().listen(0, "127.0.0.1");
  await once(server, "listening");
  const addr = server.address();
  server.close();
  await once(server, "close");
  if (!addr || typeof addr === "string") throw new Error("missing TCP address");
  return `127.0.0.1:${addr.port}`;
}

export const test = base.extend<{ lab: Lab; member: string; adminPage: Page }>({
  lab: async ({}, use) => {
    const binary = resolve(
      process.env.OSTOOL_TEST_SERVER_BIN ?? "../../target/debug/ostool-server",
    );
    const address = await loopbackAddress();
    const url = `http://${address}`;
    const password = randomBytes(18).toString("hex") + "Aa1!";
    const root = await mkdtemp(join(tmpdir(), "ostool-webui-"));
    // Neither a developer's .env nor the CI PostgreSQL URL belongs in this process.
    const child = spawn(binary, [], {
      cwd: root,
      stdio: ["ignore", "ignore", "inherit"],
      env: {
        PATH: process.env.PATH,
        OSTOOL_EDITION: "public",
        OSTOOL_LISTEN_ADDR: address,
        OSTOOL_PUBLIC_BASE_URL: url,
        OSTOOL_DATA_DIR: root,
        OSTOOL_ADMIN_USERNAME: "e2e_admin",
        OSTOOL_ADMIN_EMAIL: admin,
        OSTOOL_ADMIN_PASSWORD: password,
        OSTOOL_MFA_ENCRYPTION_KEY: randomBytes(32).toString("base64"),
      },
    });
    let db: DatabaseSync | undefined;
    try {
      await once(child, "spawn");
      await expect
        .poll(
          async () => {
            if (child.exitCode !== null)
              throw new Error(`ostool-server exited with ${child.exitCode}`);
            return fetch(url + "/api/v1/auth/config").then(
              (r) => r.ok,
              () => false,
            );
          },
          { timeout: 15_000 },
        )
        .toBe(true);
      db = new DatabaseSync(join(root, "ostool.sqlite3"), { timeout: 5000 });
      await use({ root, url, password, db });
    } finally {
      db?.close();
      if (child.kill()) await once(child, "exit");
      await rm(root, { recursive: true, force: true });
    }
  },
  baseURL: async ({ lab }, use) => use(lab.url),
  member: async ({ lab, request }, use) => {
    const { site } = await (await request.get("/api/v1/auth/config")).json();
    const { id } = await (
      await request.get("/api/v1/auth/captcha?action=register")
    ).json();
    const response = await request.post("/api/v1/auth/register", {
      headers: { origin: lab.url },
      data: {
        email: member,
        username: "e2e_member",
        password: lab.password,
        legal: {
          accepted: true,
          terms_version: site.terms_version,
          privacy_version: site.privacy_version,
        },
        verification: {
          captcha_id: id,
          captcha_code: answer(lab, id, "register"),
        },
      },
    });
    expect(response.status(), await response.text()).toBe(201);
    await use(member);
  },
  adminPage: async ({ lab, page }, use) => {
    await page.goto("/qcl/login");
    await login(page, lab, "admin_login");
    await expect(page.getByRole("button", { name: "账号菜单" })).toBeVisible();
    await use(page);
  },
});

// Match tests/support/security.rs: set a known answer only in this test's
// temporary SQLite database. The server still checks the action and client.
function answer({ db }: Lab, id: string, action: string) {
  const code = "AB29Q";
  const purpose = `captcha:${action}`;
  const hash = createHash("sha256")
    .update(`ostool:${purpose}:${id}:${code}`)
    .digest("hex");
  const result = db
    .prepare(
      "UPDATE security_challenges SET secret_hash=? WHERE id=? AND purpose=?",
    )
    .run(hash, Buffer.from(id.replace(/-/g, ""), "hex"), purpose);
  expect(result.changes).toBe(1);
  return code;
}

export async function login(
  page: Page,
  lab: Lab,
  action: "login" | "admin_login",
  email = admin,
) {
  await page.getByPlaceholder("输入用户名或邮箱").fill(email);
  await page.getByPlaceholder("输入登录密码").fill(lab.password);
  const id = await page
    .locator("[data-captcha-id]")
    .getAttribute("data-captcha-id");
  if (!id) throw new Error("missing login challenge");
  await page
    .getByLabel("图形验证码", { exact: true })
    .fill(answer(lab, id, action));
  await page.getByRole("checkbox", { name: /我已阅读并同意/ }).check();
  await page.getByRole("button", { name: "登录", exact: true }).click();
}
