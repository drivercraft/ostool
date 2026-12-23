import ansiRegex from "ansi-regex";
import {
  createAnsiSequenceParser,
  createColorPalette,
  defaultNamedColorsMap,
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

const LOG_LIMIT = 256 * 1024;
const BLOCK_SIZE = 4096;

class LogParser {
  private decoder = new TextDecoder();
  private parser = createAnsiSequenceParser();
  private pending = "";

  parse(bytes: Uint8Array, truncated = false) {
    // A missing prefix may end inside a UTF-8 character or an SGR sequence.
    if (truncated) {
      while (bytes.length && (bytes[0] & 0xc0) === 0x80)
        bytes = bytes.subarray(1);
    }
    let raw = this.pending + this.decoder.decode(bytes, { stream: true });
    if (truncated) {
      // Local clips retain the original block prefix. A gap from the server
      // has no such evidence, so preserve ambiguous text like "32m" or "m".
      const prefix = new TextDecoder().decode(
        new Uint8Array(bytes.buffer, 0, bytes.byteOffset),
      );
      raw = raw.replace(
        /(?:\x1b\[|\x9b)[\d;]*$/.test(prefix) ? /^[\d;]*m/ : /^(?:\[|;)[\d;]*m/,
        "",
      );
    }
    // Keep unfinished control sequences out of both the DOM and plain-text exports.
    this.pending =
      /(?:\x1b\[|\x9b)[0-?]*[ -/]*$|\x1b\][^\x07\x1b\x9c]*\x1b?$|\x1b$/.exec(
        raw,
      )?.[0] ?? "";
    const input = raw.slice(0, raw.length - this.pending.length);
    if (this.pending.length > BLOCK_SIZE) this.pending = "";
    const styled = input.replace(ansiRegex(), (sequence) => {
      // Only forward styling commands. ESC[m is the short form of ESC[0m.
      const sgr = /^(?:\x1b\[|\x9b)([\d;]*)m$/.exec(sequence);
      return sgr ? "\x1b[" + (sgr[1] || "0") + "m" : "";
    });
    const parts = this.parser
      .parse(styled)
      .map(({ value, foreground, background, decorations }) => ({
        value,
        style: {
          color: foreground ? palette.value(foreground) : undefined,
          backgroundColor: background ? palette.value(background) : undefined,
          fontWeight: decorations.has("bold") ? "bold" : undefined,
          fontStyle: decorations.has("italic") ? "italic" : undefined,
          textDecoration: decorations.has("underline")
            ? "underline"
            : undefined,
        },
      }));
    return { parts, text: parts.map((part) => part.value).join("") };
  }
}

export type LogBlock = {
  start: number;
  bytes: Uint8Array;
} & ReturnType<LogParser["parse"]>;

export class JobLog {
  offset = 0;
  private blocks: LogBlock[] = [];
  private parser = new LogParser();

  append({ start, bytes }: { start: number; bytes: Uint8Array }) {
    const gap = start !== this.offset;
    if (gap) {
      this.blocks = [];
      this.parser = new LogParser();
    }
    this.offset = start + bytes.length;
    const first = this.offset - LOG_LIMIT;
    const blocks = this.blocks.filter((b) => b.start + b.bytes.length > first);
    // Reparse only the clipped head, without disturbing the live parser.
    const head = blocks[0];
    if (head && head.start < first) {
      const rest = head.bytes.subarray(first - head.start);
      blocks[0] = {
        start: first,
        bytes: rest,
        ...new LogParser().parse(rest, true),
      };
    }
    for (let i = 0; i < bytes.length; i += BLOCK_SIZE) {
      const chunk = bytes.slice(i, i + BLOCK_SIZE);
      const parsed = this.parser.parse(chunk, gap && i === 0 && start > 0);
      const tail = blocks[blocks.length - 1];
      if (tail && tail.bytes.length + chunk.length <= BLOCK_SIZE) {
        const joined = new Uint8Array(tail.bytes.length + chunk.length);
        joined.set(tail.bytes);
        joined.set(chunk, tail.bytes.length);
        blocks[blocks.length - 1] = {
          start: tail.start,
          bytes: joined,
          text: tail.text + parsed.text,
          parts: tail.parts.concat(parsed.parts),
        };
      } else {
        blocks.push({ start: start + i, bytes: chunk, ...parsed });
      }
    }
    this.blocks = blocks;
    return blocks;
  }
}
