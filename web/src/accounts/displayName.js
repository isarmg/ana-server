// Match Rust's Unicode whitespace, control characters, and code-point limit.
const edge = String.raw`[^\p{White_Space}\p{Cc}]`;
export const displayNamePattern = String.raw`\p{White_Space}*${edge}(?:\P{Cc}{0,30}${edge})?\p{White_Space}*`;
const displayName = new RegExp(`^(?:${displayNamePattern})$`, "u");

export function validDisplayName(value) {
  return displayName.test(value);
}

export function trimWhitespace(value) {
  return value.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
}
