export type ProcessLine = {
  id: string;
  stream: "stdout" | "stderr";
  text: string;
  at: number;
};

/** As much of a program's output as the window keeps. A server prints all evening. */
export const KEPT_LINES = 1000;

let lastId = 0;

/** `lines` with one more at the end, and without the oldest once there are too many. */
export function withLine(
  lines: ProcessLine[],
  stream: ProcessLine["stream"],
  text: string,
): ProcessLine[] {
  lastId += 1;
  const line = { id: String(lastId), stream, text, at: Date.now() };
  return [...lines.slice(1 - KEPT_LINES), line];
}
