import { Switch, Text } from "@fluentui/react-components";
import { ChevronRightRegular } from "@fluentui/react-icons";
import { createContext, useContext, type ReactNode } from "react";

/** The inner pages of Settings, opened from a row with a chevron (like
 * Windows 11 Settings): the page they belong to shows a breadcrumb. */
export type SettingsSubpage = "captureOptions" | "copyText" | "readQrCode" | "steps" | "recordingVideo" | "recordingGif" | "recordingEffects";

/** Opens an inner page of the current Settings page. */
export const SettingsNavigation = createContext<(page: SettingsSubpage) => void>(() => {});

/** A Settings page: title, one-line subtitle, top-anchored content. An
 * inner page names its parent first, as a breadcrumb back to it. */
export function SettingsPage({
  title,
  subtitle,
  parent,
  children,
}: {
  title: string;
  subtitle: string;
  parent?: { title: string; onBack: () => void };
  children: ReactNode;
}) {
  return (
    <div className="settings-page">
      <div className="settings-page-inner">
        <header className="settings-header">
          <Text as="h1" size={600} weight="semibold" className="settings-breadcrumb">
            {parent && (
              <>
                <button type="button" className="settings-breadcrumb-parent" onClick={parent.onBack}>
                  {parent.title}
                </button>
                <ChevronRightRegular className="settings-breadcrumb-chevron" aria-hidden />
              </>
            )}
            <span>{title}</span>
          </Text>
          <Text size={300} className="secondary">
            {subtitle}
          </Text>
        </header>
        {children}
      </div>
    </div>
  );
}

export function SettingsSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="settings-section">
      <Text as="h2" size={300} weight="semibold" className="settings-section-title">
        {title}
      </Text>
      {children}
    </section>
  );
}

/** Rounded group of rows, like the cards in Windows Settings. */
export function Card({ children }: { children: ReactNode }) {
  return <div className="card">{children}</div>;
}

export function CardRow({
  title,
  subtitle,
  icon,
  children,
}: {
  title: ReactNode;
  subtitle?: ReactNode;
  icon?: ReactNode;
  children?: ReactNode;
}) {
  return (
    <div className="card-row">
      {icon && <div className="card-row-icon">{icon}</div>}
      <div className="card-row-text">
        <Text>{title}</Text>
        {subtitle && (
          <Text size={200} className="secondary">
            {subtitle}
          </Text>
        )}
      </div>
      {children && <div className="card-row-control">{children}</div>}
    </div>
  );
}

export function ToggleRow(props: {
  title: string;
  subtitle: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <CardRow title={props.title} subtitle={props.subtitle}>
      <Switch
        checked={props.checked}
        disabled={props.disabled}
        onChange={(_, data) => props.onChange(data.checked)}
        aria-label={props.title}
      />
    </CardRow>
  );
}

/** A row that opens an inner page. */
export function NavRow({ page, title, subtitle, icon }: { page: SettingsSubpage; title: string; subtitle?: string; icon?: ReactNode }) {
  const open = useContext(SettingsNavigation);
  return (
    <button type="button" className="card-row nav-row" onClick={() => open(page)}>
      {icon && <div className="card-row-icon">{icon}</div>}
      <div className="card-row-text">
        <Text>{title}</Text>
        {subtitle && (
          <Text size={200} className="secondary">
            {subtitle}
          </Text>
        )}
      </div>
      <ChevronRightRegular className="nav-row-chevron" aria-hidden />
    </button>
  );
}
