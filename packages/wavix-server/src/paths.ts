const MAX_PATTERNS = 32;
const MAX_SEGMENTS = 8;
const MAX_SEGMENT_LENGTH = 64;

function literalOk(segment: string): boolean {
  return (
    segment.length > 0 &&
    segment.length <= MAX_SEGMENT_LENGTH &&
    segment !== "." &&
    segment !== ".." &&
    /^[A-Za-z0-9._:@-]+$/.test(segment)
  );
}

function segmentsOf(path: string): string[] {
  return path.replace(/^\/+|\/+$/g, "").split("/");
}

/** A broadcast pattern: literal segments, `*` for one segment, a last `**` for any run. */
export function isValidPattern(pattern: string): boolean {
  if (segmentsOf(pattern).join("") === "") return false;
  const parts = segmentsOf(pattern);
  if (parts.length > MAX_SEGMENTS) return false;
  return parts.every((part, i) =>
    part === "**" ? i === parts.length - 1 : part === "*" || literalOk(part),
  );
}

/** A plain path without wildcards, such as a room. */
export function isValidPath(path: string): boolean {
  if (segmentsOf(path).join("") === "") return false;
  const parts = segmentsOf(path);
  return parts.length <= MAX_SEGMENTS && parts.every(literalOk);
}

/** Whether `pattern` admits `path` (both relative to the same room). */
export function pathMatches(pattern: string, path: string): boolean {
  if (!isValidPattern(pattern) || !isValidPath(path)) return false;
  const pat = segmentsOf(pattern);
  const parts = segmentsOf(path);
  const globstar = pat[pat.length - 1] === "**";
  const head = globstar ? pat.slice(0, -1) : pat;
  const lengthOk = globstar ? parts.length >= head.length : parts.length === head.length;
  return lengthOk && head.every((segment, i) => segment === "*" || segment === parts[i]);
}

/** Whether any of `patterns` admits `path`. */
export function anyMatches(patterns: readonly string[], path: string): boolean {
  return patterns.some((pattern) => pathMatches(pattern, path));
}

const idOk = (s: unknown): boolean =>
  typeof s === "string" && s.length > 0 && s.length <= 128 && /^[\x21-\x7e]+$/.test(s);

/** The first admin claim value that is not acceptable, if any. */
export function checkAdminShape(claims: {
  iss: string;
  sub: string;
  jti: string;
  room: string;
}): string | undefined {
  if (!idOk(claims.iss) || claims.iss.includes("/")) return "iss";
  if (!idOk(claims.sub)) return "participant";
  if (!idOk(claims.jti) || claims.jti.length > 64) return "jti";
  if (typeof claims.room !== "string" || !isValidPath(claims.room)) return "room";
  return undefined;
}

/** The first claim value that is not acceptable, if any. */
export function checkShape(claims: {
  iss: string;
  sub: string;
  jti: string;
  room: string;
  pubs: readonly string[];
  subs: readonly string[];
}): string | undefined {
  if (!idOk(claims.iss) || claims.iss.includes("/")) return "iss";
  if (!idOk(claims.sub)) return "sub";
  if (!idOk(claims.jti) || claims.jti.length > 64) return "jti";
  if (typeof claims.room !== "string" || !isValidPath(claims.room)) return "room";
  if (!Array.isArray(claims.pubs) || !Array.isArray(claims.subs)) return "pubs/subs";
  if (claims.pubs.length > MAX_PATTERNS || claims.subs.length > MAX_PATTERNS)
    return "too many paths";
  if (claims.pubs.length === 0 && claims.subs.length === 0) return "no pubs or subs";
  if (![...claims.pubs, ...claims.subs].every(isValidPattern)) return "pubs/subs pattern";
  return undefined;
}
