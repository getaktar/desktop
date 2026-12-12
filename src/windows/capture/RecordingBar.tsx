// The control bar beside a recording (the Mac repo's
// docs/screen-recording.md, "While recording";
// src-tauri/src/recording/controls.rs): the time, Pause or Resume, Stop,
// Cancel and the microphone. Dragged by the time. The border around the
// area is `RecordingBorder`.

import { Button, Tooltip } from "@fluentui/react-components";
import { ArrowCounterclockwiseRegular, DismissRegular, MicOffRegular, MicRegular, PauseRegular, PlayRegular, StopRegular } from "@fluentui/react-icons";

import { useI18n } from "../../lib/i18n";
import { recordingApi, useRecordingStatus } from "../../lib/recording";

export default function RecordingBar() {
  const { t } = useI18n();
  const status = useRecordingStatus();
  const paused = status?.state === "paused";
  const running = status?.state === "recording" || paused;
  const icon = (label: string, element: React.ReactElement, onClick: () => void, disabled = !running) => (
    <Tooltip content={label} relationship="label">
      <Button appearance="subtle" icon={element} onClick={onClick} disabled={disabled} aria-label={label} />
    </Tooltip>
  );
  return (
    <div className="recording-bar">
      <div className="recording-time" data-tauri-drag-region>
        <span className={paused ? "recording-pill paused" : "recording-pill"} data-tauri-drag-region>
          <span className="recording-dot" data-tauri-drag-region />
          <span data-tauri-drag-region>{status?.elapsed ?? "0:00"}</span>
        </span>
      </div>
      {icon(paused ? t("Resume") : t("Pause"), paused ? <PlayRegular /> : <PauseRegular />, () => void recordingApi.action("pause"))}
      {status?.microphone &&
        icon(
          status.microphoneMuted ? t("Turn the Microphone On") : t("Turn the Microphone Off"),
          status.microphoneMuted ? <MicOffRegular /> : <MicRegular />,
          () => void recordingApi.action(status.microphoneMuted ? "unmute" : "mute"),
        )}
      {icon(t("Stop Recording"), <StopRegular />, () => void recordingApi.action("stop"))}
      {icon(t("Restart"), <ArrowCounterclockwiseRegular />, () => void recordingApi.action("restart"))}
      {icon(t("Cancel Recording"), <DismissRegular />, () => void recordingApi.action("cancel"))}
    </div>
  );
}

/** The thin red line around the area being recorded (outside it). */
export function RecordingBorder() {
  return <div className="recording-border" />;
}
