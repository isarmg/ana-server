import { IconButton } from "../shared/ui.jsx";
import { useApp } from "./runtime.jsx";

export function PreferenceActions() {
  const { t, theme, switchTheme, switchLanguage } = useApp();
  return <>
    <IconButton label={t("切换为英文", "Switch to Chinese")} onClick={switchLanguage}
      path="M3 5h12M9 3v2M6 5c0 5 4 9 8 11M13 5c0 5-4 9-9 12m10 4 4-10 4 10m-6.5-4h5" />
    <IconButton label={theme === "light" ? t("切换到深色模式", "Switch to dark mode") : t("切换到浅色模式", "Switch to light mode")}
      onClick={switchTheme} path={theme === "light"
        ? "M20.8 13A9 9 0 0 1 11 3.2 9 9 0 1 0 20.8 13Z"
        : "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.4 1.4m11.2 11.2L19 19M5 19l1.4-1.4M17.6 6.4 19 5"} />
  </>;
}
