import type { OccupiedInterval, RentalBooking } from "@/types/api.generated";

export type RentalWindow = OccupiedInterval &
  Partial<Pick<RentalBooking, "id" | "label">>;
export interface TimeWindow {
  start: number;
  end: number;
}
// PostgreSQL may return microseconds. A selectable free window must start
// after the exact reservation end, never at JavaScript's truncated millisecond.
function occupiedEnd(value: string) {
  const end = Date.parse(value);
  const fractional = /\.(\d{4,})/.exec(value)?.[1];
  return end + (fractional && /[1-9]/.test(fractional.slice(3)) ? 1 : 0);
}
export function busyWindows(
  bookings: RentalWindow[],
  start: number,
  end: number,
  exclude?: string,
): TimeWindow[] {
  const windows = bookings
    .filter((r) => (!exclude || r.id !== exclude) && r.status !== "cancelled")
    .map((r) => ({
      start: Math.max(start, Date.parse(r.starts_at)),
      end: Math.min(end, occupiedEnd(r.ends_at)),
    }))
    .filter(
      (r) =>
        Number.isFinite(r.start) && Number.isFinite(r.end) && r.start < r.end,
    )
    .sort((a, b) => a.start - b.start);
  const merged: TimeWindow[] = [];
  for (const window of windows) {
    const previous = merged.at(-1);
    if (previous && window.start <= previous.end)
      previous.end = Math.max(previous.end, window.end);
    else merged.push({ ...window });
  }
  return merged;
}
export function freeWindows(
  bookings: RentalWindow[],
  start: number,
  end: number,
  exclude?: string,
): TimeWindow[] {
  const result: TimeWindow[] = [];
  let cursor = start;
  for (const busy of busyWindows(bookings, start, end, exclude)) {
    if (cursor < busy.start) result.push({ start: cursor, end: busy.start });
    cursor = busy.end;
  }
  if (cursor < end) result.push({ start: cursor, end });
  return result;
}
export function rentalConflicts(
  bookings: RentalWindow[],
  start: number,
  end: number,
  exclude?: string,
) {
  return bookings.filter(
    (r) =>
      (!exclude || r.id !== exclude) &&
      r.status !== "cancelled" &&
      Date.parse(r.starts_at) < end &&
      occupiedEnd(r.ends_at) > start,
  );
}
// Keep ISO instants in the draft. Only datetime-local inputs use wall time.
export function localDateTime(instant: string) {
  if (!instant) return "";
  const value = new Date(instant);
  return new Date(value.getTime() - value.getTimezoneOffset() * 60000)
    .toISOString()
    .slice(0, 23);
}

export function editRentalTime(local: string, previous: string): string {
  const parsed = new Date(local);
  if (!Number.isFinite(parsed.getTime())) return "";
  // A local edit normally picks the earlier occurrence of a repeated hour.
  // Retain the selected offset when it still represents the requested time.
  if (previous) {
    const offset = new Date(previous).getTimezoneOffset();
    const difference = offset - parsed.getTimezoneOffset();
    if (difference) {
      const candidate = new Date(parsed.getTime() + difference * 60000);
      if (candidate.getTimezoneOffset() === offset)
        return candidate.toISOString();
    }
  }
  return parsed.toISOString();
}

/** Actual half-hour intervals, including 23/25-hour daylight-saving days. */
export function calendarDaySlots(day: Date): TimeWindow[] {
  const start = new Date(
    day.getFullYear(),
    day.getMonth(),
    day.getDate(),
  ).getTime();
  const end = new Date(
    day.getFullYear(),
    day.getMonth(),
    day.getDate() + 1,
  ).getTime();
  const slots: TimeWindow[] = [];
  for (let cursor = start; cursor < end; cursor += 30 * 60000) {
    slots.push({ start: cursor, end: Math.min(cursor + 30 * 60000, end) });
  }
  return slots;
}

export function calendarSelection(
  first: TimeWindow,
  last: TimeWindow,
): TimeWindow {
  return {
    start: Math.min(first.start, last.start),
    end: Math.max(first.end, last.end),
  };
}
