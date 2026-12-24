import { useEffect, useState } from "react";

type EditableResourceOptions = {
  source: string;
  draft: string;
  enabled?: boolean;
};

/** Keeps the last accepted server snapshot separate from a user's draft. */
export function useEditableResource({
  source,
  draft,
  enabled = true,
}: EditableResourceOptions) {
  const [baseline, setBaseline] = useState(source);
  const [previousSource, setPreviousSource] = useState<string | null>(null);
  const conflict = enabled && source !== baseline && source !== previousSource;

  useEffect(() => {
    if (source === baseline) setPreviousSource(null);
  }, [source, baseline]);

  return {
    baseline,
    dirty: draft !== baseline,
    conflict,
    setBaseline,
    setPreviousSource,
  };
}
