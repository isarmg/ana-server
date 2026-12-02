import { useEffect, useState } from "react";

export const routes = {
  accounts: "accounts",
  settings: "account",
  newAccount: "new-account",
  details: userId => `details/${encodeURIComponent(userId)}`,
  logs(userId, deviceId) {
    if (!userId) return "logs";
    const accountRoute = `logs/${encodeURIComponent(userId)}`;
    return deviceId === undefined ? accountRoute : `${accountRoute}/${encodeURIComponent(deviceId)}`;
  },
};

function decodeId(segment) {
  if (segment === undefined) return null;
  try { return decodeURIComponent(segment); } catch { return ""; }
}

function currentRoute(previous) {
  const [section, user, device] = window.location.hash.slice(1).split("/");
  if (section === routes.settings && user === undefined) {
    return { section, userId: previous?.userId ?? null, deviceId: null };
  }
  if (section === routes.newAccount && user === undefined) return { section, userId: null, deviceId: null };
  if (section === "details" && user) return { section, userId: decodeId(user), deviceId: null };
  if (section === "logs") return { section, userId: decodeId(user), deviceId: decodeId(device) };
  return { section: routes.accounts, userId: null, deviceId: null };
}

export function useRoute() {
  const [route, setRoute] = useState(() => currentRoute());
  useEffect(() => {
    const changed = () => setRoute(currentRoute);
    window.addEventListener("hashchange", changed);
    return () => window.removeEventListener("hashchange", changed);
  }, []);
  return route;
}

export function navigate(route) {
  window.location.hash = route;
}

export function replaceRoute(route) {
  const url = new URL(window.location.href);
  url.hash = route;
  window.history.replaceState(null, "", url);
}
