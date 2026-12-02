import { useCallback } from "react";
import { useResource } from "../shared/requests.js";
import { validateUser } from "./models.js";

export const accountsPath = "/api/v1/admin/users";

export function accountPath(userId) {
  return `${accountsPath}/${encodeURIComponent(userId)}`;
}

export function useAccount(userId) {
  const path = userId ? accountPath(userId) : null;
  const validate = useCallback(response => validateUser(response, userId), [userId]);
  return { path, ...useResource(path, validate) };
}
