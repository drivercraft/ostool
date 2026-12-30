const localTime = new Intl.DateTimeFormat("zh-CN", {
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hour12: false,
});

export function formatDateTime(value?: string | null) {
  const time = value ? Date.parse(value) : NaN;
  return Number.isFinite(time) ? localTime.format(time) : "—";
}

export function formatLeaseRemaining(
  expiresAt: string,
  now = new Date(),
): string {
  const expires = new Date(expiresAt);
  const deltaMs = expires.getTime() - now.getTime();
  if (Number.isNaN(expires.getTime())) {
    return "未知";
  }
  if (deltaMs <= 0) {
    return "已过期";
  }

  const totalSeconds = Math.floor(deltaMs / 1000);
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;

  if (hours > 0) {
    return `${hours}小时 ${minutes}分`;
  }
  if (minutes > 0) {
    return `${minutes}分 ${seconds}秒`;
  }
  return `${seconds}秒`;
}
