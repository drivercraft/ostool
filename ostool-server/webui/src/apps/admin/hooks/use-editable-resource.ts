import { useLayoutEffect, useRef, useState } from "react";
import {
  useForm,
  type DefaultValues,
  type FieldPath,
  type FieldValues,
  type FieldPathValue,
} from "react-hook-form";
import { replaceEqualDeep } from "@tanstack/react-query";
import { older, sameVersion, type Version } from "@/api/versions";

type Failure = "missing" | "revision" | "replaced" | "denied" | "retry";
type Snapshot<T> = Version & { value: T };
type SaveResult<T> = Snapshot<T> | { kind: "deleted"; value: T };
type Save<T> = (draft: T, baseline: Snapshot<T>) => Promise<SaveResult<T>>;
type Options<T extends FieldValues> = {
  fieldError?: (error: unknown) => FieldPath<T> | undefined;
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
  allowRemoval?: boolean;
};
type Baseline = Version & {
  key: string;
  blocked?: Failure;
  deleted?: boolean;
};

function version(key: string, { incarnation, revision }: Version): Baseline {
  return { key, incarnation, revision };
}

export function useEditableResource<T extends FieldValues>({
  resourceKey: key,
  source,
  sourceReplaced = false,
  allowRemoval = false,
  secretDirty = false,
  save,
  refresh,
  classifyError,
  isCurrent,
  onError,
  onSuccess,
  onSaved,
  fieldError,
}: Options<T>) {
  const form = useForm<T>({ defaultValues: source.value as DefaultValues<T> });
  const { isDirty, isSubmitting: saving, defaultValues } = form.formState;
  const [baseline, setBaseline] = useState(() => version(key, source));
  const running = useRef<symbol | undefined>(undefined);
  const completed = useRef<{ submitted: T; result: SaveResult<T> } | undefined>(
    undefined,
  );
  const dirty = isDirty || secretDirty;
  const revision = baseline.deleted ? 0 : baseline.revision;
  const replaced =
    sourceReplaced ||
    baseline.blocked === "replaced" ||
    (!!baseline.incarnation && baseline.incarnation !== source.incarnation);
  const incoming =
    !sameVersion(baseline, source) &&
    !older(source, baseline) &&
    (allowRemoval || source.revision > 0 || replaced);
  const conflict = replaced || !!baseline.blocked || (incoming && dirty);

  useLayoutEffect(
    () => () => {
      running.current = undefined;
      completed.current = undefined;
    },
    [key, source.incarnation, sourceReplaced],
  );
  useLayoutEffect(() => {
    if (baseline.key !== key) {
      accept(source);
      return;
    }
    if (replaced) {
      if (baseline.blocked !== "replaced")
        setBaseline({ ...baseline, blocked: "replaced" });
      return;
    }
    if (saving) return;
    const receipt = completed.current;
    if (receipt) {
      completed.current = undefined;
      if (isCurrent?.() !== false)
        acceptWrite(receipt.submitted, receipt.result);
      return;
    }
    if (baseline.deleted && source.revision === 0) {
      setBaseline(version(key, source));
    } else if (incoming && !baseline.blocked) {
      if (dirty) setBaseline({ ...baseline, blocked: "revision" });
      else accept(source);
    }
  });

  function accept(snapshot: Snapshot<T>, deleted = false) {
    form.reset(snapshot.value);
    setBaseline({ ...version(key, snapshot), deleted });
  }

  function reload() {
    if (saving || baseline.blocked === "denied") return;
    if (
      sourceReplaced ||
      (replaced && source.incarnation === baseline.incarnation) ||
      (baseline.blocked && !incoming)
    ) {
      refresh();
      return;
    }
    if (incoming || replaced) accept(source);
    else form.reset();
  }

  async function submit(write: Save<T> = save) {
    if (saving || running.current || conflict || isCurrent?.() === false)
      return false;
    const id = Symbol();
    running.current = id;
    const active = () => running.current === id && isCurrent?.() !== false;
    const accepted: Snapshot<T> = {
      revision,
      incarnation: baseline.incarnation,
      value: defaultValues as T,
    };
    let ok = false;
    try {
      await form.handleSubmit(async (values) => {
        if (!active()) return;
        const submitted = structuredClone(values);
        try {
          const result = await write(submitted, accepted);
          if (!active()) return;
          completed.current = { submitted, result };
          ok = true;
        } catch (error) {
          if (!active()) return;
          const failure = classifyError(error);
          form.setError(fieldError?.(error) ?? "root.server", {
            type: failure,
            message: error instanceof Error ? error.message : String(error),
          });
          if (failure !== "retry") {
            setBaseline({ ...baseline, blocked: failure });
            if (failure !== "denied") refresh();
          }
          onError?.(error, failure);
        }
      })();
      return ok && active();
    } finally {
      if (running.current === id) running.current = undefined;
    }
  }

  function acceptWrite(submitted: T, result: SaveResult<T>) {
    // A 204 clears the form, but the last observed server version remains
    // the comparison baseline until the joint read confirms removal.
    const deleted = "kind" in result && source.revision === baseline.revision;
    const confirmed =
      "kind" in result
        ? deleted
          ? { ...baseline, value: result.value }
          : source
        : result;
    const changes = editsSinceSubmit(
      submitted,
      form.getValues(),
      confirmed.value,
    );
    const takeNewer = !changes.length && incoming && older(confirmed, source);
    accept(takeNewer ? source : confirmed, deleted);
    for (const [path, value] of changes) {
      const name = path as FieldPath<T>;
      form.setValue(name, value as FieldPathValue<T, typeof name>, {
        shouldDirty: true,
      });
    }
    onSaved?.(result);
    onSuccess?.();
  }

  return {
    form,
    draft: form.watch(),
    saved: incoming ? source.value : (defaultValues as T),
    revision,
    dirty,
    saving,
    conflict,
    replaced,
    denied: baseline.blocked === "denied",
    submit,
    reload,
  };
}

// Non-keyed arrays (e.g. document highlights) are single editable fields.
// For keyed rows, apply changes at the server's new position by business ID.
export function editsSinceSubmit(
  submitted: unknown,
  current: unknown,
  saved: unknown,
) {
  const changes: [string, unknown][] = [];
  function visit(
    before: unknown,
    after: unknown,
    canonical: unknown,
    path: string,
  ) {
    if (Object.is(before, after)) return;
    if (
      Array.isArray(before) &&
      Array.isArray(after) &&
      Array.isArray(canonical)
    ) {
      if (replaceEqualDeep(before, after) === before) return;
      const keyed = (rows: unknown[]) =>
        rows.every((row) => row && typeof row === "object" && "id" in row);
      if (
        keyed(before) &&
        keyed(after) &&
        keyed(canonical) &&
        before.length === after.length &&
        before.every((row, i) => row.id === after[i].id)
      ) {
        const positions = new Map(canonical.map((row, i) => [row.id, i]));
        if (after.every((row) => positions.has(row.id))) {
          after.forEach((row, i) => {
            const at = positions.get(row.id)!;
            visit(before[i], row, canonical[at], path + "." + at);
          });
          return;
        }
      }
    } else if (
      record(before) &&
      record(after) &&
      record(canonical) &&
      before.provider === after.provider &&
      before.kind === after.kind
    ) {
      for (const key of new Set([
        ...Object.keys(before),
        ...Object.keys(after),
      ]))
        visit(
          before[key],
          after[key],
          canonical[key],
          path ? path + "." + key : key,
        );
      return;
    }
    changes.push([path, after]);
  }
  visit(submitted, current, saved, "");
  return changes;
}
function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value);
}
