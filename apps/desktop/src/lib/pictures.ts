/// Pictures given on an agent's chat, so the agent can understand an image
/// and not only a video. Each is kept in the agent's Library; the message's first line
/// names them and the person's own words follow. The server reads the same
/// line (`parsePicturesGiven` in its agent brain) and shows the agent the
/// pictures themselves.

const EXT = /\.(png|jpe?g|webp|gif|heic|heif|tiff?|bmp)$/i;

export function isPicture(path: string): boolean {
  return EXT.test(path);
}

export function picturesLine(names: string[], said = ""): string {
  const first = `Pictures given: ${names.map((n) => `"${n.replace(/"/g, "'")}"`).join(", ")}`;
  return said.trim() ? `${first}\n${said.trim()}` : first;
}

export function parsePicturesGiven(text: string): { names: string[]; said: string } | null {
  const m = /^Pictures given: ((?:"[^"\n]+"(?:, )?)+)(?:\n([\s\S]*))?$/.exec(text.trim());
  if (!m) return null;
  return { names: [...m[1].matchAll(/"([^"\n]+)"/g)].map((x) => x[1]), said: (m[2] ?? "").trim() };
}
