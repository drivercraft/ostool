import { useLayoutEffect, useRef, useState, type SetStateAction } from "react";

type Failure = "missing" | "revision" | "replaced" | "denied" | "retry";
type Snapshot<T> = { revision: number; incarnation?: string; value: T };
type SaveResult<T> = Snapshot<T> | { kind: "deleted"; value: T };
type Save<T> = (draft: T, baseline: Snapshot<T>) => Promise<SaveResult<T>>;
type Options<T> = {
  resourceKey: string;
  source: Snapshot<T>;
  save: Save<T>;
  refresh: () => void;
  onSaved?: (saved: SaveResult<T>) => void;
  classifyError: (error: unknown) => Failure;
  onError?: (error: unknown, failure: Failure) => void;
  onSuccess?: () => void;
  isCurrent?: () => boolean;
  secretDirty?: boolean;
  sourceReplaced?: boolean;
};
function initial<T>(key: string, source: Snapshot<T>) {
  return {
    key,
    baseline: source,
    latest: source,
    observed: source,
    draft: source.value,
    saving: false,
    blocked: null as Failure | null,
  };
}

/** A write owns one accepted version. Pushes never change the version of a draft. */
export function useEditableResource<T extends object>({
  resourceKey: key,
  source,
  save,
  refresh,
  onSaved,
  classifyError,
  onError,
  onSuccess,
  isCurrent,
  secretDirty = false,
  sourceReplaced = false,
}: Options<T>) {
  const [state, setState] = useState(() => initial(key, source));
  const request = useRef(0);
  const running = useRef(false);
  useLayoutEffect(() => {
    running.current = false;
    return () => {
      request.current++;
    };
  }, [key, source.incarnation, sourceReplaced]);
  const dirty = secretDirty || !equal(state.draft, state.baseline.value);
  const replaced =
    sourceReplaced ||
    state.blocked === "replaced" ||
    state.latest.incarnation !== state.baseline.incarnation;
  const conflict =
    replaced || !!state.blocked || !sameVersion(state.latest, state.baseline);
  if (key !== state.key) {
    setState(initial(key, source));
  } else if (sourceReplaced && state.saving) {
    setState({ ...state, saving: false });
  } else if (!sameVersion(source, state.observed)) {
    // Revision zero represents a missing optional connection.
    if (
      state.baseline.incarnation &&
      source.incarnation !== state.baseline.incarnation
    )
      setState({
        ...state,
        observed: source,
        latest: source,
        blocked: "replaced",
        saving: false,
      });
    else if (older(source, state.latest))
      setState({ ...state, observed: source });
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
    if (state.blocked === "denied") return;
    if (
      sourceReplaced ||
      (replaced && state.latest.incarnation === state.baseline.incarnation) ||
      (state.blocked && sameVersion(state.latest, state.baseline))
    ) {
      refresh();
      return;
    }
    setState(initial(key, state.latest));
  }
  async function submit(write: Save<T> = save) {
    if (running.current || conflict || isCurrent?.() === false) return false;
    running.current = true;
    const id = ++request.current;
    const active = () => request.current === id && isCurrent?.() !== false;
    setState((old) => ({ ...old, saving: true }));
    try {
      const result = await write(state.draft, state.baseline);
      if (!active()) return false;
      setState((old) => applyWrite(old, state, result));
      onSaved?.(result);
      onSuccess?.();
      return true;
    } catch (error) {
      if (!active()) return false;
      const failure = classifyError(error);
      const blocked = failure === "retry" ? null : failure;
      setState((old) => ({ ...old, saving: false, blocked }));
      if (blocked && blocked !== "denied") refresh();
      onError?.(error, failure);
      return false;
    } finally {
      if (request.current === id) running.current = false;
    }
  }

  return {
    draft: state.draft,
    saved: state.latest.value,
    revision: state.baseline.revision,
    dirty,
    conflict,
    replaced,
    denied: state.blocked === "denied",
    saving: state.saving,
    update,
    submit,
    reload,
    reset: reload,
  };
}

type EditState<T> = ReturnType<typeof initial<T>>;

function applyWrite<T extends object>(
  current: EditState<T>,
  submitted: EditState<T>,
  result: SaveResult<T>,
): EditState<T> {
  const { latest, confirmed } = selectSnapshots(
    current.latest,
    submitted.baseline,
    result,
  );
  const changed = !equal(current.draft, submitted.draft);
  return {
    ...current,
    saving: false,
    latest,
    baseline: changed ? confirmed : latest,
    draft: changed
      ? replay(submitted.draft, current.draft, confirmed.value)
      : latest.value,
  };
}

function selectSnapshots<T>(
  latest: Snapshot<T>,
  baseline: Snapshot<T>,
  result: SaveResult<T>,
) {
  if ("kind" in result) {
    // DELETE confirms only the submitted revision. A newer connection survives it.
    const confirmed =
      latest.incarnation !== baseline.incarnation ||
      latest.revision > baseline.revision
        ? latest
        : {
            revision: 0,
            incarnation: baseline.incarnation,
            value: result.value,
          };
    return { latest: confirmed, confirmed };
  }
  const newer =
    !sameVersion(latest, baseline) &&
    (older(result, latest) || latest.incarnation !== result.incarnation);
  return { latest: newer ? latest : result, confirmed: result };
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
