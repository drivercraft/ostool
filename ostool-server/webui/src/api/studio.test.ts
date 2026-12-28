import { afterEach, expect, it, vi } from "vitest";
import { studioEvents } from "./studio";

afterEach(() => vi.unstubAllGlobals());

function response(text: string) {
  const bytes = new TextEncoder().encode(text);
  return new Response(
    new ReadableStream({
      start(controller) {
        for (const byte of bytes) controller.enqueue(Uint8Array.of(byte));
        controller.close();
      },
    }),
  );
}

it.each(["\n", "\r", "\r\n"])(
  "decodes UTF-8, comments, multiple lines and explicit cursor resets across %j chunks",
  async (eol) => {
    const lines = [
      ":heartbeat",
      "data: 中文",
      "data: next",
      "",
      "id: e:1",
      "data: one",
      "",
      "data: two",
      "",
      "id:",
      "data: three",
      "",
      "",
    ];
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(response(lines.join(eol))),
    );
    const receive = vi.fn();
    expect(
      await studioEvents("/", new AbortController().signal, "before", receive),
    ).toBe("reconnecting");
    expect(receive.mock.calls).toEqual([
      ["中文\nnext", "before"],
      ["one", "e:1"],
      ["two", "e:1"],
      ["three", ""],
    ]);
  },
);

it("discards unfinished frames on disconnect and stops delivery at expiration within a single chunk", async () => {
  vi.stubGlobal(
    "fetch",
    vi
      .fn()
      .mockResolvedValueOnce(response("id: lost\ndata: partial\n"))
      .mockResolvedValueOnce(
        new Response(
          "data: ok\n\nevent: auth-expired\ndata: expired\n\ndata: ignored\n\n",
        ),
      ),
  );
  const receive = vi.fn();
  const { signal } = new AbortController();
  expect(await studioEvents("/", signal, "", receive)).toBe("reconnecting");
  expect(await studioEvents("/", signal, "", receive)).toBe("expired");
  expect(receive.mock.calls).toEqual([["ok", ""]]);
});

it("cancels the reader and ignores the rest of a chunk after unsubscription", async () => {
  const controller = new AbortController();
  const cancel = vi.fn();
  vi.stubGlobal(
    "fetch",
    vi.fn().mockResolvedValue(
      new Response(
        new ReadableStream({
          start(stream) {
            stream.enqueue(
              new TextEncoder().encode("data: first\n\ndata: late\n\n"),
            );
          },
          cancel,
        }),
      ),
    ),
  );
  const receive = vi.fn(() => controller.abort());
  await studioEvents("/", controller.signal, "", receive);
  expect(receive.mock.calls).toEqual([["first", ""]]);
  expect(cancel).toHaveBeenCalledOnce();
});
