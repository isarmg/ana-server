// These constraints mirror the server's canonical email and visible ASCII policy.
export const usernamePattern = String.raw`(?=.{3,64}$)[a-z0-9]+(?:\.[a-z0-9]+)*@[a-z0-9]+(?:\.[a-z0-9]+)+`;
export const passwordPattern = "[!-~]{12,1024}";

const username = new RegExp(`^(?:${usernamePattern})$`);
const password = new RegExp(`^(?:${passwordPattern})$`);

export function validUsername(value) {
  return typeof value === "string" && username.test(value);
}

export function validPassword(value) {
  return typeof value === "string" && password.test(value);
}
