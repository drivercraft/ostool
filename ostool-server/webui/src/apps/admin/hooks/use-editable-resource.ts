import { useLayoutEffect, useRef, useState, type SetStateAction } from "react";
import { toast } from "sonner";
import { ApiRequestError } from "@/api/transport/http";
import { usePermissions } from "@/components/permissions";

type Snapshot<T> = { revision: number; incarnation?: string; value: T };
type Save<T> = (draft: T, baseline: Snapshot<T>) => Promise<Snapshot<T>>;
type Options<T> = {
  resourceKey: string;
  source: Snapshot<T>;
  save: Save<T>;
  refresh: () => void;
  onSaved?: (saved: Snapshot<T>) => void;
  message?: string;
  secretDirty?: boolean;
};
function initial<T>(key: string, source: Snapshot<T>) {
  return {
    key,
    baseline: source,
    latest: source,
    observed: source,
    draft: source.value,
    saving: false,
    blocked: false,
  };
}

/** A write owns one accepted version. Pushes never change the version of a draft. */
export function useEditableResource<T extends object>({
  resourceKey,
  source,
  save,
  refresh,
  onSaved,
  message,
  secretDirty = false,
}: Options<T>) {
  const { user } = usePermissions();
  const key = `${user?.id ?? "local"}:${resourceKey}`;
  const [state, setState] = useState(() => initial(key, source));
  const request = useRef(0);
  const running = useRef(false);
  useLayoutEffect(() => {
    running.current = false;
    return () => {
      request.current++;
    };
  }, [key]);
  const dirty = secretDirty || !equal(state.draft, state.baseline.value);
  const conflict = state.blocked || !sameVersion(state.latest, state.baseline);
  if (key !== state.key) {
    setState(initial(key, source));
  } else if (!sameVersion(source, state.observed)) {
    // Revision zero represents a missing optional connection.
    if (older(source, state.latest)) setState({ ...state, observed: source });
    else if (state.saving || dirty || conflict)
      setState({ ...state, observed: source, latest: source });
    else setState(initial(key, source));
  }

  function update(change: SetStateAction<T>) {
    setState((old) => ({
      ...old,
      draft:
        typeof change === "function"
          ? (change as (draft: T) => T)(old.draft)
          : change,
    }));
  }
  function reload() {
    if (state.saving) return;
    if (state.blocked && sameVersion(state.latest, state.baseline)) {
      refresh();
      return;
    }
    setState(initial(key, state.latest));
  }
  async function submit(write: Save<T> = save) {
    if (running.current || conflict) return false;
    running.current = true;
    const id = ++request.current;
    setState((old) => ({ ...old, saving: true }));
    try {
      const result = await write(state.draft, state.baseline);
      if (request.current !== id) return false;
      setState((old) => {
        const pushed = !sameVersion(old.latest, state.baseline);
        const newer =
          pushed &&
          (older(result, old.latest) ||
            old.latest.incarnation !== result.incarnation);
        const latest = newer ? old.latest : result;
        const changed = !equal(old.draft, state.draft);
        return {
          ...old,
          saving: false,
          latest,
          baseline: changed ? result : latest,
          draft: changed
            ? replay(state.draft, old.draft, result.value)
            : latest.value,
        };
      });
      onSaved?.(result);
      if (message) toast.success(message);
      return true;
    } catch (error) {
      if (request.current !== id) return false;
      const blocked =
        error instanceof ApiRequestError &&
        (error.status === 404 ||
          (error.status === 409 && error.code.endsWith("_revision_conflict")));
      setState((old) => ({ ...old, saving: false, blocked }));
      if (blocked) refresh();
      toast.error(error instanceof Error ? error.message : String(error));
      return false;
    } finally {
      if (request.current === id) running.current = false;
    }
  }

  return {
    draft: state.draft,
    revision: state.baseline.revision,
    dirty,
    conflict,
    saving: state.saving,
    update,
    submit,
    reload,
    reset: reload,
  };
}

function sameVersion<T>(a: Snapshot<T>, b: Snapshot<T>) {
  return a.revision === b.revision && a.incarnation === b.incarnation;
}
function older<T>(a: Snapshot<T>, b: Snapshot<T>) {
  return (
    a.incarnation === b.incarnation && a.revision > 0 && a.revision < b.revision
  );
}
function equal(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return false;
  const keys = Object.keys(a);
  return (
    keys.length === Object.keys(b).length &&
    keys.every(
      (k) =>
        Object.hasOwnProperty.call(b, k) &&
        equal(Reflect.get(a, k), Reflect.get(b, k)),
    )
  );
}
function replay<T extends object>(before: T, after: T, saved: T): T {
  const next = { ...saved };
  for (const key of Object.keys(after) as (keyof T)[]) {
    if (!equal(before[key], after[key])) next[key] = after[key];
  }
  return next;
}
