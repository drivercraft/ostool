import { useCallback, useEffect, useState } from "react";

type EditableResourceOptions<T> = {
  source: T;
  draft: T;
  resourceKey?: string;
  enabled?: boolean;
};

/** Keeps the last accepted server snapshot separate from a user's draft. */
export function useEditableResource<T>({
  source,
  draft,
  resourceKey = "default",
  enabled = true,
}: EditableResourceOptions<T>) {
  const [state, setState] = useState(() => ({
    resourceKey,
    baseline: source,
    previousSource: undefined as T | undefined,
  }));
  const current =
    state.resourceKey === resourceKey
      ? state
      : {
          resourceKey,
          baseline: source,
          previousSource: undefined as T | undefined,
        };

  useEffect(() => {
    if (state.resourceKey !== resourceKey)
      setState({ resourceKey, baseline: source, previousSource: undefined });
  }, [resourceKey, source, state.resourceKey]);

  useEffect(() => {
    if (
      state.resourceKey === resourceKey &&
      current.previousSource !== undefined &&
      Object.is(source, current.baseline)
    )
      setState((value) => ({ ...value, previousSource: undefined }));
  }, [
    current.baseline,
    current.previousSource,
    resourceKey,
    source,
    state.resourceKey,
  ]);

  const setBaseline = useCallback(
    (value: T) => setState((old) => ({ ...old, resourceKey, baseline: value })),
    [resourceKey],
  );
  const setPreviousSource = useCallback(
    (value: T | null) =>
      setState((old) => ({
        ...old,
        resourceKey,
        previousSource: value ?? undefined,
      })),
    [resourceKey],
  );
  const reset = useCallback(() => {
    setState({ resourceKey, baseline: source, previousSource: undefined });
  }, [resourceKey, source]);
  const { baseline, previousSource } = current;
  const conflict =
    enabled &&
    !Object.is(draft, baseline) &&
    !Object.is(source, baseline) &&
    !Object.is(source, previousSource);

  return {
    baseline,
    dirty: enabled && !Object.is(draft, baseline),
    conflict,
    setBaseline,
    setPreviousSource,
    reset,
  };
}
