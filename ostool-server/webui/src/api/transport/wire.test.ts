import { expect, it } from "vitest";
import type {
  AdminDeviceDocumentView,
  ConnectionInput,
  DeviceDocumentView,
  ErrorResponse,
  PublicDevice,
  TftpConfig,
  Envelope,
} from "@/types/api.generated";
import { checkRevision, decodeEnvelope, parseWireJson } from "./wire";

it("keeps provider tags and distinct public and administrator projections", () => {
  const config: TftpConfig = {
    provider: "builtin",
    bind_addr: "0.0.0.0:69",
    enabled: false,
    root_dir: "root",
  };
  // @ts-expect-error A system provider cannot carry the builtin-only address.
  const invalid: TftpConfig = { ...config, provider: "system_tftpd_hpa" };
  const create: ConnectionInput = {
    endpoint: "http://test",
    expected_incarnation: "p",
  };
  const empty: AdminDeviceDocumentView = {
    board_id: "b",
    incarnation: "p",
    revision: 0,
    document: null,
  };
  const failure: ErrorResponse = {
    code: "board_incarnation_conflict",
    message: "replaced",
    details: null,
  };
  expect(invalid.provider).toBe("system_tftpd_hpa");
  expect(create).not.toHaveProperty("expected_revision");
  expect(empty.document).toBeNull();
  expect(failure.code).toBe("board_incarnation_conflict");
  // @ts-expect-error Private power configuration is not part of the public catalog.
  type PrivatePower = PublicDevice["power_management"];
  // @ts-expect-error Public documents never disclose the parent incarnation.
  type PrivateIdentity = DeviceDocumentView["incarnation"];
});

it("rejects unsafe versions before caching or sending them", () => {
  expect(() => parseWireJson('{"data":{"revision":9007199254740993}}')).toThrow(
    RangeError,
  );
  expect(() =>
    JSON.stringify({ expected_revision: 2 ** 53 }, checkRevision),
  ).toThrow(RangeError);
  expect(parseWireJson('{"revision":0,"expected_revision":null}')).toEqual({
    revision: 0,
    expected_revision: null,
  });
});

it("accepts only well-formed event envelopes", () => {
  const event: Envelope = {
    epoch: "e",
    revision: 1,
    kind: "snapshot",
    data: {},
  };
  expect(decodeEnvelope(JSON.stringify(event))).toEqual(event);
  for (const change of [
    { revision: null },
    { epoch: "" },
    { kind: "refresh" },
    { data: [] },
    { invalidated: [1] },
  ])
    expect(() =>
      decodeEnvelope(JSON.stringify({ ...event, ...change })),
    ).toThrow();
});
