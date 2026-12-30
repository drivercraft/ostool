export type Version = { revision: number; incarnation?: string };
export function older(next: Version, accepted: Version) {
  return (
    next.incarnation === accepted.incarnation &&
    next.revision > 0 &&
    next.revision < accepted.revision
  );
}

export function sameVersion(a: Version, b: Version) {
  return a.revision === b.revision && a.incarnation === b.incarnation;
}
