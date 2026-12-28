import { request } from "../transport/http";

export const rentals = {
  applyRental(payload: import("@/types/api").RentalApplication) {
    return request<import("@/types/api").RentalApplicationResult>(
      "/api/v1/account/rental-requests",
      {
        method: "POST",
        bodyJson: payload,
        invalidates: ["listing", "rental_editor", "profile", "availability"],
      },
    );
  },
  releaseRental(id: string) {
    return request<void>(`/api/v1/account/rentals/${encodeURIComponent(id)}`, {
      method: "DELETE",
      invalidates: ["listing", "rental_editor", "profile", "availability"],
    });
  },
  withdrawRentalRequest(id: string) {
    return request<void>(
      `/api/v1/account/rental-requests/${encodeURIComponent(id)}`,
      {
        method: "DELETE",
        invalidates: ["listing", "rental_editor", "profile", "availability"],
      },
    );
  },
  reviewRentalRequest(
    id: string,
    decision: "approve" | "reject",
    note: string,
  ) {
    return request<void>(
      `/api/v1/admin/rental-requests/${encodeURIComponent(id)}/review`,
      {
        method: "POST",
        bodyJson: { decision, note },
        invalidates: ["listing", "rental_editor"],
      },
    );
  },
  createRental(payload: import("@/types/api").RentalInput) {
    return request<void>("/api/v1/admin/rentals", {
      method: "POST",
      bodyJson: payload,
      invalidates: ["listing", "rental_editor"],
    });
  },
  updateRental(id: string, payload: import("@/types/api").RentalInput) {
    return request<void>(`/api/v1/admin/rentals/${id}`, {
      method: "PUT",
      bodyJson: payload,
      invalidates: ["listing", "rental_editor"],
    });
  },
  cancelRental(id: string) {
    return request<void>(`/api/v1/admin/rentals/${id}`, {
      method: "DELETE",
      invalidates: ["listing", "rental_editor"],
    });
  },
};
