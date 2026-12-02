// The GitHub row in Settings › Connected apps, beside the Coding card
// (the page once showed GitHub as connected on the Coding card and, under
// it, a second "GitHub · Set up" as if GitHub were not connected). One
// GitHub for the person: the row says it is
// already signed in for coding, and that issues and pull requests in chat
// still take the key GitHub's own tools need.

export interface GithubEntry {
  line: string;
  button: string;
  /// The green dot: connected for this row's own use.
  on: boolean;
}

export function githubEntry(codingAccount: string | null, codingConnected: boolean, toolsOn: boolean): GithubEntry {
  if (toolsOn) return { line: "Connected", button: "Manage", on: true };
  if (codingConnected) {
    return { line: `Signed in for coding${codingAccount ? ` as ${codingAccount}` : ""}. Issues and pull requests in chat need a key.`, button: "Add key", on: false };
  }
  return { line: "Issues and code · uses a key", button: "Set up", on: false };
}
