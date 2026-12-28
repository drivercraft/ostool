import { useForm, useController } from "react-hook-form";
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
  const {
    control,
    handleSubmit,
    formState: { isSubmitting: busy },
  } = useForm({ defaultValues: { email: "", password: "", otp: "" } });
  const {
    field: { value: email, onChange: setEmail },
  } = useController({ control, name: "email" });
  const {
    field: { value: password, onChange: setPassword },
  } = useController({ control, name: "password" });
  const {
    field: { value: otp, onChange: setOtp },
  } = useController({ control, name: "otp" });
  const [proof, setProof] = useState<HumanProof>();
  const [refreshKey, setRefreshKey] = useState(0);
  const [challenge, setChallenge] = useState<string>();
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
      await handleSubmit(async ({ email, password, otp }) => {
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
        }
      })();
    },
    [
      challenge,
      handleSubmit,
      login,
      onAuthenticated,
      onError,
      proof,
      setPassword,
      setOtp,
    ],
  );

  const restart = useCallback(() => {
    setChallenge(undefined);
    setOtp("");
    setRefreshKey((value) => value + 1);
  }, [setOtp]);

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
