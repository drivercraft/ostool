import { expect, it } from "vitest";
import type { TftpStatus, TftpConfig } from "@/types/api.generated";
import { savedMessage, tftpNotice } from "./tftp-status";
it("distinguishes a pending disable from actual listener status and clears on revert", () => {
  const active: TftpConfig = {
    provider: "builtin",
    root_dir: "/data",
    enabled: true,
    bind_addr: "127.0.0.1:1069",
  };
  const saved = {
    active_tftp: active,
    tftp: { ...active, enabled: false },
    revision: 2,
    restart_required: true,
  };
  expect(savedMessage(saved)).toContain("重启");
  expect(tftpNotice(saved, { healthy: true } as TftpStatus)).toContain(
    "当前监听仍在运行",
  );
  expect(tftpNotice(saved, { healthy: false } as TftpStatus)).not.toContain(
    "仍在运行",
  );
  const restored = {
    ...saved,
    tftp: active,
    revision: 3,
    restart_required: false,
  };
  expect(tftpNotice(restored)).toBe("");
  expect(savedMessage(restored)).not.toContain("重启");
});

it("warns about unmanaged daemons even when no restart is pending", () => {
  const system: TftpConfig = {
    provider: "system_tftpd_hpa",
    enabled: true,
    root_dir: "/tftp",
    config_path: "/etc/default/tftpd-hpa",
    service_name: "tftpd-hpa",
    username: "tftp",
    address: ":69",
    options: "",
    manage_config: false,
    reconcile_on_start: false,
  };
  const message = tftpNotice({
    tftp: system,
    active_tftp: system,
    revision: 1,
    restart_required: false,
  });
  expect(message).toContain("手动核对外部服务");
  expect(message).not.toContain("重启");
});
