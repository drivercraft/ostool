import { expect, it } from "vitest";
import { compactSerialKey } from "./serial-label";

it("keeps FTDI interfaces and ports distinct", () => {
  const label = (suffix: string) =>
    compactSerialKey({
      kind: "usb_id",
      value: `/dev/serial/by-id/usb-FTDI_USB__-__Serial_Converter_FTC4ULK6-${suffix}`,
    });
  expect(label("if00-port0")).toBe("FTC4ULK6-if00");
  expect(label("if01-port0")).toBe("FTC4ULK6-if01");
  expect(label("if01-port1")).toBe("FTC4ULK6-if01-port1");
});

it("keeps short labels and the distinguishing end of long paths", () => {
  expect(compactSerialKey({ kind: "usb_path", value: "/dev/ttyUSB17" })).toBe(
    "ttyUSB17",
  );
  expect(compactSerialKey({ kind: "serial_number", value: "FT_123" })).toBe(
    "FT_123",
  );
  const path = "/dev/serial/by-path/pci-0000:00:14.0-usb-0:2.1:1.0-port0";
  const label = compactSerialKey({ kind: "usb_path", value: path });
  expect(label).toHaveLength(20);
  expect(label).toMatch(/^….*usb-0:2\.1:1\.0$/);
});
