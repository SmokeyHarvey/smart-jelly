/// A file's name from its full path, for the words people read. Windows
/// paths use `\`, so cutting at `/` alone showed a PC the whole path.
export function fileName(path: string): string {
  const cut = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  return cut < 0 ? path : path.slice(cut + 1);
}
