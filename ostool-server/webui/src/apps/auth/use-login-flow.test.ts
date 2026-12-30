import { act, createElement, type FormEvent } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { api } from "@/api/resources";
import { useLoginFlow } from "./use-login-flow";

it("clears the password and finishes sign-in only after the MFA challenge succeeds", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const login = vi.fn().mockResolvedValue({
    mfa_required: true,
    challenge_id: "challenge",
    expires_in: 90,
  });
  const verify = vi
    .spyOn(api, "verifyMfa")
    .mockResolvedValue({ authenticated: true, enrollment_required: false });
  const onAuthenticated = vi.fn(),
    onError = vi.fn();
  const root = createRoot(document.createElement("div"));
  let flow!: ReturnType<typeof useLoginFlow>;
  function Harness() {
    flow = useLoginFlow({ login, onAuthenticated, onError });
    return null;
  }
  const submit = () =>
    act(async () => flow.submit({ preventDefault() {} } as FormEvent, true));
  try {
    act(() => root.render(createElement(Harness)));
    await act(async () => flow.setPassword("test"));
    await submit();
    expect(flow.password).toBe("");
    expect(onAuthenticated).not.toHaveBeenCalled();
    await act(async () => flow.setOtp("123456"));
    await submit();
    expect(verify).toHaveBeenCalledOnce();
    expect(verify).toHaveBeenCalledWith("challenge", "123456");
    expect(login).toHaveBeenCalledOnce();
    expect(onAuthenticated).toHaveBeenCalledOnce();
    expect(onError).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    verify.mockRestore();
  }
});
