import { toast } from "sonner";
import { admin, type Resources } from "@/api/events";
import { classifyEditError } from "@/api/transport/http";
import { usePermissions } from "@/components/permissions";

export function useAdminEdit(
  topic: keyof Resources,
  id = "",
  message?: string,
) {
  const { user } = usePermissions();
  return {
    resourceKey: JSON.stringify([user?.id ?? "local", topic, id]),
    isCurrent: admin.mutationScope(),
    classifyError: classifyEditError,
    onSuccess: message ? () => toast.success(message) : undefined,
    onError(error: unknown, failure: ReturnType<typeof classifyEditError>) {
      const message = error instanceof Error ? error.message : String(error);
      if (failure === "denied") admin.deny(topic, message);
      toast.error(message);
    },
  };
}
