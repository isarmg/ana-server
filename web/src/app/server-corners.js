import panel from "./server-corner-panel.svg?raw";
import input from "./server-corner-input.svg?raw";

function borderImage(svg, color, extent, fill = false) {
  const image = encodeURIComponent(svg.replace("currentColor", color));
  return `url("data:image/svg+xml,${image}") ${extent}${fill ? " fill" : ""} / ${extent}px stretch`;
}

export function paintServerCorners(html) {
  const theme = getComputedStyle(html);
  html.style.setProperty("--ana-panel-corners", borderImage(panel, theme.getPropertyValue("--xcss-bg-panel").trim(), 16, true));
  html.style.setProperty("--ana-input-corners", borderImage(input, theme.getPropertyValue("--xcss-block-border").trim(), 10));
  html.setAttribute("data-ana-server-corners", "");
}
