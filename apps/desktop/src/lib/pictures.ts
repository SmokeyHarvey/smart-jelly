/// Pictures and files given on an agent's chat, so the agent can understand
/// an image or read a file and not only a video. Each is kept in the
/// agent's Library; the message's first lines name them and the person's
/// own words follow. The server reads the pictures line (`parsePicturesGiven`
/// in its agent brain) and shows the agent the pictures themselves; a file
/// the person attached goes with what they send (owner, 2026-12-15: "if
/// there is attached file that means it has something to do with what
/// user sends").

const EXT = /\.(png|jpe?g|webp|gif|heic|heif|tiff?|bmp)$/i;
/// Videos go to Edits as clips (edits.rs VIDEO), not to the Library.
const VIDEO = /\.(mov|mp4|m4v|mkv|webm)$/i;

export function isPicture(path: string): boolean {
  return EXT.test(path);
}

export function isVideo(path: string): boolean {
  return VIDEO.test(path);
}

const quoted = (names: string[]) => names.map((n) => `"${n.replace(/"/g, "'")}"`).join(", ");

/// "Pictures given: ..." first (the server's line), then "Files given: ...",
/// then the person's words.
export function givenLine(names: string[], said = ""): string {
  const pictures = names.filter(isPicture);
  const files = names.filter((n) => !isPicture(n));
  const lines: string[] = [];
  if (pictures.length) lines.push(`Pictures given: ${quoted(pictures)}`);
  if (files.length) lines.push(`Files given: ${quoted(files)}`);
  if (said.trim()) lines.push(said.trim());
  return lines.join("\n");
}

export function parseGiven(text: string): { names: string[]; said: string } | null {
  let rest = text.trim();
  const names: string[] = [];
  for (const label of ["Pictures given: ", "Files given: "]) {
    const m = new RegExp(`^${label}((?:"[^"\\n]+"(?:, )?)+)(?:\\n|$)`).exec(rest);
    if (!m) continue;
    names.push(...[...m[1].matchAll(/"([^"\n]+)"/g)].map((x) => x[1]));
    rest = rest.slice(m[0].length).trim();
  }
  return names.length ? { names, said: rest } : null;
}
