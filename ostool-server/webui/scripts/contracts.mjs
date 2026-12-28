import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { compile } from "json-schema-to-typescript";

const root = resolve(import.meta.dirname, "../../..");
const output = resolve(import.meta.dirname, "../src/types/api.generated.ts");
const dir = mkdtempSync(join(tmpdir(), "ostool-contracts-"));
try {
  execFileSync(
    "cargo",
    [
      "test",
      "--locked",
      "-p",
      "ostool-server",
      "--lib",
      "web_contracts::export",
      "--",
      "--ignored",
      "--exact",
    ],
    {
      cwd: root,
      env: { ...process.env, OSTOOL_SCHEMA_DIR: dir },
      stdio: "inherit",
    },
  );
  const read = (name) =>
    JSON.parse(readFileSync(join(dir, name + ".json"), "utf8"));
  const generated = await generate(read("requests"), read("responses"));
  const candidate = join(dir, "api.generated.ts");
  writeFileSync(candidate, generated);
  if (process.argv.includes("--check")) {
    if (!readFileSync(output).equals(readFileSync(candidate))) {
      throw new Error(
        "Web contracts changed. Run pnpm --dir ostool-server/webui contracts:generate",
      );
    }
  } else {
    writeFileSync(output, generated);
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}

// Serde defaults and omitted fields may change nested input types. Split only
// definitions whose own schema or transitive references actually differ.
async function generate(requests, responses) {
  // Draft 7 wraps tagged newtype variants in allOf. A bare reference
  // otherwise hides its sibling discriminator from the TS compiler.
  for (const definitions of [requests, responses]) {
    for (const schema of Object.values(definitions)) {
      for (const variant of schema.oneOf ?? []) {
        if (!variant.properties || !variant.allOf) continue;
        const { allOf, ...tag } = variant;
        schema.oneOf[schema.oneOf.indexOf(variant)] = {
          allOf: [...allOf, tag],
        };
      }
    }
  }
  const split = new Set();
  const rewrite = (value) =>
    JSON.parse(
      JSON.stringify(value, (key, ref) => {
        if (key === "$ref" && split.has(ref.split("/").at(-1)))
          return ref + "ForInput";
        return ref;
      }),
    );
  let count;
  do {
    count = split.size;
    for (const [name, schema] of Object.entries(requests)) {
      if (
        responses[name] &&
        !isDeepStrictEqual(rewrite(schema), responses[name])
      )
        split.add(name);
    }
  } while (count !== split.size);
  const { Envelope, ...definitions } = responses;
  for (const [name, schema] of Object.entries(rewrite(requests))) {
    definitions[split.has(name) ? name + "ForInput" : name] = schema;
  }
  const source = await compile({ ...Envelope, definitions }, "Envelope", {
    bannerComment:
      "// Generated from the Rust wire types by pnpm contracts:generate. Do not edit.",
    unreachableDefinitions: true,
    additionalProperties: false,
    ignoreMinAndMaxItems: true,
  });
  return source
    .replace(
      / \*\n \* This interface was referenced by [^\n]*\n \* via the [^\n]*\n/g,
      "",
    )
    .replace(
      /\/\*\*\n \* This interface was referenced by [^\n]*\n \* via the [^\n]*\n \*\/\n/g,
      "",
    );
}
