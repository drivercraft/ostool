import { Copy } from "lucide-react";
import { toast } from "sonner";
import { isStudio } from "@/api/studio";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import type { SerialConfig } from "@/types/api";
import { compactSerialKey } from "../serial-label";

function PortValue({ label, value }: { label: string; value: string }) {
  async function copy() {
    try {
      await navigator.clipboard.writeText(value);
      toast.success(`已复制${label}`);
    } catch {
      toast.error("无法访问剪贴板，请选中下方内容手动复制。");
    }
  }
  return (
    <div>
      <div className="flex items-center justify-between text-xs text-muted-foreground">
        {label}
        <Button
          type="button"
          size="icon-xs"
          variant="ghost"
          aria-label={`复制${label}`}
          title={`复制${label}`}
          onClick={copy}
        >
          <Copy />
        </Button>
      </div>
      <code className="block select-all break-all">{value}</code>
    </div>
  );
}

export function SerialPort({
  port: { key, resolved_device_path: path },
  relay = false,
}: {
  port: Pick<SerialConfig, "key" | "resolved_device_path">;
  relay?: boolean;
}) {
  if (key.kind === "qemu") return path || `qemu:${key.value}`;
  // Studio reports relay configuration without attempting device resolution.
  const unresolved = !path && !(isStudio && relay);
  const title = path
    ? `当前路径：${path}\n绑定标识：${key.value}`
    : `绑定标识：${key.value}`;
  return (
    <Popover>
      <PopoverTrigger
        className="inline-flex cursor-pointer items-center gap-1.5 rounded-sm hover:underline focus-visible:ring-2 focus-visible:ring-ring"
        title={title}
      >
        {unresolved && <Badge variant="destructive">未识别</Badge>}
        <span className="max-w-[20ch] truncate">
          {path || compactSerialKey(key)}
        </span>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        aria-label={relay ? "控制端口" : "通信端口"}
      >
        {path && <PortValue label="当前路径" value={path} />}
        <PortValue label="绑定标识" value={key.value} />
        {unresolved && (
          <p className="text-xs text-muted-foreground">
            未能匹配唯一串口，请检查设备连接和绑定标识。
          </p>
        )}
      </PopoverContent>
    </Popover>
  );
}
