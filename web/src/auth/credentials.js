const encoder = new TextEncoder();

export function validUsername(value) {
  return /^[\x20-\x7e]{1,64}$/.test(value);
}

export function validPassword(value) {
  const size = encoder.encode(value).length;
  return size >= 12 && size <= 1024 && !/[\x00-\x1f\x7f]/.test(value);
}
