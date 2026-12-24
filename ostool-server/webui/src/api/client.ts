import { clearBrowserSession, notifyAuthChanged } from "@/auth-session";

export { clearBrowserSession, notifyAuthChanged };
export {
  ApiRequestError,
  isPublicEdition,
  observeWrites,
  readResource,
  refreshAuth,
  request,
  requestResponse,
  type RequestOptions,
} from "./transport/http";
export type { InvalidationTopic } from "./topics";
export { api } from "./resources";
export type {
  AuthConfig,
  AuthUser,
  Capabilities,
  EmailChallenge,
  HumanAction,
  HumanChallenge,
  HumanProof,
  LoginResult,
  MfaEnrollment,
  SecuritySession,
  SecurityStatus,
} from "./resources";
