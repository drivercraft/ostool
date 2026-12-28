import { useCallback, useState, type FormEvent } from "react";
import { api } from "@/api/resources";
import { type HumanProof, type LoginResult } from "@/types/api.generated";

type LoginFlowOptions = {
  login: (
    email: string,
    password: string,
    proof: HumanProof,
  ) => Promise<LoginResult>;
  onAuthenticated: () => Promise<void> | void;
  onError: (error: unknown) => void;
};

/** Shared credential, MFA and captcha state for the website and admin login. */
export function useLoginFlow({
  login,
  onAuthenticated,
  onError,
}: LoginFlowOptions) {
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [proof, setProof] = useState<HumanProof>();
  const [refreshKey, setRefreshKey] = useState(0);
  const [challenge, setChallenge] = useState<string>();
  const [otp, setOtp] = useState("");
  const [busy, setBusy] = useState(false);

  const submit = useCallback(
    async (
      event: FormEvent,
      accepted: boolean,
      valid = true,
      consentMessage = "请阅读并同意用户协议和隐私政策",
    ) => {
      event.preventDefault();
      if (!accepted) {
        onError(new Error(consentMessage));
        return;
      }
      if (!valid) return;
      setBusy(true);
      try {
        const result = challenge
          ? await api.verifyMfa(challenge, otp)
          : await login(email, password, proof ?? {});
        if ("mfa_required" in result) {
          setChallenge(result.challenge_id);
          setPassword("");
          setOtp("");
          return;
        }
        await onAuthenticated();
      } catch (error) {
        onError(error);
        if (!challenge) setRefreshKey((value) => value + 1);
      } finally {
        setBusy(false);
      }
    },
    [challenge, email, login, onAuthenticated, onError, otp, password, proof],
  );

  const restart = useCallback(() => {
    setChallenge(undefined);
    setOtp("");
    setRefreshKey((value) => value + 1);
  }, []);

  return {
    email,
    setEmail,
    password,
    setPassword,
    proof,
    setProof,
    refreshKey,
    challenge,
    otp,
    setOtp,
    busy,
    submit,
    restart,
  };
}
