import { afterEach, describe, expect, it, vi } from "vitest";
import { pageEvents } from "./events";
import { api } from "@/api/resources";
import { refreshAuth, ApiRequestError } from "@/api/transport/http";

class UploadRequest {
  static requests: UploadRequest[] = [];
  upload = {
    onprogress: undefined as ((event: ProgressEvent) => void) | undefined,
  };
  open = vi.fn();
  setRequestHeader = vi.fn();
  getResponseHeader = () => "application/json";
  send = vi.fn();
  abort = vi.fn(() => {
    this.onabort?.();
    this.onloadend?.();
  });
  onabort?: () => void;
  onloadend?: () => void;
  withCredentials = false;
  status = 200;
  statusText = "OK";
  responseText = "";
  onload?: () => void;
  onerror?: () => void;
  constructor() {
    UploadRequest.requests.push(this);
  }
  complete(status: number, body: unknown) {
    this.status = status;
    this.responseText = JSON.stringify(body);
    this.onload?.();
    this.onloadend?.();
  }
}

describe("api client", () => {
  it("sends the accepted parent identity for new documents and credential writes", async () => {
    const fetch = vi.fn(async (_path: string, _options: RequestInit) =>
      Response.json({}),
    );
    vi.stubGlobal("fetch", fetch);
    const document = {
      title: "first",
      summary: "",
      description: "",
      image_url: "",
      highlights: [],
      specifications: [],
    };
    await api.saveDeviceDocument("demo", 0, "A", document);
    await api.saveDeviceConnection("demo", {
      endpoint: "https://demo",
      expected_incarnation: "A",
    });
    await api.removeDeviceConnection("demo", 3, "A");
    const [publish, create, remove] = fetch.mock.calls;
    expect(JSON.parse(String(publish[1].body))).toEqual({
      expected_incarnation: "A",
      revision: 0,
      document,
    });
    expect(JSON.parse(String(create[1].body))).toEqual({
      endpoint: "https://demo",
      expected_incarnation: "A",
    });
    expect(remove[1].method).toBe("DELETE");
    expect(remove[0]).toBe(
      "/api/v1/admin/boards/demo/device-connection?expected_revision=3&expected_incarnation=A",
    );
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("publishes explicit invalidations for live task cancellation", async () => {
    const refresh = vi.spyOn(pageEvents(), "refresh");
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(new Response(null, { status: 204 }))),
    );
    await api.cancelJob("job-1");
    expect(refresh.mock.calls).toEqual([[["live"]]]);
    refresh.mockRestore();
  });

  it("preserves terminal colors for the job log viewer", async () => {
    const raw =
      "\x1b[37m[ 43.830194 0 \x1b[37max_runtime::bootstrap:99] " +
      "\x1b[32mLogging is enabled.\x1b[m\x1b[m\r\n" +
      "\x1b[1;33m启动完成\x1b[0m\tC:\\boot\\\r\n";
    const fetch = vi
      .fn()
      .mockResolvedValue(
        new Response(raw, { headers: { "x-log-offset": "15" } }),
      );
    vi.stubGlobal("fetch", fetch);
    const { start, bytes } = await api.jobLog(
      "one",
      10,
      new AbortController().signal,
    );
    expect(fetch.mock.calls[0][0]).toBe("/api/v1/jobs/one/log?offset=10");
    expect(start).toBe(15);
    expect(new TextDecoder().decode(bytes)).toBe(raw);
  });

  it("submits a power test outside Studio when session storage is blocked", async () => {
    vi.stubGlobal("sessionStorage", {
      getItem() {
        throw new DOMException("blocked", "SecurityError");
      },
    });
    const fetch = vi
      .fn()
      .mockResolvedValue(
        Response.json(
          { id: "test", action: "off", state: "running" },
          { status: 202 },
        ),
      );
    vi.stubGlobal("fetch", fetch);
    const request = {
      request_id: "test",
      action: "off",
      power_management: { kind: "qemu", virtual_device_id: "local" },
    } as const;
    await api.powerAction(request);
    expect(fetch).toHaveBeenCalledTimes(1);
    const [path, options] = fetch.mock.calls[0];
    expect(path).toBe("/api/v1/admin/power-actions");
    expect(JSON.parse(options.body)).toEqual(request);
  });

  it("omits Studio auth header when session storage is blocked in Studio", async () => {
    const meta = document.createElement("meta");
    meta.setAttribute("name", "ostool-studio");
    document.head.appendChild(meta);
    try {
      vi.resetModules();
      vi.stubGlobal("sessionStorage", {
        getItem() {
          throw new DOMException("blocked", "SecurityError");
        },
      });
      const { isStudio, studioHeaders } = await import("./studio");
      expect(isStudio).toBe(true);
      const headers = studioHeaders();
      expect(headers.has("authorization")).toBe(false);
    } finally {
      meta.remove();
      vi.resetModules();
    }
  });
  it("prechecks registration email without submitting account credentials", async () => {
    const fetch = vi
      .fn()
      .mockResolvedValue(
        new Response(JSON.stringify({ verified: true }), { status: 200 }),
      );
    vi.stubGlobal("fetch", fetch);
    await expect(
      api.verifyRegistrationEmail("member@example.test", "challenge", "123456"),
    ).resolves.toEqual({ verified: true });
    const [path, options] = fetch.mock.calls[0];
    expect(path).toBe("/api/v1/auth/registration-email/verify");
    expect(options.method).toBe("POST");
    expect(JSON.parse(options.body)).toEqual({
      email: "member@example.test",
      challenge_id: "challenge",
      code: "123456",
    });
  });
  it("exposes server retry-after for registration resend cooldowns", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValue(
          new Response(
            JSON.stringify({ code: "rate_limited", message: "wait" }),
            { status: 429, headers: { "Retry-After": "90" } },
          ),
        ),
    );
    await expect(
      api.emailCode("member@example.test", "register", {}),
    ).rejects.toMatchObject({ status: 429, retryAfterSeconds: 90 });
  });
  it("loads and verifies configuration challenges only through administrator endpoints", async () => {
    const id = "00000000-0000-4000-8000-000000000001";
    const challenge = {
      id,
      action: "configuration_test",
      provider: "image",
      image_data_url: "data:image/png;base64,iVBORw==",
      expires_in: 120,
    };
    const fetch = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(JSON.stringify(challenge), { status: 200 }),
      )
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ verified: true }), { status: 200 }),
      );
    vi.stubGlobal("fetch", fetch);
    await expect(api.configurationCaptcha()).resolves.toEqual(challenge);
    await api.verifyConfigurationCaptcha({
      captcha_id: id,
      captcha_code: "AB29Q",
    });
    expect(fetch.mock.calls[0][0]).toBe(
      "/api/v1/admin/account-settings/captcha",
    );
    expect(fetch.mock.calls[1][0]).toBe(
      "/api/v1/admin/account-settings/captcha/verify",
    );
    expect(JSON.parse(fetch.mock.calls[1][1].body)).toEqual({
      captcha_id: id,
      captcha_code: "AB29Q",
    });
  });
  it("rejects a challenge for another purpose before presenting it", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        new Response(
          JSON.stringify({
            id: "00000000-0000-4000-8000-000000000001",
            action: "password_reset",
            provider: "image",
            image_data_url: "data:image/png;base64,iVBORw==",
            expires_in: 120,
          }),
          { status: 200 },
        ),
      ),
    );
    await expect(api.captcha("registration_email")).rejects.toThrow(
      "人机验证配置无效",
    );
  });
  it("distinguishes an invalid Cloudflare configuration from a wrong CAPTCHA answer", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        new Response(
          JSON.stringify({
            code: "captcha_configuration_invalid",
            message: "unavailable",
          }),
          { status: 503 },
        ),
      ),
    );
    await expect(
      api.verifyConfigurationCaptcha({
        captcha_id: "proof",
        captcha_code: "token",
      }),
    ).rejects.toMatchObject({
      code: "captcha_configuration_invalid",
      status: 503,
      message: expect.stringContaining("Site Key 和 Secret Key"),
    });
  });
  it("preserves the login on refresh outages and clears it only after confirmed rejection", async () => {
    window.history.replaceState({}, "", "/qcl/overview");
    const key = "ostool.admin.session-state";
    localStorage.setItem(key, "signed-in");
    const fetch = vi
      .fn()
      .mockResolvedValueOnce(new Response(null, { status: 503 }))
      .mockRejectedValueOnce(new TypeError("network interrupted"))
      .mockResolvedValueOnce(new Response(null, { status: 200 }))
      .mockResolvedValueOnce(new Response(null, { status: 401 }));
    vi.stubGlobal("fetch", fetch);
    await expect(refreshAuth()).rejects.toMatchObject({ status: 503 });
    expect(localStorage.getItem(key)).toBe("signed-in");
    await expect(refreshAuth()).rejects.toThrow("network interrupted");
    expect(localStorage.getItem(key)).toBe("signed-in");
    await expect(refreshAuth()).resolves.toBeUndefined();
    expect(localStorage.getItem(key)).toBe("signed-in");
    await expect(refreshAuth()).rejects.toBeInstanceOf(ApiRequestError);
    expect(localStorage.getItem(key)).toBeNull();
    window.history.replaceState({}, "", "/");
  });
  it("accepts an empty 202 response when deleting a session", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        new Response(null, {
          status: 202,
        }),
      ),
    );

    await expect(api.deleteSession("demo-session")).resolves.toBeUndefined();
  });

  it("keeps normal deletion compatible and requests forced cleanup only when explicitly selected", async () => {
    const fetch = vi
      .fn()
      .mockResolvedValue(new Response(null, { status: 204 }));
    vi.stubGlobal("fetch", fetch);
    await api.deleteSession("stuck/id", true);
    await api.deleteBoard("board/id", true, 3, "incarnation");
    await api.deleteSession("normal");
    expect(fetch).toHaveBeenNthCalledWith(
      1,
      "/api/v1/admin/sessions/stuck%2Fid?force=true",
      expect.objectContaining({ method: "DELETE" }),
    );
    expect(fetch).toHaveBeenNthCalledWith(
      2,
      "/api/v1/admin/boards/board%2Fid?force=true&expected_revision=3&expected_incarnation=incarnation",
      expect.objectContaining({ method: "DELETE" }),
    );
    expect(fetch).toHaveBeenNthCalledWith(
      3,
      "/api/v1/admin/sessions/normal",
      expect.objectContaining({ method: "DELETE" }),
    );
  });

  it("reports admin errors directly without opening identity confirmation", async () => {
    window.history.replaceState({}, "", "/qcl/overview");
    const verify = vi.fn();
    window.addEventListener("ostool:step-up", verify);
    const fetch = vi
      .fn()
      .mockResolvedValue(
        Response.json(
          { code: "reauth_required", message: "verification rejected" },
          { status: 403 },
        ),
      );
    vi.stubGlobal("fetch", fetch);
    try {
      await expect(api.deleteSession("demo-session")).rejects.toMatchObject({
        code: "reauth_required",
        status: 403,
      });
      expect(verify).not.toHaveBeenCalled();
      expect(fetch).toHaveBeenCalledTimes(1);
    } finally {
      window.removeEventListener("ostool:step-up", verify);
      window.history.replaceState({}, "", "/");
    }
  });

  it("deletes a loader image using its encoded digest path", async () => {
    const fetch = vi
      .fn()
      .mockResolvedValue(new Response(null, { status: 204 }));
    vi.stubGlobal("fetch", fetch);

    await expect(
      api.deleteLoaderImage("digest/value"),
    ).resolves.toBeUndefined();
    expect(fetch).toHaveBeenCalledWith(
      "/api/v1/admin/loader-images/digest%2Fvalue",
      expect.objectContaining({ method: "DELETE" }),
    );
  });

  it("reports a service connection hint when fetch fails", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockRejectedValue(new TypeError("Failed to fetch")),
    );

    await expect(api.me()).rejects.toThrow(
      "无法连接 ostool-server，服务可能正在安装、升级或重启，连接恢复后将自动同步状态。",
    );
  });

  it("updates only disabled flags through the partial status endpoints", async () => {
    const fetch = vi
      .fn()
      .mockResolvedValue(new Response(null, { status: 204 }));
    vi.stubGlobal("fetch", fetch);
    await api.setBoardDisabled("board/id", true, 3, "incarnation");
    await api.setUserDisabled("user-id", false);
    expect(fetch).toHaveBeenNthCalledWith(
      1,
      "/api/v1/admin/boards/board%2Fid",
      expect.objectContaining({
        method: "PATCH",
        body: '{"disabled":true,"expected_revision":3,"expected_incarnation":"incarnation"}',
      }),
    );
    expect(fetch).toHaveBeenNthCalledWith(
      2,
      "/api/v1/admin/users/user-id",
      expect.objectContaining({ method: "PATCH", body: '{"disabled":false}' }),
    );
  });

  it("uploads with byte progress and preserves the admin surface, cookies and refresh retry", async () => {
    window.history.replaceState({}, "", "/qcl/boards/demo");
    UploadRequest.requests = [];
    vi.stubGlobal("XMLHttpRequest", UploadRequest);
    const refresh = vi
      .fn()
      .mockResolvedValue(new Response(null, { status: 200 }));
    vi.stubGlobal("fetch", refresh);
    const progress = vi.fn();
    const file = new File(["efi"], "loader.efi");
    const result = api.uploadLoaderImage(file, "loader.efi", progress);
    await vi.waitFor(() => expect(UploadRequest.requests).toHaveLength(1));
    const first = UploadRequest.requests[0];
    expect(first.open).toHaveBeenCalledWith(
      "POST",
      "/api/v1/admin/loader-images",
    );
    expect(first.withCredentials).toBe(true);
    expect(first.setRequestHeader).toHaveBeenCalledWith(
      "x-ostool-surface",
      "admin",
    );
    expect(first.setRequestHeader).toHaveBeenCalledWith(
      "x-image-version",
      "loader.efi",
    );
    first.upload.onprogress?.(
      new ProgressEvent("progress", {
        loaded: 2,
        total: 3,
        lengthComputable: true,
      }),
    );
    expect(progress).toHaveBeenLastCalledWith(2, 3);
    first.complete(401, { code: "unauthorized", message: "expired" });
    await vi.waitFor(() => expect(UploadRequest.requests).toHaveLength(2));
    const retry = UploadRequest.requests[1];
    expect(retry.send).toHaveBeenCalledWith(file);
    const image = { sha256: "digest", size: 3, version: "loader.efi" };
    retry.complete(201, image);
    await expect(result).resolves.toEqual(image);
    expect(refresh).toHaveBeenCalledWith(
      "/api/v1/auth/refresh",
      expect.any(Object),
    );
    window.history.replaceState({}, "", "/");
  });

  it("reports upload network failures through the standard error path", async () => {
    UploadRequest.requests = [];
    vi.stubGlobal("XMLHttpRequest", UploadRequest);
    const result = api.uploadLoaderImage(
      new File(["efi"], "loader.efi"),
      undefined,
      vi.fn(),
    );
    const rejected = expect(result).rejects.toThrow("无法连接 ostool-server");
    await vi.waitFor(() => expect(UploadRequest.requests).toHaveLength(1));
    UploadRequest.requests[0].onerror?.();
    await rejected;
  });
});

describe("DTB writes", () => {
  const file = new File(["dtb"], "board.dtb");
  function setup() {
    UploadRequest.requests = [];
    vi.stubGlobal("XMLHttpRequest", UploadRequest);
    const controller = new AbortController();
    const uploadProgress = vi.fn();
    return {
      controller,
      options: { signal: controller.signal, uploadProgress },
    };
  }
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("cancels an upload queued before the first progress event", async () => {
    const { controller, options } = setup();
    const pending = api.createDtb(file.name, file, options);
    await vi.waitFor(() => expect(UploadRequest.requests).toHaveLength(1));
    const xhr = UploadRequest.requests[0];
    expect(xhr.open).toHaveBeenCalledWith("POST", "/api/v1/admin/dtbs");
    expect(xhr.setRequestHeader).toHaveBeenCalledWith("x-dtb-name", file.name);
    expect(options.uploadProgress).toHaveBeenCalledWith(0, 3);
    controller.abort();
    await expect(pending).rejects.toThrow("已取消请求");
    expect(xhr.abort).toHaveBeenCalledOnce();
  });

  it("times out even after all bytes are sent and does not resubmit", async () => {
    vi.useFakeTimers();
    const { options } = setup();
    const pending = api.updateDtb("old.dtb", file.name, file, options);
    await vi.waitFor(() => expect(UploadRequest.requests).toHaveLength(1));
    const xhr = UploadRequest.requests[0];
    expect(xhr.open).toHaveBeenCalledWith("PUT", "/api/v1/admin/dtbs/old.dtb");
    expect(xhr.send).toHaveBeenCalledWith(file);
    xhr.upload.onprogress?.(
      new ProgressEvent("progress", {
        loaded: 3,
        total: 3,
        lengthComputable: true,
      }),
    );
    expect(options.uploadProgress).toHaveBeenLastCalledWith(3, 3);
    vi.advanceTimersByTime(120000);
    await expect(pending).rejects.toThrow("120 秒");
    expect(xhr.abort).toHaveBeenCalledOnce();
    expect(UploadRequest.requests).toHaveLength(1);
  });

  it("preserves server errors and clears the timer after completion", async () => {
    vi.useFakeTimers();
    const { options, controller } = setup();
    const pending = api.createDtb(file.name, file, options);
    await vi.waitFor(() => expect(UploadRequest.requests).toHaveLength(1));
    const xhr = UploadRequest.requests[0];
    xhr.complete(409, { code: "conflict", message: "文件已存在" });
    await expect(pending).rejects.toMatchObject({
      status: 409,
      message: "文件已存在",
    });
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.getTimerCount()).toBe(0);
    controller.abort();
    expect(xhr.abort).not.toHaveBeenCalled();
  });

  it("stops waiting for a shared refresh and skips its late retry", async () => {
    const { options, controller } = setup();
    let finish!: (response: Response) => void;
    const refresh = vi.fn(
      () =>
        new Promise<Response>((resolve) => {
          finish = resolve;
        }),
    );
    vi.stubGlobal("fetch", refresh);
    const pending = api.createDtb(file.name, file, options);
    await vi.waitFor(() => expect(UploadRequest.requests).toHaveLength(1));
    UploadRequest.requests[0].complete(401, {});
    await vi.waitFor(() => expect(refresh).toHaveBeenCalledOnce());
    controller.abort();
    await expect(pending).rejects.toThrow("已取消请求");
    finish(new Response(null, { status: 200 }));
    await refreshAuth();
    expect(UploadRequest.requests).toHaveLength(1);
  });

  it("bounds a rename without sending an empty upload", async () => {
    vi.useFakeTimers();
    const { options } = setup();
    const fetch = vi.fn(() => new Promise<Response>(() => {}));
    vi.stubGlobal("fetch", fetch);
    const pending = api.updateDtb("old.dtb", file.name, null, options);
    await vi.advanceTimersByTimeAsync(0);
    expect(fetch).toHaveBeenCalledWith(
      "/api/v1/admin/dtbs/old.dtb",
      expect.objectContaining({ method: "PUT", body: undefined }),
    );
    vi.advanceTimersByTime(120000);
    await expect(pending).rejects.toThrow("120 秒");
    expect(UploadRequest.requests).toHaveLength(0);
  });
});
