import ansiRegex from "ansi-regex";
import {
  createColorPalette,
  defaultNamedColorsMap,
  parseAnsiSequences,
} from "ansi-sequence-parser";

const palette = createColorPalette({
  ...defaultNamedColorsMap,
  red: "#f87171",
  green: "#4ade80",
  yellow: "#facc15",
  blue: "#60a5fa",
  magenta: "#e879f9",
  cyan: "#22d3ee",
});

export function parseJobLog(raw: string) {
  // Each snapshot replaces the previous one and may end mid-sequence.
  const input = raw
    .replace(/(?:\x1b\[|\x9b)[0-?]*[ -/]*$|\x1b$/, "")
    .replace(ansiRegex(), (sequence) => {
      // Only forward styling commands. ESC[m is the short form of ESC[0m.
      const sgr = /^(?:\x1b\[|\x9b)([\d;]*)m$/.exec(sequence);
      return sgr ? "\x1b[" + (sgr[1] || "0") + "m" : "";
    });
  const parts = parseAnsiSequences(input).map(
    ({ value, foreground, background, decorations }) => ({
      value,
      style: {
        color: foreground ? palette.value(foreground) : undefined,
        backgroundColor: background ? palette.value(background) : undefined,
        fontWeight: decorations.has("bold") ? "bold" : undefined,
        fontStyle: decorations.has("italic") ? "italic" : undefined,
        textDecoration: decorations.has("underline") ? "underline" : undefined,
      },
    }),
  );
  return { parts, text: parts.map((part) => part.value).join("") };
}
