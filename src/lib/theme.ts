import { createDarkTheme, createLightTheme, type BrandVariants, type Theme } from "@fluentui/react-components";
import { isLinux } from "./platform";

/** The Mac app's accent color (AccentColor in its asset catalog), the
 * "signal" role of the Aktar design tokens. */
const ACCENT = [0x12, 0x5e, 0xfe] as const;

function mix(color: readonly number[], target: number, amount: number) {
  return color.map((channel) => Math.round(channel + (target - channel) * amount));
}

function hex(color: number[]) {
  return `#${color.map((channel) => channel.toString(16).padStart(2, "0")).join("")}`;
}

/**
 * Fluent's 16-step brand ramp with the accent at step 80, the shade Fluent
 * uses for primary buttons in the light theme: darker toward 10, lighter
 * toward 160.
 */
function brandRamp(): BrandVariants {
  const steps = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160] as const;
  const entries = steps.map((step) => {
    if (step < 80) return [step, hex(mix(ACCENT, 0, ((80 - step) / 70) * 0.85))];
    if (step > 80) return [step, hex(mix(ACCENT, 255, ((step - 80) / 80) * 0.9))];
    return [step, hex([...ACCENT])];
  });
  return Object.fromEntries(entries) as BrandVariants;
}

const brand = brandRamp();

/**
 * Status colors of the Aktar design tokens. Text and icons use the
 * foreground values; a destructive button is filled with DANGER_FILL in
 * both themes (white on it is 5.6:1, the lighter dark-theme red is text
 * only).
 */
const status = {
  light: { success: "#127a3a", warning: "#a15c00", danger: "#c8281e" },
  dark: { success: "#34d27b", warning: "#ffab3d", danger: "#ff6b5e" },
} as const;
const DANGER_FILL = "#c8281e";
const DANGER_FILL_HOVER = "#b32219";
const DANGER_FILL_PRESSED = "#9c1d15";

/** Link and accent text on dark backgrounds (signal.text, dark). */
const SIGNAL_TEXT_DARK = "#6b9bff";

/**
 * Windows draws Fluent 2 (Segoe UI Variable, 4 px controls, 8 px
 * surfaces); Linux draws Breeze proportions (Noto Sans, 5 px controls,
 * 6 px cards and surfaces). Colors are the same on both.
 */
const platform: Partial<Theme> = isLinux
  ? {
      fontFamilyBase: "'Noto Sans', Inter, system-ui, sans-serif",
      fontFamilyMonospace: "'Noto Sans Mono', 'DejaVu Sans Mono', ui-monospace, monospace",
      borderRadiusMedium: "5px",
      borderRadiusLarge: "6px",
      borderRadiusXLarge: "6px",
    }
  : {
      fontFamilyBase: "'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif",
      fontFamilyMonospace: "'Cascadia Mono', Consolas, ui-monospace, monospace",
    };

function statusTokens(colors: (typeof status)["light" | "dark"]): Partial<Theme> {
  return {
    colorStatusSuccessForeground1: colors.success,
    colorPaletteGreenForeground1: colors.success,
    colorStatusWarningForeground1: colors.warning,
    colorPaletteDarkOrangeForeground1: colors.warning,
    colorStatusDangerForeground1: colors.danger,
    colorPaletteRedForeground1: colors.danger,
    colorStatusDangerBackground3: DANGER_FILL,
    colorStatusDangerBackground3Hover: DANGER_FILL_HOVER,
    colorStatusDangerBackground3Pressed: DANGER_FILL_PRESSED,
    colorPaletteRedBackground3: DANGER_FILL,
  };
}

export const lightTheme: Theme = {
  ...createLightTheme(brand),
  ...platform,
  ...statusTokens(status.light),
};

export const darkTheme: Theme = {
  ...createDarkTheme(brand),
  ...platform,
  ...statusTokens(status.dark),
  // Fluent's guidance for dark themes: lighter brand shades for text and
  // links so they stay readable on dark backgrounds.
  colorBrandForeground1: SIGNAL_TEXT_DARK,
  colorBrandForeground2: brand[120],
  colorBrandForegroundLink: SIGNAL_TEXT_DARK,
  colorBrandForegroundLinkHover: brand[120],
  colorBrandForegroundLinkPressed: brand[100],
  colorCompoundBrandForeground1: SIGNAL_TEXT_DARK,
  colorCompoundBrandStroke: SIGNAL_TEXT_DARK,
};
