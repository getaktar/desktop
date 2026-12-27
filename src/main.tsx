import { FluentProvider } from "@fluentui/react-components";
import { StrictMode, useEffect, useState, type ComponentType } from "react";
import { createRoot } from "react-dom/client";

import { I18nProvider, loadLanguage } from "./lib/i18n";
import { isLinux } from "./lib/platform";
import { darkTheme, lightTheme } from "./lib/theme";
import "./styles.css";

// Every window loads the same page; the route is the window's job (with
// its own query after "?": #/editor?capture=...).
const route = window.location.hash.replace(/^#\/?/, "").split("?")[0] || "panel";
// Pins, the quick access card and the countdown are see-through windows.
if (route === "pin" || route === "quick-access" || route === "countdown" || route === "recording-border" || route === "recording-webcam" || route === "recording-effects" || route === "screen-read") document.documentElement.classList.add("see-through");
if (route === "overlay") document.documentElement.classList.add("overlay");
// Platform proportions for the --aktar-radius-* tokens in styles.css.
document.documentElement.dataset.platform = isLinux ? "linux" : "windows";

// `pnpm dev:mock` runs the UI in a browser against a fake backend.
if (import.meta.env.MODE === "mock") {
  const { installMockBackend } = await import("./dev/mockBackend");
  installMockBackend(route);
}

// Each window loads only its own screen's code (and only the UI language's
// strings, see lib/i18n): every window is a renderer process of its own,
// and the whole app in each of them cost memory for nothing
// (docs/memory-usage.md).
const screens: Record<string, () => Promise<ComponentType>> = {
  panel: () => import("./windows/Panel").then((module) => module.default),
  library: () => import("./windows/Library").then((module) => module.default),
  settings: () => import("./windows/Settings").then((module) => module.default),
  onboarding: () => import("./windows/Onboarding").then((module) => module.default),
  update: () => import("./windows/Update").then((module) => module.default),
  note: () => import("./windows/Note").then((module) => module.default),
  overlay: () => import("./windows/capture/Overlay").then((module) => module.default),
  editor: () => import("./windows/capture/Editor").then((module) => module.default),
  "video-editor": () => import("./windows/capture/VideoEditor").then((module) => module.default),
  pin: () => import("./windows/capture/Pin").then((module) => module.default),
  "quick-access": () => import("./windows/capture/QuickAccess").then((module) => module.default),
  countdown: () => import("./windows/capture/Countdown").then((module) => module.default),
  scrolling: () => import("./windows/capture/Scrolling").then((module) => module.default),
  steps: () => import("./windows/capture/Steps").then((module) => module.default),
  "recording-bar": () => import("./windows/capture/RecordingBar").then((module) => module.default),
  "recording-border": () => import("./windows/capture/RecordingBar").then((module) => module.RecordingBorder),
  "recording-webcam": () => import("./windows/capture/RecordingWebcam").then((module) => module.default),
  "recording-effects": () => import("./windows/capture/RecordingEffects").then((module) => module.default),
  sensitive: () => import("./windows/SensitivePrompt").then((module) => module.default),
  "screen-read": () => import("./windows/ScreenRead").then((module) => module.default),
};
const [Screen] = await Promise.all([(screens[route] ?? screens.panel)(), loadLanguage()]);

function usePrefersDark() {
  const query = window.matchMedia("(prefers-color-scheme: dark)");
  const [dark, setDark] = useState(query.matches);
  useEffect(() => {
    const onChange = (event: MediaQueryListEvent) => setDark(event.matches);
    query.addEventListener("change", onChange);
    return () => query.removeEventListener("change", onChange);
  }, [query]);
  return dark;
}

function Root() {
  const dark = usePrefersDark();
  return (
    // Layout classes go on an inner element: FluentProvider copies its own
    // className onto every portal (menus, dialogs), which would make each
    // popup a full-window sheet.
    <FluentProvider theme={dark ? darkTheme : lightTheme}>
      <div className={`app app-${route}`}>
        <I18nProvider>
          <Screen />
        </I18nProvider>
      </div>
    </FluentProvider>
  );
}

// These are web pages inside an app: no browser context menu (except the
// cut/copy/paste one in text fields), and no reload, print, or find.
document.addEventListener("contextmenu", (event) => {
  const target = event.target as HTMLElement | null;
  const editable = target?.closest("input, textarea, [contenteditable='true']");
  const hasSelection = (window.getSelection()?.toString() ?? "").length > 0;
  if (!editable && !hasSelection) event.preventDefault();
});
document.addEventListener("keydown", (event) => {
  const key = event.key.toLowerCase();
  const blocked =
    key === "f5" ||
    key === "f7" ||
    // Ctrl+F too: WebView2's own find bar; the Library's search handles it.
    (event.ctrlKey && (key === "r" || key === "p" || key === "g" || key === "u" || key === "j" || key === "f")) ||
    (event.ctrlKey && event.shiftKey && key === "i" && !import.meta.env.DEV);
  if (blocked) event.preventDefault();
});
// Files dropped outside a drop zone must not navigate the webview away.
window.addEventListener("dragover", (event) => event.preventDefault());
window.addEventListener("drop", (event) => event.preventDefault());

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Root />
  </StrictMode>,
);
