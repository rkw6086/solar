export interface ProjectLocation {
  directory: string;
  name: string;
  isGitRoot: boolean;
}

/** Preview-only path naming; native Solar resolves actual folders and Git roots. */
export function previewProjectLocation(value: string): ProjectLocation {
  const directory = value.trim().replace(/[\\/]+$/, "");
  const name = directory.split(/[\\/]/).at(-1) ?? "";
  if (!directory || !name || name === "." || name === ".." || /^[A-Za-z]:$/.test(name)) {
    throw new Error("Choose a project folder with a name.");
  }
  return { directory, name, isGitRoot: false };
}

/** The preview never fetches a repository or persists credential-bearing URLs. */
export function previewRepository(value: string): { name: string; gitUrl: string; directory: string } {
  const gitUrl = value.trim();
  const invalid = () => new Error("Enter an HTTPS or SSH clone URL without passwords, tokens, or query strings.");
  if (!gitUrl || gitUrl.length > 2048 || /[\s\\?#]/.test(gitUrl)) throw invalid();
  let url: URL;
  try {
    const short = /^([A-Za-z0-9_.-]+@)?([A-Za-z0-9.-]+):(.+)$/.exec(gitUrl);
    url = new URL(gitUrl.includes("://") ? gitUrl : short ? `ssh://${short[1] ?? ""}${short[2]}/${short[3]}` : "");
  } catch { throw invalid(); }
  if (!["https:", "ssh:"].includes(url.protocol) || !url.hostname || url.password || (url.protocol === "https:" && url.username)
    || !/^[A-Za-z0-9_.-]*$/.test(url.username) || url.username.startsWith("-")) throw invalid();
  const name = url.pathname.replace(/\/+$/, "").split("/").at(-1)?.replace(/\.git$/, "");
  if (!name) throw invalid();
  return { name, gitUrl, directory: "" };
}
