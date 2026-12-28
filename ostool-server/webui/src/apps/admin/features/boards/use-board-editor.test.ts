import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { vi, it, expect } from "vitest";
import { admin } from "@/api/events";
import { api } from "@/api/resources";
import type { BoardConfigResponse } from "@/types/api.generated";
import { boardToFormState } from "./board-form";
import { useBoardEditor } from "./use-board-editor";

const navigate = vi.hoisted(() => vi.fn());
vi.mock("react-router-dom", () => ({
  useNavigate: () => navigate,
  useSearchParams: () => [new URLSearchParams(), vi.fn()],
}));

const board: BoardConfigResponse = {
  id: "original",
  allow_instant_use: false,
  board_type: "demo",
  revision: 7,
  incarnation: "first",
  notes: null,
  tags: [],
  disabled: true,
  serial: null,
  power_management: {
    kind: "custom",
    power_on_cmd: "on",
    power_off_cmd: "off",
  },
  network_identity: { mac_address: "02:00:00:00:00:11" },
  boot: { kind: "httpboot", serial_parameters: null, dtb_name: null },
};

it.each(["create", "rename"] as const)(
  "submits %s once and never redirects a different editor",
  async (mode) => {
    Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
    admin.setScope("admin", "fixture");
    navigate.mockClear();
    const root = createRoot(document.createElement("div"));
    let fields!: ReturnType<typeof useBoardEditor>;
    function Harness({ target }: { target?: BoardConfigResponse }) {
      fields = useBoardEditor(target);
      return null;
    }
    const render = (target?: BoardConfigResponse) =>
      act(() => root.render(createElement(Harness, { target })));
    const pending = () => {
      let resolve!: (board: BoardConfigResponse) => void;
      const promise = new Promise<BoardConfigResponse>(
        (done) => (resolve = done),
      );
      return { promise, resolve };
    };
    const first = pending(),
      second = pending();
    const write = vi
      .spyOn(api, mode === "create" ? "createBoard" : "updateBoard")
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    async function start() {
      render(mode === "create" ? undefined : board);
      act(() => fields.setForm({ ...boardToFormState(board), id: "target" }));
      await act(async () => {
        void fields.editable.submit();
        void fields.editable.submit();
      });
      expect(fields.editable.saving).toBe(true);
    }
    const saved = { ...board, id: "target", revision: 8 };
    try {
      await start();
      expect(write).toHaveBeenCalledOnce();
      const body = write.mock.calls[0].at(-1);
      if (mode === "rename")
        expect(body).toMatchObject({
          id: "target",
          expected_revision: 7,
          expected_incarnation: "first",
        });
      else expect(body).toMatchObject({ id: "target" });
      render({ ...board, id: "other" });
      await act(async () => first.resolve(saved));
      expect(navigate).not.toHaveBeenCalled();
      expect(fields.form.id).toBe("other");
      await start();
      await act(async () => second.resolve(saved));
      expect(navigate).toHaveBeenCalledOnce();
      expect(navigate).toHaveBeenCalledWith("/boards/target");
    } finally {
      admin.setScope("site");
      write.mockRestore();
      act(() => root.unmount());
    }
  },
);
