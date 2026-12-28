import type { UserInput, RoleInput } from "@/types/api";
import { request } from "../transport/http";
import type { AuthUser, PersonalAccessToken } from "../contracts";

export const accounts = {
  updateProfile(payload: {
    email: string;
    display_name: string;
    current_password?: string;
  }) {
    return request<void>("/api/v1/account/profile", {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["profile", "security"],
    });
  },
  changePassword(current_password: string, new_password: string) {
    return request<void>("/api/v1/account/password", {
      method: "POST",
      bodyJson: { current_password, new_password },
      invalidates: ["profile", "security"],
    });
  },
  createUser(payload: UserInput) {
    return request<void>("/api/v1/admin/users", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  updateUser(id: string, payload: UserInput) {
    return request<void>(`/api/v1/admin/users/${id}`, {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  setUserDisabled(id: string, disabled: boolean) {
    return request<void>(`/api/v1/admin/users/${encodeURIComponent(id)}`, {
      method: "PATCH",
      bodyJson: { disabled },
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  deleteUser(id: string) {
    return request<void>(`/api/v1/admin/users/${id}`, {
      method: "DELETE",
      invalidates: ["listing", "roles", "rental_editor", "security"],
    });
  },
  createRole(payload: RoleInput) {
    return request<void>("/api/v1/admin/roles", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["roles", "listing", "rental_editor"],
    });
  },
  updateRole(id: string, payload: RoleInput) {
    return request<void>(`/api/v1/admin/roles/${id}`, {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["roles", "listing", "rental_editor"],
    });
  },
  deleteRole(id: string) {
    return request<void>(`/api/v1/admin/roles/${id}`, {
      method: "DELETE",
      invalidates: ["roles", "listing", "rental_editor"],
    });
  },
  authorizeDevice(user_code: string) {
    return request<void>("/api/v1/auth/device/authorize", {
      method: "POST",
      bodyJson: { user_code },
      invalidates: ["security"],
    });
  },
  me() {
    return request<AuthUser>("/api/v1/auth/me");
  },
  createPersonalAccessToken(name: string, expiresInDays?: number) {
    return request<PersonalAccessToken>("/api/v1/auth/personal-access-tokens", {
      method: "POST",
      bodyJson: { name, expires_in_days: expiresInDays || null },
      invalidates: ["profile", "security"],
    });
  },
  revokePersonalAccessToken(id: string) {
    return request<void>(
      `/api/v1/auth/personal-access-tokens/${encodeURIComponent(id)}`,
      { method: "DELETE", invalidates: ["profile", "security"] },
    );
  },
};
