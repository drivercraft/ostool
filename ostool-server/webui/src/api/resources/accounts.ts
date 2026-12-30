import { mutate } from "../mutations";
import type * as Wire from "@/types/api.generated";
import { request } from "../transport/http";

export const accounts = {
  updateProfile(payload: Wire.ProfileInput) {
    return mutate<void>("/api/v1/account/profile", {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["profile", "security"],
    });
  },
  changePassword(current_password: string, new_password: string) {
    return mutate<void>("/api/v1/account/password", {
      method: "POST",
      bodyJson: { current_password, new_password } satisfies Wire.PasswordInput,
      invalidates: ["profile", "security"],
    });
  },
  createUser(payload: Wire.UserInput) {
    return mutate<void>("/api/v1/admin/users", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  updateUser(id: string, payload: Wire.UserInput) {
    return mutate<void>(`/api/v1/admin/users/${id}`, {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  setUserDisabled(id: string, disabled: boolean) {
    return mutate<void>(`/api/v1/admin/users/${encodeURIComponent(id)}`, {
      method: "PATCH",
      bodyJson: { disabled } satisfies Wire.SetDisabledRequest,
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  deleteUser(id: string) {
    return mutate<void>(`/api/v1/admin/users/${id}`, {
      method: "DELETE",
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  createRole(payload: Wire.RoleInput) {
    return mutate<void>("/api/v1/admin/roles", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["roles", "listing", "rental_editor"],
    });
  },
  updateRole(id: string, payload: Wire.RoleInput) {
    return mutate<void>(`/api/v1/admin/roles/${id}`, {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["roles", "listing", "rental_editor"],
    });
  },
  deleteRole(id: string) {
    return mutate<void>(`/api/v1/admin/roles/${id}`, {
      method: "DELETE",
      invalidates: ["roles", "listing", "rental_editor"],
    });
  },
  authorizeDevice(user_code: string) {
    return mutate<void>("/api/v1/auth/device/authorize", {
      method: "POST",
      bodyJson: { user_code } satisfies Wire.AuthorizeDeviceRequest,
      invalidates: ["security"],
    });
  },
  me(signal?: AbortSignal) {
    return request<Wire.AuthUser>("/api/v1/auth/me", { signal });
  },
  createPersonalAccessToken(name: string, expiresInDays?: number) {
    return mutate<Wire.PersonalAccessToken>(
      "/api/v1/auth/personal-access-tokens",
      {
        method: "POST",
        bodyJson: {
          name,
          expires_in_days: expiresInDays || null,
        } satisfies Wire.CreatePersonalAccessTokenRequest,
        invalidates: ["profile", "security"],
      },
    );
  },
  revokePersonalAccessToken(id: string) {
    return mutate<void>(
      `/api/v1/auth/personal-access-tokens/${encodeURIComponent(id)}`,
      { method: "DELETE", invalidates: ["profile", "security"] },
    );
  },
};
